// SPDX-License-Identifier: AGPL-3.0-or-later
//! Translucent and erase-area strokes as filled outlines (spec §8.4, research note R3 §4.3): one
//! polygon per stroke, filled with lyon under the nonzero rule, so a stroke never darkens where it
//! crosses itself. Task C6.
//!
//! lyon_tessellation 1.0.23 has no variable-width stroke-to-fill offsetter (its stroker's
//! `variable_line_width` self-overlaps), so the outline is built here: the centreline is simplified
//! (radius-aware Douglas–Peucker), offset by each point's radius on both sides, closed by caps, and
//! a disc is added wherever the inner side folds, so the fold's cancelled winding never leaves a
//! hole. A stroke whose fill would pass one mesh is split in two at its middle segment (recursively)
//! with flat ends that share their edge.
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

use std::f32::consts::PI;
use std::panic::{AssertUnwindSafe, catch_unwind};

use lyon_tessellation::math::point;
use lyon_tessellation::path::Path;
use lyon_tessellation::{
    FillGeometryBuilder, FillOptions, FillRule, FillTessellator, FillVertex, GeometryBuilder,
    GeometryBuilderError, TessellationError, VertexId,
};

use crate::ink::builder::{Run, grow, grow_bbox, truncated};
use crate::ink::{CORNER_FILL, InkVertex, MAX_MESH_VERTICES, corner};
use crate::pens::models::{Cap, StrokeGeom};

/// Tolerance used when the caller's is not a finite positive number (page units).
const DEFAULT_TOLERANCE: f32 = 0.25;
/// Finest tolerance honoured (page units): finer only multiplies vertices.
const MIN_TOLERANCE: f32 = 1.0 / 256.0;
/// Coarsest tolerance honoured (page units, about 0.45 mm): lyon also snaps vertices within half
/// the tolerance of an edge, which would distort strokes at coarser values.
const MAX_TOLERANCE: f32 = 4.0;
/// Most segments of a round cap (half circle) or disc.
const MAX_ARC_SEGMENTS: u32 = 64;
/// cos 30°: a turn sharper than 30° between simplified segments gets a disc.
const COS_30: f32 = 0.866_025_4;
/// Outlines are tessellated only within ±1e6 page units (about 110 m at 226 dpi): beyond it f32
/// keeps less than a tenth of a unit, and lyon's sweep needs headroom for its products. A stroke
/// outside is left out (debug log).
const COORD_LIMIT: f32 = 1.0e6;
/// Douglas–Peucker runs on windows of this many points (window ends are kept), which bounds its
/// worst case to O(points × window) on hostile input.
const SIMPLIFY_WINDOW: usize = 1024;
/// A segment shorter than this has no direction (page units).
const MIN_SEGMENT: f32 = 1e-6;

/// Tessellates the queued strokes of `run` (`run.pending`) at `tolerance` page units: each stroke
/// (or erase area) becomes one fill, appended to `run` until it holds [`MAX_MESH_VERTICES`] and
/// then to further runs in `run.overflow`, in order. Strokes that the budget cannot hold are left
/// out (the budget records it).
pub(crate) fn fill(mut run: Run, tolerance: f32) -> Run {
    let tol = sane_tolerance(tolerance);
    let pending = std::mem::take(&mut run.pending);
    let mut out = Out {
        head: run,
        tail: Vec::new(),
    };
    let mut work = Work::new(tol);
    for g in pending {
        if truncated(&out.head.budget) {
            break;
        }
        if g.area {
            work.area(&g, &mut out);
        } else {
            work.stroke(&g, &mut out);
        }
    }
    let Out { mut head, tail } = out;
    head.overflow = tail;
    head
}

/// `t` if finite and positive (within the honoured range), else the default.
fn sane_tolerance(t: f32) -> f32 {
    if t.is_finite() && t > 0.0 {
        t.clamp(MIN_TOLERANCE, MAX_TOLERANCE)
    } else {
        DEFAULT_TOLERANCE
    }
}

/// A centreline point: position, radius and colour.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Node {
    p: [f32; 2],
    r: f32,
    rgba: u32,
}

/// How one end of an outline (or of a piece of a split one) closes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum End {
    /// Half circle (most pens).
    Round,
    /// Extended by the radius (highlighter).
    Square,
    /// Straight across: where a stroke too large for one mesh was split.
    Butt,
}

impl From<Cap> for End {
    fn from(cap: Cap) -> End {
        match cap {
            Cap::Round => End::Round,
            Cap::Square => End::Square,
        }
    }
}

/// The runs a fill writes: `head` first, then each of `tail`.
struct Out {
    head: Run,
    tail: Vec<Run>,
}

impl Out {
    fn current(&mut self) -> &mut Run {
        match self.tail.last_mut() {
            Some(run) => run,
            None => &mut self.head,
        }
    }

    /// Appends one fill (at most [`MAX_MESH_VERTICES`] vertices) to the current run, opening a new
    /// one first when it would not fit, and rebasing its indices. False when the budget refuses.
    fn append(&mut self, sink: &Sink) -> bool {
        if sink.vertices.is_empty() {
            return true;
        }
        if self.current().vertices.len() + sink.vertices.len() > MAX_MESH_VERTICES {
            let next = Run::new(self.head.class, self.head.blend, &self.head.budget);
            self.tail.push(next);
        }
        let run = self.current();
        if !grow(
            &run.budget,
            &mut run.vertices,
            sink.vertices.len(),
            MAX_MESH_VERTICES,
        ) || !grow(
            &run.budget,
            &mut run.indices,
            sink.indices.len(),
            usize::MAX,
        ) {
            return false;
        }
        let Ok(base) = u16::try_from(run.vertices.len()) else {
            return false;
        };
        run.vertices.extend_from_slice(&sink.vertices);
        // `base + i` < `MAX_MESH_VERTICES`: the run had room for every vertex of the fill.
        run.indices.extend(sink.indices.iter().map(|&i| base + i));
        grow_bbox(&mut run.bbox, sink.lo, sink.hi);
        true
    }
}

/// lyon's output for one fill: at most [`MAX_MESH_VERTICES`] vertices (more is
/// `TooManyVertices`, and the caller splits the stroke), its triangles and its bounds.
struct Sink {
    vertices: Vec<InkVertex>,
    indices: Vec<u16>,
    corner: u32,
    lo: [f32; 2],
    hi: [f32; 2],
}

impl Sink {
    fn reset(&mut self, corner: u32) {
        self.vertices.clear();
        self.indices.clear();
        self.corner = corner;
        self.lo = [f32::INFINITY; 2];
        self.hi = [f32::NEG_INFINITY; 2];
    }
}

impl GeometryBuilder for Sink {
    fn add_triangle(&mut self, a: VertexId, b: VertexId, c: VertexId) {
        // Every id lyon passes came from `add_fill_vertex`, so it is below the vertex count.
        if let (Ok(a), Ok(b), Ok(c)) = (u16::try_from(a.0), u16::try_from(b.0), u16::try_from(c.0))
        {
            self.indices.extend_from_slice(&[a, b, c]);
        }
    }

    fn abort_geometry(&mut self) {
        self.reset(self.corner);
    }
}

impl FillGeometryBuilder for Sink {
    fn add_fill_vertex(&mut self, mut v: FillVertex) -> Result<VertexId, GeometryBuilderError> {
        let id = self.vertices.len();
        if id >= MAX_MESH_VERTICES {
            return Err(GeometryBuilderError::TooManyVertices);
        }
        let p = v.position();
        let rgba = pack(v.interpolated_attributes());
        self.vertices.push(InkVertex {
            p0: [p.x, p.y],
            p1: [p.x, p.y],
            r0: 0.0,
            r1: 0.0,
            rgba,
            corner: self.corner,
        });
        self.lo = [self.lo[0].min(p.x), self.lo[1].min(p.y)];
        self.hi = [self.hi[0].max(p.x), self.hi[1].max(p.y)];
        Ok(VertexId::from_usize(id))
    }
}

/// How one lyon call ended.
enum Outcome {
    Done,
    TooLarge,
    Failed,
}

/// One fill call's tessellator and reusable lists.
struct Work {
    tol: f32,
    options: FillOptions,
    tess: FillTessellator,
    sink: Sink,
    nodes: Vec<Node>,
    keep: Vec<bool>,
    stack: Vec<(usize, usize)>,
    kept: Vec<Node>,
    dirs: Vec<Option<[f32; 2]>>,
    normals: Vec<[f32; 2]>,
    discs: Vec<bool>,
}

impl Work {
    fn new(tol: f32) -> Work {
        Work {
            tol,
            options: FillOptions::tolerance(tol).with_fill_rule(FillRule::NonZero),
            tess: FillTessellator::new(),
            sink: Sink {
                vertices: Vec::new(),
                indices: Vec::new(),
                corner: 0,
                lo: [f32::INFINITY; 2],
                hi: [f32::NEG_INFINITY; 2],
            },
            nodes: Vec::new(),
            keep: Vec::new(),
            stack: Vec::new(),
            kept: Vec::new(),
            dirs: Vec::new(),
            normals: Vec::new(),
            discs: Vec::new(),
        }
    }

    /// Fills `path` into the sink.
    fn tessellate(&mut self, path: &Path, corner: u32) -> Outcome {
        self.sink.reset(corner);
        let options = self.options;
        let (tess, sink) = (&mut self.tess, &mut self.sink);
        match catch_unwind(AssertUnwindSafe(|| {
            tess.tessellate_path(path, &options, sink)
        })) {
            Ok(Ok(())) => Outcome::Done,
            Ok(Err(TessellationError::GeometryBuilder(GeometryBuilderError::TooManyVertices))) => {
                Outcome::TooLarge
            }
            Ok(Err(_)) => Outcome::Failed,
            Err(_) => {
                // Defence in depth: the inputs are finite and bounded, so lyon should never
                // panic. Start from a fresh tessellator; the stroke (or piece) is left out.
                tracing::warn!("outline tessellation panicked; the stroke is not drawn");
                self.tess = FillTessellator::new();
                self.sink.reset(corner);
                Outcome::Failed
            }
        }
    }

    /// An erase area: one closed polygon through every point, filled nonzero.
    fn area(&mut self, g: &StrokeGeom, out: &mut Out) {
        let Some(first) = g.segs.first() else {
            return;
        };
        let points = std::iter::once(first.p0).chain(g.segs.iter().map(|s| s.p1));
        if !points.clone().all(within_limit) {
            tracing::debug!("erase area outside the drawable range; not drawn");
            return;
        }
        let attrs = channels(first.rgba);
        let mut b = Path::builder_with_attributes(4);
        b.reserve(g.segs.len() + 2, 0);
        let mut started = false;
        for p in points {
            if started {
                b.line_to(point(p[0], p[1]), &attrs);
            } else {
                b.begin(point(p[0], p[1]), &attrs);
                started = true;
            }
        }
        b.end(true);
        let path = b.build();
        match self.tessellate(&path, corner(CORNER_FILL, g.grain)) {
            Outcome::Done => {
                out.append(&self.sink);
            }
            Outcome::TooLarge | Outcome::Failed => {
                tracing::debug!(
                    points = g.segs.len() + 1,
                    "erase area too complex for one mesh; not drawn"
                );
            }
        }
    }

    /// A translucent stroke: simplified, offset, capped, discs at folds, filled nonzero, split in
    /// halves while a piece is too large for one mesh.
    fn stroke(&mut self, g: &StrokeGeom, out: &mut Out) {
        if !self.load(g) {
            return;
        }
        simplify(&self.nodes, self.tol, &mut self.keep, &mut self.stack);
        self.kept.clear();
        self.kept.extend(
            self.nodes
                .iter()
                .zip(&self.keep)
                .filter(|(_, k)| **k)
                .map(|(n, _)| *n),
        );
        let grain = corner(CORNER_FILL, g.grain);
        if !self.directions() {
            self.dot(g.cap.into(), grain, out);
            return;
        }
        self.offsets();
        let last = self.kept.len().saturating_sub(1);
        let end = End::from(g.cap);
        let mut pieces = vec![(0, last, end, end)];
        while let Some((lo, hi, start, finish)) = pieces.pop() {
            let path = self.outline_path(lo, hi, start, finish);
            match self.tessellate(&path, grain) {
                Outcome::Done => {
                    if !out.append(&self.sink) {
                        return;
                    }
                }
                Outcome::TooLarge if hi - lo >= 2 => {
                    // Split at the middle segment; the halves share their flat edge there. Right
                    // half pushed first so the left one is drawn first.
                    let mid = lo + (hi - lo) / 2;
                    pieces.push((mid, hi, End::Butt, finish));
                    pieces.push((lo, mid, start, End::Butt));
                }
                Outcome::TooLarge | Outcome::Failed => {
                    tracing::debug!(points = hi - lo + 1, "outline piece not drawn");
                }
            }
        }
    }

    /// Reads `g`'s centreline into `nodes`: the start of every segment, then the last end. False
    /// when there is nothing to draw, the stroke leaves the drawable range, or no memory.
    fn load(&mut self, g: &StrokeGeom) -> bool {
        let Some(last) = g.segs.last() else {
            return false;
        };
        self.nodes.clear();
        if self.nodes.try_reserve(g.segs.len() + 1).is_err() {
            tracing::warn!("no memory for an outline; the stroke is not drawn");
            return false;
        }
        self.nodes.extend(g.segs.iter().map(|s| Node {
            p: s.p0,
            r: s.r0,
            rgba: s.rgba,
        }));
        self.nodes.push(Node {
            p: last.p1,
            r: last.r1,
            rgba: last.rgba,
        });
        let drawable = self
            .nodes
            .iter()
            .all(|n| within_limit(n.p) && n.r.is_finite() && n.r >= 0.0 && n.r <= COORD_LIMIT);
        if !drawable {
            tracing::debug!("stroke outside the drawable range; not drawn");
        }
        drawable
    }

    /// Unit direction of every kept segment; a segment too short to have one borrows its
    /// neighbour's. False when no segment has a direction (a dot).
    fn directions(&mut self) -> bool {
        self.dirs.clear();
        self.dirs.extend(self.kept.windows(2).map(|w| match w {
            [a, b] => unit(sub(b.p, a.p)),
            _ => None,
        }));
        let mut carry = None;
        for d in self.dirs.iter_mut() {
            match d {
                Some(v) => carry = Some(*v),
                None => *d = carry,
            }
        }
        let mut carry = None;
        for d in self.dirs.iter_mut().rev() {
            match d {
                Some(v) => carry = Some(*v),
                None => *d = carry,
            }
        }
        self.dirs.iter().any(Option::is_some)
    }

    /// The normal at each kept point (from the average of its segments' directions, the recipe's
    /// tangent), and where a disc goes: turns sharper than 30° (or than the angle whose corner cut
    /// exceeds the tolerance), and both ends of a segment along which either offset side runs
    /// backwards. At a disc point the outline takes each segment's own normal instead (see
    /// [`Work::joint`]).
    fn offsets(&mut self) {
        let m = self.dirs.len();
        self.normals.clear();
        for i in 0..=m {
            let before = i
                .checked_sub(1)
                .and_then(|j| self.dirs.get(j))
                .copied()
                .flatten();
            let after = self.dirs.get(i).copied().flatten();
            let d = match (before, after) {
                (Some(a), Some(b)) => unit(add(a, b)).unwrap_or([-a[1], a[0]]),
                (Some(a), None) | (None, Some(a)) => a,
                (None, None) => [1.0, 0.0],
            };
            self.normals.push(normal(d));
        }
        self.discs.clear();
        self.discs.resize(m + 1, false);
        for i in 1..m {
            let (Some(Some(a)), Some(Some(b)), Some(n)) =
                (self.dirs.get(i - 1), self.dirs.get(i), self.kept.get(i))
            else {
                continue;
            };
            if dot(*a, *b) < turn_cos(n.r, self.tol)
                && let Some(flag) = self.discs.get_mut(i)
            {
                *flag = true;
            }
        }
        for i in 1..=m {
            let (Some(Some(s)), Some(a), Some(b), Some(na), Some(nb)) = (
                self.dirs.get(i - 1),
                self.kept.get(i - 1),
                self.kept.get(i),
                self.normals.get(i - 1),
                self.normals.get(i),
            ) else {
                continue;
            };
            let backwards = [1.0, -1.0].iter().any(|&side| {
                let qa = offset(a, *na, side);
                let qb = offset(b, *nb, side);
                dot(sub(qb, qa), *s) < 0.0
            });
            if backwards {
                for j in [i - 1, i] {
                    if let Some(flag) = self.discs.get_mut(j) {
                        *flag = true;
                    }
                }
            }
        }
    }

    /// The normals the outline uses at kept point `i`: arriving from the segment before it and
    /// leaving along the segment after it. The averaged normal for both, except at a disc point,
    /// where each side takes its own segment's normal: the offset edges then stay parallel to their
    /// segments (an averaged normal at a sharp turn would tilt the outer edge of a long segment
    /// inwards along its whole length), and the disc is the round join between them.
    fn joint(&self, i: usize) -> Option<(Node, [f32; 2], [f32; 2])> {
        let n = *self.kept.get(i)?;
        let avg = *self.normals.get(i)?;
        if self.discs.get(i) != Some(&true) {
            return Some((n, avg, avg));
        }
        let side = |j: Option<usize>| {
            j.and_then(|j| self.dirs.get(j))
                .copied()
                .flatten()
                .map_or(avg, normal)
        };
        Some((n, side(i.checked_sub(1)), side(Some(i))))
    }

    /// The closed outline of kept points `lo..=hi` with its two ends, plus a disc subpath for
    /// every disc point of the piece (a split point's disc belongs to the piece before it). Each
    /// end takes the normal of the piece's own segment there, so two pieces split at a point
    /// that is not a disc point share their flat edge exactly, and at a disc point the disc
    /// covers the wedge between them.
    fn outline_path(&self, lo: usize, hi: usize, start: End, end: End) -> Path {
        let mut b = Path::builder_with_attributes(4);
        let count = hi.saturating_sub(lo) + 1;
        b.reserve(4 * count + 2 * MAX_ARC_SEGMENTS as usize, 0);
        let mut first = true;
        let mut emit =
            |b: &mut lyon_tessellation::path::BuilderWithAttributes, p: [f32; 2], rgba: u32| {
                let attrs = channels(rgba);
                if first {
                    b.begin(point(p[0], p[1]), &attrs);
                    first = false;
                } else {
                    b.line_to(point(p[0], p[1]), &attrs);
                }
            };
        // The + side forward: at each point the arriving normal, then the leaving one if it
        // differs (only the leaving one at the start, only the arriving one at the end).
        for i in lo..=hi {
            if let Some((n, arrive, leave)) = self.joint(i) {
                if i > lo {
                    emit(&mut b, offset(&n, arrive, 1.0), n.rgba);
                }
                if i < hi && (i == lo || leave != arrive) {
                    emit(&mut b, offset(&n, leave, 1.0), n.rgba);
                }
            }
        }
        // The end, from the + side round to the − side.
        if let Some((n, nrm, _)) = self.joint(hi) {
            let tan = tangent(nrm);
            match end {
                End::Round => {
                    for p in arc(n.p, n.r, nrm, PI, self.tol, false) {
                        emit(&mut b, p, n.rgba);
                    }
                }
                End::Square => {
                    emit(&mut b, add(offset(&n, nrm, 1.0), scale(tan, n.r)), n.rgba);
                    emit(&mut b, add(offset(&n, nrm, -1.0), scale(tan, n.r)), n.rgba);
                }
                End::Butt => {}
            }
        }
        // The − side backward, mirroring the + side.
        for i in (lo..=hi).rev() {
            if let Some((n, arrive, leave)) = self.joint(i) {
                if i < hi {
                    emit(&mut b, offset(&n, leave, -1.0), n.rgba);
                }
                if i > lo && (i == hi || leave != arrive) {
                    emit(&mut b, offset(&n, arrive, -1.0), n.rgba);
                }
            }
        }
        // The start, from the − side round to the + side.
        if let Some((n, _, nrm)) = self.joint(lo) {
            let tan = tangent(nrm);
            match start {
                End::Round => {
                    for p in arc(n.p, n.r, scale(nrm, -1.0), PI, self.tol, false) {
                        emit(&mut b, p, n.rgba);
                    }
                }
                End::Square => {
                    emit(&mut b, sub(offset(&n, nrm, -1.0), scale(tan, n.r)), n.rgba);
                    emit(&mut b, sub(offset(&n, nrm, 1.0), scale(tan, n.r)), n.rgba);
                }
                End::Butt => {}
            }
        }
        if !first {
            b.end(true);
        }
        // Discs, turning the same way as the outline (clockwise in the `x × y` sense) so the
        // winding adds up. A split point's disc belongs to the piece that ends there.
        let first_disc = if start == End::Butt { lo + 1 } else { lo };
        for i in first_disc..=hi {
            if self.discs.get(i) != Some(&true) {
                continue;
            }
            if let (Some(n), Some(nrm)) = (self.kept.get(i), self.normals.get(i)) {
                disc(&mut b, n, *nrm, self.tol);
            }
        }
        b.build()
    }

    /// A stroke whose points all coincide: a disc (round) or an axis-aligned square (square cap)
    /// of its largest radius.
    fn dot(&mut self, cap: End, grain: u32, out: &mut Out) {
        let Some(first) = self.kept.first().copied() else {
            return;
        };
        let r = self.kept.iter().map(|n| n.r).fold(first.r, f32::max);
        let centre = Node { r, ..first };
        let mut b = Path::builder_with_attributes(4);
        if cap == End::Square {
            let attrs = channels(centre.rgba);
            let [x, y] = centre.p;
            b.begin(point(x + r, y + r), &attrs);
            b.line_to(point(x + r, y - r), &attrs);
            b.line_to(point(x - r, y - r), &attrs);
            b.line_to(point(x - r, y + r), &attrs);
            b.end(true);
        } else {
            disc(&mut b, &centre, [0.0, 1.0], self.tol);
        }
        let path = b.build();
        if let Outcome::Done = self.tessellate(&path, grain) {
            out.append(&self.sink);
        }
    }
}

/// Marks in `keep` the points of `nodes` a radius-aware Douglas–Peucker keeps at `tol`: a point
/// stays when its distance from the chord of its span, or its radius's difference from the radius
/// interpolated along that chord, exceeds `tol`. Both ends are kept; the points are processed in
/// windows of [`SIMPLIFY_WINDOW`] whose ends are kept too.
fn simplify(nodes: &[Node], tol: f32, keep: &mut Vec<bool>, stack: &mut Vec<(usize, usize)>) {
    keep.clear();
    keep.resize(nodes.len(), false);
    let Some(last) = nodes.len().checked_sub(1) else {
        return;
    };
    let mark = |keep: &mut Vec<bool>, i: usize| {
        if let Some(k) = keep.get_mut(i) {
            *k = true;
        }
    };
    mark(keep, 0);
    let mut a = 0;
    while a < last {
        let b = (a + SIMPLIFY_WINDOW).min(last);
        mark(keep, b);
        stack.clear();
        stack.push((a, b));
        while let Some((i, j)) = stack.pop() {
            let (Some(pi), Some(pj), Some(inner)) =
                (nodes.get(i), nodes.get(j), nodes.get(i + 1..j))
            else {
                continue;
            };
            let mut best = (tol, None);
            for (k, n) in inner.iter().enumerate() {
                let dev = deviation(n, pi, pj);
                if dev > best.0 {
                    best = (dev, Some(i + 1 + k));
                }
            }
            if let (_, Some(k)) = best {
                mark(keep, k);
                stack.push((k, j));
                stack.push((i, k));
            }
        }
        a = b;
    }
}

/// How far `p` is from the chord `a`–`b`: the larger of its distance from the segment and its
/// radius's difference from the radius interpolated at its projection.
fn deviation(p: &Node, a: &Node, b: &Node) -> f32 {
    let d = sub(b.p, a.p);
    let l2 = dot(d, d);
    let t = if l2 > 0.0 {
        (dot(sub(p.p, a.p), d) / l2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let e = sub(p.p, add(a.p, scale(d, t)));
    let r = a.r + t * (b.r - a.r);
    dot(e, e).sqrt().max((p.r - r).abs())
}

/// The cosine of the sharpest turn that needs no disc at radius `r`: 30°, or less when cutting a
/// corner of that angle would move the outline by more than `tol` (`r·(1 − cos(θ/2)) > tol`).
fn turn_cos(r: f32, tol: f32) -> f32 {
    let half = (1.0 - tol / r).clamp(-1.0, 1.0);
    let cos = 2.0 * half * half - 1.0;
    if cos.is_finite() {
        cos.max(COS_30)
    } else {
        COS_30
    }
}

/// Segments of a half circle of radius `r` at tolerance `tol` (the brief's
/// `max(2, ceil(π / acos(1 − tol / r)))`, at most 64).
fn cap_segments(r: f32, tol: f32) -> u32 {
    let step = (1.0 - tol / r).clamp(-1.0, 1.0).acos();
    let n = (PI / step).ceil();
    if n.is_finite() {
        (n as u32).clamp(2, MAX_ARC_SEGMENTS)
    } else {
        MAX_ARC_SEGMENTS
    }
}

/// The points strictly between the ends of an arc of `angle` radians around `c` at radius `r`,
/// starting at direction `from` (unit) and turning clockwise in the `x × y` sense (the outline's
/// sense), with [`cap_segments`] segments per half turn. With `closed`, the whole circle's points
/// after the first.
fn arc(c: [f32; 2], r: f32, from: [f32; 2], angle: f32, tol: f32, closed: bool) -> Vec<[f32; 2]> {
    let per_half = cap_segments(r, tol);
    let n = if closed {
        // A full circle: the half-turn count, even so both offset points are vertices (the
        // half-turn formula already has twice the segments the tolerance needs).
        (per_half + per_half % 2).max(4)
    } else {
        per_half
    };
    let step = angle / n as f32;
    let (s, co) = step.sin_cos();
    let mut v = from;
    let mut points = Vec::with_capacity(n as usize);
    for _ in 1..n {
        v = [v[0] * co + v[1] * s, -v[0] * s + v[1] * co];
        points.push(add(c, scale(v, r)));
    }
    points
}

/// Adds a closed disc subpath of `n`'s radius around it, starting at its normal `nrm`, turning
/// the outline's way.
fn disc(b: &mut lyon_tessellation::path::BuilderWithAttributes, n: &Node, nrm: [f32; 2], tol: f32) {
    let attrs = channels(n.rgba);
    let start = add(n.p, scale(nrm, n.r));
    b.begin(point(start[0], start[1]), &attrs);
    for p in arc(n.p, n.r, nrm, 2.0 * PI, tol, true) {
        b.line_to(point(p[0], p[1]), &attrs);
    }
    b.end(true);
}

/// `n.p + side·nrm·n.r`.
fn offset(n: &Node, nrm: [f32; 2], side: f32) -> [f32; 2] {
    add(n.p, scale(nrm, side * n.r))
}

/// The + side normal of direction `d`: `(−d.y, d.x)`.
fn normal(d: [f32; 2]) -> [f32; 2] {
    [-d[1], d[0]]
}

/// The direction whose [`normal`] is `n`.
fn tangent(n: [f32; 2]) -> [f32; 2] {
    [n[1], -n[0]]
}

fn within_limit(p: [f32; 2]) -> bool {
    p[0].abs() <= COORD_LIMIT && p[1].abs() <= COORD_LIMIT
}

fn add(a: [f32; 2], b: [f32; 2]) -> [f32; 2] {
    [a[0] + b[0], a[1] + b[1]]
}

fn sub(a: [f32; 2], b: [f32; 2]) -> [f32; 2] {
    [a[0] - b[0], a[1] - b[1]]
}

fn scale(a: [f32; 2], k: f32) -> [f32; 2] {
    [a[0] * k, a[1] * k]
}

fn dot(a: [f32; 2], b: [f32; 2]) -> f32 {
    a[0] * b[0] + a[1] * b[1]
}

/// `a` scaled to length 1; `None` when it is (nearly) zero.
fn unit(a: [f32; 2]) -> Option<[f32; 2]> {
    let len = dot(a, a).sqrt();
    (len > MIN_SEGMENT && len.is_finite()).then(|| scale(a, 1.0 / len))
}

/// `0xRRGGBBAA` as four 0..=1 path attributes.
fn channels(rgba: u32) -> [f32; 4] {
    [24, 16, 8, 0].map(|shift| ((rgba >> shift) & 0xFF) as f32 / 255.0)
}

/// Four interpolated 0..=1 attributes back to `0xRRGGBBAA` (missing or NaN channels are 0).
fn pack(a: &[f32]) -> u32 {
    let byte = |i: usize| {
        let v = a.get(i).copied().unwrap_or(0.0);
        let v = if v.is_nan() { 0.0 } else { v.clamp(0.0, 1.0) };
        (v * 255.0).round() as u32
    };
    byte(0) << 24 | byte(1) << 16 | byte(2) << 8 | byte(3)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ink::builder::Run;
    use crate::ink::{Blend, InkVertex};
    use crate::pens::InkClass;
    use crate::pens::models::{Cap, Seg, StrokeGeom};

    /// A translucent chain through `pts` with constant radius `r`.
    fn chain(pts: &[[f32; 2]], r: f32, cap: Cap) -> StrokeGeom {
        let segs = pts
            .windows(2)
            .map(|w| Seg {
                p0: w[0],
                p1: w[1],
                r0: r,
                r1: r,
                rgba: 0x1234_564D,
            })
            .collect();
        StrokeGeom {
            class: InkClass::Translucent,
            blend: Blend::Multiply,
            cap,
            grain: 0.0,
            area: false,
            segs,
        }
    }

    fn fill_one(g: StrokeGeom, tol: f32) -> (Vec<InkVertex>, Vec<u16>) {
        let run = Run::pending(InkClass::Translucent, Blend::Multiply, vec![g]);
        let run = fill(run, tol);
        (run.vertices, run.indices)
    }

    /// Counts, on a 0.25-unit grid over `[x0, x1) × [y0, y1)`, cells covered twice and cells that
    /// should be covered (centre within `r − 0.75` of the chain) but are not.
    fn coverage(
        v: &[InkVertex],
        ix: &[u16],
        pts: &[[f32; 2]],
        r: f32,
        bounds: [f32; 4],
    ) -> (usize, usize, usize) {
        let [x0, y0, x1, y1] = bounds;
        let (mut twice, mut holes, mut inside) = (0, 0, 0);
        let mut y = y0 + 0.125;
        while y < y1 {
            let mut x = x0 + 0.125;
            while x < x1 {
                let hits = ix
                    .chunks(3)
                    .filter(|t| {
                        point_in_triangle(
                            [x, y],
                            v[t[0] as usize].p0,
                            v[t[1] as usize].p0,
                            v[t[2] as usize].p0,
                        )
                    })
                    .count();
                let d = pts
                    .windows(2)
                    .map(|w| dist_to_segment([x, y], w[0], w[1]))
                    .fold(f32::MAX, f32::min);
                if hits > 1 {
                    twice += 1
                }
                if d < r - 0.75 {
                    inside += 1;
                    if hits == 0 {
                        holes += 1
                    }
                }
                x += 0.25;
            }
            y += 0.25;
        }
        (twice, holes, inside)
    }

    /// Half-open (the top-left rule) so a point on a shared edge counts for exactly one triangle.
    /// (The brief's version counted a point exactly on an edge for both triangles that share it,
    /// so a grid point on a diagonal read as covered twice: Task C6 report, deviations.) Each edge
    /// is evaluated in one canonical direction, so the two triangles sharing it get exactly opposite
    /// signs; degenerate triangles cover nothing.
    fn point_in_triangle(p: [f32; 2], a: [f32; 2], b: [f32; 2], c: [f32; 2]) -> bool {
        let s = |p: [f32; 2], q: [f32; 2], r: [f32; 2]| {
            (q[0] - p[0]) * (r[1] - p[1]) - (q[1] - p[1]) * (r[0] - p[0])
        };
        let area = s(a, b, c);
        if area == 0.0 {
            return false;
        }
        // Counter-clockwise in the `x × y` sense: the inside is left of every edge.
        let (b, c) = if area > 0.0 { (b, c) } else { (c, b) };
        let inside = |e0: [f32; 2], e1: [f32; 2]| {
            let d = if (e0[0], e0[1]) <= (e1[0], e1[1]) {
                s(e0, e1, p)
            } else {
                -s(e1, e0, p)
            };
            let (dx, dy) = (e1[0] - e0[0], e1[1] - e0[1]);
            d > 0.0 || (d == 0.0 && (dy < 0.0 || (dy == 0.0 && dx > 0.0)))
        };
        inside(a, b) && inside(b, c) && inside(c, a)
    }

    fn dist_to_segment(p: [f32; 2], a: [f32; 2], b: [f32; 2]) -> f32 {
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let l2 = dx * dx + dy * dy;
        let t = if l2 == 0.0 {
            0.0
        } else {
            (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / l2).clamp(0.0, 1.0)
        };
        ((p[0] - a[0] - t * dx).powi(2) + (p[1] - a[1] - t * dy).powi(2)).sqrt()
    }

    #[test]
    fn a_straight_stroke_is_one_hole_free_non_overlapping_fill() {
        let pts: Vec<[f32; 2]> = (0..50).map(|i| [i as f32 * 2.0, 10.0]).collect();
        let (v, ix) = fill_one(chain(&pts, 7.5, Cap::Square), 0.25);
        assert!(
            v.iter()
                .all(|v| v.corner & 0xFF == CORNER_FILL && v.p0 == v.p1)
        );
        let (twice, holes, inside) = coverage(&v, &ix, &pts, 7.5, [-10.0, 0.0, 110.0, 20.0]);
        assert!(inside > 1000);
        assert_eq!((twice, holes), (0, 0));
        assert!(
            v.len() < 40,
            "simplification keeps a straight line to a handful of points: {}",
            v.len()
        );
    }

    #[test]
    fn a_dense_zigzag_with_a_wide_pen_has_no_inner_holes_and_no_double_cover() {
        // 1.5-unit steps, ±6 zigzag every 4 points, radius 7.5: the inner offset folds at every turn.
        let pts: Vec<[f32; 2]> = (0..80)
            .map(|i| [i as f32 * 1.5, if (i / 4) % 2 == 0 { 0.0 } else { 6.0 }])
            .collect();
        let (v, ix) = fill_one(chain(&pts, 7.5, Cap::Round), 0.25);
        let (twice, holes, inside) = coverage(&v, &ix, &pts, 7.5, [-10.0, -10.0, 130.0, 16.0]);
        assert!(inside > 5000);
        assert_eq!(twice, 0, "a stroke never darkens over itself");
        assert_eq!(holes, 0);
    }

    #[test]
    fn a_u_turn_and_a_dot_fill_completely() {
        let mut pts: Vec<[f32; 2]> = (0..30).map(|i| [i as f32, 0.0]).collect();
        pts.extend((0..30).rev().map(|i| [i as f32, 4.0]));
        let (v, ix) = fill_one(chain(&pts, 6.0, Cap::Round), 0.25);
        assert_eq!(coverage(&v, &ix, &pts, 6.0, [-8.0, -8.0, 38.0, 12.0]).0, 0);
        assert_eq!(coverage(&v, &ix, &pts, 6.0, [-8.0, -8.0, 38.0, 12.0]).1, 0);
        let dot = vec![[5.0, 5.0], [5.0, 5.0]];
        let (v, ix) = fill_one(chain(&dot, 4.0, Cap::Round), 0.1);
        let (twice, holes, inside) = coverage(&v, &ix, &dot, 4.0, [0.0, 0.0, 10.0, 10.0]);
        assert!(inside > 100);
        assert_eq!((twice, holes), (0, 0));
    }

    #[test]
    fn colours_and_alpha_are_interpolated_per_vertex() {
        let mut g = chain(&[[0.0, 0.0], [10.0, 0.0], [20.0, 0.0]], 3.0, Cap::Round);
        g.segs[1].rgba = 0x1234_56FF;
        let (v, _) = fill_one(g, 0.1);
        let alphas: Vec<u32> = v.iter().map(|v| v.rgba & 0xFF).collect();
        assert!(
            alphas.iter().any(|&a| a < 0x60) && alphas.iter().any(|&a| a > 0xF0),
            "{alphas:?}"
        );
    }

    #[test]
    fn an_erase_area_fills_its_polygon() {
        let pts = [[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]];
        let segs = pts
            .windows(2)
            .map(|w| Seg {
                p0: w[0],
                p1: w[1],
                r0: 1.0,
                r1: 1.0,
                rgba: 0xFF,
            })
            .collect();
        let g = StrokeGeom {
            class: InkClass::Eraser,
            blend: Blend::DestinationOut,
            cap: Cap::Round,
            grain: 0.0,
            area: true,
            segs,
        };
        let run = fill(
            Run::pending(InkClass::Eraser, Blend::DestinationOut, vec![g]),
            0.25,
        );
        let area: f32 = run
            .indices
            .chunks(3)
            .map(|t| {
                let (a, b, c) = (
                    run.vertices[t[0] as usize].p0,
                    run.vertices[t[1] as usize].p0,
                    run.vertices[t[2] as usize].p0,
                );
                ((b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])).abs() / 2.0
            })
            .sum();
        assert!((area - 100.0).abs() < 0.01, "{area}");
    }

    #[test]
    fn a_stroke_too_large_for_one_mesh_is_split_and_indices_stay_in_range() {
        let pts: Vec<[f32; 2]> = (0..40_000)
            .map(|i| [(i as f32 * 0.37).sin() * 300.0, i as f32 * 0.5])
            .collect();
        let run = fill(
            Run::pending(
                InkClass::Translucent,
                Blend::Multiply,
                vec![chain(&pts, 7.5, Cap::Round)],
            ),
            0.05,
        );
        assert!(run.vertices.len() <= crate::ink::MAX_MESH_VERTICES);
        assert!(
            run.indices
                .iter()
                .all(|&i| (i as usize) < run.vertices.len())
        );
        assert!(!run.overflow.is_empty(), "the rest went into further runs");
    }

    // Tests beyond the brief's six.

    /// The fill of `g` at `tol`, every run of it (head and overflow) flattened into one list.
    fn fill_all(g: StrokeGeom, tol: f32) -> (Vec<InkVertex>, Vec<u16>, usize) {
        let class = g.class;
        let blend = g.blend;
        let mut run = fill(Run::pending(class, blend, vec![g]), tol);
        let overflow = std::mem::take(&mut run.overflow);
        let runs = overflow.len() + 1;
        assert!(overflow.is_empty(), "only small strokes here");
        (run.vertices, run.indices, runs)
    }

    /// A triangle's corners and its bounding box `[x0, y0, x1, y1]`.
    type Tri = ([f32; 2], [f32; 2], [f32; 2], [f32; 4]);

    /// Like `coverage`, at any grid step, skipping triangles whose box misses the cell, and with
    /// per-point radii: cells within `r_min − 0.75` of the chain must be covered, no cell may be
    /// covered twice.
    fn coverage_fast(
        v: &[InkVertex],
        ix: &[u16],
        pts: &[[f32; 2]],
        r_min: f32,
        step: f32,
    ) -> (usize, usize, usize) {
        let tris: Vec<Tri> = ix
            .chunks(3)
            .map(|t| {
                let (a, b, c) = (
                    v[t[0] as usize].p0,
                    v[t[1] as usize].p0,
                    v[t[2] as usize].p0,
                );
                let bb = [
                    a[0].min(b[0]).min(c[0]),
                    a[1].min(b[1]).min(c[1]),
                    a[0].max(b[0]).max(c[0]),
                    a[1].max(b[1]).max(c[1]),
                ];
                (a, b, c, bb)
            })
            .collect();
        let lo = pts
            .iter()
            .fold([f32::MAX; 2], |m, p| [m[0].min(p[0]), m[1].min(p[1])]);
        let hi = pts
            .iter()
            .fold([f32::MIN; 2], |m, p| [m[0].max(p[0]), m[1].max(p[1])]);
        let (mut twice, mut holes, mut inside) = (0, 0, 0);
        let mut y = lo[1] - r_min + step / 2.0;
        while y < hi[1] + r_min {
            let mut x = lo[0] - r_min + step / 2.0;
            while x < hi[0] + r_min {
                let hits = tris
                    .iter()
                    .filter(|(a, b, c, bb)| {
                        x >= bb[0]
                            && x <= bb[2]
                            && y >= bb[1]
                            && y <= bb[3]
                            && point_in_triangle([x, y], *a, *b, *c)
                    })
                    .count();
                let d = pts
                    .windows(2)
                    .map(|w| dist_to_segment([x, y], w[0], w[1]))
                    .fold(f32::MAX, f32::min);
                if hits > 1 {
                    twice += 1;
                }
                if d < r_min - 0.75 {
                    inside += 1;
                    if hits == 0 {
                        holes += 1;
                    }
                }
                x += step;
            }
            y += step;
        }
        (twice, holes, inside)
    }

    #[test]
    fn the_coverage_check_sees_double_cover_and_holes() {
        // Positive controls for the half-open triangle test the coverage checks rely on.
        let pts: Vec<[f32; 2]> = (0..20).map(|i| [i as f32, 0.0]).collect();
        let (v, ix) = fill_one(chain(&pts, 4.0, Cap::Round), 0.25);
        assert_eq!(coverage(&v, &ix, &pts, 4.0, [-6.0, -6.0, 26.0, 6.0]).0, 0);
        let mut doubled = ix.clone();
        doubled.extend_from_slice(&ix[..3]);
        assert!(coverage(&v, &ix, &pts, 4.0, [-6.0, -6.0, 26.0, 6.0]).0 == 0);
        assert!(
            coverage(&v, &doubled, &pts, 4.0, [-6.0, -6.0, 26.0, 6.0]).0 > 0,
            "a repeated triangle is double cover"
        );
        // Drop the largest triangle: it lies well inside the band that must be covered.
        let largest = ix
            .chunks(3)
            .enumerate()
            .max_by(|(_, s), (_, t)| area_of(&v, s).total_cmp(&area_of(&v, t)))
            .map(|(i, _)| i)
            .unwrap();
        let holed: Vec<u16> = ix
            .chunks(3)
            .enumerate()
            .filter(|(i, _)| *i != largest)
            .flat_map(|(_, t)| t.to_vec())
            .collect();
        assert!(
            coverage(&v, &holed, &pts, 4.0, [-6.0, -6.0, 26.0, 6.0]).1 > 0,
            "a missing triangle is a hole"
        );
        // A point on a shared edge counts once: two triangles sharing the diagonal of a square.
        let (a, b, c, d) = ([0.0, 0.0], [4.0, 0.0], [4.0, 4.0], [0.0, 4.0]);
        let on_diagonal = [2.0, 2.0];
        let n = [
            point_in_triangle(on_diagonal, a, b, c),
            point_in_triangle(on_diagonal, a, c, d),
        ];
        assert_eq!(n.iter().filter(|&&x| x).count(), 1, "{n:?}");
    }

    #[test]
    fn tolerances_outside_the_honoured_range_are_clamped() {
        assert_eq!(sane_tolerance(0.3), 0.3);
        assert_eq!(sane_tolerance(f32::NAN), DEFAULT_TOLERANCE);
        assert_eq!(sane_tolerance(-1.0), DEFAULT_TOLERANCE);
        assert_eq!(sane_tolerance(f32::INFINITY), DEFAULT_TOLERANCE);
        assert_eq!(sane_tolerance(1e-9), MIN_TOLERANCE);
        assert_eq!(sane_tolerance(100.0), MAX_TOLERANCE);
    }

    #[test]
    fn cap_segments_follow_the_tolerance_formula() {
        // ceil(π / acos(1 − 0.25 / 7.5)) = ceil(π / 0.258 71) = ceil(12.14) = 13.
        assert_eq!(cap_segments(7.5, 0.25), 13);
        // ceil(π / acos(0.975)) = ceil(π / 0.223 95) = ceil(14.03) = 15.
        assert_eq!(cap_segments(4.0, 0.1), 15);
        assert_eq!(
            cap_segments(0.25, 0.25),
            2,
            "acos(0) = π/2: the minimum of two"
        );
        assert_eq!(cap_segments(0.25, 4.0), 2, "tolerance wider than the pen");
        assert_eq!(cap_segments(1000.0, MIN_TOLERANCE), MAX_ARC_SEGMENTS);
    }

    #[test]
    fn the_turn_needing_a_disc_is_30_degrees_or_the_tolerance_angle() {
        // r = 20, tol = 0.25: cos θ = 2·(1 − 0.25/20)² − 1 = 0.950 312 5 (θ ≈ 18.2°).
        assert!((turn_cos(20.0, 0.25) - 0.950_312_5).abs() < 1e-6);
        // r = 7.5: 2·(1 − 1/30)² − 1 = 0.868 888 9 (θ ≈ 29.7°), just under 30°.
        assert!((turn_cos(7.5, 0.25) - 0.868_888_9).abs() < 1e-6);
        // r = 1: the tolerance angle is wider than 30°, so 30° applies.
        assert_eq!(turn_cos(1.0, 0.25), COS_30);
    }

    #[test]
    fn deviation_is_the_larger_of_distance_and_radius_change() {
        let node = |x: f32, y: f32, r: f32| Node {
            p: [x, y],
            r,
            rgba: 0,
        };
        let (a, b) = (node(0.0, 0.0, 1.0), node(10.0, 0.0, 3.0));
        // At t = 0.4 the radius interpolates to 1.8: distance 2 wins over |1.5 − 1.8|.
        assert!((deviation(&node(4.0, 2.0, 1.5), &a, &b) - 2.0).abs() < 1e-6);
        // Distance 0.1, radius 3 against 1.8: the radius change wins.
        assert!((deviation(&node(4.0, 0.1, 3.0), &a, &b) - 1.2).abs() < 1e-6);
        // Past the end the distance is to the end point.
        assert!((deviation(&node(12.0, 0.0, 3.0), &a, &b) - 2.0).abs() < 1e-6);
        // A degenerate chord measures from its start.
        assert!((deviation(&node(3.0, 4.0, 1.0), &a, &a) - 5.0).abs() < 1e-6);
    }

    fn kept_indices(nodes: &[Node], tol: f32) -> Vec<usize> {
        let (mut keep, mut stack) = (Vec::new(), Vec::new());
        simplify(nodes, tol, &mut keep, &mut stack);
        keep.iter()
            .enumerate()
            .filter(|(_, k)| **k)
            .map(|(i, _)| i)
            .collect()
    }

    #[test]
    fn simplification_keeps_corners_and_radius_changes_only() {
        let node = |x: f32, y: f32, r: f32| Node {
            p: [x, y],
            r,
            rgba: 0,
        };
        // An L with a 0.2 wiggle (under the 0.25 tolerance): only the ends and the corner stay.
        let l = [
            node(0.0, 0.0, 1.0),
            node(1.0, 0.2, 1.0),
            node(2.0, 0.0, 1.0),
            node(3.0, 0.0, 1.0),
            node(3.0, 1.0, 1.0),
            node(3.0, 2.0, 1.0),
            node(3.0, 3.0, 1.0),
        ];
        assert_eq!(kept_indices(&l, 0.25), vec![0, 3, 6]);
        // A straight line whose radius bumps by 0.2 (dropped) and by 0.5 (kept); then 1.0 at index 3
        // sits 0.375 under the 1.0 → 1.5 interpolation (kept), 1.0 at index 5 exactly 0.25 under
        // 1.5 → 1.0 (dropped: only more than the tolerance keeps a point).
        let r = [1.0, 1.0, 1.2, 1.0, 1.5, 1.0, 1.0].map(Some);
        let line: Vec<Node> = r
            .iter()
            .enumerate()
            .map(|(i, r)| node(i as f32, 0.0, r.unwrap()))
            .collect();
        assert_eq!(kept_indices(&line, 0.25), vec![0, 3, 4, 6]);
        // 3,000 collinear points: only the ends of each 1,024-point window.
        let long: Vec<Node> = (0..3000).map(|i| node(i as f32, 0.0, 1.0)).collect();
        assert_eq!(kept_indices(&long, 0.25), vec![0, 1024, 2048, 2999]);
    }

    /// The signed areas (`x × y` sense) of every subpath of `path`.
    fn subpath_areas(path: &Path) -> Vec<f32> {
        use lyon_tessellation::path::Event;
        let mut areas = Vec::new();
        let mut pts: Vec<[f32; 2]> = Vec::new();
        for e in path.iter() {
            match e {
                Event::Begin { at } => pts = vec![[at.x, at.y]],
                Event::Line { to, .. } => pts.push([to.x, to.y]),
                Event::End { .. } => {
                    let n = pts.len();
                    areas.push(
                        (0..n)
                            .map(|i| {
                                let (a, b) = (pts[i], pts[(i + 1) % n]);
                                a[0] * b[1] - b[0] * a[1]
                            })
                            .sum::<f32>()
                            / 2.0,
                    );
                }
                _ => panic!("outlines are straight lines only"),
            }
        }
        areas
    }

    #[test]
    fn discs_turn_the_same_way_as_the_outline_and_lie_on_their_circle() {
        let pts: Vec<[f32; 2]> = (0..40)
            .map(|i| [i as f32 * 1.5, if (i / 4) % 2 == 0 { 0.0 } else { 6.0 }])
            .collect();
        let mut w = Work::new(0.25);
        assert!(w.load(&chain(&pts, 7.5, Cap::Round)));
        simplify(&w.nodes, w.tol, &mut w.keep, &mut w.stack);
        w.kept = w
            .nodes
            .iter()
            .zip(&w.keep)
            .filter(|(_, k)| **k)
            .map(|(n, _)| *n)
            .collect();
        assert!(w.directions());
        w.offsets();
        assert!(
            w.discs.iter().filter(|&&d| d).count() >= 5,
            "a zigzag gets discs: {:?}",
            w.discs
        );
        let m = w.kept.len() - 1;
        let areas = subpath_areas(&w.outline_path(0, m, End::Round, End::Round));
        assert_eq!(areas.len(), 1 + w.discs.iter().filter(|&&d| d).count());
        assert!(
            areas.iter().all(|&a| a < 0.0),
            "every subpath clockwise in the x × y sense: {areas:?}"
        );
        // A disc's points are on its circle (an inscribed polygon), even in number.
        let ring = arc([3.0, 4.0], 7.5, [0.0, 1.0], 2.0 * PI, 0.25, true);
        assert_eq!((ring.len() + 1) % 2, 0);
        assert!(
            ring.iter()
                .all(|p| ((p[0] - 3.0).hypot(p[1] - 4.0) - 7.5).abs() < 1e-3)
        );
    }

    #[test]
    fn a_square_cap_extends_by_the_radius_and_a_round_cap_reaches_it() {
        let pts = [[0.0, 10.0], [50.0, 10.0]];
        let (v, ..) = fill_all(chain(&pts, 7.5, Cap::Square), 0.25);
        let xs = v.iter().fold([f32::MAX, f32::MIN], |m, v| {
            [m[0].min(v.p0[0]), m[1].max(v.p0[0])]
        });
        let ys = v.iter().fold([f32::MAX, f32::MIN], |m, v| {
            [m[0].min(v.p0[1]), m[1].max(v.p0[1])]
        });
        assert_eq!((xs, ys), ([-7.5, 57.5], [2.5, 17.5]));
        let (v, ..) = fill_all(chain(&pts, 7.5, Cap::Round), 0.25);
        let reach = v.iter().map(|v| v.p0[0]).fold(f32::MIN, f32::max);
        // 13 segments (odd): the furthest vertices sit at most the tolerance short of 50 + 7.5.
        assert!((57.25..=57.5).contains(&reach), "{reach}");
        assert!(
            v.iter()
                .all(|v| v.rgba == 0x1234_564D && v.corner == CORNER_FILL)
        );
    }

    #[test]
    fn pieces_split_at_a_point_share_their_edge() {
        // A gentle arc (no discs): split at its middle point the two halves meet exactly.
        let pts: Vec<[f32; 2]> = (0..41)
            .map(|i| {
                let a = i as f32 * 0.02;
                [80.0 * a.sin(), 80.0 * (1.0 - a.cos())]
            })
            .collect();
        let mut w = Work::new(0.25);
        assert!(w.load(&chain(&pts, 5.0, Cap::Round)));
        simplify(&w.nodes, w.tol, &mut w.keep, &mut w.stack);
        w.kept = w
            .nodes
            .iter()
            .zip(&w.keep)
            .filter(|(_, k)| **k)
            .map(|(n, _)| *n)
            .collect();
        assert!(w.directions());
        w.offsets();
        let m = w.kept.len() - 1;
        assert!(
            m >= 4 && !w.discs.contains(&true),
            "kept {m}, discs {:?}",
            w.discs
        );
        let mid = m / 2;
        let base = Run::pending(InkClass::Translucent, Blend::Multiply, Vec::new());
        let mut out = Out {
            head: base,
            tail: Vec::new(),
        };
        for (lo, hi, s, e) in [
            (0, mid, End::Round, End::Butt),
            (mid, m, End::Butt, End::Round),
        ] {
            let path = w.outline_path(lo, hi, s, e);
            assert!(matches!(w.tessellate(&path, CORNER_FILL), Outcome::Done));
            assert!(out.append(&w.sink));
        }
        let kept: Vec<[f32; 2]> = w.kept.iter().map(|n| n.p).collect();
        let (twice, holes, inside) =
            coverage_fast(&out.head.vertices, &out.head.indices, &kept, 5.0, 0.25);
        assert!(inside > 1000);
        assert_eq!(
            (twice, holes),
            (0, 0),
            "the halves neither overlap nor leave a gap"
        );
    }

    #[test]
    fn hostile_strokes_are_left_out_or_bounded() {
        // Beyond the drawable range: nothing, and no lyon call.
        let far = [[0.0, 0.0], [2.0e6, 0.0]];
        let (v, ix, _) = fill_all(chain(&far, 5.0, Cap::Round), 0.25);
        assert!(v.is_empty() && ix.is_empty());
        // Coincident points with different radii, a NaN tolerance: drawn, valid.
        let mut g = chain(
            &[[0.0, 0.0], [0.0, 0.0], [0.0, 0.0], [10.0, 0.0]],
            2.0,
            Cap::Round,
        );
        g.segs[0].r1 = 4.0;
        g.segs[1].r0 = 4.0;
        let (v, ix, _) = fill_all(g, f32::NAN);
        assert!(!v.is_empty() && ix.iter().all(|&i| (i as usize) < v.len()));
        assert!(v.iter().all(|v| v.p0.iter().all(|c| c.is_finite())));
        // A stroke with no segments draws nothing.
        let (v, ..) = fill_all(chain(&[], 2.0, Cap::Round), 0.25);
        assert!(v.is_empty());
    }

    fn area_of(v: &[InkVertex], ix: &[u16]) -> f32 {
        ix.chunks(3)
            .map(|t| {
                let (a, b, c) = (
                    v[t[0] as usize].p0,
                    v[t[1] as usize].p0,
                    v[t[2] as usize].p0,
                );
                ((b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])).abs() / 2.0
            })
            .sum()
    }

    fn area_geom(pts: &[[f32; 2]]) -> StrokeGeom {
        let segs = pts
            .windows(2)
            .map(|w| Seg {
                p0: w[0],
                p1: w[1],
                r0: 0.0,
                r1: 0.0,
                rgba: 0xFFFF_FFFF,
            })
            .collect();
        StrokeGeom {
            class: InkClass::Eraser,
            blend: Blend::DestinationOut,
            cap: Cap::Round,
            grain: 0.0,
            area: true,
            segs,
        }
    }

    #[test]
    fn an_erase_area_that_crosses_itself_fills_both_lobes() {
        let (v, ix, _) = fill_all(
            area_geom(&[[0.0, 0.0], [10.0, 10.0], [10.0, 0.0], [0.0, 10.0]]),
            0.25,
        );
        assert!(
            (area_of(&v, &ix) - 50.0).abs() < 0.01,
            "{}",
            area_of(&v, &ix)
        );
        assert!(
            v.iter()
                .all(|v| v.rgba == 0xFFFF_FFFF && v.corner & 0xFF == CORNER_FILL)
        );
    }

    #[test]
    fn an_erase_area_too_complex_for_one_mesh_is_left_out() {
        let ring = |n: usize| -> Vec<[f32; 2]> {
            (0..n)
                .map(|i| {
                    let a = i as f32 * std::f32::consts::TAU / n as f32;
                    [1000.0 * a.cos(), 1000.0 * a.sin()]
                })
                .collect()
        };
        // Positive control: 30,000 corners fit one mesh and fill the disc.
        let (v, ix, _) = fill_all(area_geom(&ring(30_000)), 0.25);
        assert!(v.len() >= 30_000 && v.len() <= MAX_MESH_VERTICES);
        assert!((area_of(&v, &ix) / (PI * 1.0e6) - 1.0).abs() < 1e-3);
        // 70,000 corners cannot: left out, nothing half-drawn.
        let (v, ix, _) = fill_all(area_geom(&ring(70_000)), 0.25);
        assert!(v.is_empty() && ix.is_empty());
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig { cases: 48, ..proptest::prelude::ProptestConfig::default() })]

        /// Random walks with sharp turns, back-tracking and tapering radii: the fill never covers a
        /// cell twice, leaves no hole within `r_min − 0.75` of the centreline (the brief's margin,
        /// three tolerances), never reaches further than `r_max` (plus rounding) from it, and is a
        /// valid mesh.
        #[test]
        fn random_strokes_fill_without_holes_overlap_or_overreach(
            steps in proptest::collection::vec((-4.0f32..4.0, -4.0f32..4.0), 1..16),
            r0 in 1.0f32..7.0,
            taper in 0.0f32..2.0,
            square in proptest::prelude::any::<bool>(),
            tol in 0.05f32..0.25,
        ) {
            let mut pts = vec![[0.0f32, 0.0]];
            for (dx, dy) in &steps {
                let [x, y] = *pts.last().unwrap();
                pts.push([x + dx, y + dy]);
            }
            let n = pts.len();
            let radius = |i: usize| r0 + taper * i as f32 / n as f32;
            let segs = pts.windows(2).enumerate().map(|(i, w)| Seg { p0: w[0], p1: w[1], r0: radius(i), r1: radius(i + 1), rgba: 0x1234_564D }).collect();
            let cap = if square { Cap::Square } else { Cap::Round };
            let g = StrokeGeom { class: InkClass::Translucent, blend: Blend::Multiply, cap, grain: 0.5, area: false, segs };
            let (v, ix, _) = fill_all(g, tol);
            proptest::prop_assert!(!v.is_empty() && ix.len() % 3 == 0);
            proptest::prop_assert!(ix.iter().all(|&i| (i as usize) < v.len()));
            let (twice, holes, _) = coverage_fast(&v, &ix, &pts, r0, 0.25);
            proptest::prop_assert_eq!((twice, holes), (0, 0));
            // A square cap reaches r·√2 diagonally from the end point.
            let reach = (r0 + taper) * if square { std::f32::consts::SQRT_2 } else { 1.0 } + 0.01;
            for vert in &v {
                let d = pts.windows(2).map(|w| dist_to_segment(vert.p0, w[0], w[1])).fold(f32::MAX, f32::min);
                proptest::prop_assert!(d <= reach, "vertex {:?} at {} > {}", vert.p0, d, reach);
            }
        }
    }
}
