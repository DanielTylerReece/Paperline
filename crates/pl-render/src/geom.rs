// SPDX-License-Identifier: AGPL-3.0-or-later
//! Page geometry: units, rectangles, PDF page boxes and page descriptors. Filled by Task C7
//! (everything below these first items).

/// A rectangle in page units (or points, where a doc comment says so).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    /// Left.
    pub x: f32,
    /// Top.
    pub y: f32,
    /// Width.
    pub w: f32,
    /// Height.
    pub h: f32,
}

/// A session-local handle for an open document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DocKey(pub u64);

/// Page units per PDF point on PDF/EPUB-backed pages (spec §8.6: 1 unit = 72/226 pt).
pub const UNITS_PER_PT: f32 = 226.0 / 72.0;

/// Page boxes of a PDF, read by the pool's info job.
#[derive(Debug, Clone, PartialEq)]
pub struct PdfInfo {
    /// One entry per PDF page.
    pub pages: Vec<PdfPageBox>,
}

/// One page's crop box (unrotated, points) and `/Rotate` (0, 90, 180 or 270).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PdfPageBox {
    /// Crop-box width.
    pub crop_w_pt: f32,
    /// Crop-box height.
    pub crop_h_pt: f32,
    /// Page rotation.
    pub rotate: u16,
}
