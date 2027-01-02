// SPDX-License-Identifier: AGPL-3.0-or-later
//! Task C9: thumbnails (LIB-12, spec §8.3), lazy at 2,400 pages.

use std::collections::HashSet;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use pl_format::fixtures;
use pl_format::ids::{DocId, Hash, PageId};
use pl_render::export::{ExportPage, RgbaImage, render_page_cpu};
use pl_render::geom::{
    Background, DocKey, NOTE_H, NOTE_W, PageDescriptor, PageGeometry, PdfPageBox, TemplateRef,
};
use pl_render::pens::PenRegistry;
use pl_render::template_draw::builtin_template;
use pl_render::thumbs::{
    THUMB_BUDGET, THUMB_DISK_BUDGET, ThumbKey, Thumbnailer, thumb_content_hash,
};
use pl_render::vector::{FontFace, FontSet, TextLine};

/// A note page drawing `rm`, its descriptor naming that blob.
fn note(rm: Vec<u8>) -> ExportPage {
    ExportPage {
        desc: PageDescriptor {
            doc: DocKey(1),
            page: PageId(uuid::Uuid::nil()),
            number: 1,
            geometry: PageGeometry::note(NOTE_W, NOTE_H),
            rm: Some(Hash::of(&rm)),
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

/// A note page without a `.rm`.
fn blank() -> ExportPage {
    let mut page = note(Vec::new());
    page.desc.rm = None;
    page.rm_bytes = None;
    page
}

fn version() -> u32 {
    PenRegistry::builtin().version()
}

/// The assets of `page` as the key hashes them.
fn assets(page: &ExportPage) -> Vec<([u8; 16], Hash)> {
    page.images
        .iter()
        .map(|(id, bytes)| (*id, Hash::of(bytes)))
        .collect()
}

/// The key of page `n` showing `page`, `width` pixels wide.
fn key_for(n: u128, page: &ExportPage, width: u32) -> ThumbKey {
    ThumbKey {
        doc: DocId(uuid::Uuid::from_u128(1)),
        page: PageId(uuid::Uuid::from_u128(n)),
        content_hash: thumb_content_hash(&page.desc, &assets(page), page.hide_template, version()),
        width_px: width,
    }
}

/// Files under `dir` other than the cache directory's `CACHEDIR.TAG` (the brief's tests count
/// thumbnails; the tag was added with the disk budget).
fn files_in(dir: &Path) -> usize {
    walk(dir)
}

fn is_tag(e: &std::fs::DirEntry) -> bool {
    e.file_name() == "CACHEDIR.TAG"
}

fn walk(dir: &Path) -> usize {
    std::fs::read_dir(dir)
        .map(|it| {
            it.flatten()
                .filter(|e| !is_tag(e))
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
    for e in std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .filter(|e| !is_tag(e))
    {
        if e.path().is_dir() {
            out.extend(walkdir(&e.path()))
        } else {
            out.push(e.path())
        }
    }
    out.sort();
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

fn make(t: &Thumbnailer, k: ThumbKey, page: &ExportPage) -> Arc<RgbaImage> {
    t.make(k, page, &PenRegistry::builtin(), &FontSet::default(), None)
        .unwrap()
}

#[test]
fn make_renders_once_get_reads_memory_then_disk() {
    let dir = tempfile::tempdir().unwrap();
    let page = note(fixtures::dense_page(2, 3000));
    let k = key_for(1, &page, 240);
    let t = Thumbnailer::new(dir.path().to_owned(), 32 << 20);
    assert!(t.get(&k).is_none(), "nothing exists until it is asked for");
    let made = make(&t, k, &page);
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
    let mut d = note(Vec::new()).desc;
    d.rm = Some(Hash::of(b"rm"));
    d.template = Some("P Lines medium".to_owned());
    d.background = Background::Template(TemplateRef::Builtin("P Lines medium".to_owned()));
    let image = ([7; 16], Hash::of(b"png"));
    let h = |d: &PageDescriptor, assets: &[([u8; 16], Hash)], hide: bool, v: u32| {
        thumb_content_hash(d, assets, hide, v)
    };
    let base = h(&d, &[image], false, 1);
    assert_eq!(base, h(&d.clone(), &[image], false, 1));
    let changed = |f: &dyn Fn(&mut PageDescriptor)| {
        let mut d2 = d.clone();
        f(&mut d2);
        h(&d2, &[image], false, 1)
    };
    let all = [
        changed(&|d| d.rm = Some(Hash::of(b"rm2"))),
        changed(&|d| d.rm = None),
        changed(&|d| d.template = Some("P Grid small".to_owned())),
        changed(&|d| {
            d.background = Background::Template(TemplateRef::Builtin("P Grid small".to_owned()))
        }),
        changed(&|d| d.geometry = PageGeometry::note(NOTE_W, NOTE_H * 2.0)),
        changed(&|d| d.geometry.width_pt += 1.0),
        changed(&|d| d.geometry.to_pdf[4] += 0.5),
        h(&d, &[image], true, 1),
        h(&d, &[image], false, 2),
        h(&d, &[], false, 1),
        h(&d, &[([7; 16], Hash::of(b"other png"))], false, 1),
        h(&d, &[([8; 16], image.1)], false, 1),
    ];
    for (i, other) in all.iter().enumerate() {
        assert_ne!(base, *other, "change {i}");
    }
    let two = [image, ([1; 16], Hash::of(b"b"))];
    assert_eq!(
        h(&d, &two, false, 1),
        h(&d, &[two[1], two[0], two[1]], false, 1),
        "the asset order and repeats do not matter"
    );
    assert_eq!(
        changed(&|d| d.number = 9),
        base,
        "the page's position does not change its picture"
    );
}

#[test]
fn backgrounds_and_names_never_share_a_content_hash() {
    let h = |bg: Background, t: Option<&str>| {
        let mut d = blank().desc;
        d.background = bg;
        d.template = t.map(str::to_owned);
        thumb_content_hash(&d, &[], false, 1)
    };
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
    let mut zero = blank().desc;
    zero.rm = Some(Hash([0; 32]));
    assert_ne!(
        thumb_content_hash(&zero, &[], false, 1),
        thumb_content_hash(&blank().desc, &[], false, 1),
        "a page without a .rm is not a page whose .rm hash is all zeros"
    );
}

#[test]
fn a_small_memory_budget_still_keeps_every_thumbnail_on_disk_and_a_corrupt_file_is_a_miss() {
    let dir = tempfile::tempdir().unwrap();
    let t = Thumbnailer::new(dir.path().to_owned(), 600_000); // about two 240 × 320 thumbnails
    let pages: Vec<ExportPage> = (0..6).map(|i| note(fixtures::dense_page(i, 200))).collect();
    let keys: Vec<ThumbKey> = pages
        .iter()
        .enumerate()
        .map(|(i, p)| key_for(i as u128, p, 240))
        .collect();
    for (k, p) in keys.iter().zip(&pages) {
        make(&t, *k, p);
    }
    assert_eq!(files_in(dir.path()), 6, "every thumbnail is on disk");
    let (k, empty_key) = (keys[0], keys[1]);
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
        let mut page = blank();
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
        let k = ThumbKey {
            doc: DocId(uuid::Uuid::from_u128(1)),
            page: PageId(uuid::Uuid::from_u128(u128::from(n) + 10)),
            content_hash: thumb_content_hash(&page.desc, &[], false, version()),
            width_px: 160,
        };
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
    let page = note(fixtures::dense_page(4, 100));
    let k = key_for(7, &page, 128);
    let t = Thumbnailer::new(dir.path().to_owned(), THUMB_BUDGET);
    make(&t, k, &page);
    assert_eq!(walkdir(dir.path()), vec![path_of(dir.path(), &k)]);
    assert_eq!(THUMB_BUDGET, 32 << 20);
}

#[test]
fn nothing_is_created_until_a_thumbnail_is_made() {
    let dir = tempfile::tempdir().unwrap();
    let cache = dir.path().join("thumbs");
    let t = Thumbnailer::new(cache.clone(), THUMB_BUDGET);
    assert!(t.get(&key_for(1, &blank(), 240)).is_none());
    t.set_mode(pl_render::pool::MemoryMode::Hidden);
    assert!(!cache.exists(), "new, get and set_mode create no directory");
}

#[test]
fn the_cache_directories_and_files_are_owner_only() {
    let dir = tempfile::tempdir().unwrap();
    let cache = dir.path().join("account").join("thumbs");
    let t = Thumbnailer::new(cache.clone(), THUMB_BUDGET);
    let page = note(fixtures::dense_page(5, 100));
    let k = key_for(1, &page, 128);
    make(&t, k, &page);
    let file = path_of(&cache, &k);
    assert_eq!(mode(&cache), 0o700, "the cache directory");
    assert_eq!(mode(file.parent().unwrap()), 0o700, "the shard directory");
    assert_eq!(mode(&file), 0o600, "the thumbnail");
    assert_eq!(mode(&cache.join("CACHEDIR.TAG")), 0o600, "the tag");

    // An empty cache directory that exists with wider permissions is taken and tightened; so is
    // a shard directory widened since.
    let open = dir.path().join("open");
    std::fs::create_dir(&open).unwrap();
    std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o755)).unwrap();
    let t = Thumbnailer::new(open.clone(), 0);
    let page = note(fixtures::dense_page(6, 100));
    let k = key_for(2, &page, 128);
    make(&t, k, &page);
    assert_eq!(mode(&open), 0o700);
    let shard = path_of(&open, &k).parent().unwrap().to_owned();
    std::fs::set_permissions(&shard, std::fs::Permissions::from_mode(0o775)).unwrap();
    make(&t, k, &page);
    assert_eq!(mode(&shard), 0o700);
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
    let page = note(fixtures::dense_page(3, 100));
    let k = key_for(1, &page, 128);
    let made = make(&t, k, &page);
    assert!(Arc::ptr_eq(&t.get(&k).unwrap(), &made), "kept in memory");
    assert_eq!(std::fs::read(&blocked).unwrap(), b"a file");
    assert!(Thumbnailer::new(blocked, THUMB_BUDGET).get(&k).is_none());
}

#[test]
fn a_directory_with_other_contents_is_never_tagged_written_or_changed() {
    // A home directory or a blob store given by mistake: files at the root, a two-hex directory
    // with a blob in it, and files named like Paperline's own.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(root.join(".bashrc"), b"export X=1\n").unwrap();
    std::fs::create_dir(root.join("ab")).unwrap();
    let blob = format!("ab{}", "0".repeat(60));
    std::fs::write(root.join("ab").join(&blob), b"blob").unwrap();
    let lookalike = format!("ab{}.png", "1".repeat(62));
    std::fs::write(root.join("ab").join(&lookalike), b"not ours").unwrap();
    let before: Vec<(PathBuf, Vec<u8>)> = walkdir(root)
        .into_iter()
        .map(|p| {
            let bytes = std::fs::read(&p).unwrap();
            (p, bytes)
        })
        .collect();

    let t = Thumbnailer::new(root.to_owned(), THUMB_BUDGET);
    let page = note(fixtures::dense_page(15, 100));
    let k = key_for(1, &page, 128);
    let made = make(&t, k, &page);
    assert!(
        Arc::ptr_eq(&t.get(&k).unwrap(), &made),
        "served from memory"
    );
    make(&t, key_for(2, &page, 128), &page);
    let after: Vec<(PathBuf, Vec<u8>)> = walkdir(root)
        .into_iter()
        .map(|p| {
            let bytes = std::fs::read(&p).unwrap();
            (p, bytes)
        })
        .collect();
    assert_eq!(after, before, "nothing written, deleted or changed");
    assert!(!root.join("CACHEDIR.TAG").exists(), "never tagged");
    assert_eq!(std::fs::read_dir(root).unwrap().count(), 2);
}

#[test]
fn a_memory_hit_does_not_read_the_disk_and_a_zero_budget_always_does() {
    let dir = tempfile::tempdir().unwrap();
    let page = note(fixtures::dense_page(8, 100));
    let k = key_for(1, &page, 128);

    let t = Thumbnailer::new(dir.path().to_owned(), THUMB_BUDGET);
    let made = make(&t, k, &page);
    std::fs::remove_file(path_of(dir.path(), &k)).unwrap();
    assert!(Arc::ptr_eq(&t.get(&k).unwrap(), &made), "memory hit");
    assert!(
        Thumbnailer::new(dir.path().to_owned(), THUMB_BUDGET)
            .get(&k)
            .is_none()
    );

    let none = Thumbnailer::new(dir.path().to_owned(), 0);
    let made = make(&none, k, &page);
    let first = none.get(&k).unwrap();
    assert!(!Arc::ptr_eq(&first, &made), "nothing is kept in memory");
    assert_eq!(first.data, made.data, "but the disk serves it");
}

#[test]
fn a_valid_png_under_another_keys_name_is_a_miss_and_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let page = note(fixtures::dense_page(9, 100));
    let k = key_for(1, &page, 240);
    let t = Thumbnailer::new(dir.path().to_owned(), THUMB_BUDGET);
    make(&t, k, &page);
    // The 240 px picture where the 200 px one of the same page would be.
    let other = ThumbKey { width_px: 200, ..k };
    let path = path_of(dir.path(), &other);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::copy(path_of(dir.path(), &k), &path).unwrap();
    let fresh = Thumbnailer::new(dir.path().to_owned(), THUMB_BUDGET);
    assert!(fresh.get(&other).is_none(), "the file names another key");
    assert!(!path.exists());
    assert!(fresh.get(&k).is_some(), "the right file still reads");
}

#[test]
fn the_same_rm_on_another_geometry_is_another_thumbnail() {
    let dir = tempfile::tempdir().unwrap();
    let t = Thumbnailer::new(dir.path().to_owned(), THUMB_BUDGET);
    let page = note(fixtures::dense_page(16, 200));
    let mut tall = page.clone();
    tall.desc.geometry = PageGeometry::note(NOTE_W, NOTE_H * 1.5);
    let (k, k_tall) = (key_for(1, &page, 240), key_for(1, &tall, 240));
    assert_ne!(k, k_tall, "same page and .rm, another size: another key");
    assert_eq!(make(&t, k, &page).height, 320);
    assert_eq!(make(&t, k_tall, &tall).height, 480);
    let fresh = Thumbnailer::new(dir.path().to_owned(), THUMB_BUDGET);
    assert_eq!(fresh.get(&k).unwrap().height, 320);
    assert_eq!(fresh.get(&k_tall).unwrap().height, 480);
}

#[test]
fn a_disk_file_of_the_wrong_height_is_rejected_and_rendered_again() {
    let dir = tempfile::tempdir().unwrap();
    let t = Thumbnailer::new(dir.path().to_owned(), 0);
    let page = note(fixtures::dense_page(17, 200));
    let mut tall = page.clone();
    tall.desc.geometry = PageGeometry::note(NOTE_W, NOTE_H * 1.5);
    let (k, k_tall) = (key_for(1, &page, 240), key_for(1, &tall, 240));
    make(&t, k, &page);
    make(&t, k_tall, &tall);
    // A 240 × 480 picture under the 240 × 320 thumbnail's name.
    std::fs::copy(path_of(dir.path(), &k_tall), path_of(dir.path(), &k)).unwrap();
    assert!(t.get(&k).is_none(), "rejected");
    assert!(!path_of(dir.path(), &k).exists(), "and deleted");
    assert_eq!(make(&t, k, &page).height, 320);
    assert_eq!(t.get(&k).unwrap().height, 320, "rendered and written again");
}

#[test]
fn incomplete_inputs_are_returned_but_never_cached() {
    let dir = tempfile::tempdir().unwrap();
    let t = Thumbnailer::new(dir.path().to_owned(), THUMB_BUDGET);
    let page = note(fixtures::dense_page(18, 200));
    let ink_less = render_page_cpu(
        &blank(),
        &PenRegistry::builtin(),
        &FontSet::default(),
        None,
        128,
    )
    .unwrap();

    // The descriptor names a .rm whose bytes have not arrived (payloads are fetched lazily): the
    // key is the complete page's.
    let mut no_bytes = page.clone();
    no_bytes.rm_bytes = None;
    let k = key_for(1, &no_bytes, 128);
    assert_eq!(k, key_for(1, &page, 128));
    let made = make(&t, k, &no_bytes);
    assert_eq!(made.data, ink_less.data, "drawn without ink");
    assert!(t.get(&k).is_none(), "and kept nowhere");
    // Bytes that are not the blob the descriptor names.
    let mut wrong = page.clone();
    wrong.rm_bytes = Some(Arc::from(fixtures::dense_page(19, 200)));
    make(&t, key_for(2, &wrong, 128), &wrong);
    assert!(t.get(&key_for(2, &wrong, 128)).is_none());
    // A key that does not describe the page (another pen-model version).
    let mut stale = key_for(3, &page, 128);
    stale.content_hash = thumb_content_hash(&page.desc, &[], false, version() + 1);
    make(&t, stale, &page);
    assert!(t.get(&stale).is_none());
    // A page whose .rm places an image asset it does not carry.
    let rm = fixtures::image_page(3);
    let no_asset = note(rm.clone());
    make(&t, key_for(4, &no_asset, 128), &no_asset);
    assert!(t.get(&key_for(4, &no_asset, 128)).is_none());
    assert_eq!(files_in(dir.path()), 0, "none of them is on disk");

    // Once the bytes are there, the same key is made with its ink, kept and written.
    let inked = make(&t, k, &page);
    assert_ne!(inked.data, ink_less.data, "drawn with ink");
    assert!(Arc::ptr_eq(&t.get(&k).unwrap(), &inked));
    let mut with_asset = no_asset;
    with_asset.images = vec![(placed_asset(&rm), Arc::from(small_png()))];
    make(&t, key_for(4, &with_asset, 128), &with_asset);
    assert_eq!(files_in(dir.path()), 2);
    assert_eq!(
        Thumbnailer::new(dir.path().to_owned(), THUMB_BUDGET)
            .get(&k)
            .unwrap()
            .data,
        inked.data
    );
}

#[test]
fn a_failed_render_stores_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let mut page = blank();
    page.desc.background = Background::Pdf {
        source: Hash::of(b"missing"),
        page: 0,
    };
    let k = key_for(1, &page, 128);
    let t = Thumbnailer::new(dir.path().to_owned(), THUMB_BUDGET);
    let err = t.make(k, &page, &PenRegistry::builtin(), &FontSet::default(), None);
    assert!(err.is_err(), "a PDF page needs its source");
    let zero = ThumbKey { width_px: 0, ..k };
    assert!(
        t.make(
            zero,
            &blank(),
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
    let base = note(fixtures::dense_page(11, 300));
    let plain = make(&t, key_for(1, &base, 240), &base);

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
    let made = make(&t, key_for(2, &typed, 240), &typed);
    assert_eq!(made.data, plain.data, "typed text is left out");
    assert_eq!(typed.text.len(), 1, "the caller's page is not changed");

    let prims: std::sync::Arc<[_]> = builtin_template("P Lines medium", NOTE_W, NOTE_H).into();
    let mut methods = base.clone();
    methods.desc.background = Background::Template(TemplateRef::Methods(Hash::of(b"methods")));
    methods.template = Some(prims.clone());
    assert_ne!(
        render_page_cpu(&methods, &pens, &fonts, None, 240)
            .unwrap()
            .data,
        plain.data
    );
    let made = make(&t, key_for(3, &methods, 240), &methods);
    assert_eq!(made.data, plain.data, "a Methods template is left out");

    // Primitives the descriptor does not name are not drawn either: the key could not tell.
    let mut unnamed = base.clone();
    unnamed.template = Some(prims.clone());
    let made = make(&t, key_for(5, &unnamed, 240), &unnamed);
    assert_eq!(
        made.data, plain.data,
        "only the descriptor's template is drawn"
    );

    let mut builtin = base;
    builtin.desc.background =
        Background::Template(TemplateRef::Builtin("P Lines medium".to_owned()));
    let made = make(&t, key_for(4, &builtin, 240), &builtin);
    assert_ne!(made.data, plain.data, "a built-in template is drawn");
    builtin.template = Some(prims);
    assert_eq!(
        made.data,
        render_page_cpu(&builtin, &pens, &fonts, None, 240)
            .unwrap()
            .data,
        "from the descriptor's name, as the caller would evaluate it"
    );
}

#[test]
fn concurrent_makes_of_one_key_leave_one_complete_file() {
    let dir = tempfile::tempdir().unwrap();
    let t = Thumbnailer::new(dir.path().to_owned(), THUMB_BUDGET);
    let page = note(fixtures::dense_page(12, 400));
    let k = key_for(1, &page, 240);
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

#[test]
fn the_cache_directory_is_tagged_for_backup_tools_on_the_first_write() {
    let dir = tempfile::tempdir().unwrap();
    let cache = dir.path().join("thumbs");
    let t = Thumbnailer::new(cache.clone(), THUMB_BUDGET);
    let page = note(fixtures::dense_page(13, 100));
    make(&t, key_for(1, &page, 128), &page);
    let tag = std::fs::read(cache.join("CACHEDIR.TAG")).unwrap();
    assert!(tag.starts_with(b"Signature: 8a477f597d28d172789f06886806bc55\n"));
    assert_eq!(mode(&cache.join("CACHEDIR.TAG")), 0o600);
    assert_eq!(THUMB_DISK_BUDGET, 256 << 20);
}

#[test]
fn a_disk_hit_records_the_access_at_most_once_a_day() {
    let dir = tempfile::tempdir().unwrap();
    let page = note(fixtures::dense_page(14, 100));
    let k = key_for(1, &page, 128);
    make(
        &Thumbnailer::new(dir.path().to_owned(), THUMB_BUDGET),
        k,
        &page,
    );
    let file = path_of(dir.path(), &k);
    let hours = |h: u64| std::time::Duration::from_secs(h * 3600);
    let set = |t: std::time::SystemTime| {
        std::fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(t)
            .unwrap()
    };
    let mtime = || std::fs::metadata(&file).unwrap().modified().unwrap();

    let read_at = std::time::SystemTime::now() - hours(23);
    set(read_at);
    assert!(
        Thumbnailer::new(dir.path().to_owned(), THUMB_BUDGET)
            .get(&k)
            .is_some()
    );
    assert_eq!(mtime(), read_at, "read within the day: no write");

    set(std::time::SystemTime::now() - hours(25));
    let before = std::time::SystemTime::now();
    assert!(
        Thumbnailer::new(dir.path().to_owned(), THUMB_BUDGET)
            .get(&k)
            .is_some()
    );
    assert!(mtime() >= before, "older than a day: the hit is recorded");
}

/// A 4 × 4 RGB PNG in four colours (an image asset for the compositing case).
fn small_png() -> Vec<u8> {
    small_png_with(0, 0)
}

/// [`small_png`] with pixel `at` (0-15) `green_up` levels greener.
fn small_png_with(at: u8, green_up: u8) -> Vec<u8> {
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, 4, 4);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    let data: Vec<u8> = (0..16_u8)
        .flat_map(|i| match (i % 4 < 2, i / 8 == 0) {
            (true, true) => [200, 40, 40],
            (false, true) => [40, 160, 60],
            (true, false) => [30, 60, 200],
            (false, false) => [230, 200, 30],
        })
        .collect();
    let mut data = data;
    data[usize::from(at) * 3 + 1] += green_up;
    enc.write_header().unwrap().write_image_data(&data).unwrap();
    out
}

/// The asset id of the one image `rm` places.
fn placed_asset(rm: &[u8]) -> [u8; 16] {
    let file = pl_format::rm::file::RmFile::parse(rm).unwrap();
    pl_render::ink::tessellate_page(&file.scene().unwrap(), &PenRegistry::builtin(), 0.25, 0).images
        [0]
    .asset
}

/// The golden cases: `(name, width, page, source PDF)`, written into `dir` where they need a file.
fn golden_cases(dir: &Path) -> Vec<(&'static str, u32, ExportPage, Option<PathBuf>)> {
    let mut cases = Vec::new();
    // Each built-in template family on an empty note page, at the library's largest width (512
    // px): at 160 px the 2-unit dots of `Dots` cover no pixel sample.
    for name in [
        "Blank",
        "P Lines medium",
        "P Grid medium",
        "P Grid margin med",
        "P Dots M",
        "P Checklist",
        "P Cornell",
        "P Lined heading",
        "P US Legal",
        "P Dots S bottom",
        "P Day",
    ] {
        assert!(
            pl_render::template_draw::template_names().contains(&name),
            "{name}"
        );
        assert_eq!(
            builtin_template(name, NOTE_W, NOTE_H).is_empty(),
            name == "Blank",
            "{name} draws"
        );
        let mut page = blank();
        page.desc.background = Background::Template(TemplateRef::Builtin(name.to_owned()));
        cases.push((name, 512, page, None));
    }
    // Every pen, colour and width on one page.
    cases.push(("pen matrix", 160, note(fixtures::pen_matrix_page(1)), None));
    // Ink, an image and a template: strokes on either side of a decoded image, over a grid.
    let rm = fixtures::image_page(2);
    let mut page = note(rm.clone());
    page.images = vec![(placed_asset(&rm), Arc::from(small_png()))];
    page.desc.background = Background::Template(TemplateRef::Builtin("P Grid small".to_owned()));
    cases.push(("ink, image, template", 160, page, None));
    // A PDF page under a highlighter stroke, a text highlight and ballpoint strokes.
    let src = dir.join("a.pdf");
    let pdf = pl_testkit::pdf::text_pdf(2, 612.0, 792.0, 3);
    std::fs::write(&src, &pdf).unwrap();
    let doc = fixtures::pdf_shell(3, pdf, 2, &[0]);
    let annotated = doc
        .files
        .iter()
        .find(|(name, _)| name.ends_with(".rm"))
        .map(|(_, bytes)| bytes.clone())
        .unwrap();
    let mut page = note(annotated);
    page.desc.geometry = PageGeometry::pdf_backed(
        0,
        &PdfPageBox {
            crop_w_pt: 612.0,
            crop_h_pt: 792.0,
            rotate: 0,
        },
    );
    page.desc.background = Background::Pdf {
        source: Hash::of(b"a.pdf"),
        page: 0,
    };
    cases.push((
        "PDF page, highlighter, highlight, ink",
        160,
        page,
        Some(src),
    ));
    cases
}

/// Where the golden case "ink, image, template" is in `cases`.
fn composite(cases: &[(&'static str, u32, ExportPage, Option<PathBuf>)]) -> usize {
    cases
        .iter()
        .position(|(name, ..)| *name == "ink, image, template")
        .unwrap()
}

/// The goldens' directory.
fn goldens() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/thumb-goldens")
}

fn golden_file(name: &str) -> PathBuf {
    goldens().join(format!(
        "{}.png",
        name.replace([' ', ','], "-").replace("--", "-")
    ))
}

/// A golden PNG as `(width, height, RGB bytes)`.
fn read_golden(path: &Path) -> (u32, u32, Vec<u8>) {
    let bytes = std::fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut reader = png::Decoder::new(std::io::Cursor::new(bytes))
        .read_info()
        .unwrap();
    let mut buf = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut buf).unwrap();
    assert_eq!(info.color_type, png::ColorType::Rgb);
    buf.truncate(info.buffer_size());
    (info.width, info.height, buf)
}

fn write_golden(path: &Path, img: &RgbaImage) {
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, img.width, img.height);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    enc.set_compression(png::Compression::High);
    let rgb: Vec<u8> = img
        .data
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|p| [p[0], p[1], p[2]])
        .collect();
    enc.write_header().unwrap().write_image_data(&rgb).unwrap();
    std::fs::write(path, out).unwrap();
}

/// How far an image is from a golden.
#[derive(Debug, Clone, Copy)]
struct Distance {
    /// The largest difference of any channel of any pixel.
    max: u8,
    /// The mean difference over every channel of every pixel.
    mean: f64,
    /// Pixels with a channel more than [`PIXEL_LEVELS`] off.
    pixels: usize,
}

/// How far `img` is from a golden; `None` when the sizes differ.
fn distance(img: &RgbaImage, golden: &(u32, u32, Vec<u8>)) -> Option<Distance> {
    if (img.width, img.height) != (golden.0, golden.1) {
        return None;
    }
    let mut out = Distance {
        max: 0,
        mean: 0.0,
        pixels: 0,
    };
    let mut sum = 0_u64;
    for (p, g) in img
        .data
        .as_chunks::<4>()
        .0
        .iter()
        .zip(golden.2.as_chunks::<3>().0)
    {
        let mut worst = 0;
        for c in 0..3 {
            let d = p[c].abs_diff(g[c]);
            worst = worst.max(d);
            sum += u64::from(d);
        }
        out.max = out.max.max(worst);
        if worst > PIXEL_LEVELS {
            out.pixels += 1;
        }
    }
    out.mean = sum as f64 / golden.2.len() as f64;
    Some(out)
}

/// The tolerance of the golden comparison, chosen from measured noise (`measure_golden_noise`,
/// report fix rounds 1 and 2). Shifting every case's page transform by 1e-7 to 1e-6 relative (the
/// scale of libm or compiler differences) moved any channel at most 8 levels, 0.006 on average,
/// and no pixel by more than 8; by 1e-5 at most 8, 0.036 and no pixel. Real changes fail: the
/// `P Dots S` template against `P Dots M` moved 95 levels and 0.886 on average; one source pixel
/// of the composite's image made 12, 16 or 22 levels greener (a change confined to a few hundred
/// pixels) moved 32, 99 or 182 pixels by more than 8.
///
/// The largest difference of any channel.
const MAX_CHANNEL: u8 = 24;
/// The mean difference over every channel.
const MAX_MEAN: f64 = 0.05;
/// A pixel counts as changed when a channel is more than this many levels off.
const PIXEL_LEVELS: u8 = 8;
/// At most this many pixels may change.
const MAX_PIXELS: usize = 16;

fn within(d: Option<Distance>) -> bool {
    d.is_some_and(|d| d.max <= MAX_CHANNEL && d.mean <= MAX_MEAN && d.pixels <= MAX_PIXELS)
}

fn render_cases(dir: &Path) -> Vec<(&'static str, Arc<RgbaImage>)> {
    let t = Thumbnailer::new(dir.join("thumbs"), THUMB_BUDGET);
    golden_cases(dir)
        .into_iter()
        .enumerate()
        .map(|(i, (name, width, page, pdf))| {
            let img = t
                .make(
                    key_for(i as u128, &page, width),
                    &page,
                    &PenRegistry::builtin(),
                    &FontSet::default(),
                    pdf.as_deref(),
                )
                .unwrap();
            assert!(!img.approximated, "{name}");
            (name, img)
        })
        .collect()
}

#[test]
#[ignore = "measurement for choosing the golden tolerance"]
fn measure_golden_noise() {
    let dir = tempfile::tempdir().unwrap();
    let t = Thumbnailer::new(dir.path().join("thumbs"), 0);
    let rgb = |img: &RgbaImage| {
        (
            img.width,
            img.height,
            img.data
                .as_chunks::<4>()
                .0
                .iter()
                .flat_map(|p| [p[0], p[1], p[2]])
                .collect::<Vec<u8>>(),
        )
    };
    // Pixels whose largest channel difference exceeds each threshold.
    let over = |img: &RgbaImage, g: &(u32, u32, Vec<u8>)| -> Vec<usize> {
        [4_u8, 8, 12, 16]
            .iter()
            .map(|&th| {
                img.data
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(g.2.as_chunks::<3>().0)
                    .filter(|(p, q)| (0..3).any(|c| p[c].abs_diff(q[c]) > th))
                    .count()
            })
            .collect()
    };
    let cases = golden_cases(dir.path());
    for (i, (name, width, page, pdf)) in cases.iter().enumerate() {
        let render = |p: &ExportPage, n: u128| {
            t.make(
                key_for(n, p, *width),
                p,
                &PenRegistry::builtin(),
                &FontSet::default(),
                pdf.as_deref(),
            )
            .unwrap()
        };
        let g = rgb(&render(page, i as u128));
        for eps in [1e-7_f32, 1e-6, 1e-5, 1e-4] {
            let mut p = page.clone();
            for v in [0, 1, 2, 3] {
                p.desc.geometry.to_pdf[v] *= 1.0 + eps;
            }
            p.desc.geometry.to_pdf[4] += eps * 10.0;
            p.desc.geometry.to_pdf[5] += eps * 10.0;
            let img = render(&p, 1000 + i as u128);
            eprintln!(
                "{name}: eps {eps:e}: {:?}, pixels over 4/8/12/16: {:?}",
                distance(&img, &g),
                over(&img, &g)
            );
        }
    }
    // Localized changes: one of the image's 16 source pixels moved by `d` in green.
    let (_, width, page, _) = &cases[composite(&cases)];
    let g = rgb(&t
        .make(
            key_for(3000, page, *width),
            page,
            &PenRegistry::builtin(),
            &FontSet::default(),
            None,
        )
        .unwrap());
    for d in [12_u8, 16, 22] {
        let mut p = page.clone();
        p.images = vec![(p.images[0].0, Arc::from(small_png_with(5, d)))];
        let img = t
            .make(
                key_for(3001 + u128::from(d), &p, *width),
                &p,
                &PenRegistry::builtin(),
                &FontSet::default(),
                None,
            )
            .unwrap();
        eprintln!(
            "image pixel 5 green +{d}: {:?}, pixels over 4/8/12/16: {:?}",
            distance(&img, &g),
            over(&img, &g)
        );
    }
}

#[test]
fn thumbnails_match_their_goldens() {
    // A change of what these thumbnails look like (template look-alikes, compositing, pens) leaves
    // their keys as they were, so thumbnails already on disk would go on showing the old drawing
    // unless THUMB_KEY_LAYOUT is bumped. A pen-models.toml change that bumps that file's own
    // version already changes every key: then only the goldens need approving again.
    let dir = tempfile::tempdir().unwrap();
    let approve = std::env::var_os("PL_THUMB_GOLDEN_APPROVE").is_some();
    let rendered = render_cases(dir.path());
    for (i, (a, img_a)) in rendered.iter().enumerate() {
        for (b, img_b) in rendered.iter().skip(i + 1) {
            let rgb = (
                img_b.width,
                img_b.height,
                img_b
                    .data
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .flat_map(|p| [p[0], p[1], p[2]])
                    .collect::<Vec<u8>>(),
            );
            assert!(
                !within(distance(img_a, &rgb)),
                "{a} and {b} must be told apart by the tolerance"
            );
        }
    }
    let mut changed = Vec::new();
    for (name, img) in &rendered {
        let path = golden_file(name);
        if approve {
            write_golden(&path, img);
            continue;
        }
        let d = distance(img, &read_golden(&path));
        if !within(d) {
            changed.push(format!("{name}: {d:?}"));
        }
    }
    assert!(
        changed.is_empty(),
        "thumbnail output changed: bump THUMB_KEY_LAYOUT (the version in the layout tag) and approve the \
         goldens again (PL_THUMB_GOLDEN_APPROVE=1); or, if no drawing code changed, this host's \
         MuPDF build or libm draws differently from the one that approved them beyond the \
         tolerance: then approve them again only. {changed:?}"
    );
}

#[test]
fn a_real_drawing_change_fails_the_golden_comparison() {
    let dir = tempfile::tempdir().unwrap();
    let t = Thumbnailer::new(dir.path().join("thumbs"), 0);
    let draw = |n: u128, page: &ExportPage, width: u32| {
        t.make(
            key_for(n, page, width),
            page,
            &PenRegistry::builtin(),
            &FontSet::default(),
            None,
        )
        .unwrap()
    };
    let template = |name: &str| {
        let mut page = blank();
        page.desc.background = Background::Template(TemplateRef::Builtin(name.to_owned()));
        page
    };
    // Another size of one family, and another family, against the stored goldens.
    for (drawn, golden) in [
        ("P Dots S", "P Dots M"),
        ("P Lines medium", "P Grid medium"),
    ] {
        let d = distance(
            &draw(1, &template(drawn), 512),
            &read_golden(&golden_file(golden)),
        );
        assert!(!within(d), "{drawn} passes for {golden}: {d:?}");
    }
    // The composite without its image.
    let mut cases = golden_cases(dir.path());
    let (name, width, mut page, _) = cases.swap_remove(composite(&cases));
    page.images.clear();
    let d = distance(&draw(2, &page, width), &read_golden(&golden_file(name)));
    assert!(!within(d), "the image is part of the golden: {d:?}");
}

#[test]
fn a_change_confined_to_a_few_hundred_pixels_fails_the_golden_comparison() {
    // One of the composite's 16 image pixels 16 levels greener: within the largest-channel and
    // mean limits, caught by the count of changed pixels.
    let dir = tempfile::tempdir().unwrap();
    let t = Thumbnailer::new(dir.path().join("thumbs"), 0);
    let mut cases = golden_cases(dir.path());
    let (name, width, mut page, _) = cases.swap_remove(composite(&cases));
    page.images = vec![(page.images[0].0, Arc::from(small_png_with(5, 16)))];
    let img = t
        .make(
            key_for(1, &page, width),
            &page,
            &PenRegistry::builtin(),
            &FontSet::default(),
            None,
        )
        .unwrap();
    let d = distance(&img, &read_golden(&golden_file(name))).unwrap();
    assert!(
        d.max <= MAX_CHANNEL && d.mean <= MAX_MEAN,
        "passes the other two limits: {d:?}"
    );
    assert!(d.pixels > MAX_PIXELS && d.pixels < 1000, "{d:?}");
    assert!(!within(Some(d)));
}
