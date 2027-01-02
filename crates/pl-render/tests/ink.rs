// SPDX-License-Identifier: AGPL-3.0-or-later
//! Task C6: whole-page tessellation (spec §8.1, §8.4) on synthetic pages.

use std::sync::atomic::AtomicU64;

use pl_format::fixtures;
use pl_format::rm::file::RmFile;
use pl_render::geom::DocKey;
use pl_render::ink::cache::MeshCache;
use pl_render::ink::{Blend, MAX_MESH_VERTICES, tessellate_page, tessellate_page_cancellable};
use pl_render::pens::{InkClass, PenRegistry};

fn ink_of(bytes: &[u8]) -> pl_render::ink::PageInk {
    let file = RmFile::parse(bytes).unwrap();
    let scene = file.scene().unwrap();
    tessellate_page(&scene, &PenRegistry::builtin(), 0.25, 1)
}

#[test]
fn the_pen_matrix_tessellates_every_class_with_valid_meshes() {
    let ink = ink_of(&fixtures::pen_matrix_page(1));
    let classes: std::collections::HashSet<InkClass> = ink.meshes.iter().map(|m| m.class).collect();
    assert!(classes.contains(&InkClass::Capsule) && classes.contains(&InkClass::Translucent));
    for m in &ink.meshes {
        assert!(m.vertices.len() <= MAX_MESH_VERTICES && !m.indices.is_empty());
        assert!(m.indices.iter().all(|&i| (i as usize) < m.vertices.len()));
        assert!(
            m.vertices
                .iter()
                .all(|v| v.p0.iter().chain(&v.p1).all(|c| c.is_finite()))
        );
        assert_eq!(m.epoch, 1);
    }
    assert!(ink.meshes.iter().any(|m| m.blend == Blend::Multiply));
}

#[test]
fn anchored_lines_get_their_own_mesh_ranges() {
    let bytes = fixtures::typed_text_page(2);
    let ink = ink_of(&bytes);
    assert!(
        !ink.anchored.is_empty(),
        "the fixture has an anchored group"
    );
    for g in &ink.anchored {
        assert!(
            g.mesh_range.start < g.mesh_range.end && g.mesh_range.end as usize <= ink.meshes.len()
        );
    }
}

#[test]
fn glyph_highlights_become_rects_and_images_keep_their_place() {
    let doc = fixtures::pdf_shell(4, b"%PDF-1.7 placeholder".to_vec(), 2, &[0]);
    let rm = doc.files.iter().find(|(n, _)| n.ends_with(".rm")).unwrap();
    let ink = ink_of(&rm.1);
    assert_eq!(
        ink.highlights.len(),
        ink.highlights
            .iter()
            .filter(|h| h.rect.w > 0.0 && h.rect.h > 0.0)
            .count()
    );
    assert!(!ink.highlights.is_empty());
    let img = ink_of(&fixtures::image_page(5));
    assert!(
        img.flags.has_images,
        "A9's image page parses its image (pl-format's own fixture test asserts it)"
    );
    assert_eq!(img.images.len(), 1);
    assert!(img.images[0].before_mesh as usize <= img.meshes.len());
    assert!(
        img.images[0].before_mesh > 0,
        "the image sits between the page's two strokes"
    );
}

#[test]
fn a_dense_page_of_20000_points_tessellates_and_a_raised_epoch_cancels() {
    let bytes = fixtures::dense_page(3, 20_000);
    let file = RmFile::parse(&bytes).unwrap();
    let scene = file.scene().unwrap();
    let pens = PenRegistry::builtin();
    assert!(tessellate_page_cancellable(&scene, &pens, 0.25, 4, &AtomicU64::new(4)).is_some());
    assert!(
        tessellate_page_cancellable(&scene, &pens, 0.25, 4, &AtomicU64::new(5)).is_none(),
        "already stale"
    );
}

#[test]
fn the_mesh_cache_pins_visible_pages_and_respects_its_budget() {
    let ink = std::sync::Arc::new(ink_of(&fixtures::dense_page(3, 20_000)));
    let cache = MeshCache::new(3 * pl_render::ink::cache::weight_of(&ink));
    cache.set_visible(DocKey(1), &[0]);
    for page in 0..6 {
        cache.insert(DocKey(1), page, ink.clone());
    }
    assert!(
        cache.get(DocKey(1), 0).is_some(),
        "the visible page survived"
    );
    assert!(cache.weight() <= 3 * pl_render::ink::cache::weight_of(&ink));
    cache.evict_doc(DocKey(1));
    assert!(cache.get(DocKey(1), 0).is_none());
}

// Tests beyond the brief's five.

use pl_format::rm::blocks::{BlockView, Line, encode_block};
use pl_render::ink::cache::weight_of;
use pl_render::ink::{CORNER_FILL, PAGE_INK_BUDGET, PageInk};

/// `bytes` with every live line passed through `f(index, line)` (re-encoded from its view; other
/// blocks are copied as they are).
fn rewrite(bytes: &[u8], f: impl Fn(usize, &mut Line)) -> Vec<u8> {
    let file = RmFile::parse(bytes).unwrap();
    let mut out = bytes[..43].to_vec();
    let mut n = 0;
    for b in file.blocks() {
        let h = b.header();
        match b.view() {
            Some(BlockView::Line(item)) if item.line.is_some() => {
                let mut item = item.clone();
                f(n, item.line.as_mut().unwrap());
                n += 1;
                out.extend(
                    encode_block(&BlockView::Line(item), h.kind, h.min_version, h.cur_version)
                        .unwrap(),
                );
            }
            _ => {
                out.extend(h.len.to_le_bytes());
                out.extend([0, h.min_version, h.cur_version, h.kind]);
                out.extend(b.raw());
            }
        }
    }
    out
}

fn summary(ink: &PageInk) -> Vec<(InkClass, Blend, bool)> {
    ink.meshes
        .iter()
        .map(|m| {
            (
                m.class,
                m.blend,
                m.vertices.iter().all(|v| v.corner & 0xFF == CORNER_FILL),
            )
        })
        .collect()
}

#[test]
fn the_pen_matrix_keeps_its_z_order_with_a_highlighter_between_capsule_pens() {
    // Pens 12, 13, 14, 15, 16, 17, 18, 21, 23 in that order, 42 strokes each: chunk 1 ends four
    // strokes into the highlighter (256 = 6 × 42 + 4).
    let ink = ink_of(&fixtures::pen_matrix_page(1));
    use Blend::*;
    use InkClass::*;
    assert_eq!(
        summary(&ink),
        vec![
            (Translucent, GrainBrush, true),
            (Capsule, GrainPencil, false),
            (Translucent, GrainPencil, true),
            (Capsule, Normal, false),
            (Translucent, Multiply, true),
            (Translucent, Multiply, true),
            (Capsule, Normal, false),
            (Translucent, Multiply, true),
        ]
    );
    assert!(!ink.over_budget && ink.highlights.is_empty() && ink.images.is_empty());
}

#[test]
fn layers_are_tessellated_in_tree_order_with_their_index() {
    let spec = fixtures::PageSpec {
        strokes: 30,
        points_per_stroke: 12,
        layers: 3,
        text: false,
        template: "Blank",
    };
    let doc = fixtures::notebook(6, 1, &spec);
    let rm = doc.files.iter().find(|(n, _)| n.ends_with(".rm")).unwrap();
    let ink = ink_of(&rm.1);
    let layers: Vec<u8> = ink.meshes.iter().map(|m| m.layer).collect();
    assert!(layers.windows(2).all(|w| w[0] <= w[1]), "{layers:?}");
    for l in 0..3 {
        assert!(layers.contains(&l), "layer {l} in {layers:?}");
    }
}

#[test]
fn erasers_erase_with_white_destination_out_capsules_and_area_fills() {
    let bytes = rewrite(&fixtures::pen_page(7, 15, 6, 20), |i, line| {
        line.tool = match i {
            1 => 6,
            3 => 8,
            _ => 15,
        };
    });
    let ink = ink_of(&bytes);
    assert!(ink.flags.has_eraser_lines);
    use Blend::*;
    use InkClass::*;
    assert_eq!(
        summary(&ink),
        vec![
            (Capsule, Normal, false),
            (Eraser, DestinationOut, false),
            (Capsule, Normal, false),
            (Eraser, DestinationOut, true),
            (Capsule, Normal, false),
        ]
    );
    for m in ink.meshes.iter().filter(|m| m.class == Eraser) {
        assert!(
            m.vertices.iter().all(|v| v.rgba == 0xFFFF_FFFF),
            "opaque white"
        );
    }
}

#[test]
fn the_anchored_group_and_the_image_take_exact_places() {
    let ink = ink_of(&fixtures::typed_text_page(2));
    assert_eq!(
        ink.meshes.len(),
        2,
        "three free strokes, then the anchored two"
    );
    assert_eq!(ink.anchored.len(), 1);
    assert_eq!(ink.anchored[0].mesh_range, 1..2);
    let img = ink_of(&fixtures::image_page(5));
    assert_eq!(img.meshes.len(), 2);
    assert_eq!((img.images[0].before_mesh, img.images[0].layer), (1, 0));
    assert_eq!(
        img.images[0].quad,
        [
            [-300.0, 400.0],
            [300.0, 400.0],
            [300.0, 800.0],
            [-300.0, 800.0]
        ]
    );
}

#[test]
fn huge_coordinates_draw_capsules_skip_far_outlines_and_never_panic() {
    let bytes = rewrite(&fixtures::pen_page(8, 15, 4, 10), |i, line| match i {
        0 => line.points.iter_mut().enumerate().for_each(|(k, p)| {
            p.x = if k % 2 == 0 { 3.0e38 } else { -3.0e38 };
        }),
        1 => {
            line.tool = 18;
            line.points.iter_mut().for_each(|p| p.x = 2.0e6);
        }
        3 => line.tool = 18,
        _ => {}
    });
    let ink = ink_of(&bytes);
    use Blend::*;
    use InkClass::*;
    assert_eq!(
        summary(&ink),
        vec![
            (Capsule, Normal, false),
            (Capsule, Normal, false),
            (Translucent, Multiply, true)
        ],
        "the far highlighter is left out (its queued run still separates the ballpoints around it)"
    );
    let b = ink.meshes[0].bbox;
    assert!(b.x.is_finite() && b.y.is_finite(), "corners stay finite");
    assert!(
        b.w.is_infinite(),
        "the width overflows: a consumer treats it as everything"
    );
    assert!(ink.meshes[1].bbox.w.is_finite());
}

#[test]
fn a_page_over_its_budget_keeps_what_fits_and_a_p10_page_fits_whole() {
    let held = |ink: &PageInk| -> u64 {
        ink.meshes
            .iter()
            .map(|m| {
                m.vertices.capacity() as u64 * 32
                    + m.indices.capacity() as u64 * 2
                    + std::mem::size_of_val(m) as u64
            })
            .sum()
    };
    // Positive control: spec P10's 1,000 strokes of 100 points are drawn whole.
    let p10 = ink_of(&fixtures::pen_page(10, 15, 1000, 100));
    assert!(!p10.over_budget);
    assert_eq!(
        p10.meshes
            .iter()
            .map(|m| m.vertices.len() / 4)
            .sum::<usize>(),
        1000 * 99
    );
    assert!(held(&p10) <= PAGE_INK_BUDGET);
    // 1,900 strokes need about 26 MB: the page keeps what fits within 24 MiB and says so.
    let big = ink_of(&fixtures::pen_page(10, 15, 1900, 100));
    assert!(big.over_budget);
    let quads: usize = big.meshes.iter().map(|m| m.vertices.len() / 4).sum();
    assert!(quads > 1000 * 99 && quads < 1900 * 99, "{quads}");
    assert!(
        held(&big) <= PAGE_INK_BUDGET,
        "{} > {PAGE_INK_BUDGET}",
        held(&big)
    );
    assert!(weight_of(&big) <= PAGE_INK_BUDGET);
    assert!(
        big.meshes
            .iter()
            .all(|m| m.indices.iter().all(|&i| (i as usize) < m.vertices.len()))
    );
}

#[test]
fn the_result_does_not_depend_on_the_number_of_threads() {
    // 600 mixed lines: three chunks, run on one thread and on three.
    let bytes = fixtures::dense_page(9, 120_000);
    let file = RmFile::parse(&bytes).unwrap();
    let scene = file.scene().unwrap();
    let pens = PenRegistry::builtin();
    let on = |threads| {
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .build()
            .unwrap();
        pool.install(|| tessellate_page(&scene, &pens, 0.25, 2))
    };
    let one = on(1);
    assert!(one.meshes.len() >= 3);
    assert_eq!(one, on(3));
}

#[test]
fn an_over_budget_page_keeps_the_same_strokes_on_any_number_of_threads() {
    // Review I3: 1,900 strokes of 100 points (eight chunks) pass the page budget; which strokes
    // survive must not depend on which chunk asked the shared budget first.
    let bytes = fixtures::pen_page(10, 15, 1900, 100);
    let file = RmFile::parse(&bytes).unwrap();
    let scene = file.scene().unwrap();
    let pens = PenRegistry::builtin();
    let on = |threads| {
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .build()
            .unwrap();
        pool.install(|| tessellate_page(&scene, &pens, 0.25, 5))
    };
    let one = on(1);
    assert!(one.over_budget);
    for _ in 0..3 {
        let three = on(3);
        assert!(three.over_budget);
        assert!(
            three == one,
            "three threads kept different strokes than one"
        );
    }
}

// Controller additions (fix round 1): `AnchoredGroup.origin_x`, `HighlightRect.layer`.

use pl_format::crdt::{CrdtId, Lww};
use pl_format::rm::blocks::{Glyph, GlyphItem, GroupItem, ItemEnvelope, LineItem, SceneTreeOp};

/// An encoded block (header and payload) for a view with the given kind and versions.
fn block(view: &BlockView, kind: u8, min: u8, cur: u8) -> Vec<u8> {
    encode_block(view, kind, min, cur).unwrap()
}

/// A fresh synthetic id (author 1, counters far above the fixtures').
fn fresh(k: u64) -> CrdtId {
    CrdtId {
        author: 1,
        counter: 100_000 + k,
    }
}

#[test]
fn two_groups_on_one_anchor_character_with_different_origins_stay_separate() {
    // typed_text_page has one group anchored to a bullet at origin_x -460; append a copy of it,
    // anchored to the same character at origin_x -300, with copies of its two strokes.
    let bytes = fixtures::typed_text_page(2);
    let file = RmFile::parse(&bytes).unwrap();
    let mut node = None;
    let mut item = None;
    let mut lines = Vec::new();
    for b in file.blocks() {
        match b.view() {
            Some(BlockView::TreeNode(t)) if t.anchor_id.is_some() => {
                node = Some((t.clone(), b.header()))
            }
            Some(BlockView::GroupItem(g)) => item = Some((g.clone(), b.header())),
            Some(BlockView::Line(l)) => lines.push((l.clone(), b.header())),
            _ => {}
        }
    }
    let (tree, tree_h) = node.unwrap();
    let (group_item, item_h) = item.unwrap();
    assert_eq!(
        group_item.node,
        Some(tree.node_id),
        "the one group item places the anchored group"
    );
    let layer = group_item.envelope.parent;
    let g2 = fresh(1);
    let mut out = bytes.clone();
    out.extend(block(
        &BlockView::SceneTree(SceneTreeOp {
            tree_id: g2,
            node_id: CrdtId::NULL,
            is_update: true,
            parent_id: layer,
        }),
        0x01,
        1,
        1,
    ));
    let mut tree2 = tree.clone();
    tree2.node_id = g2;
    tree2.anchor_origin_x = Some(Lww {
        ts: fresh(2),
        value: -300.0,
    });
    out.extend(block(
        &BlockView::TreeNode(tree2),
        0x02,
        tree_h.min_version,
        tree_h.cur_version,
    ));
    out.extend(block(
        &BlockView::GroupItem(GroupItem {
            envelope: ItemEnvelope {
                parent: layer,
                id: fresh(3),
                left: group_item.envelope.id,
                right: CrdtId::NULL,
                deleted_length: 0,
            },
            node: Some(g2),
        }),
        0x04,
        item_h.min_version,
        item_h.cur_version,
    ));
    let mut left = CrdtId::NULL;
    for (k, (l, h)) in lines
        .iter()
        .filter(|(l, _)| l.envelope.parent == tree.node_id)
        .enumerate()
    {
        let id = fresh(10 + k as u64);
        let copy = LineItem {
            envelope: ItemEnvelope {
                parent: g2,
                id,
                left,
                right: CrdtId::NULL,
                deleted_length: 0,
            },
            line: l.line.clone(),
        };
        out.extend(block(
            &BlockView::Line(copy),
            0x05,
            h.min_version,
            h.cur_version,
        ));
        left = id;
    }
    let ink = ink_of(&out);
    let groups: Vec<(f32, std::ops::Range<u32>)> = ink
        .anchored
        .iter()
        .map(|g| (g.origin_x, g.mesh_range.clone()))
        .collect();
    assert_eq!(groups, vec![(-460.0, 1..2), (-300.0, 2..3)]);
    assert_eq!(ink.anchored[0].anchor_char, ink.anchored[1].anchor_char);
}

#[test]
fn a_highlight_carries_its_layer_so_a_hidden_layer_hides_it() {
    // A two-layer notebook page; a GlyphRange is added to the second layer, which is then hidden.
    let spec = fixtures::PageSpec {
        strokes: 4,
        points_per_stroke: 10,
        layers: 2,
        text: false,
        template: "Blank",
    };
    let doc = fixtures::notebook(7, 1, &spec);
    let bytes = doc
        .files
        .iter()
        .find(|(n, _)| n.ends_with(".rm"))
        .unwrap()
        .1
        .clone();
    let file = RmFile::parse(&bytes).unwrap();
    let second = file.scene().unwrap().layers()[1].id;
    let mut out = bytes[..43].to_vec();
    for b in file.blocks() {
        let h = b.header();
        match b.view() {
            Some(BlockView::TreeNode(t)) if t.node_id == second => {
                let mut t = t.clone();
                t.visible = Some(Lww {
                    ts: fresh(20),
                    value: false,
                });
                out.extend(block(
                    &BlockView::TreeNode(t),
                    h.kind,
                    h.min_version,
                    h.cur_version,
                ));
            }
            _ => {
                out.extend(h.len.to_le_bytes());
                out.extend([0, h.min_version, h.cur_version, h.kind]);
                out.extend(b.raw());
            }
        }
    }
    out.extend(block(
        &BlockView::Glyph(GlyphItem {
            envelope: ItemEnvelope {
                parent: second,
                id: fresh(21),
                left: CrdtId::NULL,
                right: CrdtId::NULL,
                deleted_length: 0,
            },
            glyph: Some(Glyph {
                start: Some(0),
                length: Some(11),
                color: 9,
                text: "placeholder".to_owned(),
                rects: vec![[10.0, 20.0, 30.0, 40.0]],
                argb: Some(0xFF12_3456),
            }),
        }),
        0x03,
        1,
        1,
    ));
    let file = RmFile::parse(&out).unwrap();
    let scene = file.scene().unwrap();
    assert!(!scene.layers()[1].visible, "the second layer is hidden");
    let ink = tessellate_page(&scene, &PenRegistry::builtin(), 0.25, 1);
    assert_eq!(ink.highlights.len(), 1);
    assert_eq!(ink.highlights[0].layer, 1);
    let shown = ink
        .highlights
        .iter()
        .filter(|h| scene.layers()[h.layer as usize].visible)
        .count();
    assert_eq!(shown, 0, "a drawer that honours layer visibility hides it");
}
