// SPDX-License-Identifier: AGPL-3.0-or-later
//! `cargo run -p pl-render --example calib_collect -- <document-store-dir> <notebook name> <out-dir>`
//! (Task F5a; spec §8.5 calibration plan step 3, §15.2): copies the pages of the calibration
//! notebook, and nothing else, out of a copy of the tablet's document store (`xochitl/`: the
//! maintainer's copy of that one notebook, or the folder of a verified backup).
//!
//! - It reads every `*.metadata` in the store directory (regular files only) and takes the
//!   documents whose `visibleName` is exactly the name given, leaving out folders, the trash and
//!   legacy deleted entries; exactly one must remain ("no notebook has that name" / "<n> notebooks
//!   have that name; rename the calibration notebook"), and it must be a notebook.
//! - It reads that document's `.content` for the page order (`pl_format::json::Content`, A6: live
//!   pages by their order keys) and each page's `<id>/<page id>.rm`.
//! - A page with no `.rm` (never drawn on) or with no stroke on the page is skipped and counted;
//!   every other page is copied to `<out-dir>/page-NN.rm`, `NN` its place in the notebook (01,
//!   02, …), so `page-NN` is the page to open on the tablet for its capture.
//! - All or nothing: every page is read and checked first; the pages are then written into a
//!   staging folder beside the output directory (which must be new or empty) and renamed onto it
//!   only when every one is written, so a failure partway leaves neither pages nor a used output.
//!
//! It reads nothing but `.metadata` files and the chosen document's `.content` and `.rm` files,
//! and prints only `calib-collect: <n> pages (<m> without strokes skipped)`: never a document
//! name, an id or a path (messages name pages by number only). Exit 1 on a refusal, 2 on a usage
//! error.

use std::io::Read;
use std::path::Path;
use std::process::ExitCode;

use pl_format::json::{Content, DocKind, FileType, Metadata, Parent};
use pl_render::golden::calib::crops;

/// The most bytes read from a `.metadata` or the `.content`.
const MAX_JSON: u64 = 16 << 20;
/// The most bytes read from a page's `.rm`.
const MAX_RM: u64 = 64 << 20;

/// Why a read failed, without the path.
fn io(what: &str, e: &std::io::Error) -> String {
    format!("cannot read {what} ({})", e.kind())
}

/// The bytes of the regular file at `path` (at most `max`): `Ok(None)` when there is none (missing,
/// or not a regular file, which a symbolic link never is).
fn read_regular(path: &Path, max: u64, what: &str) -> Result<Option<Vec<u8>>, String> {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_file() => {}
        Ok(_) => return Ok(None),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(io(what, &e)),
    }
    let file = std::fs::File::open(path).map_err(|e| io(what, &e))?;
    let mut out = Vec::new();
    file.take(max + 1)
        .read_to_end(&mut out)
        .map_err(|e| io(what, &e))?;
    if out.len() as u64 > max {
        return Err(format!("{what} is over {max} bytes"));
    }
    Ok(Some(out))
}

/// The id (file stem) of the one live document in `store` named exactly `name`.
fn find(store: &Path, name: &str) -> Result<String, String> {
    let entries = std::fs::read_dir(store).map_err(|e| io("the document store", &e))?;
    let mut found = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| io("the document store", &e))?;
        let file_name = entry.file_name();
        let Some(stem) = file_name.to_str().and_then(|n| n.strip_suffix(".metadata")) else {
            continue;
        };
        // Document ids are UUIDs: anything else is not a document (and never becomes a path).
        if uuid::Uuid::parse_str(stem).is_err() {
            continue;
        }
        let Some(bytes) = read_regular(&entry.path(), MAX_JSON, "a .metadata")? else {
            continue;
        };
        // A .metadata that does not parse is no document this tool can use.
        let Ok(meta) = Metadata::parse(&bytes) else {
            continue;
        };
        if meta.visible_name().as_str() == name
            && meta.kind() == DocKind::Document
            && meta.parent() != Parent::Trash
            && !meta.deleted()
        {
            found.push(stem.to_owned());
        }
    }
    match found.as_slice() {
        [id] => Ok(id.clone()),
        [] => Err("no notebook has that name".to_owned()),
        many => Err(format!(
            "{} notebooks have that name; rename the calibration notebook",
            many.len()
        )),
    }
}

/// Copies the pages of the notebook named `name` in `store` to `out` (see the module docs).
/// Returns `(pages copied, pages without strokes skipped)`.
fn collect(store: &Path, name: &str, out: &Path) -> Result<(usize, usize), String> {
    let id = find(store, name)?;
    let content = read_regular(
        &store.join(format!("{id}.content")),
        MAX_JSON,
        "the notebook's .content",
    )?
    .ok_or("the notebook has no .content")?;
    let content = Content::parse(&content).map_err(|e| format!("the notebook's .content: {e}"))?;
    if content.file_type() != FileType::Notebook {
        return Err("the document with that name is not a notebook".to_owned());
    }
    let mut copies = Vec::new();
    let mut skipped = 0;
    for (n, page) in (1_usize..).zip(content.pages()) {
        let path = store.join(&id).join(format!("{}.rm", page.id.0));
        let Some(rm) = read_regular(&path, MAX_RM, &format!("page {n:02}"))? else {
            skipped += 1;
            continue;
        };
        let strokes =
            crops(&rm, None).map_err(|e| format!("page {n:02} is not a readable page ({e})"))?;
        if strokes.is_empty() {
            skipped += 1;
        } else {
            copies.push((format!("page-{n:02}.rm"), rm));
        }
    }
    if copies.is_empty() {
        return Err(format!(
            "no page of the notebook has strokes ({skipped} without strokes)"
        ));
    }
    publish(out, &copies)?;
    Ok((copies.len(), skipped))
}

/// Writes `files` into the folder `out`, which must be new or empty, all at once: into a new
/// staging folder beside it first (`.<name>.calib-collect-<pid>`), which is renamed onto `out`
/// only when every file is written. On any failure the staging folder is removed and `out` is
/// left as it was, so a retry never meets half a run's pages.
fn publish(out: &Path, files: &[(String, Vec<u8>)]) -> Result<(), String> {
    let name = out
        .file_name()
        .ok_or("the output directory needs a name")?
        .to_string_lossy()
        .into_owned();
    match std::fs::read_dir(out) {
        Ok(mut entries) => {
            if entries.next().is_some() {
                return Err("the output directory is not empty".to_owned());
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(io("the output directory", &e)),
    }
    let parent = out.parent().unwrap_or(Path::new(""));
    std::fs::create_dir_all(parent)
        .map_err(|e| format!("cannot create the output directory ({})", e.kind()))?;
    let staging = parent.join(format!(".{name}.calib-collect-{}", std::process::id()));
    std::fs::create_dir(&staging)
        .map_err(|e| format!("cannot create a staging directory ({})", e.kind()))?;
    let written = files.iter().try_for_each(|(file, bytes)| {
        std::fs::write(staging.join(file), bytes)
            .map_err(|e| format!("cannot write {file} ({})", e.kind()))
    });
    let result = written.and_then(|()| {
        // Onto a missing or empty folder: rename(2) replaces an empty directory.
        std::fs::rename(&staging, out)
            .map_err(|e| format!("cannot move the pages into place ({})", e.kind()))
    });
    if result.is_err() {
        // Best effort: the error being reported is the one that matters.
        let _ = std::fs::remove_dir_all(&staging);
    }
    result
}

fn main() -> ExitCode {
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    let [store, name, out] = args.as_slice() else {
        eprintln!(
            "usage: cargo run -p pl-render --example calib_collect -- <document-store-dir> <notebook name> <out-dir>"
        );
        return ExitCode::from(2);
    };
    let Some(name) = name.to_str() else {
        eprintln!("calib-collect: the notebook name must be UTF-8");
        return ExitCode::from(2);
    };
    match collect(Path::new(store), name, Path::new(out)) {
        Ok((pages, skipped)) => {
            println!("calib-collect: {pages} pages ({skipped} without strokes skipped)");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("calib-collect: {e}");
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pl_format::fixtures::{self, FixtureDoc, PageSpec};
    use pl_format::json::Parent;

    const NAME: &str = "Paperline pen calibration";

    fn spec() -> PageSpec {
        PageSpec {
            strokes: 3,
            points_per_stroke: 10,
            layers: 1,
            text: false,
            template: "Blank",
        }
    }

    /// Writes `doc`'s files under `store` (`<id>.content`, `<id>.metadata`, `<id>/<page>.rm`).
    fn write(store: &Path, doc: &FixtureDoc) {
        for (name, bytes) in &doc.files {
            let path = store.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        }
    }

    /// `doc` with its `.metadata` text edited by `edit` (which must change it).
    fn edited(doc: &FixtureDoc, edit: impl Fn(&str) -> String) -> FixtureDoc {
        let mut doc = doc.clone();
        let meta = format!("{}.metadata", doc.id.0);
        for (name, bytes) in &mut doc.files {
            if *name == meta {
                let text = String::from_utf8(bytes.clone()).unwrap();
                let changed = edit(&text);
                assert_ne!(changed, text, "the edit changed the .metadata");
                *bytes = changed.into_bytes();
            }
        }
        doc
    }

    /// `doc` renamed to `name` through its `.metadata` JSON.
    fn renamed(doc: &FixtureDoc, name: &str) -> FixtureDoc {
        edited(doc, |text| {
            let meta = pl_format::json::Metadata::parse(text.as_bytes()).unwrap();
            let old = format!("\"visibleName\":\"{}\"", meta.visible_name().as_str());
            assert_eq!(text.matches(&old).count(), 1, "{text}");
            text.replace(&old, &format!("\"visibleName\":\"{name}\""))
        })
    }

    /// `doc` moved to the trash through its `.metadata` JSON.
    fn trashed(doc: &FixtureDoc) -> FixtureDoc {
        edited(doc, |text| {
            text.replace("\"parent\":\"\"", "\"parent\":\"trash\"")
        })
    }

    /// The `.rm` files of `doc` in page order (the fixture lists them in page order).
    fn pages_of(doc: &FixtureDoc) -> Vec<(String, Vec<u8>)> {
        doc.files
            .iter()
            .filter(|(n, _)| n.ends_with(".rm"))
            .cloned()
            .collect()
    }

    /// The names in `dir`, sorted.
    fn names(dir: &Path) -> Vec<String> {
        let mut out: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        out.sort();
        out
    }

    /// An error message shows no name, id or path.
    fn private(err: &str, store: &Path, docs: &[&FixtureDoc]) {
        assert!(!err.contains(NAME), "{err}");
        assert!(!err.contains(store.to_str().unwrap()), "{err}");
        for d in docs {
            assert!(!err.contains(&d.id.0.to_string()), "{err}");
        }
    }

    #[test]
    fn copies_the_named_notebooks_pages_in_page_order() {
        let tmp = tempfile::tempdir().unwrap();
        let (store, out) = (tmp.path().join("store"), tmp.path().join("pairs"));
        let other = fixtures::notebook(11, 4, &spec());
        let calib = renamed(&fixtures::notebook(12, 3, &spec()), NAME);
        write(&store, &other);
        write(&store, &calib);
        assert_eq!(collect(&store, NAME, &out), Ok((3, 0)));
        assert_eq!(names(&out), ["page-01.rm", "page-02.rm", "page-03.rm"]);
        for (i, (_, bytes)) in pages_of(&calib).iter().enumerate() {
            let copied = std::fs::read(out.join(format!("page-{:02}.rm", i + 1))).unwrap();
            assert_eq!(&copied, bytes, "page {}", i + 1);
        }
        // Another document's .content is never read: garbage there changes nothing.
        let tmp2 = tempfile::tempdir().unwrap();
        let (store2, out2) = (tmp2.path().join("store"), tmp2.path().join("pairs"));
        write(&store2, &calib);
        write(&store2, &other);
        std::fs::write(
            store2.join(format!("{}.content", other.id.0)),
            b"\xff not json",
        )
        .unwrap();
        assert_eq!(collect(&store2, NAME, &out2), Ok((3, 0)));
    }

    #[test]
    fn a_duplicate_name_or_no_match_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let store = tmp.path().join("store");
        let a = renamed(&fixtures::notebook(21, 2, &spec()), NAME);
        let b = renamed(&fixtures::notebook(22, 2, &spec()), NAME);
        write(&store, &a);
        write(&store, &b);
        let err = collect(&store, NAME, &tmp.path().join("out")).unwrap_err();
        assert_eq!(
            err,
            "2 notebooks have that name; rename the calibration notebook"
        );
        private(&err, &store, &[&a, &b]);
        assert!(!tmp.path().join("out").exists(), "nothing written");
        let err = collect(
            &store,
            "Paperline pen calibration 2",
            &tmp.path().join("out"),
        )
        .unwrap_err();
        assert_eq!(err, "no notebook has that name");
        // The name must match exactly: not a prefix, not another case.
        assert!(collect(&store, "Paperline pen", &tmp.path().join("out")).is_err());
        assert!(collect(&store, "paperline pen calibration", &tmp.path().join("out")).is_err());
    }

    #[test]
    fn pages_without_strokes_are_skipped_and_counted_and_names_follow_the_notebook() {
        let tmp = tempfile::tempdir().unwrap();
        let (store, out) = (tmp.path().join("store"), tmp.path().join("pairs"));
        let calib = renamed(&fixtures::notebook(31, 4, &spec()), NAME);
        write(&store, &calib);
        let pages = pages_of(&calib);
        // Page 2 has no file (a page never drawn on); page 4 has one with no stroke.
        std::fs::remove_file(store.join(&pages[1].0)).unwrap();
        std::fs::write(store.join(&pages[3].0), fixtures::pen_page(5, 15, 0, 10)).unwrap();
        assert_eq!(collect(&store, NAME, &out), Ok((2, 2)));
        assert_eq!(names(&out), ["page-01.rm", "page-03.rm"]);
        assert_eq!(std::fs::read(out.join("page-03.rm")).unwrap(), pages[2].1);
    }

    #[test]
    fn trashed_documents_and_folders_with_that_name_do_not_count() {
        let tmp = tempfile::tempdir().unwrap();
        let (store, out) = (tmp.path().join("store"), tmp.path().join("pairs"));
        let calib = renamed(&fixtures::notebook(41, 2, &spec()), NAME);
        let old = trashed(&renamed(&fixtures::notebook(42, 5, &spec()), NAME));
        write(&store, &calib);
        write(&store, &old);
        write(&store, &fixtures::folder(43, NAME, Parent::Root));
        assert_eq!(collect(&store, NAME, &out), Ok((2, 0)));
    }

    #[test]
    fn a_document_that_is_not_a_notebook_a_bad_page_or_a_used_output_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let store = tmp.path().join("store");
        let pdf = renamed(
            &fixtures::pdf_shell(51, b"%PDF placeholder".to_vec(), 1, &[0]),
            NAME,
        );
        write(&store, &pdf);
        let err = collect(&store, NAME, &tmp.path().join("a")).unwrap_err();
        assert_eq!(err, "the document with that name is not a notebook");
        private(&err, &store, &[&pdf]);

        let store = tmp.path().join("store2");
        let calib = renamed(&fixtures::notebook(52, 3, &spec()), NAME);
        write(&store, &calib);
        let pages = pages_of(&calib);
        std::fs::write(store.join(&pages[1].0), b"not a page").unwrap();
        let err = collect(&store, NAME, &tmp.path().join("b")).unwrap_err();
        assert!(err.starts_with("page 02 is not a readable page"), "{err}");
        private(&err, &store, &[&calib]);
        assert!(
            !tmp.path().join("b").exists(),
            "nothing written, page 01 included"
        );

        let store = tmp.path().join("store3");
        write(&store, &calib);
        let used = tmp.path().join("c");
        std::fs::create_dir(&used).unwrap();
        std::fs::write(used.join("page-09.rm"), b"old").unwrap();
        let err = collect(&store, NAME, &used).unwrap_err();
        assert_eq!(err, "the output directory is not empty");
        assert_eq!(names(&used), ["page-09.rm"], "nothing written");

        // A notebook never drawn on.
        let store = tmp.path().join("store4");
        write(&store, &calib);
        for (page, _) in &pages {
            std::fs::remove_file(store.join(page)).unwrap();
        }
        let err = collect(&store, NAME, &tmp.path().join("e")).unwrap_err();
        assert_eq!(
            err,
            "no page of the notebook has strokes (3 without strokes)"
        );
        assert!(!tmp.path().join("e").exists(), "nothing written");

        let err = collect(&tmp.path().join("missing"), NAME, &tmp.path().join("d")).unwrap_err();
        assert!(err.starts_with("cannot read the document store"), "{err}");
        assert!(!err.contains("missing"), "{err}");
    }

    #[test]
    fn the_pages_appear_all_at_once_or_not_at_all() {
        let tmp = tempfile::tempdir().unwrap();
        let file = |name: &str| (name.to_owned(), b"page".to_vec());
        // A write that fails partway (the second file cannot be created) leaves no output and
        // no staging folder.
        let out = tmp.path().join("pairs");
        let err = publish(
            &out,
            &[file("page-01.rm"), file("no-such-folder/page-02.rm")],
        )
        .unwrap_err();
        assert!(err.starts_with("cannot write"), "{err}");
        assert!(!out.exists());
        assert_eq!(
            names(tmp.path()),
            Vec::<String>::new(),
            "nothing left behind"
        );
        // An empty output folder is replaced whole; no staging folder is left.
        std::fs::create_dir(&out).unwrap();
        publish(&out, &[file("page-01.rm"), file("page-03.rm")]).unwrap();
        assert_eq!(names(&out), ["page-01.rm", "page-03.rm"]);
        assert_eq!(names(tmp.path()), ["pairs"]);
        // An output path with no folder name is refused.
        assert_eq!(
            publish(Path::new(""), &[file("page-01.rm")]),
            Err("the output directory needs a name".to_owned())
        );
    }
}
