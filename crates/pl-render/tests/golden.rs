// SPDX-License-Identifier: AGPL-3.0-or-later
//! Task C11a: render-regression goldens (spec §15.6), SSIM ≥ 0.99 against approved PNGs, plus a
//! colour guard (luminance SSIM cannot see hue). Approve with `cargo xtask golden --approve`,
//! review the PNGs, commit them.
//!
//! Every input is synthetic: the pages come from `support/golden_pages.rs`, which the render demo
//! includes too, so both build them the same way.

#[path = "support/golden_pages.rs"]
mod golden_pages;

use std::path::{Path, PathBuf};

use pl_render::export::{ExportPage, RgbaImage, render_page_cpu};
use pl_render::golden::ssim;
use pl_render::pens::PenRegistry;
use pl_render::vector::FontSet;

const THRESHOLD: f64 = 0.99;

/// Side of the colour guard's tiles, in pixels: each axis is cut into `len / 16` equal tiles, so a
/// tile is 16 to 31 pixels wide and no thin remainder tile amplifies a few edge pixels.
const COLOUR_TILE: u32 = 16;

/// The least colour mass ([`colour_change`]'s denominator) a tile is measured against: about 16
/// pixels of clearly coloured ink (colour magnitude 64). A tile holding less colour, such as the
/// anti-aliased fringe of a stroke whose body lies in the next tile, cannot reach a large ratio
/// from a sub-pixel shift; a tile holding at least that much is judged on its own colour.
const COLOUR_FLOOR: f64 = 1024.0;

/// The colour guard's limit on [`colour_change`] (a ratio from 0 to 2).
///
/// Measured on the build host (2026-12-06) by `calibrate_the_colour_guard` below, for every
/// golden page that has colour:
/// - a page rendered twice: 0 (MuPDF's raster is deterministic);
/// - the page moved by a fraction of a pixel (a `PageGeometry::to_pdf` offset), the jitter a
///   different rasteriser could plausibly add, at the largest shift SSIM still passes on that
///   page: `pen_matrix` 0.622 (0.25 px, SSIM 0.9916), `image_page` 0.400 (0.5 px),
///   `dense_20000` 0.151 (0.1 px), the PDF pages at most 0.281 (1 px, SSIM 0.9968 and up). Up
///   to 0.5 px on any page the largest is `pen_matrix` 0.962, where SSIM (0.9728) already fails;
/// - red and blue swapped (RGBA read as BGRA), which SSIM passes on every page (0.995 to 1.000):
///   2.000, the measure's maximum, on all nine colour pages.
///
/// 1.1 is 1.77 times the largest jitter SSIM accepts (0.622) and 1.82 times below a swap, and
/// above every jitter up to 0.5 px, so the guard never fails a render before SSIM does on
/// geometry alone. Pages without colour (`typed_lines`, the templates) always measure 0. The
/// SSIM threshold stays as specified.
const COLOUR_LIMIT: f64 = 1.1;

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

/// A pixel's colour: its two colour-difference channels, R − G and B − G (0 for grey).
fn colour(p: &[u8; 4]) -> (f64, f64) {
    let g = f64::from(p[1]);
    (f64::from(p[0]) - g, f64::from(p[2]) - g)
}

/// The colour guard's measure: the largest, over a grid of about 16-pixel tiles, of the tile's
/// change of colour relative to the colour it holds. A pixel's colour change is the mean of the
/// absolute changes of R − G and B − G; its colour mass is the mean of the two images' colour
/// magnitudes (|R − G| + |B − G|) / 2. A tile's value is its summed change over its summed mass,
/// the mass held to at least [`COLOUR_FLOOR`]. The ratio runs from 0 to 2: 2 for a complete
/// reversal of every colour in the tile (a red/blue swap of red, blue or pale blue-grey ink),
/// small for a stroke whose coverage moves by a fraction of a pixel. Relative to the colour
/// present, it does not depend on how much white paper shares the tile, so thin ink counts as
/// much as a broad fill (the first, absolute version of this guard missed a swap on
/// `dense_20000`, where a thin red stroke filled a third of its tile: 39.98 against a limit of
/// 40). Grey (text, templates, black ink, anti-aliasing against white paper) has no colour and
/// never counts. Both images are the same size.
fn colour_change(a: &RgbaImage, b: &RgbaImage) -> f64 {
    assert_eq!((a.width, a.height), (b.width, b.height));
    let (pa, pb) = (a.data.as_chunks::<4>().0, b.data.as_chunks::<4>().0);
    let edges = |len: u32| {
        let n = (len / COLOUR_TILE).max(1);
        (0..=n).map(move |i| i * len / n).collect::<Vec<u32>>()
    };
    let magnitude = |c: (f64, f64)| (c.0.abs() + c.1.abs()) / 2.0;
    let (xs, ys) = (edges(a.width), edges(a.height));
    let mut worst: f64 = 0.0;
    for rows in ys.windows(2) {
        for cols in xs.windows(2) {
            let (mut change, mut mass) = (0.0, 0.0);
            for y in rows[0]..rows[1] {
                for x in cols[0]..cols[1] {
                    let i = (y * a.width + x) as usize;
                    let (p, q) = (colour(&pa[i]), colour(&pb[i]));
                    change += ((p.0 - q.0).abs() + (p.1 - q.1).abs()) / 2.0;
                    mass += (magnitude(p) + magnitude(q)) / 2.0;
                }
            }
            worst = worst.max(change / mass.max(COLOUR_FLOOR));
        }
    }
    worst
}

/// Compares a render with its golden: SSIM ≥ [`THRESHOLD`] and [`colour_change`] ≤
/// [`COLOUR_LIMIT`]. On a failure the render is written to `failures/<case>.png` and the error
/// names every failing measure with its value.
fn compare(case: &str, golden: &RgbaImage, img: &RgbaImage, failures: &Path) -> Result<(), String> {
    let score = ssim(golden, img);
    let mut failed = Vec::new();
    if score < THRESHOLD {
        failed.push(format!("SSIM {score:.4} < {THRESHOLD}"));
    }
    if (golden.width, golden.height) == (img.width, img.height) {
        // A size mismatch scores 0.0 and is reported by SSIM alone.
        let colour = colour_change(golden, img);
        if colour > COLOUR_LIMIT {
            failed.push(format!(
                "colour guard: relative tile colour change {colour:.3} > {COLOUR_LIMIT}"
            ));
        }
    }
    if failed.is_empty() {
        return Ok(());
    }
    write_png(&failures.join(format!("{case}.png")), img);
    Err(format!(
        "{case}: {}; render written to {}",
        failed.join("; "),
        failures.display()
    ))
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
    if let Err(e) = compare(case, &golden, &img, &failures()) {
        panic!("{e}");
    }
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

/// Renders `page` of the PDF `source` (written to a temporary file) at `width` pixels.
fn on_pdf(source: &[u8], page: &ExportPage, width: u32) -> RgbaImage {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src.pdf");
    std::fs::write(&src, source).unwrap();
    render(page, Some(&src), width)
}

/// Every golden case.
const CASES: [&str; 14] = [
    "pen_matrix",
    "dense_20000",
    "template_lines_medium",
    "template_grid_margin_med",
    "template_dots_m",
    "pdf_text_annotated",
    "pdf_rotated_cropped_r0",
    "pdf_rotated_cropped_r90",
    "pdf_rotated_cropped_r180",
    "pdf_rotated_cropped_r270",
    "epub_style_annotated",
    "typed_lines",
    "image_page",
    "calib_guide_highlighter",
];

/// The cases whose pages have colour (ink, highlights or an image): every other case is grey.
const COLOUR_CASES: [&str; 9] = [
    "pen_matrix",
    "dense_20000",
    "pdf_text_annotated",
    "pdf_rotated_cropped_r0",
    "pdf_rotated_cropped_r90",
    "pdf_rotated_cropped_r180",
    "pdf_rotated_cropped_r270",
    "epub_style_annotated",
    "image_page",
];

/// Golden case `case`'s page, its PDF source if it has one, and its raster width.
fn case_page(case: &str) -> (ExportPage, Option<Vec<u8>>, u32) {
    let first = |(source, pages): (Vec<u8>, Vec<ExportPage>)| {
        (pages.into_iter().next().unwrap(), Some(source))
    };
    if let Some((_, name)) = golden_pages::TEMPLATES.iter().find(|(c, _)| *c == case) {
        return (golden_pages::template(name), None, 468);
    }
    if let Some(rotate) = case.strip_prefix("pdf_rotated_cropped_r") {
        let (source, pages) = golden_pages::pdf_rotated_cropped();
        let at = golden_pages::ROTATIONS
            .iter()
            .position(|r| r.to_string() == rotate)
            .unwrap();
        return (pages.into_iter().nth(at).unwrap(), Some(source), 600);
    }
    match case {
        "pen_matrix" => (golden_pages::pen_matrix(), None, 702),
        "dense_20000" => (golden_pages::dense_20000(), None, 702),
        "typed_lines" => (golden_pages::typed_lines(), None, 702),
        "image_page" => (golden_pages::image_page(), None, 702),
        // Task C11b: the widest page of the calibration guide (five columns), built by the
        // library itself, as `examples/calib_guide.rs` exports it.
        "calib_guide_highlighter" => (
            pl_render::golden::calib::guide_pages().swap_remove(7),
            None,
            702,
        ),
        "pdf_text_annotated" => {
            let (page, source) = first(golden_pages::pdf_text_annotated());
            (page, source, 612)
        }
        "epub_style_annotated" => {
            let (page, source) = first(golden_pages::epub_style_annotated());
            (page, source, 445)
        }
        other => panic!("no golden case {other}"),
    }
}

/// Renders `page` (of the PDF `source`, when given) at `width` pixels.
fn render_page(page: &ExportPage, source: Option<&[u8]>, width: u32) -> RgbaImage {
    match source {
        Some(source) => on_pdf(source, page, width),
        None => render(page, None, width),
    }
}

/// Renders golden case `case` as its golden test does.
fn render_case(case: &str) -> RgbaImage {
    let (page, source, width) = case_page(case);
    render_page(&page, source.as_deref(), width)
}

#[test]
fn golden_pen_matrix_and_dense_page() {
    check("pen_matrix", render_case("pen_matrix"));
    check("dense_20000", render_case("dense_20000"));
}

#[test]
fn golden_templates() {
    for (case, _) in golden_pages::TEMPLATES {
        check(case, render_case(case));
    }
}

#[test]
fn golden_pdf_pages_with_highlights_and_rotation() {
    check("pdf_text_annotated", render_case("pdf_text_annotated"));
    for rotate in golden_pages::ROTATIONS {
        let case = format!("pdf_rotated_cropped_r{rotate}");
        check(&case, render_case(&case));
    }
    check("epub_style_annotated", render_case("epub_style_annotated"));
}

#[test]
fn golden_typed_lines() {
    check("typed_lines", render_case("typed_lines"));
}

#[test]
fn golden_image_page() {
    let img = render_case("image_page");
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

#[test]
fn golden_calib_guide_highlighter() {
    let img = render_case("calib_guide_highlighter");
    // The premise: the page is the highlighter's, with five boxes per row.
    let (page, _, _) = case_page("calib_guide_highlighter");
    assert_eq!(page.text[0].text, "Paperline pen calibration · Highlighter");
    assert_eq!(page.template.as_ref().map(Vec::len), Some(15));
    check("calib_guide_highlighter", img);
}

/// `img` with red and blue swapped: RGBA read as BGRA.
fn bgra(img: &RgbaImage) -> RgbaImage {
    let mut out = img.clone();
    for p in out.data.as_chunks_mut::<4>().0 {
        p.swap(0, 2);
    }
    out
}

#[test]
fn the_colour_guard_fails_a_red_blue_swap_on_every_colour_golden() {
    // Fresh renders stand in for the goldens, so the test never reads a PNG an approval run may
    // be rewriting at the same time. Every case is rendered: the pages that have colour must be
    // exactly the colour cases, so a new coloured golden cannot escape this test.
    let dir = tempfile::tempdir().unwrap();
    let mut coloured = Vec::new();
    for case in CASES {
        let golden = render_case(case);
        let swapped = bgra(&golden);
        if !golden
            .data
            .as_chunks::<4>()
            .0
            .iter()
            .any(|p| colour(p) != (0.0, 0.0))
        {
            // Grey has R = B, so the swap changes nothing.
            assert!(golden == swapped, "{case} is grey");
            assert_eq!(compare(case, &golden, &swapped, dir.path()), Ok(()));
            continue;
        }
        coloured.push(case);
        let score = ssim(&golden, &swapped);
        assert!(
            score >= THRESHOLD,
            "{case}: luminance SSIM cannot see the swap ({score:.4})"
        );
        assert_eq!(
            compare(case, &golden, &golden, dir.path()),
            Ok(()),
            "{case}"
        );
        let Err(err) = compare(case, &golden, &swapped, dir.path()) else {
            panic!("{case}: the colour guard passed a red/blue swap");
        };
        assert!(
            err.contains("colour guard: relative tile colour change"),
            "{case}: {err}"
        );
        assert!(!err.contains("SSIM"), "{case}: only the guard fails: {err}");
        assert_eq!(
            read_png(&dir.path().join(format!("{case}.png"))).as_ref(),
            Some(&swapped),
            "{case}"
        );
    }
    assert_eq!(coloured, COLOUR_CASES);
}

#[test]
fn the_case_lists_name_every_approved_golden() {
    // The swap test renders `CASES` and requires the coloured ones to be `COLOUR_CASES`; this
    // ties `CASES` to the approved PNGs, so a golden added without being listed fails here. An
    // approval run is writing the PNGs, so it is checked on the checking run only.
    if std::env::var_os("PL_GOLDEN_APPROVE").is_some() {
        return;
    }
    let mut approved: Vec<String> = std::fs::read_dir(goldens())
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "png"))
        .map(|p| p.file_stem().unwrap().to_str().unwrap().to_owned())
        .collect();
    approved.sort();
    let mut listed: Vec<String> = CASES.iter().map(|c| (*c).to_owned()).collect();
    listed.sort();
    assert_eq!(listed, approved, "CASES and tests/goldens/*.png");
    assert!(COLOUR_CASES.iter().all(|c| CASES.contains(c)));
}

#[test]
fn a_render_below_the_ssim_threshold_is_written_with_its_score() {
    let golden = render_case("pen_matrix");
    // The top third of the page painted grey: its ink is gone (no colour left to compare there
    // either, so the guard fires too; SSIM must).
    let mut damaged = golden.clone();
    let pixels = (damaged.height / 3) as usize * damaged.width as usize;
    for p in damaged.data.as_chunks_mut::<4>().0.iter_mut().take(pixels) {
        *p = [128, 128, 128, 255];
    }
    let dir = tempfile::tempdir().unwrap();
    let err = compare("pen_matrix", &golden, &damaged, dir.path()).unwrap_err();
    let score = ssim(&golden, &damaged);
    assert!(score < THRESHOLD, "{score}");
    assert!(
        err.starts_with(&format!("pen_matrix: SSIM {score:.4} < 0.99")),
        "{err}"
    );
    assert!(
        err.ends_with(&format!("render written to {}", dir.path().display())),
        "{err}"
    );
    assert_eq!(
        read_png(&dir.path().join("pen_matrix.png")).as_ref(),
        Some(&damaged)
    );
    // `check` itself writes under the build's target directory, never a relative path.
    let real = failures();
    assert!(
        real.is_absolute() && real.ends_with("golden-failures"),
        "{}",
        real.display()
    );
}

/// Reproduces the measurements behind [`COLOUR_LIMIT`] (run with `--run-ignored only
/// --no-capture`): for every case with colour, SSIM and [`colour_change`] against the page moved
/// by a fraction of a pixel, and against its red/blue swap.
#[test]
#[ignore = "calibration printout, not a check"]
fn calibrate_the_colour_guard() {
    for case in COLOUR_CASES {
        let (page, source, width) = case_page(case);
        let golden = render_page(&page, source.as_deref(), width);
        let px_per_pt = width as f32 / page.desc.geometry.width_pt;
        for shift_px in [0.0_f32, 0.1, 0.25, 0.5, 1.0] {
            let mut moved = page.clone();
            moved.desc.geometry.to_pdf[4] += shift_px / px_per_pt;
            moved.desc.geometry.to_pdf[5] += shift_px / px_per_pt;
            let img = render_page(&moved, source.as_deref(), width);
            println!(
                "{case} moved {shift_px:.2} px: SSIM {:.4}, colour {:.3}",
                ssim(&golden, &img),
                colour_change(&golden, &img)
            );
        }
        let swapped = bgra(&golden);
        println!(
            "{case} red/blue swapped: SSIM {:.4}, colour {:.3}",
            ssim(&golden, &swapped),
            colour_change(&golden, &swapped)
        );
    }
}
