// SPDX-License-Identifier: AGPL-3.0-or-later
//! `MeshBuilder`: one layer's ink meshes in draw order, split before 16-bit indices overflow.
//! Capsule quads by Task C5; outline fills (in `outline.rs`) by C6.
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

use crate::geom::Rect;
use crate::ink::{Blend, InkMesh, InkVertex, MAX_MESH_VERTICES, corner, outline};
use crate::pens::InkClass;
use crate::pens::models::{Seg, StrokeGeom};

/// Vertices of the whole capsule quads one mesh holds: 16,383 quads (65,532 vertices).
const QUAD_VERTICES: usize = MAX_MESH_VERTICES / 4 * 4;
/// Indices of those quads.
const QUAD_INDICES: usize = QUAD_VERTICES / 4 * 6;

/// Accumulates one layer's meshes in draw order (spec §8.4: per page, layer and chunk).
pub struct MeshBuilder {
    layer: u8,
    tolerance: f32,
    epoch: u64,
    open: Option<Run>,
    done: Vec<InkMesh>,
    /// Segment list lent to pen models for capsule strokes, kept between strokes.
    scratch: Vec<Seg>,
}

/// The mesh being filled: class and blend fixed; translucent geometry is kept until `finish`.
pub(crate) struct Run {
    pub(crate) class: InkClass,
    pub(crate) blend: Blend,
    pub(crate) vertices: Vec<InkVertex>,
    pub(crate) indices: Vec<u16>,
    pub(crate) bbox: Option<Rect>,
    pub(crate) pending: Vec<StrokeGeom>,
}

impl MeshBuilder {
    /// An empty builder for layer `layer`; `tolerance` (page units) is the outline flattening
    /// tolerance, `epoch` the view epoch every mesh is stamped with.
    pub fn new(layer: u8, tolerance: f32, epoch: u64) -> MeshBuilder {
        MeshBuilder {
            layer,
            tolerance,
            epoch,
            open: None,
            done: Vec::new(),
            scratch: Vec::new(),
        }
    }

    /// Meshes closed so far (the one being filled is not counted).
    pub fn mesh_count(&self) -> u32 {
        u32::try_from(self.done.len()).unwrap_or(u32::MAX)
    }

    /// Closes the mesh being filled and returns every mesh in draw order.
    pub fn finish(mut self) -> Vec<InkMesh> {
        if let Some(run) = self.open.take() {
            self.close_run(run);
        }
        self.done
    }

    /// Appends one capsule quad per segment of `g` (spec §8.4 vertex contract): four vertices with
    /// the segment's ends, radii and colour and `corner = index | grain << 8`, indices
    /// `[b, b+1, b+2, b+2, b+1, b+3]`. A mesh is closed before it would pass 65,535 vertices.
    pub(crate) fn push_capsules(&mut self, g: &StrokeGeom) {
        let mut run = self.run_for(g, false);
        let [c0, c1, c2, c3] = [0, 1, 2, 3].map(|i| corner(i, g.grain));
        let mut lo = [f32::INFINITY; 2];
        let mut hi = [f32::NEG_INFINITY; 2];
        for (done, s) in g.segs.iter().enumerate() {
            if run.vertices.len() + 4 > QUAD_VERTICES {
                grow(&mut run.bbox, lo, hi);
                (lo, hi) = ([f32::INFINITY; 2], [f32::NEG_INFINITY; 2]);
                self.close_run(run);
                run = Run::new(g.class, g.blend);
            }
            if (run.vertices.len() + 4 > run.vertices.capacity()
                || run.indices.len() + 6 > run.indices.capacity())
                && !reserve(&mut run, g.segs.len() - done)
            {
                tracing::warn!("no memory for an ink mesh; the rest of the stroke is not drawn");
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
        grow(&mut run.bbox, lo, hi);
        self.open = Some(run);
    }

    /// Queues a translucent stroke; its outline is tessellated when its run closes (Task C6).
    pub(crate) fn push_outline(&mut self, g: StrokeGeom) {
        let mut run = self.run_for(&g, true);
        run.pending.push(g);
        self.open = Some(run);
    }

    /// Queues an erase-area polygon; it is filled when its run closes (Task C6).
    pub(crate) fn push_area(&mut self, g: StrokeGeom) {
        let mut run = self.run_for(&g, true);
        run.pending.push(g);
        self.open = Some(run);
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
                Run::new(g.class, g.blend)
            }
        }
    }

    /// Tessellates a run's queued strokes (Task C6) and keeps it as a mesh if it drew anything.
    fn close_run(&mut self, run: Run) {
        let mut run = if run.pending.is_empty() {
            run
        } else {
            outline::fill(run, self.tolerance)
        };
        if run.vertices.is_empty() {
            return;
        }
        trim(&mut run.vertices);
        trim(&mut run.indices);
        self.done.push(InkMesh {
            vertices: run.vertices,
            indices: run.indices,
            bbox: run.bbox.unwrap_or_default(),
            class: run.class,
            layer: self.layer,
            blend: run.blend,
            epoch: self.epoch,
        });
    }

    /// Lends the reusable segment list to a pen model; [`MeshBuilder::restore_scratch`] returns it.
    pub(crate) fn take_scratch(&mut self) -> Vec<Seg> {
        std::mem::take(&mut self.scratch)
    }

    /// Takes the segment list back, keeping its allocation for the next capsule stroke.
    pub(crate) fn restore_scratch(&mut self, mut segs: Vec<Seg>) {
        segs.clear();
        self.scratch = segs;
    }
}

impl Run {
    fn new(class: InkClass, blend: Blend) -> Run {
        Run {
            class,
            blend,
            vertices: Vec::new(),
            indices: Vec::new(),
            bbox: None,
            pending: Vec::new(),
        }
    }
}

/// Makes room in a capsule run for the next quad, sized for the `segs` quads still to come and
/// grown geometrically across strokes, but never past one mesh: a stroke longer than a mesh does
/// not reserve for its whole length. False when the allocation fails.
fn reserve(run: &mut Run, segs: usize) -> bool {
    let len = run.vertices.len();
    let need = len
        .saturating_add(segs.saturating_mul(4))
        .min(QUAD_VERTICES);
    let target = need
        .max(run.vertices.capacity().saturating_mul(2))
        .min(QUAD_VERTICES);
    run.vertices
        .try_reserve_exact(target.saturating_sub(len))
        .is_ok()
        && run
            .indices
            .try_reserve_exact(
                (target / 4 * 6)
                    .min(QUAD_INDICES)
                    .saturating_sub(run.indices.len()),
            )
            .is_ok()
}

/// Releases a closed mesh's spare capacity when it exceeds a quarter of its length (geometric
/// growth can leave up to half of it unused); a nearly full list is kept as it is.
fn trim<T>(list: &mut Vec<T>) {
    if list.capacity() - list.len() > list.len() / 4 {
        list.shrink_to_fit();
    }
}

/// Grows `bbox` to cover the box `lo..hi`; an empty box (nothing added) leaves it unchanged.
fn grow(bbox: &mut Option<Rect>, lo: [f32; 2], hi: [f32; 2]) {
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
}
