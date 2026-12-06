// SPDX-License-Identifier: AGPL-3.0-or-later
//! Mean SSIM of two opaque rasters (Wang, Bovik, Sheikh and Simoncelli 2004), the score of the
//! render goldens (spec §15.6). Task C11a.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )
)]

use crate::export::RgbaImage;

/// Side of the Gaussian window in pixels.
const WINDOW: usize = 11;
/// Standard deviation of the Gaussian window in pixels.
const SIGMA: f64 = 1.5;
/// `(K1 · L)²` with `K1 = 0.01` and the dynamic range `L = 255`.
const C1: f64 = (0.01 * 255.0) * (0.01 * 255.0);
/// `(K2 · L)²` with `K2 = 0.03`.
const C2: f64 = (0.03 * 255.0) * (0.03 * 255.0);

/// See [`crate::golden::ssim`].
pub(super) fn mean_ssim(a: &RgbaImage, b: &RgbaImage) -> f64 {
    if a.width != b.width || a.height != b.height {
        return 0.0;
    }
    let (Some(x), Some(y)) = (luminance(a), luminance(b)) else {
        return 0.0;
    };
    let (w, h) = (a.width as usize, a.height as usize);
    if x.is_empty() {
        // Two images without pixels are identical.
        return 1.0;
    }
    if w < WINDOW || h < WINDOW {
        return global(&x, &y);
    }
    windowed(&x, &y, w)
}

/// The luminance `0.299 R + 0.587 G + 0.114 B` of every pixel, row-major; `None` when `data`
/// does not hold exactly `width × height × 4` bytes.
fn luminance(img: &RgbaImage) -> Option<Vec<f64>> {
    let count = (img.width as usize).checked_mul(img.height as usize)?;
    if count.checked_mul(4)? != img.data.len() {
        return None;
    }
    let (pixels, _) = img.data.as_chunks::<4>();
    Some(
        pixels
            .iter()
            .map(|&[r, g, b, _]| 0.299 * f64::from(r) + 0.587 * f64::from(g) + 0.114 * f64::from(b))
            .collect(),
    )
}

/// The SSIM of one window from its means, variances and covariance.
fn score(mx: f64, my: f64, exx: f64, eyy: f64, exy: f64) -> f64 {
    let (sxx, syy, sxy) = (exx - mx * mx, eyy - my * my, exy - mx * my);
    ((2.0 * mx * my + C1) * (2.0 * sxy + C2)) / ((mx * mx + my * my + C1) * (sxx + syy + C2))
}

/// One window over the whole image (an image under 11 pixels in either direction).
fn global(x: &[f64], y: &[f64]) -> f64 {
    let n = x.len() as f64;
    let (mut sx, mut sy, mut sxx, mut syy, mut sxy) = (0.0, 0.0, 0.0, 0.0, 0.0);
    for (&p, &q) in x.iter().zip(y) {
        sx += p;
        sy += q;
        sxx += p * p;
        syy += q * q;
        sxy += p * q;
    }
    score(sx / n, sy / n, sxx / n, syy / n, sxy / n)
}

/// The normalised 11-tap Gaussian, `g[i] ∝ exp(−(i − 5)² / (2σ²))`.
fn kernel() -> [f64; WINDOW] {
    let centre = (WINDOW / 2) as f64;
    let mut g = [0.0; WINDOW];
    for (i, v) in g.iter_mut().enumerate() {
        let d = i as f64 - centre;
        *v = (-(d * d) / (2.0 * SIGMA * SIGMA)).exp();
    }
    let sum: f64 = g.iter().sum();
    g.iter_mut().for_each(|v| *v /= sum);
    g
}

/// The mean SSIM over every window position fully inside a `w`-pixel-wide image: the five
/// moments are Gaussian-filtered separably ("valid" region only, horizontal then vertical).
fn windowed(x: &[f64], y: &[f64], w: usize) -> f64 {
    let g = kernel();
    let out_w = w - (WINDOW - 1);
    let filter = |map: &[f64]| vertical(&horizontal(map, w, out_w, &g), out_w, &g);
    let mx = filter(x);
    let my = filter(y);
    let exx = filter(&x.iter().map(|p| p * p).collect::<Vec<_>>());
    let eyy = filter(&y.iter().map(|q| q * q).collect::<Vec<_>>());
    let exy = filter(&x.iter().zip(y).map(|(p, q)| p * q).collect::<Vec<_>>());
    let mut sum = 0.0;
    for ((((&mx, &my), &exx), &eyy), &exy) in mx.iter().zip(&my).zip(&exx).zip(&eyy).zip(&exy) {
        sum += score(mx, my, exx, eyy, exy);
    }
    sum / mx.len() as f64
}

/// The SSIM of every window position fully inside a `w`-pixel-wide image, row-major (`w − 10`
/// per row), filtered exactly as [`windowed`] does (which keeps its own loop, so the render
/// goldens' score and its benchmark are unchanged).
fn window_scores(x: &[f64], y: &[f64], w: usize) -> Vec<f64> {
    let g = kernel();
    let out_w = w - (WINDOW - 1);
    let filter = |map: &[f64]| vertical(&horizontal(map, w, out_w, &g), out_w, &g);
    let mx = filter(x);
    let my = filter(y);
    let exx = filter(&x.iter().map(|p| p * p).collect::<Vec<_>>());
    let eyy = filter(&y.iter().map(|q| q * q).collect::<Vec<_>>());
    let exy = filter(&x.iter().zip(y).map(|(p, q)| p * q).collect::<Vec<_>>());
    mx.iter()
        .zip(&my)
        .zip(&exx)
        .zip(&eyy)
        .zip(&exy)
        .map(|((((&mx, &my), &exx), &eyy), &exy)| score(mx, my, exx, eyy, exy))
        .collect()
}

/// Luminance below which a pixel is ink rather than paper (paper is 255; the faintest pen
/// stroke, the shader at opacity 0.1 over white, is about 234). Task C11b.
pub(super) const INK_LEVEL: f64 = 245.0;

/// A window counts for [`ink_ssim`] when ink lies within this many pixels of its centre, where
/// the σ = 1.5 Gaussian still weighs at least e⁻² of the centre along an axis.
const INK_RADIUS: usize = 3;

/// SSIM over ink (Task C11b, the calibration score): the mean SSIM of the 11 × 11 windows (the
/// same Gaussian windows and constants as [`mean_ssim`]) that hold ink, a pixel darker than
/// [`INK_LEVEL`] in either image, within [`INK_RADIUS`] pixels of their centre. Paper away from
/// the strokes, which every pen model matches trivially, does not count, so a blank image
/// scores low against an inked one. `0.0` when no window holds ink in either image (a
/// calibration crop always holds strokes, so ink must show), for images of different sizes and
/// for malformed buffers. An image under 11 pixels in either direction is scored with one window
/// over the whole image if it holds ink anywhere.
pub(super) fn ink_ssim(a: &RgbaImage, b: &RgbaImage) -> f64 {
    if a.width != b.width || a.height != b.height {
        return 0.0;
    }
    let (Some(x), Some(y)) = (luminance(a), luminance(b)) else {
        return 0.0;
    };
    let (w, h) = (a.width as usize, a.height as usize);
    let ink: Vec<bool> = x
        .iter()
        .zip(&y)
        .map(|(p, q)| *p < INK_LEVEL || *q < INK_LEVEL)
        .collect();
    if !ink.contains(&true) {
        return 0.0;
    }
    if w < WINDOW || h < WINDOW {
        return global(&x, &y);
    }
    // A summed-area table of the ink mask: entry (r, c) counts the ink in rows < r and columns
    // < c, so each window's core is counted in constant time.
    let stride = w + 1;
    let mut sat = vec![0_u32; stride * (h + 1)];
    for (r, row) in ink.chunks_exact(w).enumerate() {
        let mut run = 0_u32;
        for (c, &v) in row.iter().enumerate() {
            run += u32::from(v);
            let above = sat.get(r * stride + c + 1).copied().unwrap_or(0);
            if let Some(cell) = sat.get_mut((r + 1) * stride + c + 1) {
                *cell = above + run;
            }
        }
    }
    let at = |r: usize, c: usize| sat.get(r * stride + c).copied().unwrap_or(0);
    let out_w = w - (WINDOW - 1);
    let half = WINDOW / 2;
    let (mut sum, mut count) = (0.0, 0_usize);
    for (i, s) in window_scores(&x, &y, w).into_iter().enumerate() {
        let (cy, cx) = (i / out_w + half, i % out_w + half);
        let (r0, r1) = (cy - INK_RADIUS, cy + INK_RADIUS + 1);
        let (c0, c1) = (cx - INK_RADIUS, cx + INK_RADIUS + 1);
        if at(r1, c1) + at(r0, c0) > at(r0, c1) + at(r1, c0) {
            sum += s;
            count += 1;
        }
    }
    if count == 0 { 0.0 } else { sum / count as f64 }
}

/// Filters every `w`-pixel row of `map` with `g` over the positions where the window fits:
/// `out_w` values per row.
fn horizontal(map: &[f64], w: usize, out_w: usize, g: &[f64; WINDOW]) -> Vec<f64> {
    let mut out = Vec::with_capacity(out_w * (map.len() / w));
    for row in map.chunks_exact(w) {
        out.extend(
            row.windows(WINDOW)
                .map(|win| win.iter().zip(g).map(|(v, k)| v * k).sum::<f64>()),
        );
    }
    out
}

/// Filters every column of the `out_w`-wide `map` with `g` over the rows where the window fits.
fn vertical(map: &[f64], out_w: usize, g: &[f64; WINDOW]) -> Vec<f64> {
    let rows: Vec<&[f64]> = map.chunks_exact(out_w).collect();
    let mut out = Vec::with_capacity(out_w * rows.len().saturating_sub(WINDOW - 1));
    let mut acc = vec![0.0; out_w];
    for win in rows.windows(WINDOW) {
        acc.fill(0.0);
        for (row, k) in win.iter().zip(g) {
            for (a, v) in acc.iter_mut().zip(row.iter()) {
                *a += v * k;
            }
        }
        out.extend_from_slice(&acc);
    }
    out
}

/// How much of the two images' ink lies where the other's does (Task C11b, the calibration
/// score's second factor): the fraction of all ink pixels (darker than [`INK_LEVEL`]) of both
/// images that have ink of the other image within one pixel. 1 for ink in the same places (a
/// stroke edge one pixel off, as two rasterisers draw it, still counts), 0 when either image
/// shows no ink, or for images of different sizes or malformed buffers.
///
/// SSIM alone cannot carry the calibration: its luminance term barely notices a faint stroke
/// on paper (a window of grey 244.6 against white 255 scores 0.999), so a fit against a blank
/// device could pass by drawing its pen just below paper. Ink that is not where the device's is
/// scores 0 here, whatever its shade.
pub(super) fn ink_overlap(a: &RgbaImage, b: &RgbaImage) -> f64 {
    if a.width != b.width || a.height != b.height {
        return 0.0;
    }
    let (Some(x), Some(y)) = (luminance(a), luminance(b)) else {
        return 0.0;
    };
    let (w, h) = (a.width as usize, a.height as usize);
    let ink_x: Vec<bool> = x.iter().map(|p| *p < INK_LEVEL).collect();
    let ink_y: Vec<bool> = y.iter().map(|q| *q < INK_LEVEL).collect();
    let total = ink_x.iter().filter(|v| **v).count() + ink_y.iter().filter(|v| **v).count();
    if total == 0 {
        return 0.0;
    }
    // True when `mask` has ink within one pixel (the 3 × 3 neighbourhood) of `(r, c)`.
    let near = |mask: &[bool], r: usize, c: usize| {
        (r.saturating_sub(1)..(r + 2).min(h)).any(|rr| {
            (c.saturating_sub(1)..(c + 2).min(w))
                .any(|cc| mask.get(rr * w + cc).copied().unwrap_or(false))
        })
    };
    let mut covered = 0_usize;
    for (mine, other) in [(&ink_x, &ink_y), (&ink_y, &ink_x)] {
        for (i, _) in mine.iter().enumerate().filter(|(_, v)| **v) {
            if near(other, i / w, i % w) {
                covered += 1;
            }
        }
    }
    covered as f64 / total as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    fn img(w: u32, h: u32, f: impl Fn(u32, u32) -> u8) -> RgbaImage {
        let mut data = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                let v = f(x, y);
                data.extend_from_slice(&[v, v, v, 255]);
            }
        }
        RgbaImage {
            width: w,
            height: h,
            data,
            approximated: false,
        }
    }

    fn pattern(x: u32, y: u32) -> u8 {
        (((x / 8 + y / 8) % 2) * 200 + (x * 7 + y * 3) % 40) as u8
    }

    fn ssim(a: &RgbaImage, b: &RgbaImage) -> f64 {
        crate::golden::ssim(a, b)
    }

    #[test]
    fn identical_images_score_one_and_the_score_is_symmetric() {
        let a = img(64, 48, pattern);
        assert!((ssim(&a, &a) - 1.0).abs() < 1e-12);
        let b = img(64, 48, |x, y| {
            pattern(x, y).saturating_add(((x * y) % 5) as u8)
        });
        assert!((ssim(&a, &b) - ssim(&b, &a)).abs() < 1e-12);
    }

    #[test]
    fn noise_shifts_and_inversion_order_as_expected() {
        let a = img(96, 96, pattern);
        let noisy = img(96, 96, |x, y| {
            pattern(x, y).saturating_add(((x * 31 + y * 17) % 7) as u8)
        });
        let shifted = img(96, 96, |x, y| pattern(x + 1, y));
        let inverted = img(96, 96, |x, y| 255 - pattern(x, y));
        let (n, s, i) = (ssim(&a, &noisy), ssim(&a, &shifted), ssim(&a, &inverted));
        assert!(n > 0.9, "light noise {n}");
        assert!(s < 0.99 && s > 0.3, "one-pixel shift {s}");
        assert!(i < 0.1, "inversion {i}");
    }

    #[test]
    fn different_sizes_score_zero_and_tiny_images_use_one_window() {
        assert_eq!(ssim(&img(10, 10, pattern), &img(11, 10, pattern)), 0.0);
        let t = img(5, 5, pattern);
        assert!((ssim(&t, &t) - 1.0).abs() < 1e-12);
    }

    /// The constants and the luminance weights, from closed forms: two flat images differ only
    /// in the luminance term, and a flat image against a zero-mean pattern of variance 100 only
    /// in the structure term.
    #[test]
    fn closed_forms_pin_c1_c2_and_the_luminance_weights() {
        let luma = |r: f64, g: f64, b: f64| 0.299 * r + 0.587 * g + 0.114 * b;
        // Grey 100 against a colour whose luminance is exactly computable: windowed path.
        let flat = |w: u32, h: u32, rgb: [u8; 3]| RgbaImage {
            width: w,
            height: h,
            data: (0..w * h)
                .flat_map(|_| [rgb[0], rgb[1], rgb[2], 255])
                .collect(),
            approximated: false,
        };
        let (mx, my) = (luma(100.0, 100.0, 100.0), luma(10.0, 200.0, 50.0));
        let expected = (2.0 * mx * my + C1) / (mx * mx + my * my + C1);
        for (w, h) in [(40, 30), (6, 9)] {
            let got = ssim(&flat(w, h, [100, 100, 100]), &flat(w, h, [10, 200, 50]));
            assert!(
                (got - expected).abs() < 1e-9,
                "{w}x{h}: {got} vs {expected}"
            );
        }
        // Flat 128 against a 118/138 checkerboard (mean 128, variance 100), one window.
        let checker = img(4, 4, |x, y| if (x + y) % 2 == 0 { 118 } else { 138 });
        let got = ssim(&img(4, 4, |_, _| 128), &checker);
        let expected = C2 / (100.0 + C2);
        assert!((got - expected).abs() < 1e-9, "{got} vs {expected}");
    }

    /// The separable "valid" filtering equals a direct 11 × 11 window at every position.
    #[test]
    fn separable_filtering_matches_a_direct_window() {
        let a = img(23, 17, pattern);
        let b = img(23, 17, |x, y| pattern(y % 23, x % 17).wrapping_add(17));
        let (x, y) = (luminance(&a).unwrap(), luminance(&b).unwrap());
        let g = kernel();
        let (w, h) = (23_usize, 17_usize);
        let mut sum = 0.0;
        let mut count = 0.0;
        for oy in 0..=h - WINDOW {
            for ox in 0..=w - WINDOW {
                let mut m = [0.0_f64; 5];
                for j in 0..WINDOW {
                    for i in 0..WINDOW {
                        let k = g[i] * g[j];
                        let (p, q) = (x[(oy + j) * w + ox + i], y[(oy + j) * w + ox + i]);
                        m[0] += k * p;
                        m[1] += k * q;
                        m[2] += k * p * p;
                        m[3] += k * q * q;
                        m[4] += k * p * q;
                    }
                }
                sum += score(m[0], m[1], m[2], m[3], m[4]);
                count += 1.0;
            }
        }
        let direct = sum / count;
        assert!(
            (ssim(&a, &b) - direct).abs() < 1e-9,
            "{} vs {direct}",
            ssim(&a, &b)
        );
        assert!(direct < 0.99, "the pair differs: {direct}");
    }

    #[test]
    fn malformed_and_empty_images() {
        let mut short = img(12, 12, pattern);
        short.data.pop();
        assert_eq!(ssim(&short, &img(12, 12, pattern)), 0.0);
        assert_eq!(ssim(&img(12, 12, pattern), &short), 0.0);
        let empty = img(0, 0, pattern);
        assert_eq!(ssim(&empty, &empty), 1.0);
        assert_eq!(ssim(&img(0, 3, pattern), &img(0, 3, pattern)), 1.0);
    }

    /// A 60 × 40 page with one 4-pixel-wide black stroke across it at x = 20..24, and paper of
    /// `paper(x, y)` elsewhere.
    fn stroke(paper: impl Fn(u32, u32) -> u8) -> RgbaImage {
        img(60, 40, |x, y| {
            if (20..24).contains(&x) {
                0
            } else {
                paper(x, y)
            }
        })
    }

    #[test]
    fn ink_ssim_scores_only_windows_near_ink() {
        let clean = stroke(|_, _| 255);
        assert_eq!(ink_ssim(&clean, &clean), 1.0);
        // Paper texture far from the stroke (still lighter than INK_LEVEL) costs the plain score
        // but not the score over ink.
        let grainy = stroke(|x, y| {
            if x > 40 {
                246 + ((x * 7 + y * 3) % 9) as u8
            } else {
                255
            }
        });
        assert!(ssim(&clean, &grainy) < 0.99, "{}", ssim(&clean, &grainy));
        assert_eq!(ink_ssim(&clean, &grainy), 1.0);
        // A blank page against the stroke: every counted window lacks the stroke.
        let blank = img(60, 40, |_, _| 255);
        let s = ink_ssim(&blank, &clean);
        assert!(s < 0.2 && s == ink_ssim(&clean, &blank), "{s}");
        assert!(
            ssim(&blank, &clean) > s,
            "the plain score is lifted by the paper"
        );
        // A wider stroke scores below 1, above the blank page.
        let wide = img(60, 40, |x, _| if (19..25).contains(&x) { 0 } else { 255 });
        let w = ink_ssim(&clean, &wide);
        assert!(w < 1.0 && w > s, "{w}");
    }

    #[test]
    fn ink_ssim_without_ink_sizes_or_bytes_is_zero() {
        let blank = img(60, 40, |_, _| 255);
        assert_eq!(ink_ssim(&blank, &blank), 0.0, "a crop must show ink");
        let light = img(60, 40, |x, _| if x == 30 { 246 } else { 255 });
        assert_eq!(
            ink_ssim(&light, &blank),
            0.0,
            "lighter than INK_LEVEL is paper"
        );
        assert_eq!(ink_ssim(&stroke(|_, _| 255), &img(59, 40, |_, _| 255)), 0.0);
        let mut short = stroke(|_, _| 255);
        short.data.pop();
        assert_eq!(ink_ssim(&short, &stroke(|_, _| 255)), 0.0);
        // Under 11 pixels: one window over the whole image when it holds ink.
        let tiny = img(8, 8, |x, _| if x < 2 { 0 } else { 255 });
        assert_eq!(ink_ssim(&tiny, &tiny), 1.0);
        assert_eq!(
            ink_ssim(&img(8, 8, |_, _| 255), &img(8, 8, |_, _| 255)),
            0.0
        );
        // Ink only in the border no window centre reaches (columns 0..2) counts nowhere.
        let edge = img(60, 40, |x, _| if x < 2 { 0 } else { 255 });
        assert_eq!(ink_ssim(&edge, &edge), 0.0);
    }

    #[test]
    fn ink_overlap_needs_ink_in_the_same_places_within_a_pixel() {
        let clean = stroke(|_, _| 255);
        assert_eq!(ink_overlap(&clean, &clean), 1.0);
        // One pixel to the side, as another rasteriser may draw the edge: still all covered.
        let shifted = img(60, 40, |x, _| if (21..25).contains(&x) { 0 } else { 255 });
        assert_eq!(ink_overlap(&clean, &shifted), 1.0);
        // Far away: none of it.
        let far = img(60, 40, |x, _| if (40..44).contains(&x) { 0 } else { 255 });
        assert_eq!(ink_overlap(&clean, &far), 0.0);
        // Blank, or a stroke faded almost to paper against a blank page: 0, however faint.
        let blank = img(60, 40, |_, _| 255);
        assert_eq!(ink_overlap(&clean, &blank), 0.0);
        let faint = img(60, 40, |x, _| if (15..30).contains(&x) { 244 } else { 255 });
        assert_eq!(ink_overlap(&faint, &blank), 0.0);
        assert!(
            ink_ssim(&faint, &blank) > 0.5,
            "why SSIM alone is not enough"
        );
        // A smudge where the device shows the stroke covers almost none of the stroke.
        let smudge = img(60, 40, |x, y| if x == 22 && y == 20 { 0 } else { 255 });
        let s = ink_overlap(&clean, &smudge);
        assert!(s > 0.0 && s < 0.1, "{s}");
        // Sizes and bytes.
        assert_eq!(ink_overlap(&clean, &img(59, 40, |_, _| 0)), 0.0);
        let mut short = stroke(|_, _| 255);
        short.data.pop();
        assert_eq!(ink_overlap(&short, &clean), 0.0);
        assert_eq!(ink_overlap(&img(0, 0, |_, _| 0), &img(0, 0, |_, _| 0)), 0.0);
    }
}
