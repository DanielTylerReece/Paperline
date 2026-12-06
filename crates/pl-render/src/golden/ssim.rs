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
}
