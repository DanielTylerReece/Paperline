// SPDX-License-Identifier: AGPL-3.0-or-later
//! `MeshBuilder`: one layer's ink meshes in draw order, split before 16-bit indices overflow.
//! Capsule quads by Task C5; outline fills (in `outline.rs`) and the memory budget by C6.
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

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::geom::Rect;
use crate::ink::{Blend, InkMesh, InkVertex, MAX_MESH_VERTICES, corner, outline};
use crate::pens::InkClass;
use crate::pens::models::{Seg, StrokeGeom};

/// Vertices of the whole capsule quads one mesh holds: 16,383 quads (65,532 vertices).
const QUAD_VERTICES: usize = MAX_MESH_VERTICES / 4 * 4;
/// Indices of those quads.
const QUAD_INDICES: usize = QUAD_VERTICES / 4 * 6;

/// Bytes of mesh memory a page's ink may hold (Task C6): the capacity of every vertex, index,
/// highlight and image list plus one [`InkMesh`] header per mesh. Shared by every builder of one
/// [`crate::ink::tessellate_page`] call; a builder from [`MeshBuilder::new`] has no limit.
pub(crate) struct InkBudget {
    left: AtomicU64,
    truncated: AtomicBool,
}

impl InkBudget {
    /// A budget of `bytes`.
    pub(crate) fn new(bytes: u64) -> Arc<InkBudget> {
        Arc::new(InkBudget {
            left: AtomicU64::new(bytes),
            truncated: AtomicBool::new(false),
        })
    }

    /// Takes `bytes`; false, taking nothing, when fewer are left.
    fn take(&self, bytes: u64) -> bool {
        self.left
            .try_update(Ordering::AcqRel, Ordering::Acquire, |left| {
                left.checked_sub(bytes)
            })
            .is_ok()
    }

    /// Takes `bytes` for something that must be kept (one mesh header); false, and the ink is
    /// marked truncated, when fewer are left.
    pub(crate) fn charge(&self, bytes: u64) -> bool {
        let ok = self.take(bytes);
        if !ok {
            self.mark_truncated();
        }
        ok
    }

    /// Gives back `bytes` that were taken.
    pub(crate) fn refund(&self, bytes: u64) {
        // Saturating: a refund never exceeds what was taken, so this never really clamps.
        self.left
            .update(Ordering::AcqRel, Ordering::Acquire, |left| {
                left.saturating_add(bytes)
            });
    }

    /// Records that something was left out (budget or memory exhausted).
    pub(crate) fn mark_truncated(&self) {
        self.truncated.store(true, Ordering::Release);
    }

    /// True once anything was left out.
    pub(crate) fn truncated(&self) -> bool {
        self.truncated.load(Ordering::Acquire)
    }

    /// Makes room in `list` for `additional` more items, never past `limit` items: doubles the
    /// capacity when the budget allows, else grows to exactly what is needed, and takes the
    /// capacity it adds from the budget. False (and the ink marked truncated) when neither the
    /// budget nor the allocator can give that much, or the result would pass `limit`.
    pub(crate) fn grow<T>(&self, list: &mut Vec<T>, additional: usize, limit: usize) -> bool {
        let ok = self.try_grow(list, additional, limit);
        if !ok {
            self.mark_truncated();
        }
        ok
    }

    /// [`InkBudget::grow`] without the mark.
    fn try_grow<T>(&self, list: &mut Vec<T>, additional: usize, limit: usize) -> bool {
        let (len, cap) = (list.len(), list.capacity());
        let Some(need) = len.checked_add(additional).filter(|&n| n <= limit) else {
            return false;
        };
        if need <= cap {
            return true;
        }
        let doubled = cap.saturating_mul(2).max(need).min(limit);
        (doubled > need && self.reserve(list, doubled)) || self.reserve(list, need)
    }

    /// Grows `list`'s capacity to `target` items when the budget and the allocator both allow it.
    fn reserve<T>(&self, list: &mut Vec<T>, target: usize) -> bool {
        let (len, cap) = (list.len(), list.capacity());
        let size = std::mem::size_of::<T>() as u64;
        let bytes = target.saturating_sub(cap) as u64 * size;
        if !self.take(bytes) {
            return false;
        }
        if list.try_reserve_exact(target.saturating_sub(len)).is_err() {
            self.refund(bytes);
            return false;
        }
        // The allocator may round up: count what it really gave, even past the budget (bytes).
        let extra = list.capacity().saturating_sub(target) as u64 * size;
        if extra > 0 {
            self.left
                .update(Ordering::AcqRel, Ordering::Acquire, |left| {
                    left.saturating_sub(extra)
                });
        }
        true
    }

    /// Releases a list's spare capacity when it exceeds a quarter of its length (geometric growth
    /// can leave up to half of it unused) and gives it back to the budget; a nearly full list is
    /// kept as it is.
    pub(crate) fn trim<T>(&self, list: &mut Vec<T>) {
        let (len, cap) = (list.len(), list.capacity());
        if cap - len > len / 4 {
            self.cut(list, len);
        }
    }

    /// Cuts `list`'s capacity back to `capacity` items, but to no fewer than it holds, and gives
    /// the rest back to the budget.
    fn cut<T>(&self, list: &mut Vec<T>, capacity: usize) {
        let cap = list.capacity();
        list.shrink_to(capacity);
        let freed = cap.saturating_sub(list.capacity());
        self.refund(freed as u64 * std::mem::size_of::<T>() as u64);
    }

    /// Drops `list`, giving its capacity back.
    pub(crate) fn release<T>(&self, list: Vec<T>) {
        self.refund(list.capacity() as u64 * std::mem::size_of::<T>() as u64);
    }
}

/// What a run's lists count against: one page's shared budget, or nothing (a builder from
/// [`MeshBuilder::new`]: bounded only by its strokes, and costing nothing to make).
pub(crate) type Budget = Option<Arc<InkBudget>>;

/// [`InkBudget::grow`], or without a budget the same growth bounded only by `limit` and memory.
/// Without a budget a refusal is logged here (a budgeted page logs once, at its end).
pub(crate) fn grow<T>(budget: &Budget, list: &mut Vec<T>, additional: usize, limit: usize) -> bool {
    if let Some(b) = budget {
        return b.grow(list, additional, limit);
    }
    let (len, cap) = (list.len(), list.capacity());
    let Some(need) = len.checked_add(additional).filter(|&n| n <= limit) else {
        return false;
    };
    if need <= cap {
        return true;
    }
    let target = cap.saturating_mul(2).max(need).min(limit);
    let ok =
        list.try_reserve_exact(target - len).is_ok() || list.try_reserve_exact(need - len).is_ok();
    if !ok {
        tracing::warn!("no memory for an ink mesh; the rest of the stroke is not drawn");
    }
    ok
}

/// [`grow`] for memory whose refusal the caller answers for ([`mark_truncated`], or a fallback): the
/// ink is not marked truncated.
pub(crate) fn try_grow<T>(
    budget: &Budget,
    list: &mut Vec<T>,
    additional: usize,
    limit: usize,
) -> bool {
    match budget {
        Some(b) => b.try_grow(list, additional, limit),
        None => grow(budget, list, additional, limit),
    }
}

/// [`InkBudget::cut`], or without a budget the same cut.
pub(crate) fn cut<T>(budget: &Budget, list: &mut Vec<T>, capacity: usize) {
    match budget {
        Some(b) => b.cut(list, capacity),
        None => list.shrink_to(capacity),
    }
}

/// [`InkBudget::trim`], or without a budget the same trim.
pub(crate) fn trim<T>(budget: &Budget, list: &mut Vec<T>) {
    match budget {
        Some(b) => b.trim(list),
        None => {
            if list.capacity() - list.len() > list.len() / 4 {
                list.shrink_to_fit();
            }
        }
    }
}

/// Drops `list`, giving its capacity back to the budget if there is one.
pub(crate) fn release<T>(budget: &Budget, list: Vec<T>) {
    if let Some(b) = budget {
        b.release(list);
    }
}

/// [`InkBudget::charge`]; always true without a budget.
pub(crate) fn charge(budget: &Budget, bytes: u64) -> bool {
    budget.as_ref().is_none_or(|b| b.charge(bytes))
}

/// [`charge`] for memory whose refusal has a fallback: a refusal takes nothing and does not mark
/// the ink truncated (the horizontal refill of a fill, `outline::Work::tessellate`). Always true
/// without a budget.
pub(crate) fn try_charge(budget: &Budget, bytes: u64) -> bool {
    budget.as_ref().is_none_or(|b| b.take(bytes))
}

/// Records that something was left out (nothing without a budget).
pub(crate) fn mark_truncated(budget: &Budget) {
    if let Some(b) = budget {
        b.mark_truncated();
    }
}

/// True once the budget left something out; never without one.
pub(crate) fn truncated(budget: &Budget) -> bool {
    budget.as_ref().is_some_and(|b| b.truncated())
}

/// Gives back `bytes` taken by [`charge`] (nothing without a budget).
pub(crate) fn refund(budget: &Budget, bytes: u64) {
    if let Some(b) = budget {
        b.refund(bytes);
    }
}

/// Budget bytes of a queued stroke: its segment list, held until `outline::fill` draws it.
pub(crate) fn queued_bytes(g: &StrokeGeom) -> u64 {
    g.segs.capacity() as u64 * std::mem::size_of::<Seg>() as u64
}

/// Accumulates one layer's meshes in draw order (spec §8.4: per page, layer and chunk).
pub struct MeshBuilder {
    layer: u8,
    tolerance: f32,
    epoch: u64,
    open: Option<Run>,
    done: Vec<InkMesh>,
    /// Segment list lent to pen models for capsule strokes, kept between strokes; its capacity
    /// counts against the budget (taken in [`MeshBuilder::scratch_for`], given back by `finish`).
    scratch: Vec<Seg>,
    /// Memory this builder's meshes may hold (shared by a page's builders); `None` = unbounded.
    budget: Budget,
    /// Strokes handed to the builder so far, of any kind.
    strokes: u64,
}

/// The mesh being filled: class and blend fixed; translucent geometry is kept until `finish`.
pub(crate) struct Run {
    pub(crate) class: InkClass,
    pub(crate) blend: Blend,
    pub(crate) vertices: Vec<InkVertex>,
    pub(crate) indices: Vec<u16>,
    pub(crate) bbox: Option<Rect>,
    pub(crate) pending: Vec<StrokeGeom>,
    /// Further meshes `outline::fill` produced when this one filled up, in draw order.
    pub(crate) overflow: Vec<Run>,
    /// Where the run's list capacity is counted (`None`: nowhere).
    pub(crate) budget: Budget,
}

impl MeshBuilder {
    /// An empty builder for layer `layer`; `tolerance` (page units) is the outline flattening
    /// tolerance, `epoch` the view epoch every mesh is stamped with. Its meshes are bounded only by
    /// the strokes it is given; [`crate::ink::tessellate_page`] bounds a whole page.
    pub fn new(layer: u8, tolerance: f32, epoch: u64) -> MeshBuilder {
        MeshBuilder::build(layer, tolerance, epoch, None)
    }

    /// A builder whose meshes count against `budget` (one page's builders share one).
    pub(crate) fn with_budget(
        layer: u8,
        tolerance: f32,
        epoch: u64,
        budget: Arc<InkBudget>,
    ) -> MeshBuilder {
        MeshBuilder::build(layer, tolerance, epoch, Some(budget))
    }

    fn build(layer: u8, tolerance: f32, epoch: u64, budget: Budget) -> MeshBuilder {
        MeshBuilder {
            layer,
            tolerance,
            epoch,
            open: None,
            done: Vec::new(),
            scratch: Vec::new(),
            budget,
            strokes: 0,
        }
    }

    /// Meshes closed so far (the one being filled is not counted).
    pub fn mesh_count(&self) -> u32 {
        u32::try_from(self.done.len()).unwrap_or(u32::MAX)
    }

    /// Strokes handed to the builder so far (a pen model that draws nothing adds none).
    pub(crate) fn strokes(&self) -> u64 {
        self.strokes
    }

    /// Closes the mesh being filled and returns every mesh in draw order.
    pub fn finish(mut self) -> Vec<InkMesh> {
        if let Some(run) = self.open.take() {
            self.close_run(run);
        }
        release(&self.budget, std::mem::take(&mut self.scratch));
        self.done
    }

    /// Appends one capsule quad per segment of `g` (spec §8.4 vertex contract): four vertices with
    /// the segment's ends, radii and colour and `corner = index | grain << 8`, indices
    /// `[b, b+1, b+2, b+2, b+1, b+3]`. A mesh is closed before it would pass 65,535 vertices. When
    /// the budget (or memory) runs out the rest of the stroke is left out.
    pub(crate) fn push_capsules(&mut self, g: &StrokeGeom) {
        self.strokes += 1;
        let mut run = self.run_for(g, false);
        let [c0, c1, c2, c3] = [0, 1, 2, 3].map(|i| corner(i, g.grain));
        let mut lo = [f32::INFINITY; 2];
        let mut hi = [f32::NEG_INFINITY; 2];
        for (done, s) in g.segs.iter().enumerate() {
            if run.vertices.len() + 4 > QUAD_VERTICES {
                grow_bbox(&mut run.bbox, lo, hi);
                (lo, hi) = ([f32::INFINITY; 2], [f32::NEG_INFINITY; 2]);
                self.close_run(run);
                run = Run::new(g.class, g.blend, &self.budget);
            }
            if (run.vertices.len() + 4 > run.vertices.capacity()
                || run.indices.len() + 6 > run.indices.capacity())
                && !reserve(&mut run, g.segs.len() - done)
            {
                break;
            }
            let Ok(b) = u16::try_from(run.vertices.len()) else {
                break;
            };
            let v = |corner| InkVertex {
                p0: s.p0,
                p1: s.p1,
                r0: s.r0,
                r1: s.r1,
                rgba: s.rgba,
                corner,
            };
            run.vertices
                .extend_from_slice(&[v(c0), v(c1), v(c2), v(c3)]);
            run.indices
                .extend_from_slice(&[b, b + 1, b + 2, b + 2, b + 1, b + 3]);
            let r = s.r0.max(s.r1);
            let ([x0, y0], [x1, y1]) = (s.p0, s.p1);
            lo = [lo[0].min(x0.min(x1) - r), lo[1].min(y0.min(y1) - r)];
            hi = [hi[0].max(x0.max(x1) + r), hi[1].max(y0.max(y1) + r)];
        }
        grow_bbox(&mut run.bbox, lo, hi);
        self.open = Some(run);
    }

    /// Queues a translucent stroke; its outline is tessellated when its run closes. Its segment
    /// list counts against the budget while it waits; one the budget cannot hold is dropped.
    #[cfg(test)]
    pub(crate) fn push_outline(&mut self, g: StrokeGeom) {
        if charge(&self.budget, queued_bytes(&g)) {
            self.queue(g);
        } else {
            self.strokes += 1;
        }
    }

    /// Queues an erase-area polygon; it is filled when its run closes (budgeted like an outline).
    #[cfg(test)]
    pub(crate) fn push_area(&mut self, g: StrokeGeom) {
        self.push_outline(g);
    }

    /// Queues a translucent stroke or an erase area (the run is told apart by `g` itself) whose
    /// segment list came from [`MeshBuilder::segments`], so it is already charged; `outline::fill`
    /// gives the charge back when it has drawn (or left out) the stroke.
    pub(crate) fn queue(&mut self, g: StrokeGeom) {
        self.strokes += 1;
        let mut run = self.run_for(&g, true);
        run.pending.push(g);
        self.open = Some(run);
    }

    /// An empty segment list with room for `points` segments, charged against the budget BEFORE it
    /// is allocated, so a stroke the page cannot hold is refused before any of it is built.
    /// `None` when the budget (or the allocator) refuses: the stroke counts as handed over, and the
    /// budget records that it was left out.
    pub(crate) fn segments(&mut self, points: usize) -> Option<Vec<Seg>> {
        let bytes = (points as u64).saturating_mul(std::mem::size_of::<Seg>() as u64);
        if !charge(&self.budget, bytes) {
            self.strokes += 1;
            return None;
        }
        let mut segs = Vec::new();
        if segs.try_reserve_exact(points).is_err() {
            refund(&self.budget, bytes);
            if let Some(b) = &self.budget {
                b.mark_truncated();
            }
            tracing::warn!(points, "no memory for a stroke's segments; it is not drawn");
            self.strokes += 1;
            return None;
        }
        Some(segs)
    }

    /// Gives back a list from [`MeshBuilder::segments`] that was not queued (its charge with it).
    pub(crate) fn give_back(&mut self, segs: Vec<Seg>) {
        release(&self.budget, segs);
    }

    /// The open run if `g` may join it (same class and blend, and queued strokes only with queued
    /// strokes); otherwise the open run is closed and a new one started.
    fn run_for(&mut self, g: &StrokeGeom, queued: bool) -> Run {
        match self.open.take() {
            Some(run)
                if run.class == g.class
                    && run.blend == g.blend
                    && run.pending.is_empty() != queued =>
            {
                run
            }
            other => {
                if let Some(run) = other {
                    self.close_run(run);
                }
                Run::new(g.class, g.blend, &self.budget)
            }
        }
    }

    /// Tessellates a run's queued strokes (`outline::fill`) and keeps the run, and every further
    /// mesh the fill filled, as meshes in order.
    fn close_run(&mut self, run: Run) {
        if run.pending.is_empty() {
            // Capsules: one mesh, never an overflow.
            self.keep(run);
            return;
        }
        let mut run = outline::fill(run, self.tolerance);
        let overflow = std::mem::take(&mut run.overflow);
        self.keep(run);
        for more in overflow {
            self.keep(more);
        }
    }

    /// Turns a closed run into a mesh if it drew anything and its header fits the budget.
    #[inline]
    fn keep(&mut self, run: Run) {
        let Run {
            class,
            blend,
            mut vertices,
            mut indices,
            bbox,
            budget,
            ..
        } = run;
        if vertices.is_empty() || !charge(&budget, MESH_HEADER) {
            release(&budget, vertices);
            release(&budget, indices);
            return;
        }
        trim(&budget, &mut vertices);
        trim(&budget, &mut indices);
        self.done.push(InkMesh {
            vertices,
            indices,
            bbox: bbox.unwrap_or_default(),
            class,
            layer: self.layer,
            blend,
            epoch: self.epoch,
        });
    }

    /// Lends the reusable segment list to a pen model, with room for `points` segments;
    /// [`MeshBuilder::restore_scratch`] returns it. A list too small is given back and a new one
    /// charged before it is allocated (see [`MeshBuilder::segments`]); `None` when that is refused.
    pub(crate) fn scratch_for(&mut self, points: usize) -> Option<Vec<Seg>> {
        let scratch = std::mem::take(&mut self.scratch);
        if scratch.capacity() >= points {
            return Some(scratch);
        }
        release(&self.budget, scratch);
        self.segments(points)
    }

    /// Takes the segment list back, keeping its allocation (and its charge) for the next capsule
    /// stroke.
    pub(crate) fn restore_scratch(&mut self, mut segs: Vec<Seg>) {
        segs.clear();
        self.scratch = segs;
    }
}

/// Budget bytes one mesh's header takes (the [`InkMesh`] itself, outside its lists).
const MESH_HEADER: u64 = std::mem::size_of::<InkMesh>() as u64;

impl Run {
    /// An empty run whose lists count against `budget`.
    pub(crate) fn new(class: InkClass, blend: Blend, budget: &Budget) -> Run {
        Run {
            class,
            blend,
            vertices: Vec::new(),
            indices: Vec::new(),
            bbox: None,
            pending: Vec::new(),
            overflow: Vec::new(),
            budget: budget.clone(),
        }
    }

    /// A run of queued strokes `geoms`, as a builder hands it to `outline::fill`, with a page's
    /// budget (`crate::ink::PAGE_INK_BUDGET`) already charged for their segment lists.
    #[cfg(test)]
    pub(crate) fn pending(class: InkClass, blend: Blend, geoms: Vec<StrokeGeom>) -> Run {
        let budget = Some(InkBudget::new(crate::ink::PAGE_INK_BUDGET));
        for g in &geoms {
            assert!(
                charge(&budget, queued_bytes(g)),
                "test strokes fit the budget"
            );
        }
        Run {
            pending: geoms,
            ..Run::new(class, blend, &budget)
        }
    }
}

/// Makes room in a capsule run for the next quad, sized for the `segs` quads still to come and
/// grown geometrically across strokes, but never past one mesh: a stroke longer than a mesh does
/// not reserve for its whole length. False when the budget or the allocation refuses.
fn reserve(run: &mut Run, segs: usize) -> bool {
    let len = run.vertices.len();
    let need = len
        .saturating_add(segs.saturating_mul(4))
        .min(QUAD_VERTICES);
    let more = need.saturating_sub(len);
    let index_need = (need / 4 * 6).min(QUAD_INDICES);
    let index_more = index_need.saturating_sub(run.indices.len());
    grow(&run.budget, &mut run.vertices, more, QUAD_VERTICES)
        && grow(&run.budget, &mut run.indices, index_more, QUAD_INDICES)
}

/// Grows `bbox` to cover the box `lo..hi`; an empty box (nothing added) leaves it unchanged.
pub(crate) fn grow_bbox(bbox: &mut Option<Rect>, lo: [f32; 2], hi: [f32; 2]) {
    let ([lx, ly], [hx, hy]) = (lo, hi);
    if !(lx <= hx && ly <= hy) {
        return;
    }
    let [x0, y0, x1, y1] = match *bbox {
        Some(b) => [
            b.x.min(lx),
            b.y.min(ly),
            (b.x + b.w).max(hx),
            (b.y + b.h).max(hy),
        ],
        None => [lx, ly, hx, hy],
    };
    *bbox = Some(Rect {
        x: x0,
        y: y0,
        w: x1 - x0,
        h: y1 - y0,
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ink::{Blend, MAX_MESH_VERTICES};
    use crate::pens::models::{Cap, Seg, StrokeGeom};

    fn chain(n: usize, rgba: u32) -> StrokeGeom {
        let segs = (0..n)
            .map(|i| Seg {
                p0: [i as f32, 0.0],
                p1: [i as f32 + 1.0, 0.0],
                r0: 1.0,
                r1: 2.0,
                rgba,
            })
            .collect();
        StrokeGeom {
            class: InkClass::Capsule,
            blend: Blend::Normal,
            cap: Cap::Round,
            grain: 0.0,
            area: false,
            segs,
        }
    }

    #[test]
    fn each_segment_is_four_vertices_and_six_indices() {
        let mut b = MeshBuilder::new(2, 0.25, 9);
        b.push_capsules(&chain(2, 0x1122_33FF));
        let meshes = b.finish();
        assert_eq!(meshes.len(), 1);
        let m = &meshes[0];
        assert_eq!(
            (m.vertices.len(), m.indices.len(), m.layer, m.epoch, m.class),
            (8, 12, 2, 9, InkClass::Capsule)
        );
        assert_eq!(m.indices, vec![0, 1, 2, 2, 1, 3, 4, 5, 6, 6, 5, 7]);
        assert_eq!(
            m.vertices
                .iter()
                .map(|v| v.corner & 0xFF)
                .collect::<Vec<_>>(),
            vec![0, 1, 2, 3, 0, 1, 2, 3]
        );
        assert!(m.vertices.iter().all(|v| v.rgba == 0x1122_33FF));
        assert_eq!(
            m.bbox,
            Rect {
                x: -2.0,
                y: -2.0,
                w: 6.0,
                h: 4.0
            },
            "each segment box grown by its larger radius (2)"
        );
    }

    #[test]
    fn meshes_split_before_65535_vertices_at_segment_boundaries() {
        let mut b = MeshBuilder::new(0, 0.25, 0);
        b.push_capsules(&chain(20_000, 0xFF));
        let meshes = b.finish();
        assert_eq!(meshes.len(), 2);
        assert_eq!(meshes[0].vertices.len(), 16_383 * 4);
        assert_eq!(meshes[1].vertices.len(), (20_000 - 16_383) * 4);
        assert!(meshes.iter().all(|m| m.vertices.len() <= MAX_MESH_VERTICES
            && m.indices.iter().all(|&i| (i as usize) < m.vertices.len())));
    }

    #[test]
    fn a_change_of_blend_starts_a_new_mesh_and_order_is_kept() {
        let mut b = MeshBuilder::new(0, 0.25, 0);
        b.push_capsules(&chain(1, 0xFF));
        let mut eraser = chain(1, 0xFF);
        eraser.class = InkClass::Eraser;
        eraser.blend = Blend::DestinationOut;
        b.push_capsules(&eraser);
        b.push_capsules(&chain(1, 0xFF));
        assert_eq!(b.mesh_count(), 2, "two closed so far; the third is open");
        let blends: Vec<Blend> = b.finish().iter().map(|m| m.blend).collect();
        assert_eq!(
            blends,
            vec![Blend::Normal, Blend::DestinationOut, Blend::Normal]
        );
    }

    #[test]
    fn an_empty_builder_finishes_empty() {
        assert!(MeshBuilder::new(0, 0.25, 0).finish().is_empty());
    }

    // Tests beyond the brief's four.

    #[test]
    fn vertices_carry_the_segment_and_the_grain() {
        let mut g = chain(1, 0x1122_33FF);
        g.segs[0] = Seg {
            p0: [1.0, 2.0],
            p1: [3.0, 5.0],
            r0: 0.5,
            r1: 0.75,
            rgba: 0xAABB_CCDD,
        };
        g.grain = 0.6;
        let mut b = MeshBuilder::new(0, 0.25, 0);
        b.push_capsules(&g);
        let m = b.finish().remove(0);
        for (i, v) in m.vertices.iter().enumerate() {
            assert_eq!(
                (v.p0, v.p1, v.r0, v.r1, v.rgba),
                ([1.0, 2.0], [3.0, 5.0], 0.5, 0.75, 0xAABB_CCDD)
            );
            assert_eq!(
                v.corner,
                i as u32 | (153 << 8),
                "corner {i}, grain 0.6 → 153"
            );
        }
        assert_eq!(
            m.bbox,
            Rect {
                x: 0.25,
                y: 1.25,
                w: 3.5,
                h: 4.5
            }
        );
    }

    #[test]
    fn a_dot_is_one_quad_boxed_by_its_radius() {
        let mut g = chain(1, 0xFF);
        g.segs[0] = Seg {
            p0: [3.0, 4.0],
            p1: [3.0, 4.0],
            r0: 0.25,
            r1: 0.25,
            rgba: 0xFF,
        };
        let mut b = MeshBuilder::new(0, 0.25, 0);
        b.push_capsules(&g);
        let m = b.finish().remove(0);
        assert_eq!((m.vertices.len(), m.indices.len()), (4, 6));
        assert_eq!(
            m.bbox,
            Rect {
                x: 2.75,
                y: 3.75,
                w: 0.5,
                h: 0.5
            }
        );
    }

    #[test]
    fn a_mesh_never_reserves_past_the_16_bit_limit() {
        let idx_limit = MAX_MESH_VERTICES / 4 * 6;
        // Positive control: a list grown push by push to 16,383 quads reserves past the limit, so
        // the capacity checks below can see an unbounded reservation.
        let mut naive: Vec<InkVertex> = Vec::new();
        for _ in 0..16_383 * 4 {
            naive.push(InkVertex {
                p0: [0.0; 2],
                p1: [0.0; 2],
                r0: 0.0,
                r1: 0.0,
                rgba: 0,
                corner: 0,
            });
        }
        assert!(naive.capacity() > MAX_MESH_VERTICES);
        // One stroke longer than a mesh: its reservation is clamped to one mesh.
        let mut b = MeshBuilder::new(0, 0.25, 0);
        b.push_capsules(&chain(20_000, 0xFF));
        // Many one-segment strokes: the geometric growth is clamped too.
        for _ in 0..20_000 {
            b.push_capsules(&chain(1, 0xFF));
        }
        let meshes = b.finish();
        assert_eq!(
            meshes.iter().map(|m| m.vertices.len() / 4).sum::<usize>(),
            40_000
        );
        assert_eq!(
            meshes.len(),
            3,
            "full meshes: 16,383 + 16,383 + 7,234 quads"
        );
        for m in &meshes {
            assert!(
                m.vertices.capacity() <= MAX_MESH_VERTICES,
                "vertex capacity {}",
                m.vertices.capacity()
            );
            assert!(
                m.indices.capacity() <= idx_limit,
                "index capacity {}",
                m.indices.capacity()
            );
            // A finished mesh wastes at most a quarter of its length.
            assert!(m.vertices.capacity() - m.vertices.len() <= m.vertices.len() / 4);
            assert!(m.indices.capacity() - m.indices.len() <= m.indices.len() / 4);
        }
    }

    #[test]
    fn outlines_and_areas_queue_in_runs_of_one_class_and_blend() {
        let translucent = |blend| {
            let mut g = chain(2, 0xFF);
            g.class = InkClass::Translucent;
            g.blend = blend;
            g
        };
        let mut area = chain(3, 0xFF);
        area.class = InkClass::Eraser;
        area.blend = Blend::DestinationOut;
        area.area = true;
        let mut b = MeshBuilder::new(0, 0.25, 0);
        b.push_outline(translucent(Blend::Multiply));
        b.push_outline(translucent(Blend::Multiply));
        let pending =
            |b: &MeshBuilder| b.open.as_ref().map(|r| (r.class, r.blend, r.pending.len()));
        assert_eq!(
            pending(&b),
            Some((InkClass::Translucent, Blend::Multiply, 2)),
            "same blend: one run"
        );
        b.push_outline(translucent(Blend::GrainPencil));
        assert_eq!(
            pending(&b),
            Some((InkClass::Translucent, Blend::GrainPencil, 1)),
            "new blend: new run"
        );
        b.push_area(area.clone());
        assert_eq!(
            pending(&b),
            Some((InkClass::Eraser, Blend::DestinationOut, 1))
        );
        b.push_area(area);
        assert_eq!(
            pending(&b),
            Some((InkClass::Eraser, Blend::DestinationOut, 2))
        );
        // A capsule closes the queued run, and a queued stroke closes a capsule run.
        b.push_capsules(&chain(1, 0xFF));
        assert_eq!(pending(&b), Some((InkClass::Capsule, Blend::Normal, 0)));
        b.push_outline(translucent(Blend::Multiply));
        assert_eq!(
            pending(&b),
            Some((InkClass::Translucent, Blend::Multiply, 1))
        );
        // Counted by the capsule vertex contract, so outline meshes (Task C6) do not change it.
        assert_eq!(capsule_meshes(&b.done).len(), 1, "the capsule run closed");
        // Eraser capsules and erase areas share class and blend, yet never share a run.
        let mut eraser = chain(1, 0xFF);
        eraser.class = InkClass::Eraser;
        eraser.blend = Blend::DestinationOut;
        let mut area = eraser.clone();
        area.area = true;
        b.push_capsules(&eraser);
        b.push_area(area);
        assert_eq!(
            capsule_meshes(&b.done).len(),
            2,
            "the eraser capsule run closed when the area came"
        );
        assert_eq!(
            pending(&b),
            Some((InkClass::Eraser, Blend::DestinationOut, 1))
        );
        assert!(b.open.as_ref().is_some_and(|r| r.vertices.is_empty()));
        b.push_capsules(&eraser);
        assert_eq!(
            pending(&b),
            Some((InkClass::Eraser, Blend::DestinationOut, 0)),
            "and the area run closed for the capsule"
        );
    }

    fn view(line: &pl_format::rm::blocks::Line) -> pl_format::rm::scene::LineView<'_> {
        pl_format::rm::scene::LineView {
            id: pl_format::crdt::CrdtId {
                author: 1,
                counter: 9,
            },
            line,
            anchor: None,
        }
    }

    fn stroke(tool: u32, n: u16) -> pl_format::rm::blocks::Line {
        let points = (0..n)
            .map(|i| pl_format::rm::blocks::Point {
                x: f32::from(i),
                y: f32::from(i % 5),
                speed: 30,
                width: 40,
                direction: 7,
                pressure: 180,
            })
            .collect();
        pl_format::rm::blocks::Line {
            tool,
            color: 0,
            thickness_scale: 2.0,
            starting_length: 0.0,
            points,
            argb: None,
            move_id: None,
        }
    }

    #[test]
    fn pen_models_route_capsules_outlines_and_areas() {
        let reg = crate::pens::PenRegistry::builtin();
        let ballpoint = stroke(15, 10);
        let mut b = MeshBuilder::new(1, 0.25, 4);
        reg.model(15).unwrap().emit(&view(&ballpoint), &mut b);
        // The capsules are exactly the pen's geometry.
        let g = reg.geometry(&ballpoint).unwrap();
        let mut expect = MeshBuilder::new(1, 0.25, 4);
        expect.push_capsules(&g);
        reg.model(18).unwrap().emit(&view(&stroke(18, 4)), &mut b);
        assert_eq!(
            b.open.as_ref().map(|r| (r.blend, r.pending.len())),
            Some((Blend::Multiply, 1))
        );
        reg.model(8).unwrap().emit(&view(&stroke(8, 4)), &mut b);
        assert_eq!(
            b.open
                .as_ref()
                .map(|r| (r.class, r.pending.first().map(|g| g.area))),
            Some((InkClass::Eraser, Some(true)))
        );
        // The ballpoint mesh comes first (draw order) and is the only capsule mesh; whatever the
        // queued strokes become (Task C6) follows it.
        let meshes = b.finish();
        assert_eq!(capsule_meshes(&meshes), expect.finish());
        assert_eq!(meshes[0].vertices.len(), 9 * 4);
        assert_eq!(meshes[0].class, InkClass::Capsule);
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig { cases: 64, ..proptest::prelude::ProptestConfig::default() })]

        /// Arbitrary lines of every tool id (NaN, infinite and huge finite coordinates, any
        /// thickness, colour and point fields), emitted `copies` times into one builder (often past
        /// one mesh): no panic; every mesh within the 16-bit limit with whole triangles and valid
        /// indices; capsule buffers never reserved past one mesh; exactly one quad per capsule
        /// segment, with finite ends and bounded radii; a scratch list no longer than the longest
        /// line.
        #[test]
        fn any_lines_emit_into_bounded_valid_meshes(
            raw in proptest::collection::vec(
                (
                    0u32..32,
                    0u32..20,
                    proptest::option::of(proptest::prelude::any::<u32>()),
                    proptest::num::f64::ANY,
                    proptest::collection::vec(
                        (proptest::num::f32::ANY, proptest::num::f32::ANY, proptest::prelude::any::<u16>(),
                         proptest::prelude::any::<u16>(), proptest::prelude::any::<u8>(), proptest::prelude::any::<u8>()),
                        0..48,
                    ),
                ),
                1..6,
            ),
            copies in 1usize..1200,
        ) {
            let lines: Vec<pl_format::rm::blocks::Line> = raw
                .into_iter()
                .map(|(tool, color, argb, thickness, pts)| pl_format::rm::blocks::Line {
                    tool,
                    color,
                    thickness_scale: thickness,
                    starting_length: 0.0,
                    points: pts
                        .into_iter()
                        .map(|(x, y, speed, width, direction, pressure)| pl_format::rm::blocks::Point { x, y, speed, width, direction, pressure })
                        .collect(),
                    argb,
                    move_id: None,
                })
                .collect();
            let reg = crate::pens::PenRegistry::builtin();
            // Capsule segments one pass adds: capsule pens and the plain eraser, not outlines or areas.
            let quads: usize = lines
                .iter()
                .filter_map(|l| reg.geometry(l))
                .filter(|g| g.class != InkClass::Translucent && !g.area)
                .map(|g| g.segs.len())
                .sum();
            let mut b = MeshBuilder::new(3, 0.25, 7);
            for _ in 0..copies {
                for l in &lines {
                    if let Some(m) = reg.model(l.tool) {
                        m.emit(&view(l), &mut b);
                    }
                }
            }
            let longest = lines.iter().map(|l| l.points.len()).max().unwrap_or(0);
            proptest::prop_assert!(b.scratch.capacity() <= longest, "scratch {} > {}", b.scratch.capacity(), longest);
            let meshes = b.finish();
            for m in &meshes {
                proptest::prop_assert!(m.vertices.len() <= MAX_MESH_VERTICES);
                proptest::prop_assert_eq!(m.indices.len() % 3, 0);
                proptest::prop_assert!(m.indices.iter().all(|&i| usize::from(i) < m.vertices.len()));
                proptest::prop_assert_eq!((m.layer, m.epoch), (3, 7));
            }
            let capsules = capsule_meshes(&meshes);
            let half_max = crate::pens::models::MAX_WIDTH / 2.0;
            for m in &capsules {
                proptest::prop_assert!(m.vertices.capacity() <= MAX_MESH_VERTICES);
                proptest::prop_assert!(m.indices.capacity() <= MAX_MESH_VERTICES / 4 * 6);
                proptest::prop_assert_eq!(m.indices.len(), m.vertices.len() / 4 * 6);
                for v in &m.vertices {
                    proptest::prop_assert!(v.p0.iter().chain(&v.p1).all(|c| c.is_finite()));
                    proptest::prop_assert!(v.r0 >= 0.25 && v.r0 <= half_max && v.r1 >= 0.25 && v.r1 <= half_max);
                }
            }
            proptest::prop_assert_eq!(capsules.iter().map(|m| m.vertices.len()).sum::<usize>(), 4 * quads * copies);
        }
    }

    /// The meshes made of capsule quads (every vertex's corner byte 0..=3): what C5 draws, not
    /// the outline fills C6 adds.
    fn capsule_meshes(meshes: &[InkMesh]) -> Vec<InkMesh> {
        meshes
            .iter()
            .filter(|m| {
                m.vertices
                    .iter()
                    .all(|v| v.corner & 0xFF < crate::ink::CORNER_FILL)
            })
            .cloned()
            .collect()
    }

    #[test]
    fn a_fixture_ballpoint_page_emits_every_stroke_into_one_mesh() {
        // The page the `mesh_builder_*` bench cases use: 100 strokes of 100 points.
        let file =
            pl_format::rm::file::RmFile::parse(&pl_format::fixtures::pen_page(1, 15, 100, 100))
                .unwrap();
        let scene = file.scene().unwrap();
        let reg = crate::pens::PenRegistry::builtin();
        let mut b = MeshBuilder::new(0, 0.25, 0);
        for item in &scene.layers()[0].items {
            if let pl_format::rm::scene::ItemView::Line(line) = item {
                reg.model(line.line.tool).unwrap().emit(line, &mut b);
            }
        }
        let meshes = b.finish();
        assert_eq!(meshes.len(), 1);
        assert_eq!(
            (meshes[0].vertices.len(), meshes[0].indices.len()),
            (100 * 99 * 4, 100 * 99 * 6)
        );
    }

    #[test]
    fn a_queued_stroke_does_not_keep_the_capsule_scratch_list() {
        let reg = crate::pens::PenRegistry::builtin();
        let mut b = MeshBuilder::new(0, 0.25, 0);
        reg.model(15)
            .unwrap()
            .emit(&view(&stroke(15, 10_000)), &mut b);
        // Positive control: the long capsule stroke left a large reusable list behind.
        assert!(b.scratch.capacity() >= 9_999);
        reg.model(18).unwrap().emit(&view(&stroke(18, 3)), &mut b);
        let queued = b
            .open
            .as_ref()
            .and_then(|r| r.pending.first())
            .map(|g| g.segs.capacity());
        assert!(
            queued.is_some_and(|c| c <= 3),
            "queued stroke holds {queued:?} segments of capacity"
        );
        assert!(
            b.scratch.capacity() >= 9_999,
            "the list stays with the builder"
        );
    }

    // Task C6: the memory budget.

    fn left(b: &InkBudget) -> u64 {
        b.left.load(Ordering::Acquire)
    }

    #[test]
    fn the_budget_grows_lists_by_doubling_charges_their_capacity_and_refunds_trims() {
        let budget = InkBudget::new(1000);
        let mut list: Vec<u64> = Vec::new();
        assert!(budget.grow(&mut list, 10, 100));
        assert_eq!((list.capacity(), left(&budget)), (10, 1000 - 80));
        list.extend([0; 10]);
        // Doubled to 20: 10 more items, 80 bytes.
        assert!(budget.grow(&mut list, 1, 100));
        assert_eq!((list.capacity(), left(&budget)), (20, 840));
        // 105 more would pass the limit of 100 items: refused, nothing taken, marked truncated.
        assert!(!budget.truncated());
        assert!(!budget.grow(&mut list, 95, 100));
        assert_eq!((list.capacity(), left(&budget)), (20, 840));
        assert!(budget.truncated());
        // From empty: 200 items (1,600 bytes) cannot be had; 120 (960 bytes) can.
        let other = InkBudget::new(1000);
        let mut big: Vec<u64> = Vec::with_capacity(0);
        assert!(!other.grow(&mut big, 200, 1000), "1,600 bytes > 1,000");
        assert_eq!((big.capacity(), left(&other)), (0, 1000));
        assert!(other.grow(&mut big, 120, 1000), "960 bytes fit exactly");
        assert_eq!(left(&other), 40);
        // Trim: 10 of 20 used wastes more than a quarter; shrinking refunds 80 bytes.
        budget.trim(&mut list);
        assert_eq!((list.capacity(), left(&budget)), (10, 920));
        budget.release(list);
        assert_eq!(left(&budget), 1000);
    }

    #[test]
    fn when_doubling_does_not_fit_the_budget_grows_to_exactly_what_is_needed() {
        let budget = InkBudget::new(8 * 30);
        let mut list: Vec<u64> = Vec::new();
        assert!(budget.grow(&mut list, 16, 1000));
        list.extend([0; 16]);
        // Doubling to 32 needs 128 more bytes; only 112 are left, so it grows to exactly 17.
        assert!(budget.grow(&mut list, 1, 1000));
        assert_eq!((list.capacity(), left(&budget)), (17, 8 * 30 - 8 * 17));
        assert!(!budget.truncated());
    }

    #[test]
    fn a_builder_over_its_budget_keeps_what_fits_and_never_holds_more() {
        // Positive control: an unbounded builder draws all 1,000 quads.
        let mut b = MeshBuilder::new(0, 0.25, 0);
        b.push_capsules(&chain(1000, 0xFF));
        assert_eq!(
            b.finish().iter().map(|m| m.vertices.len()).sum::<usize>(),
            4000
        );
        // A budget of 300 quads' worth (140 bytes each, headers aside): fewer quads, all valid,
        // and the lists' capacity within the budget.
        let bytes = 300 * 140;
        let budget = InkBudget::new(bytes);
        let mut b = MeshBuilder::with_budget(0, 0.25, 0, Arc::clone(&budget));
        b.push_capsules(&chain(1000, 0xFF));
        for _ in 0..50 {
            b.push_capsules(&chain(10, 0xFF));
        }
        let meshes = b.finish();
        let quads: usize = meshes.iter().map(|m| m.vertices.len() / 4).sum();
        assert!(quads > 0 && quads <= 300, "{quads}");
        let held: u64 = meshes
            .iter()
            .map(|m| {
                m.vertices.capacity() as u64 * 32 + m.indices.capacity() as u64 * 2 + MESH_HEADER
            })
            .sum();
        assert!(held <= bytes, "{held} > {bytes}");
        assert!(budget.truncated());
        assert!(
            meshes
                .iter()
                .all(|m| m.indices.iter().all(|&i| usize::from(i) < m.vertices.len()))
        );
    }

    #[test]
    fn outline_fills_count_against_the_budget_too() {
        let translucent = |n: usize| {
            let mut g = chain(n, 0xFF);
            g.class = InkClass::Translucent;
            g.blend = Blend::Multiply;
            for (i, s) in g.segs.iter_mut().enumerate() {
                // A zigzag, so the outline keeps its points.
                s.p0[1] = (i % 2) as f32 * 3.0;
                s.p1[1] = ((i + 1) % 2) as f32 * 3.0;
            }
            g
        };
        // One stroke's fill, unbounded: the unit of this test.
        let mut b = MeshBuilder::new(0, 0.25, 0);
        b.push_outline(translucent(30));
        let one = b.finish().remove(0);
        let (v1, i1) = (one.vertices.len(), one.indices.len());
        let stroke_bytes = (v1 * 32 + i1 * 2) as u64;
        // Positive control: unbounded, 40 strokes are all drawn.
        let mut b = MeshBuilder::new(0, 0.25, 0);
        for _ in 0..40 {
            b.push_outline(translucent(30));
        }
        let all: usize = b.finish().iter().map(|m| m.vertices.len()).sum();
        assert_eq!(all, 40 * v1);
        // 400 kB: the queued lists, lyon's estimate and the working lists (about 250 kB for these
        // strokes) plus a few fills. Some strokes are drawn, each whole (a fill is kept whole or not
        // at all), the rest are left out, and the meshes hold no more than the budget.
        let _ = stroke_bytes;
        let bytes = 400_000;
        let budget = InkBudget::new(bytes);
        let mut b = MeshBuilder::with_budget(0, 0.25, 0, Arc::clone(&budget));
        for _ in 0..40 {
            b.push_outline(translucent(30));
        }
        let meshes = b.finish();
        let drawn: usize = meshes.iter().map(|m| m.vertices.len()).sum();
        assert!(
            drawn.is_multiple_of(v1) && drawn >= v1 && drawn < 40 * v1,
            "{drawn} of 40 × {v1}"
        );
        let held: u64 = meshes
            .iter()
            .map(|m| {
                m.vertices.capacity() as u64 * 32 + m.indices.capacity() as u64 * 2 + MESH_HEADER
            })
            .sum();
        assert!(held <= bytes, "{held} > {bytes}");
        assert!(budget.truncated());
    }

    #[test]
    fn strokes_counts_every_kind_of_push() {
        let mut b = MeshBuilder::new(0, 0.25, 0);
        b.push_capsules(&chain(2, 0xFF));
        let mut t = chain(2, 0xFF);
        t.class = InkClass::Translucent;
        b.push_outline(t.clone());
        t.area = true;
        b.push_area(t);
        assert_eq!(b.strokes(), 3);
    }

    #[test]
    fn queued_strokes_count_against_the_budget_while_they_wait() {
        let translucent = || {
            let mut g = chain(1000, 0xFF);
            g.class = InkClass::Translucent;
            g.blend = Blend::Multiply;
            g
        };
        let one = queued_bytes(&translucent());
        assert_eq!(one, 1000 * 28, "a segment list of 1,000 segments is 28 kB");
        // Room for ten queued lists: the eleventh and later are dropped, not held.
        let budget = InkBudget::new(10 * one);
        let mut b = MeshBuilder::with_budget(0, 0.25, 0, Arc::clone(&budget));
        for _ in 0..100 {
            b.push_outline(translucent());
        }
        assert_eq!(b.open.as_ref().map(|r| r.pending.len()), Some(10));
        assert!(budget.truncated());
        assert_eq!(budget.left.load(Ordering::Acquire), 0);
        // Positive control: unbounded, all 100 wait for their run to close.
        let mut b = MeshBuilder::new(0, 0.25, 0);
        for _ in 0..100 {
            b.push_outline(translucent());
        }
        assert_eq!(b.open.as_ref().map(|r| r.pending.len()), Some(100));
    }

    #[test]
    fn segment_lists_are_charged_before_they_are_built_and_refused_past_the_budget() {
        let budget = InkBudget::new(10_000);
        let mut b = MeshBuilder::with_budget(0, 0.25, 0, Arc::clone(&budget));
        // 1,000 segments need 28 kB: refused before allocating, and recorded.
        assert!(b.segments(1000).is_none());
        assert!(budget.truncated());
        assert_eq!(left(&budget), 10_000);
        assert_eq!(
            b.strokes(),
            1,
            "a refused stroke still counts as handed over"
        );
        // 100 segments: charged exactly (2,800 B), and given back whole.
        let segs = b.segments(100).unwrap();
        assert_eq!((segs.len(), segs.capacity()), (0, 100));
        assert_eq!(left(&budget), 10_000 - 2_800);
        b.give_back(segs);
        assert_eq!(left(&budget), 10_000);
    }

    #[test]
    fn the_capsule_scratch_list_counts_against_the_budget_until_finish() {
        let budget = InkBudget::new(100_000);
        let mut b = MeshBuilder::with_budget(0, 0.25, 0, Arc::clone(&budget));
        let segs = b.scratch_for(1000).unwrap();
        assert!(segs.capacity() >= 1000);
        assert_eq!(left(&budget), 100_000 - 28_000);
        b.restore_scratch(segs);
        // A shorter stroke reuses the list: nothing more is charged.
        let segs = b.scratch_for(500).unwrap();
        assert_eq!(left(&budget), 100_000 - 28_000);
        b.restore_scratch(segs);
        // A longer one gives the old list back and charges the new one.
        let segs = b.scratch_for(2000).unwrap();
        assert_eq!(left(&budget), 100_000 - 56_000);
        b.restore_scratch(segs);
        // Past the budget: refused, the old list given back.
        assert!(b.scratch_for(5000).is_none());
        assert_eq!(left(&budget), 100_000);
        assert!(b.finish().is_empty());
        assert_eq!(left(&budget), 100_000);
        // finish gives back a list that was kept.
        let mut b = MeshBuilder::with_budget(0, 0.25, 0, Arc::clone(&budget));
        let segs = b.scratch_for(1000).unwrap();
        b.restore_scratch(segs);
        assert_eq!(left(&budget), 100_000 - 28_000);
        b.finish();
        assert_eq!(left(&budget), 100_000);
    }
}
