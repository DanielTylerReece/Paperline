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

/// The colour guard's limit: the largest mean change of colour allowed in any tile (see
/// [`colour_change`]), in 8-bit channel units.
///
/// Measured on the build host (2026-12-06) by `calibrate_the_colour_guard` below:
/// - a page rendered twice: 0 (MuPDF's raster is deterministic);
/// - the whole note page moved by a fraction of a pixel (a `PageGeometry::to_pdf` offset), the
///   jitter a different rasteriser could plausibly add: `pen_matrix` 6.9 at 0.1 px and 16.8 at
///   0.25 px (SSIM 0.9916, about the largest shift SSIM still passes), 32.9 at 0.5 px (SSIM
///   0.9728, already failing); `image_page` 7.6 up to 0.5 px (SSIM 0.9934); grey pages
///   (`typed_lines`, templates, black ink) 0 at any shift, since grey has no colour;
/// - red and blue swapped (RGBA read as BGRA), which SSIM passes (0.9950, 0.9976): `pen_matrix`
///   136.2, `image_page` 160.0; `dense_20000`, a few coloured strokes among black ones, 40.0
///   (just inside the limit).
///
/// 40 sits 2.4 times above the largest jitter SSIM accepts and 3.4 times below the swapped
/// colour-ink page, and above 0.5 px of jitter, so the guard never fails a render before SSIM
/// does on geometry alone. The SSIM threshold stays as specified.
const COLOUR_LIMIT: f64 = 40.0;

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

/// The colour guard's measure: the largest, over a grid of about 16-pixel tiles, of the tile's
/// mean change of colour, where a pixel's colour is its two colour-difference channels R − G and
/// B − G and its change is the mean of their absolute changes. Grey (text, templates, black ink,
/// anti-aliasing against white paper) has no colour, so only coloured pixels can count; a tile
/// keeps a local colour fault (one wrong-hued stroke) from being diluted by white paper. Both
/// images are the same size.
fn colour_change(a: &RgbaImage, b: &RgbaImage) -> f64 {
    assert_eq!((a.width, a.height), (b.width, b.height));
    let colour = |p: &[u8; 4]| {
        let g = f64::from(p[1]);
        (f64::from(p[0]) - g, f64::from(p[2]) - g)
    };
    let (pa, pb) = (a.data.as_chunks::<4>().0, b.data.as_chunks::<4>().0);
    let edges = |len: u32| {
        let n = (len / COLOUR_TILE).max(1);
        (0..=n).map(move |i| i * len / n).collect::<Vec<u32>>()
    };
    let (xs, ys) = (edges(a.width), edges(a.height));
    let mut worst: f64 = 0.0;
    for rows in ys.windows(2) {
        for cols in xs.windows(2) {
            let (mut sum, mut count) = (0.0, 0.0);
            for y in rows[0]..rows[1] {
                for x in cols[0]..cols[1] {
                    let i = (y * a.width + x) as usize;
                    let (p, q) = (colour(&pa[i]), colour(&pb[i]));
                    sum += ((p.0 - q.0).abs() + (p.1 - q.1).abs()) / 2.0;
                    count += 1.0;
                }
            }
            if count > 0.0 {
                worst = worst.max(sum / count);
            }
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
                "colour guard: tile colour change {colour:.1} > {COLOUR_LIMIT}"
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

#[test]
fn golden_pen_matrix_and_dense_page() {
    check("pen_matrix", render(&golden_pages::pen_matrix(), None, 702));
    check(
        "dense_20000",
        render(&golden_pages::dense_20000(), None, 702),
    );
}

#[test]
fn golden_templates() {
    for (case, name) in golden_pages::TEMPLATES {
        check(case, render(&golden_pages::template(name), None, 468));
    }
}

#[test]
fn golden_pdf_pages_with_highlights_and_rotation() {
    let (source, pages) = golden_pages::pdf_text_annotated();
    check("pdf_text_annotated", on_pdf(&source, &pages[0], 612));
    let (source, pages) = golden_pages::pdf_rotated_cropped();
    for (rotate, page) in golden_pages::ROTATIONS.into_iter().zip(&pages) {
        check(
            &format!("pdf_rotated_cropped_r{rotate}"),
            on_pdf(&source, page, 600),
        );
    }
    let (source, pages) = golden_pages::epub_style_annotated();
    check("epub_style_annotated", on_pdf(&source, &pages[0], 445));
}

#[test]
fn golden_typed_lines() {
    check(
        "typed_lines",
        render(&golden_pages::typed_lines(), None, 702),
    );
}

#[test]
fn golden_image_page() {
    let img = render(&golden_pages::image_page(), None, 702);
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

/// `img` with red and blue swapped: RGBA read as BGRA.
fn bgra(img: &RgbaImage) -> RgbaImage {
    let mut out = img.clone();
    for p in out.data.as_chunks_mut::<4>().0 {
        p.swap(0, 2);
    }
    out
}

#[test]
fn the_colour_guard_fails_a_red_blue_swap_that_ssim_passes() {
    // A fresh render stands in for the golden, so the test never reads a PNG an approval run may
    // be rewriting at the same time.
    let golden = render(&golden_pages::pen_matrix(), None, 702);
    let swapped = bgra(&golden);
    let score = ssim(&golden, &swapped);
    assert!(
        score >= THRESHOLD,
        "luminance SSIM cannot see the swap ({score:.4})"
    );
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(compare("pen_matrix", &golden, &golden, dir.path()), Ok(()));
    let err = compare("pen_matrix", &golden, &swapped, dir.path()).unwrap_err();
    assert!(err.contains("colour guard: tile colour change"), "{err}");
    assert!(!err.contains("SSIM"), "only the guard fails: {err}");
    assert_eq!(
        read_png(&dir.path().join("pen_matrix.png")).as_ref(),
        Some(&swapped)
    );
}

#[test]
fn a_render_below_the_ssim_threshold_is_written_with_its_score() {
    let golden = render(&golden_pages::pen_matrix(), None, 702);
    // The top third of the page painted grey: its ink is gone (no colour left to compare there
    // either, so the guard may fire too; SSIM must).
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

/// Reproduces the measurements behind [`COLOUR_LIMIT`] (run with `--run-ignored only`): the
/// colour guard and SSIM of each note case against itself moved by a fraction of a pixel, and
/// against its red/blue swap.
#[test]
#[ignore = "calibration printout, not a check"]
fn calibrate_the_colour_guard() {
    for (name, page) in [
        ("pen_matrix", golden_pages::pen_matrix()),
        ("dense_20000", golden_pages::dense_20000()),
        ("typed_lines", golden_pages::typed_lines()),
        ("image_page", golden_pages::image_page()),
        ("template_dots_m", golden_pages::template("P Dots M")),
    ] {
        let golden = render(&page, None, 702);
        let px_per_pt = 702.0 / page.desc.geometry.width_pt;
        for shift_px in [0.0_f32, 0.1, 0.25, 0.5, 1.0] {
            let mut moved = page.clone();
            moved.desc.geometry.to_pdf[4] += shift_px / px_per_pt;
            moved.desc.geometry.to_pdf[5] += shift_px / px_per_pt;
            let img = render(&moved, None, 702);
            println!(
                "{name} moved {shift_px:.2} px: SSIM {:.4}, colour {:.1}",
                ssim(&golden, &img),
                colour_change(&golden, &img)
            );
        }
        let swapped = bgra(&golden);
        println!(
            "{name} red/blue swapped: SSIM {:.4}, colour {:.1}",
            ssim(&golden, &swapped),
            colour_change(&golden, &swapped)
        );
    }
}
