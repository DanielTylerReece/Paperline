// SPDX-License-Identifier: AGPL-3.0-or-later
//! Render goldens (spec §15.6 "Render regression"): the SSIM score the golden tests compare a
//! render with its approved PNG by (threshold 0.99), Task C11a; and pen calibration
//! ([`calib`]: the box guide, crops, the scrubber and the fit of each pen's parameters against
//! the tablet's own rendering), Task C11b.
//!
//! The SSIM is pure Rust on the caller's thread; the calibration fit also renders pages with
//! MuPDF (see [`calib::fit_pen`]).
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

pub mod calib;
mod fit;
mod ssim;

use crate::export::RgbaImage;

/// The mean structural similarity (SSIM, Wang et al. 2004) of two opaque RGBA rasters, in
/// `[-1, 1]` (1 for identical images).
///
/// Both are compared on luminance `Y = 0.299 R + 0.587 G + 0.114 B` (alpha is ignored: the
/// rasters are opaque) through an 11 × 11 Gaussian window with σ = 1.5 and the constants
/// `C1 = (0.01 × 255)²`, `C2 = (0.03 × 255)²`, averaged over every window position fully inside
/// the image. An image smaller than 11 pixels in either direction is scored with one window over
/// the whole image. Images of different sizes, or whose `data` does not hold `width × height × 4`
/// bytes, score `0.0`. The score is symmetric.
pub fn ssim(a: &RgbaImage, b: &RgbaImage) -> f64 {
    ssim::mean_ssim(a, b)
}
