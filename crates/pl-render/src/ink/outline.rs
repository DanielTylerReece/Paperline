// SPDX-License-Identifier: AGPL-3.0-or-later
//! Translucent and erase-area strokes as filled outlines (spec §8.4, research note R3 §4.3): one
//! polygon per stroke, filled with lyon under the nonzero rule, so a stroke never darkens where it
//! crosses itself. Task C6.
//!
//! lyon_tessellation 1.0.23 has no variable-width stroke-to-fill offsetter (its stroker's
//! `variable_line_width` self-overlaps), so the outline is built here: the centreline is simplified
//! (radius-aware Douglas–Peucker), offset by each point's radius on both sides, closed by caps, and
//! a disc is added wherever the inner side folds, so the fold's cancelled winding never leaves a
//! hole.
//!
//! A stroke is filled by one lyon call whenever its outline has at most [`MAX_PATH_ENDPOINTS`]
//! endpoints (counted before the path is built). lyon's triangles are then cut into meshes of at
//! most [`MAX_MESH_VERTICES`] vertices, duplicating shared vertices: one nonzero triangulation never
//! overlaps itself however it is cut, so the stroke still never darkens over itself (spec §8.4).
//! Only a stroke past that bound, or one whose fill passes [`MAX_FILL_VERTICES`], is split before
//! lyon, at the point without a disc nearest the middle, so the pieces share one flat edge. Every
//! byte a fill uses (the queued segment lists, the working lists, lyon's estimated memory, the
//! fill's output) counts against the page budget.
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
    GeometryBuilderError, Orientation, VertexId,
};

use crate::ink::builder::{
    Budget, Run, charge, grow, grow_bbox, queued_bytes, refund, release, truncated,
};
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

/// Most path endpoints one lyon call is given: 16,384, so lyon's own memory for one call stays
/// within 8 MiB, a third of `PAGE_INK_BUDGET`. Measured with lyon_tessellation 1.0.23
/// (release, peak heap of `tessellate_path` without its output): 86 B per endpoint for a convex
/// polygon, 112 for a scribble, 357 for a long horizontal outline (every edge active in the sweep
/// at once) and 377 for overlapping discs that produce twice as many vertices as endpoints: event
/// 16 + edge data 32 + sort key 16 per edge, active edges 32, monotone spans, and the attributed
/// path (24 + 1 per endpoint). On self-crossing outlines lyon also queues pending intersection
/// events (event 16 + edge data 32, about two per active edge) before it emits their vertices.
/// Charged as [`LYON_BYTES_PER_ENDPOINT`] before every call.
pub(crate) const MAX_PATH_ENDPOINTS: usize = 1 << 14;
/// lyon's memory per path endpoint, charged against the page budget before a call: the largest
/// measured, 377 B, plus about 2 × 48 B of pending intersection events, rounded up.
const LYON_BYTES_PER_ENDPOINT: u64 = 512;
/// lyon's memory per output vertex past twice the endpoints (the 512 B per endpoint
/// already covers fills with up to twice as many vertices; each further intersection splits edges
/// into new events).
const LYON_BYTES_PER_EXTRA_VERTEX: u64 = 128;
/// Most vertices one lyon call may produce: 131,072 (two meshes). A call that would produce more
/// stops and the piece is split before lyon instead (a pathological, self-crossing stroke).
pub(crate) const MAX_FILL_VERTICES: usize = 1 << 17;
/// Bytes per input point of a stroke's working lists: nodes 16, kept nodes 16, directions 12,
/// normals 8, the keep and disc flags.
const WORK_BYTES_PER_POINT: u64 = 56;
/// Bytes per output vertex of the map from lyon's vertex ids to mesh-local ones.
const REMAP_BYTES_PER_VERTEX: u64 = 8;

/// The per-call bounds of a fill.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Limits {
    /// Most vertices one mesh holds.
    pub(crate) mesh_vertices: usize,
    /// Most path endpoints one lyon call is given.
    pub(crate) path_endpoints: usize,
    /// Most vertices one lyon call may produce.
    pub(crate) fill_vertices: usize,
    /// Fill again with the horizontal sweep when lyon's fill was not exact (tests switch it off
    /// to see lyon's own output).
    pub(crate) refill: bool,
}

impl Limits {
    /// The product's bounds.
    pub(crate) const DEFAULT: Limits = Limits {
        mesh_vertices: MAX_MESH_VERTICES,
        path_endpoints: MAX_PATH_ENDPOINTS,
        fill_vertices: MAX_FILL_VERTICES,
        refill: true,
    };
}

/// Tessellates the queued strokes of `run` (`run.pending`) at `tolerance` page units: each stroke
/// (or erase area) becomes one fill, cut into meshes of at most [`MAX_MESH_VERTICES`] vertices
/// appended to `run` and then to further runs in `run.overflow`, in order. Strokes that the budget
/// cannot hold are left out (the budget records it), and every queued stroke's segment list is
/// given back to the budget.
pub(crate) fn fill(run: Run, tolerance: f32) -> Run {
    fill_with(run, tolerance, Limits::DEFAULT)
}

/// [`fill`] with explicit bounds (tests use small ones).
pub(crate) fn fill_with(mut run: Run, tolerance: f32, limits: Limits) -> Run {
    let tol = sane_tolerance(tolerance);
    let pending = std::mem::take(&mut run.pending);
    let budget = run.budget.clone();
    let mut out = Out {
        head: run,
        tail: Vec::new(),
        limit: limits.mesh_vertices.clamp(3, MAX_MESH_VERTICES),
    };
    let mut work = Work::new(tol, limits, budget.clone());
    let mut go = true;
    for g in pending {
        if go && !truncated(&budget) {
            go = if g.area {
                work.area(&g, &mut out)
            } else {
                work.stroke(&g, &mut out)
            };
        }
        // Charged when it was queued (`MeshBuilder::push_outline`): drawn or left out, it goes.
        let bytes = queued_bytes(&g);
        drop(g);
        refund(&budget, bytes);
    }
    work.release();
    let Out { mut head, tail, .. } = out;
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
    /// Straight across: where a stroke too large for one lyon call was split.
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

/// The runs a fill writes: `head` first, then each of `tail`; each holds at most `limit` vertices.
struct Out {
    head: Run,
    tail: Vec<Run>,
    limit: usize,
}

impl Out {
    fn current(&mut self) -> &mut Run {
        match self.tail.last_mut() {
            Some(run) => run,
            None => &mut self.head,
        }
    }

    /// Opens the next run.
    fn open(&mut self) {
        let next = Run::new(self.head.class, self.head.blend, &self.head.budget);
        self.tail.push(next);
    }

    /// Grows the current run's box by `lo..hi`.
    fn close_box(&mut self, lo: [f32; 2], hi: [f32; 2]) {
        grow_bbox(&mut self.current().bbox, lo, hi);
    }

    /// True when the fill fits one mesh (`limit` vertices), so no triangle has to be cut.
    fn fits(&self, sink: &Sink) -> bool {
        sink.vertices.len() <= self.limit
    }

    /// Appends one whole fill. A fill that fits one mesh goes into the current run, or into a new
    /// one when the current run cannot take it (fast path, [`Out::append_whole`]). A larger fill
    /// has its triangles cut into runs of at most `limit` vertices: a triangle goes to the current
    /// run while its new vertices fit, else a new run starts, and a vertex shared across runs is
    /// copied into each; `remap` (lyon id → (run generation, local id)) then has room for every
    /// vertex (the caller charged it). A fill is kept whole or not at all: when the budget refuses,
    /// what it appended is taken back and false returned.
    fn append(&mut self, sink: &Sink, remap: &mut Vec<(u32, u16)>) -> bool {
        if sink.vertices.is_empty() {
            return true;
        }
        if self.fits(sink) {
            let limit = self.limit;
            let used = self.current().vertices.len();
            if used > 0 && used + sink.vertices.len() > limit {
                self.open();
            }
            return self.append_whole(sink);
        }
        let tail = self.tail.len();
        let current = self.current();
        let mark = (current.vertices.len(), current.indices.len(), current.bbox);
        if self.place(sink, remap) {
            return true;
        }
        for run in self.tail.drain(tail..) {
            release(&run.budget, run.vertices);
            release(&run.budget, run.indices);
        }
        let run = self.current();
        run.vertices.truncate(mark.0);
        run.indices.truncate(mark.1);
        run.bbox = mark.2;
        false
    }

    /// [`Out::append`] for a fill that fits the current run: lyon's vertices in lyon's order and its
    /// ids shifted by the run's vertex count. Nothing is appended when the budget refuses.
    fn append_whole(&mut self, sink: &Sink) -> bool {
        let limit = self.limit;
        let run = self.current();
        let base = run.vertices.len();
        let n = sink.vertices.len();
        if !grow(&run.budget, &mut run.vertices, n, limit)
            || !grow(
                &run.budget,
                &mut run.indices,
                sink.indices.len(),
                usize::MAX,
            )
        {
            return false;
        }
        let mark = run.indices.len();
        for &id in &sink.indices {
            // lyon's ids are below `n`, and `base + n <= limit <= 65,535`: never refused.
            let local = Some(id as usize)
                .filter(|&id| id < n)
                .and_then(|id| u16::try_from(base + id).ok());
            let Some(local) = local else {
                run.indices.truncate(mark);
                return false;
            };
            run.indices.push(local);
        }
        let (mut lo, mut hi) = ([f32::INFINITY; 2], [f32::NEG_INFINITY; 2]);
        for v in &sink.vertices {
            lo = [lo[0].min(v.p0[0]), lo[1].min(v.p0[1])];
            hi = [hi[0].max(v.p0[0]), hi[1].max(v.p0[1])];
        }
        run.vertices.extend_from_slice(&sink.vertices);
        grow_bbox(&mut run.bbox, lo, hi);
        true
    }

    /// The work of [`Out::append`], without the rollback.
    fn place(&mut self, sink: &Sink, remap: &mut Vec<(u32, u16)>) -> bool {
        remap.clear();
        remap.resize(sink.vertices.len(), (u32::MAX, 0));
        let mut generation = 0_u32;
        let (mut lo, mut hi) = ([f32::INFINITY; 2], [f32::NEG_INFINITY; 2]);
        let mut ok = true;
        'triangles: for &[a, b, c] in sink.indices.as_chunks::<3>().0 {
            let ids = [a, b, c];
            let fresh = ids
                .iter()
                .enumerate()
                .filter(|&(k, id)| {
                    !ids.iter().take(k).any(|other| other == id)
                        && remap
                            .get(*id as usize)
                            .is_some_and(|slot| slot.0 != generation)
                })
                .count();
            if self.current().vertices.len() + fresh > self.limit {
                self.close_box(lo, hi);
                (lo, hi) = ([f32::INFINITY; 2], [f32::NEG_INFINITY; 2]);
                self.open();
                generation += 1;
            }
            let limit = self.limit;
            let run = self.current();
            let mut local = [0_u16; 3];
            for (k, id) in ids.iter().enumerate() {
                let (Some(slot), Some(v)) =
                    (remap.get_mut(*id as usize), sink.vertices.get(*id as usize))
                else {
                    continue 'triangles;
                };
                if slot.0 != generation {
                    let Ok(at) = u16::try_from(run.vertices.len()) else {
                        continue 'triangles;
                    };
                    if !grow(&run.budget, &mut run.vertices, 1, limit) {
                        ok = false;
                        break 'triangles;
                    }
                    run.vertices.push(*v);
                    lo = [lo[0].min(v.p0[0]), lo[1].min(v.p0[1])];
                    hi = [hi[0].max(v.p0[0]), hi[1].max(v.p0[1])];
                    *slot = (generation, at);
                }
                if let Some(l) = local.get_mut(k) {
                    *l = slot.1;
                }
            }
            if !grow(&run.budget, &mut run.indices, 3, usize::MAX) {
                ok = false;
                break;
            }
            run.indices.extend_from_slice(&local);
        }
        self.close_box(lo, hi);
        ok
    }
}

/// Why a [`Sink`] stopped a lyon call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Refusal {
    /// The fill passed the call's vertex bound: split the piece and retry.
    TooLarge,
    /// The page budget could not hold more: stop.
    Budget,
}

/// lyon's output for one fill, with `u32` ids: at most `cap` vertices, its triangles and its
/// bounds. Its lists' capacity (and lyon's estimated memory for the vertices past twice the
/// endpoints) is charged against the budget as they grow; the charge is kept until the fill ends.
struct Sink {
    vertices: Vec<InkVertex>,
    indices: Vec<u32>,
    corner: u32,
    budget: Budget,
    held: u64,
    cap: usize,
    endpoints: usize,
    refused: Option<Refusal>,
}

impl Sink {
    fn reset(&mut self, corner: u32, endpoints: usize) {
        self.vertices.clear();
        self.indices.clear();
        self.corner = corner;
        self.endpoints = endpoints;
        self.refused = None;
    }

    /// Takes `bytes` more for this sink.
    fn take(&mut self, bytes: u64) -> bool {
        let ok = charge(&self.budget, bytes);
        if ok {
            self.held += bytes;
        }
        ok
    }

    /// Room for one more vertex: doubles the list (charged, with lyon's estimated memory for
    /// slots past twice the endpoints), within `cap`.
    fn room_for_vertex(&mut self) -> bool {
        let (len, cap) = (self.vertices.len(), self.vertices.capacity());
        if len < cap {
            return true;
        }
        let target = cap.saturating_mul(2).max(1024).min(self.cap);
        if target <= len {
            return false;
        }
        let free = self.endpoints.saturating_mul(2).max(cap);
        let extra = target.saturating_sub(free) as u64;
        let bytes = (target - cap) as u64 * std::mem::size_of::<InkVertex>() as u64
            + extra * LYON_BYTES_PER_EXTRA_VERTEX;
        if !self.take(bytes) {
            return false;
        }
        if self.vertices.try_reserve_exact(target - len).is_err() {
            return false;
        }
        true
    }
}

impl GeometryBuilder for Sink {
    fn add_triangle(&mut self, a: VertexId, b: VertexId, c: VertexId) {
        if self.refused.is_some() {
            return;
        }
        let (len, cap) = (self.indices.len(), self.indices.capacity());
        if len + 3 > cap {
            let target = cap.saturating_mul(2).max(len + 3).max(4096);
            let bytes = (target - cap) as u64 * 4;
            if !self.take(bytes) || self.indices.try_reserve_exact(target - len).is_err() {
                self.refused = Some(Refusal::Budget);
                return;
            }
        }
        self.indices.extend_from_slice(&[a.0, b.0, c.0]);
    }

    fn abort_geometry(&mut self) {
        self.vertices.clear();
        self.indices.clear();
    }
}

impl FillGeometryBuilder for Sink {
    fn add_fill_vertex(&mut self, mut v: FillVertex) -> Result<VertexId, GeometryBuilderError> {
        if self.refused.is_some() {
            return Err(GeometryBuilderError::TooManyVertices);
        }
        let id = self.vertices.len();
        if id >= self.cap {
            self.refused = Some(Refusal::TooLarge);
            return Err(GeometryBuilderError::TooManyVertices);
        }
        if !self.room_for_vertex() {
            self.refused = Some(Refusal::Budget);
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
        Ok(VertexId::from_usize(id))
    }
}

/// How one lyon call ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    /// The whole fill is in the sink.
    Done,
    /// The fill passed the call's vertex bound.
    TooLarge,
    /// The budget is exhausted: stop drawing.
    Budget,
    /// lyon could not tessellate the path: this piece is left out.
    Failed,
}

/// What lyon reported about a fill: its error recoveries, and its largest move of a vertex onto
/// an edge as a fraction of its snap radius (half its tolerance; observed, never a trigger).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Exactness {
    recoveries: u32,
    snap: f32,
}

impl Exactness {
    /// No error recovery. A vertex moved onto an edge is lyon's designed tolerance (within half
    /// the tolerance of the edge, so whatever it covers twice or leaves out lies that close to the
    /// edge), and it is not a sign of trouble here: since fold discs are circumscribed and start a
    /// quarter step past the normal, every outline offset point lies about a quarter tolerance
    /// inside a disc's edge, and lyon snaps it there in nearly every fill (G20 round 4).
    fn exact(self) -> bool {
        self.recoveries == 0
    }
}

/// One fill call's tessellator, reusable lists and what they hold of the budget.
struct Work {
    tol: f32,
    limits: Limits,
    budget: Budget,
    options: FillOptions,
    tess: FillTessellator,
    sink: Sink,
    /// Pieces of the current stroke that were not exact in either sweep (logged once per stroke).
    inexact: u32,
    /// Budget held for the working lists, lyon and the id map (high-water marks).
    held_work: u64,
    held_lyon: u64,
    held_remap: u64,
    nodes: Vec<Node>,
    keep: Vec<bool>,
    stack: Vec<(usize, usize)>,
    kept: Vec<Node>,
    dirs: Vec<Option<[f32; 2]>>,
    normals: Vec<[f32; 2]>,
    discs: Vec<bool>,
    remap: Vec<(u32, u16)>,
}

impl Work {
    fn new(tol: f32, limits: Limits, budget: Budget) -> Work {
        Work {
            tol,
            limits,
            budget: budget.clone(),
            options: FillOptions::tolerance(tol).with_fill_rule(FillRule::NonZero),
            tess: FillTessellator::new(),
            sink: Sink {
                vertices: Vec::new(),
                indices: Vec::new(),
                corner: 0,
                budget,
                held: 0,
                cap: limits.fill_vertices,
                endpoints: 0,
                refused: None,
            },
            inexact: 0,
            held_work: 0,
            held_lyon: 0,
            held_remap: 0,
            nodes: Vec::new(),
            keep: Vec::new(),
            stack: Vec::new(),
            kept: Vec::new(),
            dirs: Vec::new(),
            normals: Vec::new(),
            discs: Vec::new(),
            remap: Vec::new(),
        }
    }

    /// Raises a high-water mark `held` to `bytes`, charging the difference. False (and the ink
    /// marked truncated) when the budget refuses.
    fn hold(budget: &Budget, held: &mut u64, bytes: u64) -> bool {
        if bytes <= *held {
            return true;
        }
        if !charge(budget, bytes - *held) {
            return false;
        }
        *held = bytes;
        true
    }

    /// Gives every charge back (the fill is over and its lists are freed).
    fn release(self) {
        let total = self.held_work + self.held_lyon + self.held_remap + self.sink.held;
        refund(&self.budget, total);
    }

    /// Fills `path` (`endpoints` endpoints, already charged) into the sink. lyon_tessellation
    /// 1.0.23's recovery from an active edge found out of order keeps the spans by position and
    /// pops the last one instead of the one that vanished, so its fill can overlap itself and drop
    /// whole spans (G20 round 4; the vendored lyon counts recoveries). That depends on the order
    /// of the sweep, so a fill that recovered is made again with the horizontal sweep. If that one
    /// recovers too it is kept (two fills at most), counted, and logged once for the stroke.
    fn tessellate(&mut self, path: &Path, corner: u32, endpoints: usize) -> Outcome {
        #[cfg(test)]
        calls::record(
            path.iter()
                .filter(|e| !matches!(e, lyon_tessellation::path::Event::End { .. }))
                .count(),
        );
        let vertical = self.options;
        let outcome = self.fill_once(path, corner, endpoints, &vertical);
        if outcome != Outcome::Done || !self.limits.refill {
            return outcome;
        }
        let first = self.exactness(&vertical);
        #[cfg(test)]
        sweeps::record(sweeps::Sweep::Vertical, first);
        #[cfg(test)]
        let forced = sweeps::forced();
        #[cfg(not(test))]
        let forced = false;
        if first.exact() && !forced {
            return outcome;
        }
        let horizontal = vertical.with_sweep_orientation(Orientation::Horizontal);
        let outcome = self.fill_once(path, corner, endpoints, &horizontal);
        if outcome == Outcome::Done {
            let second = self.exactness(&horizontal);
            #[cfg(test)]
            sweeps::record(sweeps::Sweep::Horizontal, second);
            if !second.exact() {
                self.inexact = self.inexact.saturating_add(1);
            }
        }
        outcome
    }

    /// How exact lyon's last fill was, made with `options`.
    fn exactness(&self, options: &FillOptions) -> Exactness {
        Exactness {
            recoveries: self.tess.recoveries(),
            snap: self.tess.largest_snap() / (options.tolerance * 0.5),
        }
    }

    /// One lyon call: `path` into the sink with `options`.
    fn fill_once(
        &mut self,
        path: &Path,
        corner: u32,
        endpoints: usize,
        options: &FillOptions,
    ) -> Outcome {
        self.sink.reset(corner, endpoints);
        let options = *options;
        let (tess, sink) = (&mut self.tess, &mut self.sink);
        let result = catch_unwind(AssertUnwindSafe(|| {
            tess.tessellate_path(path, &options, sink)
        }));
        match (result, self.sink.refused) {
            (_, Some(Refusal::TooLarge)) => Outcome::TooLarge,
            (_, Some(Refusal::Budget)) => Outcome::Budget,
            (Ok(Ok(())), None) => Outcome::Done,
            (Ok(Err(_)), None) => Outcome::Failed,
            (Err(_), None) => {
                // Defence in depth: the inputs are finite and bounded, so lyon should never
                // panic. Start from a fresh tessellator; the piece is left out.
                tracing::warn!("outline tessellation panicked; the stroke is not drawn");
                self.tess = FillTessellator::new();
                self.sink.reset(corner, endpoints);
                Outcome::Failed
            }
        }
    }

    /// Charges lyon's memory for a call of `endpoints` endpoints (high-water).
    fn hold_lyon(&mut self, endpoints: usize) -> bool {
        let bytes = endpoints as u64 * LYON_BYTES_PER_ENDPOINT;
        Work::hold(&self.budget, &mut self.held_lyon, bytes)
    }

    /// Moves the sink's fill into `out`, charging the id map first when the fill has to be cut
    /// (a fill that fits one mesh needs none). False when the budget refuses.
    fn emit(&mut self, out: &mut Out) -> bool {
        let bytes = self.sink.vertices.len() as u64 * REMAP_BYTES_PER_VERTEX;
        (out.fits(&self.sink) || Work::hold(&self.budget, &mut self.held_remap, bytes))
            && out.append(&self.sink, &mut self.remap)
    }

    /// An erase area: one closed polygon through its points, filled nonzero. One with more points
    /// than a call takes is thinned before its path is built to its first point, every `step`-th
    /// point after it and its last, so it fits: a dense lasso loses detail finer than `step` point
    /// spacings instead of not erasing at all. False when the budget refuses.
    fn area(&mut self, g: &StrokeGeom, out: &mut Out) -> bool {
        self.inexact = 0;
        let Some(first) = g.segs.first() else {
            return true;
        };
        let n = g.segs.len();
        // At most `max` corners: the first point plus ceil(n / step) <= max - 1 segment ends.
        let max = self.limits.path_endpoints.clamp(3, MAX_MESH_VERTICES);
        let step = n.div_ceil(max - 1);
        let kept = 1 + n.div_ceil(step);
        if step > 1 {
            tracing::debug!(points = n + 1, kept, "erase area thinned to fit one call");
        }
        let corners = std::iter::once(first.p0).chain(
            g.segs
                .iter()
                .enumerate()
                .filter(move |&(i, _)| (i + 1) % step == 0 || i + 1 == n)
                .map(|(_, s)| s.p1),
        );
        if !corners.clone().all(within_limit) {
            tracing::debug!("erase area outside the drawable range; not drawn");
            return true;
        }
        if !self.hold_lyon(kept) {
            return false;
        }
        let attrs = channels(first.rgba);
        let mut b = Path::builder_with_attributes(4);
        b.reserve(kept, 0);
        let mut started = false;
        for p in corners {
            if started {
                b.line_to(point(p[0], p[1]), &attrs);
            } else {
                b.begin(point(p[0], p[1]), &attrs);
                started = true;
            }
        }
        b.end(true);
        let path = b.build();
        let outcome = self.tessellate(&path, corner(CORNER_FILL, g.grain), kept);
        if self.inexact > 0 {
            tracing::debug!(
                "erase area fill not exact in either sweep; the horizontal fill is kept"
            );
        }
        match outcome {
            Outcome::Done => self.emit(out),
            Outcome::Budget => false,
            Outcome::TooLarge | Outcome::Failed => {
                tracing::debug!(kept, "erase area too complex for one mesh; not drawn");
                true
            }
        }
    }

    /// A translucent stroke: simplified, offset, capped, discs at folds, filled nonzero by one
    /// lyon call (pieces only past the call bounds). False when the budget refuses.
    fn stroke(&mut self, g: &StrokeGeom, out: &mut Out) -> bool {
        self.inexact = 0;
        let points = g.segs.len() as u64 + 1;
        if !Work::hold(
            &self.budget,
            &mut self.held_work,
            points * WORK_BYTES_PER_POINT,
        ) {
            return false;
        }
        if !self.load(g) || !self.reserve_lists() {
            return true;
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
            return self.dot(g.cap.into(), grain, out);
        }
        self.offsets();
        let last = self.kept.len().saturating_sub(1);
        let end = End::from(g.cap);
        let mut pieces = vec![(0, last, end, end)];
        while let Some((lo, hi, start, finish)) = pieces.pop() {
            let n = self.endpoints(lo, hi, start, finish);
            if n > self.limits.path_endpoints {
                self.split(&mut pieces, lo, hi, start, finish);
                continue;
            }
            if !self.hold_lyon(n) {
                return false;
            }
            let path = self.outline_path(lo, hi, start, finish);
            match self.tessellate(&path, grain, n) {
                Outcome::Done => {
                    if !self.emit(out) {
                        return false;
                    }
                }
                Outcome::TooLarge => self.split(&mut pieces, lo, hi, start, finish),
                Outcome::Budget => return false,
                Outcome::Failed => {
                    tracing::debug!(points = hi - lo + 1, "outline piece not drawn");
                }
            }
        }
        if self.inexact > 0 {
            tracing::debug!(
                pieces = self.inexact,
                "outline fill not exact in either sweep; the horizontal fill is kept"
            );
        }
        true
    }

    /// Queues the two halves of a piece too large for one call, split at [`Work::split_point`]
    /// (right half first, so the left one is drawn first). A piece of one segment cannot be split
    /// and is left out (it is far below every bound, so this does not happen).
    fn split(
        &self,
        pieces: &mut Vec<(usize, usize, End, End)>,
        lo: usize,
        hi: usize,
        start: End,
        end: End,
    ) {
        if hi - lo < 2 {
            tracing::debug!("outline piece too large and not splittable; not drawn");
            return;
        }
        let s = self.split_point(lo, hi);
        pieces.push((s, hi, End::Butt, end));
        pieces.push((lo, s, start, End::Butt));
    }

    /// Where a piece too large for one call is split: the kept point without a disc nearest the
    /// middle, so both halves end in the same flat edge and no disc is drawn by both; the middle
    /// itself when every inner point has a disc.
    fn split_point(&self, lo: usize, hi: usize) -> usize {
        let mid = lo + (hi - lo) / 2;
        (0..=(hi - lo) / 2)
            .flat_map(|d| [mid.checked_sub(d), mid.checked_add(d)])
            .flatten()
            .find(|&i| i > lo && i < hi && self.discs.get(i) == Some(&false))
            .unwrap_or(mid)
    }

    /// The endpoints [`Work::outline_path`] builds for this piece, counted without building it:
    /// both sides (one point per kept point, two at a disc point where the normals differ), the
    /// caps and the discs.
    fn endpoints(&self, lo: usize, hi: usize, start: End, end: End) -> usize {
        let mut n = 0_usize;
        for i in lo..=hi {
            if let Some((_, arrive, leave)) = self.joint(i) {
                let side =
                    usize::from(i > lo) + usize::from(i < hi && (i == lo || leave != arrive));
                n = n.saturating_add(2 * side);
            }
        }
        let cap = |i: usize, e: End| match (e, self.kept.get(i)) {
            (End::Round, Some(k)) => cap_segments(k.r, self.tol) as usize - 1,
            (End::Square, Some(_)) => 2,
            _ => 0,
        };
        n = n
            .saturating_add(cap(hi, end))
            .saturating_add(cap(lo, start));
        let first_disc = if start == End::Butt { lo + 1 } else { lo };
        for i in first_disc..=hi {
            if let (Some(true), Some(k)) = (self.discs.get(i), self.kept.get(i)) {
                n = n.saturating_add(disc_points(k.r, self.tol));
            }
        }
        n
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

    /// Room in every working list for the loaded stroke, reserved exactly (and fallibly), so the
    /// lists hold no more than the [`WORK_BYTES_PER_POINT`] charged for them. False (with a warning)
    /// when memory is short.
    fn reserve_lists(&mut self) -> bool {
        let n = self.nodes.len();
        self.keep.clear();
        self.kept.clear();
        self.dirs.clear();
        self.normals.clear();
        self.discs.clear();
        let ok = self.keep.try_reserve_exact(n).is_ok()
            && self.kept.try_reserve_exact(n).is_ok()
            && self.dirs.try_reserve_exact(n).is_ok()
            && self.normals.try_reserve_exact(n).is_ok()
            && self.discs.try_reserve_exact(n).is_ok();
        if !ok {
            tracing::warn!("no memory for an outline; the stroke is not drawn");
        }
        ok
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
        b.reserve(self.endpoints(lo, hi, start, end), 0);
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
                    for p in arc(n.p, n.r, nrm, PI, self.tol) {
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
                    for p in arc(n.p, n.r, scale(nrm, -1.0), PI, self.tol) {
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
        // winding adds up, circumscribed so they cover their circle ([`fold_disc_radius`]). A
        // split point's disc belongs to the piece that ends there.
        let first_disc = if start == End::Butt { lo + 1 } else { lo };
        for i in first_disc..=hi {
            if self.discs.get(i) != Some(&true) {
                continue;
            }
            if let (Some(n), Some(nrm)) = (self.kept.get(i), self.normals.get(i)) {
                disc(&mut b, n, fold_disc_radius(n.r, self.tol), *nrm, self.tol);
            }
        }
        b.build()
    }

    /// A stroke whose points all coincide: a disc (round) or an axis-aligned square (square cap)
    /// of its largest radius. False when the budget refuses.
    fn dot(&mut self, cap: End, grain: u32, out: &mut Out) -> bool {
        let Some(first) = self.kept.first().copied() else {
            return true;
        };
        let r = self.kept.iter().map(|n| n.r).fold(first.r, f32::max);
        let centre = Node { r, ..first };
        let mut b = Path::builder_with_attributes(4);
        let n = if cap == End::Square {
            let attrs = channels(centre.rgba);
            let [x, y] = centre.p;
            b.begin(point(x + r, y + r), &attrs);
            b.line_to(point(x + r, y - r), &attrs);
            b.line_to(point(x - r, y - r), &attrs);
            b.line_to(point(x - r, y + r), &attrs);
            b.end(true);
            4
        } else {
            // A dot's own outline: inscribed, like a round cap.
            disc(&mut b, &centre, r, [0.0, 1.0], self.tol);
            disc_points(r, self.tol)
        };
        if !self.hold_lyon(n) {
            return false;
        }
        let path = b.build();
        match self.tessellate(&path, grain, n) {
            Outcome::Done => self.emit(out),
            Outcome::Budget => false,
            Outcome::TooLarge | Outcome::Failed => true,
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
/// corner of that angle would move the outline by more than `tol` (`r·(1 − cos(θ/2)) > tol`). A pen
/// no wider than the tolerance (`r ≤ tol`) can never cut a corner by more than it, so only the 30°
/// rule applies there (review M1: the formula would ask for a disc at every turn).
fn turn_cos(r: f32, tol: f32) -> f32 {
    if r.partial_cmp(&tol) != Some(std::cmp::Ordering::Greater) {
        return COS_30;
    }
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
/// sense), with [`cap_segments`] segments per half turn: a round cap.
fn arc(c: [f32; 2], r: f32, from: [f32; 2], angle: f32, tol: f32) -> Vec<[f32; 2]> {
    let n = cap_segments(r, tol);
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

/// Corners (endpoints) of a disc subpath around a point of radius `r` at tolerance `tol`: the
/// half-turn count of [`cap_segments`], rounded up to even and at least 4 (the half-turn formula
/// already has twice the segments the tolerance needs).
fn disc_points(r: f32, tol: f32) -> usize {
    let per_half = cap_segments(r, tol);
    (per_half + per_half % 2).max(4) as usize
}

/// The corner radius of a fold disc around a point of radius `r`: circumscribed, `r / cos(π/N)`
/// for its [`disc_points`] N corners, so its edges touch the circle from outside and it covers the
/// whole circle. An inscribed disc left a fold's cancelled winding uncovered between its chords
/// and the circle, up to the sagitta deep (a hole the G20 soak found). Its corners reach
/// `r / cos(π/N) − r` past the radius: about the tolerance, more only where
/// [`MAX_ARC_SEGMENTS`] caps N (very wide pens at fine tolerances), as it does the caps' sagitta.
fn fold_disc_radius(r: f32, tol: f32) -> f32 {
    r / (PI / disc_points(r, tol) as f32).cos()
}

/// Adds a closed disc subpath of [`disc_points`] corners at radius `reach` around `n` (whose own
/// radius sets the count), turning the outline's way, its first corner a quarter step past the
/// normal `nrm`. Started on the normal, a disc at a stroke end had a corner on the + offset point,
/// its half-turn corner µm from the − one (f32 rotation drift) and, with an even round cap, every
/// other corner µm from a cap corner. lyon snaps a crossing within 3.2e-5 of an edge's end onto
/// that end, which could lead to its `IncorrectActiveEdgeOrder` recovery and holes or double
/// cover (G20 soak). The quarter step keeps every corner a quarter step off the offset points
/// and the cap's corners; nothing relies on the offset points being corners.
fn disc(
    b: &mut lyon_tessellation::path::BuilderWithAttributes,
    n: &Node,
    reach: f32,
    nrm: [f32; 2],
    tol: f32,
) {
    let attrs = channels(n.rgba);
    let corners = disc_points(n.r, tol);
    let step = 2.0 * PI / corners as f32;
    // Clockwise in the `x × y` sense, as `arc` turns.
    let (s, co) = (step / 4.0).sin_cos();
    let mut v = [nrm[0] * co + nrm[1] * s, -nrm[0] * s + nrm[1] * co];
    let (s, co) = step.sin_cos();
    let start = add(n.p, scale(v, reach));
    b.begin(point(start[0], start[1]), &attrs);
    for _ in 1..corners {
        v = [v[0] * co + v[1] * s, -v[0] * s + v[1] * co];
        let p = add(n.p, scale(v, reach));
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

    /// A hand-made lyon output of `n` vertices at x = 0..n and the given triangles.
    fn sink(n: usize, indices: &[u32]) -> Sink {
        Sink {
            vertices: (0..n)
                .map(|x| InkVertex {
                    p0: [x as f32, 1.0],
                    p1: [x as f32, 1.0],
                    r0: 0.0,
                    r1: 0.0,
                    rgba: 0,
                    corner: 0,
                })
                .collect(),
            indices: indices.to_vec(),
            corner: 0,
            budget: None,
            held: 0,
            cap: MAX_FILL_VERTICES,
            endpoints: 0,
            refused: None,
        }
    }

    #[test]
    fn a_fill_that_fits_one_mesh_is_appended_whole_in_lyons_order() {
        let mut head = Run::new(InkClass::Translucent, Blend::Multiply, &None);
        let before = sink(2, &[]);
        head.vertices.extend_from_slice(&before.vertices);
        head.indices.extend_from_slice(&[0, 1, 0]);
        let mut out = Out {
            head,
            tail: Vec::new(),
            limit: 8,
        };
        let mut remap = Vec::new();
        // Fits the current mesh (2 + 4 <= 8): lyon's vertices in lyon's order, ids shifted by 2,
        // and no id map is needed.
        let fill = sink(4, &[3, 2, 1, 1, 0, 3]);
        assert!(out.append(&fill, &mut remap));
        assert!(out.tail.is_empty());
        assert_eq!(out.head.vertices[2..], fill.vertices[..]);
        assert_eq!(out.head.indices[3..], [5, 4, 3, 3, 2, 5]);
        assert_eq!(remap.capacity(), 0);
        let b = out.head.bbox.unwrap();
        assert_eq!((b.x, b.y, b.w, b.h), (0.0, 1.0, 3.0, 0.0));
        // Fits only an empty mesh (6 + 4 > 8): the current one is closed first, nothing is cut.
        assert!(out.append(&fill, &mut remap));
        assert_eq!(out.head.vertices.len(), 6);
        assert_eq!(out.tail.len(), 1);
        assert_eq!(out.tail[0].vertices[..], fill.vertices[..]);
        assert_eq!(out.tail[0].indices, [3, 2, 1, 1, 0, 3]);
        assert_eq!(remap.capacity(), 0);
    }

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
    fn an_erase_area_past_the_call_bound_is_thinned_and_still_erases() {
        // 1,000 points around a 10 x 10 square against a 64-endpoint call bound: the polygon is
        // thinned to at most 64 corners by one call and still covers the square, its corners cut
        // by at most a chord of 16 point spacings (0.64 units each way).
        let mut pts: Vec<[f32; 2]> = Vec::new();
        for k in 0..1_000 {
            let t = k as f32 * 0.04;
            pts.push(match k / 250 {
                0 => [t, 0.0],
                1 => [10.0, t - 10.0],
                2 => [30.0 - t, 10.0],
                _ => [0.0, 40.0 - t],
            });
        }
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
        calls::take();
        let limits = Limits {
            path_endpoints: 64,
            ..Limits::DEFAULT
        };
        let run = fill_with(
            Run::pending(InkClass::Eraser, Blend::DestinationOut, vec![g]),
            0.25,
            limits,
        );
        assert_eq!(calls::take().0, 1, "one lyon call for the thinned polygon");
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
        assert!(run.vertices.len() <= 64, "{}", run.vertices.len());
        assert!(area > 99.0 && area <= 100.01, "{area}");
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
        fill_all_with(g, tol, Limits::DEFAULT)
    }

    /// [`fill_all`] with explicit limits.
    fn fill_all_with(g: StrokeGeom, tol: f32, limits: Limits) -> (Vec<InkVertex>, Vec<u16>, usize) {
        let class = g.class;
        let blend = g.blend;
        let mut run = fill_with(Run::pending(class, blend, vec![g]), tol, limits);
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
        ix: &[u32],
        pts: &[[f32; 2]],
        r_min: f32,
        step: f32,
    ) -> (usize, usize, usize) {
        coverage_in(v, ix, pts, r_min, r_min, step)
    }

    /// [`coverage_fast`] on a grid reaching `extent` past the chain's box (a fill whose radius
    /// varies, or with square caps, reaches further than `r_min`).
    fn coverage_in(
        v: &[InkVertex],
        ix: &[u32],
        pts: &[[f32; 2]],
        r_min: f32,
        extent: f32,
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
        let mut y = lo[1] - extent + step / 2.0;
        while y < hi[1] + extent {
            let mut x = lo[0] - extent + step / 2.0;
            while x < hi[0] + extent {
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
    fn discs_turn_the_same_way_as_the_outline_and_cover_their_circle() {
        let pts: Vec<[f32; 2]> = (0..40)
            .map(|i| [i as f32 * 1.5, if (i / 4) % 2 == 0 { 0.0 } else { 6.0 }])
            .collect();
        let mut w = Work::new(0.25, Limits::DEFAULT, None);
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
        // Each fold disc: an even number of corners on the circumscribed radius, and every edge
        // touching the point's circle from outside (its middle no nearer than the radius), so the
        // disc covers the circle.
        let subpaths = subpath_points(&w.outline_path(0, m, End::Round, End::Round));
        let centres = w.kept.iter().zip(&w.discs).filter(|(_, d)| **d);
        for (disc, (n, _)) in subpaths[1..].iter().zip(centres) {
            assert_eq!(disc.len(), disc_points(n.r, w.tol));
            assert_eq!(disc.len() % 2, 0);
            let reach = fold_disc_radius(n.r, w.tol);
            let from = |p: [f32; 2]| (p[0] - n.p[0]).hypot(p[1] - n.p[1]);
            assert!(disc.iter().all(|&p| (from(p) - reach).abs() < 1e-3));
            for (k, &a) in disc.iter().enumerate() {
                let b = disc[(k + 1) % disc.len()];
                let mid = from(scale(add(a, b), 0.5));
                assert!(
                    mid > n.r - 1e-3 && mid < n.r + 1e-3,
                    "{mid} against {}",
                    n.r
                );
            }
        }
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
        let mut w = Work::new(0.25, Limits::DEFAULT, None);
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
            limit: MAX_MESH_VERTICES,
        };
        for (lo, hi, s, e) in [
            (0, mid, End::Round, End::Butt),
            (mid, m, End::Butt, End::Round),
        ] {
            let path = w.outline_path(lo, hi, s, e);
            let n = w.endpoints(lo, hi, s, e);
            assert!(matches!(w.tessellate(&path, CORNER_FILL, n), Outcome::Done));
            assert!(out.append(&w.sink, &mut Vec::new()));
        }
        let kept: Vec<[f32; 2]> = w.kept.iter().map(|n| n.p).collect();
        let (twice, holes, inside) = coverage_fast(
            &out.head.vertices,
            &wide(&out.head.indices),
            &kept,
            5.0,
            0.25,
        );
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
    fn a_large_erase_area_fills_its_disc_whole_or_thinned() {
        let ring = |n: usize| -> Vec<[f32; 2]> {
            (0..n)
                .map(|i| {
                    let a = i as f32 * std::f32::consts::TAU / n as f32;
                    [1000.0 * a.cos(), 1000.0 * a.sin()]
                })
                .collect()
        };
        // Positive control: 16,000 corners (under the 16,384-endpoint call bound) fill the disc.
        let (v, ix, _) = fill_all(area_geom(&ring(16_000)), 0.25);
        assert!(v.len() >= 16_000 && v.len() <= MAX_MESH_VERTICES);
        assert!((area_of(&v, &ix) / (PI * 1.0e6) - 1.0).abs() < 1e-3);
        // 70,000 corners are thinned to at most 16,384 and still fill the disc.
        let (v, ix, _) = fill_all(area_geom(&ring(70_000)), 0.25);
        assert!(!v.is_empty() && v.len() <= MAX_PATH_ENDPOINTS);
        assert!((area_of(&v, &ix) / (PI * 1.0e6) - 1.0).abs() < 1e-3);
    }

    // Fix round 1 (review I1, I2): whole-stroke fills, partitioned output, bounded lyon calls.

    /// `ix` as `u32`.
    fn wide(ix: &[u16]) -> Vec<u32> {
        ix.iter().map(|&i| u32::from(i)).collect()
    }

    /// Every run of a fill (head, then overflow), merged into one vertex list with `u32` indices.
    fn merged(mut run: Run) -> (Vec<InkVertex>, Vec<u32>, Vec<usize>) {
        let overflow = std::mem::take(&mut run.overflow);
        let (mut v, mut ix, mut sizes) = (Vec::new(), Vec::new(), Vec::new());
        for r in std::iter::once(run).chain(overflow) {
            assert!(r.indices.iter().all(|&i| usize::from(i) < r.vertices.len()));
            let base = v.len() as u32;
            ix.extend(r.indices.iter().map(|&i| base + u32::from(i)));
            sizes.push(r.vertices.len());
            v.extend(r.vertices);
        }
        (v, ix, sizes)
    }

    /// The triangles of `v`/`ix` as sorted position-and-colour triples, each triangle rotated to
    /// start at its smallest corner (orientation kept): equal lists mean the same triangles.
    fn triangle_set(v: &[InkVertex], ix: &[u32]) -> Vec<[(u32, u32, u32); 3]> {
        let key = |i: u32| {
            let p = v[i as usize];
            (p.p0[0].to_bits(), p.p0[1].to_bits(), p.rgba)
        };
        let mut set: Vec<[(u32, u32, u32); 3]> = ix
            .chunks(3)
            .map(|t| {
                let k = [key(t[0]), key(t[1]), key(t[2])];
                let m = (0..3).min_by_key(|&j| k[j]).unwrap();
                [k[m], k[(m + 1) % 3], k[(m + 2) % 3]]
            })
            .collect();
        set.sort_unstable();
        set
    }

    /// A Work with `g` loaded, simplified and offset, as `stroke` prepares it.
    fn prepared(g: &StrokeGeom, tol: f32) -> Work {
        let mut w = Work::new(tol, Limits::DEFAULT, None);
        assert!(w.load(g));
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
        w
    }

    /// Endpoints of a built path (each `begin` and `line_to`).
    fn path_endpoints(path: &Path) -> usize {
        path.iter()
            .filter(|e| !matches!(e, lyon_tessellation::path::Event::End { .. }))
            .count()
    }

    /// A dense zigzag (1.5-unit steps, ±6 every 4 points): the inner offset folds at every turn.
    fn zigzag(n: usize) -> Vec<[f32; 2]> {
        (0..n)
            .map(|i| [i as f32 * 1.5, if (i / 4) % 2 == 0 { 0.0 } else { 6.0 }])
            .collect()
    }

    #[test]
    fn endpoints_are_counted_exactly_before_any_path_is_built() {
        let wavy: Vec<[f32; 2]> = (0..60)
            .map(|i| [i as f32 * 2.0, (i as f32 * 0.4).sin() * 5.0])
            .collect();
        for (pts, r, cap) in [
            (zigzag(80), 7.5, Cap::Round),
            (zigzag(41), 3.0, Cap::Square),
            (wavy, 2.0, Cap::Round),
        ] {
            let w = prepared(&chain(&pts, r, cap), 0.25);
            let m = w.kept.len() - 1;
            let ends = [End::Round, End::Square, End::Butt];
            for (lo, hi) in [(0, m), (0, m / 2), (m / 3, m), (1, 2)] {
                for &s in &ends {
                    for &e in &ends {
                        let path = w.outline_path(lo, hi, s, e);
                        assert_eq!(
                            w.endpoints(lo, hi, s, e),
                            path_endpoints(&path),
                            "{lo}..{hi} {s:?} {e:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn a_stroke_within_the_bound_is_tessellated_whole_and_its_meshes_never_overlap() {
        // Meshes of at most 400 vertices force the 1,500-odd vertices of one whole fill into
        // several meshes: they must come from one lyon call and share no area.
        let pts = zigzag(80);
        calls::take();
        let limits = Limits {
            mesh_vertices: 400,
            ..Limits::DEFAULT
        };
        let run = fill_with(
            Run::pending(
                InkClass::Translucent,
                Blend::Multiply,
                vec![chain(&pts, 7.5, Cap::Round)],
            ),
            0.25,
            limits,
        );
        assert_eq!(calls::take().0, 1, "one lyon call for the whole stroke");
        let (v, ix, sizes) = merged(run);
        assert!(
            sizes.len() >= 4 && sizes.iter().all(|&n| n <= 400),
            "{sizes:?}"
        );
        let (twice, holes, inside) = coverage_fast(&v, &ix, &pts, 7.5, 0.25);
        assert!(inside > 5000);
        assert_eq!(
            (twice, holes),
            (0, 0),
            "the meshes neither overlap nor leave a gap"
        );
    }

    #[test]
    fn the_triangles_of_a_stroke_just_under_the_bound_are_partitioned_exactly() {
        // Wide discs over a dense zigzag: more than 65,535 vertices from at most 16,384 endpoints.
        // The longest zigzag whose outline stays within the bound.
        let ends = |n: usize| {
            let w = prepared(&chain(&zigzag(n), 45.0, Cap::Round), 0.25);
            w.endpoints(0, w.kept.len() - 1, End::Round, End::Round)
        };
        let (mut lo, mut hi) = (100, 4_000);
        while hi - lo > 1 {
            let mid = (lo + hi) / 2;
            if ends(mid) <= Limits::DEFAULT.path_endpoints {
                lo = mid
            } else {
                hi = mid
            }
        }
        let g = chain(&zigzag(lo), 45.0, Cap::Round);
        let mut w = prepared(&g, 0.25);
        let m = w.kept.len() - 1;
        let n = w.endpoints(0, m, End::Round, End::Round);
        assert!(
            n > Limits::DEFAULT.path_endpoints * 7 / 8 && n <= Limits::DEFAULT.path_endpoints,
            "{n}"
        );
        let path = w.outline_path(0, m, End::Round, End::Round);
        assert!(matches!(
            w.tessellate(&path, corner(CORNER_FILL, 0.0), n),
            Outcome::Done
        ));
        let whole_v = w.sink.vertices.clone();
        let whole_ix: Vec<u32> = w.sink.indices.clone();
        assert!(whole_v.len() > MAX_MESH_VERTICES, "{}", whole_v.len());
        let mut run = Run::new(
            InkClass::Translucent,
            Blend::Multiply,
            &Some(crate::ink::builder::InkBudget::new(u64::MAX / 2)),
        );
        run.pending = vec![g];
        calls::take();
        let (v, ix, sizes) = merged(fill(run, 0.25));
        assert_eq!(calls::take(), (1, n), "the whole stroke in one call");
        assert!(
            sizes.len() >= 2 && sizes.iter().all(|&s| s <= MAX_MESH_VERTICES),
            "{sizes:?}"
        );
        assert_eq!(
            triangle_set(&v, &ix),
            triangle_set(&whole_v, &whole_ix),
            "every triangle exactly once"
        );
    }

    /// A square wave of `n` edges 40 long, each bowed by 1.5 (so its inner points are kept, with no
    /// disc), turning 90° at every corner (a disc there). Nothing in it folds back, so a split that
    /// is not at a corner cannot overlap.
    fn square_wave(n: usize) -> Vec<[f32; 2]> {
        let dirs = [[0.0, 1.0], [1.0, 0.0], [0.0, -1.0], [1.0, 0.0]];
        let mut pts = vec![[0.0_f32, 0.0]];
        for k in 0..n {
            let d = dirs[k % 4];
            let [x0, y0] = *pts.last().unwrap();
            for j in 1..=20 {
                let t = j as f32 / 20.0;
                let bow = 1.5 * (PI * t).sin();
                pts.push([
                    x0 + 40.0 * t * d[0] + bow * d[1],
                    y0 + 40.0 * t * d[1] - bow * d[0],
                ]);
            }
        }
        pts
    }

    /// A square wave trimmed at both ends until the middle kept point is a corner (a disc point), and
    /// its prepared Work.
    fn cusp_in_the_middle() -> (Vec<[f32; 2]>, Work) {
        let full = square_wave(12);
        (0..40 * 40)
            .find_map(|j| {
                let (a, b) = (j / 40, j % 40);
                let pts = full[a..full.len() - b].to_vec();
                let w = prepared(&chain(&pts, 3.0, Cap::Round), 0.25);
                let m = w.kept.len() - 1;
                w.discs[m / 2].then_some((pts, w))
            })
            .unwrap()
    }

    #[test]
    fn split_point_is_the_point_without_a_disc_nearest_the_middle() {
        let (_, w) = cusp_in_the_middle();
        let m = w.kept.len() - 1;
        let mid = m / 2;
        assert!(w.discs[mid], "the test needs a disc at the middle point");
        let s = w.split_point(0, m);
        assert!(!w.discs[s] && s > 0 && s < m);
        let nearest = (1..m)
            .filter(|&i| !w.discs[i])
            .map(|i| i.abs_diff(mid))
            .min()
            .unwrap();
        assert_eq!(s.abs_diff(mid), nearest);
        // A piece with no point free of discs falls back to its middle.
        let z = prepared(&chain(&zigzag(40), 7.5, Cap::Round), 0.25);
        let zm = z.kept.len() - 1;
        if (1..zm).all(|i| z.discs[i]) {
            assert_eq!(z.split_point(0, zm), zm / 2);
        }
    }

    #[test]
    fn a_stroke_past_the_bound_is_split_before_lyon_where_no_disc_doubles_up() {
        // One endpoint too many for one call: exactly one split, and the middle point is a corner.
        let (pts, w) = cusp_in_the_middle();
        let m = w.kept.len() - 1;
        let n = w.endpoints(0, m, End::Round, End::Round);
        let limits = Limits {
            path_endpoints: n - 1,
            ..Limits::DEFAULT
        };
        calls::take();
        let run = fill_with(
            Run::pending(
                InkClass::Translucent,
                Blend::Multiply,
                vec![chain(&pts, 3.0, Cap::Round)],
            ),
            0.25,
            limits,
        );
        let (calls_made, most) = calls::take();
        assert!(
            calls_made == 2 && most < n,
            "{calls_made} calls, at most {most} of {n} endpoints"
        );
        let (v, ix, _) = merged(run);
        let (twice, holes, inside) = coverage_fast(&v, &ix, &pts, 3.0, 0.25);
        assert!(inside > 2000);
        assert_eq!(
            (twice, holes),
            (0, 0),
            "split points have no disc, so nothing is drawn twice"
        );
    }

    #[test]
    fn an_erase_area_over_the_call_bound_is_thinned_before_its_path_is_built() {
        let ring = |n: usize| -> Vec<[f32; 2]> {
            (0..n)
                .map(|i| {
                    let a = i as f32 * std::f32::consts::TAU / n as f32;
                    [1000.0 * a.cos(), 1000.0 * a.sin()]
                })
                .collect()
        };
        // An ample budget, so only the point count can refuse it.
        let mut run = Run::new(
            InkClass::Eraser,
            Blend::DestinationOut,
            &Some(crate::ink::builder::InkBudget::new(u64::MAX / 2)),
        );
        run.pending = vec![area_geom(&ring(70_000))];
        calls::take();
        let run = fill(run, 0.25);
        assert_eq!(calls::take().0, 1, "one lyon call for the thinned polygon");
        assert!(run.overflow.is_empty());
        assert!(
            !run.vertices.is_empty() && run.vertices.len() <= MAX_PATH_ENDPOINTS,
            "thinned to the call bound: {}",
            run.vertices.len()
        );
        // Positive control: a small area is filled by one call.
        let (v, ..) = fill_all(area_geom(&ring(1_000)), 0.25);
        assert!(!v.is_empty());
        assert_eq!(calls::take().0, 1);
    }

    #[test]
    fn a_pen_thinner_than_the_tolerance_gets_no_disc_at_gentle_turns() {
        // Review M1: with r ≤ tol, no corner cut can exceed the tolerance, so only the 30° rule
        // applies.
        assert_eq!(turn_cos(0.25, 1.0), COS_30);
        assert_eq!(turn_cos(0.5, 1.0), COS_30);
        // A thin stroke turning 20° at every point, at a coarse tolerance: no discs, and the fill
        // is exactly its outline: 2 vertices per point plus one per cap (2 cap segments).
        let pts: Vec<[f32; 2]> = (0..12)
            .map(|i| [i as f32 * 10.0, if i % 2 == 0 { 0.0 } else { 1.76 }])
            .collect();
        let w = prepared(&chain(&pts, 0.25, Cap::Round), 1.0);
        assert_eq!(w.kept.len(), pts.len(), "every bend is kept");
        assert!(!w.discs.contains(&true), "{:?}", w.discs);
        let (v, ..) = fill_all(chain(&pts, 0.25, Cap::Round), 1.0);
        assert_eq!(v.len(), 2 * pts.len() + 2);
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig { cases: 48, ..proptest::prelude::ProptestConfig::default() })]

        /// Random walks with sharp turns, back-tracking and tapering radii: the fill never covers a
        /// cell twice, leaves no hole within `r_min − 0.75` of the centreline (the brief's margin,
        /// three tolerances), never reaches further than [`reach_bound`] from it, and is a
        /// valid mesh.
        #[test]
        fn random_strokes_fill_without_holes_overlap_or_overreach(
            steps in proptest::collection::vec((-4.0f32..4.0, -4.0f32..4.0), 1..16),
            r0 in 1.0f32..7.0,
            taper in 0.0f32..2.0,
            square in proptest::prelude::any::<bool>(),
            tol in 0.05f32..0.25,
        ) {
            let (pts, g) = walk(&steps, r0, taper, square);
            let reach = reach_bound(&g, r0 + taper, tol);
            let (v, ix, _) = fill_all(g, tol);
            proptest::prop_assert!(!v.is_empty() && ix.len() % 3 == 0);
            proptest::prop_assert!(ix.iter().all(|&i| (i as usize) < v.len()));
            let (twice, holes, _) = coverage_fast(&v, &wide(&ix), &pts, r0, 0.25);
            proptest::prop_assert_eq!((twice, holes), (0, 0));
            for vert in &v {
                let d = pts.windows(2).map(|w| dist_to_segment(vert.p0, w[0], w[1])).fold(f32::MAX, f32::min);
                proptest::prop_assert!(d <= reach, "vertex {:?} at {} > {}", vert.p0, d, reach);
            }
        }
    }

    /// The proptest's random walk as a stroke: its centreline (from the origin, one point after
    /// each step) and its geometry, a highlighter-like translucent stroke whose radius grows from
    /// `r0` by `taper·i/n` at point `i` of `n`.
    fn walk(
        steps: &[(f32, f32)],
        r0: f32,
        taper: f32,
        square: bool,
    ) -> (Vec<[f32; 2]>, StrokeGeom) {
        let mut pts = vec![[0.0f32, 0.0]];
        for (dx, dy) in steps {
            let [x, y] = *pts.last().unwrap();
            pts.push([x + dx, y + dy]);
        }
        let n = pts.len();
        let radius = |i: usize| r0 + taper * i as f32 / n as f32;
        let segs = pts
            .windows(2)
            .enumerate()
            .map(|(i, w)| Seg {
                p0: w[0],
                p1: w[1],
                r0: radius(i),
                r1: radius(i + 1),
                rgba: 0x1234_564D,
            })
            .collect();
        let cap = if square { Cap::Square } else { Cap::Round };
        let g = StrokeGeom {
            class: InkClass::Translucent,
            blend: Blend::Multiply,
            cap,
            grain: 0.5,
            area: false,
            segs,
        };
        (pts, g)
    }

    /// How far the fill of `g` may reach from its unsimplified centreline: `r_hi` (no less than
    /// any of its radii) times √2 with square caps, whose corners lie r·√2 diagonally from the end
    /// point, plus 0.01 for rounding, widened by exactly the fold discs' circumscription (G20
    /// round 2): the largest [`fold_disc_radius`]`(r, tol) − r` over the stroke's radii, since a
    /// fold disc's corners lie that far past its point's radius.
    fn reach_bound(g: &StrokeGeom, r_hi: f32, tol: f32) -> f32 {
        let corner = if g.cap == Cap::Square {
            std::f32::consts::SQRT_2
        } else {
            1.0
        };
        let circumscription = g
            .segs
            .iter()
            .flat_map(|s| [s.r0, s.r1])
            .map(|r| fold_disc_radius(r, tol) - r)
            .fold(0.0, f32::max);
        r_hi * corner + 0.01 + circumscription
    }

    /// G20 (`proptest-regressions/ink/outline.txt`, shrunk): a double reversal whose segments are
    /// all shorter than its radius, so every point carries a disc. The start square cap's corner
    /// lies inside the disc at point 2, and lyon_tessellation 1.0.23's monotone stage batched that
    /// disc's convex chain across it: two overlapping triangles, 10 cells covered twice (fixed by
    /// the vendored patch, vendor/README.md).
    const G20_STEPS: [(f32, f32); 3] = [
        (1.232_885_7, -1.092_412_8),
        (-3.473_555, 2.079_500_2),
        (3.223_410_1, -3.385_817),
    ];
    const G20_R0: f32 = 4.974_226_5;
    const G20_TAPER: f32 = 0.448_874_47;
    const G20_TOL: f32 = 0.058_433_805;

    #[test]
    fn a_double_reversal_with_discs_at_both_ends_covers_every_cell_once() {
        for square in [true, false] {
            let (pts, g) = walk(&G20_STEPS, G20_R0, G20_TAPER, square);
            let reach = reach_bound(&g, G20_R0 + G20_TAPER, G20_TOL);
            let (v, ix, _) = fill_all(g, G20_TOL);
            assert!(!v.is_empty() && ix.iter().all(|&i| usize::from(i) < v.len()));
            let (twice, holes, inside) = coverage_fast(&v, &wide(&ix), &pts, G20_R0, 0.25);
            assert!(
                inside > 1500,
                "square {square}: {inside} cells checked for holes"
            );
            assert_eq!(
                (twice, holes),
                (0, 0),
                "square {square}: a stroke never darkens over itself"
            );
            for vert in &v {
                let d = pts
                    .windows(2)
                    .map(|w| dist_to_segment(vert.p0, w[0], w[1]))
                    .fold(f32::MAX, f32::min);
                assert!(
                    d <= reach,
                    "square {square}: {:?} at {d} > {reach}",
                    vert.p0
                );
            }
        }
    }

    /// The points of every subpath of `path`, in order (a closed subpath's start once).
    fn subpath_points(path: &Path) -> Vec<Vec<[f32; 2]>> {
        use lyon_tessellation::path::Event;
        let mut subpaths = Vec::new();
        for e in path.iter() {
            match e {
                Event::Begin { at } => subpaths.push(vec![[at.x, at.y]]),
                Event::Line { to, .. } => subpaths.last_mut().unwrap().push([to.x, to.y]),
                Event::End { .. } => {}
                _ => panic!("outlines are straight lines only"),
            }
        }
        subpaths
    }

    #[test]
    fn no_disc_vertex_lies_within_lyons_snap_radius_of_the_outline() {
        // lyon 1.0.23 moves a crossing within 3.2e-5 of an edge's end onto that end (`is_near`, a
        // squared distance under 1e-9). A disc corner on, or µm from, an offset point or a cap
        // corner puts such crossings at a stroke's ends, and the fix-ups there can lead to lyon's
        // `IncorrectActiveEdgeOrder` recovery and holes or double cover (G20 soak).
        for square in [true, false] {
            let (_, g) = walk(&G20_STEPS, G20_R0, G20_TAPER, square);
            let w = prepared(&g, G20_TOL);
            assert_eq!(w.discs, [true; 4], "the premise: a disc at every point");
            let cap = if square { End::Square } else { End::Round };
            let subpaths = subpath_points(&w.outline_path(0, w.kept.len() - 1, cap, cap));
            let (outline, discs) = subpaths.split_first().unwrap();
            assert_eq!(discs.len(), 4);
            let nearest = discs
                .iter()
                .flatten()
                .flat_map(|d| outline.iter().map(|o| (d[0] - o[0]).hypot(d[1] - o[1])))
                .fold(f32::MAX, f32::min);
            assert!(
                nearest > 1e-3,
                "square {square}: a disc vertex {nearest} from the outline"
            );
        }
    }

    /// The geometry gap the G20 soak found (seed 1): a square-cap walk whose first segment is
    /// 0.079 long while its radius grows from 4.78 to 5.36. The fold's cancelled winding reaches
    /// past the fold disc at the second point, between its inscribed chords (5.257 out) and its
    /// circle (5.36): (4.749, −2.379), 1.96 from the centreline, was left unfilled. Fold discs are
    /// circumscribed since ([`fold_disc_radius`]).
    #[test]
    fn a_fold_disc_covers_the_whole_circle_of_its_point() {
        let seg = |p0, p1, r0, r1| Seg {
            p0,
            p1,
            r0,
            r1,
            rgba: 0x1234_564D,
        };
        let (a, b, c) = (
            [0.0, 0.0],
            [-0.034_642_577, -0.071_387_485],
            [2.947_764_4, -3.163_118_8],
        );
        let segs = vec![
            seg(a, b, 4.7796, 5.360_837_5),
            seg(b, c, 5.360_837_5, 5.942_075),
        ];
        let g = StrokeGeom {
            class: InkClass::Translucent,
            blend: Blend::Multiply,
            cap: Cap::Square,
            grain: 0.5,
            area: false,
            segs,
        };
        let tol = 0.105_962_08;
        let (v, ix, _) = fill_all(g.clone(), tol);
        let gap = [4.749_039_6, -2.379_436_5];
        let hits = ix
            .chunks(3)
            .filter(|t| {
                point_in_triangle(
                    gap,
                    v[t[0] as usize].p0,
                    v[t[1] as usize].p0,
                    v[t[2] as usize].p0,
                )
            })
            .count();
        assert_eq!(
            hits, 1,
            "the point between the disc's chords and its circle"
        );
        let reach = reach_bound(&g, 5.942_075, tol);
        assert_eq!(stroke_faults(g, tol, reach), None);
    }

    /// The regions covered twice by the triangles `ix` over `v`: the intersection of every pair
    /// of triangles whose boxes overlap (Sutherland–Hodgman in f64), keeping those of positive
    /// area. Triangles sharing an edge or a corner meet in no area.
    fn overlaps(v: &[InkVertex], ix: &[u16]) -> Vec<Vec<[f64; 2]>> {
        let tris: Vec<[[f64; 2]; 3]> = ix
            .chunks(3)
            .map(|t| {
                let c = [0, 1, 2].map(|k| v[t[k] as usize].p0.map(f64::from));
                let turn = (c[1][0] - c[0][0]) * (c[2][1] - c[0][1])
                    - (c[1][1] - c[0][1]) * (c[2][0] - c[0][0]);
                if turn < 0.0 { [c[0], c[2], c[1]] } else { c }
            })
            .collect();
        let bbox = |t: &[[f64; 2]; 3]| {
            let xs = t.map(|p| p[0]);
            let ys = t.map(|p| p[1]);
            [
                xs.iter().copied().fold(f64::MAX, f64::min),
                ys.iter().copied().fold(f64::MAX, f64::min),
                xs.iter().copied().fold(f64::MIN, f64::max),
                ys.iter().copied().fold(f64::MIN, f64::max),
            ]
        };
        let boxes: Vec<[f64; 4]> = tris.iter().map(bbox).collect();
        let mut out = Vec::new();
        for i in 0..tris.len() {
            for j in i + 1..tris.len() {
                let (a, b) = (boxes[i], boxes[j]);
                if a[2] <= b[0] || b[2] <= a[0] || a[3] <= b[1] || b[3] <= a[1] {
                    continue;
                }
                let mut poly = tris[i].to_vec();
                for k in 0..3 {
                    let (e0, e1) = (tris[j][k], tris[j][(k + 1) % 3]);
                    let side = |p: [f64; 2]| {
                        (e1[0] - e0[0]) * (p[1] - e0[1]) - (e1[1] - e0[1]) * (p[0] - e0[0])
                    };
                    let mut next = Vec::new();
                    for (m, &p) in poly.iter().enumerate() {
                        let q = poly[(m + 1) % poly.len()];
                        let (sp, sq) = (side(p), side(q));
                        if sp >= 0.0 {
                            next.push(p);
                        }
                        if (sp >= 0.0) != (sq >= 0.0) {
                            let t = sp / (sp - sq);
                            next.push([p[0] + t * (q[0] - p[0]), p[1] + t * (q[1] - p[1])]);
                        }
                    }
                    poly = next;
                    if poly.len() < 3 {
                        break;
                    }
                }
                if poly.len() >= 3 && polygon_area(&poly) > 1e-9 {
                    out.push(poly);
                }
            }
        }
        out
    }

    /// The area of the simple polygon `poly`.
    fn polygon_area(poly: &[[f64; 2]]) -> f64 {
        (0..poly.len())
            .map(|i| {
                let (a, b) = (poly[i], poly[(i + 1) % poly.len()]);
                a[0] * b[1] - b[0] * a[1]
            })
            .sum::<f64>()
            .abs()
            / 2.0
    }

    /// The distance from `q` to the nearest edge of the closed subpaths `paths`.
    fn distance_to_outline(paths: &[Vec<[f32; 2]>], q: [f64; 2]) -> f64 {
        paths
            .iter()
            .flat_map(|poly| (0..poly.len()).map(move |i| (poly[i], poly[(i + 1) % poly.len()])))
            .map(|(a, b)| {
                let (a, b) = (a.map(f64::from), b.map(f64::from));
                let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
                let l2 = dx * dx + dy * dy;
                let t = if l2 == 0.0 {
                    0.0
                } else {
                    (((q[0] - a[0]) * dx + (q[1] - a[1]) * dy) / l2).clamp(0.0, 1.0)
                };
                (q[0] - a[0] - t * dx).hypot(q[1] - a[1] - t * dy)
            })
            .fold(f64::MAX, f64::min)
    }

    /// A round-cap walk the G20 soak drew (round 2, seed 2): vertex V (−4.157, −5.004) lies 0.0047
    /// left of edge E from (−4.189, −5.821) to (−4.148, −4.907). lyon takes a vertex within its
    /// snap radius s (half its tolerance, here 0.0695) of an active edge to lie on it (lyon's
    /// `fill.rs`, "vertex on an edge"), so its fill follows E.from → V → E.to there and covers part
    /// of the sliver between E and that path twice: a cell at (−4.159, −5.121) lies in 3
    /// triangles. That is lyon's designed tolerance, not a fault. The bound it implies: what a
    /// snap moves lies in the triangle (E.from, V, E.to), within s of E and of area at most
    /// |E|·s/2. This test pins that bound (0.0318 here), not the absence of the snap.
    #[test]
    fn a_vertex_snapped_onto_an_edge_covers_at_most_its_tolerance_sliver_twice() {
        let pts: [[f32; 2]; 16] = [
            [0.0, 0.0],
            [-3.0757883, 0.7390365],
            [0.66653633, -2.1717627],
            [2.382195, -4.6764855],
            [2.377861, -3.9450026],
            [2.6159687, -3.3997228],
            [1.9843388, -7.143625],
            [1.5758085, -4.740266],
            [2.607544, -4.3058915],
            [1.377675, -7.2871594],
            [3.163308, -6.0249496],
            [1.8901927, -3.1771266],
            [4.224125, 0.4815941],
            [6.1308956, -1.1718543],
            [8.074913, -4.4559374],
            [11.075254, -6.714879],
        ];
        let radii: [f32; 16] = [
            4.9327917, 5.0499024, 5.1670127, 5.2841234, 5.401234, 5.5183444, 5.635455, 5.752566,
            5.869676, 5.986787, 6.1038976, 6.2210083, 6.3381186, 6.4552293, 6.57234, 6.6894503,
        ];
        let segs = (0..15)
            .map(|i| Seg {
                p0: pts[i],
                p1: pts[i + 1],
                r0: radii[i],
                r1: radii[i + 1],
                rgba: 0x1234_564D,
            })
            .collect();
        let g = StrokeGeom {
            class: InkClass::Translucent,
            blend: Blend::Multiply,
            cap: Cap::Round,
            grain: 0.5,
            area: false,
            segs,
        };
        let tol = 0.139_005_08;
        let snap = f64::from(tol) / 2.0;
        let (v, ix, _) = fill_all(g.clone(), tol);
        let in_triangles = ix
            .chunks(3)
            .filter(|t| {
                point_in_triangle(
                    [-4.159_263_6, -5.120_635],
                    v[t[0] as usize].p0,
                    v[t[1] as usize].p0,
                    v[t[2] as usize].p0,
                )
            })
            .count();
        assert_eq!(
            in_triangles, 3,
            "the premise: lyon's snap covers the cell twice"
        );
        let (a, b) = (
            [-4.189_094_5_f64, -5.820_637],
            [-4.147_828_f64, -4.906_727_3],
        );
        let bound = (b[0] - a[0]).hypot(b[1] - a[1]) * snap / 2.0;
        let twice = overlaps(&v, &ix);
        let area: f64 = twice.iter().map(|p| polygon_area(p)).sum();
        assert!(
            area > 0.0 && area <= bound,
            "covered twice: {area} > {bound}"
        );
        // Everything covered twice lies within the snap radius of the outline lyon was given.
        let outline = outline_subpaths(&g, tol).unwrap();
        for p in &twice {
            for &q in p {
                let d = distance_to_outline(&outline, q);
                assert!(d <= snap + 1e-4, "{q:?} is {d} from the outline");
            }
        }
        assert_eq!(stroke_faults(g, tol, 6.958_475_6), None);
    }

    /// A segment as the soak prints it: start, end, their radii and the start's colour.
    type RawSeg = ([f32; 2], [f32; 2], f32, f32, u32);

    /// A translucent stroke from raw segments.
    fn raw_stroke(cap: Cap, raw: &[RawSeg]) -> StrokeGeom {
        StrokeGeom {
            class: InkClass::Translucent,
            blend: Blend::Multiply,
            cap,
            grain: 0.0,
            area: false,
            segs: raw
                .iter()
                .map(|&(p0, p1, r0, r1, rgba)| Seg {
                    p0,
                    p1,
                    r0,
                    r1,
                    rgba,
                })
                .collect(),
        }
    }

    /// The faults of the fill of `g` at `tol` (with the [`reach_bound`] at its largest radius)
    /// made by lyon's vertical sweep alone and with the horizontal refill, and the sweeps' counts
    /// of the refilled fill.
    fn faults_both_ways(
        g: &StrokeGeom,
        tol: f32,
    ) -> (Option<String>, Option<String>, sweeps::Counts) {
        let r_max = g.segs.iter().flat_map(|s| [s.r0, s.r1]).fold(0.0, f32::max);
        let reach = reach_bound(g, r_max, tol);
        let alone = Limits {
            refill: false,
            ..Limits::DEFAULT
        };
        let before = stroke_faults_with(g.clone(), tol, reach, alone);
        sweeps::take();
        let after = stroke_faults(g.clone(), tol, reach);
        (before, after, sweeps::take())
    }

    /// A pencil stroke the G20 soak drew (round 2, seed 1) at (336.6, 1772.8): a crossing rounds
    /// onto an edge end's f32 row 2 steps past it, too far for lyon's fixed snap radius at this
    /// scale, so lyon extends the edge instead; a second edge ending there then breaks the active
    /// edge order, and lyon's recovery drops the last span instead of the vanished one: 10 cells
    /// twice and a 5.9 units² hole (G20 round 4). The vendored lyon's scale-aware `is_near` now
    /// snaps that crossing, and a fill that still recovers is made again with the horizontal sweep.
    #[test]
    fn a_pencil_stroke_whose_fill_lyon_recovered_is_filled_again() {
        let g = raw_stroke(
            Cap::Round,
            &[
                (
                    [336.58212, 1772.775],
                    [341.53778, 1769.182],
                    1.98254,
                    0.25,
                    305419888,
                ),
                (
                    [341.53778, 1769.182],
                    [341.55014, 1769.7902],
                    0.25,
                    3.047926,
                    305419776,
                ),
                (
                    [341.55014, 1769.7902],
                    [340.73383, 1768.9392],
                    3.047926,
                    0.8570251,
                    305419790,
                ),
                (
                    [340.73383, 1768.9392],
                    [335.15152, 1765.9141],
                    0.8570251,
                    1.21282,
                    305419806,
                ),
                (
                    [335.15152, 1765.9141],
                    [335.27155, 1770.0735],
                    1.21282,
                    1.408567,
                    305419896,
                ),
                (
                    [335.27155, 1770.0735],
                    [339.30362, 1767.2681],
                    1.408567,
                    3.1115472,
                    305419933,
                ),
                (
                    [339.30362, 1767.2681],
                    [339.71423, 1764.3475],
                    3.1115472,
                    0.81472415,
                    305419879,
                ),
                (
                    [339.71423, 1764.3475],
                    [345.78497, 1765.528],
                    0.81472415,
                    2.5353737,
                    305419857,
                ),
                (
                    [345.78497, 1765.528],
                    [340.0351, 1760.6978],
                    2.5353737,
                    1.3898364,
                    305419783,
                ),
                (
                    [340.0351, 1760.6978],
                    [342.54898, 1766.7417],
                    1.3898364,
                    4.277206,
                    305419902,
                ),
                (
                    [342.54898, 1766.7417],
                    [342.48206, 1771.3275],
                    4.277206,
                    0.35268936,
                    305419928,
                ),
                (
                    [342.48206, 1771.3275],
                    [336.2387, 1777.5504],
                    0.35268936,
                    4.277206,
                    305419840,
                ),
                (
                    [336.2387, 1777.5504],
                    [330.18417, 1776.7892],
                    4.277206,
                    4.277206,
                    305419893,
                ),
                (
                    [330.18417, 1776.7892],
                    [323.26065, 1775.5302],
                    4.277206,
                    3.2646942,
                    305419953,
                ),
            ],
        );
        let (_, after, n) = faults_both_ways(&g, 0.015219092);
        assert_eq!(after, None, "{n:?}");
    }

    /// A paintbrush stroke the G20 soak drew (round 2, seed 2) at (−507.5, 1123.0): the same
    /// recovery after a crossing 1 f32 step past an edge end: 1 cell twice and a 7.1 units² hole.
    /// Guarded the same two ways.
    #[test]
    fn a_paintbrush_stroke_whose_fill_lyon_recovered_is_filled_again() {
        let g = raw_stroke(
            Cap::Round,
            &[
                (
                    [-507.50684, 1122.9706],
                    [-507.8006, 1123.9886],
                    7.174317,
                    3.2449818,
                    2375921407,
                ),
                (
                    [-507.8006, 1123.9886],
                    [-508.52368, 1121.9238],
                    3.2449818,
                    9.932952,
                    4294967295,
                ),
                (
                    [-508.52368, 1121.9238],
                    [-508.3718, 1122.4332],
                    9.932952,
                    3.2002478,
                    1197636863,
                ),
                (
                    [-508.3718, 1122.4332],
                    [-509.11874, 1124.0437],
                    3.2002478,
                    0.640077,
                    305420031,
                ),
                (
                    [-509.11874, 1124.0437],
                    [-509.94083, 1125.695],
                    0.640077,
                    5.7959356,
                    305420031,
                ),
                (
                    [-509.94083, 1125.695],
                    [-509.83902, 1125.5282],
                    5.7959356,
                    2.4345725,
                    305420031,
                ),
                (
                    [-509.83902, 1125.5282],
                    [-509.3453, 1123.4619],
                    2.4345725,
                    0.6625476,
                    4294967295,
                ),
                (
                    [-509.3453, 1123.4619],
                    [-508.19086, 1122.6815],
                    0.6625476,
                    0.7994461,
                    2965161983,
                ),
                (
                    [-508.19086, 1122.6815],
                    [-506.8904, 1122.0903],
                    0.7994461,
                    5.3253736,
                    1147108095,
                ),
                (
                    [-506.8904, 1122.0903],
                    [-507.07837, 1122.3036],
                    5.3253736,
                    4.9707413,
                    557933055,
                ),
                (
                    [-507.07837, 1122.3036],
                    [-508.99548, 1122.8171],
                    4.9707413,
                    5.2848883,
                    524247039,
                ),
                (
                    [-508.99548, 1122.8171],
                    [-506.89362, 1123.1243],
                    5.2848883,
                    8.020104,
                    4294967295,
                ),
                (
                    [-506.89362, 1123.1243],
                    [-506.22473, 1124.0365],
                    8.020104,
                    0.34575844,
                    305420031,
                ),
                (
                    [-506.22473, 1124.0365],
                    [-506.6575, 1123.5459],
                    0.34575844,
                    6.499924,
                    1820432127,
                ),
                (
                    [-506.6575, 1123.5459],
                    [-505.19208, 1125.5785],
                    6.499924,
                    9.228146,
                    305420031,
                ),
                (
                    [-505.19208, 1125.5785],
                    [-503.6868, 1127.6312],
                    9.228146,
                    2.5295448,
                    3857313023,
                ),
                (
                    [-503.6868, 1127.6312],
                    [-505.6439, 1129.8126],
                    2.5295448,
                    3.5942824,
                    4294967295,
                ),
                (
                    [-505.6439, 1129.8126],
                    [-503.68307, 1129.3921],
                    3.5942824,
                    2.440852,
                    305420031,
                ),
            ],
        );
        let (_, after, n) = faults_both_ways(&g, 0.010314355);
        assert_eq!(after, None, "{n:?}");
    }

    #[test]
    fn a_fill_made_again_with_the_horizontal_sweep_is_as_good() {
        // The refill path, forced (with the scale-aware `is_near` these strokes no longer recover
        // in the vertical sweep): the horizontal fill of the same path is a valid partition with
        // no fault, on the G20 double reversal (both caps) and a page-scale pencil stroke.
        sweeps::force(true);
        for square in [true, false] {
            let (_, g) = walk(&G20_STEPS, G20_R0, G20_TAPER, square);
            let reach = reach_bound(&g, G20_R0 + G20_TAPER, G20_TOL);
            sweeps::take();
            assert_eq!(stroke_faults(g, G20_TOL, reach), None, "square {square}");
            let n = sweeps::take();
            assert!(n.vertical >= 1 && n.horizontal_recovered == 0, "{n:?}");
        }
        sweeps::force(false);
    }

    /// A pencil stroke the G20 soak drew (seed 7) around (−85, 1,388): the radius jumps between
    /// 7.7 and 0.25 and every segment folds back. Its fold discs started on their normals, so
    /// their corners sat µm from offset points; lyon snapped a crossing there, then found an
    /// active edge out of order (`IncorrectActiveEdgeOrder`), and its recovery left 3 cells
    /// covered twice. Discs now start a quarter step past the normal ([`disc`]).
    #[test]
    fn a_pencil_stroke_far_from_the_page_origin_covers_every_cell_once() {
        /// A segment: start, end, their radii and the start's colour.
        type Raw = ([f32; 2], [f32; 2], f32, f32, u32);
        let raw: [Raw; 14] = [
            (
                [-86.91967, 1389.5704],
                [-85.859764, 1385.8491],
                6.7673283,
                7.679186,
                305419966,
            ),
            (
                [-85.859764, 1385.8491],
                [-82.8466, 1387.383],
                7.679186,
                7.450006,
                305419975,
            ),
            (
                [-82.8466, 1387.383],
                [-79.783226, 1389.2997],
                7.450006,
                7.6176915,
                305419865,
            ),
            (
                [-79.783226, 1389.2997],
                [-79.09204, 1385.1833],
                7.6176915,
                0.25,
                305419917,
            ),
            (
                [-79.09204, 1385.1833],
                [-81.3751, 1383.6797],
                0.25,
                2.0830836,
                305419776,
            ),
            (
                [-81.3751, 1383.6797],
                [-84.758766, 1380.0591],
                2.0830836,
                2.0951424,
                305419776,
            ),
            (
                [-84.758766, 1380.0591],
                [-87.59971, 1378.9106],
                2.0951424,
                2.2016907,
                305419901,
            ),
            (
                [-87.59971, 1378.9106],
                [-90.35233, 1379.8365],
                2.2016907,
                0.6454572,
                305419776,
            ),
            (
                [-90.35233, 1379.8365],
                [-94.57293, 1380.5305],
                0.6454572,
                2.3665285,
                305419843,
            ),
            (
                [-94.57293, 1380.5305],
                [-98.58147, 1380.1239],
                2.3665285,
                7.2370706,
                305419782,
            ),
            (
                [-98.58147, 1380.1239],
                [-99.39922, 1379.212],
                7.2370706,
                2.5182014,
                305419971,
            ),
            (
                [-99.39922, 1379.212],
                [-96.735435, 1379.6028],
                2.5182014,
                3.6883187,
                305419790,
            ),
            (
                [-96.735435, 1379.6028],
                [-98.26625, 1378.4667],
                3.6883187,
                7.322783,
                305419954,
            ),
            (
                [-98.26625, 1378.4667],
                [-96.63941, 1376.8618],
                7.322783,
                7.679186,
                305419976,
            ),
        ];
        let segs: Vec<Seg> = raw
            .iter()
            .map(|&(p0, p1, r0, r1, rgba)| Seg {
                p0,
                p1,
                r0,
                r1,
                rgba,
            })
            .collect();
        let mut pts: Vec<[f32; 2]> = segs.iter().map(|s| s.p0).collect();
        pts.push(segs[segs.len() - 1].p1);
        let g = StrokeGeom {
            class: InkClass::Translucent,
            blend: Blend::GrainPencil,
            cap: Cap::Round,
            grain: 0.6,
            area: false,
            segs,
        };
        let r_max = g.segs.iter().flat_map(|s| [s.r0, s.r1]).fold(0.0, f32::max);
        let reach = reach_bound(&g, r_max, 0.145_833_84);
        assert_eq!(stroke_faults(g, 0.145_833_84, reach), None);
    }

    /// What is wrong with lyon's fill of the simple polygon `poly` through [`Work::tessellate`] at
    /// lyon tolerance `tol`: a count other than `corners − 2` triangles, triangles whose areas do
    /// not sum to the polygon's, or a triangle that strictly contains another vertex. `None` when
    /// the fill is an exact triangulation.
    fn polygon_fill_faults(poly: &[[f32; 2]], tol: f32) -> Option<String> {
        let attrs = channels(0x1234_56FF);
        let mut b = Path::builder_with_attributes(4);
        b.begin(point(poly[0][0], poly[0][1]), &attrs);
        for p in &poly[1..] {
            b.line_to(point(p[0], p[1]), &attrs);
        }
        b.end(true);
        let mut w = Work::new(tol, Limits::DEFAULT, None);
        let outcome = w.tessellate(&b.build(), CORNER_FILL, poly.len());
        if outcome != Outcome::Done {
            return Some(format!("{outcome:?}"));
        }
        let wide = |p: [f32; 2]| [f64::from(p[0]), f64::from(p[1])];
        let v: Vec<[f64; 2]> = w.sink.vertices.iter().map(|v| wide(v.p0)).collect();
        let tris: Vec<[usize; 3]> = w
            .sink
            .indices
            .chunks(3)
            .map(|t| [t[0] as usize, t[1] as usize, t[2] as usize])
            .collect();
        let cross = |a: [f64; 2], b: [f64; 2], c: [f64; 2]| {
            (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
        };
        let polygon = (0..poly.len())
            .map(|i| cross([0.0; 2], wide(poly[i]), wide(poly[(i + 1) % poly.len()])))
            .sum::<f64>()
            .abs()
            / 2.0;
        let covered: f64 = tris
            .iter()
            .map(|t| cross(v[t[0]], v[t[1]], v[t[2]]).abs() / 2.0)
            .sum();
        let mut faults = Vec::new();
        if tris.len() + 2 != poly.len() {
            faults.push(format!(
                "{} triangles for {} corners",
                tris.len(),
                poly.len()
            ));
        }
        if (covered - polygon).abs() > 1e-4 * polygon.max(1.0) {
            faults.push(format!(
                "the triangles cover {covered}, the polygon {polygon}"
            ));
        }
        for t in &tris {
            let [a, b, c] = t.map(|i| v[i]);
            let turn = cross(a, b, c).signum();
            for (j, &q) in v.iter().enumerate() {
                let inside = [(a, b), (b, c), (c, a)]
                    .iter()
                    .all(|&(e0, e1)| cross(e0, e1, q) * turn > 1e-7);
                if inside && !t.contains(&j) {
                    faults.push(format!(
                        "triangle {:?} contains vertex {q:?}",
                        t.map(|i| v[i])
                    ));
                }
            }
        }
        (!faults.is_empty()).then(|| faults.join("; "))
    }

    /// The smallest simple polygon lyon_tessellation 1.0.23 is known to fill wrong (found by the G20
    /// investigation's search; y grows downward, lyon's sweep direction). As shipped, its monotone stage batches the
    /// right chain (1,2) (5,4) (−4,5) across the pending left corner (1,3): a triangle covering it
    /// and reaching outside the polygon. The vendored patch fixes it (vendor/README.md); these two
    /// tests fail if the `[patch.crates-io]` entry is dropped before lyon ships an equivalent fix.
    const MONOTONE_7: [[f32; 2]; 7] = [
        [10.0, 0.0],
        [-9.0, 1.0],
        [1.0, 3.0],
        [-9.0, 6.0],
        [-4.0, 5.0],
        [5.0, 4.0],
        [1.0, 2.0],
    ];

    #[test]
    fn lyon_never_batches_a_monotone_chain_across_a_pending_corner() {
        // Through the outline fill's own call: nonzero, at the default and a fine tolerance.
        for tol in [DEFAULT_TOLERANCE, 1e-3] {
            assert_eq!(
                polygon_fill_faults(&MONOTONE_7, tol),
                None,
                "tolerance {tol}"
            );
        }
    }

    #[test]
    fn lyons_default_fill_of_the_monotone_case_covers_its_area_once() {
        // The same polygon through lyon's public API alone, with its default options (the test G20
        // drafted for an upstream report).
        use lyon_tessellation::VertexBuffers;
        use lyon_tessellation::geometry_builder::simple_builder;
        use lyon_tessellation::math::Point;
        let mut b = Path::builder();
        b.begin(point(MONOTONE_7[0][0], MONOTONE_7[0][1]));
        for p in &MONOTONE_7[1..] {
            b.line_to(point(p[0], p[1]));
        }
        b.end(true);
        let mut buffers: VertexBuffers<Point, u16> = VertexBuffers::new();
        FillTessellator::new()
            .tessellate_path(
                &b.build(),
                &FillOptions::default(),
                &mut simple_builder(&mut buffers),
            )
            .unwrap();
        let v = &buffers.vertices;
        let area: f32 = buffers
            .indices
            .chunks(3)
            .map(|t| {
                let (a, b, c) = (v[t[0] as usize], v[t[1] as usize], v[t[2] as usize]);
                ((b - a).cross(c - a) / 2.0).abs()
            })
            .sum();
        assert!(
            (area - 30.5).abs() < 1e-3,
            "area {area}, triangles {:?} over vertices {:?}",
            buffers.indices,
            v
        );
    }

    /// splitmix64: the polygon fuzz's own small generator, so one `u64` seed names a polygon.
    struct SplitMix(u64);

    impl SplitMix {
        fn next(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        }

        /// Uniform in `[lo, hi)`.
        fn uniform(&mut self, lo: f64, hi: f64) -> f64 {
            lo + (hi - lo) * (self.next() >> 11) as f64 / (1_u64 << 53) as f64
        }

        /// Uniform in `lo..hi`.
        fn below(&mut self, lo: u64, hi: u64) -> u64 {
            lo + self.next() % (hi - lo)
        }
    }

    /// A random simple y-monotone polygon, as the G20 investigation's fuzz drew them: 4 to 24
    /// corners at distinct y (multiples of 0.001 in 0.001..10), the inner ones on the left or right
    /// chain, placed at random, along an arc, or as
    /// spikes into the other chain's hull, each at least 0.05 inside the other chain. In path
    /// order: the top, the left chain down, the bottom, the right chain up.
    fn monotone_polygon(rng: &mut SplitMix) -> Vec<[f32; 2]> {
        // x of `chain` (sorted by y, spanning `y`) at height `y`.
        let at = |chain: &[[f32; 2]], y: f64| {
            chain
                .windows(2)
                .find(|w| f64::from(w[0][1]) <= y && y <= f64::from(w[1][1]))
                .map(|w| {
                    let ([x0, y0], [x1, y1]) = (w[0].map(f64::from), w[1].map(f64::from));
                    if y1 == y0 {
                        x0
                    } else {
                        x0 + (x1 - x0) * (y - y0) / (y1 - y0)
                    }
                })
                .unwrap()
        };
        loop {
            let n = rng.below(4, 25) as usize;
            let mut ys: Vec<u64> = Vec::with_capacity(n);
            while ys.len() < n {
                let y = rng.below(1, 10_000);
                if !ys.contains(&y) {
                    ys.push(y);
                }
            }
            ys.sort_unstable();
            let ys: Vec<f64> = ys.iter().map(|&y| y as f64 / 1000.0).collect();
            let (top, bottom) = (ys[0], ys[n - 1]);
            let style = rng.below(0, 3);
            let first = [rng.uniform(-1.0, 1.0) as f32, top as f32];
            let last = [rng.uniform(-1.0, 1.0) as f32, bottom as f32];
            let (mut left, mut right) = (vec![first], vec![first]);
            for &y in &ys[1..n - 1] {
                let is_left = rng.uniform(0.0, 1.0) < 0.5;
                let x = match style {
                    0 => {
                        let t = (y - top) / (bottom - top);
                        let bulge = (std::f64::consts::PI * t).sin() * rng.uniform(1.0, 6.0);
                        if is_left {
                            -bulge
                        } else {
                            bulge * rng.uniform(-0.9, 1.0)
                        }
                    }
                    1 if is_left => -rng.uniform(0.5, 6.0),
                    1 => rng.uniform(-5.0, 6.0),
                    _ => rng.uniform(-6.0, 6.0),
                };
                let p = [x as f32, y as f32];
                if is_left { left.push(p) } else { right.push(p) }
            }
            left.push(last);
            right.push(last);
            let inner = |chain: &[[f32; 2]]| chain[1..chain.len() - 1].to_vec();
            let simple = inner(&left)
                .iter()
                .all(|p| at(&right, f64::from(p[1])) - f64::from(p[0]) >= 0.05)
                && inner(&right)
                    .iter()
                    .all(|p| f64::from(p[0]) - at(&left, f64::from(p[1])) >= 0.05);
            if simple {
                let mut poly = left;
                poly.extend(inner(&right).iter().rev());
                return poly;
            }
        }
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig { cases: 1024, ..proptest::prelude::ProptestConfig::default() })]

        /// lyon fills random simple y-monotone polygons exactly (the fuzz that found G20's lyon
        /// defect: 0.7 % of them failed in lyon_tessellation 1.0.23 as shipped).
        #[test]
        fn lyon_fills_random_monotone_polygons_exactly(seed in proptest::prelude::any::<u64>()) {
            let poly = monotone_polygon(&mut SplitMix(seed));
            let faults = polygon_fill_faults(&poly, 1e-3);
            proptest::prop_assert!(faults.is_none(), "{:?}: {:?}", faults, poly);
        }
    }

    /// A Work with `g` loaded, simplified and offset, as `stroke` prepares it; `None` when there is
    /// nothing to draw or no segment has a direction (a dot).
    fn try_prepared(g: &StrokeGeom, tol: f32) -> Option<Work> {
        let mut w = Work::new(tol, Limits::DEFAULT, None);
        if !w.load(g) {
            return None;
        }
        simplify(&w.nodes, w.tol, &mut w.keep, &mut w.stack);
        w.kept = w
            .nodes
            .iter()
            .zip(&w.keep)
            .filter(|(_, k)| **k)
            .map(|(n, _)| *n)
            .collect();
        w.directions().then(|| {
            w.offsets();
            w
        })
    }

    /// What [`fault_counts`] found in a fill. **Failures:** a cell covered twice, or a cell inside
    /// the outline lyon was given (nonzero winding) left unfilled, farther than lyon's tolerance
    /// from every outline edge; a vertex past the reach bound; an invalid mesh. **Data only:** the
    /// same within the tolerance, which lyon's fill is allowed to deviate from the path by
    /// (`FillOptions::tolerance`): it takes a vertex within half the tolerance of an edge to lie on
    /// it, and two such snaps can chain (seen: 3 cells 1.0-1.2 snap radii from the outline, no
    /// recovery); and cells the capsules' union covers but the outline does not (the shape
    /// question G37, decided with device captures).
    #[derive(Debug, Clone, Copy, Default, PartialEq)]
    struct Faults {
        invalid: bool,
        twice: usize,
        dropped: usize,
        twice_near_edges: usize,
        dropped_near_edges: usize,
        gaps: usize,
        far: f32,
    }

    impl Faults {
        fn failed(self, reach: f32) -> bool {
            self.invalid || self.twice > 0 || self.dropped > 0 || self.far > reach
        }

        fn describe(self, reach: f32) -> Option<String> {
            self.failed(reach).then(|| {
                if self.invalid {
                    return "invalid mesh".into();
                }
                format!(
                    "{} cells twice, {} cells of the outline dropped, a vertex {} out (bound \
                     {reach}); within lyon's tolerance {} twice and {} dropped; {} cells of the \
                     capsules' union outside the outline",
                    self.twice,
                    self.dropped,
                    self.far,
                    self.twice_near_edges,
                    self.dropped_near_edges,
                    self.gaps
                )
            })
        }
    }

    /// What is wrong with the fill of `g` at `tol` ([`Faults`], with `reach` its
    /// [`reach_bound`]); `None` when nothing is.
    fn stroke_faults(g: StrokeGeom, tol: f32, reach: f32) -> Option<String> {
        stroke_faults_with(g, tol, reach, Limits::DEFAULT)
    }

    /// [`stroke_faults`] with explicit limits.
    fn stroke_faults_with(g: StrokeGeom, tol: f32, reach: f32, limits: Limits) -> Option<String> {
        fault_counts(g, tol, reach, limits).describe(reach)
    }

    /// The checks on the fill of `g` at `tol`, on a 0.25 grid over its centreline's box widened by
    /// `reach`: each cell's triangles, its winding in the outline lyon was given, and (for a cell
    /// that fails either) its distance to that outline's nearest edge ([`Faults`]).
    fn fault_counts(g: StrokeGeom, tol: f32, reach: f32, limits: Limits) -> Faults {
        let segs: Vec<([f32; 2], [f32; 2], f32, f32)> =
            g.segs.iter().map(|s| (s.p0, s.p1, s.r0, s.r1)).collect();
        let mut pts: Vec<[f32; 2]> = g.segs.iter().map(|s| s.p0).collect();
        if let Some(last) = g.segs.last() {
            pts.push(last.p1);
        }
        let outline = outline_subpaths(&g, tol).unwrap_or_default();
        // lyon's tolerance, plus f32 rounding at page scale.
        let near = f64::from(sane_tolerance(tol)) + 2e-4;
        let (v, ix, _) = fill_all_with(g, tol, limits);
        if v.is_empty() || ix.len() % 3 != 0 || ix.iter().any(|&i| usize::from(i) >= v.len()) {
            return Faults {
                invalid: true,
                ..Faults::default()
            };
        }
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
        let edges: Vec<([f64; 2], [f64; 2])> = outline
            .iter()
            .flat_map(|poly| (0..poly.len()).map(move |i| (poly[i], poly[(i + 1) % poly.len()])))
            .map(|(a, b)| (a.map(f64::from), b.map(f64::from)))
            .collect();
        let capsules = |q: [f32; 2]| {
            segs.iter().any(|&(a, b, r0, r1)| {
                let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
                let l2 = dx * dx + dy * dy;
                let t = if l2 == 0.0 {
                    0.0
                } else {
                    (((q[0] - a[0]) * dx + (q[1] - a[1]) * dy) / l2).clamp(0.0, 1.0)
                };
                let d = (q[0] - a[0] - t * dx).hypot(q[1] - a[1] - t * dy);
                d < r0 + t * (r1 - r0) - 0.75
            })
        };
        let lo = pts
            .iter()
            .fold([f32::MAX; 2], |m, p| [m[0].min(p[0]), m[1].min(p[1])]);
        let hi = pts
            .iter()
            .fold([f32::MIN; 2], |m, p| [m[0].max(p[0]), m[1].max(p[1])]);
        let step = 0.25;
        let mut f = Faults::default();
        let mut y = lo[1] - reach + step / 2.0;
        while y < hi[1] + reach {
            // The outline's crossings with this row: the winding at x is the sum over crossings
            // right of x (+1 for an edge going up, −1 going down).
            let yf = f64::from(y);
            let mut crossings: Vec<(f64, i32)> = edges
                .iter()
                .filter_map(|&(a, b)| {
                    let dir = if a[1] <= yf && yf < b[1] {
                        1
                    } else if b[1] <= yf && yf < a[1] {
                        -1
                    } else {
                        return None;
                    };
                    Some((a[0] + (yf - a[1]) * (b[0] - a[0]) / (b[1] - a[1]), dir))
                })
                .collect();
            crossings.sort_by(|a, b| a.0.total_cmp(&b.0));
            let total: i32 = crossings.iter().map(|c| c.1).sum();
            let (mut next, mut left) = (0, 0);
            let mut x = lo[0] - reach + step / 2.0;
            while x < hi[0] + reach {
                let xf = f64::from(x);
                while next < crossings.len() && crossings[next].0 <= xf {
                    left += crossings[next].1;
                    next += 1;
                }
                let winding = total - left;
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
                let deep = || distance_to_outline(&outline, [xf, yf]) > near;
                if hits > 1 {
                    if deep() {
                        f.twice += 1;
                    } else {
                        f.twice_near_edges += 1;
                    }
                } else if hits == 0 && winding != 0 {
                    if deep() {
                        f.dropped += 1;
                    } else {
                        f.dropped_near_edges += 1;
                    }
                } else if hits == 0 && capsules([x, y]) {
                    f.gaps += 1;
                }
                x += step;
            }
            y += step;
        }
        f.far = v
            .iter()
            .map(|vert| {
                pts.windows(2)
                    .map(|w| dist_to_segment(vert.p0, w[0], w[1]))
                    .fold(f32::MAX, f32::min)
            })
            .fold(0.0, f32::max);
        f
    }

    /// The subpaths of `g`'s whole outline at `tol` as the fill builds it (`None` for a dot).
    fn outline_subpaths(g: &StrokeGeom, tol: f32) -> Option<Vec<Vec<[f32; 2]>>> {
        let w = try_prepared(g, tol)?;
        let end = End::from(g.cap);
        let m = w.kept.len().checked_sub(1)?;
        Some(subpath_points(&w.outline_path(0, m, end, end)))
    }

    /// One value of `strategy`, drawn with `runner`'s generator.
    fn draw<S: proptest::strategy::Strategy>(
        runner: &mut proptest::test_runner::TestRunner,
        strategy: &S,
    ) -> S::Value {
        use proptest::strategy::ValueTree;
        strategy.new_tree(runner).unwrap().current()
    }

    /// The G20 soak, seeded by `PL_SOAK_SEED` (default 1) so a failure can be re-run. It fills, and
    /// checks with [`fault_counts`] (failures: overlap, area of the outline dropped, overreach):
    /// - `PL_SOAK_CASES` (default 20,000) random walks, the outline proptest's strokes, both caps;
    /// - as many strokes drawn by the translucent pens' own models from random points anywhere on
    ///   a page (pencil, paintbrush, highlighter with its square cap, shader: a quarter each), each
    ///   point's speed, width, tilt and pressure drawn at random, at tolerances from 1/256 to 1/4;
    /// - a quarter as many again with smooth widths (each point's values a small step from the
    ///   previous point's), as real pens give;
    /// - six times as many random monotone polygons through lyon alone.
    ///
    /// Prints each class's counts (strokes, with a disc and a disc at an end, failures by kind,
    /// lyon's recoveries per sweep, and as data the cells within lyon's tolerance and the
    /// capsule-union gaps), the first 20 failures and any piece that recovered in both sweeps,
    /// then fails if any stroke or polygon did.
    #[test]
    #[ignore = "soak, an hour in release: PL_SOAK_CASES=20000 PL_SOAK_SEED=1 cargo nextest run \
                --release -p pl-render --lib --run-ignored only -E 'test(soak)' --no-capture"]
    fn soak_random_strokes_fill_without_holes_overlap_or_overreach() {
        use pl_format::rm::blocks::{Line, Point};
        use proptest::collection::vec;
        use proptest::prelude::any;
        use proptest::test_runner::{Config, RngAlgorithm, TestRng, TestRunner};
        let var = |name: &str, default: u64| {
            std::env::var(name)
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(default)
        };
        let (cases, seed) = (var("PL_SOAK_CASES", 20_000), var("PL_SOAK_SEED", 1));
        let mut key = [0_u8; 32];
        key[..8].copy_from_slice(&seed.to_le_bytes());
        let rng = TestRng::from_seed(RngAlgorithm::ChaCha, &key);
        let mut runner = TestRunner::new_with_rng(Config::default(), rng);
        const CLASSES: [&str; 11] = [
            "walk, square cap",
            "walk, round cap",
            "pencil",
            "paintbrush",
            "highlighter (square cap)",
            "shader",
            "pencil, smooth widths",
            "paintbrush, smooth widths",
            "highlighter, smooth widths",
            "shader, smooth widths",
            "monotone polygon (lyon alone)",
        ];
        // Per class: strokes, with a disc, with a disc at an end, failures (twice, dropped,
        // overreach or invalid), within lyon's tolerance (twice, dropped), with capsule-union gaps,
        // gap cells, lyon fills, vertical recoveries, horizontal recoveries.
        let mut tally = [[0_u64; 14]; 11];
        let mut failures = Vec::new();
        let mut both = Vec::new();
        let mut largest_snap = 0.0_f32;
        let mut record = |t: &mut [u64; 14], what: &dyn Fn() -> String| {
            let n = sweeps::take();
            t[11] += n.vertical;
            t[12] += n.vertical_recovered;
            t[13] += n.horizontal_recovered;
            largest_snap = largest_snap.max(n.largest_snap);
            if n.horizontal_recovered > 0 {
                both.push(what());
            }
        };
        let mut check = |class: usize, g: StrokeGeom, tol: f32, reach: f32| {
            let discs = try_prepared(&g, tol).map_or(Vec::new(), |w| w.discs);
            let t = &mut tally[class];
            t[0] += 1;
            t[1] += u64::from(discs.contains(&true));
            t[2] += u64::from(discs.first() == Some(&true) || discs.last() == Some(&true));
            let what = format!("{}; {:?}, tol {tol}, {:?}", CLASSES[class], g.cap, g.segs);
            sweeps::take();
            let f = fault_counts(g, tol, reach, Limits::DEFAULT);
            record(t, &|| what.clone());
            t[4] += u64::from(f.twice > 0);
            t[5] += u64::from(f.dropped > 0);
            t[6] += u64::from(f.invalid || f.far > reach);
            t[7] += u64::from(f.twice_near_edges > 0);
            t[8] += u64::from(f.dropped_near_edges > 0);
            t[9] += u64::from(f.gaps > 0);
            t[10] += f.gaps as u64;
            if let Some(m) = f.describe(reach) {
                t[3] += 1;
                failures.push(format!("{m}; {what}"));
            }
        };
        let walks = (
            vec((-4.0f32..4.0, -4.0f32..4.0), 1..16),
            1.0f32..7.0,
            0.0f32..2.0,
            any::<bool>(),
            0.05f32..0.25,
        );
        for _ in 0..cases {
            let (steps, r0, taper, square, tol) = draw(&mut runner, &walks);
            let (_, g) = walk(&steps, r0, taper, square);
            let reach = reach_bound(&g, r0 + taper, tol);
            check(usize::from(!square), g, tol, reach);
        }
        // Each point: a step of up to `scale` in each axis, then speed, width (4 × pixels), tilt
        // and pressure; the line's thickness, its first point and a log2 tolerance.
        let point = (0_u16..100, 4_u16..80, any::<u8>(), any::<u8>());
        let lines = (
            vec(((-1.0f32..1.0, -1.0f32..1.0), point), 2..40),
            0.25f32..8.0,
            0.5f64..3.5,
            (-700.0f32..700.0, 0.0f32..1870.0),
            -8.0f32..-2.0,
        );
        let pens = crate::pens::PenRegistry::builtin();
        for (smooth, count) in [(false, cases / 4), (true, cases / 16)] {
            for (k, tool) in [14, 12, 18, 23].into_iter().enumerate() {
                let class = 2 + k + if smooth { 4 } else { 0 };
                for _ in 0..count {
                    let (raw, scale, thickness, (x, y), log_tol) = draw(&mut runner, &lines);
                    let mut at = [x, y];
                    let mut prev: Option<Point> = None;
                    let points: Vec<Point> = raw
                        .iter()
                        .enumerate()
                        .map(|(i, &((dx, dy), (speed, width, direction, pressure)))| {
                            if i > 0 {
                                at = [at[0] + dx * scale, at[1] + dy * scale];
                            }
                            let mut p = Point {
                                x: at[0],
                                y: at[1],
                                speed,
                                width,
                                direction,
                                pressure,
                            };
                            if let (true, Some(q)) = (smooth, prev) {
                                // A small step from the previous point: speed ±5, width ±3 (in
                                // quarter pixels), tilt ±4, pressure ±8.
                                let near = |from: i32, draw: i32, span: i32, lo: i32, hi: i32| {
                                    (from + draw * (2 * span + 1) / 256 - span).clamp(lo, hi)
                                };
                                p.speed =
                                    near(q.speed.into(), (speed % 256).into(), 5, 0, 99) as u16;
                                p.width =
                                    near(q.width.into(), (width % 256).into(), 3, 4, 79) as u16;
                                p.direction =
                                    near(q.direction.into(), direction.into(), 4, 0, 255) as u8;
                                p.pressure =
                                    near(q.pressure.into(), pressure.into(), 8, 0, 255) as u8;
                            }
                            prev = Some(p);
                            p
                        })
                        .collect();
                    let line = Line {
                        tool,
                        color: 9,
                        thickness_scale: thickness,
                        starting_length: 0.0,
                        points,
                        argb: Some(0xFF12_3456),
                        move_id: None,
                    };
                    let g = pens.geometry(&line).unwrap();
                    assert_eq!(g.class, InkClass::Translucent, "tool {tool}");
                    let r_max = g.segs.iter().flat_map(|s| [s.r0, s.r1]).fold(0.0, f32::max);
                    let tol = log_tol.exp2();
                    let reach = reach_bound(&g, r_max, tol);
                    check(class, g, tol, reach);
                }
            }
        }
        let mut polygons = SplitMix(seed);
        for _ in 0..cases * 6 {
            let poly = monotone_polygon(&mut polygons);
            let t = &mut tally[10];
            t[0] += 1;
            sweeps::take();
            let fault = polygon_fill_faults(&poly, 1e-3);
            record(t, &|| format!("monotone polygon; {poly:?}"));
            if let Some(f) = fault {
                t[3] += 1;
                failures.push(format!("monotone polygon: {f}; {poly:?}"));
            }
        }
        for f in failures.iter().take(20) {
            println!("FAIL {f}");
        }
        for b in both.iter().take(20) {
            println!("BOTH {b}");
        }
        println!(
            "soak seed {seed}: class: strokes, with a disc, with an end disc | failures (twice, \
             dropped, overreach) | data: within lyon's tolerance (twice, dropped), with capsule-union \
             gaps (cells) | lyon fills, recovered vertically, recovered horizontally too"
        );
        for (class, t) in CLASSES.iter().zip(&tally) {
            println!(
                "  {class}: {} {} {} | {} ({} {} {}) | ({} {}) {} ({}) | {} {} {}",
                t[0],
                t[1],
                t[2],
                t[3],
                t[4],
                t[5],
                t[6],
                t[7],
                t[8],
                t[9],
                t[10],
                t[11],
                t[12],
                t[13]
            );
        }
        println!(
            "  recovered in both sweeps: {}; largest snap (fraction of lyon's radius): {largest_snap}",
            both.len()
        );
        assert!(failures.is_empty(), "{} soak cases failed", failures.len());
    }
}

/// What the fills of this thread reported (tests only): how often each sweep recovered, and the
/// largest snap seen (G20 soak).
#[cfg(test)]
mod sweeps {
    use std::cell::Cell;

    /// Which sweep a fill was made with.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(super) enum Sweep {
        Vertical,
        Horizontal,
    }

    /// Vertical fills, vertical fills that recovered, horizontal refills that recovered too, and
    /// the largest move of a vertex onto an edge, as a fraction of lyon's snap radius.
    #[derive(Debug, Clone, Copy, Default, PartialEq)]
    pub(super) struct Counts {
        pub(super) vertical: u64,
        pub(super) vertical_recovered: u64,
        pub(super) horizontal_recovered: u64,
        pub(super) largest_snap: f32,
    }

    thread_local! {
        static COUNTS: Cell<Counts> = Cell::new(Counts::default());
        static FORCED: Cell<bool> = const { Cell::new(false) };
    }

    /// Makes every fill of this thread be made again with the horizontal sweep (`true`), as if
    /// lyon had recovered, to test that path.
    pub(super) fn force(on: bool) {
        FORCED.with(|f| f.set(on));
    }

    pub(super) fn forced() -> bool {
        FORCED.with(Cell::get)
    }

    pub(super) fn record(sweep: Sweep, e: super::Exactness) {
        COUNTS.with(|c| {
            let mut n = c.get();
            let recovered = u64::from(e.recoveries > 0);
            match sweep {
                Sweep::Vertical => {
                    n.vertical += 1;
                    n.vertical_recovered += recovered;
                }
                Sweep::Horizontal => n.horizontal_recovered += recovered,
            }
            n.largest_snap = n.largest_snap.max(e.snap);
            c.set(n);
        });
    }

    /// The counts since the last call, which resets them.
    pub(super) fn take() -> Counts {
        COUNTS.with(|c| c.replace(Counts::default()))
    }
}

/// What the lyon calls of this thread were given (tests only): calls and the most path endpoints.
#[cfg(test)]
pub(crate) mod calls {
    use std::cell::Cell;

    thread_local! {
        static CALLS: Cell<(usize, usize)> = const { Cell::new((0, 0)) };
    }

    pub(crate) fn record(endpoints: usize) {
        CALLS.with(|c| {
            let (n, most) = c.get();
            c.set((n + 1, most.max(endpoints)));
        });
    }

    /// `(calls, most endpoints)` since the last call, which resets them.
    pub(crate) fn take() -> (usize, usize) {
        CALLS.with(|c| c.replace((0, 0)))
    }
}
