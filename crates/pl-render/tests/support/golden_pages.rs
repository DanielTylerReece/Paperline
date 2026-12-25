// SPDX-License-Identifier: AGPL-3.0-or-later
//! The pages of the render goldens (Task C11a), shared by `tests/golden.rs` and
//! `examples/render_demo.rs`, which both include this file with `#[path]`: the demo builds every
//! page exactly as the golden cases do. Everything is synthetic: ink from `pl_format::fixtures`,
//! PDF backgrounds from `pl_testkit::pdf`, a generated checkerboard, placeholder text. Test
//! support: a broken fixture panics with a message.

use std::sync::Arc;

use pl_format::fixtures;
use pl_format::ids::{Hash, PageId};
use pl_render::export::ExportPage;
use pl_render::geom::{
    Background, DocKey, NOTE_H, NOTE_W, PageDescriptor, PageGeometry, PdfPageBox,
};
use pl_render::pens::PenRegistry;
use pl_render::template_draw::builtin_template;
use pl_render::vector::{FontFace, TextLine};
use pl_testkit::pdf;

/// A US-letter page box (pl-testkit's text, linked and encrypted PDFs).
pub const LETTER: PdfPageBox = PdfPageBox {
    crop_w_pt: 612.0,
    crop_h_pt: 792.0,
    rotate: 0,
};

/// The template cases: (golden case, built-in template name).
pub const TEMPLATES: [(&str, &str); 9] = [
    ("template_lines_medium", "P Lines medium"),
    ("template_grid_margin_med", "P Grid margin med"),
    ("template_dots_m", "P Dots M"),
    ("template_checklist", "P Checklist"),
    ("template_cornell", "P Cornell"),
    ("template_lined_heading", "P Lined heading"),
    ("template_us_legal", "P US Legal"),
    ("template_dots_s_bottom", "P Dots S bottom"),
    ("template_day", "P Day"),
];

/// The `/Rotate` of each page of `pdf_rotated_cropped`, in page order.
pub const ROTATIONS: [u16; 4] = [0, 90, 180, 270];

fn base(geometry: PageGeometry, background: Background, rm: Option<Vec<u8>>) -> ExportPage {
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

/// A note page with `rm` as its ink.
fn note(rm: Option<Vec<u8>>) -> ExportPage {
    base(PageGeometry::note(NOTE_W, NOTE_H), Background::None, rm)
}

/// The `.rm` of page 0 of A9's annotated PDF shell: a highlighter stroke, a glyph highlight and
/// a ballpoint stroke.
fn annotated_rm() -> Vec<u8> {
    fixtures::pdf_shell(3, b"%PDF placeholder".to_vec(), 1, &[0])
        .files
        .into_iter()
        .find(|(n, _)| n.ends_with(".rm"))
        .expect("the annotated PDF shell has a .rm")
        .1
}

/// Page `n` (0-based) of a PDF whose box is `b`, with the annotated `.rm` on it.
pub fn pdf_page(n: u32, b: PdfPageBox) -> ExportPage {
    base(
        PageGeometry::pdf_backed(n, &b),
        Background::Pdf {
            source: Hash::EMPTY_SHA256,
            page: n,
        },
        Some(annotated_rm()),
    )
}

/// Case `pen_matrix`: every pen × colour × width preset on a note page.
pub fn pen_matrix() -> ExportPage {
    note(Some(fixtures::pen_matrix_page(1)))
}

/// Case `dense_20000`: 20,000 points on a note page.
pub fn dense_20000() -> ExportPage {
    note(Some(fixtures::dense_page(1, 20_000)))
}

/// A template case: a note page with built-in template `name` (which must draw something).
pub fn template(name: &str) -> ExportPage {
    let mut page = note(None);
    let prims = builtin_template(name, NOTE_W, NOTE_H);
    assert!(!prims.is_empty(), "{name} is a drawn built-in");
    page.template = Some(prims.into());
    page
}

/// Case `typed_lines`: four fixed lines, one per family weight and one struck through.
pub fn typed_lines() -> ExportPage {
    let line = |x, baseline_y, size_px, font, text: &str, strike| TextLine {
        x,
        baseline_y,
        size_px,
        font,
        text: text.to_owned(),
        strike,
    };
    let mut page = note(None);
    page.text = vec![
        line(
            -600.0,
            200.0,
            64.0,
            FontFace::SerifRegular,
            "Placeholder title",
            false,
        ),
        line(
            -600.0,
            300.0,
            46.0,
            FontFace::SerifBold,
            "Placeholder heading",
            false,
        ),
        line(
            -600.0,
            380.0,
            32.0,
            FontFace::PlexRegular,
            "Body text in the sans face.",
            false,
        ),
        line(
            -552.0,
            450.0,
            32.0,
            FontFace::PlexItalic,
            "A checked item",
            true,
        ),
    ];
    page
}

/// A 64 × 64 blue-and-white checkerboard PNG (8-pixel squares): the synthetic image asset.
fn checkerboard_png() -> Vec<u8> {
    let mut png_bytes = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut png_bytes, 64, 64);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let data: Vec<u8> = (0..64 * 64)
            .flat_map(|i| {
                if (i % 64 / 8 + i / 64 / 8) % 2 == 0 {
                    [40, 90, 200, 255]
                } else {
                    [255, 255, 255, 255]
                }
            })
            .collect();
        enc.write_header()
            .and_then(|mut w| w.write_image_data(&data))
            .expect("encode the checkerboard");
    }
    png_bytes
}

/// Case `image_page`: A9's image page with the checkerboard as the asset it places. Asserts the
/// premise: the page parses its image and places it.
pub fn image_page() -> ExportPage {
    let rm = fixtures::image_page(5);
    let file = pl_format::rm::file::RmFile::parse(&rm).expect("the image page parses");
    let scene = file.scene().expect("the image page has a scene");
    assert!(
        scene.flags().has_images,
        "A9's image page parses its image (pl-format's own fixture test asserts it)"
    );
    let ink = pl_render::ink::tessellate_page(&scene, &PenRegistry::builtin(), 0.25, 0);
    let asset = ink
        .images
        .first()
        .expect("the image page places an image")
        .asset;
    let mut page = note(Some(rm.clone()));
    page.images = vec![(asset, Arc::from(checkerboard_png()))];
    page
}

/// Case `pdf_text_annotated`: the source PDF and its one annotated letter page.
pub fn pdf_text_annotated() -> (Vec<u8>, Vec<ExportPage>) {
    (pdf::text_pdf(1, 612.0, 792.0, 1), vec![pdf_page(0, LETTER)])
}

/// Cases `pdf_rotated_cropped_r*`: the source PDF and its four annotated pages, cropped to
/// 540 × 696 pt and turned by [`ROTATIONS`].
pub fn pdf_rotated_cropped() -> (Vec<u8>, Vec<ExportPage>) {
    let pages = ROTATIONS
        .into_iter()
        .enumerate()
        .map(|(i, rotate)| {
            let b = PdfPageBox {
                crop_w_pt: 540.0,
                crop_h_pt: 696.0,
                rotate,
            };
            pdf_page(u32::try_from(i).expect("four pages"), b)
        })
        .collect();
    (pdf::rotated_cropped_pdf(1), pages)
}

/// Case `epub_style_annotated`: the EPUB-size source PDF and its one annotated page.
pub fn epub_style_annotated() -> (Vec<u8>, Vec<ExportPage>) {
    let b = PdfPageBox {
        crop_w_pt: 445.0,
        crop_h_pt: 594.0,
        rotate: 0,
    };
    (pdf::epub_style_pdf(1, 1), vec![pdf_page(0, b)])
}

/// Case `calib_guide_highlighter` (Task C11b): the calibration guide's widest page (the
/// highlighter's five columns of boxes), as `pl_render::golden::calib::guide_pages` builds it
/// for `examples/calib_guide.rs`.
pub fn calib_guide_highlighter() -> ExportPage {
    let mut pages = pl_render::golden::calib::guide_pages();
    assert!(pages.len() > 7, "the guide has a highlighter page");
    pages.swap_remove(7)
}
