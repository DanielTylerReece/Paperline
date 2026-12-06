// SPDX-License-Identifier: AGPL-3.0-or-later
//! Task C9: thumbnails (LIB-12, spec §8.3), lazy at 2,400 pages.

use std::collections::HashSet;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use pl_format::fixtures;
use pl_format::ids::{DocId, Hash, PageId};
use pl_render::export::{ExportPage, render_page_cpu};
use pl_render::geom::{
    Background, DocKey, NOTE_H, NOTE_W, PageDescriptor, PageGeometry, PdfPageBox, TemplateRef,
};
use pl_render::pens::PenRegistry;
use pl_render::template_draw::builtin_template;
use pl_render::thumbs::{THUMB_BUDGET, ThumbKey, Thumbnailer, thumb_content_hash};
use pl_render::vector::{FontFace, FontSet, TextLine};

fn note(rm: Vec<u8>) -> ExportPage {
    ExportPage {
        desc: PageDescriptor {
            doc: DocKey(1),
            page: PageId(uuid::Uuid::nil()),
            number: 1,
            geometry: PageGeometry::note(NOTE_W, NOTE_H),
            rm: None,
            template: None,
            background: Background::None,
        },
        rm_bytes: Some(Arc::from(rm)),
        template: None,
        text: Vec::new(),
        hide_template: false,
        anchors: Vec::new(),
        images: Vec::new(),
    }
}

fn key(page: u128, hash: Hash, width: u32) -> ThumbKey {
    ThumbKey {
        doc: DocId(uuid::Uuid::from_u128(1)),
        page: PageId(uuid::Uuid::from_u128(page)),
        content_hash: hash,
        width_px: width,
    }
}

fn files_in(dir: &Path) -> usize {
    walk(dir)
}

fn walk(dir: &Path) -> usize {
    std::fs::read_dir(dir)
        .map(|it| {
            it.flatten()
                .map(|e| {
                    if e.path().is_dir() {
                        walk(&e.path())
                    } else {
                        1
                    }
                })
                .sum()
        })
        .unwrap_or(0)
}

fn walkdir(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        if e.path().is_dir() {
            out.extend(walkdir(&e.path()))
        } else {
            out.push(e.path())
        }
    }
    out
}

/// Where the brief says a thumbnail lives: `<dir>/<first two hex>/<sha256 of the key>.png`, the key
/// hashed as `doc` and `page` (16 bytes each), `content_hash` (32) and `width_px` (4, big-endian).
fn path_of(dir: &Path, k: &ThumbKey) -> PathBuf {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(k.doc.0.as_bytes());
    bytes.extend_from_slice(k.page.0.as_bytes());
    bytes.extend_from_slice(&k.content_hash.0);
    bytes.extend_from_slice(&k.width_px.to_be_bytes());
    let h = Hash::of(&bytes).to_hex();
    dir.join(&h[..2]).join(format!("{h}.png"))
}

fn mode(path: &Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[test]
fn make_renders_once_get_reads_memory_then_disk() {
    let dir = tempfile::tempdir().unwrap();
    let rm = fixtures::dense_page(2, 3000);
    let h = Hash::of(&rm);
    let k = key(1, h, 240);
    let t = Thumbnailer::new(dir.path().to_owned(), 32 << 20);
    assert!(t.get(&k).is_none(), "nothing exists until it is asked for");
    let made = t
        .make(
            k,
            &note(rm),
            &PenRegistry::builtin(),
            &FontSet::default(),
            None,
        )
        .unwrap();
    assert_eq!((made.width, made.height), (240, 320));
    assert!(!made.approximated);
    assert_eq!(files_in(dir.path()), 1);
    assert!(Arc::ptr_eq(&t.get(&k).unwrap(), &made), "memory hit");
    let fresh = Thumbnailer::new(dir.path().to_owned(), 32 << 20);
    let read = fresh.get(&k).unwrap();
    assert_eq!(read.data, made.data, "disk hit decodes to the same pixels");
    assert_eq!((read.width, read.height), (240, 320));
    assert!(!read.approximated, "only exact thumbnails are on disk");
    assert!(
        Arc::ptr_eq(&fresh.get(&k).unwrap(), &read),
        "a disk hit is kept in memory"
    );
}

#[test]
fn the_content_hash_changes_with_everything_that_changes_the_picture() {
    let rm = Hash::of(b"rm");
    let base = thumb_content_hash(
        Some(&rm),
        &Background::None,
        Some("P Lines medium"),
        false,
        1,
    );
    assert_ne!(
        base,
        thumb_content_hash(
            Some(&Hash::of(b"rm2")),
            &Background::None,
            Some("P Lines medium"),
            false,
            1
        )
    );
    assert_ne!(
        base,
        thumb_content_hash(Some(&rm), &Background::None, Some("P Grid small"), false, 1)
    );
    assert_ne!(
        base,
        thumb_content_hash(
            Some(&rm),
            &Background::None,
            Some("P Lines medium"),
            true,
            1
        )
    );
    assert_ne!(
        base,
        thumb_content_hash(
            Some(&rm),
            &Background::None,
            Some("P Lines medium"),
            false,
            2
        ),
        "pen-model version"
    );
    assert_ne!(
        base,
        thumb_content_hash(None, &Background::None, Some("P Lines medium"), false, 1)
    );
    assert_eq!(
        base,
        thumb_content_hash(
            Some(&rm),
            &Background::None,
            Some("P Lines medium"),
            false,
            1
        )
    );
}

#[test]
fn backgrounds_and_names_never_share_a_content_hash() {
    let h = |bg: Background, t: Option<&str>| thumb_content_hash(None, &bg, t, false, 1);
    let builtin = |s: &str| Background::Template(TemplateRef::Builtin(s.to_owned()));
    let all = [
        h(Background::None, None),
        h(Background::None, Some("")),
        h(
            Background::Pdf {
                source: Hash::of(b"a"),
                page: 0,
            },
            None,
        ),
        h(
            Background::Pdf {
                source: Hash::of(b"a"),
                page: 1,
            },
            None,
        ),
        h(
            Background::Pdf {
                source: Hash::of(b"b"),
                page: 0,
            },
            None,
        ),
        h(builtin(""), None),
        h(builtin("ab"), Some("c")),
        h(builtin("a"), Some("bc")),
        h(builtin("a\0b"), Some("c")),
        h(builtin("a"), Some("b\0c")),
        // Without length prefixes these two would hash the same bytes ("TBa", 1, 1, "b").
        h(builtin("a\u{1}"), Some("b")),
        h(builtin("a"), Some("\u{1}b")),
        h(
            Background::Template(TemplateRef::Methods(Hash::of(b"a"))),
            None,
        ),
    ];
    let distinct: HashSet<Hash> = all.iter().copied().collect();
    assert_eq!(distinct.len(), all.len(), "{all:?}");
    assert_ne!(
        thumb_content_hash(Some(&Hash([0; 32])), &Background::None, None, false, 1),
        thumb_content_hash(None, &Background::None, None, false, 1),
        "a page without a .rm is not a page whose .rm hash is all zeros"
    );
}

#[test]
fn a_small_memory_budget_still_keeps_every_thumbnail_on_disk_and_a_corrupt_file_is_a_miss() {
    let dir = tempfile::tempdir().unwrap();
    let t = Thumbnailer::new(dir.path().to_owned(), 600_000); // about two 240 × 320 thumbnails
    for i in 0..6 {
        let rm = fixtures::dense_page(i, 200);
        t.make(
            key(u128::from(i), Hash::of(&rm), 240),
            &note(rm),
            &PenRegistry::builtin(),
            &FontSet::default(),
            None,
        )
        .unwrap();
    }
    assert_eq!(files_in(dir.path()), 6, "every thumbnail is on disk");
    let rm = fixtures::dense_page(0, 200);
    let k = key(0, Hash::of(&rm), 240);
    let empty_key = key(1, Hash::of(&fixtures::dense_page(1, 200)), 240);
    for entry in walkdir(dir.path()) {
        let bytes: &[u8] = if entry == path_of(dir.path(), &empty_key) {
            b""
        } else {
            b"not a png"
        };
        std::fs::write(entry, bytes).unwrap();
    }
    let fresh = Thumbnailer::new(dir.path().to_owned(), 600_000);
    assert!(fresh.get(&k).is_none());
    assert!(
        !path_of(dir.path(), &k).exists(),
        "a corrupt file is deleted"
    );
    assert!(
        fresh.get(&empty_key).is_none(),
        "an empty file (a crash after the rename) is a miss"
    );
    assert!(!path_of(dir.path(), &empty_key).exists());
    assert_eq!(files_in(dir.path()), 4, "the others are untouched");
}

#[test]
fn ten_thumbnails_of_a_2400_page_pdf_touch_only_those_pages() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("big.pdf");
    std::fs::write(&src, pl_testkit::pdf::text_pdf(2400, 612.0, 792.0, 8)).unwrap();
    let cache = dir.path().join("thumbs");
    let t = Thumbnailer::new(cache.clone(), 32 << 20);
    let start = std::time::Instant::now();
    for n in [0_u32, 1, 2, 3, 4, 1195, 1196, 2397, 2398, 2399] {
        let mut page = note(Vec::new());
        page.rm_bytes = None;
        page.desc.geometry = PageGeometry::pdf_backed(
            n,
            &PdfPageBox {
                crop_w_pt: 612.0,
                crop_h_pt: 792.0,
                rotate: 0,
            },
        );
        page.desc.background = Background::Pdf {
            source: Hash::of(b"big"),
            page: n,
        };
        let k = key(
            u128::from(n) + 10,
            thumb_content_hash(None, &page.desc.background, None, false, 1),
            160,
        );
        t.make(
            k,
            &page,
            &PenRegistry::builtin(),
            &FontSet::default(),
            Some(&src),
        )
        .unwrap();
    }
    assert_eq!(files_in(&cache), 10);
    assert!(
        start.elapsed().as_secs() < 20,
        "debug build, the source opened once: {:?}",
        start.elapsed()
    );
}

#[test]
fn the_file_is_the_sha256_of_the_key_under_its_first_two_hex_digits() {
    let dir = tempfile::tempdir().unwrap();
    let rm = fixtures::dense_page(4, 100);
    let k = key(7, Hash::of(&rm), 128);
    let t = Thumbnailer::new(dir.path().to_owned(), THUMB_BUDGET);
    t.make(
        k,
        &note(rm),
        &PenRegistry::builtin(),
        &FontSet::default(),
        None,
    )
    .unwrap();
    assert_eq!(walkdir(dir.path()), vec![path_of(dir.path(), &k)]);
    assert_eq!(THUMB_BUDGET, 32 << 20);
}

#[test]
fn nothing_is_created_until_a_thumbnail_is_made() {
    let dir = tempfile::tempdir().unwrap();
    let cache = dir.path().join("thumbs");
    let t = Thumbnailer::new(cache.clone(), THUMB_BUDGET);
    assert!(t.get(&key(1, Hash::of(b"x"), 240)).is_none());
    t.set_mode(pl_render::pool::MemoryMode::Hidden);
    assert!(!cache.exists(), "new, get and set_mode create no directory");
}

#[test]
fn the_cache_directories_and_files_are_owner_only() {
    let dir = tempfile::tempdir().unwrap();
    let cache = dir.path().join("account").join("thumbs");
    let t = Thumbnailer::new(cache.clone(), THUMB_BUDGET);
    let rm = fixtures::dense_page(5, 100);
    let k = key(1, Hash::of(&rm), 128);
    t.make(
        k,
        &note(rm),
        &PenRegistry::builtin(),
        &FontSet::default(),
        None,
    )
    .unwrap();
    let file = path_of(&cache, &k);
    assert_eq!(mode(&cache), 0o700, "the cache directory");
    assert_eq!(mode(file.parent().unwrap()), 0o700, "the shard directory");
    assert_eq!(mode(&file), 0o600, "the thumbnail");

    // A cache directory that exists with wider permissions is tightened when written to.
    let open = dir.path().join("open");
    std::fs::create_dir(&open).unwrap();
    std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o755)).unwrap();
    let t = Thumbnailer::new(open.clone(), THUMB_BUDGET);
    let rm = fixtures::dense_page(6, 100);
    let k = key(2, Hash::of(&rm), 128);
    std::fs::create_dir(path_of(&open, &k).parent().unwrap()).unwrap();
    std::fs::set_permissions(
        path_of(&open, &k).parent().unwrap(),
        std::fs::Permissions::from_mode(0o775),
    )
    .unwrap();
    t.make(
        k,
        &note(rm),
        &PenRegistry::builtin(),
        &FontSet::default(),
        None,
    )
    .unwrap();
    assert_eq!(mode(&open), 0o700);
    assert_eq!(mode(path_of(&open, &k).parent().unwrap()), 0o700);
    assert_eq!(mode(&path_of(&open, &k)), 0o600);
}

#[test]
fn a_cache_that_cannot_be_written_still_returns_the_thumbnail() {
    // The cache "directory" is a regular file, so nothing can be created under it, whoever runs
    // the test (spec §13.1, disk full: the library view must not break).
    let dir = tempfile::tempdir().unwrap();
    let blocked = dir.path().join("thumbs");
    std::fs::write(&blocked, b"a file").unwrap();
    let t = Thumbnailer::new(blocked.clone(), THUMB_BUDGET);
    let rm = fixtures::dense_page(3, 100);
    let k = key(1, Hash::of(&rm), 128);
    let made = t
        .make(
            k,
            &note(rm),
            &PenRegistry::builtin(),
            &FontSet::default(),
            None,
        )
        .unwrap();
    assert!(Arc::ptr_eq(&t.get(&k).unwrap(), &made), "kept in memory");
    assert_eq!(std::fs::read(&blocked).unwrap(), b"a file");
    assert!(Thumbnailer::new(blocked, THUMB_BUDGET).get(&k).is_none());
}

#[test]
fn a_memory_hit_does_not_read_the_disk_and_a_zero_budget_always_does() {
    let dir = tempfile::tempdir().unwrap();
    let rm = fixtures::dense_page(8, 100);
    let k = key(1, Hash::of(&rm), 128);
    let (pens, fonts) = (PenRegistry::builtin(), FontSet::default());

    let t = Thumbnailer::new(dir.path().to_owned(), THUMB_BUDGET);
    let made = t.make(k, &note(rm.clone()), &pens, &fonts, None).unwrap();
    std::fs::remove_file(path_of(dir.path(), &k)).unwrap();
    assert!(Arc::ptr_eq(&t.get(&k).unwrap(), &made), "memory hit");
    assert!(
        Thumbnailer::new(dir.path().to_owned(), THUMB_BUDGET)
            .get(&k)
            .is_none()
    );

    let none = Thumbnailer::new(dir.path().to_owned(), 0);
    let made = none.make(k, &note(rm), &pens, &fonts, None).unwrap();
    let first = none.get(&k).unwrap();
    assert!(!Arc::ptr_eq(&first, &made), "nothing is kept in memory");
    assert_eq!(first.data, made.data, "but the disk serves it");
}

#[test]
fn a_valid_png_under_another_keys_name_is_a_miss_and_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let rm = fixtures::dense_page(9, 100);
    let k = key(1, Hash::of(&rm), 240);
    let t = Thumbnailer::new(dir.path().to_owned(), THUMB_BUDGET);
    t.make(
        k,
        &note(rm),
        &PenRegistry::builtin(),
        &FontSet::default(),
        None,
    )
    .unwrap();
    // The 240 px picture where the 200 px one of the same page would be.
    let other = ThumbKey { width_px: 200, ..k };
    let path = path_of(dir.path(), &other);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::copy(path_of(dir.path(), &k), &path).unwrap();
    let fresh = Thumbnailer::new(dir.path().to_owned(), THUMB_BUDGET);
    assert!(fresh.get(&other).is_none(), "the width does not match");
    assert!(!path.exists());
    assert!(fresh.get(&k).is_some(), "the right file still reads");
}

#[test]
fn a_failed_render_stores_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let mut page = note(Vec::new());
    page.rm_bytes = None;
    page.desc.background = Background::Pdf {
        source: Hash::of(b"missing"),
        page: 0,
    };
    let k = key(1, Hash::of(b"missing"), 128);
    let t = Thumbnailer::new(dir.path().to_owned(), THUMB_BUDGET);
    let err = t.make(k, &page, &PenRegistry::builtin(), &FontSet::default(), None);
    assert!(err.is_err(), "a PDF page needs its source");
    let zero = ThumbKey { width_px: 0, ..k };
    assert!(
        t.make(
            zero,
            &note(Vec::new()),
            &PenRegistry::builtin(),
            &FontSet::default(),
            None
        )
        .is_err()
    );
    assert!(t.get(&k).is_none() && t.get(&zero).is_none());
    assert_eq!(files_in(dir.path()), 0);
}

#[test]
fn typed_text_and_methods_templates_are_left_out_and_builtin_templates_drawn() {
    // Open decision #31 (OD-E5-2): library thumbnails draw ink, PDF pages and built-in
    // templates; typed text and Methods templates exist only for an open page.
    let dir = tempfile::tempdir().unwrap();
    let t = Thumbnailer::new(dir.path().to_owned(), THUMB_BUDGET);
    let (pens, fonts) = (PenRegistry::builtin(), FontSet::default());
    let rm = fixtures::dense_page(11, 300);
    let base = note(rm.clone());
    let plain = t
        .make(key(1, Hash::of(b"plain"), 240), &base, &pens, &fonts, None)
        .unwrap();

    let mut typed = base.clone();
    typed.text = vec![TextLine {
        x: -500.0,
        baseline_y: 300.0,
        size_px: 96.0,
        font: FontFace::PlexBold,
        text: "Synthetic typed line".to_owned(),
        strike: false,
    }];
    assert_ne!(
        render_page_cpu(&typed, &pens, &fonts, None, 240)
            .unwrap()
            .data,
        plain.data,
        "the text would be visible"
    );
    let made = t
        .make(key(2, Hash::of(b"typed"), 240), &typed, &pens, &fonts, None)
        .unwrap();
    assert_eq!(made.data, plain.data, "typed text is left out");
    assert_eq!(typed.text.len(), 1, "the caller's page is not changed");

    let prims = builtin_template("P Lines medium", NOTE_W, NOTE_H);
    let mut methods = base.clone();
    methods.desc.background = Background::Template(TemplateRef::Methods(Hash::of(b"methods")));
    methods.template = Some(prims.clone());
    assert_ne!(
        render_page_cpu(&methods, &pens, &fonts, None, 240)
            .unwrap()
            .data,
        plain.data
    );
    let made = t
        .make(
            key(3, Hash::of(b"methods"), 240),
            &methods,
            &pens,
            &fonts,
            None,
        )
        .unwrap();
    assert_eq!(made.data, plain.data, "a Methods template is left out");

    let mut builtin = base;
    builtin.desc.background =
        Background::Template(TemplateRef::Builtin("P Lines medium".to_owned()));
    builtin.template = Some(prims);
    let made = t
        .make(
            key(4, Hash::of(b"builtin"), 240),
            &builtin,
            &pens,
            &fonts,
            None,
        )
        .unwrap();
    assert_ne!(made.data, plain.data, "a built-in template is drawn");
    assert_eq!(
        made.data,
        render_page_cpu(&builtin, &pens, &fonts, None, 240)
            .unwrap()
            .data
    );
}

#[test]
fn concurrent_makes_of_one_key_leave_one_complete_file() {
    let dir = tempfile::tempdir().unwrap();
    let t = Thumbnailer::new(dir.path().to_owned(), THUMB_BUDGET);
    let rm = fixtures::dense_page(12, 400);
    let k = key(1, Hash::of(&rm), 240);
    let page = note(rm);
    let (pens, fonts) = (PenRegistry::builtin(), FontSet::default());
    let made: Vec<Arc<_>> = std::thread::scope(|s| {
        let handles: Vec<_> = (0..4)
            .map(|_| s.spawn(|| t.make(k, &page, &pens, &fonts, None).unwrap()))
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    assert_eq!(
        walkdir(dir.path()),
        vec![path_of(dir.path(), &k)],
        "one file, no .part left"
    );
    let read = Thumbnailer::new(dir.path().to_owned(), THUMB_BUDGET)
        .get(&k)
        .unwrap();
    for m in &made {
        assert_eq!(m.data, read.data);
    }
}

#[test]
fn a_thumbnailer_is_shared_across_threads() {
    fn shared<T: Send + Sync>() {}
    shared::<Thumbnailer>();
    shared::<ThumbKey>();
}
