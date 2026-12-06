// SPDX-License-Identifier: AGPL-3.0-or-later
//! Task C11a: render-regression goldens (spec §15.6), SSIM ≥ 0.99 against approved PNGs.
//! Approve with `cargo xtask golden --approve`, review the PNGs, commit them.
//!
//! Every input is synthetic: ink from `pl_format::fixtures`, backgrounds from `pl_testkit::pdf`,
//! a checkerboard image asset generated here, placeholder text.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use pl_format::fixtures;
use pl_format::ids::{Hash, PageId};
use pl_render::export::{ExportPage, RgbaImage, render_page_cpu};
use pl_render::geom::{
    Background, DocKey, NOTE_H, NOTE_W, PageDescriptor, PageGeometry, PdfPageBox,
};
use pl_render::golden::ssim;
use pl_render::pens::PenRegistry;
use pl_render::template_draw::builtin_template;
use pl_render::vector::{FontFace, FontSet, TextLine};
use pl_testkit::pdf;

const THRESHOLD: f64 = 0.99;

fn goldens() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/goldens")
}

/// `$CARGO_TARGET_DIR/golden-failures` when that is an absolute path, else the target directory
/// this test was built into (`target/` of the workspace by default), never a path relative to
/// the test's working directory (the package directory, outside `.gitignore`).
fn failures() -> PathBuf {
    let built_into = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .parent()
        .map_or_else(|| PathBuf::from("target"), Path::to_path_buf);
    std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or(built_into)
        .join("golden-failures")
}

fn write_png(path: &Path, img: &RgbaImage) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let file = std::fs::File::create(path).unwrap();
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), img.width, img.height);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.set_compression(png::Compression::High);
    enc.write_header()
        .unwrap()
        .write_image_data(&img.data)
        .unwrap();
}

fn read_png(path: &Path) -> Option<RgbaImage> {
    let decoder = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(path).ok()?));
    let mut reader = decoder.read_info().ok()?;
    let mut data = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut data).ok()?;
    data.truncate(info.buffer_size());
    (info.color_type == png::ColorType::Rgba && info.bit_depth == png::BitDepth::Eight).then_some(
        RgbaImage {
            width: info.width,
            height: info.height,
            data,
            approximated: false,
        },
    )
}

fn check(case: &str, img: RgbaImage) {
    assert!(
        !img.approximated,
        "{case}: a synthetic golden page must render exactly"
    );
    let path = goldens().join(format!("{case}.png"));
    if std::env::var_os("PL_GOLDEN_APPROVE").is_some() {
        write_png(&path, &img);
        return;
    }
    let golden = read_png(&path).unwrap_or_else(|| {
        panic!(
            "no golden for {case}: run cargo xtask golden --approve, review the PNGs, commit them"
        )
    });
    let score = ssim(&golden, &img);
    if score < THRESHOLD {
        write_png(&failures().join(format!("{case}.png")), &img);
        panic!(
            "{case}: SSIM {score:.4} < {THRESHOLD}; render written to {}",
            failures().display()
        );
    }
}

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

fn note(rm: Option<Vec<u8>>) -> ExportPage {
    base(PageGeometry::note(NOTE_W, NOTE_H), Background::None, rm)
}

/// The `.rm` of page 0 of A9's annotated PDF shell: a highlighter stroke, a glyph highlight and
/// a ballpoint stroke.
fn annotated_rm() -> Vec<u8> {
    let doc = fixtures::pdf_shell(3, b"%PDF placeholder".to_vec(), 1, &[0]);
    doc.files
        .into_iter()
        .find(|(n, _)| n.ends_with(".rm"))
        .unwrap()
        .1
}

fn render(page: &ExportPage, src: Option<&Path>, width: u32) -> RgbaImage {
    render_page_cpu(
        page,
        &PenRegistry::builtin(),
        &FontSet::default(),
        src,
        width,
    )
    .unwrap()
}

fn on_pdf(bytes: Vec<u8>, n: u32, b: PdfPageBox, width: u32) -> RgbaImage {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src.pdf");
    std::fs::write(&src, bytes).unwrap();
    let page = base(
        PageGeometry::pdf_backed(n, &b),
        Background::Pdf {
            source: Hash::EMPTY_SHA256,
            page: n,
        },
        Some(annotated_rm()),
    );
    render(&page, Some(&src), width)
}

#[test]
fn golden_pen_matrix_and_dense_page() {
    check(
        "pen_matrix",
        render(&note(Some(fixtures::pen_matrix_page(1))), None, 702),
    );
    check(
        "dense_20000",
        render(&note(Some(fixtures::dense_page(1, 20_000))), None, 702),
    );
}

#[test]
fn golden_templates() {
    for (case, name) in [
        ("template_lines_medium", "P Lines medium"),
        ("template_grid_margin_med", "P Grid margin med"),
        ("template_dots_m", "P Dots M"),
    ] {
        let mut page = note(None);
        let prims = builtin_template(name, NOTE_W, NOTE_H);
        assert!(!prims.is_empty(), "{name} is a drawn built-in");
        page.template = Some(prims);
        check(case, render(&page, None, 468));
    }
}

#[test]
fn golden_pdf_pages_with_highlights_and_rotation() {
    check(
        "pdf_text_annotated",
        on_pdf(
            pdf::text_pdf(1, 612.0, 792.0, 1),
            0,
            PdfPageBox {
                crop_w_pt: 612.0,
                crop_h_pt: 792.0,
                rotate: 0,
            },
            612,
        ),
    );
    for (i, rotate) in [0_u16, 90, 180, 270].into_iter().enumerate() {
        let b = PdfPageBox {
            crop_w_pt: 540.0,
            crop_h_pt: 696.0,
            rotate,
        };
        check(
            &format!("pdf_rotated_cropped_r{rotate}"),
            on_pdf(pdf::rotated_cropped_pdf(1), i as u32, b, 600),
        );
    }
    check(
        "epub_style_annotated",
        on_pdf(
            pdf::epub_style_pdf(1, 1),
            0,
            PdfPageBox {
                crop_w_pt: 445.0,
                crop_h_pt: 594.0,
                rotate: 0,
            },
            445,
        ),
    );
}

#[test]
fn golden_typed_lines() {
    let mut page = note(None);
    page.text = vec![
        TextLine {
            x: -600.0,
            baseline_y: 200.0,
            size_px: 64.0,
            font: FontFace::SerifRegular,
            text: "Placeholder title".to_owned(),
            strike: false,
        },
        TextLine {
            x: -600.0,
            baseline_y: 300.0,
            size_px: 46.0,
            font: FontFace::SerifBold,
            text: "Placeholder heading".to_owned(),
            strike: false,
        },
        TextLine {
            x: -600.0,
            baseline_y: 380.0,
            size_px: 32.0,
            font: FontFace::PlexRegular,
            text: "Body text in the sans face.".to_owned(),
            strike: false,
        },
        TextLine {
            x: -552.0,
            baseline_y: 450.0,
            size_px: 32.0,
            font: FontFace::PlexItalic,
            text: "A checked item".to_owned(),
            strike: true,
        },
    ];
    check("typed_lines", render(&page, None, 702));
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
        enc.write_header().unwrap().write_image_data(&data).unwrap();
    }
    png_bytes
}

#[test]
fn golden_image_page() {
    let rm = fixtures::image_page(5);
    let file = pl_format::rm::file::RmFile::parse(&rm).unwrap();
    let scene = file.scene().unwrap();
    assert!(
        scene.flags().has_images,
        "A9's image page parses its image (pl-format's own fixture test asserts it)"
    );
    let ink = pl_render::ink::tessellate_page(&scene, &PenRegistry::builtin(), 0.25, 0);
    assert!(!ink.images.is_empty(), "the image page places an image");
    let asset = ink.images[0].asset;
    let mut page = note(Some(rm.clone()));
    page.images = vec![(asset, Arc::from(checkerboard_png()))];
    let img = render(&page, None, 702);
    // The premise of the golden: the asset is drawn, so blue checker pixels exist.
    let blue = img
        .data
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|p| p[2] > 150 && p[0] < 120)
        .count();
    assert!(blue > 100, "the checkerboard is drawn ({blue} blue pixels)");
    check("image_page", img);
}
