// SPDX-License-Identifier: AGPL-3.0-or-later
//! Whole-page tessellation (spec §8.1, §8.4): layers in tree order, items in CRDT z-order, lines in
//! 256-line chunks on rayon, anchored groups in their own meshes, GlyphRange highlights and image
//! placements, all within [`PAGE_INK_BUDGET`]. Task C6.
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
use std::sync::atomic::{AtomicU64, Ordering};

use pl_format::crdt::CrdtId;
use pl_format::rm::blocks::{GlyphItem, Image, ImageItem};
use pl_format::rm::scene::{ItemView, LineView, SceneFlags, SceneView, TextAnchor};
use rayon::prelude::*;

use crate::geom::Rect;
use crate::ink::builder::InkBudget;
use crate::ink::{
    AnchoredGroup, HighlightRect, ImagePlacement, InkMesh, MeshBuilder, PAGE_INK_BUDGET, PageInk,
};
use crate::pens::PenRegistry;
use crate::profiling::{SPAN_TESSELLATE_CHUNK, SPAN_TESSELLATE_PAGE};

/// Lines per rayon job (spec §5.5: the epoch is checked between chunks).
const LINES_PER_CHUNK: usize = 256;

/// An empty page with `flags`.
pub(crate) fn empty(flags: SceneFlags) -> PageInk {
    PageInk {
        meshes: Vec::new(),
        highlights: Vec::new(),
        anchored: Vec::new(),
        images: Vec::new(),
        flags,
        over_budget: false,
    }
}

/// True once the view has moved past `epoch`.
fn stale(current: &AtomicU64, epoch: u64) -> bool {
    current.load(Ordering::Acquire) > epoch
}

/// The ink of `scene`, or `None` as soon as `current` passes `epoch` (checked first and before
/// every chunk). Chunks run in parallel; if that pass ran out of budget, which strokes it kept
/// depends on which chunk asked the shared budget first, so the page is redone in z-order on the
/// calling thread (review I3): what an over-budget page keeps is the same on any pool. The first
/// pass is dropped before the second starts, so the peak stays within the budget.
pub(crate) fn run(
    scene: &SceneView<'_>,
    pens: &PenRegistry,
    tol: f32,
    epoch: u64,
    current: &AtomicU64,
) -> Option<PageInk> {
    // Tracy zones (C13b): counts only, never text. On a rayon worker, a thread waiting in
    // `par_chunks` may steal other work (another page's chunks) that then runs inside this zone:
    // still nested, but the zone's time can include it; per-chunk zones are the exact measure.
    let _zone = tracing::trace_span!(SPAN_TESSELLATE_PAGE, layers = scene.layers().len()).entered();
    let (ink, parallel) = pass(scene, pens, tol, epoch, current, true)?;
    if !(ink.over_budget && parallel) {
        return Some(ink);
    }
    drop(ink);
    tracing::debug!("page over its ink budget in parallel; redone in z-order");
    pass(scene, pens, tol, epoch, current, false).map(|(ink, _)| ink)
}

/// One tessellation of the page, its chunks in parallel when `parallel`; also says whether any
/// batch actually ran in parallel.
fn pass(
    scene: &SceneView<'_>,
    pens: &PenRegistry,
    tol: f32,
    epoch: u64,
    current: &AtomicU64,
    parallel: bool,
) -> Option<(PageInk, bool)> {
    if stale(current, epoch) {
        return None;
    }
    let mut page = Page {
        ink: empty(scene.flags()),
        budget: InkBudget::new(PAGE_INK_BUDGET),
        pens,
        tol,
        epoch,
        current,
        skipped_lines: 0,
        skipped_items: 0,
        parallel,
        ran_parallel: false,
    };
    for (index, layer) in scene.layers().iter().enumerate() {
        let layer_index = u8::try_from(index).unwrap_or(u8::MAX);
        let mut batch: Vec<&LineView<'_>> = Vec::new();
        let mut anchor: Option<(CrdtId, u32)> = None;
        // Depth first through groups (pl-format bounds their depth); one batch per run of lines
        // with the same anchor (character and x origin), each tessellated before the item that
        // ends it.
        let mut stack = vec![layer.items.iter()];
        while let Some(top) = stack.last_mut() {
            let Some(item) = top.next() else {
                stack.pop();
                continue;
            };
            match item {
                ItemView::Group(group) => stack.push(group.items.iter()),
                ItemView::Line(line) => {
                    let key = anchor_key(line.anchor);
                    if key != anchor {
                        page.flush(&mut batch, anchor, layer_index)?;
                        anchor = key;
                    }
                    batch.push(line);
                }
                ItemView::Glyph(glyph) => {
                    page.flush(&mut batch, anchor, layer_index)?;
                    page.highlights(glyph, layer_index);
                }
                ItemView::Image(image) => {
                    page.flush(&mut batch, anchor, layer_index)?;
                    page.image(image, layer_index);
                }
            }
        }
        page.flush(&mut batch, anchor, layer_index)?;
    }
    Some(page.finish(!parallel))
}

/// One page being tessellated.
struct Page<'p> {
    ink: PageInk,
    budget: Arc<InkBudget>,
    pens: &'p PenRegistry,
    tol: f32,
    epoch: u64,
    current: &'p AtomicU64,
    skipped_lines: u64,
    skipped_items: u64,
    /// Chunks of one batch may run in parallel.
    parallel: bool,
    /// Some batch did.
    ran_parallel: bool,
}

/// What one chunk made.
struct Chunk {
    meshes: Vec<InkMesh>,
    skipped: u64,
}

impl Page<'_> {
    /// Tessellates `batch` (lines of one anchor, in z-order) in 256-line chunks on the current
    /// rayon pool, appends the meshes in order, and records an anchored group for an anchored
    /// batch that drew anything. `None` when the view moved on.
    fn flush(
        &mut self,
        batch: &mut Vec<&LineView<'_>>,
        anchor: Option<(CrdtId, u32)>,
        layer: u8,
    ) -> Option<()> {
        if batch.is_empty() {
            return Some(());
        }
        let (pens, tol, epoch, current, budget) =
            (self.pens, self.tol, self.epoch, self.current, &self.budget);
        let job = |lines: &[&LineView<'_>]| {
            (!stale(current, epoch))
                .then(|| tessellate_chunk(lines, layer, pens, tol, epoch, budget))
        };
        // One chunk runs here, on the calling thread: rayon does the same with a job it cannot split
        // (its bridge folds an unsplittable producer inline, never touching the pool), and saying so
        // keeps it a property of this code, which the benchmark cases rely on, not of rayon's splitter.
        let chunks: Vec<Option<Chunk>> = if batch.len() <= LINES_PER_CHUNK {
            vec![job(batch)]
        } else if self.parallel {
            self.ran_parallel = true;
            batch.par_chunks(LINES_PER_CHUNK).map(job).collect()
        } else {
            batch.chunks(LINES_PER_CHUNK).map(job).collect()
        };
        batch.clear();
        let start = self.ink.meshes.len();
        for chunk in chunks {
            let chunk = chunk?;
            self.skipped_lines += chunk.skipped;
            self.ink.meshes.extend(chunk.meshes);
        }
        let end = self.ink.meshes.len();
        if let Some((anchor_char, origin_bits)) = anchor
            && end > start
        {
            self.ink.anchored.push(AnchoredGroup {
                anchor_char,
                origin_x: f32::from_bits(origin_bits),
                mesh_range: index_u32(start)..index_u32(end),
            });
        }
        Some(())
    }

    /// A GlyphRange's rectangles as highlights ([`glyph_highlights`]); rectangles that are not
    /// finite or have no area are left out.
    fn highlights(&mut self, item: &GlyphItem, layer: u8) {
        for rect in glyph_highlights(item, layer, self.pens) {
            let Some(rect) = rect else {
                self.skipped_items += 1;
                continue;
            };
            if !self.budget.grow(&mut self.ink.highlights, 1, usize::MAX) {
                return;
            }
            self.ink.highlights.push(rect);
        }
    }

    /// An image item as a placement before the next mesh; one whose quad has fewer than 16 floats
    /// or a corner that is not finite is left out (debug log).
    fn image(&mut self, item: &ImageItem, layer: u8) {
        let Some(image) = &item.image else {
            return;
        };
        let quad = match image_quad(image) {
            Some(quad) => quad,
            None => {
                tracing::debug!(
                    floats = image.quad.len(),
                    "image placement without a usable quad; not drawn"
                );
                self.skipped_items += 1;
                return;
            }
        };
        if !self.budget.grow(&mut self.ink.images, 1, usize::MAX) {
            return;
        }
        let before_mesh = index_u32(self.ink.meshes.len());
        self.ink.images.push(ImagePlacement {
            asset: image.asset,
            quad,
            layer,
            before_mesh,
        });
    }

    /// The page and whether a batch ran in parallel; what was left out is logged when `last` (the
    /// pass whose result is returned), so a redone page logs once.
    fn finish(mut self, last: bool) -> (PageInk, bool) {
        self.ink.over_budget = self.budget.truncated();
        let last = last || !(self.ink.over_budget && self.ran_parallel);
        if last && (self.skipped_lines > 0 || self.skipped_items > 0) {
            tracing::debug!(
                skipped = self.skipped_lines,
                skipped_items = self.skipped_items,
                "lines with no pen or no finite point, and unusable highlights or images, left out"
            );
        }
        if last && self.ink.over_budget {
            tracing::warn!(
                budget = PAGE_INK_BUDGET,
                meshes = self.ink.meshes.len(),
                "page ink over its memory budget; drawing what fits"
            );
        }
        (self.ink, self.ran_parallel)
    }
}

/// The key anchored lines are batched by (C6): the anchor character and the bits of its x origin,
/// so groups on one character with different origins stay apart. The vector page (C10a) places
/// strokes by the same key.
pub(crate) fn anchor_key(anchor: Option<TextAnchor>) -> Option<(CrdtId, u32)> {
    anchor.map(|a| (a.char_id, a.origin_x.to_bits()))
}

/// A GlyphRange's rectangles as highlights in the highlighter's colour
/// (`PenRegistry::highlight_rgba`) on `layer`, in order: `None` for a rectangle that is not finite
/// or has no area. Shared by the mesh path and the vector page (C10a).
pub(crate) fn glyph_highlights<'g>(
    item: &'g GlyphItem,
    layer: u8,
    pens: &PenRegistry,
) -> impl Iterator<Item = Option<HighlightRect>> + 'g {
    let glyph = item.glyph.as_ref();
    let rgba = glyph.map_or(0, |g| pens.highlight_rgba(g.color, g.argb));
    glyph
        .into_iter()
        .flat_map(|g| g.rects.iter())
        .map(move |&[x, y, w, h]| {
            let rect = Rect {
                x: x as f32,
                y: y as f32,
                w: w as f32,
                h: h as f32,
            };
            let finite = [rect.x, rect.y, rect.x + rect.w, rect.y + rect.h]
                .iter()
                .all(|v| v.is_finite());
            (finite && rect.w > 0.0 && rect.h > 0.0).then_some(HighlightRect { rect, rgba, layer })
        })
}

/// An image placement's corners in page units, from floats 0-1, 4-5, 8-9 and 12-13 of its quad
/// (the stored order); `None` when the quad has fewer than 16 floats or a corner is not finite.
/// Shared by the mesh path and the vector page (C10a).
pub(crate) fn image_quad(image: &Image) -> Option<[[f32; 2]; 4]> {
    if image.quad.len() < 16 {
        return None;
    }
    let corner = |k: usize| -> Option<[f32; 2]> {
        let x = *image.quad.get(4 * k)?;
        let y = *image.quad.get(4 * k + 1)?;
        (x.is_finite() && y.is_finite()).then_some([x, y])
    };
    Some([corner(0)?, corner(1)?, corner(2)?, corner(3)?])
}

/// One rayon job: every line of `lines` through its pen model into one builder, in order. Lines
/// whose tool has no model, or which draw nothing (no finite point), are counted as skipped.
///
/// Not inlined, so profilers and Callgrind's call graph show one frame per chunk. A batch of one
/// chunk runs it on the calling thread (see [`Page::flush`]), so the one-chunk benchmark cases count
/// it directly; larger batches run one call per chunk on the current rayon pool.
#[inline(never)]
fn tessellate_chunk(
    lines: &[&LineView<'_>],
    layer: u8,
    pens: &PenRegistry,
    tol: f32,
    epoch: u64,
    budget: &Arc<InkBudget>,
) -> Chunk {
    let _zone = tracing::trace_span!(SPAN_TESSELLATE_CHUNK, lines = lines.len()).entered();
    let mut builder = MeshBuilder::with_budget(layer, tol, epoch, Arc::clone(budget));
    let mut skipped = 0;
    for line in lines {
        let before = builder.strokes();
        if let Some(model) = pens.model(line.line.tool) {
            model.emit(line, &mut builder);
        }
        if builder.strokes() == before {
            skipped += 1;
        }
    }
    Chunk {
        meshes: builder.finish(),
        skipped,
    }
}

/// An index as `u32`, saturating.
fn index_u32(i: usize) -> u32 {
    u32::try_from(i).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pl_format::crdt::CrdtId;
    use pl_format::rm::blocks::{Glyph, Image, ItemEnvelope};

    fn envelope() -> ItemEnvelope {
        let id = |counter| CrdtId { author: 1, counter };
        ItemEnvelope {
            parent: id(11),
            id: id(20),
            left: id(0),
            right: id(0),
            deleted_length: 0,
        }
    }

    fn page<'p>(pens: &'p PenRegistry, current: &'p AtomicU64) -> Page<'p> {
        Page {
            ink: empty(SceneFlags::default()),
            budget: InkBudget::new(PAGE_INK_BUDGET),
            pens,
            tol: 0.25,
            epoch: 0,
            current,
            skipped_lines: 0,
            skipped_items: 0,
            parallel: true,
            ran_parallel: false,
        }
    }

    #[test]
    fn highlights_take_the_highlighter_opacity_and_skip_rects_without_area() {
        // rmc's pinned values (highlighter opacity 0.3): a calibration of the bundled file must
        // not break this test (Task C11b).
        let pens = PenRegistry::from_toml(crate::pens::config::RMC).unwrap();
        let current = AtomicU64::new(0);
        let mut p = page(&pens, &current);
        let glyph = GlyphItem {
            envelope: envelope(),
            glyph: Some(Glyph {
                start: Some(3),
                length: Some(11),
                color: 9,
                text: "placeholder".to_owned(),
                rects: vec![
                    [-300.0, 500.0, 420.0, 40.0],
                    [0.0, 0.0, -5.0, 10.0],
                    [0.0, 0.0, 5.0, 0.0],
                    [f64::NAN, 0.0, 5.0, 5.0],
                    [3.0e38, 0.0, 3.0e38, 5.0],
                    [1.0e40, 0.0, 5.0, 5.0],
                    [12.5, -7.25, 0.5, 2.0],
                ],
                argb: Some(0xFF12_3456),
            }),
        };
        p.highlights(&glyph, 3);
        // Synthetic ARGB 0xFF123456 → 0x123456FF, alpha 255 × 0.3 = 76.5 → 77 (0x4D).
        let expect = |x, y, w, h| HighlightRect {
            rect: Rect { x, y, w, h },
            rgba: 0x1234_564D,
            layer: 3,
        };
        assert_eq!(
            p.ink.highlights,
            vec![
                expect(-300.0, 500.0, 420.0, 40.0),
                expect(12.5, -7.25, 0.5, 2.0)
            ]
        );
        assert_eq!(p.skipped_items, 5);
        // A palette code at a mid-range opacity: code 7 (0xB33E39FF) at 0.5 → 127.5 → 128.
        let half = PenRegistry::from_toml(
            &crate::pens::config::RMC
                .replace("width = 15.0\nopacity = 0.3", "width = 15.0\nopacity = 0.5"),
        )
        .unwrap();
        assert_eq!(half.highlight_rgba(7, None), 0xB33E_3980);
        assert_eq!(pens.highlight_rgba(7, None), 0xB33E_394D);
    }

    #[test]
    fn images_need_sixteen_finite_floats_and_sit_before_the_next_mesh() {
        let pens = PenRegistry::builtin();
        let current = AtomicU64::new(0);
        let mut p = page(&pens, &current);
        let quad: Vec<f32> = (0..16).map(|i| i as f32 * 1.5).collect();
        let item = |quad: Vec<f32>| ImageItem {
            envelope: envelope(),
            image: Some(Image {
                asset: [7; 16],
                quad,
                move_id: None,
            }),
        };
        p.image(&item(quad.clone()), 2);
        p.image(&item(quad[..15].to_vec()), 2);
        let mut nan = quad.clone();
        nan[9] = f32::NAN;
        p.image(&item(nan), 2);
        let mut uv_nan = quad.clone();
        uv_nan[2] = f32::NAN; // a u coordinate: not a corner, so the image is kept
        p.image(&item(uv_nan), 3);
        p.image(
            &ImageItem {
                envelope: envelope(),
                image: None,
            },
            2,
        );
        assert_eq!(p.skipped_items, 2);
        let expect = |layer| ImagePlacement {
            asset: [7; 16],
            quad: [[0.0, 1.5], [6.0, 7.5], [12.0, 13.5], [18.0, 19.5]],
            layer,
            before_mesh: 0,
        };
        assert_eq!(p.ink.images, vec![expect(2), expect(3)]);
    }

    #[test]
    fn an_epoch_is_stale_only_once_the_counter_passes_it() {
        assert!(
            !stale(&AtomicU64::new(3), 4),
            "a counter behind the epoch is not stale"
        );
        assert!(!stale(&AtomicU64::new(4), 4));
        assert!(stale(&AtomicU64::new(5), 4));
    }

    #[test]
    fn a_chunk_counts_lines_with_no_pen_or_no_point() {
        let line = |tool, points: Vec<pl_format::rm::blocks::Point>| pl_format::rm::blocks::Line {
            tool,
            color: 0,
            thickness_scale: 2.0,
            starting_length: 0.0,
            points,
            argb: None,
            move_id: None,
        };
        let pt = |x| pl_format::rm::blocks::Point {
            x,
            y: 0.0,
            speed: 0,
            width: 16,
            direction: 0,
            pressure: 100,
        };
        let lines = [
            line(15, vec![pt(0.0), pt(5.0)]),
            line(9, vec![pt(0.0), pt(5.0)]),
            line(15, vec![pt(f32::NAN)]),
            line(18, vec![pt(0.0), pt(5.0)]),
        ];
        let views: Vec<LineView<'_>> = lines
            .iter()
            .map(|l| LineView {
                id: CrdtId {
                    author: 1,
                    counter: 9,
                },
                line: l,
                anchor: None,
            })
            .collect();
        let refs: Vec<&LineView<'_>> = views.iter().collect();
        let chunk = tessellate_chunk(
            &refs,
            4,
            &PenRegistry::builtin(),
            0.25,
            6,
            &InkBudget::new(PAGE_INK_BUDGET),
        );
        assert_eq!(chunk.skipped, 2);
        let summary: Vec<(InkClassName, u8, u64)> = chunk
            .meshes
            .iter()
            .map(|m| (name(m.class), m.layer, m.epoch))
            .collect();
        assert_eq!(summary, vec![("capsule", 4, 6), ("translucent", 4, 6)]);
    }

    type InkClassName = &'static str;

    fn name(c: crate::pens::InkClass) -> InkClassName {
        match c {
            crate::pens::InkClass::Capsule => "capsule",
            crate::pens::InkClass::Translucent => "translucent",
            crate::pens::InkClass::Eraser => "eraser",
        }
    }

    #[test]
    fn every_chunk_checks_the_epoch_before_it_starts() {
        // Review M2: `run` checks once up front; each chunk must check again (spec §5.5), so a
        // batch flushed after the view moved on gives up, on the one-chunk and the parallel arm.
        let line = pl_format::rm::blocks::Line {
            tool: 15,
            color: 0,
            thickness_scale: 2.0,
            starting_length: 0.0,
            points: vec![
                pl_format::rm::blocks::Point {
                    x: 0.0,
                    y: 0.0,
                    speed: 0,
                    width: 16,
                    direction: 0,
                    pressure: 100,
                },
                pl_format::rm::blocks::Point {
                    x: 5.0,
                    y: 0.0,
                    speed: 0,
                    width: 16,
                    direction: 0,
                    pressure: 100,
                },
            ],
            argb: None,
            move_id: None,
        };
        let view = LineView {
            id: CrdtId {
                author: 1,
                counter: 9,
            },
            line: &line,
            anchor: None,
        };
        let pens = PenRegistry::builtin();
        for lines in [10, 600] {
            let current = AtomicU64::new(5);
            let mut p = page(&pens, &current);
            let mut batch: Vec<&LineView<'_>> = vec![&view; lines];
            assert!(
                p.flush(&mut batch, None, 0).is_none(),
                "{lines} lines: stale"
            );
            assert!(p.ink.meshes.is_empty());
            // Positive control: with the counter at the epoch the same batch is drawn.
            let current = AtomicU64::new(0);
            let mut p = page(&pens, &current);
            let mut batch: Vec<&LineView<'_>> = vec![&view; lines];
            assert!(p.flush(&mut batch, None, 0).is_some());
            assert!(!p.ink.meshes.is_empty());
        }
    }
}
