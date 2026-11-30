// SPDX-License-Identifier: AGPL-3.0-or-later
//! Synthetic `.rm` pages, built from typed views with `encode_block` in the tablet's canonical
//! block order (spec §7.2 W2), on the default page skeleton (W14), with synthetic point
//! values of a plausible order (W10) and the author table `{1: AUTHOR_A, 2: AUTHOR_B}`.

use super::rng::Rng;
use super::{AUTHOR_A, AUTHOR_B, PageSpec};
use crate::crdt::{CrdtId, Lww};
use crate::rm::blocks::{
    AuthorIds, BlockView, Glyph, GlyphItem, GroupItem, ItemEnvelope, Line, LineItem, MigrationInfo,
    PageInfo, Point, RootText, SceneInfo, SceneTreeOp, TextItem, TextStyle, TextValue,
    TombstoneItem, TreeNode, encode_block,
};
use crate::rm::file::HEADER;
use crate::rm::wire::Writer;

const NULL: CrdtId = CrdtId::NULL;
const ROOT: CrdtId = CrdtId {
    author: 0,
    counter: 1,
};
const LAYER_1: CrdtId = CrdtId {
    author: 0,
    counter: 11,
};
/// The ARGB written with colour code 9 (W9). Synthetic: chosen so it cannot be mistaken for a
/// value read from a real file.
const HIGHLIGHT_ARGB: u32 = 0xFF12_3456;
/// Every 3.x pen (R3 §2.6).
const PENS: [u32; 9] = [12, 13, 14, 15, 16, 17, 18, 21, 23];
/// The pens other than ballpoint.
const OTHER_PENS: [u32; 8] = [12, 13, 14, 16, 17, 18, 21, 23];
/// Width presets Fine / Medium / Thick as `thickness_scale` [I] (F5 calibration measures the real ones).
const THICKNESS: [f64; 3] = [1.0, 2.0, 3.0];
/// cos(π/4), a compile-time constant (not a libm call).
const H: f32 = core::f32::consts::FRAC_1_SQRT_2;
/// 16 unit directions (cos and sin of k·π/8), written out so fixtures never depend on libm.
const DIRS: [(f32, f32); 16] = [
    (1.0, 0.0),
    (0.923_88, 0.382_68),
    (H, H),
    (0.382_68, 0.923_88),
    (0.0, 1.0),
    (-0.382_68, 0.923_88),
    (-H, H),
    (-0.923_88, 0.382_68),
    (-1.0, 0.0),
    (-0.923_88, -0.382_68),
    (-H, -H),
    (-0.382_68, -0.923_88),
    (0.0, -1.0),
    (0.382_68, -0.923_88),
    (H, -H),
    (0.923_88, -0.382_68),
];

/// Every view built here is a catalogued type at its catalogue version, so `encode_block` cannot
/// fail; if it ever does, that is a generator bug and the fixture panics rather than dropping
/// the block.
#[allow(clippy::expect_used)] // generator bug, test support only
fn block(view: &BlockView, kind: u8, min: u8, cur: u8) -> Vec<u8> {
    encode_block(view, kind, min, cur).expect("encode_block")
}

fn raw_block(min: u8, cur: u8, kind: u8, payload: &[u8]) -> Vec<u8> {
    // Image payloads are a few hundred bytes by construction, far below `u32::MAX`.
    let mut out = u32::try_from(payload.len())
        .unwrap_or(u32::MAX)
        .to_le_bytes()
        .to_vec();
    out.extend_from_slice(&[0, min, cur, kind]);
    out.extend_from_slice(payload);
    out
}

fn tree_node(
    node: CrdtId,
    label: Option<Lww<String>>,
    anchor: Option<(CrdtId, CrdtId, f32)>,
) -> Vec<u8> {
    let view = BlockView::TreeNode(TreeNode {
        node_id: node,
        label,
        visible: Some(Lww {
            ts: NULL,
            value: true,
        }),
        anchor_id: anchor.map(|(ts, value, _)| Lww { ts, value }),
        anchor_type: anchor.map(|(ts, _, _)| Lww { ts, value: 1 }),
        anchor_threshold: anchor.map(|(ts, _, _)| Lww { ts, value: 12.5 }),
        anchor_origin_x: anchor.map(|(ts, _, x)| Lww { ts, value: x }),
    });
    block(&view, 0x02, 1, 2)
}

/// One child sequence: its parent, its current last id (W9 `left`) and its blocks.
struct Seq {
    parent: CrdtId,
    last: CrdtId,
    blocks: Vec<u8>,
}

/// A page under construction.
pub(crate) struct Page {
    clock: u64,
    images: Vec<u8>,
    tree: Vec<u8>,
    text: Vec<u8>,
    nodes: Vec<u8>,
    seqs: Vec<Seq>,
    text_chars: u32,
    text_lines: u32,
}

impl Page {
    /// The default skeleton: root `0:1`, layer `0:11` "Layer 1" (label ts `0:12`) placed by
    /// root group item `0:13`; new ids start at 1:20 [I].
    pub(crate) fn new() -> Page {
        let mut page = Page {
            clock: 19,
            images: Vec::new(),
            tree: Vec::new(),
            text: Vec::new(),
            nodes: Vec::new(),
            seqs: vec![Seq {
                parent: ROOT,
                last: NULL,
                blocks: Vec::new(),
            }],
            text_chars: 0,
            text_lines: 0,
        };
        page.nodes.extend(tree_node(
            ROOT,
            Some(Lww {
                ts: NULL,
                value: String::new(),
            }),
            None,
        ));
        let label = Lww {
            ts: CrdtId {
                author: 0,
                counter: 12,
            },
            value: "Layer 1".to_owned(),
        };
        page.group(
            ROOT,
            LAYER_1,
            CrdtId {
                author: 0,
                counter: 13,
            },
            Some(label),
            None,
        );
        page
    }

    /// `n` ids for `author` from the shared Lamport clock (R3 §2.8); returns the first.
    fn alloc(&mut self, author: u8, n: u32) -> CrdtId {
        let first = CrdtId {
            author,
            counter: self.clock + 1,
        };
        self.clock += u64::from(n.max(1));
        first
    }

    fn seq(&mut self, parent: CrdtId) -> Option<&mut Seq> {
        self.seqs.iter_mut().find(|s| s.parent == parent)
    }

    fn left_of(&mut self, parent: CrdtId) -> CrdtId {
        self.seq(parent).map_or(NULL, |s| s.last)
    }

    /// Appends an item block at the end of `parent`'s sequence; `span` ids from `id`.
    fn append(&mut self, parent: CrdtId, id: CrdtId, span: u32, bytes: Vec<u8>) {
        if let Some(s) = self.seq(parent) {
            s.blocks.extend(bytes);
            s.last = CrdtId {
                author: id.author,
                counter: id.counter + u64::from(span.max(1)) - 1,
            };
        }
    }

    /// Creates group `node` under `parent` (SceneTree op, TreeNode, group item) and its sequence.
    fn group(
        &mut self,
        parent: CrdtId,
        node: CrdtId,
        item: CrdtId,
        label: Option<Lww<String>>,
        anchor: Option<(CrdtId, CrdtId, f32)>,
    ) {
        self.tree.extend(block(
            &BlockView::SceneTree(SceneTreeOp {
                tree_id: node,
                node_id: NULL,
                is_update: true,
                parent_id: parent,
            }),
            0x01,
            1,
            1,
        ));
        self.nodes.extend(tree_node(node, label, anchor));
        let left = self.left_of(parent);
        let view = BlockView::GroupItem(GroupItem {
            envelope: ItemEnvelope {
                parent,
                id: item,
                left,
                right: NULL,
                deleted_length: 0,
            },
            node: Some(node),
        });
        self.append(parent, item, 1, block(&view, 0x04, 1, 1));
        self.seqs.push(Seq {
            parent: node,
            last: NULL,
            blocks: Vec::new(),
        });
    }

    pub(crate) fn add_layer(&mut self, label: &str) -> CrdtId {
        let node = self.alloc(1, 1);
        let ts = self.alloc(1, 1);
        let item = self.alloc(1, 1);
        self.group(
            ROOT,
            node,
            item,
            Some(Lww {
                ts,
                value: label.to_owned(),
            }),
            None,
        );
        node
    }

    /// A sub-group of `parent` anchored to text character `char_id` (R3 §2.4 TreeNode 7-10).
    pub(crate) fn add_anchored_group(
        &mut self,
        parent: CrdtId,
        char_id: CrdtId,
        origin_x: f32,
    ) -> CrdtId {
        let node = self.alloc(1, 1);
        let ts = self.alloc(1, 1);
        let item = self.alloc(1, 1);
        self.group(
            parent,
            node,
            item,
            Some(Lww {
                ts,
                value: String::new(),
            }),
            Some((ts, char_id, origin_x)),
        );
        node
    }

    /// A stroke on top of `parent` (W9).
    pub(crate) fn add_line(&mut self, parent: CrdtId, author: u8, line: Line) -> CrdtId {
        let id = self.alloc(author, 1);
        let left = self.left_of(parent);
        let view = BlockView::Line(LineItem {
            envelope: ItemEnvelope {
                parent,
                id,
                left,
                right: NULL,
                deleted_length: 0,
            },
            line: Some(line),
        });
        self.append(parent, id, 1, block(&view, 0x05, 2, 2));
        id
    }

    /// `n` erased strokes stored as one deleted run; returns its first id.
    pub(crate) fn add_deleted_run(&mut self, parent: CrdtId, n: u32) -> CrdtId {
        let id = self.alloc(1, n);
        let left = self.left_of(parent);
        let view = BlockView::Line(LineItem {
            envelope: ItemEnvelope {
                parent,
                id,
                left,
                right: NULL,
                deleted_length: n.max(1),
            },
            line: None,
        });
        self.append(parent, id, n, block(&view, 0x05, 2, 2));
        id
    }

    /// A piece of an erased stroke, placed right after `after` (an id inside a deleted run).
    /// The sequence's last id does not change: the piece is not on top.
    pub(crate) fn add_piece_after(&mut self, parent: CrdtId, after: CrdtId, line: Line) -> CrdtId {
        let id = self.alloc(1, 1);
        let view = BlockView::Line(LineItem {
            envelope: ItemEnvelope {
                parent,
                id,
                left: after,
                right: NULL,
                deleted_length: 0,
            },
            line: Some(line),
        });
        let bytes = block(&view, 0x05, 2, 2);
        if let Some(s) = self.seq(parent) {
            s.blocks.extend(bytes);
        }
        id
    }

    /// A `0x08` tombstone on top of `parent`.
    pub(crate) fn add_tombstone(&mut self, parent: CrdtId) -> CrdtId {
        let id = self.alloc(1, 1);
        let left = self.left_of(parent);
        let view = BlockView::Tombstone(TombstoneItem {
            envelope: ItemEnvelope {
                parent,
                id,
                left,
                right: NULL,
                deleted_length: 1,
            },
        });
        self.append(parent, id, 1, block(&view, 0x08, 1, 1));
        id
    }

    /// A text highlight on top of `parent`.
    pub(crate) fn add_glyph(&mut self, parent: CrdtId, glyph: Glyph) -> CrdtId {
        let id = self.alloc(1, 1);
        let left = self.left_of(parent);
        let view = BlockView::Glyph(GlyphItem {
            envelope: ItemEnvelope {
                parent,
                id,
                left,
                right: NULL,
                deleted_length: 0,
            },
            glyph: Some(glyph),
        });
        self.append(parent, id, 1, block(&view, 0x03, 1, 1));
        id
    }

    /// A 3.27 image placement on top of `parent` and its `0x0E` asset declaration (R3 §2.4,
    /// layout from rmscene PR #54; field encodings of the asset and flags are [?]).
    pub(crate) fn add_image(
        &mut self,
        parent: CrdtId,
        asset: [u8; 16],
        file_name: &str,
        quad: [f32; 16],
    ) -> CrdtId {
        let ts = self.alloc(1, 1);
        let mut info = Writer::new();
        info.sub(1, |list| {
            list.varuint(1);
            list.sub(0, |a| {
                a.raw(&asset);
                a.sub(1, |l| {
                    l.id(1, ts);
                    l.sub(2, |s| {
                        s.varuint(file_name.len() as u64);
                        s.u8(1);
                        s.raw(file_name.as_bytes());
                    });
                });
                a.sub(2, |l| {
                    l.id(1, ts);
                    l.sub(2, |b| b.raw(&[0x11, 0x00]));
                });
            });
        });
        // Every value written is small by construction (one asset, short name), so the
        // overflow flag `into_bytes` ignores can never be set.
        self.images
            .extend(raw_block(3, 3, 0x0e, &info.into_bytes()));
        let id = self.alloc(1, 1);
        let left = self.left_of(parent);
        let mut w = Writer::new();
        w.id(1, parent);
        w.id(2, id);
        w.id(3, left);
        w.id(4, NULL);
        w.u32f(5, 0);
        w.sub(6, |v| {
            v.u8(0x07);
            v.sub(1, |l| {
                l.id(1, ts);
                l.sub(2, |b| b.raw(&asset));
            });
            v.id(2, ts);
            v.sub(3, |q| {
                q.varuint(16);
                for f in quad {
                    q.f32(f);
                }
            });
            v.sub(4, |t| {
                t.varuint(6);
                for i in [0u32, 1, 2, 2, 3, 0] {
                    t.u32(i);
                }
            });
        });
        // Small by construction (ids, a 16-float quad), so `into_bytes`'s ignored overflow flag
        // can never be set.
        self.append(parent, id, 1, raw_block(2, 2, 0x0f, &w.into_bytes()));
        id
    }

    fn set_text(&mut self, t: TextBuild) {
        self.text_chars = t.chars;
        self.text_lines = t.lines;
        let view = BlockView::RootText(RootText {
            block_id: NULL,
            items: t.items,
            styles: t.styles,
            pos_x: -468.0,
            pos_y: 234.0,
            width: 936.0,
        });
        self.text = block(&view, 0x07, 1, 1);
    }

    /// The file in W2 order.
    pub(crate) fn finish(self) -> Vec<u8> {
        let mut out = HEADER.to_vec();
        out.extend(block(
            &BlockView::AuthorIds(AuthorIds {
                authors: vec![(1, AUTHOR_A), (2, AUTHOR_B)],
            }),
            0x09,
            1,
            1,
        ));
        out.extend(block(
            &BlockView::Migration(MigrationInfo {
                migration_id: CrdtId {
                    author: 1,
                    counter: 1,
                },
                is_device: true,
                unknown: None,
            }),
            0x00,
            1,
            1,
        ));
        let info = PageInfo {
            loads_count: 1,
            merges_count: 0,
            text_chars_count: self.text_chars,
            text_lines_count: self.text_lines,
            type_folio_use_count: Some(0),
        };
        out.extend(block(&BlockView::PageInfo(info), 0x0a, 0, 1));
        let scene = SceneInfo {
            current_layer: Some(Lww {
                ts: CrdtId {
                    author: 0,
                    counter: 14,
                },
                value: LAYER_1,
            }),
            background_visible: Some(Lww {
                ts: NULL,
                value: true,
            }),
            root_document_visible: Some(Lww {
                ts: NULL,
                value: true,
            }),
            paper_size: Some((1404, 1872)),
        };
        out.extend(block(&BlockView::SceneInfo(scene), 0x0d, 0, 1));
        out.extend(self.images);
        out.extend(self.tree);
        out.extend(self.text);
        out.extend(self.nodes);
        for s in self.seqs {
            out.extend(s.blocks);
        }
        out
    }
}

/// Typed text under construction: runs chain left with right origin `0:0` (typing at the end).
#[derive(Default)]
struct TextBuild {
    items: Vec<TextItem>,
    styles: Vec<TextStyle>,
    last: CrdtId,
    chars: u32,
    lines: u32,
}

impl TextBuild {
    fn run(&mut self, page: &mut Page, text: &str) -> CrdtId {
        let n = u32::try_from(text.chars().count())
            .unwrap_or(u32::MAX)
            .max(1);
        let id = page.alloc(1, n);
        self.items.push(TextItem {
            id,
            left: self.last,
            right: NULL,
            deleted_length: 0,
            value: TextValue::Text(text.to_owned()),
        });
        self.last = CrdtId {
            author: 1,
            counter: id.counter + u64::from(n) - 1,
        };
        self.chars += n;
        id
    }

    fn format(&mut self, page: &mut Page, code: u32) {
        let id = page.alloc(1, 1);
        self.items.push(TextItem {
            id,
            left: self.last,
            right: NULL,
            deleted_length: 0,
            value: TextValue::Format(code),
        });
        self.last = id;
    }

    fn deleted(&mut self, page: &mut Page, n: u32) {
        let id = page.alloc(1, n);
        self.items.push(TextItem {
            id,
            left: self.last,
            right: NULL,
            deleted_length: n,
            value: TextValue::Text(String::new()),
        });
        self.last = CrdtId {
            author: 1,
            counter: id.counter + u64::from(n) - 1,
        };
    }

    /// Text typed by `author` between `left` and `right`, inside an existing run.
    fn insert(&mut self, page: &mut Page, author: u8, left: CrdtId, right: CrdtId, text: &str) {
        let n = u32::try_from(text.chars().count())
            .unwrap_or(u32::MAX)
            .max(1);
        let id = page.alloc(author, n);
        self.items.push(TextItem {
            id,
            left,
            right,
            deleted_length: 0,
            value: TextValue::Text(text.to_owned()),
        });
        self.chars += n;
    }

    fn style(&mut self, page: &mut Page, at: CrdtId, code: u8, f2: Option<u8>, f3: Option<u32>) {
        let ts = page.alloc(1, 1);
        self.styles.push(TextStyle {
            char_id: at,
            ts,
            style: code,
            f2,
            f3,
        });
    }

    /// A new paragraph: a run starting with `\n`; returns the `\n` id (its style key).
    fn paragraph(
        &mut self,
        page: &mut Page,
        text: &str,
        code: u8,
        f2: Option<u8>,
        f3: Option<u32>,
    ) -> CrdtId {
        let newline = self.run(page, &format!("\n{text}"));
        self.style(page, newline, code, f2, f3);
        self.lines += 1;
        newline
    }
}

fn plus(id: CrdtId, k: u64) -> CrdtId {
    CrdtId {
        author: id.author,
        counter: id.counter + k,
    }
}

/// Width × 4 per pen: synthetic values of a plausible order (wide for markers and brushes,
/// narrow for fine pens), not device measurements.
fn width_for(tool: u32) -> u16 {
    match tool {
        15 => 16,
        17 => 12,
        18 | 12 => 100,
        14 => 10,
        13 => 6,
        16 => 20,
        21 => 18,
        23 => 50,
        _ => 16,
    }
}

/// Mostly ballpoint (the index assumes ballpoint-heavy notebooks, "Scale and device assumptions"),
/// else another pen.
fn pick_tool(rng: &mut Rng) -> u32 {
    if rng.chance(95) {
        15
    } else {
        OTHER_PENS
            .get(rng.below(OTHER_PENS.len() as u64) as usize)
            .copied()
            .unwrap_or(17)
    }
}

fn color_for(rng: &mut Rng, tool: u32) -> u32 {
    if tool == 18 {
        9
    } else if rng.chance(90) {
        0
    } else {
        [1u32, 6, 7]
            .get(rng.below(3) as usize)
            .copied()
            .unwrap_or(0)
    }
}

fn start(rng: &mut Rng) -> (f32, f32) {
    (rng.f32_in(-600.0, 600.0), rng.f32_in(100.0, 1800.0))
}

/// A random-walk stroke from a random start.
fn random_stroke(rng: &mut Rng, tool: u32, color: u32, thickness: f64, points: u32) -> Line {
    let from = start(rng);
    stroke(rng, tool, color, thickness, points, from)
}

/// A random-walk stroke of `points` v2 points from `from`.
fn stroke(
    rng: &mut Rng,
    tool: u32,
    color: u32,
    thickness: f64,
    points: u32,
    from: (f32, f32),
) -> Line {
    let base = width_for(tool);
    let (mut x, mut y) = from;
    let mut dir = rng.below(16) as usize;
    let mut pts = Vec::with_capacity(points as usize);
    for _ in 0..points {
        dir = (dir + 15 + rng.below(3) as usize) % 16; // turn -1, 0 or +1 step
        let (dx, dy) = DIRS.get(dir).copied().unwrap_or((1.0, 0.0));
        x = (x + 3.0 * dx).clamp(-700.0, 700.0);
        y = (y + 3.0 * dy).clamp(0.0, 1870.0);
        pts.push(Point {
            x,
            y,
            speed: rng.range(2, 50) as u16,
            width: base + rng.below(4) as u16,
            direction: rng.below(256) as u8,
            pressure: rng.range(80, 220) as u8,
        });
    }
    Line {
        tool,
        color,
        thickness_scale: thickness,
        starting_length: 0.0,
        points: pts,
        argb: (color == 9).then_some(HIGHLIGHT_ARGB),
        move_id: None,
    }
}

/// A page of a generated notebook.
pub(crate) fn notebook_page(rng: &mut Rng, spec: &PageSpec) -> Vec<u8> {
    let mut page = Page::new();
    let mut layers = vec![LAYER_1];
    for n in 2..=spec.layers {
        layers.push(page.add_layer(&format!("Layer {n}")));
    }
    if spec.text {
        let mut t = TextBuild::default();
        t.style(&mut page, NULL, 2, None, None);
        t.run(&mut page, "Synthetic heading");
        t.lines = 1;
        t.paragraph(&mut page, "Synthetic body text.", 1, None, None);
        page.set_text(t);
    }
    for s in 0..spec.strokes {
        let layer = layers
            .get(s as usize % layers.len())
            .copied()
            .unwrap_or(LAYER_1);
        let author = if rng.chance(10) { 2 } else { 1 };
        let tool = pick_tool(rng);
        let color = color_for(rng, tool);
        let line = random_stroke(rng, tool, color, 2.0, spec.points_per_stroke);
        page.add_line(layer, author, line);
        if s == 1 {
            page.add_tombstone(layer);
        }
        if s == 3 || rng.chance(3) {
            let run = page.add_deleted_run(layer, 3);
            let piece = random_stroke(rng, tool, color, 2.0, (spec.points_per_stroke / 2).max(2));
            page.add_piece_after(layer, plus(run, 1), piece);
        }
    }
    page.finish()
}

pub(crate) fn pen_matrix(rng: &mut Rng) -> Vec<u8> {
    let mut page = Page::new();
    for (t, tool) in PENS.iter().enumerate() {
        for color in 0..=13u32 {
            for (w, thickness) in THICKNESS.iter().enumerate() {
                let from = (
                    -650.0 + 45.0 * color as f32 + 12.0 * w as f32,
                    80.0 + 200.0 * t as f32,
                );
                let line = stroke(rng, *tool, color, *thickness, 24, from);
                page.add_line(LAYER_1, 1, line);
            }
        }
    }
    page.finish()
}

pub(crate) fn dense(rng: &mut Rng, points: u32) -> Vec<u8> {
    let mut page = Page::new();
    let mut left = points;
    while left > 0 {
        let n = left.min(200);
        let tool = pick_tool(rng);
        let color = color_for(rng, tool);
        let line = random_stroke(rng, tool, color, 2.0, n);
        page.add_line(LAYER_1, 1, line);
        left -= n;
    }
    page.finish()
}

pub(crate) fn pen_page(rng: &mut Rng, tool: u32, strokes: u32, points: u32) -> Vec<u8> {
    let mut page = Page::new();
    let color = if tool == 18 || tool == 23 { 9 } else { 0 };
    for _ in 0..strokes {
        let line = random_stroke(rng, tool, color, 2.0, points);
        page.add_line(LAYER_1, 1, line);
    }
    page.finish()
}

pub(crate) fn typed_text(rng: &mut Rng) -> Vec<u8> {
    let mut page = Page::new();
    let mut t = TextBuild::default();
    t.style(&mut page, NULL, 2, None, None);
    t.run(&mut page, "Synthetic notebook");
    t.lines = 1;
    t.paragraph(&mut page, "Section", 3, Some(2), Some(3));
    t.paragraph(&mut page, "Subsection", 3, None, None);
    let body = t.paragraph(&mut page, "Plain body text with ", 1, None, None);
    t.format(&mut page, 1);
    t.run(&mut page, "bold");
    t.format(&mut page, 2);
    t.run(&mut page, " and ");
    t.format(&mut page, 3);
    t.run(&mut page, "italic");
    t.format(&mut page, 4);
    t.run(&mut page, " words.");
    t.deleted(&mut page, 3);
    // Author 2 typed "synthetic " between "Plain " and "body": '\n' is offset 0, ' ' 6, 'b' 7.
    t.insert(&mut page, 2, plus(body, 6), plus(body, 7), "synthetic ");
    let bullet = t.paragraph(&mut page, "First point", 4, None, None);
    t.paragraph(&mut page, "Nested point", 5, None, Some(0x21));
    t.paragraph(&mut page, "Step one", 10, None, None);
    t.paragraph(&mut page, "Sub step", 11, None, Some(0x21));
    t.paragraph(&mut page, "Open task", 6, None, None);
    t.paragraph(&mut page, "Done task", 7, None, None);
    page.set_text(t);
    for _ in 0..3 {
        let line = random_stroke(rng, 15, 0, 2.0, 24);
        page.add_line(LAYER_1, 1, line);
    }
    let group = page.add_anchored_group(LAYER_1, bullet, -460.0); // a synthetic x near the text origin
    for _ in 0..2 {
        let from = (rng.f32_in(0.0, 200.0), rng.f32_in(0.0, 60.0)); // relative to the anchor
        let line = stroke(rng, 15, 0, 2.0, 16, from);
        page.add_line(group, 1, line);
    }
    page.finish()
}

/// A page with an image between two strokes; returns the page and the PNG file name.
pub(crate) fn image_page(rng: &mut Rng) -> (Vec<u8>, String) {
    let mut page = Page::new();
    let before = random_stroke(rng, 15, 0, 2.0, 24);
    page.add_line(LAYER_1, 1, before);
    let asset = rng.uuid();
    let file_name = format!("{asset}.png");
    let quad = [
        -300.0, 400.0, 0.0, 0.0, 300.0, 400.0, 1.0, 0.0, 300.0, 800.0, 1.0, 1.0, -300.0, 800.0,
        0.0, 1.0,
    ];
    page.add_image(LAYER_1, *asset.as_bytes(), &file_name, quad);
    let after = random_stroke(rng, 15, 0, 2.0, 24);
    page.add_line(LAYER_1, 1, after);
    (page.finish(), file_name)
}

/// An annotated PDF/EPUB page: a highlighter stroke (W20), a glyph highlight, two ballpoint strokes.
pub(crate) fn annotated_page(rng: &mut Rng) -> Vec<u8> {
    let mut page = Page::new();
    let mark = random_stroke(rng, 18, 9, 2.0, 40);
    page.add_line(LAYER_1, 1, mark);
    let glyph = Glyph {
        start: Some(rng.below(400) as u32),
        length: Some(11),
        color: 9,
        text: "placeholder".to_owned(),
        rects: vec![[-300.0, 500.0, 420.0, 40.0]],
        argb: Some(HIGHLIGHT_ARGB),
    };
    page.add_glyph(LAYER_1, glyph);
    for _ in 0..2 {
        let line = random_stroke(rng, 15, 0, 2.0, 30);
        page.add_line(LAYER_1, 1, line);
    }
    page.finish()
}
