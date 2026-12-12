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

/// The five Gaussian-filtered moments of a `w`-pixel-wide pair, `[μx, μy, E[x²], E[y²], E[xy]]`,
/// over every window position fully inside the image (separable, "valid" region only,
/// horizontal then vertical), row-major with `w − 10` values per row.
fn moments(x: &[f64], y: &[f64], w: usize) -> [Vec<f64>; 5] {
    let g = kernel();
    let out_w = w - (WINDOW - 1);
    let filter = |map: &[f64]| vertical(&horizontal(map, w, out_w, &g), out_w, &g);
    let mx = filter(x);
    let my = filter(y);
    let exx = filter(&x.iter().map(|p| p * p).collect::<Vec<_>>());
    let eyy = filter(&y.iter().map(|q| q * q).collect::<Vec<_>>());
    let exy = filter(&x.iter().zip(y).map(|(p, q)| p * q).collect::<Vec<_>>());
    [mx, my, exx, eyy, exy]
}

/// The mean SSIM over every window position fully inside a `w`-pixel-wide image.
fn windowed(x: &[f64], y: &[f64], w: usize) -> f64 {
    let [mx, my, exx, eyy, exy] = moments(x, y, w);
    let mut sum = 0.0;
    for ((((&mx, &my), &exx), &eyy), &exy) in mx.iter().zip(&my).zip(&exx).zip(&eyy).zip(&exy) {
        sum += score(mx, my, exx, eyy, exy);
    }
    sum / mx.len() as f64
}

/// The SSIM of every window position fully inside a `w`-pixel-wide image, row-major.
fn window_scores(x: &[f64], y: &[f64], w: usize) -> Vec<f64> {
    let [mx, my, exx, eyy, exy] = moments(x, y, w);
    mx.iter()
        .zip(&my)
        .zip(&exx)
        .zip(&eyy)
        .zip(&exy)
        .map(|((((&mx, &my), &exx), &eyy), &exy)| score(mx, my, exx, eyy, exy))
        .collect()
}

/// The ink channel of the calibration score (Task C11b): `min(R, G, B)` of every pixel, row-major
/// (the darkest channel, so light-coloured ink shows: the palette yellow at the highlighter's 0.3
/// over white is about (254, 253, 186), luminance 245.6 but 186 here); `None` when `data` does not
/// hold exactly `width × height × 4` bytes.
fn ink_channel(img: &RgbaImage) -> Option<Vec<f64>> {
    let count = (img.width as usize).checked_mul(img.height as usize)?;
    if count.checked_mul(4)? != img.data.len() {
        return None;
    }
    let (pixels, _) = img.data.as_chunks::<4>();
    Some(
        pixels
            .iter()
            .map(|&[r, g, b, _]| f64::from(r.min(g).min(b)))
            .collect(),
    )
}

/// Ink-channel value below which a pixel is ink rather than paper (paper is 255). The faintest
/// palette ink, pink `0xFFC0CB` at the shader's opacity 0.1 over white, is about 248.7. Task
/// C11b.
pub(super) const INK_LEVEL: f64 = 250.0;

/// A window counts for the SSIM over ink when ink lies within this many pixels of its centre,
/// where the σ = 1.5 Gaussian still weighs at least e⁻² of the centre along an axis.
const INK_RADIUS: usize = 3;

/// The three factors of the calibration score of a render against a device crop (Task C11b;
/// [`InkScore::value`] is their product). All are computed on [`ink_channel`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct InkScore {
    /// SSIM over ink: the mean SSIM of the 11 × 11 windows (the same Gaussian windows and
    /// constants as [`mean_ssim`]) that hold ink, a pixel darker than [`INK_LEVEL`] in either
    /// image, within [`INK_RADIUS`] pixels of their centre. Paper away from the strokes, which
    /// every pen model matches trivially, does not count. An image under 11 pixels in either
    /// direction is scored with one window over the whole image.
    pub(super) ssim: f64,
    /// Ink overlap: the share of both images' ink pixels that have ink of the other image within
    /// one pixel (a stroke edge one pixel off, as two rasterisers draw it, still counts). Ink the
    /// device does not show scores 0 here, however faint: SSIM alone barely sees a faint flat
    /// stroke on paper (a window of 244.6 against 255 scores 0.999), so without this factor a fit
    /// against a blank device could pass by fading its pen almost to paper.
    pub(super) overlap: f64,
    /// Ink mass: `min(Dr, Dd) / max(Dr, Dd)` with `D = Σ (255 − v)` over the union of both
    /// images' ink, grown by one pixel. A tone error (a wrong opacity or grey) moves `D` in
    /// proportion and SSIM hardly at all: 25 % more opacity gives about 0.8.
    pub(super) tone: f64,
}

impl InkScore {
    /// The score: `ssim × overlap × tone`; 1 for identical crops, 0 when either shows no ink.
    pub(super) fn value(&self) -> f64 {
        self.ssim * self.overlap * self.tone
    }
}

/// The standard deviation, in pixels, of the Gaussian low-pass the grain pens are scored through
/// (review round 2, R1): one cell of the grain lattice (2 page units, `vector/grain.rs`), so the
/// texture inside a stroke averages out while its width and tone stay. The tablet's grain is an
/// independent random texture, which no pen model can reproduce pixel for pixel: unfiltered, the
/// true paintbrush scores 0.63 against its own strokes drawn with another grain pattern.
pub(super) const GRAIN_SIGMA: f64 = 2.0;

/// [`InkScore`] of `a` against `b`, with both ink channels first low-passed by a Gaussian of
/// standard deviation `sigma` pixels (edges extended) when `sigma` is given: all zero for images
/// of different sizes, malformed buffers, or images where either shows no ink.
pub(super) fn ink_score(a: &RgbaImage, b: &RgbaImage, sigma: Option<f64>) -> InkScore {
    let zero = InkScore {
        ssim: 0.0,
        overlap: 0.0,
        tone: 0.0,
    };
    if a.width != b.width || a.height != b.height {
        return zero;
    }
    let (Some(x), Some(y)) = (ink_channel(a), ink_channel(b)) else {
        return zero;
    };
    let (w, h) = (a.width as usize, a.height as usize);
    let (x, y) = match sigma {
        Some(s) => (gaussian_blur(&x, w, h, s), gaussian_blur(&y, w, h, s)),
        None => (x, y),
    };
    let ink_x: Vec<bool> = x.iter().map(|p| *p < INK_LEVEL).collect();
    let ink_y: Vec<bool> = y.iter().map(|q| *q < INK_LEVEL).collect();
    let count = |m: &[bool]| m.iter().filter(|v| **v).count();
    let (nx, ny) = (count(&ink_x), count(&ink_y));
    if nx == 0 || ny == 0 {
        return zero;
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
    let overlap = covered as f64 / (nx + ny) as f64;
    let union: Vec<bool> = ink_x.iter().zip(&ink_y).map(|(p, q)| *p || *q).collect();
    let (mut dx, mut dy) = (0.0, 0.0);
    for (i, (p, q)) in x.iter().zip(&y).enumerate() {
        if near(&union, i / w, i % w) {
            dx += 255.0 - p;
            dy += 255.0 - q;
        }
    }
    let tone = if dx.max(dy) > 0.0 {
        dx.min(dy) / dx.max(dy)
    } else {
        0.0
    };
    InkScore {
        ssim: ssim_over(&x, &y, &union, w, h),
        overlap,
        tone,
    }
}

/// The mean SSIM of the windows whose centre has `ink` within [`INK_RADIUS`] pixels (`ink`
/// holds some; one window over the whole image when it is under 11 pixels either way).
fn ssim_over(x: &[f64], y: &[f64], ink: &[bool], w: usize, h: usize) -> f64 {
    if w < WINDOW || h < WINDOW {
        return global(x, y);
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
    for (i, s) in window_scores(x, y, w).into_iter().enumerate() {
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

/// `map` (`w` × `h`, row-major) low-passed by a normalised Gaussian of standard deviation
/// `sigma` pixels (taps out to 3σ), separably; pixels beyond the edges repeat the edge, so the
/// result has the same size.
fn gaussian_blur(map: &[f64], w: usize, h: usize, sigma: f64) -> Vec<f64> {
    if w == 0 || h == 0 || sigma.is_nan() || sigma <= 0.0 {
        return map.to_vec();
    }
    let radius = (3.0 * sigma).ceil() as isize;
    let mut taps: Vec<f64> = (-radius..=radius)
        .map(|d| (-((d * d) as f64) / (2.0 * sigma * sigma)).exp())
        .collect();
    let sum: f64 = taps.iter().sum();
    taps.iter_mut().for_each(|t| *t /= sum);
    let at = |v: &[f64], r: isize, c: isize| {
        let r = r.clamp(0, h as isize - 1) as usize;
        let c = c.clamp(0, w as isize - 1) as usize;
        v.get(r * w + c).copied().unwrap_or(255.0)
    };
    let mut across = vec![0.0; map.len()];
    for r in 0..h as isize {
        for c in 0..w as isize {
            let mut s = 0.0;
            for (k, t) in (-radius..=radius).zip(&taps) {
                s += t * at(map, r, c + k);
            }
            if let Some(v) = across.get_mut(r as usize * w + c as usize) {
                *v = s;
            }
        }
    }
    let mut out = vec![0.0; map.len()];
    for r in 0..h as isize {
        for c in 0..w as isize {
            let mut s = 0.0;
            for (k, t) in (-radius..=radius).zip(&taps) {
                s += t * at(&across, r + k, c);
            }
            if let Some(v) = out.get_mut(r as usize * w + c as usize) {
                *v = s;
            }
        }
    }
    out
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

    /// A 60 × 40 white page with a stroke of colour `rgb` at x = `from..to`.
    fn coloured(from: u32, to: u32, rgb: [u8; 3]) -> RgbaImage {
        let mut data = Vec::with_capacity(60 * 40 * 4);
        for _ in 0..40 {
            for x in 0..60 {
                let [r, g, b] = if (from..to).contains(&x) {
                    rgb
                } else {
                    [255; 3]
                };
                data.extend_from_slice(&[r, g, b, 255]);
            }
        }
        RgbaImage {
            width: 60,
            height: 40,
            data,
            approximated: false,
        }
    }

    #[test]
    fn the_ink_score_counts_only_windows_near_ink() {
        let clean = stroke(|_, _| 255);
        let s = ink_score(&clean, &clean, None);
        assert_eq!((s.ssim, s.overlap, s.tone, s.value()), (1.0, 1.0, 1.0, 1.0));
        // Paper texture far from the stroke (still lighter than INK_LEVEL) costs the plain score
        // but not the score over ink.
        let grainy = stroke(|x, y| {
            if x > 40 {
                251 + ((x * 7 + y * 3) % 5) as u8
            } else {
                255
            }
        });
        assert!(ssim(&clean, &grainy) < 0.995, "{}", ssim(&clean, &grainy));
        assert_eq!(ink_score(&clean, &grainy, None).value(), 1.0);
        // A wider stroke scores below 1 on every factor but the overlap (its edge is one pixel
        // off).
        let wide = img(60, 40, |x, _| if (19..25).contains(&x) { 0 } else { 255 });
        let w = ink_score(&clean, &wide, None);
        assert!(w.ssim < 1.0 && w.tone < 1.0 && w.overlap == 1.0, "{w:?}");
        assert_eq!(w, ink_score(&wide, &clean, None), "symmetric");
    }

    #[test]
    fn a_blank_or_faint_image_against_ink_scores_zero() {
        let clean = stroke(|_, _| 255);
        let blank = img(60, 40, |_, _| 255);
        assert_eq!(ink_score(&blank, &clean, None).value(), 0.0);
        assert_eq!(
            ink_score(&blank, &blank, None).value(),
            0.0,
            "a crop must show ink"
        );
        // A stroke faded almost to paper against a blank page: SSIM over ink alone would be
        // high; the overlap is 0 whatever the shade.
        let faint = img(60, 40, |x, _| if (15..30).contains(&x) { 249 } else { 255 });
        assert_eq!(ink_score(&faint, &blank, None).value(), 0.0);
        let lighter = img(60, 40, |x, _| if x == 30 { 251 } else { 255 });
        assert_eq!(
            ink_score(&lighter, &lighter, None).value(),
            0.0,
            "251 is paper"
        );
    }

    #[test]
    fn the_overlap_tolerates_one_pixel_and_no_more() {
        let clean = stroke(|_, _| 255);
        let shifted = img(60, 40, |x, _| if (21..25).contains(&x) { 0 } else { 255 });
        assert_eq!(ink_score(&clean, &shifted, None).overlap, 1.0);
        let far = img(60, 40, |x, _| if (40..44).contains(&x) { 0 } else { 255 });
        assert_eq!(ink_score(&clean, &far, None).overlap, 0.0);
        let smudge = img(60, 40, |x, y| if x == 22 && y == 20 { 0 } else { 255 });
        let s = ink_score(&clean, &smudge, None).overlap;
        assert!(s > 0.0 && s < 0.1, "{s}");
    }

    #[test]
    fn a_tone_error_costs_the_tone_factor_in_proportion() {
        // A 10-pixel stroke at grey 180 against the same at 255 − 1.25 × 75: 25 % more ink.
        let light = img(60, 40, |x, _| if (20..30).contains(&x) { 180 } else { 255 });
        let dark = img(60, 40, |x, _| if (20..30).contains(&x) { 161 } else { 255 });
        let s = ink_score(&light, &dark, None);
        assert!((s.tone - 75.0 / 94.0).abs() < 1e-9, "{s:?}");
        assert_eq!(s.overlap, 1.0);
        assert!(s.ssim > 0.97, "SSIM barely sees it: {s:?}");
        assert!(s.value() < 0.82, "{s:?}");
    }

    #[test]
    fn light_coloured_ink_shows_on_the_darkest_channel() {
        // The palette yellow 0xFBF719 at the highlighter's 0.3 over white: (254, 253, 186).
        let yellow = coloured(20, 35, [254, 253, 186]);
        let lum = 0.299 * 254.0 + 0.587 * 253.0 + 0.114 * 186.0;
        assert!(
            255.0 - lum < 10.0,
            "on luminance it is under 10 levels from paper: {lum}"
        );
        assert_eq!(ink_score(&yellow, &yellow, None).value(), 1.0);
        assert_eq!(
            ink_score(&yellow, &coloured(0, 0, [0; 3]), None).value(),
            0.0
        );
        // At 25 % more opacity the blue channel is 255 − 1.25 × 69 ≈ 169: the tone factor sees it.
        let deeper = coloured(20, 35, [254, 252, 169]);
        let s = ink_score(&yellow, &deeper, None);
        assert!(s.tone < 0.85 && s.overlap == 1.0, "{s:?}");
        // Pink 0xFFC0CB at the shader's 0.1: (255, 249, 250), darkest channel 249 < INK_LEVEL.
        let pink = coloured(20, 35, [255, 249, 250]);
        assert_eq!(ink_score(&pink, &pink, None).value(), 1.0);
    }

    #[test]
    fn the_gaussian_blur_keeps_flat_maps_and_ink_mass() {
        let flat = vec![200.0; 30 * 20];
        let blurred = gaussian_blur(&flat, 30, 20, GRAIN_SIGMA);
        assert!(blurred.iter().all(|v| (v - 200.0).abs() < 1e-9));
        // A dot well inside the map spreads but keeps its ink, and spreads symmetrically.
        let mut dot = vec![255.0; 31 * 31];
        dot[15 * 31 + 15] = 0.0;
        let b = gaussian_blur(&dot, 31, 31, GRAIN_SIGMA);
        let ink = |m: &[f64]| m.iter().map(|v| 255.0 - v).sum::<f64>();
        assert!((ink(&b) - 255.0).abs() < 1e-6, "{}", ink(&b));
        assert!(b[15 * 31 + 15] > 200.0 && b[15 * 31 + 15] < 255.0);
        assert!((b[15 * 31 + 13] - b[15 * 31 + 17]).abs() < 1e-9);
        assert!((b[13 * 31 + 15] - b[15 * 31 + 13]).abs() < 1e-9);
        // No smoothing for a zero or NaN sigma or an empty map.
        assert_eq!(gaussian_blur(&dot, 31, 31, 0.0), dot);
        assert_eq!(gaussian_blur(&dot, 31, 31, f64::NAN), dot);
        assert!(gaussian_blur(&[], 0, 0, 2.0).is_empty());
    }

    #[test]
    fn the_low_pass_scores_the_stroke_not_its_grain_texture() {
        // The same 8-pixel stroke with the same mean tone, its grain in opposite phases (what an
        // independent texture does): pixel for pixel the two disagree, through the low-pass they
        // are the same stroke.
        let grain = |phase: u32| {
            img(60, 40, move |x, y| {
                if (20..28).contains(&x) {
                    if (x / 2 + y / 2 + phase).is_multiple_of(2) {
                        40
                    } else {
                        160
                    }
                } else {
                    255
                }
            })
        };
        let (a, b) = (grain(0), grain(1));
        let raw = ink_score(&a, &b, None).value();
        let low = ink_score(&a, &b, Some(GRAIN_SIGMA)).value();
        assert!(raw < 0.5, "{raw}");
        assert!(low > 0.95, "{low}");
        // The low-pass still tells a wider stroke from a narrower one.
        let wide = img(60, 40, |x, _| if (16..32).contains(&x) { 100 } else { 255 });
        assert!(ink_score(&a, &wide, Some(GRAIN_SIGMA)).value() < 0.8);
    }

    #[test]
    fn the_ink_score_of_sizes_bytes_and_tiny_images() {
        let clean = stroke(|_, _| 255);
        assert_eq!(ink_score(&clean, &img(59, 40, |_, _| 0), None).value(), 0.0);
        let mut short = stroke(|_, _| 255);
        short.data.pop();
        assert_eq!(ink_score(&short, &clean, None).value(), 0.0);
        assert_eq!(
            ink_score(&img(0, 0, |_, _| 0), &img(0, 0, |_, _| 0), None).value(),
            0.0
        );
        // Under 11 pixels: one window over the whole image.
        let tiny = img(8, 8, |x, _| if x < 2 { 0 } else { 255 });
        assert_eq!(ink_score(&tiny, &tiny, None).value(), 1.0);
        // Ink only in the border no window centre reaches (columns 0..2): no window counts.
        let edge = img(60, 40, |x, _| if x < 2 { 0 } else { 255 });
        assert_eq!(ink_score(&edge, &edge, None).ssim, 0.0);
    }
}
