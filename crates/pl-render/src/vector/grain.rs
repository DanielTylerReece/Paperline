// SPDX-License-Identifier: AGPL-3.0-or-later
//! Paperline's procedural ink grain (spec §8.4 "procedural grain texture sampled in page space").
//! Task C10a.
//!
//! The CPU export path (this module, through a luminosity soft mask) and the GPU ink shaders
//! (Task E11, which ports [`grain`] to GLSL) compute the same function, so a grained stroke looks
//! the same on screen and in an export. It depends only on page coordinates, so it does not swim
//! when the view pans or zooms.
//!
//! ```text
//! grain(x, y, s) = 1 − s × noise(x / 2, y / 2)
//! noise(u, v)    = bilinear interpolation of h over the integer lattice:
//!                  i = ⌊u⌋, j = ⌊v⌋, fx = u − i, fy = v − j,
//!                  lerp(lerp(h(i, j), h(i+1, j), fx), lerp(h(i, j+1), h(i+1, j+1), fx), fy)
//! h(i, j)        = (fmix32((i · 73856093) XOR (j · 19349663) XOR 0x9E3779B9) & 0xFFFF) / 65535
//! fmix32(h)      = h ^= h >> 16; h ·= 0x85EBCA6B; h ^= h >> 13; h ·= 0xC2B2AE35; h ^= h >> 16
//! ```
//!
//! `x`, `y` are page units (one lattice cell is 2 × 2 units); `s` is the pen's grain strength
//! 0..=1 (`StrokeGeom::grain`, `InkVertex.corner` bits 8..16 / 255). The products in `h` are
//! wrapping 32-bit signed multiplies whose result is read as unsigned (GLSL: `int` multiply, then
//! `uint(..)`); every operation of `fmix32` (MurmurHash3's 32-bit finaliser: logical right
//! shifts and wrapping `uint` multiplies) wraps the same way, and so does `i + 1`. The finaliser
//! makes neighbouring cells independent: without it the low bits of the products fall by a
//! constant step from cell to cell and the grain is a plaid (contract amendment CA41). A coordinate that is not finite has no grain (factor 1).
//! The result lies in `1 − s ..= 1` and multiplies the stroke's alpha.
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

/// The seed mixed into every lattice hash.
const SEED: u32 = 0x9E37_79B9;

/// The lattice value `h(i, j)` in `0..=1` (the module documentation gives the function).
pub(crate) fn lattice(i: i32, j: i32) -> f32 {
    let combined = (i.wrapping_mul(73_856_093) ^ j.wrapping_mul(19_349_663)) as u32 ^ SEED;
    (fmix32(combined) & 0xFFFF) as f32 / 65_535.0
}

/// MurmurHash3's 32-bit finaliser: every input bit reaches every output bit.
fn fmix32(mut h: u32) -> u32 {
    h ^= h >> 16;
    h = h.wrapping_mul(0x85EB_CA6B);
    h ^= h >> 13;
    h = h.wrapping_mul(0xC2B2_AE35);
    h ^= h >> 16;
    h
}

/// Bilinear value noise at lattice coordinates `(u, v)`, in `0..=1`; 0 when either is not finite.
fn noise(u: f32, v: f32) -> f32 {
    if !(u.is_finite() && v.is_finite()) {
        return 0.0;
    }
    let (fu, fv) = (u.floor(), v.floor());
    // `as` saturates beyond i32; the fractions are then held to 0..=1.
    let (i, j) = (fu as i32, fv as i32);
    let (fx, fy) = ((u - fu).clamp(0.0, 1.0), (v - fv).clamp(0.0, 1.0));
    let (i1, j1) = (i.wrapping_add(1), j.wrapping_add(1));
    let top = lerp(lattice(i, j), lattice(i1, j), fx);
    let bottom = lerp(lattice(i, j1), lattice(i1, j1), fx);
    lerp(top, bottom, fy).clamp(0.0, 1.0)
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// The grain factor at page point `(x, y)` for strength `strength` (held to 0..=1): `1 − s ×
/// noise(x / 2, y / 2)`, in `1 − s ..= 1`. Strength 0 (or not a number) is exactly 1.
pub(crate) fn grain(x: f32, y: f32, strength: f32) -> f32 {
    let s = if strength.is_nan() {
        0.0
    } else {
        strength.clamp(0.0, 1.0)
    };
    if s == 0.0 {
        return 1.0;
    }
    1.0 - s * noise(x / 2.0, y / 2.0)
}

/// Most pixels of one grain image (16 Mi, one byte each): a box whose area in page units is larger
/// gets a coarser image (more than one unit per pixel), interpolated when drawn.
pub(crate) const IMAGE_PX: f64 = 16_777_216.0;

/// The grain image grid over a `w × h` box (page units), shared by every backend so the device
/// path and the PDF writer sample [`mask_pixels`] at the same points: units per pixel (1, or the
/// coarser step that keeps the box within [`IMAGE_PX`]), then columns and rows (each the box's
/// extent in pixels rounded up, at least 1).
pub(crate) fn grid(w: f64, h: f64) -> (f64, f64, f64) {
    let upp = (w * h / IMAGE_PX).sqrt().max(1.0);
    (upp, (w / upp).ceil().max(1.0), (h / upp).ceil().max(1.0))
}

/// A grey mask image of the grain over a box: `w × h` pixels, row-major, one byte per pixel
/// (`round(grain × 255)`), pixel `(i, j)` sampled at its centre, `(x0 + (i + 0.5) ×
/// units_per_px, y0 + (j + 0.5) × units_per_px)` in page units. The caller bounds `w × h`.
pub(crate) fn mask_pixels(
    x0: f32,
    y0: f32,
    w: u32,
    h: u32,
    units_per_px: f32,
    strength: f32,
) -> Vec<u8> {
    let (w, h) = (w as usize, h as usize);
    let mut out = Vec::with_capacity(w.saturating_mul(h));
    for row in 0..h {
        let y = y0 + (row as f32 + 0.5) * units_per_px;
        for col in 0..w {
            let x = x0 + (col as f32 + 0.5) * units_per_px;
            out.push((grain(x, y, strength) * 255.0).round() as u8);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grain_is_deterministic_bounded_and_in_page_space() {
        assert_eq!(grain(10.0, 20.0, 0.6), grain(10.0, 20.0, 0.6));
        for i in 0..1000 {
            let (x, y) = (i as f32 * 0.731, i as f32 * 1.917);
            let g = grain(x, y, 0.6);
            assert!((0.4..=1.0).contains(&g), "{g}");
        }
        assert_eq!(grain(3.0, 4.0, 0.0), 1.0, "strength 0 is no grain");
        // On a lattice corner the value is exactly 1 − s·h(i, j).
        assert!((grain(4.0, 6.0, 1.0) - (1.0 - lattice(2, 3))).abs() < 1e-6);
    }

    #[test]
    fn grain_varies_across_the_page() {
        let samples: Vec<f32> = (0..1000)
            .map(|i| grain(i as f32 * 0.731, i as f32 * 1.917, 0.6))
            .collect();
        let (lo, hi) = samples
            .iter()
            .fold((f32::MAX, f32::MIN), |(lo, hi), &g| (lo.min(g), hi.max(g)));
        assert!(hi - lo > 0.3, "{lo}..{hi}: grain must vary");
        assert_ne!(lattice(0, 0), lattice(1, 0));
    }

    /// Pearson correlation of the lattice with itself shifted by `(dx, dy)`, over 64 × 64 cells.
    fn correlation(dx: i32, dy: i32) -> f64 {
        let pairs: Vec<(f64, f64)> = (-32..32)
            .flat_map(|i| (-32..32).map(move |j| (i, j)))
            .map(|(i, j)| (f64::from(lattice(i, j)), f64::from(lattice(i + dx, j + dy))))
            .collect();
        let n = pairs.len() as f64;
        let (ma, mb) = (
            pairs.iter().map(|p| p.0).sum::<f64>() / n,
            pairs.iter().map(|p| p.1).sum::<f64>() / n,
        );
        let cov: f64 = pairs.iter().map(|p| (p.0 - ma) * (p.1 - mb)).sum();
        let va: f64 = pairs.iter().map(|p| (p.0 - ma).powi(2)).sum();
        let vb: f64 = pairs.iter().map(|p| (p.1 - mb).powi(2)).sum();
        cov / (va * vb).sqrt()
    }

    #[test]
    fn the_lattice_is_noise_not_a_ramp() {
        // The first hash's low 16 bits fell by a constant step from cell to cell (a plaid of two
        // ramps, review I2): neighbouring cells must be uncorrelated and the steps must vary.
        for (dx, dy) in [(1, 0), (0, 1), (1, 1), (1, -1), (2, 0), (0, 2)] {
            let r = correlation(dx, dy);
            assert!(r.abs() < 0.1, "correlation at ({dx}, {dy}): {r}");
        }
        let steps: std::collections::BTreeSet<i32> = (0..256)
            .map(|i| ((lattice(i + 1, 0) - lattice(i, 0)) * 1.0e4).round() as i32)
            .collect();
        assert!(steps.len() > 200, "{} distinct steps", steps.len());
        let mean: f32 = (0..4096).map(|k| lattice(k % 64, k / 64)).sum::<f32>() / 4096.0;
        assert!((0.45..0.55).contains(&mean), "{mean}");
    }

    #[test]
    fn the_lattice_is_pinned_for_the_shader_port() {
        // E11 ports `lattice` to GLSL (contract amendment CA41): these exact values, as 16-bit
        // integers, are its check.
        let cells = [
            (0, 0),
            (1, 0),
            (0, 1),
            (-1, -1),
            (2, 3),
            (1000, -1000),
            (i32::MAX, i32::MIN),
        ];
        let got: Vec<u32> = cells
            .iter()
            .map(|&(i, j)| (lattice(i, j) * 65_535.0).round() as u32)
            .collect();
        assert_eq!(got, vec![12046, 27954, 17697, 60858, 9663, 1273, 13102]);
    }

    #[test]
    fn the_grain_mask_image_matches_the_function() {
        let img = mask_pixels(0.0, 0.0, 16, 16, 1.0, 0.5);
        assert_eq!(img.len(), 256);
        assert_eq!(
            img[0],
            (grain(0.5, 0.5, 0.5) * 255.0).round() as u8,
            "sampled at pixel centres"
        );
    }
}
