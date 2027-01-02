// SPDX-License-Identifier: AGPL-3.0-or-later
//! The shared vector page (spec §8.1, §8.10): what one page draws, in composition order. An
//! `ExportPage` is turned into a [`VectorPage`] once (`scene`), then replayed by every backend:
//! the MuPDF device (`device`: PNG, SVG, thumbnails, goldens) and the PDF writer (Task C10b).
//! Task C10a.
//!
//! Everything is kept in page units (template primitives in template space) and reaches points
//! through the page's `to_pdf` transform at replay. The shapes every backend fills are built here
//! into a [`PathSink`] (a backend's own path, or an [`Outline`]): [`run_ranges`] and [`emit_run`]
//! for strokes, [`emit_eraser`], [`prim_shape`]. They are clipped to a box a few thousand units
//! around the page ([`ClipBox`]), so a backend never sees a coordinate far from the page however
//! large the stored one is.
//!
//! Everything that touches MuPDF runs on the caller's thread with MuPDF's shared default context:
//! never on the GUI thread.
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

pub(crate) mod device;
pub(crate) mod docs;
pub(crate) mod grain;
pub(crate) mod layers;
mod scene;
pub(crate) mod text;

pub(crate) use scene::build;
/// The strike bar of a struck typed-text line (E12 draws the screen's from the same numbers).
pub use text::{STRIKE_CENTRE, STRIKE_HALF};

use std::f64::consts::{FRAC_PI_2, TAU};
use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;

use pl_format::template::TemplatePrim;

use crate::ink::HighlightRect;
use crate::pens::models::{Cap, Seg, StrokeGeom};

/// One laid-out line of typed text (the Qt text layout decided its breaks, Task E12), in page
/// units in the page frame: `x` from the page's horizontal centre, `baseline_y` from its top. No
/// `Debug`: it carries the user's text.
#[derive(Clone, PartialEq)]
pub struct TextLine {
    /// Where the line starts.
    pub x: f32,
    /// The baseline.
    pub baseline_y: f32,
    /// Font size in page units (pixels at 226 dpi).
    pub size_px: f32,
    /// The face.
    pub font: FontFace,
    /// The characters.
    pub text: String,
    /// Struck out (a checked checkbox).
    pub strike: bool,
}

/// A typed-text face (spec §8.9).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FontFace {
    /// IBM Plex Sans regular.
    PlexRegular,
    /// IBM Plex Sans bold.
    PlexBold,
    /// IBM Plex Sans italic.
    PlexItalic,
    /// IBM Plex Sans bold italic.
    PlexBoldItalic,
    /// IBM Plex Sans medium (Subheading 2).
    PlexMedium,
    /// IBM Plex Sans medium italic (italic Subheading 2).
    PlexMediumItalic,
    /// Source Serif 4 regular.
    SerifRegular,
    /// Source Serif 4 bold.
    SerifBold,
    /// Source Serif 4 italic.
    SerifItalic,
    /// Source Serif 4 bold italic.
    SerifBoldItalic,
}

/// The font files of the typed-text faces (the bundled OFL fonts, phase E). A face without a
/// file, or whose file does not load, is drawn with a base-14 stand-in.
#[derive(Debug, Clone, Default)]
pub struct FontSet {
    /// One file per face.
    pub files: Vec<(FontFace, PathBuf)>,
}

/// What is drawn on one page, in composition order (spec §8.1). Built once, replayed by every
/// backend.
pub(crate) struct VectorPage {
    /// Page size in points.
    pub(crate) size_pt: (f32, f32),
    /// Page size in page units.
    pub(crate) size_units: (f32, f32),
    /// Page units → points (`PageGeometry::to_pdf`): `x' = a·x + c·y + e`, `y' = b·x + d·y + f`.
    pub(crate) to_pt: [f32; 6],
    /// Bottom first.
    pub(crate) items: Vec<VItem>,
    /// The page's ink was over its memory budget: only what fitted, in z-order, is here.
    pub(crate) truncated: bool,
}

/// One layer of the composition (spec §8.1).
pub(crate) enum VItem {
    /// White paper under everything.
    Paper,
    /// Page `page` (0-based) of the source PDF.
    PdfPage {
        /// The PDF page.
        page: u32,
    },
    /// The template, in template space (page units from the page's top-left corner).
    Prims(Arc<[TemplatePrim]>),
    /// The text highlights of the visible layers (multiply).
    Highlights(Vec<HighlightRect>),
    /// Typed text.
    Text(Vec<TextLine>),
    /// One visible ink layer.
    Layer(LayerItems),
}

/// One visible layer: its drawable items in z-order. How its erasers are applied depends on the
/// target (a raster limits how deep masks nest, review I1), so each backend plans it
/// ([`LayerItems::plan`]).
pub(crate) struct LayerItems {
    /// The layer's index in tree order (as `HighlightRect::layer`).
    pub(crate) index: u8,
    /// Strokes, erasers and images, bottom first.
    pub(crate) items: Vec<LayerItem>,
}

impl LayerItems {
    /// The layer's plan with eraser masks at most `depth` deep and at most `budget` eraser
    /// segments filled into its masks (`layers::plan_within`; an eraser weighs its segments).
    pub(crate) fn plan(&self, depth: usize, budget: u64) -> layers::Plan {
        let erases: Vec<bool> = self
            .items
            .iter()
            .map(|i| matches!(i, LayerItem::Eraser { .. }))
            .collect();
        let weights: Vec<u64> = self
            .items
            .iter()
            .map(|i| match i {
                LayerItem::Eraser { geom, .. } => {
                    u64::try_from(geom.segs.len()).unwrap_or(u64::MAX).max(1)
                }
                _ => 0,
            })
            .collect();
        layers::plan_within(&erases, &weights, depth, budget)
    }
}

/// One item of a layer.
pub(crate) enum LayerItem {
    /// A stroke, translated by `offset` (its text anchor's position, page units).
    Stroke { geom: StrokeGeom, offset: [f32; 2] },
    /// An eraser line or erase area: removes what lies below it in its layer.
    Eraser { geom: StrokeGeom, offset: [f32; 2] },
    /// A 3.27 image with its corners in page units (stored order) and its asset's bytes.
    Image { quad: [[f32; 2]; 4], png: Arc<[u8]> },
}

impl VectorPage {
    /// True when a page of the source PDF is drawn.
    pub(crate) fn needs_source(&self) -> bool {
        self.items
            .iter()
            .any(|item| matches!(item, VItem::PdfPage { .. }))
    }

    /// The clip box around the page in page units (x from the page's centre).
    pub(crate) fn clip_units(&self) -> ClipBox {
        let (w, h) = (f64::from(self.size_units.0), f64::from(self.size_units.1));
        ClipBox::around(-w / 2.0, 0.0, w / 2.0, h, CLIP_MARGIN)
    }
}

/// Page units kept around the page: anything farther out is invisible (four times the widest
/// stroke, `MAX_WIDTH`, away), and clipping to it keeps every coordinate a backend sees within a
/// few thousand units of the page, whatever the file stores (up to ±3.4e38).
pub(crate) const CLIP_MARGIN: f64 = 4096.0;

/// The largest coordinate, radius or width (page units) an image corner, a text line or a
/// template circle may have; farther ones are left out (as C6 leaves out outlines beyond it).
pub(crate) const COORD_LIMIT: f64 = 1.0e6;

/// An axis-aligned box in page (or template) units.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ClipBox {
    pub(crate) x0: f64,
    pub(crate) y0: f64,
    pub(crate) x1: f64,
    pub(crate) y1: f64,
}

impl ClipBox {
    /// The box `(x0, y0)`–`(x1, y1)` grown by `margin` on every side.
    pub(crate) fn around(x0: f64, y0: f64, x1: f64, y1: f64, margin: f64) -> ClipBox {
        ClipBox {
            x0: x0 - margin,
            y0: y0 - margin,
            x1: x1 + margin,
            y1: y1 + margin,
        }
    }

    /// The same box grown by `by`.
    pub(crate) fn grown(&self, by: f64) -> ClipBox {
        ClipBox::around(self.x0, self.y0, self.x1, self.y1, by)
    }

    /// The part of segment `a`–`b` inside the box, or `None` when it is wholly outside (see
    /// [`ClipBox::clip_segment`]).
    pub(crate) fn segment(&self, a: [f64; 2], b: [f64; 2]) -> Option<([f64; 2], [f64; 2])> {
        self.clip_segment(a, b).map(|c| (c.start, c.end))
    }

    /// The part of segment `a`–`b` inside the box (Liang–Barsky) with the parameters of its ends
    /// along `a`–`b` (0 at `a`, 1 at `b`), or `None` when it is wholly outside. Ends inside the
    /// box are returned unchanged.
    pub(crate) fn clip_segment(&self, a: [f64; 2], b: [f64; 2]) -> Option<Clipped> {
        let d = [b[0] - a[0], b[1] - a[1]];
        // Each edge: (p, q, axis, its value); t0/t1 remember the edge that set them, so a clipped
        // end lies exactly on that edge (with ends near ±3e38, `a + d·t` alone loses everything
        // below 1e22 and could land the end anywhere, the page included).
        let edges = [
            (-d[0], a[0] - self.x0, 0, self.x0),
            (d[0], self.x1 - a[0], 0, self.x1),
            (-d[1], a[1] - self.y0, 1, self.y0),
            (d[1], self.y1 - a[1], 1, self.y1),
        ];
        let (mut t0, mut t1) = ((0.0_f64, None), (1.0_f64, None));
        for (p, q, axis, at) in edges {
            if p == 0.0 {
                if q < 0.0 {
                    return None;
                }
            } else {
                let t = q / p;
                if p < 0.0 && t > t0.0 {
                    t0 = (t, Some((axis, at)));
                } else if p > 0.0 && t < t1.0 {
                    t1 = (t, Some((axis, at)));
                }
            }
        }
        if t0.0 > t1.0 {
            return None;
        }
        // The other coordinate of a clipped end is held to the box: with such ends its rounding
        // error can exceed the box itself.
        let at = |(t, edge): (f64, Option<(usize, f64)>), end: [f64; 2]| match edge {
            None => end,
            Some((0, x)) => [x, (a[1] + d[1] * t).clamp(self.y0, self.y1)],
            Some((_, y)) => [(a[0] + d[0] * t).clamp(self.x0, self.x1), y],
        };
        Some(Clipped {
            start: at(t0, a),
            t0: t0.0,
            end: at(t1, b),
            t1: t1.0,
        })
    }

    /// A closed polygon clipped to the box (Sutherland–Hodgman). Inside the box every point keeps
    /// its winding number, so a nonzero fill of the result equals the original's there.
    pub(crate) fn polygon(&self, pts: &[[f64; 2]]) -> Vec<[f64; 2]> {
        let mut out = pts.to_vec();
        // Each edge: is a point inside, and where does a segment cross the edge.
        let edges: [(usize, f64, bool); 4] = [
            (0, self.x0, true),
            (0, self.x1, false),
            (1, self.y0, true),
            (1, self.y1, false),
        ];
        for (axis, at, low) in edges {
            let inside = |p: &[f64; 2]| {
                let v = if axis == 0 { p[0] } else { p[1] };
                if low { v >= at } else { v <= at }
            };
            let input = std::mem::take(&mut out);
            let Some(mut prev) = input.last().copied() else {
                break;
            };
            for p in input {
                match (inside(&prev), inside(&p)) {
                    (true, true) => out.push(p),
                    (true, false) => out.push(cross(prev, p, axis, at)),
                    (false, true) => {
                        out.push(cross(prev, p, axis, at));
                        out.push(p);
                    }
                    (false, false) => {}
                }
                prev = p;
            }
        }
        out
    }

    /// The intersection with `(x0, y0)`–`(x1, y1)`, or `None` when it has no area.
    pub(crate) fn intersect(&self, r: [f64; 4]) -> Option<[f64; 4]> {
        let out = [
            r[0].max(self.x0),
            r[1].max(self.y0),
            r[2].min(self.x1),
            r[3].min(self.y1),
        ];
        (out[0] < out[2] && out[1] < out[3]).then_some(out)
    }
}

/// A segment clipped to a box: its ends and their parameters along the original.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Clipped {
    pub(crate) start: [f64; 2],
    pub(crate) t0: f64,
    pub(crate) end: [f64; 2],
    pub(crate) t1: f64,
}

/// Where segment `a`–`b` crosses the line `axis = at` (the two ends are on either side of it).
fn cross(a: [f64; 2], b: [f64; 2], axis: usize, at: f64) -> [f64; 2] {
    let (da, db) = if axis == 0 {
        (a[0], b[0])
    } else {
        (a[1], b[1])
    };
    let t = (at - da) / (db - da);
    let p = [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t];
    if axis == 0 { [at, p[1]] } else { [p[0], at] }
}

/// One path command, page (or template) units.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Cmd {
    /// Start a subpath.
    Move([f32; 2]),
    /// A straight edge.
    Line([f32; 2]),
    /// A cubic Bézier: two control points and the end.
    Curve([f32; 2], [f32; 2], [f32; 2]),
    /// Close the subpath.
    Close,
}

/// Where shapes are built: an [`Outline`] (small shapes, tests, C10b), or a backend's own path,
/// so a long stroke streams its capsules into the backend without an intermediate list (review
/// Minor 3). Every closed shape the provided builders add turns the same way (clockwise in the
/// x–y sense: a negative shoelace area), so shapes filled together under the nonzero rule add up
/// to exactly their union (spec §8.4: a stroke never darkens over itself). Erase-area polygons
/// are the exception: they keep the stored point order and are always filled alone.
pub(crate) trait PathSink {
    /// Receives one command.
    fn push(&mut self, cmd: Cmd);

    /// Starts a subpath at `p`.
    fn move_to(&mut self, p: [f64; 2]) {
        self.push(Cmd::Move(f32p(p)));
    }

    /// A straight edge to `p`.
    fn line_to(&mut self, p: [f64; 2]) {
        self.push(Cmd::Line(f32p(p)));
    }

    /// Closes the subpath.
    fn close(&mut self) {
        self.push(Cmd::Close);
    }

    /// An arc of `sweep` radians around `c` (radius `r`) from angle `a0`, as cubic Béziers of at
    /// most a quarter turn each (error under 3e-4 × r); the current point is the arc's start.
    /// `|sweep|` is at most a full turn.
    fn arc(&mut self, c: [f64; 2], r: f64, a0: f64, sweep: f64) {
        let sweep = sweep.clamp(-TAU, TAU);
        let n = (sweep.abs() / FRAC_PI_2).ceil().clamp(1.0, 4.0);
        let step = sweep / n;
        let k = 4.0 / 3.0 * (step / 4.0).tan() * r;
        let mut a = a0;
        for _ in 0..n as u32 {
            let b = a + step;
            let (sa, ca) = a.sin_cos();
            let (sb, cb) = b.sin_cos();
            let p0 = [c[0] + r * ca, c[1] + r * sa];
            let p3 = [c[0] + r * cb, c[1] + r * sb];
            let c1 = [p0[0] - k * sa, p0[1] + k * ca];
            let c2 = [p3[0] + k * sb, p3[1] - k * cb];
            self.push(Cmd::Curve(f32p(c1), f32p(c2), f32p(p3)));
            a = b;
        }
    }

    /// A full circle (clockwise).
    fn circle(&mut self, c: [f64; 2], r: f64) {
        self.move_to([c[0] + r, c[1]]);
        self.arc(c, r, 0.0, -TAU);
        self.close();
    }

    /// The capsule from `p0` (radius `r0`) to `p1` (radius `r1`): the convex hull of the two
    /// discs, exactly (its two arcs joined by the outer tangents). A disc inside the other gives
    /// the larger disc; zero radii give nothing.
    fn capsule(&mut self, p0: [f64; 2], r0: f64, p1: [f64; 2], r1: f64) {
        let (r0, r1) = (r0.max(0.0), r1.max(0.0));
        if r0 <= 0.0 && r1 <= 0.0 {
            return;
        }
        let (dx, dy) = (p1[0] - p0[0], p1[1] - p0[1]);
        let d = dx.hypot(dy);
        if !(d > (r0 - r1).abs() && d > 1e-9) {
            if r0 >= r1 {
                self.circle(p0, r0);
            } else {
                self.circle(p1, r1);
            }
            return;
        }
        // The tangent points' normal m = s·u ± c·n makes angle α with u, cos α = s.
        let s = (r0 - r1) / d;
        let alpha = s.clamp(-1.0, 1.0).acos();
        let axis = dy.atan2(dx);
        let at = |c: [f64; 2], r: f64, a: f64| [c[0] + r * a.cos(), c[1] + r * a.sin()];
        self.move_to(at(p0, r0, axis + alpha));
        self.line_to(at(p1, r1, axis + alpha));
        self.arc(p1, r1, axis + alpha, -2.0 * alpha);
        self.line_to(at(p0, r0, axis - alpha));
        self.arc(p0, r0, axis - alpha, -(TAU - 2.0 * alpha));
        self.close();
    }

    /// A closed polygon through `pts`, turned clockwise.
    fn polygon_cw(&mut self, pts: &[[f64; 2]]) {
        if signed_area(pts) > 0.0 {
            let rev: Vec<[f64; 2]> = pts.iter().rev().copied().collect();
            self.polygon(&rev);
        } else {
            self.polygon(pts);
        }
    }

    /// A closed polygon through `pts` in their order (fewer than three points add nothing).
    fn polygon(&mut self, pts: &[[f64; 2]]) {
        let [first, rest @ ..] = pts else {
            return;
        };
        if rest.len() < 2 {
            return;
        }
        self.move_to(*first);
        for p in rest {
            self.line_to(*p);
        }
        self.close();
    }

    /// The rectangle `[x0, y0, x1, y1]` (clockwise).
    fn rect(&mut self, r: [f64; 4]) {
        let [x0, y0, x1, y1] = r;
        self.polygon_cw(&[[x0, y0], [x1, y0], [x1, y1], [x0, y1]]);
    }
}

/// A path as a list of commands.
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct Outline {
    pub(crate) cmds: Vec<Cmd>,
}

impl Outline {
    /// True when nothing was added.
    pub(crate) fn is_empty(&self) -> bool {
        self.cmds.is_empty()
    }
}

impl PathSink for Outline {
    fn push(&mut self, cmd: Cmd) {
        self.cmds.push(cmd);
    }
}

/// `p` as `f32`.
fn f32p(p: [f64; 2]) -> [f32; 2] {
    [p[0] as f32, p[1] as f32]
}

/// Twice the shoelace area of a closed polygon (positive: counter-clockwise in the x–y sense).
fn signed_area(pts: &[[f64; 2]]) -> f64 {
    let n = pts.len();
    (0..n)
        .filter_map(|i| Some((pts.get(i)?, pts.get((i + 1) % n)?)))
        .map(|(a, b)| a[0] * b[1] - b[0] * a[1])
        .sum()
}

/// A stroke's segment ends translated by `offset`, in `f64` (finite for every finite input).
fn ends(seg: &Seg, offset: [f32; 2]) -> ([f64; 2], [f64; 2]) {
    let o = [f64::from(offset[0]), f64::from(offset[1])];
    (
        [f64::from(seg.p0[0]) + o[0], f64::from(seg.p0[1]) + o[1]],
        [f64::from(seg.p1[0]) + o[0], f64::from(seg.p1[1]) + o[1]],
    )
}

/// The bounds `[x0, y0, x1, y1]` (page units, `offset` included) of everything a stroke draws,
/// or `None` without segments: each segment padded by its radius, or by `r·√2` for a square cap,
/// whose rectangle's corners lie that far from the end point whatever its direction (review I3).
/// `f64`, so finite whatever the stored coordinates.
pub(crate) fn stroke_bounds(g: &StrokeGeom, offset: [f32; 2]) -> Option<[f64; 4]> {
    let pad = if g.cap == Cap::Square {
        std::f64::consts::SQRT_2
    } else {
        1.0
    };
    let mut out: Option<[f64; 4]> = None;
    for seg in &g.segs {
        let (p0, p1) = ends(seg, offset);
        let r = f64::from(seg.r0.max(seg.r1).max(0.0)) * pad;
        let b = [
            p0[0].min(p1[0]) - r,
            p0[1].min(p1[1]) - r,
            p0[0].max(p1[0]) + r,
            p0[1].max(p1[1]) + r,
        ];
        out = Some(match out {
            None => b,
            Some(o) => union(o, b),
        });
    }
    out
}

/// The union of two boxes.
pub(crate) fn union(a: [f64; 4], b: [f64; 4]) -> [f64; 4] {
    [
        a[0].min(b[0]),
        a[1].min(b[1]),
        a[2].max(b[2]),
        a[3].max(b[3]),
    ]
}

/// A stroke's runs (spec §8.4): consecutive segments of one colour (`0xRRGGBBAA`, the colour of
/// each segment's start point), as index ranges into `g.segs`. Each run is one fill.
pub(crate) fn run_ranges(g: &StrokeGeom) -> Vec<(u32, Range<usize>)> {
    let mut runs: Vec<(u32, Range<usize>)> = Vec::new();
    for (i, seg) in g.segs.iter().enumerate() {
        match runs.last_mut() {
            Some((rgba, range)) if *rgba == seg.rgba => range.end = i + 1,
            _ => runs.push((seg.rgba, i..i + 1)),
        }
    }
    runs
}

/// One run's shape into `s`: the union of its capsules, each segment clipped to `clip` first
/// (a clipped end keeps the radius interpolated at its clip point, review Minor), with a square
/// cap's rectangle at the stroke's start or end when the run holds it (`Cap::Square`).
pub(crate) fn emit_run(
    s: &mut impl PathSink,
    g: &StrokeGeom,
    offset: [f32; 2],
    clip: &ClipBox,
    range: Range<usize>,
) {
    let last = g.segs.len().saturating_sub(1);
    for i in range {
        let Some(seg) = g.segs.get(i) else {
            continue;
        };
        capsule_clipped(s, seg, offset, clip);
        if g.cap == Cap::Square {
            if i == 0 {
                square_end(s, g, offset, clip, true);
            }
            if i == last {
                square_end(s, g, offset, clip, false);
            }
        }
    }
}

/// One segment's capsule clipped to `clip`, its radius interpolated at a clipped end.
fn capsule_clipped(s: &mut impl PathSink, seg: &Seg, offset: [f32; 2], clip: &ClipBox) {
    let (p0, p1) = ends(seg, offset);
    if let Some(c) = clip.clip_segment(p0, p1) {
        let (r0, r1) = (f64::from(seg.r0), f64::from(seg.r1));
        let radius = |t: f64| r0 + (r1 - r0) * t;
        s.capsule(c.start, radius(c.t0), c.end, radius(c.t1));
    }
}

/// A square cap at the stroke's start (`start`) or end: the rectangle reaching one radius past
/// the end point along the stroke's direction there (the first or last segment with a length),
/// or, for a stroke whose points all coincide, the axis-aligned square of its largest radius (as
/// the mesh path draws it). Left out when the end point is outside `clip`.
fn square_end(
    s: &mut impl PathSink,
    g: &StrokeGeom,
    offset: [f32; 2],
    clip: &ClipBox,
    start: bool,
) {
    let (Some(first), Some(last)) = (g.segs.first(), g.segs.last()) else {
        return;
    };
    let (p, r) = if start {
        (ends(first, offset).0, f64::from(first.r0))
    } else {
        (ends(last, offset).1, f64::from(last.r1))
    };
    if !(p[0] >= clip.x0 && p[0] <= clip.x1 && p[1] >= clip.y0 && p[1] <= clip.y1) || r <= 0.0 {
        return;
    }
    let direction = |seg: &Seg| {
        let (a, b) = ends(seg, offset);
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let d = dx.hypot(dy);
        (d > 1e-9).then(|| [dx / d, dy / d])
    };
    let u = if start {
        g.segs.iter().find_map(direction)
    } else {
        g.segs.iter().rev().find_map(direction)
    };
    let Some(u) = u else {
        if start {
            let rmax = g
                .segs
                .iter()
                .map(|s| f64::from(s.r0.max(s.r1)))
                .fold(r, f64::max);
            s.rect([p[0] - rmax, p[1] - rmax, p[0] + rmax, p[1] + rmax]);
        }
        return;
    };
    // Behind the start (−u) or past the end (+u).
    let u = if start { [-u[0], -u[1]] } else { u };
    let n = [-u[1], u[0]];
    let side = |k: f64, along: f64| {
        [
            p[0] + n[0] * r * k + u[0] * r * along,
            p[1] + n[1] * r * k + u[1] * r * along,
        ]
    };
    s.polygon_cw(&[
        side(1.0, 0.0),
        side(1.0, 1.0),
        side(-1.0, 1.0),
        side(-1.0, 0.0),
    ]);
}

/// An eraser's shape into `s`: the union of its capsules, or an erase area's polygon through its
/// points (nonzero, in the stored order, never thinned: unlike lyon, MuPDF has no point limit),
/// clipped to `clip`.
pub(crate) fn emit_eraser(s: &mut impl PathSink, g: &StrokeGeom, offset: [f32; 2], clip: &ClipBox) {
    if g.area {
        let mut pts: Vec<[f64; 2]> = Vec::with_capacity(g.segs.len() + 1);
        if let Some(first) = g.segs.first() {
            pts.push(ends(first, offset).0);
        }
        pts.extend(g.segs.iter().map(|seg| ends(seg, offset).1));
        s.polygon(&clip.polygon(&pts));
    } else {
        for seg in &g.segs {
            capsule_clipped(s, seg, offset, clip);
        }
    }
}

/// A stroke's runs as outlines (tests).
#[cfg(test)]
pub(crate) fn stroke_runs(g: &StrokeGeom, offset: [f32; 2], clip: &ClipBox) -> Vec<(u32, Outline)> {
    run_ranges(g)
        .into_iter()
        .map(|(rgba, range)| {
            let mut o = Outline::default();
            emit_run(&mut o, g, offset, clip, range);
            (rgba, o)
        })
        .filter(|(_, o)| !o.is_empty())
        .collect()
}

/// An eraser's shape as an outline (tests).
#[cfg(test)]
pub(crate) fn eraser_outline(g: &StrokeGeom, offset: [f32; 2], clip: &ClipBox) -> Outline {
    let mut o = Outline::default();
    emit_eraser(&mut o, g, offset, clip);
    o
}

/// A template primitive as a shape: its outline in template space and how it is painted.
pub(crate) struct PrimShape {
    /// The path.
    pub(crate) outline: Outline,
    /// Fill colour, `0xRRGGBBAA`.
    pub(crate) fill: Option<u32>,
    /// Stroke width (template units) and colour.
    pub(crate) stroke: Option<(f32, u32)>,
    /// Round caps and joins (lines); otherwise butt caps and miter joins.
    pub(crate) round: bool,
}

/// `p` as a shape within `clip` (template space), or `None` for what is not drawn: text labels
/// (template text is not drawn in M1, as on the canvas: index CR-E1-15), and primitives whose
/// stroke width, circle centre or radius is not finite or beyond [`COORD_LIMIT`], or that lie
/// wholly outside `clip`.
pub(crate) fn prim_shape(p: &TemplatePrim, clip: &ClipBox) -> Option<PrimShape> {
    let width_ok = |w: f64| w.is_finite() && w > 0.0 && w <= COORD_LIMIT;
    let stroke = |s: &Option<(f64, u32)>| match *s {
        Some((w, rgba)) if width_ok(w) => Some((w as f32, rgba)),
        _ => None,
    };
    let mut outline = Outline::default();
    match p {
        TemplatePrim::Line {
            x0,
            y0,
            x1,
            y1,
            width,
            rgba,
        } => {
            if !width_ok(*width) {
                return None;
            }
            let (a, b) = clip.grown(*width).segment([*x0, *y0], [*x1, *y1])?;
            outline.move_to(a);
            outline.line_to(b);
            Some(PrimShape {
                outline,
                fill: None,
                stroke: Some((*width as f32, *rgba)),
                round: true,
            })
        }
        TemplatePrim::Rect {
            x,
            y,
            w,
            h,
            stroke: s,
            fill,
        } => {
            let stroke = stroke(s);
            let grow = stroke.map_or(0.0, |(w, _)| f64::from(w));
            let r = [x.min(x + w), y.min(y + h), x.max(x + w), y.max(y + h)];
            if ![r[0], r[1], r[2], r[3]].iter().all(|v| v.is_finite()) {
                return None;
            }
            let r = clip.grown(grow).intersect(r)?;
            outline.rect(r);
            Some(PrimShape {
                outline,
                fill: *fill,
                stroke,
                round: false,
            })
        }
        TemplatePrim::Circle {
            cx,
            cy,
            r,
            stroke: s,
            fill,
        } => {
            let near = |v: f64| v.is_finite() && v.abs() <= COORD_LIMIT;
            if !(near(*cx) && near(*cy) && near(*r) && *r > 0.0) {
                return None;
            }
            let stroke = stroke(s);
            let reach = r + stroke.map_or(0.0, |(w, _)| f64::from(w));
            clip.intersect([cx - reach, cy - reach, cx + reach, cy + reach])?;
            outline.circle([*cx, *cy], *r);
            Some(PrimShape {
                outline,
                fill: *fill,
                stroke,
                round: false,
            })
        }
        TemplatePrim::Text { .. } => None,
    }
}

/// A highlight rectangle as a shape within `clip`, or `None` when it lies outside.
pub(crate) fn highlight_outline(h: &HighlightRect, clip: &ClipBox) -> Option<Outline> {
    let r = &h.rect;
    let (x, y, w, hh) = (
        f64::from(r.x),
        f64::from(r.y),
        f64::from(r.w),
        f64::from(r.h),
    );
    let r = clip.intersect([x, y, x + w, y + hh])?;
    let mut o = Outline::default();
    o.rect(r);
    Some(o)
}

/// `rgba` (`0xRRGGBBAA`) as RGB components in 0..=1 and an alpha.
pub(crate) fn rgb_alpha(rgba: u32) -> ([f32; 3], f32) {
    let c = |shift: u32| ((rgba >> shift) & 0xFF) as f32 / 255.0;
    ([c(24), c(16), c(8)], c(0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ink::Blend;
    use crate::pens::InkClass;

    /// The polygon through a path's on-curve points (control points skipped).
    fn on_curve(o: &Outline) -> Vec<Vec<[f64; 2]>> {
        let mut out: Vec<Vec<[f64; 2]>> = Vec::new();
        for c in &o.cmds {
            let p = |a: [f32; 2]| [f64::from(a[0]), f64::from(a[1])];
            match *c {
                Cmd::Move(a) => out.push(vec![p(a)]),
                Cmd::Line(a) | Cmd::Curve(_, _, a) => out.last_mut().unwrap().push(p(a)),
                Cmd::Close => {}
            }
        }
        out
    }

    /// Every point of the path, control points included, as one list.
    fn all_points(o: &Outline) -> Vec<[f32; 2]> {
        o.cmds
            .iter()
            .flat_map(|c| match *c {
                Cmd::Move(a) | Cmd::Line(a) => vec![a],
                Cmd::Curve(a, b, e) => vec![a, b, e],
                Cmd::Close => vec![],
            })
            .collect()
    }

    fn geom(segs: Vec<Seg>, cap: Cap, area: bool) -> StrokeGeom {
        StrokeGeom {
            class: if area {
                InkClass::Eraser
            } else {
                InkClass::Capsule
            },
            blend: Blend::Normal,
            cap,
            grain: 0.0,
            area,
            segs,
        }
    }

    fn seg(p0: [f32; 2], p1: [f32; 2], r0: f32, r1: f32, rgba: u32) -> Seg {
        Seg {
            p0,
            p1,
            r0,
            r1,
            rgba,
        }
    }

    #[test]
    fn a_capsule_is_the_hull_of_its_discs_and_turns_clockwise() {
        for (r0, r1) in [(5.0, 5.0), (8.0, 2.0), (2.0, 8.0), (3.0, 0.0)] {
            let mut o = Outline::default();
            let (p0, p1) = ([10.0, 20.0], [110.0, 60.0]);
            o.capsule(p0, r0, p1, r1);
            let poly = &on_curve(&o)[0];
            assert!(signed_area(poly) < 0.0, "clockwise: {r0} {r1}");
            // Every on-curve point lies on one of the two circles; the tangent points are where
            // the hull touches them.
            for p in poly {
                let d0 = ((p[0] - p0[0]).hypot(p[1] - p0[1]) - r0).abs();
                let d1 = ((p[0] - p1[0]).hypot(p[1] - p1[1]) - r1).abs();
                assert!(d0 < 1e-3 || d1 < 1e-3, "{p:?} off both circles");
            }
        }
    }

    #[test]
    fn a_disc_inside_the_other_and_a_dot_are_circles() {
        let mut o = Outline::default();
        o.capsule([0.0, 0.0], 10.0, [3.0, 0.0], 2.0);
        let poly = &on_curve(&o)[0];
        assert!(
            poly.iter().all(|p| (p[0].hypot(p[1]) - 10.0).abs() < 1e-3),
            "the larger disc"
        );
        let mut dot = Outline::default();
        dot.capsule([5.0, 5.0], 4.0, [5.0, 5.0], 4.0);
        assert!(signed_area(&on_curve(&dot)[0]) < 0.0);
        let mut none = Outline::default();
        none.capsule([0.0, 0.0], 0.0, [10.0, 0.0], 0.0);
        assert!(none.is_empty(), "zero radii draw nothing");
        // The circle's Bézier approximation stays within 3e-4 × r of the true circle.
        let mut c = Outline::default();
        c.circle([0.0, 0.0], 1000.0);
        for t in 0..4 {
            if let Cmd::Curve(a, b, e) = c.cmds[1 + t] {
                let start = match c.cmds[t] {
                    Cmd::Move(p) | Cmd::Curve(_, _, p) => p,
                    _ => unreachable!(),
                };
                for k in 1..10 {
                    let s = k as f64 / 10.0;
                    let bez = |i: usize| {
                        let pts = [start, a, b, e].map(|q| f64::from(q[i]));
                        (1.0 - s).powi(3) * pts[0]
                            + 3.0 * (1.0 - s).powi(2) * s * pts[1]
                            + 3.0 * (1.0 - s) * s * s * pts[2]
                            + s.powi(3) * pts[3]
                    };
                    let r = bez(0).hypot(bez(1));
                    assert!((r - 1000.0).abs() < 0.3, "{r}");
                }
            }
        }
    }

    #[test]
    fn segments_are_clipped_to_the_box_and_far_ones_dropped() {
        let b = ClipBox::around(-702.0, 0.0, 702.0, 1872.0, CLIP_MARGIN);
        assert_eq!(
            b.segment([0.0, 0.0], [10.0, 10.0]),
            Some(([0.0, 0.0], [10.0, 10.0])),
            "inside: unchanged"
        );
        let (a, e) = b.segment([0.0, 100.0], [3.0e38, 100.0]).unwrap();
        assert_eq!(a, [0.0, 100.0]);
        assert_eq!(e, [702.0 + CLIP_MARGIN, 100.0]);
        assert!(b.segment([-3.0e38, -3.0e38], [-3.0e38, 3.0e38]).is_none());
        // A segment crossing the whole box from far outside on both ends.
        let (a, e) = b.segment([-3.0e38, 500.0], [3.0e38, 500.0]).unwrap();
        assert_eq!((a, e), ([b.x0, 500.0], [b.x1, 500.0]));
        // A diagonal between ends near ±3.4e38: both clipped ends stay on the box.
        let (a, e) = b.segment([-3.4e38, -3.4e38], [3.4e38, 3.4e38]).unwrap();
        for p in [a, e] {
            assert!(
                (b.x0..=b.x1).contains(&p[0]) && (b.y0..=b.y1).contains(&p[1]),
                "{p:?}"
            );
        }
    }

    #[test]
    fn clipped_polygons_keep_the_winding_inside_the_box() {
        let b = ClipBox::around(0.0, 0.0, 100.0, 100.0, 0.0);
        // A triangle reaching far outside on one corner.
        let tri = [[10.0, 10.0], [1.0e30, 50.0], [10.0, 90.0]];
        let clipped = b.polygon(&tri);
        assert!(clipped.iter().all(|p| (0.0..=100.0).contains(&p[0])));
        assert!(signed_area(&tri).signum() == signed_area(&clipped).signum());
        assert!(
            b.polygon(&[[200.0, 200.0], [300.0, 200.0], [300.0, 300.0]])
                .is_empty()
        );
    }

    #[test]
    fn runs_split_on_colour_and_huge_coordinates_stay_near_the_page() {
        let clip = ClipBox::around(-702.0, 0.0, 702.0, 1872.0, CLIP_MARGIN);
        let g = geom(
            vec![
                seg([0.0, 0.0], [10.0, 0.0], 2.0, 2.0, 0x0000_00FF),
                seg([10.0, 0.0], [20.0, 0.0], 2.0, 2.0, 0x0000_00FF),
                seg([20.0, 0.0], [3.0e38, 0.0], 2.0, 2.0, 0x8080_80FF),
                seg([3.0e38, 0.0], [-3.0e38, 1.0], 2.0, 2.0, 0x8080_80FF),
                seg([1.0e9, 1.0e9], [2.0e9, 1.0e9], 2.0, 2.0, 0x1111_11FF),
            ],
            Cap::Round,
            false,
        );
        let runs = stroke_runs(&g, [0.0, 0.0], &clip);
        assert_eq!(
            runs.iter().map(|(c, _)| *c).collect::<Vec<_>>(),
            vec![0x0000_00FF, 0x8080_80FF],
            "the off-page run is left out"
        );
        for (_, o) in &runs {
            assert!(
                all_points(o)
                    .iter()
                    .all(|p| p[0].abs() < 6000.0 && p[1].abs() < 6000.0),
                "within the clip box"
            );
        }
        let b = stroke_bounds(&g, [0.0, 0.0]).unwrap();
        assert!(b.iter().all(|v| v.is_finite()), "f64 bounds stay finite");
    }

    #[test]
    fn a_clipped_segment_keeps_its_taper() {
        // r from 10 at x = 0 to 0 at x = 20,000; at the clip edge x = 4,798 it is 10 × (1 − t).
        let clip = ClipBox::around(-702.0, 0.0, 702.0, 1872.0, CLIP_MARGIN);
        let g = geom(
            vec![seg([0.0, 100.0], [20000.0, 100.0], 10.0, 0.0, 0xFF)],
            Cap::Round,
            false,
        );
        let runs = stroke_runs(&g, [0.0, 0.0], &clip);
        let edge = 702.0 + CLIP_MARGIN;
        let want = 10.0 * (1.0 - edge / 20000.0);
        let half_width = on_curve(&runs[0].1)[0]
            .iter()
            .filter(|p| (p[0] - edge).abs() < 1.0)
            .map(|p| (p[1] - 100.0).abs())
            .fold(0.0, f64::max);
        assert!((half_width - want).abs() < 0.05, "{half_width} vs {want}");
    }

    #[test]
    fn square_caps_extend_a_radius_past_each_end() {
        let clip = ClipBox::around(-702.0, 0.0, 702.0, 1872.0, CLIP_MARGIN);
        let g = geom(
            vec![seg([0.0, 100.0], [50.0, 100.0], 7.5, 7.5, 0xFFFF_004D)],
            Cap::Square,
            false,
        );
        let runs = stroke_runs(&g, [0.0, 0.0], &clip);
        let pts = all_points(&runs[0].1);
        let min_x = pts.iter().map(|p| p[0]).fold(f32::MAX, f32::min);
        let max_x = pts.iter().map(|p| p[0]).fold(f32::MIN, f32::max);
        assert!((min_x + 7.5).abs() < 1e-3 && (max_x - 57.5).abs() < 1e-3);
        // Every subpath turns clockwise, so their nonzero union is exact.
        for poly in on_curve(&runs[0].1) {
            assert!(signed_area(&poly) < 0.0);
        }
        // A square-capped dot is the axis-aligned square of its radius.
        let dot = geom(
            vec![seg([5.0, 5.0], [5.0, 5.0], 3.0, 3.0, 0xFFFF_004D)],
            Cap::Square,
            false,
        );
        let pts = all_points(&stroke_runs(&dot, [0.0, 0.0], &clip)[0].1);
        assert!(pts.contains(&[2.0, 2.0]) && pts.contains(&[8.0, 8.0]));
    }

    #[test]
    fn an_offset_moves_the_stroke_and_an_erase_area_is_its_polygon() {
        let clip = ClipBox::around(-702.0, 0.0, 702.0, 1872.0, CLIP_MARGIN);
        let line = geom(
            vec![seg([0.0, 0.0], [10.0, 0.0], 1.0, 1.0, 0xFF)],
            Cap::Round,
            false,
        );
        let moved = all_points(&stroke_runs(&line, [-460.0, 300.0], &clip)[0].1);
        assert!(moved.iter().all(|p| (p[1] - 300.0).abs() <= 1.0 + 1e-3));
        let area = geom(
            vec![
                seg([0.0, 0.0], [100.0, 0.0], 0.0, 0.0, 0xFFFF_FFFF),
                seg([100.0, 0.0], [100.0, 100.0], 0.0, 0.0, 0xFFFF_FFFF),
                seg([100.0, 100.0], [0.0, 100.0], 0.0, 0.0, 0xFFFF_FFFF),
            ],
            Cap::Round,
            true,
        );
        let o = eraser_outline(&area, [0.0, 0.0], &clip);
        assert_eq!(
            on_curve(&o),
            vec![vec![[0.0, 0.0], [100.0, 0.0], [100.0, 100.0], [0.0, 100.0]]]
        );
    }

    #[test]
    fn template_text_and_absurd_primitives_are_not_drawn() {
        let clip = ClipBox::around(0.0, 0.0, 1404.0, 1872.0, CLIP_MARGIN);
        assert!(
            prim_shape(
                &TemplatePrim::Text {
                    x: 702.0,
                    y: 60.0,
                    size: 40.0,
                    text: "Notes".to_owned(),
                    rgba: 0xFF
                },
                &clip
            )
            .is_none()
        );
        let circle = |r: f64| TemplatePrim::Circle {
            cx: 100.0,
            cy: 100.0,
            r,
            stroke: None,
            fill: Some(0xFF),
        };
        assert!(prim_shape(&circle(2.0), &clip).is_some());
        assert!(prim_shape(&circle(1.0e30), &clip).is_none());
        assert!(prim_shape(&circle(f64::NAN), &clip).is_none());
        let line = |w: f64| TemplatePrim::Line {
            x0: -1.0e300,
            y0: 140.0,
            x1: 1.0e300,
            y1: 140.0,
            width: w,
            rgba: 0xFF,
        };
        let s = prim_shape(&line(2.0), &clip).unwrap();
        assert!(all_points(&s.outline).iter().all(|p| p[0].abs() < 6000.0));
        assert!(prim_shape(&line(f64::INFINITY), &clip).is_none());
        assert_eq!(
            rgb_alpha(0xFF80_0040),
            ([1.0, 128.0 / 255.0, 0.0], 64.0 / 255.0)
        );
    }
}
