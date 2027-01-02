// SPDX-License-Identifier: AGPL-3.0-or-later
//! ExportPlanner and pl-render's export against a synthetic cached library (Task E15). No GUI: typed-text layouts
//! come from a stub that returns one line per block.
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use pl_format::fixtures::{FixtureDoc, PageSpec};
use pl_format::ids::{DocId, Hash};
use pl_logic::logic::export::{
    DEFAULT_DPI, ExportPlanner, Format, JOB_BUDGET, Layout, PlanError, Request, Shortfall,
};
use pl_render::export::{ExportFormat, FileIdentity, export, export_rmdoc};
use pl_render::pens::PenRegistry;
use pl_render::vector::{FontFace, FontSet, TextLine};

mod rig; // the helper moved from session.rs, in crates/pl-logic/tests/rig/mod.rs shared by both files

fn no_text(_: pl_logic::logic::textstyle::Block) -> Option<Layout> {
    None
}

fn text_line(text: &str) -> TextLine {
    TextLine {
        x: 0.0,
        baseline_y: 120.0,
        size_px: 32.0,
        font: FontFace::PlexRegular,
        text: text.to_owned(),
        strike: false,
    }
}

/// A planner over `r`'s library.
fn planner(r: &rig::Rig) -> ExportPlanner {
    ExportPlanner::new(r.store.clone(), r.blobs.clone(), FontSet::default())
}

/// A notebook of `pages` pages without typed text on template `template`.
fn on_template(seed: u64, pages: u32, template: &str) -> FixtureDoc {
    // `PageSpec::template` is `&'static str`: a test leaks one short name.
    let template: &'static str = Box::leak(template.to_owned().into_boxed_str());
    pl_format::fixtures::notebook(
        seed,
        pages,
        &PageSpec {
            strokes: 1,
            points_per_stroke: 4,
            layers: 1,
            text: false,
            template,
        },
    )
}

/// A template document whose `.template` is `json`, and the name its pages use.
fn template_doc(seed: u64, json: &str) -> (FixtureDoc, String) {
    let mut doc = on_template(seed, 1, "Blank");
    let id = doc.id.0;
    doc.files
        .push((format!("{id}.template"), json.as_bytes().to_vec()));
    (doc, format!("{id}:p"))
}

/// Takes the cached file `name` ends with out of `doc`'s cache, as if it had never been downloaded;
/// its bytes, to put back.
fn forget(r: &rig::Rig, doc: DocId, name: &str) -> (Hash, Vec<u8>) {
    let file = r
        .store
        .files_of(doc)
        .unwrap()
        .into_iter()
        .find(|f| f.name.ends_with(name))
        .unwrap();
    let path = r.blobs.path_of(&file.hash);
    let bytes = std::fs::read(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    (file.hash, bytes)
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
        replace: None,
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
        Some(Layout {
            lines: vec![text_line("Synthetic line")],
            ..Layout::default()
        })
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
fn only_a_single_documents_job_carries_the_yes_to_replace_a_file() {
    let r = rig::Rig::new(68);
    let planner = planner(&r);
    let mine = r.out.join("mine.pdf");
    std::fs::write(&mine, b"the user's own file").unwrap();
    let agreed = FileIdentity::of(&mine);
    assert!(agreed.is_some());
    let replace = |req: &Request| {
        planner
            .job(r.notebook, req, mine.clone(), None, None, &no_text)
            .unwrap()
            .replace
    };
    let mut req = request(&r, r.notebook, Format::Pdf, None);
    assert_eq!(replace(&req), None, "nobody was asked");
    req.replace = agreed;
    assert_eq!(replace(&req), agreed);
    // Several documents go into a folder: no dialog asks about the files there.
    req.docs.push(r.typed_notebook);
    assert_eq!(replace(&req), None);
}

#[test]
fn rmdoc_entries_are_the_cached_files_byte_for_byte() {
    let r = rig::Rig::new(54);
    let planner = ExportPlanner::new(r.store.clone(), r.blobs.clone(), FontSet::default());
    let files = planner.rmdoc_files(r.notebook).unwrap();
    let dest = r.out.join("notes.rmdoc");
    export_rmdoc(&files, &dest, None).unwrap();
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
    assert_eq!(planner.take_shortfall(), Shortfall::Nothing);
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
    assert_eq!(planner.take_shortfall(), Shortfall::TextSkipped);
    // Text past the limits is cut, as on screen: the block says so and the planner records it.
    let doc = r.extra[0];
    let cut = |b: pl_logic::logic::textstyle::Block| {
        assert!(b.truncated, "the block is cut at the limits");
        Some(Layout::default())
    };
    let req = request(&r, doc, Format::Pdf, None);
    assert!(
        planner
            .job(doc, &req, r.out.join("c.pdf"), None, None, &cut)
            .is_ok()
    );
    assert_eq!(planner.take_shortfall(), Shortfall::Incomplete);
    assert_eq!(
        planner.take_shortfall(),
        Shortfall::Nothing,
        "told once, for that document"
    );
    // Lines the C++ layout cut (its own limit) count too (E15 review I9).
    let req = request(&r, r.typed_notebook, Format::Pdf, None);
    let cut_by_qt = |_b: pl_logic::logic::textstyle::Block| {
        Some(Layout {
            truncated: true,
            ..Layout::default()
        })
    };
    assert!(
        planner
            .job(
                r.typed_notebook,
                &req,
                r.out.join("d.pdf"),
                None,
                None,
                &cut_by_qt
            )
            .is_ok()
    );
    assert_eq!(planner.take_shortfall(), Shortfall::Incomplete);
    // One page's text is cut, the other's never comes: the stronger one is told.
    let first = std::cell::Cell::new(true);
    let cut_then_none = |b| first.take().then(|| cut_by_qt(b)).flatten();
    assert!(
        planner
            .job(
                r.typed_notebook,
                &req,
                r.out.join("e.pdf"),
                None,
                None,
                &cut_then_none
            )
            .is_ok()
    );
    assert_eq!(planner.take_shortfall(), Shortfall::TextSkipped);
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

#[test]
fn an_rmdoc_needs_every_file_but_the_page_previews() {
    // E15 review I6: a drawing needs neither the .pagedata nor an unknown file; the bundle does.
    let mut doc = on_template(962, 1, "Blank");
    let id = doc.id.0;
    for (name, bytes) in [
        (format!("{id}.pagedata"), &b"Blank\n"[..]),
        (format!("{id}.surprise"), &b"unknown entry"[..]),
        (format!("{id}.thumbnails/0.jpg"), &b"preview"[..]),
    ] {
        doc.files.push((name, bytes.to_vec()));
    }
    let r = rig::Rig::with(62, vec![doc]);
    let doc = r.extra[0];
    let planner = planner(&r);
    forget(&r, doc, ".thumbnails/0.jpg");
    let names: Vec<String> = planner
        .rmdoc_files(doc)
        .unwrap()
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    assert!(names.contains(&format!("{id}.pagedata")));
    assert!(names.contains(&format!("{id}.surprise")));
    assert!(
        !names.iter().any(|n| n.contains(".thumbnails/")),
        "previews are never downloaded, so they cannot hold the bundle up: {names:?}"
    );
    forget(&r, doc, ".pagedata");
    assert_eq!(planner.missing_files(doc), Ok(vec![]), "a drawing is ready");
    assert_eq!(
        planner.rmdoc_files(doc).err(),
        Some(PlanError::NotCached(vec![format!("{id}.pagedata")]))
    );
}

#[test]
fn pages_share_what_they_have_in_common() {
    // E15 review I8: one .rm on three pages is read, parsed and laid out once; one template is
    // evaluated once and shared.
    let same = rig::text_rm("Synthetic text");
    let shared = rig::notebook_with_rms(963, vec![same.clone(), same.clone(), same]);
    let r = rig::Rig::with(63, vec![shared]);
    let planner = planner(&r);
    let asked = std::cell::Cell::new(0);
    let lay = |_b| {
        asked.set(asked.get() + 1);
        Some(Layout {
            lines: vec![text_line("Synthetic text")],
            ..Layout::default()
        })
    };
    let req = request(&r, r.extra[0], Format::Pdf, None);
    let job = planner
        .job(r.extra[0], &req, r.out.join("a.pdf"), None, None, &lay)
        .unwrap();
    assert_eq!(asked.get(), 1, "laid out once");
    let [first, rest @ ..] = &job.pages[..] else {
        panic!("no page")
    };
    assert_eq!(rest.len(), 2);
    for page in rest {
        assert!(Arc::ptr_eq(
            page.rm_bytes.as_ref().unwrap(),
            first.rm_bytes.as_ref().unwrap()
        ));
        assert!(page.text == first.text, "every page has its text");
        assert_eq!(page.text.len(), 1);
    }
    // Different pages on one template.
    let req = request(&r, r.notebook, Format::Pdf, None);
    let job = planner
        .job(r.notebook, &req, r.out.join("b.pdf"), None, None, &no_text)
        .unwrap();
    let templates: Vec<_> = job.pages.iter().map(|p| p.template.as_ref()).collect();
    assert_eq!(templates.len(), 3);
    for template in &templates {
        assert!(Arc::ptr_eq(template.unwrap(), templates[0].unwrap()));
    }
}

#[test]
fn a_document_over_the_memory_budget_is_refused() {
    // A small template document of 20,000 lines, named by every page.
    let (template, name) = template_doc(
        964,
        r#"{"items":[{"type":"group","repeat":{"rows":10000},"children":[{"type":"path","data":["M",0,0,"L",1,0,"L",2,0]}]}]}"#,
    );
    let r = rig::Rig::with(64, vec![template, on_template(965, 40, &name)]);
    let doc = r.extra[1];
    let req = request(&r, doc, Format::Pdf, None);
    let plan = |budget| {
        planner(&r)
            .limited(Arc::default(), budget)
            .job(doc, &req, r.out.join("x.pdf"), None, None, &no_text)
            .map(|job| {
                let drawn = job.pages[0].template.as_ref().map(|t| t.len());
                assert_eq!(drawn, Some(20_000), "the template evaluates");
                job.pages.len()
            })
    };
    let one = 20_000 * size_of::<pl_format::template::TemplatePrim>() as u64;
    assert_eq!(plan(one / 2), Err(PlanError::TooLarge));
    assert_eq!(plan(2 * one), Ok(40), "40 pages hold the template once");
    assert_eq!(plan(JOB_BUDGET), Ok(40));
    // Typed text is every page's own.
    let req = request(&r, r.typed_notebook, Format::Pdf, None);
    let long = |_b| {
        Some(Layout {
            lines: vec![text_line(&"x".repeat(200_000))],
            ..Layout::default()
        })
    };
    let typed = |budget| {
        planner(&r)
            .limited(Arc::default(), budget)
            .job(
                r.typed_notebook,
                &req,
                r.out.join("y.pdf"),
                None,
                None,
                &long,
            )
            .map(|job| job.pages.len())
    };
    assert_eq!(typed(300_000), Err(PlanError::TooLarge));
    assert_eq!(typed(1_000_000), Ok(2));
}

#[test]
fn a_cancelled_export_stops_planning_at_the_next_page() {
    let r = rig::Rig::new(66);
    let cancel = Arc::new(AtomicBool::new(false));
    let planner = planner(&r).limited(Arc::clone(&cancel), JOB_BUDGET);
    let asked = std::cell::Cell::new(0);
    let lay = |_b| {
        asked.set(asked.get() + 1);
        cancel.store(true, Ordering::Release);
        Some(Layout::default())
    };
    let req = request(&r, r.typed_notebook, Format::Pdf, None);
    assert_eq!(
        planner
            .job(
                r.typed_notebook,
                &req,
                r.out.join("x.pdf"),
                None,
                None,
                &lay
            )
            .err(),
        Some(PlanError::Cancelled)
    );
    assert_eq!(asked.get(), 1, "the second page was never read");
    assert_eq!(
        planner.take_shortfall(),
        Shortfall::Nothing,
        "cancelled, not left out"
    );
}

#[test]
fn a_page_that_misses_something_it_shows_is_recorded() {
    let line = r#"{"items":[{"type":"path","data":["M",0,100,"L",1404,100]}]}"#;
    let (drawn, drawn_name) = template_doc(970, line);
    let (text, text_name) = template_doc(
        971,
        r#"{"items":[{"type":"text","text":"Monday"},{"type":"path","data":["M",0,100,"L",1404,100]}]}"#,
    );
    let (broken, broken_name) = template_doc(972, "not a template");
    // More repeats than the evaluator allows (10,000): it parses and does not evaluate.
    let (huge, huge_name) = template_doc(
        973,
        r#"{"items":[{"type":"group","repeat":{"rows":100001},"children":[{"type":"path","data":["M",0,0,"L",1,0]}]}]}"#,
    );
    let (empty, empty_name) = template_doc(974, r#"{"items":[]}"#);
    let unknown = format!("{}:p", uuid::Uuid::from_u128(0x5ee));
    // The image page with its asset gone from the document (not only from the cache).
    let mut no_asset = pl_format::fixtures::library(
        975,
        &pl_format::fixtures::LibraryShape {
            notebooks: 1,
            pdfs: 0,
            epubs: 0,
            folders: 0,
        },
        &|_, _, _| Vec::new(),
    )
    .remove(0);
    no_asset.files.retain(|(name, _)| !name.ends_with(".png"));
    let mut hidden = rig::notebook_with_rms(976, vec![hidden_template_rm()]);
    rename_template(&mut hidden, "P Isometric");
    let cases = [
        (
            "a built-in",
            on_template(980, 1, "P Lines medium"),
            Shortfall::Nothing,
        ),
        ("Blank", on_template(981, 1, "Blank"), Shortfall::Nothing),
        (
            "a built-in Paperline does not draw",
            on_template(982, 1, "P Isometric"),
            Shortfall::TemplateLeftOut,
        ),
        (
            "a Methods template",
            on_template(983, 1, &drawn_name),
            Shortfall::Nothing,
        ),
        (
            "one that draws nothing",
            on_template(984, 1, &empty_name),
            Shortfall::Nothing,
        ),
        (
            "one with text",
            on_template(985, 1, &text_name),
            Shortfall::TemplateLeftOut,
        ),
        (
            "one that does not parse",
            on_template(986, 1, &broken_name),
            Shortfall::TemplateLeftOut,
        ),
        (
            "one over its limits",
            on_template(987, 1, &huge_name),
            Shortfall::TemplateLeftOut,
        ),
        (
            "one the library lacks",
            on_template(988, 1, &unknown),
            Shortfall::TemplateLeftOut,
        ),
        ("an image without its file", no_asset, Shortfall::Incomplete),
        ("a hidden template layer", hidden, Shortfall::Nothing),
        (
            "a fixed form Paperline draws (G50)",
            on_template(989, 1, "P Cornell"),
            Shortfall::Nothing,
        ),
    ];
    let mut docs = vec![drawn, text, broken, huge, empty];
    let templates = docs.len();
    docs.extend(cases.iter().map(|(_, doc, _)| doc.clone()));
    let r = rig::Rig::with(67, docs);
    let planner = planner(&r);
    let empty_layout = |_b| Some(Layout::default());
    let plan = |doc: DocId| {
        let req = request(&r, doc, Format::Svg, Some(vec![0]));
        planner
            .job(doc, &req, r.out.join("x.svg"), None, None, &empty_layout)
            .unwrap();
        planner.take_shortfall()
    };
    for (i, (what, _, shortfall)) in cases.iter().enumerate() {
        let doc = r.extra[templates + i];
        assert_eq!(plan(doc), *shortfall, "{what}");
        assert_eq!(planner.missing_templates(doc, None), Ok(vec![]), "{what}");
    }
    // A template that is in the library and not downloaded: asked for, and missed until it is there.
    let (template, page) = (r.extra[0], r.extra[templates + 3]);
    let (hash, bytes) = forget(&r, template, ".template");
    assert_eq!(planner.missing_templates(page, None), Ok(vec![template]));
    assert_eq!(
        planner.missing_templates(page, Some(&[0])),
        Ok(vec![template])
    );
    assert_eq!(
        planner.missing_templates(page, Some(&[7])),
        Ok(vec![]),
        "only the selected pages' templates"
    );
    assert_eq!(plan(page), Shortfall::TemplateLeftOut);
    r.blobs.put_verified(&hash, &bytes).unwrap();
    assert_eq!(planner.missing_templates(page, None), Ok(vec![]));
    assert_eq!(plan(page), Shortfall::Nothing);
}

/// A `.rm` with typed text whose scene hides its template layer.
fn hidden_template_rm() -> Vec<u8> {
    use pl_format::crdt::{CrdtId, Lww};
    use pl_format::rm::blocks::{BlockView, SceneInfo, encode_block};
    let mut rm = rig::text_rm("Synthetic text");
    let info = SceneInfo {
        current_layer: None,
        background_visible: Some(Lww {
            ts: CrdtId {
                author: 1,
                counter: 900,
            },
            value: false,
        }),
        root_document_visible: None,
        paper_size: None,
    };
    rm.extend(encode_block(&BlockView::SceneInfo(info), 0x0d, 0, 1).unwrap());
    rm
}

/// Puts every page of `doc` on template `name`.
fn rename_template(doc: &mut FixtureDoc, name: &str) {
    for (file, bytes) in &mut doc.files {
        if file.ends_with(".content") {
            let json = String::from_utf8(bytes.clone()).unwrap();
            assert!(json.contains("P Lines medium"));
            *bytes = json.replace("P Lines medium", name).into_bytes();
        }
    }
}
