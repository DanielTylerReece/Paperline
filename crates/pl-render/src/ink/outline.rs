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
    Budget, Run, charge, cut, grow_bbox, mark_truncated, queued_bytes, refund, release, truncated,
    try_charge, try_grow,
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
            work.inexact = 0;
            go = if g.area {
                work.area(&g, &mut out)
            } else {
                work.stroke(&g, &mut out)
            };
            if work.inexact > 0 {
                log_inexact(work.inexact, g.area);
            }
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

/// Logs, once for a stroke or erase area, how many of its fills were kept although lyon recovered
/// in them (counts only, no coordinates). Out of line and cold: it runs only after a recovery, and
/// kept out of `fill_with` it leaves the fill loop's code (and its inlining) as it was.
#[cold]
#[inline(never)]
fn log_inexact(fills: u32, area: bool) {
    tracing::debug!(fills, area, "fill kept although lyon recovered in it");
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
    /// the runs (their lists' capacity and charges too) are put back as they were and false is
    /// returned, for the caller to fill again or to mark the ink truncated.
    fn append(&mut self, sink: &Sink, remap: &mut Vec<(u32, u16)>) -> bool {
        if sink.vertices.is_empty() {
            return true;
        }
        let tail = self.tail.len();
        let run = self.current();
        let (vertices, indices, bbox) = (
            (run.vertices.len(), run.vertices.capacity()),
            (run.indices.len(), run.indices.capacity()),
            run.bbox,
        );
        let placed = if self.fits(sink) {
            if vertices.0 > 0 && vertices.0 + sink.vertices.len() > self.limit {
                self.open();
            }
            self.append_whole(sink)
        } else {
            self.place(sink, remap)
        };
        if placed {
            return true;
        }
        for run in self.tail.drain(tail..) {
            release(&run.budget, run.vertices);
            release(&run.budget, run.indices);
        }
        let run = self.current();
        run.indices.truncate(indices.0);
        cut(&run.budget, &mut run.indices, indices.1);
        run.vertices.truncate(vertices.0);
        cut(&run.budget, &mut run.vertices, vertices.1);
        run.bbox = bbox;
        false
    }

    /// [`Out::append`] for a fill that fits the current run: lyon's vertices in lyon's order and its
    /// ids shifted by the run's vertex count. Nothing is appended when the budget refuses (the
    /// lists may have grown).
    fn append_whole(&mut self, sink: &Sink) -> bool {
        let limit = self.limit;
        let run = self.current();
        let base = run.vertices.len();
        let n = sink.vertices.len();
        if !try_grow(&run.budget, &mut run.vertices, n, limit)
            || !try_grow(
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
                    if !try_grow(&run.budget, &mut run.vertices, 1, limit) {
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
            if !try_grow(&run.budget, &mut run.indices, 3, usize::MAX) {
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
    /// A refused charge does not mark the ink truncated: set for the horizontal refill, which
    /// falls back to the vertical fill the sink already holds memory for ([`Sink::back_to`]).
    quiet: bool,
}

/// The capacity of a [`Sink`]'s lists and what it held of the budget, at one moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Size {
    vertices: usize,
    indices: usize,
    held: u64,
}

impl Sink {
    fn reset(&mut self, corner: u32, endpoints: usize) {
        self.vertices.clear();
        self.indices.clear();
        self.corner = corner;
        self.endpoints = endpoints;
        self.refused = None;
    }

    /// What the lists can hold and what the sink has charged, for [`Sink::back_to`].
    fn size(&self) -> Size {
        Size {
            vertices: self.vertices.capacity(),
            indices: self.indices.capacity(),
            held: self.held,
        }
    }

    /// Gives back what the sink took since it had `size`; the fill in it is lost. A list that grew
    /// is freed before it is allocated again as large as it was: the two never exist at once, so
    /// cutting it back needs no memory that is not charged.
    fn back_to(&mut self, size: Size) {
        fn cut<T>(list: &mut Vec<T>, capacity: usize) {
            list.clear();
            if list.capacity() > capacity {
                *list = Vec::new();
                // Already charged. Should the allocator refuse, the next fill grows the list from
                // nothing (and charges that again, until the sink is released).
                list.try_reserve_exact(capacity).ok();
            }
        }
        cut(&mut self.vertices, size.vertices);
        cut(&mut self.indices, size.indices);
        refund(&self.budget, self.held.saturating_sub(size.held));
        self.held = size.held;
    }

    /// Takes `bytes` more for this sink.
    fn take(&mut self, bytes: u64) -> bool {
        let ok = if self.quiet {
            try_charge(&self.budget, bytes)
        } else {
            charge(&self.budget, bytes)
        };
        if ok {
            self.held += bytes;
        }
        ok
    }

    /// Room for one more vertex: doubles the list (charged, with lyon's estimated memory for
    /// slots past twice the endpoints), within `cap`.
    fn room_for_vertex(&mut self) -> bool {
        let (len, cap) = (self.vertices.len(), self.vertices.capacity());
        // A test can have the refill find its list full ([`sweeps::Force`]).
        #[cfg(test)]
        let len = if sweeps::full(self.quiet, len) {
            cap
        } else {
            len
        };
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

/// One fill call's tessellator, reusable lists and what they hold of the budget.
struct Work {
    tol: f32,
    limits: Limits,
    budget: Budget,
    options: FillOptions,
    tess: FillTessellator,
    sink: Sink,
    /// Fills of the current stroke or erase area kept although lyon recovered in them (logged
    /// once for it by [`fill_with`]).
    inexact: u32,
    /// Set while the sink holds a horizontal refill: what it held before, for [`Work::emit`] to give
    /// back what the refill grew, and to go back to the vertical fill if its copy is refused.
    refilled: Option<Size>,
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
                quiet: false,
            },
            inexact: 0,
            refilled: None,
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
        let ok = Work::try_hold(budget, held, bytes);
        if !ok {
            mark_truncated(budget);
        }
        ok
    }

    /// [`Work::hold`] without the mark.
    fn try_hold(budget: &Budget, held: &mut u64, bytes: u64) -> bool {
        if bytes <= *held {
            return true;
        }
        if !try_charge(budget, bytes - *held) {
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
    /// of the sweep, so a fill that recovered is made again with the horizontal sweep, and that
    /// one is kept even if it recovers too. If the horizontal fill does not complete (lyon fails,
    /// or it needs more vertices or memory than the vertical one held), what it took of the budget
    /// is given back and the vertical fill is made again and kept: lyon is deterministic, so it is
    /// the same fill in the memory the first one held, and its mesh finds the budget as the first
    /// one left it (but for what the page's other chunks took meanwhile): such a refill never costs
    /// a stroke that its vertical fill alone would draw. [`Work::emit`] does the same when the
    /// horizontal fill completes and its mesh does not fit (at most three fills either way), and
    /// gives back what a horizontal fill grew once its mesh is copied.
    fn tessellate(&mut self, path: &Path, corner: u32, endpoints: usize) -> Outcome {
        #[cfg(test)]
        calls::record(
            path.iter()
                .filter(|e| !matches!(e, lyon_tessellation::path::Event::End { .. }))
                .count(),
        );
        let vertical = self.options;
        let outcome = self.fill_once(path, corner, endpoints, &vertical);
        #[cfg(test)]
        if outcome == Outcome::Done {
            sweeps::record(sweeps::Sweep::Vertical, &self.tess, &vertical);
        }
        self.refilled = None;
        if outcome != Outcome::Done || !self.limits.refill {
            return outcome;
        }
        #[cfg(test)]
        let (forced, fail) = sweeps::forced();
        #[cfg(not(test))]
        let (forced, fail) = (false, false);
        if self.exact() && !forced {
            return outcome;
        }
        let horizontal = vertical.with_sweep_orientation(Orientation::Horizontal);
        let size = self.sink.size();
        self.sink.quiet = true;
        let mut outcome = self.fill_once(path, corner, endpoints, &horizontal);
        self.sink.quiet = false;
        if fail {
            outcome = Outcome::Failed;
        }
        #[cfg(test)]
        sweeps::record(sweeps::Sweep::Horizontal(outcome), &self.tess, &horizontal);
        if outcome == Outcome::Done {
            self.refilled = Some(size);
            return outcome;
        }
        self.sink.back_to(size);
        self.fill_once(path, corner, endpoints, &vertical)
    }

    /// Whether lyon's last fill was made without an error recovery. A vertex moved onto an edge
    /// is not counted: that is lyon's designed tolerance (a vertex within half the tolerance of
    /// an edge is taken to lie on it, so whatever it covers twice or leaves out lies that close to
    /// the edge), and not a sign of trouble here: since fold discs are circumscribed and start a
    /// quarter step past the normal, every outline offset point lies about a quarter tolerance
    /// inside a disc's edge, and lyon snaps it there in nearly every fill (G20 round 4).
    fn exact(&self) -> bool {
        self.tess.recoveries() == 0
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
                // panic. Start from a fresh tessellator; the piece is left out, unless this was
                // the horizontal refill: then its vertical fill is made again and kept.
                if self.sink.quiet {
                    tracing::warn!(
                        "outline tessellation panicked in a refill; the stroke is drawn with its \
                         first fill"
                    );
                } else {
                    tracing::warn!("outline tessellation panicked; the stroke is not drawn");
                }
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

    /// Copies the fill [`Work::tessellate`] just made of `path` into `out`. A horizontal refill may
    /// hold more memory than the vertical fill did (in the sink, and in the id map its copy
    /// charges): that is given back as soon as it is copied, so it costs no later stroke or piece,
    /// and when the budget refuses its copy, [`Work::emit_vertical`] goes back to the vertical fill.
    /// A kept fill that lyon recovered in is counted, to be logged once for the stroke. False, and
    /// the ink marked truncated, when the budget refuses.
    fn emit(&mut self, path: &Path, corner: u32, endpoints: usize, out: &mut Out) -> bool {
        let held_remap = self.held_remap;
        let refilled = self.refilled.take();
        let mut ok = self.copy(out);
        if let Some(size) = refilled {
            self.sink.back_to(size);
            if self.held_remap > held_remap {
                self.remap = Vec::new();
                refund(&self.budget, self.held_remap - held_remap);
                self.held_remap = held_remap;
            }
            if !ok {
                ok = self.emit_vertical(path, corner, endpoints, out);
            }
        }
        if !ok {
            mark_truncated(&self.budget);
        } else if !self.exact() {
            self.inexact = self.inexact.saturating_add(1);
        }
        ok
    }

    /// Makes the vertical fill of `path` again and copies it into `out`: the sink, the id map and
    /// the runs are as that fill first left them, so its copy fits if it would have without a refill
    /// (but for what the page's other chunks took meanwhile).
    #[cold]
    #[inline(never)]
    fn emit_vertical(&mut self, path: &Path, corner: u32, endpoints: usize, out: &mut Out) -> bool {
        let vertical = self.options;
        let outcome = self.fill_once(path, corner, endpoints, &vertical);
        #[cfg(test)]
        sweeps::record(sweeps::Sweep::VerticalAgain, &self.tess, &vertical);
        outcome == Outcome::Done && self.copy(out)
    }

    /// Copies the sink's fill into `out`, charging the id map first when the fill has to be cut (a
    /// fill that fits one mesh needs none). False, with `out` as it was and the ink not marked
    /// truncated, when the budget refuses.
    fn copy(&mut self, out: &mut Out) -> bool {
        let bytes = self.sink.vertices.len() as u64 * REMAP_BYTES_PER_VERTEX;
        (out.fits(&self.sink) || Work::try_hold(&self.budget, &mut self.held_remap, bytes))
            && out.append(&self.sink, &mut self.remap)
    }

    /// An erase area: one closed polygon through its points, filled nonzero. One with more points
    /// than a call takes is thinned before its path is built to its first point, every `step`-th
    /// point after it and its last, so it fits: a dense lasso loses detail finer than `step` point
    /// spacings instead of not erasing at all. False when the budget refuses.
    fn area(&mut self, g: &StrokeGeom, out: &mut Out) -> bool {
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
        match self.tessellate(&path, corner(CORNER_FILL, g.grain), kept) {
            Outcome::Done => self.emit(&path, corner(CORNER_FILL, g.grain), kept, out),
            Outcome::Budget => false,
            Outcome::TooLarge => {
                tracing::debug!(kept, "erase area too complex for one mesh; not drawn");
                true
            }
            Outcome::Failed => {
                tracing::debug!(kept, "erase area not tessellated; not drawn");
                true
            }
        }
    }

    /// A translucent stroke: simplified, offset, capped, discs at folds, filled nonzero by one
    /// lyon call (pieces only past the call bounds). False when the budget refuses.
    fn stroke(&mut self, g: &StrokeGeom, out: &mut Out) -> bool {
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
                    if !self.emit(&path, grain, n, out) {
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
            Outcome::Done => self.emit(&path, grain, n, out),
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
/// other corner µm from a cap corner. lyon snaps a crossing near an edge's end onto that end (3.2e-5
/// in 1.0.23; the vendored copy also within 4·m·`f32::EPSILON` per axis at magnitude m, a few f32
/// steps), which could lead to its `IncorrectActiveEdgeOrder` recovery and holes or double cover
/// (G20 soak). The quarter step keeps every corner a quarter step off the offset points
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
            quiet: false,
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

        /// Random walks with sharp turns, back-tracking and tapering radii: the fill covers no
        /// 0.25 grid cell twice whose centre lies farther than lyon's tolerance from the outline it
        /// was given ([`fault_counts`]; lyon takes a vertex within half its tolerance of an edge to
        /// lie on it, and may cover that sliver twice: its designed tolerance, accepted in G20; the
        /// soak saw it in 1 of 40,000 walks), leaves no hole within `r_min − 0.75` of the
        /// centreline (the brief's margin, three tolerances), never reaches further than
        /// [`reach_bound`] from it, and is a valid mesh.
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
            let (v, ix, _) = fill_all(g.clone(), tol);
            proptest::prop_assert!(!v.is_empty() && ix.len() % 3 == 0);
            proptest::prop_assert!(ix.iter().all(|&i| (i as usize) < v.len()));
            let (_, holes, _) = coverage_fast(&v, &wide(&ix), &pts, r0, 0.25);
            proptest::prop_assert_eq!(holes, 0);
            // Cell centres, not the corners of the overlaps: lyon's vertices all lie on the outline,
            // so a triangle drawn twice or inside another has its corners there however deep it is.
            let f = fault_counts(&g, tol, reach, Limits::DEFAULT);
            proptest::prop_assert_eq!(f.twice, 0, "{:?}", f);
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

    mod fill_checks;
    use fill_checks::{
        SplitMix, fault_counts, monotone_polygon, polygon_fill_faults, subpath_points,
    };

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
}

#[cfg(test)]
mod sweeps;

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
