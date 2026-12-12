// SPDX-License-Identifier: AGPL-3.0-or-later
//! Page geometry: units, rectangles, PDF page boxes and page descriptors. Filled by Task C7
//! (everything below these first items).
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

mod describe;

use pl_format::ids::{Hash, PageId};
use pl_format::json::Content;

use crate::error::RenderError;
use crate::pool::{LEVEL_SCALES, MAX_LEVEL, MIN_LEVEL, TILE_PX, level_scale};

/// Points per page unit.
const K: f32 = 1.0 / UNITS_PER_PT;

/// The longest note-page side in page units: `MAX_PAGE_PT`, the bound Info holds PDF pages to.
const MAX_NOTE_UNITS: f32 = MAX_PAGE_PT * UNITS_PER_PT;

// --- Page-size rules shared with the render pool. The pool's tile job and Info use them, and so
// does `PageGeometry`, so a page's raster here is the raster the pool renders.

/// The largest page side Info reports, in points: the widest page whose raster at `MAX_LEVEL`
/// still fits the tile address space (`u16` tile indices of `TILE_PX` pixels), in whole points,
/// less one so the f32 products in the tile job cannot round past it. Derived from those
/// constants, so it follows them (734,603 points at the time of writing, about 259 m; real pages
/// are some 50 times smaller, PDF recommending at most 14,400 units a side). A hostile box or
/// `/UserUnit` can state up to about 1.7e38 points, which would break any layout that sums or
/// divides page sizes, and tiles past `u16` indices could not be asked for. Note pages are held
/// to the same bound.
pub(crate) const MAX_PAGE_PT: f32 = {
    // The table runs MIN_LEVEL..=MAX_LEVEL, so its last entry is MAX_LEVEL's.
    let [.., top] = LEVEL_SCALES;
    let address_px = (u16::MAX as u32 + 1) * TILE_PX;
    let whole_pt = (address_px as f32 / (top * UNITS_PER_PT)) as u32;
    (whole_pt - 1) as f32
};

/// A page side as Info reports it: at least 1 point (MuPDF's own smallest box, before
/// `/UserUnit`) and at most [`MAX_PAGE_PT`], so every size is finite and positive (NaN is 1).
pub(crate) fn page_size(points: f32) -> f32 {
    if points.is_nan() {
        1.0
    } else {
        points.clamp(1.0, MAX_PAGE_PT)
    }
}

/// `/Rotate` as `pdf_page_obj_transform_box` uses it: a negative angle becomes `360 - (-r % 360)`
/// (its negation wraps for `i32::MIN`, as MuPDF's does on this platform), an angle of 360 or more
/// is taken modulo 360, and the result is rounded to the nearest multiple of 90 (360 is 0).
pub(crate) fn snap_rotation(r: i32) -> u16 {
    let mut r = r;
    if r < 0 {
        r = 360 - (r.wrapping_neg() % 360);
    }
    if r >= 360 {
        r %= 360;
    }
    match 90 * ((r + 45) / 90) {
        90 => 90,
        180 => 180,
        270 => 270,
        _ => 0,
    }
}

/// Raster pixels per point at zoom `level`: the scale the pool's tile job renders a page with,
/// and the one [`PageGeometry::raster_px`] sizes a page raster with.
pub(crate) fn tile_scale(level: i8) -> f32 {
    level_scale(level) * UNITS_PER_PT
}

/// Raster pixels along a page edge of `extent` points at `scale` pixels per point. `as`
/// saturates, so an absurd page cannot overflow (and every tile past `i32::MAX` is skipped).
fn raster_edge_px(extent: f32, scale: f32) -> i32 {
    (extent * scale).ceil() as i32
}

/// The page raster `(width, height)` in pixels at `scale` pixels per point for a page with these
/// bounds (points), or why the page cannot be rasterised: bounds (or the translation that moves
/// them to the origin) that are not finite, or an empty raster (MuPDF lays a page with
/// `/UserUnit 0` out as 0 × 0). In the pool either is a job error, so the request is answered
/// with a `PageError` instead of no event at all.
pub(crate) fn raster(bounds: mupdf::Rect, scale: f32) -> Result<(i32, i32), RenderError> {
    let (w, h) = (bounds.x1 - bounds.x0, bounds.y1 - bounds.y0);
    let finite = [w, h, bounds.x0 * scale, bounds.y0 * scale]
        .iter()
        .all(|v| v.is_finite());
    if !finite {
        return Err(RenderError::MuPdf("the page bounds are not finite".into()));
    }
    let (w_px, h_px) = (raster_edge_px(w, scale), raster_edge_px(h, scale));
    if w_px <= 0 || h_px <= 0 {
        return Err(RenderError::MuPdf("the page has no area".into()));
    }
    Ok((w_px, h_px))
}

/// Width of a note page in page units (reMarkable 1 and 2; spec §8.6). A page whose scene states
/// its paper size (Paper Pro: 1620 × 2160) is described again at that size by the caller.
pub const NOTE_W: f32 = 1404.0;
/// Height of a note page in page units.
pub const NOTE_H: f32 = 1872.0;

/// What a page shows under its ink.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageKind {
    /// A note page: a notebook page, or a page inserted into a PDF or EPUB.
    Note,
    /// A page of the document's PDF (an EPUB's generated PDF included).
    PdfBacked {
        /// The 0-based page of the PDF.
        pdf_page: u32,
        /// The PDF page's `/Rotate`: 0, 90, 180 or 270.
        rotate: u16,
    },
    /// An EPUB page whose PDF the tablet has not generated yet: drawn at note size.
    EpubPending,
}

/// A page's size and frames (index "Frames and units"): page units are device pixels at 226 dpi,
/// x = 0 at the horizontal centre of the displayed page, y = 0 at its top, y down.
#[derive(Debug, Clone, PartialEq)]
pub struct PageGeometry {
    /// Width of the displayed page in page units.
    pub width: f32,
    /// Height of the displayed page in page units.
    pub height: f32,
    /// The page and everything drawn on it (ink may lie outside the page), in page units.
    pub content: Rect,
    /// What the page shows.
    pub kind: PageKind,
    /// Page units → fz page space (points, origin at the displayed page's top-left, y down), as
    /// `[a, b, c, d, e, f]`: `x' = a·x + c·y + e`, `y' = b·x + d·y + f`.
    pub to_pdf: [f32; 6],
    /// Width of the displayed page in points. For a PDF-backed page this is the PDF page's
    /// (rotated) crop-box size exactly as `RenderEvent::Info` reported it, which `width` (page
    /// units) cannot carry without rounding; [`PageGeometry::raster_px`] reads it. The
    /// constructors keep it in step with `width`.
    pub width_pt: f32,
    /// Height of the displayed page in points (see `width_pt`).
    pub height_pt: f32,
}

/// One file of a document, as the catalogue lists it (`pl-render` cannot name `pl-store` types).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileRef<'a> {
    /// The file's name in the document index, e.g. `<doc id>/<page id>.rm`.
    pub name: &'a str,
    /// The blob's content hash.
    pub hash: Hash,
}

/// Everything the viewer needs to lay out and draw one live page.
#[derive(Debug, Clone, PartialEq)]
pub struct PageDescriptor {
    /// The document.
    pub doc: DocKey,
    /// The page id.
    pub page: PageId,
    /// 1-based position among the live pages.
    pub number: u32,
    /// Size and frames.
    pub geometry: PageGeometry,
    /// The page's `.rm` blob; `None` when the page was never annotated.
    pub rm: Option<Hash>,
    /// The page's template name, if it has one.
    pub template: Option<String>,
    /// What to draw under the ink.
    pub background: Background,
}

/// What a page draws under its ink.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Background {
    /// Plain paper.
    None,
    /// A page of the document's PDF.
    Pdf {
        /// The PDF blob.
        source: Hash,
        /// The 0-based PDF page.
        page: u32,
    },
    /// A template.
    Template(TemplateRef),
}

/// A template to draw under a note page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TemplateRef {
    /// One of Paperline's own look-alikes, by name.
    Builtin(String),
    /// A Methods template: the hash of its `.template` file (resolved by the bridge).
    Methods(Hash),
}

impl PageGeometry {
    /// A note page `width` × `height` page units ([`NOTE_W`] × [`NOTE_H`], or the paper size its
    /// scene states). A side that is not a positive number (NaN, zero, negative) is the note
    /// size's; the others are held between 1 pt and the longest page side Info reports (in page
    /// units), as PDF pages are, so every page can be laid out and rasterised.
    pub fn note(width: f32, height: f32) -> PageGeometry {
        let (w, h) = (note_side(width, NOTE_W), note_side(height, NOTE_H));
        PageGeometry::with_size(
            (w, h),
            (page_size(w / UNITS_PER_PT), page_size(h / UNITS_PER_PT)),
            PageKind::Note,
        )
    }

    /// Page `pdf_page` (0-based) of a PDF whose box `RenderEvent::Info` reported as `b`: the
    /// displayed page, so a page turned by 90 or 270 degrees swaps its width and height. Info's
    /// sizes already include `/UserUnit` and are used as they are; a box from elsewhere is held to
    /// Info's bounds (NaN counts as 1 pt) and its rotation snapped to the nearest quarter turn, as
    /// MuPDF does.
    pub fn pdf_backed(pdf_page: u32, b: &PdfPageBox) -> PageGeometry {
        let rotate = snap_rotation(i32::from(b.rotate));
        let (w, h) = (page_size(b.crop_w_pt), page_size(b.crop_h_pt));
        let (w, h) = if rotate % 180 == 90 { (h, w) } else { (w, h) };
        PageGeometry::with_size(
            (w * UNITS_PER_PT, h * UNITS_PER_PT),
            (w, h),
            PageKind::PdfBacked { pdf_page, rotate },
        )
    }

    /// An EPUB page waiting for its generated PDF: a note-sized page.
    pub fn epub_pending() -> PageGeometry {
        PageGeometry {
            kind: PageKind::EpubPending,
            ..PageGeometry::note(NOTE_W, NOTE_H)
        }
    }

    /// A page `units` page units and `pt` points in size, with its content the page itself.
    fn with_size(units: (f32, f32), pt: (f32, f32), kind: PageKind) -> PageGeometry {
        let (width, height) = units;
        PageGeometry {
            width,
            height,
            content: Rect {
                x: -width / 2.0,
                y: 0.0,
                w: width,
                h: height,
            },
            kind,
            to_pdf: [K, 0.0, 0.0, K, width * K / 2.0, 0.0],
            width_pt: pt.0,
            height_pt: pt.1,
        }
    }

    /// A point in page units in fz page space (points from the displayed page's top-left): applies
    /// `to_pdf`.
    pub fn units_to_pt(&self, x: f32, y: f32) -> (f32, f32) {
        let [a, b, c, d, e, f] = self.to_pdf;
        (a * x + c * y + e, b * x + d * y + f)
    }

    /// A point in fz page space in page units: the inverse of [`PageGeometry::units_to_pt`]. A
    /// `to_pdf` without a finite inverse (no constructor makes one) leaves the point unchanged.
    pub fn pt_to_units(&self, x: f32, y: f32) -> (f32, f32) {
        let [a, b, c, d, e, f] = self.to_pdf;
        let det = a * d - b * c;
        if det == 0.0 || !det.is_finite() {
            return (x, y);
        }
        let (x, y) = (x - e, y - f);
        ((d * x - c * y) / det, (a * y - b * x) / det)
    }

    /// The page itself in page units: `x` from `-width / 2`, `y` from 0.
    pub fn page_rect(&self) -> Rect {
        Rect {
            x: -self.width / 2.0,
            y: 0.0,
            w: self.width,
            h: self.height,
        }
    }

    /// Grows `content` to the union with `r` (ink may lie outside the page). `r` spans from
    /// `(x, y)` to `(x + w, y + h)` whatever the signs of `w` and `h`, so an empty one (a dot)
    /// still counts; one with a coordinate that is not finite, or whose union would not be, is
    /// ignored. A side the union does not move keeps its exact value.
    pub fn extend_content(&mut self, r: Rect) {
        let (rx1, ry1) = (r.x + r.w, r.y + r.h);
        if ![r.x, r.y, rx1, ry1].iter().all(|v| v.is_finite()) {
            return;
        }
        let c = self.content;
        let (cx1, cy1) = (c.x + c.w, c.y + c.h);
        let (x0, x1) = (c.x.min(r.x).min(rx1), cx1.max(r.x).max(rx1));
        let (y0, y1) = (c.y.min(r.y).min(ry1), cy1.max(r.y).max(ry1));
        let w = if x0 == c.x && x1 == cx1 { c.w } else { x1 - x0 };
        let h = if y0 == c.y && y1 == cy1 { c.h } else { y1 - y0 };
        if w.is_finite() && h.is_finite() {
            self.content = Rect { x: x0, y: y0, w, h };
        }
    }

    /// The pixel size of this page's tile raster at zoom `level`, clamped to
    /// `MIN_LEVEL..=MAX_LEVEL` as `RenderPool::request_tiles` clamps it: the raster the render
    /// pool lays the page's tiles out on, from the pool's own f32 formula and the page's size in
    /// points (`width_pt`, `height_pt`, which Info takes from MuPDF's own page bounds), so the
    /// last column and row of tiles agree with the pool to the pixel. A size rebuilt from page
    /// units (`width / UNITS_PER_PT`) would not: it is a pixel off at some levels for some sizes.
    ///
    /// `None` for pages the pool renders no tiles for (note pages, EPUB pages waiting for their
    /// PDF). Where Info's page is not the page MuPDF lays out, this is Info's raster, not the
    /// pool's:
    /// - a side MuPDF lays out outside Info's 1 pt ..= `MAX_PAGE_PT` clamp (about 259 m): under a
    ///   point (a box of at least 1 pt scaled by a `/UserUnit` below 1) or absurdly large;
    /// - `/UserUnit 0`: Info describes the page at `/UserUnit` 1 and the pool answers its tile
    ///   requests with a `PageError`;
    /// - a PDF page described before Info arrived (provisional, note-sized) until the caller
    ///   describes it again: do not request its tiles before then.
    pub fn raster_px(&self, level: i8) -> Option<(u32, u32)> {
        if !matches!(self.kind, PageKind::PdfBacked { .. }) {
            return None;
        }
        let bounds = mupdf::Rect::new(0.0, 0.0, self.width_pt, self.height_pt);
        let (w, h) = raster(bounds, tile_scale(level.clamp(MIN_LEVEL, MAX_LEVEL))).ok()?;
        Some((u32::try_from(w).ok()?, u32::try_from(h).ok()?))
    }
}

/// A note-page side: `side` page units held between 1 pt and [`MAX_NOTE_UNITS`], or `default`
/// when it is not a positive number.
fn note_side(side: f32, default: f32) -> f32 {
    if side > 0.0 {
        side.clamp(UNITS_PER_PT, MAX_NOTE_UNITS)
    } else {
        default
    }
}

/// Describes every live page of a document, in reading order: its geometry, `.rm`, template and
/// background (spec §8.6, §8.7). `files` are the document's files; `pdf` is the document's
/// `RenderEvent::Info` once it has arrived (until then PDF pages are described at note size,
/// provisionally, and the caller describes the document again). O(pages + files): it reads the
/// live pages once (`Content::pages`) and `files` once; beyond those it allocates the result, an
/// index of the `.rm` files and, for a note page with a built-in template, one copy of the name.
/// An EPUB that was never opened on a tablet has no pages, so its description is empty (spec
/// §8.7: the session asks the user to open the book on the tablet once).
pub fn describe_pages(
    key: DocKey,
    content: &Content,
    files: &[FileRef<'_>],
    pdf: Option<&PdfInfo>,
) -> Vec<PageDescriptor> {
    describe::describe(key, content, files, pdf)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pool::page_info;

    // --- Moved from `pool/jobs.rs` with the rules they test (fix round 1, M2).

    #[test]
    fn rotation_snaps_to_the_nearest_quarter_turn_like_mupdf() {
        let cases = [
            (0, 0),
            (90, 90),
            (-90, 270),
            (-360, 0),
            (450, 90),
            (44, 0),
            (46, 90),
            (315, 0),
            (359, 0),
            (-1, 0),
            (i32::MIN, 90), // MuPDF's -r wraps: 360 - (-2147483648 % 360) = 488 → 128 → 90
            (i32::MAX, 90), // 2147483647 % 360 = 127
        ];
        for (raw, want) in cases {
            assert_eq!(snap_rotation(raw), want, "/Rotate {raw}");
        }
    }

    #[test]
    fn a_page_raster_needs_finite_bounds_and_an_area() {
        let s = UNITS_PER_PT;
        assert_eq!(
            raster(mupdf::Rect::new(0.0, 0.0, 612.0, 792.0), s).unwrap(),
            (1921, 2486)
        );
        assert_eq!(
            raster(mupdf::Rect::new(0.0, 0.0, 1e19, 400.0), s).unwrap(),
            (i32::MAX, 1256),
            "saturates"
        );
        let refused = [
            (mupdf::Rect::new(0.0, 0.0, 0.0, 0.0), "the page has no area"),
            (
                mupdf::Rect::new(0.0, 10.0, 300.0, 10.0),
                "the page has no area",
            ),
            (
                mupdf::Rect::new(0.0, 0.0, f32::INFINITY, 400.0),
                "the page bounds are not finite",
            ),
            (
                mupdf::Rect::new(f32::NEG_INFINITY, 0.0, 0.0, 400.0),
                "the page bounds are not finite",
            ),
            (
                mupdf::Rect::new(0.0, f32::NAN, 300.0, 400.0),
                "the page bounds are not finite",
            ),
            (
                mupdf::Rect::new(f32::MAX, 0.0, f32::MAX, 400.0),
                "the page bounds are not finite",
            ),
        ];
        for (bounds, why) in refused {
            let err = raster(bounds, s).unwrap_err();
            assert!(
                matches!(&err, RenderError::MuPdf(m) if m == why),
                "{bounds:?}: {err}"
            );
        }
    }

    fn close(a: (f32, f32), b: (f32, f32)) -> bool {
        (a.0 - b.0).abs() < 1e-3 && (a.1 - b.1).abs() < 1e-3
    }

    #[test]
    fn a_note_page_maps_its_centre_frame_to_points() {
        let g = PageGeometry::note(NOTE_W, NOTE_H);
        assert_eq!(g.kind, PageKind::Note);
        assert_eq!(
            g.page_rect(),
            Rect {
                x: -702.0,
                y: 0.0,
                w: 1404.0,
                h: 1872.0
            }
        );
        assert!(close(g.units_to_pt(-702.0, 0.0), (0.0, 0.0)));
        assert!(close(
            g.units_to_pt(702.0, 1872.0),
            (1404.0 * 72.0 / 226.0, 1872.0 * 72.0 / 226.0)
        ));
        assert!(close(g.pt_to_units(0.0, 0.0), (-702.0, 0.0)));
    }

    #[test]
    fn a_rotated_pdf_page_swaps_width_and_height() {
        let b = PdfPageBox {
            crop_w_pt: 540.0,
            crop_h_pt: 696.0,
            rotate: 90,
        };
        let g = PageGeometry::pdf_backed(3, &b);
        assert_eq!(
            g.kind,
            PageKind::PdfBacked {
                pdf_page: 3,
                rotate: 90
            }
        );
        assert!(close(
            (g.width, g.height),
            (696.0 * UNITS_PER_PT, 540.0 * UNITS_PER_PT)
        ));
        assert!(close(
            g.units_to_pt(g.width / 2.0, g.height),
            (696.0, 540.0)
        ));
        let upright = PageGeometry::pdf_backed(0, &PdfPageBox { rotate: 180, ..b });
        assert!(close(
            (upright.width, upright.height),
            (540.0 * UNITS_PER_PT, 696.0 * UNITS_PER_PT)
        ));
    }

    #[test]
    fn round_trips_and_content_extents() {
        let mut g = PageGeometry::note(NOTE_W, NOTE_H);
        for (x, y) in [
            (-702.0, 0.0),
            (0.0, 936.0),
            (500.5, 1800.25),
            (-1500.0, 4000.0),
        ] {
            let (px, py) = g.units_to_pt(x, y);
            assert!(close(g.pt_to_units(px, py), (x, y)));
        }
        g.extend_content(Rect {
            x: -900.0,
            y: 1800.0,
            w: 100.0,
            h: 900.0,
        });
        assert_eq!(
            g.content,
            Rect {
                x: -900.0,
                y: 0.0,
                w: 1602.0,
                h: 2700.0
            }
        );
        assert_eq!(PageGeometry::epub_pending().kind, PageKind::EpubPending);
    }

    // --- Beyond the brief: exact values, hostile inputs, and agreement with the render pool.

    /// 72/226, the points per page unit, in f64 for independent expected values.
    const PT_PER_UNIT: f64 = 72.0 / 226.0;

    #[test]
    fn each_formula_gives_its_exact_value_at_a_mid_range_point() {
        let k = 1.0 / UNITS_PER_PT;
        let g = PageGeometry::pdf_backed(
            7,
            &PdfPageBox {
                crop_w_pt: 612.0,
                crop_h_pt: 792.0,
                rotate: 0,
            },
        );
        // Bit-exact: the formulas of the brief, nothing else.
        assert_eq!(
            (g.width, g.height),
            (612.0 * UNITS_PER_PT, 792.0 * UNITS_PER_PT)
        );
        assert_eq!((g.width, g.height), (1921.0, 2486.0), "612 × 792 pt");
        assert_eq!((g.width_pt, g.height_pt), (612.0, 792.0));
        assert_eq!(g.to_pdf, [k, 0.0, 0.0, k, g.width * k / 2.0, 0.0]);
        assert_eq!(
            g.content,
            Rect {
                x: -960.5,
                y: 0.0,
                w: 1921.0,
                h: 2486.0
            }
        );
        assert_eq!(g.page_rect(), g.content);
        // Against f64 arithmetic: a point 100 units right of the centre, 500 down.
        let (px, py) = g.units_to_pt(100.0, 500.0);
        let want = ((100.0 + 960.5) * PT_PER_UNIT, 500.0 * PT_PER_UNIT);
        assert!(
            (f64::from(px) - want.0).abs() < 1e-4 && (f64::from(py) - want.1).abs() < 1e-4,
            "({px}, {py}) vs {want:?}"
        );
        let (ux, uy) = g.pt_to_units(306.0, 396.0);
        let want = (306.0 / PT_PER_UNIT - 960.5, 396.0 / PT_PER_UNIT);
        assert!(
            (f64::from(ux) - want.0).abs() < 1e-3 && (f64::from(uy) - want.1).abs() < 1e-3,
            "({ux}, {uy}) vs {want:?}"
        );
        // The pool's raster of a letter page: 1921 × 2486 at 1:1 (C2b's own test), and at level
        // 4 (1.25^4 = 2.44140625) ceil(612 × 2.44140625 × 226/72) = ceil(4689.93…).
        assert_eq!(g.raster_px(0), Some((1921, 2486)));
        assert_eq!(g.raster_px(4), Some((4690, 6070)));
        assert_eq!(g.raster_px(-3), Some((984, 1273)));
        // A note page: its size as given, its points by division.
        let n = PageGeometry::note(1620.0, 2160.0);
        assert_eq!((n.width, n.height), (1620.0, 2160.0));
        assert_eq!(
            (n.width_pt, n.height_pt),
            (1620.0 / UNITS_PER_PT, 2160.0 / UNITS_PER_PT)
        );
        assert_eq!(n.to_pdf, [k, 0.0, 0.0, k, 810.0 * k, 0.0]);
        assert_eq!(
            n.raster_px(0),
            None,
            "the pool renders no tiles for a note page"
        );
        assert_eq!(PageGeometry::epub_pending().raster_px(0), None);
        assert_eq!(
            (
                PageGeometry::epub_pending().width,
                PageGeometry::epub_pending().height
            ),
            (NOTE_W, NOTE_H)
        );
    }

    #[test]
    fn extending_content_ignores_non_finite_rects_and_keeps_inner_ones_exact() {
        let mut g = PageGeometry::note(NOTE_W, NOTE_H);
        let page = g.page_rect();
        for bad in [
            Rect {
                x: f32::NAN,
                ..page
            },
            Rect {
                w: f32::INFINITY,
                ..page
            },
            Rect {
                y: f32::NEG_INFINITY,
                ..page
            },
            // Finite, but its far edge overflows to infinity.
            Rect {
                x: 3e38,
                y: 0.0,
                w: 3e38,
                h: 1.0,
            },
        ] {
            g.extend_content(bad);
            assert_eq!(g.content, page, "{bad:?} is ignored");
        }
        // A rect inside the page (here a single dot) changes nothing, bit for bit.
        g.extend_content(Rect {
            x: 0.1,
            y: 0.3,
            w: 0.0,
            h: 0.0,
        });
        assert_eq!(g.content, page);
        // A dot outside the page is included.
        g.extend_content(Rect {
            x: 800.0,
            y: -10.0,
            w: 0.0,
            h: 0.0,
        });
        assert_eq!(
            g.content,
            Rect {
                x: -702.0,
                y: -10.0,
                w: 1502.0,
                h: 1882.0
            }
        );
        // A negative size spans from its corner the other way.
        g.extend_content(Rect {
            x: -800.0,
            y: 2000.0,
            w: -100.0,
            h: -50.0,
        });
        assert_eq!(
            g.content,
            Rect {
                x: -900.0,
                y: -10.0,
                w: 1700.0,
                h: 2010.0
            }
        );
    }

    #[test]
    fn a_singular_matrix_leaves_points_unchanged() {
        let mut g = PageGeometry::note(NOTE_W, NOTE_H);
        g.to_pdf = [0.0, 0.0, 0.0, 0.0, 5.0, 5.0];
        assert_eq!(g.pt_to_units(12.5, -3.0), (12.5, -3.0));
        g.to_pdf = [f32::INFINITY, 0.0, 0.0, 1.0, 0.0, 0.0];
        assert_eq!(g.pt_to_units(12.5, -3.0), (12.5, -3.0), "no finite inverse");
        // A general (rotating) affine inverts too.
        g.to_pdf = [0.0, 2.0, -2.0, 0.0, 10.0, 20.0];
        let (x, y) = g.units_to_pt(3.0, 4.0);
        assert_eq!((x, y), (2.0, 26.0));
        assert_eq!(g.pt_to_units(x, y), (3.0, 4.0));
    }

    #[test]
    fn hostile_sizes_and_rotations_give_finite_bounded_geometry() {
        let max_units = MAX_PAGE_PT * UNITS_PER_PT;
        let boxes = [
            (f32::NAN, f32::NAN, 0),
            (f32::INFINITY, f32::NEG_INFINITY, 90),
            (0.0, -0.0, 180),
            (-5.0, 1e-30, 270),
            (1e38, f32::MAX, 0),
        ];
        for (w, h, rotate) in boxes {
            let g = PageGeometry::pdf_backed(
                1,
                &PdfPageBox {
                    crop_w_pt: w,
                    crop_h_pt: h,
                    rotate,
                },
            );
            let fields = [
                g.width,
                g.height,
                g.width_pt,
                g.height_pt,
                g.content.x,
                g.content.w,
            ];
            assert!(fields.iter().all(|v| v.is_finite()), "{w} × {h}: {g:?}");
            assert!((1.0..=MAX_PAGE_PT).contains(&g.width_pt), "{w}: {g:?}");
            assert!((1.0..=MAX_PAGE_PT).contains(&g.height_pt), "{h}: {g:?}");
            for level in [i8::MIN, MIN_LEVEL, 0, MAX_LEVEL, i8::MAX] {
                let (rw, rh) = g.raster_px(level).expect("a bounded page has a raster");
                let edge = (u32::from(u16::MAX) + 1) * crate::pool::TILE_PX;
                assert!(
                    rw >= 1 && rh >= 1 && rw <= edge && rh <= edge,
                    "{g:?} at {level}"
                );
            }
        }
        // Rotations are snapped to the nearest quarter turn as MuPDF does, a half-way angle
        // rounding up (Info only reports quarter turns; a caller's box may not). 65,535 is
        // 182 turns and 15 degrees.
        let snapped = [
            (44, 0),
            (45, 90),
            (46, 90),
            (359, 0),
            (450, 90),
            (u16::MAX, 0),
            (270, 270),
        ];
        for (raw, want) in snapped {
            let g = PageGeometry::pdf_backed(
                0,
                &PdfPageBox {
                    crop_w_pt: 100.0,
                    crop_h_pt: 200.0,
                    rotate: raw,
                },
            );
            assert_eq!(
                g.kind,
                PageKind::PdfBacked {
                    pdf_page: 0,
                    rotate: want
                },
                "/Rotate {raw}"
            );
            let turned = want % 180 == 90;
            assert_eq!(
                (g.width_pt, g.height_pt),
                if turned {
                    (200.0, 100.0)
                } else {
                    (100.0, 200.0)
                },
                "/Rotate {raw}"
            );
        }
        // Note sizes from a scene's paper size (u32) or a caller: unusable sides fall back to
        // the note size, the rest is held to the same 1 pt .. MAX_PAGE_PT as PDF pages.
        let cases = [
            ((f32::NAN, 0.0), (NOTE_W, NOTE_H)),
            ((-3.0, f32::NEG_INFINITY), (NOTE_W, NOTE_H)),
            ((f32::INFINITY, 4.0e9), (max_units, max_units)),
            ((1e-30, 2.0), (UNITS_PER_PT, UNITS_PER_PT)),
            ((1620.0, 2160.0), (1620.0, 2160.0)),
        ];
        for ((w, h), want) in cases {
            let g = PageGeometry::note(w, h);
            assert_eq!((g.width, g.height), want, "note({w}, {h})");
            assert!((1.0..=MAX_PAGE_PT).contains(&g.width_pt), "{g:?}");
            assert!((1.0..=MAX_PAGE_PT).contains(&g.height_pt), "{g:?}");
            assert!(g.to_pdf.iter().all(|v| v.is_finite()), "{g:?}");
        }
    }

    /// Displayed page sizes for the raster agreement test, unrotated as Info reports them:
    /// non-integer points (several where a raster rebuilt from page units, `width /
    /// UNITS_PER_PT`, is one pixel off the pool's at some level), every rotation, and the
    /// bounds Info clamps sizes to (1 pt and `MAX_PAGE_PT`).
    const AWKWARD: [(f32, f32, u16); 11] = [
        (86.4, 172.8, 0),
        (172.8, 86.4, 90),
        (253.44, 337.32, 180),
        (174.37, 236.17, 270),
        (102.11, 58.26, 90),
        (595.276, 841.89, 90),
        (226_807.86, 400.5, 270),
        (612.0, 792.0, 0),
        (1.0, 1.0, 0),
        (MAX_PAGE_PT, 1.0, 90),
        (MAX_PAGE_PT, MAX_PAGE_PT, 0),
    ];

    /// Every level the pool renders, and levels outside that range (the pool clamps them).
    fn levels() -> impl Iterator<Item = i8> {
        [i8::MIN, MIN_LEVEL - 1]
            .into_iter()
            .chain(MIN_LEVEL..=MAX_LEVEL)
            .chain([MAX_LEVEL + 1, i8::MAX])
    }

    /// What `tiles_job` lays a page with these bounds out on, for a request at `level`
    /// (`RenderPool::request_tiles` clamps the level first).
    fn pool_raster(bounds: mupdf::Rect, level: i8) -> Option<(u32, u32)> {
        let (w, h) = raster(bounds, tile_scale(level.clamp(MIN_LEVEL, MAX_LEVEL))).ok()?;
        Some((u32::try_from(w).ok()?, u32::try_from(h).ok()?))
    }

    #[test]
    fn a_pdf_page_raster_is_the_pools_raster_at_every_level() {
        let mut rebuilt_differs = 0;
        for (w, h, rotate) in AWKWARD {
            let g = PageGeometry::pdf_backed(
                0,
                &PdfPageBox {
                    crop_w_pt: w,
                    crop_h_pt: h,
                    rotate,
                },
            );
            let (dw, dh) = if rotate % 180 == 90 { (h, w) } else { (w, h) };
            for level in levels() {
                let want = pool_raster(mupdf::Rect::new(0.0, 0.0, dw, dh), level);
                assert!(want.is_some(), "{w} × {h} has a raster");
                assert_eq!(
                    g.raster_px(level),
                    want,
                    "{w} × {h} /Rotate {rotate} level {level}"
                );
                // The same page with its points rebuilt from page units: the rounding the
                // `width_pt` field exists to avoid.
                let rebuilt =
                    mupdf::Rect::new(0.0, 0.0, g.width / UNITS_PER_PT, g.height / UNITS_PER_PT);
                if pool_raster(rebuilt, level) != want {
                    rebuilt_differs += 1;
                }
            }
        }
        assert!(
            rebuilt_differs > 0,
            "the cases must include sizes whose raster cannot be rebuilt from page units"
        );
    }

    /// `(MediaBox, CropBox, Rotate, UserUnit)` as PDF source ("" = absent): awkward pages as a
    /// file states them, including `/UserUnit` (which Info applies) and boxes off the origin.
    const PAGES: [[&str; 4]; 13] = [
        ["[0 0 595.276 841.89]", "", "", ""],
        ["[0 0 595.276 841.89]", "", "90", ""],
        ["[0 0 612 792]", "[10.5 20.25 500.75 700.125]", "270", ""],
        ["[0 0 612 792]", "", "180", "0.75"],
        ["[0 0 300.3 400.7]", "", "90", "2.5"],
        ["[13.37 -42.42 713.71 958.58]", "", "-90", ""],
        ["[0 0 86.4 172.8]", "", "", ""],
        ["[0 0 253.44 337.32]", "", "90", ""],
        ["[3.3 7.7 503.3 707.7]", "", "90", "1.1"],
        ["[0 0 226807.86 400.5]", "", "270", ""],
        ["[0 0 0.5 0.5]", "", "", ""],
        ["[0 0 734603 400]", "", "90", ""],
        // Off the origin with /UserUnit 1.3333: (345.54 - 43.41) × 1.3333 rounds differently from
        // 345.54 × 1.3333 - 43.41 × 1.3333, MuPDF's own arithmetic (C7 review I1).
        ["[43.41 0 345.54 792]", "", "", "1.3333"],
    ];

    /// A PDF with one page per `[MediaBox, CropBox, Rotate, UserUnit]` (PDF source, "" = absent).
    fn pdf_of<S: AsRef<str>>(pages: &[[S; 4]]) -> Vec<u8> {
        let mut doc = mupdf::pdf::PdfDocument::new();
        for [media, crop, rotate, unit] in pages {
            let page = doc.new_page((612.0, 792.0)).unwrap();
            let mut dict = page.object();
            dict.dict_delete("MediaBox").unwrap();
            dict.dict_delete("Rotate").unwrap();
            let keys = [
                ("MediaBox", media),
                ("CropBox", crop),
                ("Rotate", rotate),
                ("UserUnit", unit),
            ];
            for (key, src) in keys {
                if !src.as_ref().is_empty() {
                    dict.dict_put(key, doc.new_object_from_str(src.as_ref()).unwrap())
                        .unwrap();
                }
            }
        }
        let mut out = Vec::new();
        doc.write_to(&mut out).unwrap();
        out
    }

    /// Describes every page of `pdf` from Info and checks it against what the pool's tile job
    /// rasterises, MuPDF's own bounds of the loaded page: the size in points bit for bit, and the
    /// raster at every level. `label(i)` names page `i` in a failure.
    fn assert_info_pages_match_mupdf(pdf: &[u8], label: impl Fn(usize) -> String) {
        let doc = mupdf::Document::from_copied_bytes(pdf, "application/pdf").unwrap();
        let info = page_info(&doc).unwrap();
        for (i, b) in info.pages.iter().enumerate() {
            let g = PageGeometry::pdf_backed(i as u32, b);
            let bounds = doc.load_page(i as i32).unwrap().bounds().unwrap();
            let shown = (bounds.x1 - bounds.x0, bounds.y1 - bounds.y0);
            // Inside Info's bounds, the sides are MuPDF's to the bit.
            let clamped = (page_size(shown.0), page_size(shown.1));
            assert_eq!(
                (g.width_pt, g.height_pt),
                clamped,
                "page {i} {}: Info {b:?}, MuPDF bounds {bounds:?}",
                label(i)
            );
            for level in levels() {
                assert_eq!(
                    g.raster_px(level),
                    pool_raster(bounds, level),
                    "page {i} {} level {level}: Info {b:?}, MuPDF bounds {bounds:?}",
                    label(i)
                );
            }
        }
        assert!(!info.pages.is_empty());
        assert_eq!(
            info.pages.len(),
            doc.page_count().unwrap() as usize,
            "Info has one box per PDF page"
        );
    }

    #[test]
    fn info_described_pages_rasterise_like_the_pages_mupdf_lays_out() {
        assert_eq!(
            PAGES[11][0],
            format!("[0 0 {} 400]", MAX_PAGE_PT as u32),
            "page 11 sits at the upper size bound"
        );
        assert_info_pages_match_mupdf(&pdf_of(&PAGES), |i| format!("{:?}", PAGES[i]));
    }

    /// 400 pages drawn from a fixed xorshift seed: media boxes off the origin with three-decimal
    /// corners, half of them with a crop box partly outside, every `/Rotate` MuPDF snaps (and
    /// some it snaps from 46 and 135 degrees), and `/UserUnit` absent or one of seven values.
    fn random_pages() -> Vec<[String; 4]> {
        let mut s: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut next = |m: u64| {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            s % m
        };
        let units = ["", "0.5", "0.75", "1.1", "1.3333", "2.5", "3.7", "0.3"];
        let rotations = ["", "90", "180", "270", "-90", "44", "46", "135"];
        (0..400)
            .map(|_| {
                let x0 = next(100_000) as f64 / 100.0 - 500.0;
                let y0 = next(100_000) as f64 / 100.0 - 500.0;
                let w = 1.0 + next(300_000) as f64 / 97.0;
                let h = 1.0 + next(300_000) as f64 / 89.0;
                let media = format!("[{x0:.3} {y0:.3} {:.3} {:.3}]", x0 + w, y0 + h);
                let crop = if next(2) == 0 {
                    String::new()
                } else {
                    let cx = x0 + next(1000) as f64 / 37.0;
                    let cy = y0 + next(1000) as f64 / 41.0;
                    format!("[{cx:.4} {cy:.4} {:.4} {:.4}]", cx + w * 0.7, cy + h * 0.6)
                };
                let rotate = rotations[next(8) as usize].to_owned();
                let unit = units[next(8) as usize].to_owned();
                [media, crop, rotate, unit]
            })
            .collect()
    }

    #[test]
    fn info_described_random_pages_rasterise_like_the_pages_mupdf_lays_out() {
        let pages = random_pages();
        let scaled = pages.iter().filter(|p| !p[3].is_empty()).count();
        assert!(scaled > 300, "most pages carry a /UserUnit: {scaled}");
        assert_info_pages_match_mupdf(&pdf_of(&pages), |i| format!("{:?}", pages[i]));
    }
}
