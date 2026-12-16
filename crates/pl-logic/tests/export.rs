// SPDX-License-Identifier: AGPL-3.0-or-later
//! ExportPlanner and pl-render's export against a synthetic cached library (Task E15). No GUI: typed-text layouts
//! come from a stub that returns one line per block.
use std::sync::atomic::AtomicBool;

use pl_logic::logic::export::{DEFAULT_DPI, ExportPlanner, Format, PlanError, Request};
use pl_render::export::{ExportFormat, export, export_rmdoc};
use pl_render::pens::PenRegistry;
use pl_render::vector::{FontFace, FontSet, TextLine};

mod rig; // the helper moved from session.rs, in crates/pl-logic/tests/rig/mod.rs shared by both files

fn no_text(
    _: pl_logic::logic::textstyle::Block,
) -> Option<(Vec<TextLine>, Vec<pl_render::export::AnchorOffset>)> {
    None
}

fn request(
    r: &rig::Rig,
    doc: pl_format::ids::DocId,
    format: Format,
    pages: Option<Vec<u32>>,
) -> Request {
    Request {
        docs: vec![doc],
        format,
        pages,
        dest: r.out.join("out"),
        dpi: DEFAULT_DPI,
        keep_password: false,
    }
}

#[test]
fn a_notebook_exports_one_png_per_selected_page() {
    let r = rig::Rig::new(51);
    let planner = ExportPlanner::new(r.store.clone(), r.blobs.clone(), FontSet::default());
    let req = request(&r, r.notebook, Format::Png, Some(vec![0, 1]));
    let job = planner
        .job(
            r.notebook,
            &req,
            r.out.join("notes.png"),
            None,
            None,
            &no_text,
        )
        .unwrap();
    assert_eq!(job.pages.len(), 2);
    assert!(matches!(job.format, ExportFormat::Png { dpi: DEFAULT_DPI }));
    let files = export(
        &job,
        &PenRegistry::builtin(),
        &|_, _| {},
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(files.len(), 2);
    assert!(
        std::fs::read(&files[0].path)
            .unwrap()
            .starts_with(b"\x89PNG")
    );
}

#[test]
fn typed_text_pages_carry_the_qt_layout_lines() {
    let r = rig::Rig::new(52);
    let planner = ExportPlanner::new(r.store.clone(), r.blobs.clone(), FontSet::default());
    let req = request(&r, r.typed_notebook, Format::Pdf, None);
    let line = |_b| {
        Some((
            vec![TextLine {
                x: 0.0,
                baseline_y: 120.0,
                size_px: 32.0,
                font: FontFace::PlexRegular,
                text: "Synthetic line".into(),
                strike: false,
            }],
            vec![],
        ))
    };
    let job = planner
        .job(
            r.typed_notebook,
            &req,
            r.out.join("typed.pdf"),
            None,
            None,
            &line,
        )
        .unwrap();
    assert!(
        job.pages
            .iter()
            .any(|p| p.text.iter().any(|l| l.text == "Synthetic line"))
    );
}

#[test]
fn a_pdf_keeps_its_source_and_the_session_password() {
    let r = rig::Rig::new(53);
    let planner = ExportPlanner::new(r.store.clone(), r.blobs.clone(), FontSet::default());
    let info = r.pdf_info(r.encrypted_pdf, "open-sesame");
    let mut req = request(&r, r.encrypted_pdf, Format::Pdf, None);
    req.keep_password = true;
    let job = planner
        .job(
            r.encrypted_pdf,
            &req,
            r.out.join("protected.pdf"),
            Some(&info),
            Some(zeroize::Zeroizing::new("open-sesame".into())),
            &no_text,
        )
        .unwrap();
    assert!(job.source_pdf.is_some());
    assert!(job.keep_password);
    assert_eq!(job.pages.len(), info.pages.len());
}

#[test]
fn rmdoc_entries_are_the_cached_files_byte_for_byte() {
    let r = rig::Rig::new(54);
    let planner = ExportPlanner::new(r.store.clone(), r.blobs.clone(), FontSet::default());
    let files = planner.rmdoc_files(r.notebook).unwrap();
    let dest = r.out.join("notes.rmdoc");
    export_rmdoc(&files, &dest, false).unwrap();
    let mut zip = zip::ZipArchive::new(std::fs::File::open(&dest).unwrap()).unwrap();
    for (name, path) in &files {
        let mut entry = zip.by_name(name).unwrap();
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(&mut entry, &mut bytes).unwrap();
        assert_eq!(
            bytes,
            std::fs::read(path).unwrap(),
            "{name} is byte-identical (EXP-05)"
        );
    }
}

#[test]
fn missing_files_and_bad_pages_are_reported() {
    let r = rig::Rig::new(55);
    let planner = ExportPlanner::new(r.store.clone(), r.blobs.clone(), FontSet::default());
    assert!(matches!(
        planner.job(
            r.uncached,
            &request(&r, r.uncached, Format::Pdf, None),
            r.out.join("x.pdf"),
            None,
            None,
            &no_text
        ),
        Err(PlanError::NotCached(_))
    ));
    assert!(!planner.missing_files(r.uncached).unwrap().is_empty());
    let req = request(&r, r.notebook, Format::Pdf, Some(vec![999]));
    // `ExportJob` is not `Debug` (it carries the password): compare the error side only.
    assert_eq!(
        planner
            .job(r.notebook, &req, r.out.join("x.pdf"), None, None, &no_text)
            .err(),
        Some(PlanError::PageOutOfRange(999))
    );
}

#[test]
fn page_count_of_a_2400_page_notebook_is_cheap() {
    let r = rig::Rig::new(56);
    let planner = ExportPlanner::new(r.store.clone(), r.blobs.clone(), FontSet::default());
    let started = std::time::Instant::now();
    assert_eq!(planner.page_count(r.long_notebook, None).unwrap(), 2400);
    assert!(started.elapsed() < std::time::Duration::from_secs(1));
}

#[test]
fn typed_text_left_out_or_past_the_limits_is_recorded() {
    // A page past the typed-text limits (262,144 characters) and a short one.
    let long = rig::notebook_with_rms(957, vec![rig::text_rm(&"x".repeat(262_145))]);
    let r = rig::Rig::with(57, vec![long]);
    let planner = ExportPlanner::new(r.store.clone(), r.blobs.clone(), FontSet::default());
    // A notebook without typed text asks for no layout.
    let asked = std::cell::Cell::new(0);
    let count = |_b: pl_logic::logic::textstyle::Block| {
        asked.set(asked.get() + 1);
        None
    };
    let req = request(&r, r.notebook, Format::Pdf, None);
    assert!(
        planner
            .job(r.notebook, &req, r.out.join("a.pdf"), None, None, &count)
            .is_ok()
    );
    assert_eq!(asked.get(), 0);
    assert!(!planner.text_skipped() && !planner.text_partial());
    // Typed text whose layout does not come is left out, and recorded.
    let req = request(&r, r.typed_notebook, Format::Pdf, None);
    let job = planner
        .job(
            r.typed_notebook,
            &req,
            r.out.join("b.pdf"),
            None,
            None,
            &count,
        )
        .unwrap();
    assert_eq!(asked.get(), 2, "one block per typed page");
    assert!(job.pages.iter().all(|p| p.text.is_empty()));
    assert!(planner.text_skipped());
    assert!(!planner.text_partial());
    // Text past the limits is cut, as on screen: the block says so and the planner records it.
    let doc = r.extra[0];
    let cut = |b: pl_logic::logic::textstyle::Block| {
        assert!(b.truncated, "the block is cut at the limits");
        Some((Vec::new(), Vec::new()))
    };
    let req = request(&r, doc, Format::Pdf, None);
    assert!(
        planner
            .job(doc, &req, r.out.join("c.pdf"), None, None, &cut)
            .is_ok()
    );
    assert!(planner.text_partial());
}

#[test]
fn a_page_carries_the_image_assets_it_places() {
    let r = rig::Rig::new(58);
    let planner = ExportPlanner::new(r.store.clone(), r.blobs.clone(), FontSet::default());
    let req = request(&r, r.image_notebook, Format::Png, Some(vec![0]));
    let job = planner
        .job(
            r.image_notebook,
            &req,
            r.out.join("img.png"),
            None,
            None,
            &no_text,
        )
        .unwrap();
    let images = &job.pages[0].images;
    assert_eq!(images.len(), 1, "the fixture's one asset");
    assert_eq!(&*images[0].1, b"synthetic image placeholder");
    // An asset file is one the export needs: listed while it is not downloaded.
    let names: Vec<String> = r
        .store
        .files_of(r.image_notebook)
        .unwrap()
        .into_iter()
        .map(|f| f.name)
        .collect();
    assert!(names.iter().any(|n| n.ends_with(".png")));
}

#[test]
fn a_methods_template_is_evaluated_for_its_page() {
    // A template document holding a `.template` (one line), and a notebook whose page names it.
    let mut template_doc = pl_format::fixtures::notebook(
        959,
        1,
        &pl_format::fixtures::PageSpec {
            strokes: 1,
            points_per_stroke: 4,
            layers: 1,
            text: false,
            template: "Blank",
        },
    );
    let template_id = template_doc.id;
    template_doc.files.push((
        format!("{}.template", template_id.0),
        br#"{"items":[{"type":"path","data":["M",0,100,"L",1404,100]}]}"#.to_vec(),
    ));
    // `PageSpec::template` is `&'static str`; this test leaks one short name.
    let name: &'static str = Box::leak(format!("{}:p", template_id.0).into_boxed_str());
    let page = pl_format::fixtures::notebook(
        960,
        1,
        &pl_format::fixtures::PageSpec {
            strokes: 1,
            points_per_stroke: 4,
            layers: 1,
            text: false,
            template: name,
        },
    );
    let doc = page.id;
    let r = rig::Rig::with(59, vec![template_doc, page]);
    let planner = ExportPlanner::new(r.store.clone(), r.blobs.clone(), FontSet::default());
    let req = request(&r, doc, Format::Svg, None);
    let job = planner
        .job(doc, &req, r.out.join("m.svg"), None, None, &no_text)
        .unwrap();
    assert!(matches!(
        job.pages[0].desc.background,
        pl_render::geom::Background::Template(pl_render::geom::TemplateRef::Methods(_))
    ));
    assert!(
        job.pages[0]
            .template
            .as_ref()
            .is_some_and(|t| !t.is_empty()),
        "the template's line is drawn"
    );
    // A built-in template is evaluated too.
    let req = request(&r, r.notebook, Format::Svg, Some(vec![0]));
    let job = planner
        .job(r.notebook, &req, r.out.join("n.svg"), None, None, &no_text)
        .unwrap();
    assert!(
        job.pages[0]
            .template
            .as_ref()
            .is_some_and(|t| !t.is_empty()),
        "P Lines medium"
    );
}

#[test]
fn a_selection_keeps_the_page_order_and_rmdoc_is_not_a_job() {
    let r = rig::Rig::new(61);
    let planner = ExportPlanner::new(r.store.clone(), r.blobs.clone(), FontSet::default());
    let req = request(&r, r.notebook, Format::Pdf, Some(vec![0, 2]));
    let job = planner
        .job(r.notebook, &req, r.out.join("s.pdf"), None, None, &no_text)
        .unwrap();
    assert_eq!(
        job.pages.iter().map(|p| p.desc.number).collect::<Vec<_>>(),
        vec![1, 3]
    );
    assert!(job.source_pdf.is_none(), "a notebook has no PDF");
    let req = request(&r, r.notebook, Format::Rmdoc, None);
    assert_eq!(
        planner
            .job(
                r.notebook,
                &req,
                r.out.join("x.rmdoc"),
                None,
                None,
                &no_text
            )
            .err(),
        Some(PlanError::Unreadable),
        "a .rmdoc is its files (rmdoc_files), never a drawing job"
    );
    // A document the catalogue does not have.
    let unknown = pl_format::ids::DocId(uuid::Uuid::from_u128(0x5ee));
    assert_eq!(planner.missing_files(unknown), Err(PlanError::NotFound));
    assert_eq!(
        planner
            .rmdoc_files(r.uncached)
            .err()
            .map(|e| matches!(e, PlanError::NotCached(_))),
        Some(true)
    );
}
