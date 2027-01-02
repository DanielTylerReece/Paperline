// SPDX-License-Identifier: AGPL-3.0-or-later
//! Task C10b: PDF and .rmdoc export (spec §8.10; EXP-01, EXP-03, EXP-04, EXP-05).

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use mupdf::pdf::PdfDocument;
use mupdf::{Document, TextPageFlags};
use pl_format::fixtures;
use pl_format::ids::{Hash, PageId};
use pl_render::error::RenderError;
use pl_render::export::{
    ExportFormat, ExportJob, ExportPage, ExportedFile, FileIdentity, RgbaImage, export,
    export_rmdoc, render_page_cpu,
};
use pl_render::geom::{
    Background, DocKey, NOTE_H, NOTE_W, PageDescriptor, PageGeometry, PdfPageBox, UNITS_PER_PT,
};
use pl_render::pens::PenRegistry;
use pl_render::vector::{FontFace, FontSet, TextLine};
use pl_testkit::pdf;
use zeroize::Zeroizing;

fn page(geometry: PageGeometry, background: Background, rm: Option<Vec<u8>>) -> ExportPage {
    ExportPage {
        desc: PageDescriptor {
            doc: DocKey(1),
            page: PageId(uuid::Uuid::nil()),
            number: 1,
            geometry,
            rm: None,
            template: None,
            background,
        },
        rm_bytes: rm.map(Arc::from),
        template: None,
        text: Vec::new(),
        hide_template: false,
        anchors: Vec::new(),
        images: Vec::new(),
    }
}

fn pdf_page(n: u32, w: f32, h: f32, rotate: u16) -> ExportPage {
    page(
        PageGeometry::pdf_backed(
            n,
            &PdfPageBox {
                crop_w_pt: w,
                crop_h_pt: h,
                rotate,
            },
        ),
        Background::Pdf {
            source: Hash::EMPTY_SHA256,
            page: n,
        },
        None,
    )
}

fn note(rm: Option<Vec<u8>>) -> ExportPage {
    page(PageGeometry::note(NOTE_W, NOTE_H), Background::None, rm)
}

fn job(
    dir: &tempfile::TempDir,
    src: Option<Vec<u8>>,
    pages: Vec<ExportPage>,
    password: Option<&str>,
    keep: bool,
) -> ExportJob {
    let source_pdf = src.map(|b| {
        let p = dir.path().join("src.pdf");
        std::fs::write(&p, b).unwrap();
        p
    });
    ExportJob {
        source_pdf,
        password: password.map(|p| Zeroizing::new(p.to_owned())),
        keep_password: keep,
        pages,
        fonts: FontSet::default(),
        format: ExportFormat::Pdf,
        dest: dir.path().join("out.pdf"),
        replace: FileIdentity::of(&dir.path().join("out.pdf")),
    }
}

fn run(
    dir: &tempfile::TempDir,
    src: Option<Vec<u8>>,
    pages: Vec<ExportPage>,
    password: Option<&str>,
    keep: bool,
) -> PathBuf {
    let job = job(dir, src, pages, password, keep);
    let out = export(
        &job,
        &PenRegistry::builtin(),
        &|_, _| {},
        &AtomicBool::new(false),
    )
    .unwrap();
    // CA41: one `ExportedFile` for the whole PDF.
    assert_eq!(
        out,
        vec![ExportedFile {
            path: dir.path().join("out.pdf"),
            approximated: false,
            incomplete: false
        }]
    );
    out.into_iter().next().unwrap().path
}

fn text(doc: &Document, n: i32) -> String {
    doc.load_page(n)
        .unwrap()
        .to_text_page(TextPageFlags::empty())
        .unwrap()
        .to_text()
        .unwrap()
}

/// Page `n` of the PDF at `path` rasterised to `width` pixels (RGB, white under the page).
fn raster(path: &std::path::Path, n: i32, width: f32) -> mupdf::Pixmap {
    let doc = Document::open(path.to_str().unwrap()).unwrap();
    let pg = doc.load_page(n).unwrap();
    let b = pg.bounds().unwrap();
    let s = width / (b.x1 - b.x0);
    pg.to_pixmap(
        &mupdf::Matrix::new_scale(s, s),
        &mupdf::Colorspace::device_rgb(),
        false,
        true,
    )
    .unwrap()
}

/// The mean absolute difference per RGB channel between a pixmap and a CPU raster of one size.
fn mean_diff(pix: &mupdf::Pixmap, cpu: &RgbaImage) -> f64 {
    assert_eq!((pix.width(), pix.height()), (cpu.width, cpu.height));
    let (stride, n) = (pix.stride() as usize, usize::from(pix.n()));
    let mut diff = 0_u64;
    for y in 0..cpu.height as usize {
        for x in 0..cpu.width as usize {
            for c in 0..3 {
                diff += u64::from(
                    pix.samples()[y * stride + x * n + c]
                        .abs_diff(cpu.data[(y * cpu.width as usize + x) * 4 + c]),
                );
            }
        }
    }
    diff as f64 / f64::from(cpu.width * cpu.height * 3)
}

#[test]
fn grafted_pages_keep_their_text_and_links_and_selected_pages_keep_their_order() {
    let dir = tempfile::tempdir().unwrap();
    let out = run(
        &dir,
        Some(pdf::linked_pdf(1)),
        vec![pdf_page(2, 612.0, 792.0, 0), pdf_page(0, 612.0, 792.0, 0)],
        None,
        false,
    );
    let doc = Document::open(out.to_str().unwrap()).unwrap();
    assert_eq!(doc.page_count().unwrap(), 2);
    assert!(
        text(&doc, 0).starts_with(&format!("{} 3", pdf::PLACEHOLDER)),
        "EXP-04 order"
    );
    assert!(text(&doc, 1).starts_with(&format!("{} 1", pdf::PLACEHOLDER)));
    let links: Vec<_> = doc.load_page(1).unwrap().links().unwrap().collect();
    assert!(
        links.iter().any(|l| l.uri == pdf::LINK_URI),
        "the URI link survived the graft"
    );
}

#[test]
fn an_internal_link_follows_its_page_and_is_dropped_when_that_page_is_not_exported() {
    // linked_pdf: page 0 links to page index 2 and to LINK_URI.
    let dir = tempfile::tempdir().unwrap();
    let out = run(
        &dir,
        Some(pdf::linked_pdf(1)),
        vec![pdf_page(0, 612.0, 792.0, 0), pdf_page(2, 612.0, 792.0, 0)],
        None,
        false,
    );
    let doc = Document::open(out.to_str().unwrap()).unwrap();
    let links: Vec<_> = doc.load_page(0).unwrap().links().unwrap().collect();
    let internal: Vec<_> = links.iter().filter_map(|l| l.dest).collect();
    assert_eq!(internal.len(), 1, "{links:?}");
    assert_eq!(
        internal[0].loc.page_number, 1,
        "source page 2 is output page 1"
    );
    let dir2 = tempfile::tempdir().unwrap();
    let alone = run(
        &dir2,
        Some(pdf::linked_pdf(1)),
        vec![pdf_page(0, 612.0, 792.0, 0)],
        None,
        false,
    );
    let doc = Document::open(alone.to_str().unwrap()).unwrap();
    let links: Vec<_> = doc.load_page(0).unwrap().links().unwrap().collect();
    assert_eq!(links.len(), 1, "only the URI link: {links:?}");
    assert_eq!(links[0].uri, pdf::LINK_URI);
}

#[test]
fn typed_text_is_real_embedded_text_placed_in_page_units_on_a_rotated_page() {
    let dir = tempfile::tempdir().unwrap();
    let mut p = pdf_page(1, 540.0, 696.0, 90);
    p.text = vec![TextLine {
        x: -100.0,
        baseline_y: 1000.0,
        size_px: 64.0,
        font: FontFace::PlexRegular,
        text: "Exported words".to_owned(),
        strike: false,
    }];
    let out = run(
        &dir,
        Some(pdf::rotated_cropped_pdf(1)),
        vec![p],
        None,
        false,
    );
    let bytes = std::fs::read(&out).unwrap();
    assert!(
        bytes.windows(9).any(|w| w == b"/FontFile"),
        "the font is embedded"
    );
    let doc = Document::open(out.to_str().unwrap()).unwrap();
    let pg = doc.load_page(0).unwrap();
    let b = pg.bounds().unwrap();
    assert!(
        ((b.x1 - b.x0) - 696.0).abs() < 0.01 && ((b.y1 - b.y0) - 540.0).abs() < 0.01,
        "displayed size kept"
    );
    assert!(
        text(&doc, 0).contains("Exported words"),
        "selectable text (ToUnicode)"
    );
    // The first glyph's origin, converted back to page units, is where the TextLine put it.
    let tp = pg.to_text_page(TextPageFlags::empty()).unwrap();
    let chars: Vec<_> = tp
        .blocks()
        .flat_map(|bl| bl.lines())
        .flat_map(|l| l.chars())
        .collect();
    let to_units = |p: mupdf::Point| {
        (
            (p.x - b.x0) * UNITS_PER_PT - 696.0 * UNITS_PER_PT / 2.0,
            (p.y - b.y0) * UNITS_PER_PT,
        )
    };
    let origin = chars
        .iter()
        .find(|c| c.char() == Some('E'))
        .unwrap()
        .origin();
    let (x_units, y_units) = to_units(origin);
    assert!(
        (x_units + 100.0).abs() < 2.0 && (y_units - 1000.0).abs() < 2.0,
        "({x_units}, {y_units})"
    );
    // Each later glyph advances by the font's own advance × size, as the CPU path lays it out
    // (not by the PDF's rounded widths): the last 's' starts where those advances put it.
    let font = mupdf::Font::new("Helvetica").unwrap();
    let before_last: f32 = "Exported word"
        .chars()
        .map(|c| {
            font.advance_glyph(font.encode_character(c as i32).unwrap())
                .unwrap()
                * 64.0
        })
        .sum();
    let last = chars
        .iter()
        .rev()
        .find(|c| c.char() == Some('s'))
        .unwrap()
        .origin();
    let (last_x, _) = to_units(last);
    assert!(
        (last_x - (-100.0 + before_last)).abs() < 0.05,
        "{last_x} vs {}",
        -100.0 + before_last
    );
}

#[test]
fn a_note_page_exports_vector_ink_that_rasterises_like_the_cpu_path() {
    let dir = tempfile::tempdir().unwrap();
    let p = note(Some(fixtures::pen_matrix_page(1)));
    let cpu = render_page_cpu(&p, &PenRegistry::builtin(), &FontSet::default(), None, 468).unwrap();
    let out = run(&dir, None, vec![p], None, false);
    let pix = raster(&out, 0, 468.0);
    let mean = mean_diff(&pix, &cpu);
    // Measured 0.20 (fix round 1): a margin, not the brief's 2.0, so a missing pen shows.
    assert!(
        mean < 0.6,
        "PDF raster and CPU raster agree: mean |Δ| = {mean:.3}"
    );
}

#[test]
fn keep_password_re_encrypts_and_otherwise_the_output_is_open() {
    let dir = tempfile::tempdir().unwrap();
    let kept = run(
        &dir,
        Some(pdf::encrypted_pdf("synthetic-pass", 1)),
        vec![pdf_page(0, 612.0, 792.0, 0)],
        Some("synthetic-pass"),
        true,
    );
    let mut doc = Document::open(kept.to_str().unwrap()).unwrap();
    assert!(doc.needs_password().unwrap());
    assert!(!doc.authenticate("wrong").unwrap());
    assert!(doc.authenticate("synthetic-pass").unwrap());
    assert!(text(&doc, 0).starts_with(&format!("{} 1", pdf::PLACEHOLDER)));
    let dir2 = tempfile::tempdir().unwrap();
    let open = run(
        &dir2,
        Some(pdf::encrypted_pdf("synthetic-pass", 1)),
        vec![pdf_page(0, 612.0, 792.0, 0)],
        Some("synthetic-pass"),
        false,
    );
    assert!(
        !Document::open(open.to_str().unwrap())
            .unwrap()
            .needs_password()
            .unwrap()
    );
}

#[test]
fn a_kept_password_carries_the_source_permissions() {
    // A source whose user password allows printing only (its owner password differs).
    let src = PdfDocument::from_copied_bytes(&pdf::text_pdf(1, 612.0, 792.0, 2)).unwrap();
    let mut options = mupdf::pdf::PdfWriteOptions::default();
    options
        .set_encryption(mupdf::pdf::Encryption::Aes256)
        .set_user_password("synthetic-user")
        .set_owner_password("synthetic-owner")
        .set_permissions(mupdf::pdf::Permission::PRINT);
    let mut bytes = Vec::new();
    src.write_to_with_options(&mut bytes, options).unwrap();
    drop(src);
    let dir = tempfile::tempdir().unwrap();
    let out = run(
        &dir,
        Some(bytes),
        vec![pdf_page(0, 612.0, 792.0, 0)],
        Some("synthetic-user"),
        true,
    );
    let mut doc = Document::open(out.to_str().unwrap()).unwrap();
    assert!(doc.authenticate("synthetic-user").unwrap());
    let doc = PdfDocument::try_from(doc).unwrap();
    let p = doc
        .trailer()
        .unwrap()
        .get_dict("Encrypt")
        .unwrap()
        .unwrap()
        .get_dict("P")
        .unwrap()
        .unwrap()
        .as_int()
        .unwrap() as u32;
    let print = mupdf::pdf::Permission::PRINT.bits();
    let copy = mupdf::pdf::Permission::COPY.bits();
    assert!(p & print != 0, "printing stays allowed: {p:#x}");
    assert!(p & copy == 0, "copying stays forbidden: {p:#x}");
}

/// The `/Encrypt` dictionary's `/P` and `/O` of the PDF at `path`, or `None` when it is open.
fn encryption(path: &std::path::Path) -> Option<(u32, Vec<u8>)> {
    let doc = PdfDocument::open(path.to_str().unwrap()).unwrap();
    let e = doc.trailer().unwrap().get_dict("Encrypt").unwrap()?;
    let p = e.get_dict("P").unwrap().unwrap().as_int().unwrap() as u32;
    let o = e.get_dict("O").unwrap().unwrap().as_bytes().unwrap();
    Some((p, o))
}

#[test]
fn an_owner_only_source_keeps_its_permissions_under_a_fresh_owner_password() {
    // A source that opens without a password but allows printing only (owner password set, user
    // password empty). Kept: the export opens without a password, carries the same flags, and its
    // owner password is fresh (not the source's, different on every export). Not kept: open.
    let src = PdfDocument::from_copied_bytes(&pdf::text_pdf(1, 612.0, 792.0, 4)).unwrap();
    let mut options = mupdf::pdf::PdfWriteOptions::default();
    options
        .set_encryption(mupdf::pdf::Encryption::Aes256)
        .set_user_password("")
        .set_owner_password("synthetic-owner")
        .set_permissions(mupdf::pdf::Permission::PRINT);
    let mut bytes = Vec::new();
    src.write_to_with_options(&mut bytes, options).unwrap();
    drop(src);
    let print = mupdf::pdf::Permission::PRINT.bits();
    let copy = mupdf::pdf::Permission::COPY.bits();
    let mut owners = Vec::new();
    // Without a session password, and with the owner password as the session's.
    for password in [None, Some("synthetic-owner")] {
        let dir = tempfile::tempdir().unwrap();
        let out = run(
            &dir,
            Some(bytes.clone()),
            vec![pdf_page(0, 612.0, 792.0, 0)],
            password,
            true,
        );
        let (p, o) = encryption(&out).expect("encrypted");
        let mut doc = Document::open(out.to_str().unwrap()).unwrap();
        assert!(!doc.needs_password().unwrap(), "opens without a password");
        assert!(text(&doc, 0).starts_with(&format!("{} 1", pdf::PLACEHOLDER)));
        assert!(
            !doc.authenticate("synthetic-owner").unwrap(),
            "the source's owner password is not reused"
        );
        assert!(p & print != 0, "printing stays allowed: {p:#x}");
        assert!(p & copy == 0, "copying stays forbidden: {p:#x}");
        owners.push(o);
    }
    assert_ne!(owners[0], owners[1], "a fresh owner password per export");
    let dir = tempfile::tempdir().unwrap();
    let open = run(
        &dir,
        Some(bytes),
        vec![pdf_page(0, 612.0, 792.0, 0)],
        None,
        false,
    );
    assert!(encryption(&open).is_none(), "not kept: unprotected");
}

#[test]
fn an_encrypted_source_cannot_be_kept_or_exported_without_its_password() {
    let dir = tempfile::tempdir().unwrap();
    for keep in [false, true] {
        let job = job(
            &dir,
            Some(pdf::encrypted_pdf("synthetic-pass", 1)),
            vec![pdf_page(0, 612.0, 792.0, 0)],
            None,
            keep,
        );
        let err = export(
            &job,
            &PenRegistry::builtin(),
            &|_, _| {},
            &AtomicBool::new(false),
        )
        .unwrap_err();
        assert!(matches!(err, RenderError::Password), "{err:?}");
        assert!(!dir.path().join("out.pdf").exists());
        assert!(!dir.path().join("out.pdf.part").exists());
    }
    // A kept password applies even when only note pages are exported from a protected document.
    let job = job(
        &dir,
        Some(pdf::encrypted_pdf("synthetic-pass", 1)),
        vec![note(None)],
        Some("synthetic-pass"),
        true,
    );
    export(
        &job,
        &PenRegistry::builtin(),
        &|_, _| {},
        &AtomicBool::new(false),
    )
    .unwrap();
    let doc = Document::open(dir.path().join("out.pdf").to_str().unwrap()).unwrap();
    assert!(doc.needs_password().unwrap());
}

#[test]
fn two_pages_of_a_2400_page_pdf_export_small_and_fast() {
    let dir = tempfile::tempdir().unwrap();
    let start = std::time::Instant::now();
    let out = run(
        &dir,
        Some(pdf::text_pdf(2400, 612.0, 792.0, 5)),
        vec![
            pdf_page(0, 612.0, 792.0, 0),
            pdf_page(2399, 612.0, 792.0, 0),
        ],
        None,
        false,
    );
    assert!(
        std::fs::metadata(&out).unwrap().len() < 200_000,
        "shared resources deduplicated"
    );
    assert!(
        start.elapsed().as_secs() < 30,
        "debug build: {:?}",
        start.elapsed()
    );
}

#[test]
fn rmdoc_export_writes_the_files_byte_identically_in_order() {
    let dir = tempfile::tempdir().unwrap();
    let doc = fixtures::notebook(
        7,
        2,
        &fixtures::PageSpec {
            strokes: 3,
            points_per_stroke: 5,
            layers: 1,
            text: false,
            template: "Blank",
        },
    );
    let mut files = Vec::new();
    for (i, (name, bytes)) in doc.files.iter().enumerate() {
        let p = dir.path().join(format!("blob{i}"));
        std::fs::write(&p, bytes).unwrap();
        files.push((name.clone(), p));
    }
    let dest = dir.path().join("Notebook.rmdoc");
    export_rmdoc(&files, &dest, None).unwrap();
    let back = pl_format::rmdoc::read_rmdoc(&std::fs::read(&dest).unwrap()).unwrap();
    assert_eq!(back, doc.files);
    assert!(!dir.path().join("Notebook.rmdoc.part").exists());
}

#[test]
fn rmdoc_export_of_an_unreadable_file_writes_nothing_and_keeps_an_earlier_bundle() {
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("Notebook.rmdoc");
    std::fs::write(&dest, b"an earlier bundle").unwrap();
    let present = dir.path().join("present");
    std::fs::write(&present, b"synthetic").unwrap();
    let files = vec![
        ("a/one.rm".to_owned(), present),
        ("a/two.rm".to_owned(), dir.path().join("missing")),
    ];
    let err = export_rmdoc(&files, &dest, FileIdentity::of(&dest)).unwrap_err();
    assert!(matches!(err, RenderError::Io(_)), "{err:?}");
    assert!(std::fs::read(&dest).unwrap() == b"an earlier bundle");
    assert!(!dir.path().join("Notebook.rmdoc.part").exists());
}

/// The names in `dir`, sorted.
fn names(dir: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[test]
fn a_pdf_replaces_an_existing_file_only_when_told_to() {
    // E15 review C1: only a save dialog's answer about this very file replaces it.
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("out.pdf");
    std::fs::write(&dest, b"the user's own file").unwrap();
    let mut job = job(&dir, None, vec![note(None)], None, false);
    job.replace = None;
    let run = |job: &ExportJob, drawn: &dyn Fn()| {
        export(
            job,
            &PenRegistry::builtin(),
            &|_, _| drawn(),
            &AtomicBool::new(false),
        )
        .unwrap()
        .remove(0)
        .path
    };
    assert_eq!(run(&job, &|| {}), dir.path().join("out (2).pdf"));
    assert!(std::fs::read(&dest).unwrap() == b"the user's own file");
    // A name that is numbered already goes on counting.
    job.dest = dir.path().join("out (2).pdf");
    assert_eq!(run(&job, &|| {}), dir.path().join("out (3).pdf"));
    // A name taken while the pages are drawn is not replaced either.
    job.dest = dir.path().join("late.pdf");
    let late = job.dest.clone();
    let path = run(&job, &|| {
        std::fs::write(&late, b"written meanwhile").unwrap()
    });
    assert_eq!(path, dir.path().join("late (2).pdf"));
    assert!(std::fs::read(&late).unwrap() == b"written meanwhile");
    assert!(std::fs::read(&path).unwrap().starts_with(b"%PDF"));
    // With the user's yes the file is replaced.
    job.dest = dest.clone();
    job.replace = FileIdentity::of(&dest);
    assert_eq!(run(&job, &|| {}), dest);
    assert!(std::fs::read(&dest).unwrap().starts_with(b"%PDF"));
    assert_eq!(
        names(dir.path()),
        [
            "late (2).pdf",
            "late.pdf",
            "out (2).pdf",
            "out (3).pdf",
            "out.pdf"
        ],
        "no .part file"
    );
}

#[test]
fn an_rmdoc_replaces_an_existing_file_only_when_told_to() {
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("Notebook.rmdoc");
    std::fs::write(&dest, b"the user's own file").unwrap();
    let theirs = dir.path().join("Notebook.rmdoc.part");
    std::fs::write(&theirs, b"an unfinished download").unwrap();
    let blob = dir.path().join("blob");
    std::fs::write(&blob, b"synthetic").unwrap();
    let files = vec![("a/one.rm".to_owned(), blob)];
    let second = export_rmdoc(&files, &dest, None).unwrap();
    assert_eq!(second, dir.path().join("Notebook (2).rmdoc"));
    assert!(std::fs::read(&second).unwrap().starts_with(b"PK"));
    assert!(std::fs::read(&dest).unwrap() == b"the user's own file");
    let agreed = FileIdentity::of(&dest);
    assert!(agreed.is_some());
    assert_eq!(export_rmdoc(&files, &dest, agreed).unwrap(), dest);
    assert!(std::fs::read(&dest).unwrap().starts_with(b"PK"));
    assert!(std::fs::read(&theirs).unwrap() == b"an unfinished download");
    assert_eq!(
        names(dir.path()),
        [
            "Notebook (2).rmdoc",
            "Notebook.rmdoc",
            "Notebook.rmdoc.part",
            "blob"
        ]
    );
}

#[test]
fn a_yes_is_for_the_very_file_the_dialog_asked_about() {
    // E15 re-review R1: the file is swapped for another one of the same name after the yes, before
    // the export starts or while it draws.
    for (late, rmdoc) in [(false, false), (true, false), (false, true)] {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("out.pdf");
        let other = dir.path().join("other");
        std::fs::write(&dest, b"the file the user agreed to replace").unwrap();
        std::fs::write(&other, b"another file").unwrap();
        let job = job(&dir, None, vec![note(None)], None, false);
        assert!(job.replace.is_some());
        let swap = || std::fs::rename(&other, &dest).unwrap();
        if !late {
            swap();
        }
        let path = if rmdoc {
            let blob = dir.path().join("blob");
            std::fs::write(&blob, b"synthetic").unwrap();
            export_rmdoc(&[("a/one.rm".to_owned(), blob)], &dest, job.replace).unwrap()
        } else {
            let drawn = |_, _| {
                if late {
                    swap();
                }
            };
            export(
                &job,
                &PenRegistry::builtin(),
                &drawn,
                &AtomicBool::new(false),
            )
            .unwrap()
            .remove(0)
            .path
        };
        assert_eq!(path, dir.path().join("out (2).pdf"), "{late} {rmdoc}");
        assert!(std::fs::read(&dest).unwrap() == b"another file");
    }
}

#[test]
fn a_symbolic_link_agreed_to_is_replaced_and_its_target_stays() {
    let dir = tempfile::tempdir().unwrap();
    let (dest, target) = (dir.path().join("out.pdf"), dir.path().join("target.pdf"));
    std::fs::write(&target, b"the link's target").unwrap();
    std::os::unix::fs::symlink(&target, &dest).unwrap();
    let run = |job: &ExportJob| {
        export(
            job,
            &PenRegistry::builtin(),
            &|_, _| {},
            &AtomicBool::new(false),
        )
        .unwrap()
        .remove(0)
        .path
    };
    let agreed = job(&dir, None, vec![note(None)], None, false);
    assert_eq!(run(&agreed), dest);
    assert!(std::fs::symlink_metadata(&dest).unwrap().is_file());
    assert!(std::fs::read(&dest).unwrap().starts_with(b"%PDF"));
    assert!(std::fs::read(&target).unwrap() == b"the link's target");
    // A link that leads nowhere is no file to a save dialog: it asks nothing, so nothing is replaced.
    std::fs::remove_file(&dest).unwrap();
    std::os::unix::fs::symlink(dir.path().join("nowhere"), &dest).unwrap();
    let dangling = job(&dir, None, vec![note(None)], None, false);
    assert_eq!(run(&dangling), dir.path().join("out (2).pdf"));
    assert_eq!(
        std::fs::read_link(&dest).unwrap(),
        dir.path().join("nowhere")
    );
}

#[test]
fn a_cancelled_pdf_export_writes_nothing_and_keeps_an_earlier_file() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("out.pdf"), b"an earlier export").unwrap();
    let job = job(&dir, None, vec![note(None), note(None)], None, false);
    let cancel = AtomicBool::new(false);
    let seen = std::cell::Cell::new(Vec::new());
    let err = export(
        &job,
        &PenRegistry::builtin(),
        &|done, total| {
            let mut v = seen.take();
            v.push((done, total));
            seen.set(v);
            cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        },
        &cancel,
    )
    .unwrap_err();
    assert!(matches!(err, RenderError::Cancelled), "{err:?}");
    assert_eq!(
        seen.take(),
        vec![(1, 2)],
        "progress per page, then the check"
    );
    assert_eq!(
        std::fs::read(dir.path().join("out.pdf")).unwrap(),
        b"an earlier export"
    );
    assert!(!dir.path().join("out.pdf.part").exists());
}

#[test]
fn a_pdf_page_whose_document_background_is_hidden_is_blank_at_its_displayed_size() {
    let dir = tempfile::tempdir().unwrap();
    let mut p = pdf_page(1, 540.0, 696.0, 90);
    p.rm_bytes = Some(Arc::from(synthetic_rm(
        vec![line(17, 10.0, &[(-200.0, 600.0), (200.0, 600.0)])],
        Vec::new(),
        true,
    )));
    let out = run(
        &dir,
        Some(pdf::rotated_cropped_pdf(1)),
        vec![p],
        None,
        false,
    );
    let doc = Document::open(out.to_str().unwrap()).unwrap();
    let b = doc.load_page(0).unwrap().bounds().unwrap();
    assert!(((b.x1 - b.x0) - 696.0).abs() < 0.01 && ((b.y1 - b.y0) - 540.0).abs() < 0.01);
    assert!(
        !text(&doc, 0).contains(pdf::PLACEHOLDER),
        "the PDF page is not drawn"
    );
    let pix = raster(&out, 0, 696.0);
    let (stride, n) = (pix.stride() as usize, usize::from(pix.n()));
    // The fineliner at y = 600 units (188 pt) across x = ±200 units from the centre.
    let y = (600.0 / UNITS_PER_PT).round() as usize;
    let x = 348;
    assert!(
        pix.samples()[y * stride + x * n] < 64,
        "the ink is drawn on the blank page"
    );
}

/// A one-page 612 × 792 pt PDF whose page draws `content` (and gets `resources` when given).
fn custom_pdf(content: &[u8], resources: Option<&str>, catalog: Option<&str>) -> Vec<u8> {
    let mut doc = PdfDocument::new();
    let mut page = doc.new_page((612.0, 792.0)).unwrap();
    page.insert_contents(&mut doc, content, true).unwrap();
    if let Some(r) = resources {
        let r = doc.new_object_from_str(r).unwrap();
        page.object().dict_put("Resources", r).unwrap();
    }
    if let Some(c) = catalog {
        let (key, value) = c.split_once(' ').unwrap();
        let value = doc.new_object_from_str(value).unwrap();
        let value = doc.add_object(&value).unwrap();
        doc.catalog().unwrap().dict_put(key, value).unwrap();
    }
    let mut out = Vec::new();
    doc.write_to(&mut out).unwrap();
    out
}

#[test]
fn unbalanced_original_content_leaves_the_overlay_and_the_original_as_drawn() {
    // A fineliner across the middle (y = 1000 units, 318.6 pt from the top) and a typed line, over
    // originals that leave two `q` open (a transform, then a tiny clip and a red fill) or pop two
    // `q` too many before changing the transform and colour; strings, comments and inline image
    // data holding `q`/`Q` must not count. `wrap_contents`' single `q … Q` isolates neither. The
    // overlay must draw untransformed, unclipped and black, and the original as the CPU path draws
    // the source (MuPDF keeps one saved level below a page's content, so the first extra `Q`
    // restores the default state and the square after it is black there too).
    let originals: [&[u8]; 2] = [
        b"q 1 0 0 1 50 50 cm q 0 0 10 10 re W n 1 0 0 rg 0 0 10 10 re f\n",
        b"0 0 1 rg Q Q 0 0 60 60 re f 1 0 0 1 40 40 cm 1 0 0 rg BT (Q q) Tj ET % q\n\
          BI /W 1 /H 1 /CS /G /BPC 8 ID q EI\n",
    ];
    for (k, original) in originals.into_iter().enumerate() {
        let dir = tempfile::tempdir().unwrap();
        let mut p = pdf_page(0, 612.0, 792.0, 0);
        p.rm_bytes = Some(Arc::from(synthetic_rm(
            vec![line(17, 10.0, &[(-500.0, 1000.0), (500.0, 1000.0)])],
            Vec::new(),
            false,
        )));
        p.text = vec![TextLine {
            x: -600.0,
            baseline_y: 1500.0,
            size_px: 64.0,
            font: FontFace::PlexRegular,
            text: "Overlay".to_owned(),
            strike: false,
        }];
        let src = dir.path().join("src.pdf");
        std::fs::write(&src, custom_pdf(original, None, None)).unwrap();
        let cpu = render_page_cpu(
            &p,
            &PenRegistry::builtin(),
            &FontSet::default(),
            Some(&src),
            612,
        )
        .unwrap();
        let out = run(
            &dir,
            Some(std::fs::read(&src).unwrap()),
            vec![p],
            None,
            false,
        );
        let pix = raster(&out, 0, 612.0);
        let (stride, n) = (pix.stride() as usize, usize::from(pix.n()));
        let px = |x: usize, y: usize| {
            let i = y * stride + x * n;
            [pix.samples()[i], pix.samples()[i + 1], pix.samples()[i + 2]]
        };
        let ink = px(306, 319);
        assert!(
            ink.iter().all(|&v| v < 80),
            "original {k}: overlay ink {ink:?}"
        );
        let mean = mean_diff(&pix, &cpu);
        assert!(mean < 0.5, "original {k}: mean |Δ| = {mean:.3}");
        let cpu_square = &cpu.data[(762 * 612 + 30) * 4..][..3];
        assert_eq!(
            px(30, 762),
            cpu_square,
            "original {k} drawn as on the CPU path"
        );
    }
}

#[test]
fn hidden_optional_content_stays_hidden() {
    // A blue square marked with an optional-content group that the document's default
    // configuration turns off: hidden on the CPU path (MuPDF reads the source's /OCProperties),
    // so hidden in the export too.
    let ocg = "<< /Type /OCG /Name (Synthetic layer) >>";
    let mut doc = PdfDocument::new();
    let ocg = doc
        .add_object(&doc.new_object_from_str(ocg).unwrap())
        .unwrap();
    let n = ocg.as_indirect().unwrap();
    let bytes = {
        let mut page = doc.new_page((612.0, 792.0)).unwrap();
        page.insert_contents(
            &mut doc,
            b"/OC /oc1 BDC 0 0 1 rg 100 100 200 200 re f EMC 1 0 0 rg 400 600 50 50 re f\n",
            true,
        )
        .unwrap();
        let res = doc
            .new_object_from_str(&format!("<< /Properties << /oc1 {n} 0 R >> >>"))
            .unwrap();
        page.object().dict_put("Resources", res).unwrap();
        let props = doc
            .new_object_from_str(&format!(
                "<< /OCGs [{n} 0 R] /D << /OFF [{n} 0 R] /Order [{n} 0 R] >> >>"
            ))
            .unwrap();
        doc.catalog()
            .unwrap()
            .dict_put("OCProperties", props)
            .unwrap();
        let mut out = Vec::new();
        doc.write_to(&mut out).unwrap();
        out
    };
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src.pdf");
    std::fs::write(&src, &bytes).unwrap();
    let p = pdf_page(0, 612.0, 792.0, 0);
    let cpu = render_page_cpu(
        &p,
        &PenRegistry::builtin(),
        &FontSet::default(),
        Some(&src),
        612,
    )
    .unwrap();
    let hidden = &cpu.data[((792 - 200) * 612 + 200) * 4..][..3];
    assert_eq!(hidden, [255, 255, 255], "the CPU path hides it");
    let out = run(&dir, Some(bytes), vec![p], None, false);
    let pix = raster(&out, 0, 612.0);
    let i = (792 - 200) * pix.stride() as usize + 200 * usize::from(pix.n());
    assert_eq!(
        &pix.samples()[i..i + 3],
        [255, 255, 255],
        "hidden in the export"
    );
    let shown = (792 - 625) * pix.stride() as usize + 425 * usize::from(pix.n());
    assert_eq!(
        &pix.samples()[shown..shown + 3],
        [255, 0, 0],
        "unmarked content drawn"
    );
}

/// A three-page source with two layers: page 0 draws a blue square in layer A (hidden by default,
/// reached through a form XObject's /OC), page 1 one in layer B, page 2 a red square in no layer.
fn two_layer_source() -> Vec<u8> {
    let mut doc = PdfDocument::new();
    let ocg = |doc: &mut PdfDocument, name: &str| {
        let o = doc
            .new_object_from_str(&format!("<< /Type /OCG /Name ({name}) >>"))
            .unwrap();
        doc.add_object(&o).unwrap()
    };
    let (a, b) = (
        ocg(&mut doc, "Synthetic layer A"),
        ocg(&mut doc, "Synthetic layer B"),
    );
    let (na, nb) = (a.as_indirect().unwrap(), b.as_indirect().unwrap());
    // Page 0: layer A through a form whose dictionary carries /OC.
    let form_dict = doc
        .new_object_from_str(&format!(
            "<< /Type /XObject /Subtype /Form /BBox [0 0 612 792] /OC {na} 0 R >>"
        ))
        .unwrap();
    let form = doc
        .add_stream(
            &mupdf::Buffer::from_copied_bytes(b"0 0 1 rg 100 100 200 200 re f").unwrap(),
            Some(&form_dict),
            false,
        )
        .unwrap();
    let pages: [(&[u8], String); 3] = [
        (
            b"/Fm0 Do\n",
            format!(
                "<< /XObject << /Fm0 {} 0 R >> >>",
                form.as_indirect().unwrap()
            ),
        ),
        (
            b"/OC /ocb BDC 0 0 1 rg 100 100 200 200 re f EMC\n",
            format!("<< /Properties << /ocb {nb} 0 R >> >>"),
        ),
        (b"1 0 0 rg 400 600 50 50 re f\n", "<< >>".to_owned()),
    ];
    for (content, resources) in pages {
        let mut page = doc.new_page((612.0, 792.0)).unwrap();
        page.insert_contents(&mut doc, content, true).unwrap();
        let res = doc.new_object_from_str(&resources).unwrap();
        page.object().dict_put("Resources", res).unwrap();
    }
    let props = doc
        .new_object_from_str(&format!(
            "<< /OCGs [{na} 0 R {nb} 0 R] /D << /Name (Default) /OFF [{na} 0 R] /ON [{nb} 0 R] \
             /Locked [{nb} 0 R] /Order [{na} 0 R [(Group) {nb} 0 R]] >> >>"
        ))
        .unwrap();
    doc.catalog()
        .unwrap()
        .dict_put("OCProperties", props)
        .unwrap();
    let mut out = Vec::new();
    doc.write_to(&mut out).unwrap();
    out
}

#[test]
fn only_the_layers_of_exported_pages_are_carried_and_still_hide() {
    let dir = tempfile::tempdir().unwrap();
    let out = run(
        &dir,
        Some(two_layer_source()),
        vec![pdf_page(0, 612.0, 792.0, 0)],
        None,
        false,
    );
    let bytes = std::fs::read(&out).unwrap();
    let has = |s: &[u8]| bytes.windows(s.len()).any(|w| w == s);
    assert!(has(b"Synthetic layer A"), "layer A carried");
    assert!(
        !has(b"Synthetic layer B"),
        "layer B not carried, not even as a name"
    );
    let doc = PdfDocument::open(out.to_str().unwrap()).unwrap();
    let props = doc
        .catalog()
        .unwrap()
        .get_dict("OCProperties")
        .unwrap()
        .unwrap();
    let len = |key: &str| {
        let d = props.get_dict("D").unwrap().unwrap();
        d.get_dict(key).unwrap().map_or(0, |a| a.len().unwrap())
    };
    assert_eq!(props.get_dict("OCGs").unwrap().unwrap().len().unwrap(), 1);
    assert_eq!(
        (len("OFF"), len("ON"), len("Locked"), len("Order")),
        (1, 0, 0, 1)
    );
    // Layer A is still hidden: the square under it is not drawn.
    let pix = raster(&out, 0, 612.0);
    let i = (792 - 200) * pix.stride() as usize + 200 * usize::from(pix.n());
    assert_eq!(&pix.samples()[i..i + 3], [255, 255, 255], "layer A hidden");
    // A page with no layer carries no /OCProperties at all.
    let dir = tempfile::tempdir().unwrap();
    let out = run(
        &dir,
        Some(two_layer_source()),
        vec![pdf_page(2, 612.0, 792.0, 0)],
        None,
        false,
    );
    let doc = PdfDocument::open(out.to_str().unwrap()).unwrap();
    assert!(
        doc.catalog()
            .unwrap()
            .get_dict("OCProperties")
            .unwrap()
            .is_none()
    );
    assert!(
        !std::fs::read(&out)
            .unwrap()
            .windows(15)
            .any(|w| w == b"Synthetic layer")
    );
}

#[test]
fn a_pdf_export_of_no_pages_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let job = job(&dir, None, Vec::new(), None, false);
    let out = export(
        &job,
        &PenRegistry::builtin(),
        &|_, _| {},
        &AtomicBool::new(false),
    )
    .unwrap();
    assert!(out.is_empty(), "as PNG and SVG");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn typed_text_lands_in_page_units_on_every_rotation() {
    // rotated_cropped_pdf: pages 0 to 3 turn 0, 90, 180 and 270 degrees.
    let dir = tempfile::tempdir().unwrap();
    let pages: Vec<ExportPage> = [0, 90, 180, 270]
        .into_iter()
        .enumerate()
        .map(|(n, rotate)| {
            let mut p = pdf_page(n as u32, 540.0, 696.0, rotate);
            p.text = vec![TextLine {
                x: -100.0,
                baseline_y: 1000.0,
                size_px: 64.0,
                font: FontFace::PlexRegular,
                text: "Turned".to_owned(),
                strike: false,
            }];
            p
        })
        .collect();
    let out = run(&dir, Some(pdf::rotated_cropped_pdf(1)), pages, None, false);
    let doc = Document::open(out.to_str().unwrap()).unwrap();
    for n in 0..4 {
        let pg = doc.load_page(n).unwrap();
        let b = pg.bounds().unwrap();
        let (w, h) = if n % 2 == 0 {
            (540.0, 696.0)
        } else {
            (696.0, 540.0)
        };
        assert!(((b.x1 - b.x0) - w).abs() < 0.01 && ((b.y1 - b.y0) - h).abs() < 0.01);
        let tp = pg.to_text_page(TextPageFlags::empty()).unwrap();
        let origin = tp
            .blocks()
            .flat_map(|bl| bl.lines())
            .flat_map(|l| l.chars())
            .find(|c| c.char() == Some('T'))
            .unwrap()
            .origin();
        let x = (origin.x - b.x0) * UNITS_PER_PT - w * UNITS_PER_PT / 2.0;
        let y = (origin.y - b.y0) * UNITS_PER_PT;
        assert!(
            (x + 100.0).abs() < 2.0 && (y - 1000.0).abs() < 2.0,
            "page {n}: ({x}, {y})"
        );
        assert!(text(&doc, n).contains(&format!("{} {}", pdf::PLACEHOLDER, n + 1)));
    }
}

#[test]
fn a_rich_note_page_rasterises_like_the_cpu_path() {
    // A blue template, translucent and grained pens, an eraser across them, a glyph highlight,
    // typed text with a strike-out and an image asset: every overlay rule of the PDF writer.
    let rm = fixtures::image_page(5);
    let file = pl_format::rm::file::RmFile::parse(&rm).unwrap();
    let asset =
        pl_render::ink::tessellate_page(&file.scene().unwrap(), &PenRegistry::builtin(), 0.25, 0)
            .images[0]
            .asset;
    let mut p = note(Some(synthetic_rm_on(
        rm,
        vec![
            line(17, 6.0, &[(-500.0, 300.0), (500.0, 300.0)]),
            line(18, 4.0, &[(-500.0, 360.0), (0.0, 420.0), (500.0, 360.0)]),
            line(14, 6.0, &[(-500.0, 1000.0), (500.0, 1050.0)]),
            line(12, 6.0, &[(-500.0, 1150.0), (500.0, 1100.0)]),
            line(23, 6.0, &[(-400.0, 1300.0), (400.0, 1350.0)]),
            line(6, 12.0, &[(0.0, 200.0), (0.0, 1500.0)]),
            line(17, 4.0, &[(-500.0, 1600.0), (500.0, 1600.0)]),
        ],
        vec![pl_format::rm::blocks::Glyph {
            start: Some(0),
            length: Some(11),
            color: 9,
            text: "placeholder".to_owned(),
            rects: vec![[-300.0, 1700.0, 400.0, 40.0]],
            argb: Some(0xFF12_3456),
        }],
    )));
    p.template = Some(
        vec![
            pl_format::template::TemplatePrim::Rect {
                x: 0.0,
                y: 0.0,
                w: 1404.0,
                h: 1872.0,
                stroke: None,
                fill: Some(0xC0D8_FFFF),
            },
            pl_format::template::TemplatePrim::Line {
                x0: 100.0,
                y0: 140.0,
                x1: 1304.0,
                y1: 140.0,
                width: 3.0,
                rgba: 0x4060_80FF,
            },
            pl_format::template::TemplatePrim::Circle {
                cx: 702.0,
                cy: 1780.0,
                r: 30.0,
                stroke: Some((2.0, 0x0000_0080)),
                fill: Some(0xFF80_00FF),
            },
        ]
        .into(),
    );
    p.text = vec![TextLine {
        x: -600.0,
        baseline_y: 900.0,
        size_px: 48.0,
        font: FontFace::SerifBold,
        text: "Struck words".to_owned(),
        strike: true,
    }];
    p.images = vec![(asset, Arc::from(png(64, 48)))];
    let pens = PenRegistry::builtin();
    let cpu = render_page_cpu(&p, &pens, &FontSet::default(), None, 702).unwrap();
    assert!(!cpu.approximated);
    let dir = tempfile::tempdir().unwrap();
    let out = run(&dir, None, vec![p], None, false);
    let pix = raster(&out, 0, 702.0);
    let mean = mean_diff(&pix, &cpu);
    // Measured 0.26 (fix round 1: 0.59 before exact colour bytes and padded group boxes); the
    // whole-page mean alone would miss a dropped item.
    assert!(mean < 0.6, "mean |Δ| = {mean:.3}");
    // Each item in its own region (702 px: one pixel per two page units): the PDF matches the CPU
    // raster there (at most `diff`), and the CPU raster really has the item there: it differs from
    // the blue template under it by `contrast` (the erased gap shows the template: none).
    // Measured diffs: 0, 0.86, 0, 0, 2.47, 0, 2.70 and 0.28 (text and grain edges anti-alias
    // differently as text and as interpolated mask images).
    let blue = [0xC0, 0xD8, 0xFF];
    for (name, region, diff, contrast) in [
        ("glyph highlight", [201, 851, 401, 869], 0.5, 30.0..255.0),
        ("image", [203, 202, 499, 398], 1.5, 80.0..255.0),
        ("template circle", [343, 882, 359, 898], 0.5, 80.0..255.0),
        ("template line", [60, 69, 640, 71], 0.5, 50.0..255.0),
        ("struck text", [51, 430, 190, 452], 4.0, 30.0..255.0),
        ("eraser gap", [348, 140, 354, 160], 0.5, 0.0..5.0),
        ("pencil", [60, 495, 340, 520], 4.0, 20.0..255.0),
        (
            "fineliner beside the gap",
            [250, 147, 300, 153],
            1.0,
            50.0..255.0,
        ),
    ] {
        let d = region_diff(&pix, &cpu, region);
        let c = region_contrast(&cpu, region, blue);
        assert!(d < diff, "{name}: PDF differs by {d:.3}");
        assert!(contrast.contains(&c), "{name}: contrast {c:.3}");
    }
}

/// The mean absolute difference per RGB channel inside `[x0, y0, x1, y1)` (pixels).
fn region_diff(pix: &mupdf::Pixmap, cpu: &RgbaImage, r: [usize; 4]) -> f64 {
    let (stride, n) = (pix.stride() as usize, usize::from(pix.n()));
    let mut diff = 0_u64;
    for y in r[1]..r[3] {
        for x in r[0]..r[2] {
            for c in 0..3 {
                diff += u64::from(
                    pix.samples()[y * stride + x * n + c]
                        .abs_diff(cpu.data[(y * cpu.width as usize + x) * 4 + c]),
                );
            }
        }
    }
    diff as f64 / ((r[2] - r[0]) * (r[3] - r[1]) * 3) as f64
}

/// How far the CPU raster is from `rgb` on average inside `[x0, y0, x1, y1)`.
fn region_contrast(cpu: &RgbaImage, r: [usize; 4], rgb: [u8; 3]) -> f64 {
    let mut diff = 0_u64;
    for y in r[1]..r[3] {
        for x in r[0]..r[2] {
            for (c, v) in rgb.iter().enumerate() {
                diff += u64::from(cpu.data[(y * cpu.width as usize + x) * 4 + c].abs_diff(*v));
            }
        }
    }
    diff as f64 / ((r[2] - r[0]) * (r[3] - r[1]) * 3) as f64
}

/// A note page of `pairs` (a short `tool` stroke, an eraser line across it) pairs, 100 to a row.
fn alternating_page(pairs: usize, tool: u32) -> ExportPage {
    let mut lines = Vec::new();
    for k in 0..pairs {
        let x = -650.0 + (k % 100) as f32 * 13.0;
        let y = 100.0 + (k / 100) as f32 * 40.0;
        lines.push(line(
            tool,
            2.0,
            &[(x, y), (x + 4.0, y + 3.0), (x + 1.0, y + 6.0)],
        ));
        lines.push(line(6, 2.0, &[(x, y - 15.0), (x, y + 15.0)]));
    }
    note(Some(synthetic_rm(lines, Vec::new(), false)))
}

#[test]
fn a_page_over_the_eraser_work_budget_is_approximated_and_deep_masks_still_render() {
    // Eraser masks nest 32 deep in a PDF. 4,000 alternating runs need 252,000 eraser fills for an
    // exact plan, over the ~121,000 budget: the masks are merged and the file says so. 1,000 runs
    // (16,128 fills, chunks 32 deep) stay exact, and with grained pencil strokes inside (each its
    // own soft mask, the deepest content there is) MuPDF renders them as the CPU path draws them.
    let pens = PenRegistry::builtin();
    let dir = tempfile::tempdir().unwrap();
    let over = job(&dir, None, vec![alternating_page(4000, 17)], None, false);
    let out = export(&over, &pens, &|_, _| {}, &AtomicBool::new(false)).unwrap();
    assert!(out[0].approximated && !out[0].incomplete, "{out:?}");
    for tool in [17, 14] {
        let dir = tempfile::tempdir().unwrap();
        let exact = alternating_page(1000, tool);
        let cpu = render_page_cpu(&exact, &pens, &FontSet::default(), None, 351).unwrap();
        let out = run(&dir, None, vec![exact], None, false);
        let mean = mean_diff(&raster(&out, 0, 351.0), &cpu);
        assert!(
            mean < 2.0,
            "tool {tool}: nested soft masks render: {mean:.3}"
        );
    }
}

#[test]
fn annotations_of_a_grafted_page_are_kept_without_pulling_in_other_pages() {
    // A 400-page source whose page 3 carries a text note with a back-reference to its page.
    let mut src = PdfDocument::from_copied_bytes(&pdf::text_pdf(400, 612.0, 792.0, 3)).unwrap();
    let page_ref = src.find_page(3).unwrap();
    let mut annot = src
        .new_object_from_str(
            "<< /Type /Annot /Subtype /Text /Rect [100 100 120 120] /Contents (synthetic note) >>",
        )
        .unwrap();
    annot.dict_put("P", page_ref.clone()).unwrap();
    let annot = src.add_object(&annot).unwrap();
    let mut annots = src.new_array().unwrap();
    annots.array_push(annot).unwrap();
    page_ref.clone().dict_put("Annots", annots).unwrap();
    let mut bytes = Vec::new();
    src.write_to(&mut bytes).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let out = run(
        &dir,
        Some(bytes),
        vec![pdf_page(3, 612.0, 792.0, 0)],
        None,
        false,
    );
    let doc = PdfDocument::open(out.to_str().unwrap()).unwrap();
    assert_eq!(doc.page_count().unwrap(), 1);
    let pg = doc.load_pdf_page(0).unwrap();
    let kinds: Vec<_> = pg.annotations().map(|a| a.r#type().unwrap()).collect();
    assert_eq!(kinds, vec![mupdf::pdf::PdfAnnotationType::Text]);
    assert!(
        std::fs::metadata(&out).unwrap().len() < 20_000,
        "no other page came along"
    );
}

/// The `/F1` font of `resources` (a `/Resources` dictionary) resolved: it must be the source's
/// Helvetica, never `null` and never another object.
fn assert_f1_is_helvetica(resources: &mupdf::pdf::PdfObject, what: &str) {
    let f1 = resources
        .get_dict("Font")
        .unwrap()
        .unwrap_or_else(|| panic!("{what}: no /Font"))
        .get_dict("F1")
        .unwrap()
        .unwrap_or_else(|| panic!("{what}: no /F1 (null)"));
    assert!(
        f1.is_dict().unwrap(),
        "{what}: /F1 is not a font dictionary"
    );
    let base = f1
        .get_dict("BaseFont")
        .unwrap()
        .unwrap_or_else(|| panic!("{what}: /F1 names another object (no /BaseFont)"));
    assert_eq!(base.as_name().unwrap(), b"Helvetica", "{what}");
}

#[test]
fn pages_grafted_from_one_shared_resources_object_keep_their_fonts() {
    // pl-testkit's PDFs share one /Resources object between their pages. Each exported page with
    // an overlay gets its own copy of it, and MuPDF rewrites references in place when it
    // renumbers objects on save: a direct /Font dictionary shared by those copies was renumbered
    // once per page and ended as `null`, so viewers other than MuPDF lost the pages' text (found
    // by Task C11a's render demo). The damage needs the font's object number to move on save:
    // here the grafted original resources object, numbered below the font, is dropped once every
    // page has its own copy.
    let dir = tempfile::tempdir().unwrap();
    let pages = [0_u16, 90, 180, 270]
        .into_iter()
        .enumerate()
        .map(|(n, rotate)| {
            let mut p = pdf_page(n as u32, 540.0, 696.0, rotate);
            p.rm_bytes = Some(Arc::from(fixtures::dense_page(1, 200)));
            p
        })
        .collect();
    let out = run(&dir, Some(pdf::rotated_cropped_pdf(1)), pages, None, false);
    let doc = PdfDocument::open(out.to_str().unwrap()).unwrap();
    assert_eq!(doc.page_count().unwrap(), 4);
    for n in 0..4 {
        let res = doc
            .find_page(n)
            .unwrap()
            .get_dict_inheritable("Resources")
            .unwrap()
            .unwrap();
        assert_f1_is_helvetica(&res, &format!("page {n}"));
    }
}

#[test]
fn a_resources_object_shared_with_a_form_of_the_pages_keeps_its_fonts() {
    // Two pages whose one /Resources object is also the /Resources of a form both pages draw
    // (common in real files): after the export the pages' copies and the form's original are all
    // live, and none may lose /F1. The resources also hold two identical ExtGState objects, which
    // the graft numbers before the font (ExtGState sorts before Font) and the save merges: the
    // font's object number moves down on save, which is what turns a direct /Font dictionary
    // shared by several live objects into a wrong or `null` reference (renumbered once per
    // holder). Without an object dropped below the font the renumbering is the identity and the
    // shared dictionary survives by luck.
    let mut src = PdfDocument::from_copied_bytes(&pdf::text_pdf(2, 612.0, 792.0, 5)).unwrap();
    let f1 = src
        .find_page(0)
        .unwrap()
        .get_dict("Resources")
        .unwrap()
        .unwrap()
        .get_dict("Font")
        .unwrap()
        .unwrap()
        .get_dict("F1")
        .unwrap()
        .unwrap()
        .as_indirect()
        .unwrap();
    let mut gs = || {
        let obj = src
            .new_object_from_str("<< /Type /ExtGState /ca 1 >>")
            .unwrap();
        src.add_object(&obj).unwrap().as_indirect().unwrap()
    };
    let (ga, gb) = (gs(), gs());
    let shared = src
        .new_object_from_str(&format!(
            "<< /ExtGState << /GA {ga} 0 R /GB {gb} 0 R >> /Font << /F1 {f1} 0 R >> >>"
        ))
        .unwrap();
    let mut resources = src.add_object(&shared).unwrap();
    let mut form_dict = src
        .new_object_from_str("<< /Type /XObject /Subtype /Form /BBox [0 0 612 792] >>")
        .unwrap();
    form_dict.dict_put("Resources", resources.clone()).unwrap();
    let form = src
        .add_stream(
            &mupdf::Buffer::from_copied_bytes(b"BT /F1 12 Tf 72 40 Td (form text) Tj ET").unwrap(),
            Some(&form_dict),
            false,
        )
        .unwrap();
    let mut xobjects = src.new_dict().unwrap();
    xobjects.dict_put("Fm0", form).unwrap();
    resources.dict_put("XObject", xobjects).unwrap();
    for n in 0..2 {
        let mut page_ref = src.find_page(n).unwrap();
        page_ref.dict_put("Resources", resources.clone()).unwrap();
        let mut contents = src.new_array().unwrap();
        contents
            .array_push(page_ref.get_dict("Contents").unwrap().unwrap())
            .unwrap();
        let extra = src
            .add_stream(
                &mupdf::Buffer::from_copied_bytes(b"q /Fm0 Do Q").unwrap(),
                None,
                false,
            )
            .unwrap();
        contents.array_push(extra).unwrap();
        page_ref.dict_put("Contents", contents).unwrap();
    }
    let mut bytes = Vec::new();
    src.write_to(&mut bytes).unwrap();

    let dir = tempfile::tempdir().unwrap();
    let pages = (0..2)
        .map(|n| {
            let mut p = pdf_page(n, 612.0, 792.0, 0);
            p.rm_bytes = Some(Arc::from(fixtures::dense_page(1, 200)));
            p
        })
        .collect();
    let out = run(&dir, Some(bytes), pages, None, false);
    let doc = PdfDocument::open(out.to_str().unwrap()).unwrap();
    for n in 0..2 {
        let res = doc
            .find_page(n)
            .unwrap()
            .get_dict_inheritable("Resources")
            .unwrap()
            .unwrap();
        assert_f1_is_helvetica(&res, &format!("page {n}"));
        let form = res
            .get_dict("XObject")
            .unwrap()
            .unwrap()
            .get_dict("Fm0")
            .unwrap()
            .unwrap();
        let form_res = form.get_dict("Resources").unwrap().unwrap();
        assert_f1_is_helvetica(&form_res, &format!("the form on page {n}"));
        assert!(
            text(&doc, n).contains("form text"),
            "page {n}: the form is still drawn"
        );
    }
}

/// A source of `pages` text pages whose one shared /Resources object is `resources` (PDF syntax;
/// `{F1}` stands for the fixture font's reference).
fn shared_resources_source(pages: u32, resources: &str) -> Vec<u8> {
    let mut src = PdfDocument::from_copied_bytes(&pdf::text_pdf(pages, 612.0, 792.0, 6)).unwrap();
    let f1 = src
        .find_page(0)
        .unwrap()
        .get_dict("Resources")
        .unwrap()
        .unwrap()
        .get_dict("Font")
        .unwrap()
        .unwrap()
        .get_dict("F1")
        .unwrap()
        .unwrap()
        .as_indirect()
        .unwrap();
    let dict = src
        .new_object_from_str(&resources.replace("{F1}", &format!("{f1} 0 R")))
        .unwrap();
    let shared = src.add_object(&dict).unwrap();
    for n in 0..pages {
        src.find_page(n as i32)
            .unwrap()
            .dict_put("Resources", shared.clone())
            .unwrap();
    }
    let mut bytes = Vec::new();
    src.write_to(&mut bytes).unwrap();
    bytes
}

/// Page `n` of a letter PDF with the annotated `.rm` of A9's PDF shell on it (a highlighter
/// stroke, which Paperline draws through a form, so the page's /XObject gets an entry).
fn annotated_letter(n: u32) -> ExportPage {
    let rm = fixtures::pdf_shell(3, b"%PDF placeholder".to_vec(), 1, &[0])
        .files
        .into_iter()
        .find(|(name, _)| name.ends_with(".rm"))
        .unwrap()
        .1;
    let mut p = pdf_page(n, 612.0, 792.0, 0);
    p.rm_bytes = Some(Arc::from(rm));
    p
}

#[test]
fn many_inked_pages_sharing_resources_with_many_images_export_quickly() {
    // A legitimate shape: 500 inked pages sharing one /Resources that lists 2,000 images. Each
    // page copies only what it adds to (its /XObject: 2,000 entries plus its own form), the rest
    // is shared by reference, so the work grows with the pages plus the resources, not their
    // product.
    let base = shared_resources_source(500, "<< /Font << /F1 {F1} >> >>");
    let mut src = PdfDocument::from_copied_bytes(&base).unwrap();
    let mut names = String::new();
    for i in 0..2_000_u32 {
        let dict = src
            .new_object_from_str(
                "<< /Type /XObject /Subtype /Image /Width 1 /Height 1 \
                 /ColorSpace /DeviceGray /BitsPerComponent 8 >>",
            )
            .unwrap();
        let pixel = [u8::try_from(i % 256).unwrap()];
        let image = src
            .add_stream(
                &mupdf::Buffer::from_copied_bytes(&pixel).unwrap(),
                Some(&dict),
                false,
            )
            .unwrap();
        names.push_str(&format!("/Im{i} {} 0 R ", image.as_indirect().unwrap()));
    }
    let xobjects = src.new_object_from_str(&format!("<< {names}>>")).unwrap();
    src.find_page(0)
        .unwrap()
        .get_dict("Resources")
        .unwrap()
        .unwrap()
        .dict_put("XObject", xobjects)
        .unwrap();
    let mut bytes = Vec::new();
    src.write_to(&mut bytes).unwrap();

    let dir = tempfile::tempdir().unwrap();
    let started = std::time::Instant::now();
    let out = run(
        &dir,
        Some(bytes),
        (0..500).map(annotated_letter).collect(),
        None,
        false,
    );
    eprintln!("500 pages x 2,000 shared images: {:?}", started.elapsed());
    let doc = PdfDocument::open(out.to_str().unwrap()).unwrap();
    assert_eq!(doc.page_count().unwrap(), 500);
    for n in [0, 499] {
        let res = doc
            .find_page(n)
            .unwrap()
            .get_dict_inheritable("Resources")
            .unwrap()
            .unwrap();
        let xobjects = res.get_dict("XObject").unwrap().unwrap();
        assert!(
            xobjects.dict_len().unwrap() > 2_000,
            "page {n}: the 2,000 images and Paperline's form"
        );
        for name in ["Im0", "Im1999"] {
            assert!(
                xobjects
                    .get_dict(name)
                    .unwrap()
                    .unwrap()
                    .is_stream()
                    .unwrap(),
                "page {n}: /{name}"
            );
        }
        assert_f1_is_helvetica(&res, &format!("page {n}"));
    }
}

#[test]
fn a_huge_direct_array_in_shared_resources_is_shared_not_copied_per_page() {
    // A 350,000-element direct array in a shared /Resources becomes one indirect object that
    // every inked page refers to; the pages copy only their resources' entries.
    let bytes = shared_resources_source(
        3,
        &format!(
            "<< /Font << /F1 {{F1}} >> /Wide [{}] >>",
            "0 ".repeat(350_000)
        ),
    );
    let dir = tempfile::tempdir().unwrap();
    let out = run(
        &dir,
        Some(bytes),
        (0..3).map(annotated_letter).collect(),
        None,
        false,
    );
    let doc = PdfDocument::open(out.to_str().unwrap()).unwrap();
    let wide: Vec<i32> = (0..3)
        .map(|n| {
            let res = doc
                .find_page(n)
                .unwrap()
                .get_dict_inheritable("Resources")
                .unwrap()
                .unwrap();
            let wide = res.get_dict("Wide").unwrap().unwrap();
            assert_eq!(wide.len().unwrap(), 350_000, "page {n}");
            wide.as_indirect().unwrap()
        })
        .collect();
    assert!(
        wide[0] > 0 && wide.iter().all(|w| *w == wide[0]),
        "{wide:?}"
    );
}

#[test]
fn hostile_shared_resources_fail_the_export_within_the_copy_budget() {
    // Each inked page copies its resources' entries. A shared /Resources with 400,000 entries over
    // 20 inked pages needs about 8,400,000 entry copies, past the export's budget of 6,000,000:
    // the export fails (at page 15) with a clear error and leaves no file behind.
    // Keys in sorted order, so MuPDF (unoptimised in debug builds) appends rather than inserts.
    let junk: String = (0..400_000).map(|i| format!("/K{i:06} 0 ")).collect();
    let bytes = shared_resources_source(20, &format!("<< /Font << /F1 {{F1}} >> {junk}>>"));
    let dir = tempfile::tempdir().unwrap();
    let job = job(
        &dir,
        Some(bytes),
        (0..20).map(annotated_letter).collect(),
        None,
        false,
    );
    let err = export(
        &job,
        &PenRegistry::builtin(),
        &|_, _| {},
        &AtomicBool::new(false),
    )
    .unwrap_err();
    match err {
        RenderError::MuPdf(m) => assert_eq!(
            m,
            "the source's page resources are too large to copy: over 6,000,000 dictionary \
             entries in one export"
        ),
        other => panic!("{other}"),
    }
    let left: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .filter(|n| n != "src.pdf")
        .collect();
    assert!(left.is_empty(), "no output or .part file: {left:?}");
}

#[test]
fn a_shared_resources_dictionary_of_101_unsorted_entries_keeps_its_fonts() {
    // MuPDF keeps a dictionary of up to 101 entries in insertion order and sorts one of more than
    // 100 on its first write. Here 99 scalars and a direct array come before /Font: lifting the
    // array sorts the dictionary and moves /Font to the front, so a walk by index that writes as
    // it goes would pass /Font by and leave it a direct dictionary shared by every page's copy.
    let junk: String = (0..99).map(|i| format!("/K{i:03} 0 ")).collect();
    let bytes = shared_resources_source(
        2,
        &format!("<< {junk}/Zed [1 2 3] /Font << /F1 {{F1}} >> >>"),
    );
    let dir = tempfile::tempdir().unwrap();
    let out = run(
        &dir,
        Some(bytes),
        (0..2).map(annotated_letter).collect(),
        None,
        false,
    );
    let doc = PdfDocument::open(out.to_str().unwrap()).unwrap();
    for n in 0..2 {
        let res = doc
            .find_page(n)
            .unwrap()
            .get_dict_inheritable("Resources")
            .unwrap()
            .unwrap();
        assert_f1_is_helvetica(&res, &format!("page {n}"));
        assert!(
            res.get_dict("K098").unwrap().is_some(),
            "page {n}: its own entries kept"
        );
    }
}

#[test]
fn a_dictionary_met_as_a_kind_and_then_as_resources_is_normalised_for_both() {
    // Page 0's /Resources lists dictionary D as its /XObject; page 1 uses D itself as its
    // /Resources. D's /ExtGState holds a direct graphics state whose soft mask names a form. Met
    // first as a kind, D's own entries are lifted; met again as a page's resources, its
    // /ExtGState must still be normalised, or page 1's copy of it shares the direct graphics
    // state with the lifted original and the soft mask's reference is renumbered twice on save.
    let mut src = PdfDocument::from_copied_bytes(&pdf::text_pdf(2, 612.0, 792.0, 7)).unwrap();
    let f1 = src
        .find_page(0)
        .unwrap()
        .get_dict("Resources")
        .unwrap()
        .unwrap()
        .get_dict("Font")
        .unwrap()
        .unwrap()
        .get_dict("F1")
        .unwrap()
        .unwrap()
        .as_indirect()
        .unwrap();
    let form_dict = src
        .new_object_from_str("<< /Type /XObject /Subtype /Form /BBox [0 0 1 1] >>")
        .unwrap();
    let form = src
        .add_stream(
            &mupdf::Buffer::from_copied_bytes(b"0 0 1 1 re f").unwrap(),
            Some(&form_dict),
            false,
        )
        .unwrap()
        .as_indirect()
        .unwrap();
    let d = src
        .new_object_from_str(&format!(
            "<< /Font << /F1 {f1} 0 R >> /ExtGState << /GA << /Type /ExtGState \
             /SMask << /S /Luminosity /G {form} 0 R >> >> >> >>"
        ))
        .unwrap();
    let d = src.add_object(&d).unwrap();
    let r1 = src
        .new_object_from_str(&format!(
            "<< /Font << /F1 {f1} 0 R >> /XObject {} 0 R >>",
            d.as_indirect().unwrap()
        ))
        .unwrap();
    let r1 = src.add_object(&r1).unwrap();
    src.find_page(0).unwrap().dict_put("Resources", r1).unwrap();
    src.find_page(1).unwrap().dict_put("Resources", d).unwrap();
    let mut bytes = Vec::new();
    src.write_to(&mut bytes).unwrap();

    let dir = tempfile::tempdir().unwrap();
    let out = run(
        &dir,
        Some(bytes),
        (0..2).map(annotated_letter).collect(),
        None,
        false,
    );
    let doc = PdfDocument::open(out.to_str().unwrap()).unwrap();
    for n in 0..2 {
        let res = doc
            .find_page(n)
            .unwrap()
            .get_dict_inheritable("Resources")
            .unwrap()
            .unwrap();
        assert_f1_is_helvetica(&res, &format!("page {n}"));
    }
    let res = doc
        .find_page(1)
        .unwrap()
        .get_dict_inheritable("Resources")
        .unwrap()
        .unwrap();
    let g = res
        .get_dict("ExtGState")
        .unwrap()
        .unwrap()
        .get_dict("GA")
        .unwrap()
        .expect("page 1: /GA")
        .get_dict("SMask")
        .unwrap()
        .expect("page 1: /GA /SMask")
        .get_dict("G")
        .unwrap()
        .expect("page 1: the soft mask's form (null)");
    assert!(
        g.is_stream().unwrap(),
        "page 1: the soft mask names a stream"
    );
    assert_eq!(
        g.get_dict("Subtype").unwrap().unwrap().as_name().unwrap(),
        b"Form",
        "page 1: the soft mask names the form, not another object"
    );
}

/// A small opaque PNG `w × h`: a red-to-green gradient.
fn png(w: i32, h: i32) -> Vec<u8> {
    let mut pix =
        mupdf::Pixmap::new_with_w_h(&mupdf::Colorspace::device_rgb(), w, h, false).unwrap();
    let stride = pix.stride() as usize;
    let samples = pix.samples_mut();
    for y in 0..h as usize {
        for x in 0..w as usize {
            let i = y * stride + x * 3;
            samples[i] = (x * 255 / w as usize) as u8;
            samples[i + 1] = (y * 255 / h as usize) as u8;
            samples[i + 2] = 40;
        }
    }
    let mut out = Vec::new();
    pix.write_to(&mut out, mupdf::ImageFormat::PNG).unwrap();
    out
}

/// One synthetic `.rm` built on an empty fixture page (`pen_page` with no strokes, layer `0:11`):
/// `lines` appended to layer 1, the PDF background hidden when `hide_document`.
fn synthetic_rm(
    lines: Vec<pl_format::rm::blocks::Line>,
    glyphs: Vec<pl_format::rm::blocks::Glyph>,
    hide_document: bool,
) -> Vec<u8> {
    let base = rewrite(fixtures::pen_page(7, 15, 0, 0), hide_document);
    synthetic_rm_on(base, lines, glyphs)
}

/// `base` with its scene's `root_document_visible` set to false when `hide`.
fn rewrite(base: Vec<u8>, hide: bool) -> Vec<u8> {
    use pl_format::crdt::{CrdtId, Lww};
    use pl_format::rm::blocks::{BlockView, encode_block};
    let file = pl_format::rm::file::RmFile::parse(&base).unwrap();
    let mut out = base[..43].to_vec();
    for block in file.blocks() {
        let h = block.header();
        match block.view() {
            Some(BlockView::SceneInfo(info)) if hide => {
                let mut info = info.clone();
                info.root_document_visible = Some(Lww {
                    ts: CrdtId {
                        author: 1,
                        counter: 900,
                    },
                    value: false,
                });
                out.extend(
                    encode_block(
                        &BlockView::SceneInfo(info),
                        h.kind,
                        h.min_version,
                        h.cur_version,
                    )
                    .unwrap(),
                );
            }
            _ => {
                out.extend(h.len.to_le_bytes());
                out.extend([0, h.min_version, h.cur_version, h.kind]);
                out.extend(block.raw());
            }
        }
    }
    out
}

/// `base` (a fixture page whose layer 1 is `0:11`) with `lines` then `glyphs` appended to layer 1.
fn synthetic_rm_on(
    base: Vec<u8>,
    lines: Vec<pl_format::rm::blocks::Line>,
    glyphs: Vec<pl_format::rm::blocks::Glyph>,
) -> Vec<u8> {
    use pl_format::crdt::CrdtId;
    use pl_format::rm::blocks::{BlockView, GlyphItem, ItemEnvelope, LineItem, encode_block};
    let layer = CrdtId {
        author: 0,
        counter: 11,
    };
    let mut out = base;
    let mut left = CrdtId::NULL;
    let mut next = 1000;
    let mut envelope = |left: &mut CrdtId| {
        let id = CrdtId {
            author: 2,
            counter: next,
        };
        next += 1;
        let e = ItemEnvelope {
            parent: layer,
            id,
            left: *left,
            right: CrdtId::NULL,
            deleted_length: 0,
        };
        *left = id;
        e
    };
    for line in lines {
        let view = BlockView::Line(LineItem {
            envelope: envelope(&mut left),
            line: Some(line),
        });
        out.extend(encode_block(&view, 0x05, 2, 2).unwrap());
    }
    for glyph in glyphs {
        let view = BlockView::Glyph(GlyphItem {
            envelope: envelope(&mut left),
            glyph: Some(glyph),
        });
        out.extend(encode_block(&view, 0x03, 1, 1).unwrap());
    }
    out
}

fn line(tool: u32, thickness: f64, pts: &[(f32, f32)]) -> pl_format::rm::blocks::Line {
    pl_format::rm::blocks::Line {
        tool,
        color: 0,
        thickness_scale: thickness,
        starting_length: 0.0,
        points: pts
            .iter()
            .map(|&(x, y)| pl_format::rm::blocks::Point {
                x,
                y,
                speed: 10,
                width: 24,
                direction: 0,
                pressure: 200,
            })
            .collect(),
        argb: None,
        move_id: None,
    }
}
