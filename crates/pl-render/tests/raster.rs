// SPDX-License-Identifier: AGPL-3.0-or-later
//! Task C10a: the shared CPU render path and PNG/SVG export (spec §8.1, §8.10; EXP-02, EXP-04).

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use pl_format::fixtures;
use pl_format::ids::{Hash, PageId};
use pl_render::export::{ExportFormat, ExportJob, ExportPage, RgbaImage, export, render_page_cpu};
use pl_render::geom::{
    Background, DocKey, NOTE_H, NOTE_W, PageDescriptor, PageGeometry, PdfPageBox,
};
use pl_render::pens::PenRegistry;
use pl_render::vector::{FontFace, FontSet, TextLine};
use pl_testkit::pdf;

fn note_page(rm: Option<Vec<u8>>, background: Background) -> ExportPage {
    ExportPage {
        desc: PageDescriptor {
            doc: DocKey(1),
            page: PageId(uuid::Uuid::nil()),
            number: 1,
            geometry: PageGeometry::note(NOTE_W, NOTE_H),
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

fn pdf_page(n: u32, b: PdfPageBox) -> ExportPage {
    let mut p = note_page(
        None,
        Background::Pdf {
            source: Hash::EMPTY_SHA256,
            page: n,
        },
    );
    p.desc.geometry = PageGeometry::pdf_backed(n, &b);
    p
}

fn dark(img: &RgbaImage, x0: u32, y0: u32, x1: u32, y1: u32) -> usize {
    let mut n = 0;
    for y in y0..y1.min(img.height) {
        for x in x0..x1.min(img.width) {
            if img.data[((y * img.width + x) * 4) as usize] < 128 {
                n += 1
            }
        }
    }
    n
}

fn write_pdf(dir: &tempfile::TempDir, bytes: Vec<u8>) -> std::path::PathBuf {
    let p = dir.path().join("src.pdf");
    std::fs::write(&p, bytes).unwrap();
    p
}

#[test]
fn a_blank_note_page_is_opaque_white_at_the_requested_width() {
    let img = render_page_cpu(
        &note_page(None, Background::None),
        &PenRegistry::builtin(),
        &FontSet::default(),
        None,
        702,
    )
    .unwrap();
    assert_eq!((img.width, img.height), (702, 936));
    assert!(
        img.data
            .as_chunks::<4>()
            .0
            .iter()
            .all(|p| *p == [255, 255, 255, 255])
    );
}

#[test]
fn the_pen_matrix_draws_ink_and_the_template_draws_lines() {
    let ink = render_page_cpu(
        &note_page(Some(fixtures::pen_matrix_page(1)), Background::None),
        &PenRegistry::builtin(),
        &FontSet::default(),
        None,
        702,
    )
    .unwrap();
    assert!(dark(&ink, 0, 0, 702, 936) > 2000);
    let mut lined = note_page(None, Background::None);
    lined.template =
        Some(pl_render::template_draw::builtin_template("P Lines medium", NOTE_W, NOTE_H).into());
    let img = render_page_cpu(
        &lined,
        &PenRegistry::builtin(),
        &FontSet::default(),
        None,
        1404,
    )
    .unwrap();
    let row = |y: u32| {
        (0..1404)
            .filter(|&x| img.data[((y * 1404 + x) * 4) as usize] < 250)
            .count()
    };
    assert!(
        row(140) > 1000 && row(175) == 0,
        "a template line at y = 140, none between lines"
    );
    lined.hide_template = true;
    let hidden = render_page_cpu(
        &lined,
        &PenRegistry::builtin(),
        &FontSet::default(),
        None,
        1404,
    )
    .unwrap();
    assert!(
        hidden
            .data
            .as_chunks::<4>()
            .0
            .iter()
            .all(|p| *p == [255, 255, 255, 255]),
        "VIEW-08 hides it"
    );
}

#[test]
fn a_pdf_page_renders_its_placeholder_text_where_the_pdf_put_it() {
    let dir = tempfile::tempdir().unwrap();
    let src = write_pdf(&dir, pdf::text_pdf(1, 612.0, 792.0, 1));
    let page = pdf_page(
        0,
        PdfPageBox {
            crop_w_pt: 612.0,
            crop_h_pt: 792.0,
            rotate: 0,
        },
    );
    let img = render_page_cpu(
        &page,
        &PenRegistry::builtin(),
        &FontSet::default(),
        Some(&src),
        612,
    )
    .unwrap();
    assert_eq!(
        (img.width, img.height),
        (612, 792),
        "1 px per point at this width"
    );
    assert!(
        dark(&img, 72, 56, 300, 74) > 100,
        "placeholder line 72 pt in, baseline 72 pt down"
    );
    assert_eq!(dark(&img, 0, 0, 612, 50), 0);
}

#[test]
fn typed_text_lands_in_page_units_on_a_rotated_cropped_page() {
    let dir = tempfile::tempdir().unwrap();
    let src = write_pdf(&dir, pdf::rotated_cropped_pdf(1));
    let mut page = pdf_page(
        1,
        PdfPageBox {
            crop_w_pt: 540.0,
            crop_h_pt: 696.0,
            rotate: 90,
        },
    );
    let width = page.desc.geometry.width.round() as u32; // 1 px per page unit
    let pens = PenRegistry::builtin();
    let without = render_page_cpu(&page, &pens, &FontSet::default(), Some(&src), width).unwrap();
    page.text = vec![TextLine {
        x: -100.0,
        baseline_y: 1000.0,
        size_px: 64.0,
        font: FontFace::SerifBold,
        text: "MMMM".to_owned(),
        strike: false,
    }];
    let with = render_page_cpu(&page, &pens, &FontSet::default(), Some(&src), width).unwrap();
    let cx = (width as f32 / 2.0 - 100.0) as u32;
    let added = dark(&with, cx, 950, cx + 200, 1000).saturating_sub(dark(
        &without,
        cx,
        950,
        cx + 200,
        1000,
    ));
    assert!(
        added > 1500,
        "the line starts at x = −100 from the centre, baseline 1000: {added}"
    );
    assert_eq!(
        dark(&with, 0, 0, cx.saturating_sub(5), 2000),
        dark(&without, 0, 0, cx.saturating_sub(5), 2000),
        "nothing new left of it"
    );
}

#[test]
fn an_encrypted_source_without_a_password_is_a_password_error() {
    let dir = tempfile::tempdir().unwrap();
    let src = write_pdf(&dir, pdf::encrypted_pdf("synthetic-pass", 1));
    let page = pdf_page(
        0,
        PdfPageBox {
            crop_w_pt: 612.0,
            crop_h_pt: 792.0,
            rotate: 0,
        },
    );
    let err = render_page_cpu(
        &page,
        &PenRegistry::builtin(),
        &FontSet::default(),
        Some(&src),
        100,
    )
    .unwrap_err();
    assert!(matches!(err, pl_render::error::RenderError::Password));
}

#[test]
fn the_last_page_of_a_2400_page_pdf_renders_without_touching_the_others() {
    let dir = tempfile::tempdir().unwrap();
    let src = write_pdf(&dir, pdf::text_pdf(2400, 612.0, 792.0, 4));
    let page = pdf_page(
        2399,
        PdfPageBox {
            crop_w_pt: 612.0,
            crop_h_pt: 792.0,
            rotate: 0,
        },
    );
    let start = std::time::Instant::now();
    let img = render_page_cpu(
        &page,
        &PenRegistry::builtin(),
        &FontSet::default(),
        Some(&src),
        240,
    )
    .unwrap();
    assert!(dark(&img, 0, 0, 240, 311) > 10);
    assert!(
        start.elapsed().as_secs() < 10,
        "debug build: {:?}",
        start.elapsed()
    );
}

fn job(dir: &Path, format: ExportFormat, pages: Vec<ExportPage>) -> ExportJob {
    ExportJob {
        source_pdf: None,
        password: None,
        keep_password: false,
        pages,
        fonts: FontSet::default(),
        format,
        dest: dir.join("notes.png"),
        replace: None,
    }
}

#[test]
fn png_and_svg_export_write_one_file_per_page_and_report_progress() {
    let dir = tempfile::tempdir().unwrap();
    let pages = vec![
        note_page(Some(fixtures::dense_page(1, 2000)), Background::None),
        note_page(None, Background::None),
    ];
    let calls = std::cell::RefCell::new(Vec::new());
    let out = export(
        &job(dir.path(), ExportFormat::Png { dpi: 113 }, pages.clone()),
        &PenRegistry::builtin(),
        &|d, t| calls.borrow_mut().push((d, t)),
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(
        out.iter()
            .map(|f| f.path.file_name().unwrap().to_str().unwrap().to_owned())
            .collect::<Vec<_>>(),
        vec!["notes-001.png", "notes-002.png"]
    );
    assert_eq!(*calls.borrow(), vec![(1, 2), (2, 2)]);
    assert!(std::fs::read(&out[0].path).unwrap().starts_with(b"\x89PNG"));
    let mut svg = job(dir.path(), ExportFormat::Svg, pages);
    svg.dest = dir.path().join("notes.svg");
    let out = export(
        &svg,
        &PenRegistry::builtin(),
        &|_, _| {},
        &AtomicBool::new(false),
    )
    .unwrap();
    assert!(
        std::fs::read_to_string(&out[1].path)
            .unwrap()
            .contains("<svg")
    );
}

#[test]
fn a_cancelled_export_leaves_no_files() {
    let dir = tempfile::tempdir().unwrap();
    let pages = vec![note_page(None, Background::None); 3];
    let err = export(
        &job(dir.path(), ExportFormat::Png { dpi: 72 }, pages),
        &PenRegistry::builtin(),
        &|_, _| {},
        &AtomicBool::new(true),
    )
    .unwrap_err();
    assert!(matches!(err, pl_render::error::RenderError::Cancelled));
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn an_image_asset_that_does_not_decode_is_skipped_not_an_error() {
    // Fixture image assets are placeholder bytes, not PNGs (A9); a damaged asset must not fail the page.
    let rm = fixtures::image_page(5);
    let file = pl_format::rm::file::RmFile::parse(&rm).unwrap();
    let scene = file.scene().unwrap();
    let asset =
        pl_render::ink::tessellate_page(&scene, &PenRegistry::builtin(), 0.25, 0).images[0].asset;
    let mut page = note_page(Some(rm.clone()), Background::None);
    page.images = vec![(asset, Arc::from(&b"synthetic image placeholder"[..]))];
    let with = render_page_cpu(
        &page,
        &PenRegistry::builtin(),
        &FontSet::default(),
        None,
        702,
    )
    .unwrap();
    let without = render_page_cpu(
        &note_page(Some(rm), Background::None),
        &PenRegistry::builtin(),
        &FontSet::default(),
        None,
        702,
    )
    .unwrap();
    assert_eq!(
        with, without,
        "the undecodable image is left out and the strokes still draw"
    );
}

#[test]
fn an_exported_page_without_its_damaged_image_says_so() {
    // E15 review I9: the file misses something the page shows, in every format. (The thumbnail
    // path above does not: the same page would be drawn again and again.)
    let rm = fixtures::image_page(5);
    let file = pl_format::rm::file::RmFile::parse(&rm).unwrap();
    let scene = file.scene().unwrap();
    let asset =
        pl_render::ink::tessellate_page(&scene, &PenRegistry::builtin(), 0.25, 0).images[0].asset;
    // Whole images; their first part; one whose pixel data is broken after a good header, which MuPDF
    // notices only when it draws; and ones MuPDF draws in part without a word (round 3 review M3).
    let pixels = |height: i32| {
        let device_rgb = mupdf::Colorspace::device_rgb();
        let mut pix = mupdf::Pixmap::new_with_w_h(&device_rgb, 64, height, false).unwrap();
        pix.clear_with(40).unwrap();
        for (i, byte) in pix.samples_mut().iter_mut().enumerate() {
            *byte = (i.wrapping_mul(2_654_435_761) >> 13) as u8;
        }
        pix
    };
    let png_of = |height| {
        let mut png = Vec::new();
        pixels(height)
            .write_to(&mut png, mupdf::ImageFormat::PNG)
            .unwrap();
        png
    };
    let whole = png_of(64);
    let jpeg = {
        let file = tempfile::NamedTempFile::new().unwrap();
        pixels(64)
            .save_as_jpeg(file.path().to_str().unwrap(), 90)
            .unwrap();
        std::fs::read(file.path()).unwrap()
    };
    // 16 rows of pixels under a header that says 64: the height and the header's checksum.
    let mut quarter = png_of(16);
    quarter[20..24].copy_from_slice(&64_u32.to_be_bytes());
    let crc = quarter[12..29].iter().fold(!0_u32, |crc, &byte| {
        (0..8).fold(crc ^ u32::from(byte), |c, _| {
            if c & 1 == 1 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            }
        })
    });
    quarter[29..33].copy_from_slice(&(!crc).to_be_bytes());
    let mut broken = whole.clone();
    let middle = broken.len() / 2;
    broken[middle..middle + 64].fill(0xFF);
    // The same pixels as a binary PPM, which MuPDF reads but Paperline never hands it (G52).
    let mut ppm = b"P6\n64 64\n255\n".to_vec();
    ppm.extend_from_slice(pixels(64).samples());
    assert!(
        mupdf::Image::from_bytes(&ppm).is_ok(),
        "MuPDF reads the PPM"
    );
    let of_image = |bytes: &[u8]| {
        let mut page = note_page(Some(rm.clone()), Background::None);
        page.images = vec![(asset, Arc::from(bytes))];
        page
    };
    for (what, format, damaged) in [
        ExportFormat::Png { dpi: 72 },
        ExportFormat::Svg,
        ExportFormat::Pdf,
    ]
    .into_iter()
    .flat_map(|format| {
        [
            ("no image", format, &b"synthetic image placeholder"[..]),
            ("half an image", format, &whole[..whole.len() / 2]),
            ("broken data", format, &broken[..]),
            ("a quarter of the pixels", format, &quarter[..]),
            ("only a header", format, &whole[..33]),
            ("half a JPEG", format, &jpeg[..jpeg.len() / 2]),
            ("a JPEG without its end", format, &jpeg[..jpeg.len() - 2]),
            ("a PPM image", format, &ppm[..]),
        ]
    }) {
        let dir = tempfile::tempdir().unwrap();
        let of = |page: &ExportPage| {
            export(
                &job(dir.path(), format, vec![page.clone()]),
                &PenRegistry::builtin(),
                &|_, _| {},
                &AtomicBool::new(false),
            )
            .unwrap()
            .remove(0)
        };
        // Incomplete, which is not "drawn approximately" (E15 re-review R3).
        let file = of(&of_image(damaged));
        assert!(
            file.incomplete && !file.approximated,
            "{what}, {format:?}: {file:?}"
        );
        for image in [&whole, &jpeg] {
            let file = of(&of_image(image));
            assert!(!file.incomplete && !file.approximated, "{format:?}");
        }
    }
}

/// One synthetic `.rm` built on an empty fixture page (`pen_page` with no strokes, layer `0:11`):
/// `lines` then `glyphs` appended to layer 1 in that z-order, layer 1 hidden when `hide`.
fn synthetic_rm(
    lines: Vec<pl_format::rm::blocks::Line>,
    glyphs: Vec<pl_format::rm::blocks::Glyph>,
    hide: bool,
) -> Vec<u8> {
    use pl_format::crdt::{CrdtId, Lww};
    use pl_format::rm::blocks::{BlockView, GlyphItem, ItemEnvelope, LineItem, encode_block};
    let base = fixtures::pen_page(7, 15, 0, 0);
    let file = pl_format::rm::file::RmFile::parse(&base).unwrap();
    let layer = CrdtId {
        author: 0,
        counter: 11,
    };
    let mut out = base[..43].to_vec();
    for block in file.blocks() {
        let h = block.header();
        match block.view() {
            Some(BlockView::TreeNode(node)) if hide && node.node_id == layer => {
                let mut node = node.clone();
                node.visible = Some(Lww {
                    ts: CrdtId {
                        author: 1,
                        counter: 900,
                    },
                    value: false,
                });
                out.extend(
                    encode_block(
                        &BlockView::TreeNode(node),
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
    let mut left = CrdtId::NULL;
    let mut next = 100;
    let mut envelope = |left: &mut CrdtId| {
        let id = CrdtId {
            author: 1,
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

fn rgb(img: &RgbaImage, x: u32, y: u32) -> [u8; 3] {
    let i = ((y * img.width + x) * 4) as usize;
    [img.data[i], img.data[i + 1], img.data[i + 2]]
}

#[test]
fn an_eraser_line_reveals_the_template_below_its_layer_and_a_hidden_layer_draws_nothing() {
    // Fineliner (tool 17) across the page at y = 600, an eraser (tool 6) down the middle after
    // it, and a highlight; over a blue template. 1404 px: one pixel per page unit, x from the
    // centre at 702.
    let rm = |hide: bool| {
        synthetic_rm(
            vec![
                line(17, 10.0, &[(-500.0, 600.0), (500.0, 600.0)]),
                line(6, 10.0, &[(0.0, 300.0), (0.0, 900.0)]),
            ],
            vec![pl_format::rm::blocks::Glyph {
                start: Some(0),
                length: Some(11),
                color: 9,
                text: "placeholder".to_owned(),
                rects: vec![[-300.0, 1200.0, 400.0, 40.0]],
                argb: Some(0xFF12_3456),
            }],
            hide,
        )
    };
    let mut page = note_page(Some(rm(false)), Background::None);
    page.template = Some(
        vec![pl_format::template::TemplatePrim::Rect {
            x: 0.0,
            y: 0.0,
            w: 1404.0,
            h: 1872.0,
            stroke: None,
            fill: Some(0x0000_FFFF),
        }]
        .into(),
    );
    // rmc's pinned values (highlighter opacity 0.3, the numbers below): a calibration of the
    // bundled file must not break this test (Task C11b).
    let pens = PenRegistry::from_toml(include_str!("data/pen-models-rmc.toml")).unwrap();
    let img = render_page_cpu(&page, &pens, &FontSet::default(), None, 1404).unwrap();
    assert_eq!((img.width, img.height), (1404, 1872));
    assert_eq!(
        rgb(&img, 702 - 300, 600),
        [0, 0, 0],
        "ink away from the eraser"
    );
    assert_eq!(
        rgb(&img, 702, 600),
        [0, 0, 255],
        "erased: the template shows, not white"
    );
    assert_eq!(
        rgb(&img, 702, 450),
        [0, 0, 255],
        "the eraser alone draws nothing"
    );
    // 0x123456 at 0.3 over blue: multiplied, red and green vanish and blue is 255 − 77 +
    // 77 × 0x56 / 255 ≈ 204; Normal would leave about 5 red and 16 green (review I4).
    let highlight = rgb(&img, 702 - 100, 1220);
    assert_eq!(
        &highlight[..2],
        &[0, 0],
        "the highlight multiplies over the template: {highlight:?}"
    );
    assert!((201..=207).contains(&highlight[2]), "{highlight:?}");
    page.rm_bytes = Some(Arc::from(rm(true)));
    let hidden = render_page_cpu(&page, &pens, &FontSet::default(), None, 1404).unwrap();
    assert!(
        hidden
            .data
            .as_chunks::<4>()
            .0
            .iter()
            .all(|p| *p == [0, 0, 255, 255]),
        "a hidden layer hides its strokes and highlights"
    );
}

/// The dimensions of a 600 dpi raster of a note page: 1404 units at 600 / 226 pixels per unit.
const W600: u32 = 3727;

/// This process's resident set size and its peak so far, in bytes (Linux `/proc/self/status`).
#[cfg(target_os = "linux")]
fn rss_and_peak() -> (u64, u64) {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let field = |name: &str| {
        status
            .lines()
            .find(|l| l.starts_with(name))
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|kb| kb.parse::<u64>().ok())
            .unwrap()
            * 1024
    };
    (field("VmRSS:"), field("VmHWM:"))
}

#[cfg(target_os = "linux")]
#[test]
fn a_hostile_eraser_page_at_600_dpi_stays_within_the_mask_budget() {
    // Review I1: two dots in opposite corners, then 64 × (eraser, dot). Every outer mask holds
    // the corner dots, so each would cover the whole page: 64 nested masks of 18.5 M pixels were
    // about 4.7 GB. Nested no deeper than the 144 MiB budget allows, the render's growth stays
    // within the masks' budget plus the RGB raster and the RGBA copy (7 B per pixel) and slack.
    let mut lines = vec![
        line(17, 2.0, &[(-690.0, 10.0)]),
        line(17, 2.0, &[(690.0, 1860.0)]),
    ];
    for k in 0..64 {
        let x = -600.0 + k as f32 * 18.0;
        lines.push(line(6, 4.0, &[(x, 900.0), (x, 960.0)]));
        lines.push(line(17, 2.0, &[(x, 1000.0)]));
    }
    let page = note_page(
        Some(synthetic_rm(lines, Vec::new(), false)),
        Background::None,
    );
    let pens = PenRegistry::builtin();
    let (before, _) = rss_and_peak();
    let img = render_page_cpu(&page, &pens, &FontSet::default(), None, W600).unwrap();
    let (_, peak) = rss_and_peak();
    let pixels = u64::from(img.width) * u64::from(img.height);
    assert!(pixels > 18_000_000, "{pixels}");
    let bound = (144 << 20) + 7 * pixels + (64 << 20);
    let grew = peak.saturating_sub(before);
    eprintln!("render grew {} MiB, bound {} MiB", grew >> 20, bound >> 20);
    assert!(
        grew <= bound,
        "grew {} MiB, bound {} MiB",
        grew >> 20,
        bound >> 20
    );
}

#[test]
fn a_cpu_render_beyond_32_mi_pixels_is_an_error() {
    // Thumbnails and goldens never need more; 6000 px across a note page is 48 M pixels.
    let err = render_page_cpu(
        &note_page(None, Background::None),
        &PenRegistry::builtin(),
        &FontSet::default(),
        None,
        6000,
    )
    .unwrap_err();
    assert!(matches!(err, pl_render::error::RenderError::MuPdf(_)));
}

#[test]
fn a_failed_or_cancelled_export_keeps_the_files_a_previous_export_wrote() {
    let dir = tempfile::tempdir().unwrap();
    let previous = dir.path().join("notes-001.png");
    std::fs::write(&previous, b"previous export").unwrap();
    // Page 2 fails (a `.rm` that does not parse), after page 1 rendered.
    let mut bad = note_page(None, Background::None);
    bad.rm_bytes = Some(Arc::from(&b"not an rm file"[..]));
    let pages = vec![note_page(None, Background::None), bad];
    let err = export(
        &job(dir.path(), ExportFormat::Png { dpi: 72 }, pages),
        &PenRegistry::builtin(),
        &|_, _| {},
        &AtomicBool::new(false),
    )
    .unwrap_err();
    assert!(matches!(err, pl_render::error::RenderError::Format(_)));
    assert!(std::fs::read(&previous).unwrap() == b"previous export");
    assert_eq!(
        std::fs::read_dir(dir.path()).unwrap().count(),
        1,
        "no other file left"
    );
    // Cancelled after page 1 (the progress callback sets the flag): the same.
    let cancel = AtomicBool::new(false);
    let err = export(
        &job(
            dir.path(),
            ExportFormat::Png { dpi: 72 },
            vec![note_page(None, Background::None); 3],
        ),
        &PenRegistry::builtin(),
        &|_, _| cancel.store(true, std::sync::atomic::Ordering::Relaxed),
        &cancel,
    )
    .unwrap_err();
    assert!(matches!(err, pl_render::error::RenderError::Cancelled));
    assert!(std::fs::read(&previous).unwrap() == b"previous export");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}

/// `pairs` × (a dot, then an eraser through it) on layer 1: block `j` lies below every later
/// eraser, so at mask depth 1 an exact plan fills about pairs² / 2 eraser segments.
fn alternating_page(pairs: usize) -> ExportPage {
    let mut lines = Vec::new();
    for k in 0..pairs {
        let x = -650.0 + (k % 100) as f32 * 13.0;
        let y = 100.0 + (k / 100) as f32 * 150.0;
        lines.push(line(17, 2.0, &[(x, y)]));
        lines.push(line(6, 2.0, &[(x, y - 20.0), (x, y + 20.0)]));
    }
    note_page(
        Some(synthetic_rm(lines, Vec::new(), false)),
        Background::None,
    )
}

#[test]
fn a_page_over_the_eraser_work_budget_says_it_is_approximated() {
    // 800 pairs at 600 dpi (mask depth 2 under the 144 MiB budget): an exact plan needs 160,400
    // fills, over the ~121,000 budget, so masks are merged and the result says so; 20 pairs stay
    // exact.
    let pens = PenRegistry::builtin();
    let over = render_page_cpu(
        &alternating_page(800),
        &pens,
        &FontSet::default(),
        None,
        W600,
    )
    .unwrap();
    assert!(over.approximated, "{over:?}");
    let normal = render_page_cpu(
        &alternating_page(20),
        &pens,
        &FontSet::default(),
        None,
        W600,
    )
    .unwrap();
    assert!(!normal.approximated, "{normal:?}");
    // Export: the PNG at 600 dpi is approximated; the SVG nests 64 deep (about 5,400 fills) and is
    // exact.
    let dir = tempfile::tempdir().unwrap();
    let png = export(
        &job(
            dir.path(),
            ExportFormat::Png { dpi: 600 },
            vec![alternating_page(800), alternating_page(20)],
        ),
        &pens,
        &|_, _| {},
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(
        png.iter()
            .map(|f| f.approximated && !f.incomplete)
            .collect::<Vec<_>>(),
        vec![true, false]
    );
    let mut svg = job(dir.path(), ExportFormat::Svg, vec![alternating_page(800)]);
    svg.dest = dir.path().join("notes.svg");
    let out = export(&svg, &pens, &|_, _| {}, &AtomicBool::new(false)).unwrap();
    assert!(!out[0].approximated);
}

#[test]
fn a_page_over_its_ink_budget_says_it_is_approximated() {
    // 1,900 ballpoint strokes of 100 points (188,100 segments): more than the page budget holds
    // (the mesh path's capacity, about 180,000 capsule segments), so only what fits is drawn and
    // the result says so. 1,500 strokes (148,500 segments) draw whole on the canvas, so they must
    // draw whole here too (review, fix round 2).
    let pens = PenRegistry::builtin();
    let big = note_page(
        Some(fixtures::pen_page(10, 15, 1900, 100)),
        Background::None,
    );
    let img = render_page_cpu(&big, &pens, &FontSet::default(), None, 240).unwrap();
    assert!(img.approximated, "{img:?}");
    let canvas_sized = note_page(
        Some(fixtures::pen_page(10, 15, 1500, 100)),
        Background::None,
    );
    let img = render_page_cpu(&canvas_sized, &pens, &FontSet::default(), None, 240).unwrap();
    assert!(!img.approximated, "{img:?}");
}

#[test]
fn a_png_over_the_raster_cap_is_refused_not_scaled() {
    // The cap is 36 Mi px (144 MiB of mask at 4 B per pixel): letter (5100 × 6600 = 33.7 M) and
    // A4 (4961 × 7016 = 34.8 M) pages export at 600 dpi; a note page at 857 dpi (5324 × 7099 =
    // 37.8 M, 0.1 % over) is refused with an error that says so (fix rounds 2 and 2b).
    let dir = tempfile::tempdir().unwrap();
    let sized = |w_pt: f32, h_pt: f32| {
        let mut p = note_page(None, Background::None);
        p.desc.geometry = PageGeometry::pdf_backed(
            0,
            &PdfPageBox {
                crop_w_pt: w_pt,
                crop_h_pt: h_pt,
                rotate: 0,
            },
        );
        p
    };
    let ok = export(
        &job(
            dir.path(),
            ExportFormat::Png { dpi: 600 },
            vec![sized(612.0, 792.0), sized(595.28, 841.89)],
        ),
        &PenRegistry::builtin(),
        &|_, _| {},
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(ok.len(), 2, "letter and A4 at 600 dpi");
    for f in &ok {
        std::fs::remove_file(&f.path).unwrap();
    }
    let err = export(
        &job(
            dir.path(),
            ExportFormat::Png { dpi: 857 },
            vec![note_page(None, Background::None)],
        ),
        &PenRegistry::builtin(),
        &|_, _| {},
        &AtomicBool::new(false),
    )
    .unwrap_err();
    match err {
        pl_render::error::RenderError::MuPdf(m) => {
            assert!(
                m.contains("5324 × 7099") && m.contains("36 Mi pixels"),
                "{m}"
            )
        }
        other => panic!("expected a raster-size error, got {other:?}"),
    }
    assert_eq!(
        std::fs::read_dir(dir.path()).unwrap().count(),
        0,
        "no file left"
    );
}

/// The names in `dir`, sorted.
fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

/// Two blank pages exported as `notes-001.png`, `notes-002.png` (or the next free set) into `dir`;
/// the names written. `drawn(n)` runs after page `n` is drawn.
fn export_two(
    dir: &Path,
    drawn: &dyn Fn(u32),
) -> Result<Vec<String>, pl_render::error::RenderError> {
    let pages = vec![note_page(None, Background::None); 2];
    let out = export(
        &job(dir, ExportFormat::Png { dpi: 72 }, pages),
        &PenRegistry::builtin(),
        &|n, _| drawn(n),
        &AtomicBool::new(false),
    )?;
    Ok(out
        .iter()
        .map(|f| f.path.file_name().unwrap().to_str().unwrap().to_owned())
        .collect())
}

#[test]
fn a_page_set_never_replaces_a_file_and_moves_to_the_next_free_name_as_a_whole() {
    // E15 review C1: the save dialog asked about notes.png, never about notes-001.png.
    let dir = tempfile::tempdir().unwrap();
    let mine = dir.path().join("notes-002.png");
    std::fs::write(&mine, b"the user's own file").unwrap();
    assert_eq!(
        export_two(dir.path(), &|_| {}).unwrap(),
        ["notes (2)-001.png", "notes (2)-002.png"],
        "never a mix of notes-001.png and another set"
    );
    assert!(std::fs::read(&mine).unwrap() == b"the user's own file");
    // An earlier export counts as files too, also one with other page numbers.
    std::fs::write(dir.path().join("notes (3)-0007.png"), b"page 7").unwrap();
    assert_eq!(
        export_two(dir.path(), &|_| {}).unwrap(),
        ["notes (4)-001.png", "notes (4)-002.png"]
    );
    // Files that only look alike do not count.
    let other = tempfile::tempdir().unwrap();
    for name in [
        "notes-a.png",
        "notes-001.svg",
        "notes.png",
        "my notes-001.png",
    ] {
        std::fs::write(other.path().join(name), b"other").unwrap();
    }
    assert_eq!(
        export_two(other.path(), &|_| {}).unwrap(),
        ["notes-001.png", "notes-002.png"]
    );
}

#[test]
fn a_page_name_taken_while_the_pages_are_drawn_is_not_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let late = dir.path().join("notes-002.png");
    let written = export_two(dir.path(), &|n| {
        if n == 2 {
            std::fs::write(&late, b"written meanwhile").unwrap();
        }
    })
    .unwrap();
    assert_eq!(written, ["notes (2)-001.png", "notes (2)-002.png"]);
    assert!(std::fs::read(&late).unwrap() == b"written meanwhile");
    assert_eq!(
        names(dir.path()),
        ["notes (2)-001.png", "notes (2)-002.png", "notes-002.png"],
        "no .part file, and the set is whole"
    );
}

#[test]
fn a_part_file_of_somebody_else_is_left_alone() {
    // A browser's unfinished download is called <name>.part too.
    let dir = tempfile::tempdir().unwrap();
    let theirs = dir.path().join("notes-001.png.part");
    std::fs::write(&theirs, b"an unfinished download").unwrap();
    assert_eq!(
        export_two(dir.path(), &|_| {}).unwrap(),
        ["notes-001.png", "notes-002.png"]
    );
    assert!(std::fs::read(&theirs).unwrap() == b"an unfinished download");
    assert_eq!(
        names(dir.path()),
        ["notes-001.png", "notes-001.png.part", "notes-002.png"]
    );
}

#[test]
fn a_set_that_cannot_be_placed_midway_leaves_no_new_file() {
    // Page 2's finished .part is gone when the set gets its names: page 1 must not stay alone.
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("keep.txt"), b"the user's").unwrap();
    let err = export_two(dir.path(), &|n| {
        if n == 2 {
            std::fs::remove_file(dir.path().join("notes-002.png.part")).unwrap();
        }
    })
    .unwrap_err();
    assert!(
        matches!(err, pl_render::error::RenderError::Output(_)),
        "{err:?}"
    );
    assert_eq!(names(dir.path()), ["keep.txt"]);
}
