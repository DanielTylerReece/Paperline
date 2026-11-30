// SPDX-License-Identifier: AGPL-3.0-or-later
//! The ordered scene of one `.rm` page (R3 §2.5, §2.8; spec §7.1): layers and groups in CRDT
//! z-order with live items only, and typed text as styled paragraphs. Everything borrows from
//! the parsed [`RmFile`]; only the order is computed.
//!
//! Placement follows the group items: a layer is a live `0x04` item in the root group `0:1`'s
//! sequence, a sub-group a live `0x04` item in a layer's sequence (as rmscene and rmc render).
//! SceneTree operations (`0x01`) are not needed to draw and only feed the clock. A node is
//! placed at most once (its first placement in traversal order), so a malformed file cannot
//! loop. Items whose parent is never placed are not drawn; neither are non-group items stored
//! directly under the root. Groups nested deeper than [`MAX_GROUP_DEPTH`] are left out (with
//! everything under them) and reported in `SceneFlags::deep_groups_skipped`; the levels above
//! are drawn, so a malformed file never blanks the whole page.

mod seq;
mod text;

use crate::crdt::{CrdtId, Lww};
use crate::ids::FormatError;
use crate::rm::blocks::{
    BlockView, GlyphItem, GroupItem, ImageItem, ItemEnvelope, Line, LineItem, RootText, SceneInfo,
    TreeNode,
};
use crate::rm::file::{Block, RmFile};
use crate::rm::wire::{Reader, TagType};
use std::cell::Cell;
use std::collections::{HashMap, HashSet};

/// The root group of every page (R3 §2.5).
const ROOT: CrdtId = CrdtId {
    author: 0,
    counter: 1,
};

/// Deepest group nesting drawn: root 0, layers 1, their sub-groups 2 and deeper (R3 §2.5). The
/// limit bounds the recursion on a malformed file; deeper groups are left out and reported.
pub(crate) const MAX_GROUP_DEPTH: usize = 32;

/// One page, ordered for drawing.
pub struct SceneView<'f> {
    layers: Vec<LayerView<'f>>,
    text: Option<TextView<'f>>,
    paper_size: Option<(u32, u32)>,
    background_visible: bool,
    root_document_visible: bool,
    flags: SceneFlags,
}

/// A layer: a group directly under the root.
pub struct LayerView<'f> {
    /// The layer's node id.
    pub id: CrdtId,
    /// The layer's name (user content: never logged).
    pub label: &'f str,
    /// Layer visibility (true when the file does not say).
    pub visible: bool,
    /// Live items, bottom first.
    pub items: Vec<ItemView<'f>>,
}

/// One drawable item.
pub enum ItemView<'f> {
    /// A stroke.
    Line(LineView<'f>),
    /// A text highlight.
    Glyph(&'f GlyphItem),
    /// A 3.27 image placement (only when its unverified layout parsed).
    Image(&'f ImageItem),
    /// A sub-group.
    Group(GroupView<'f>),
}

/// A stroke and where it hangs.
#[derive(Clone, Copy)]
pub struct LineView<'f> {
    /// The item id.
    pub id: CrdtId,
    /// The stroke.
    pub line: &'f Line,
    /// The innermost enclosing anchored group's text anchor; the points are relative to it.
    pub anchor: Option<TextAnchor>,
}

/// A sub-group.
pub struct GroupView<'f> {
    /// The group's node id.
    pub id: CrdtId,
    /// Its text anchor, if it has one.
    pub anchor: Option<TextAnchor>,
    /// Live items, bottom first.
    pub items: Vec<ItemView<'f>>,
}

/// Where a group hangs off the typed text (R3 §2.4 TreeNode fields 7 and 10).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextAnchor {
    /// The anchor character, or `CrdtId::ANCHOR_TOP` / `CrdtId::ANCHOR_BOTTOM`.
    pub char_id: CrdtId,
    /// The group's x origin (`anchor_origin_x`, 0 when absent [I]).
    pub origin_x: f32,
    /// Always 0: the y origin comes from text layout (R3 §2.5), supplied by E12.
    pub origin_y: f32,
}

/// The page's typed text.
pub struct TextView<'f> {
    /// Text origin x.
    pub pos_x: f64,
    /// Text origin y.
    pub pos_y: f64,
    /// Text width.
    pub width: f32,
    /// Paragraphs in reading order.
    pub paragraphs: Vec<Paragraph<'f>>,
}

/// One paragraph.
pub struct Paragraph<'f> {
    /// Id of the `\n` that starts it; `0:0` for the first.
    pub start_id: CrdtId,
    /// Its style.
    pub style: ParagraphStyle,
    /// Its text, in runs of uniform formatting (empty for a blank line).
    pub runs: Vec<TextRun<'f>>,
}

/// A stretch of text with one formatting, from one stored run. No `Debug` (user content).
pub struct TextRun<'f> {
    text: &'f str,
    first_id: CrdtId,
    bold: bool,
    italic: bool,
}

impl TextRun<'_> {
    /// The characters.
    pub fn text(&self) -> &str {
        self.text
    }

    /// Id of the first character; character k has counter `first_id.counter + k`.
    pub fn first_id(&self) -> CrdtId {
        self.first_id
    }

    /// Bold.
    pub fn bold(&self) -> bool {
        self.bold
    }

    /// Italic.
    pub fn italic(&self) -> bool {
        self.italic
    }
}

/// Paragraph styles (spec §8.9 names in the variant docs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParagraphStyle {
    /// Title.
    Title,
    /// Spec "Subheading" (code 3 with f2 = 2, f3 = 3).
    Heading,
    /// Spec "Subheading 2" (code 3 otherwise).
    Subheading,
    /// Body text.
    Body,
    /// Bullet list item; level 0 = top.
    Bullet {
        /// Nesting level.
        level: u8,
    },
    /// Numbered list item; level 0 = top.
    Numbered {
        /// Nesting level.
        level: u8,
    },
    /// Checkbox item.
    Checkbox {
        /// Nesting level.
        level: u8,
        /// Ticked.
        checked: bool,
    },
    /// A code this build does not know; drawn as body text.
    Other(u32),
}

/// What a renderer needs to know about a page beyond its items.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SceneFlags {
    /// An origin named no stored id, two items shared an id, or the order was cyclic.
    pub unresolved_origins: bool,
    /// A live line uses the eraser tools (6 or 8).
    pub has_eraser_lines: bool,
    /// The page places at least one live image.
    pub has_images: bool,
    /// Groups nested deeper than 32 levels (`MAX_GROUP_DEPTH`) were left out with everything
    /// under them; the levels above are drawn (malformed files only).
    pub deep_groups_skipped: bool,
}

impl<'f> SceneView<'f> {
    /// Layers in tree order, bottom first.
    pub fn layers(&self) -> &[LayerView<'f>] {
        &self.layers
    }

    /// The typed text, if the page has a RootText block (the first one, if several).
    pub fn text(&self) -> Option<&TextView<'f>> {
        self.text.as_ref()
    }

    /// The paper size from SceneInfo field 5, if present.
    pub fn paper_size(&self) -> Option<(u32, u32)> {
        self.paper_size
    }

    /// Template visibility (true when the file does not say).
    pub fn background_visible(&self) -> bool {
        self.background_visible
    }

    /// PDF/EPUB background visibility (true when the file does not say).
    pub fn root_document_visible(&self) -> bool {
        self.root_document_visible
    }

    /// Page flags.
    pub fn flags(&self) -> SceneFlags {
        self.flags
    }

    /// Orders a parsed file (see the module doc).
    pub(crate) fn build(file: &'f RmFile) -> Result<SceneView<'f>, FormatError> {
        let mut b = Builder {
            sequences: HashMap::new(),
            nodes: HashMap::new(),
            placed: HashSet::new(),
            unresolved: false,
            deep_skipped: false,
        };
        let mut flags = SceneFlags::default();
        let mut info: Option<&'f SceneInfo> = None;
        let mut root_text: Option<&'f RootText> = None;
        for block in file.blocks() {
            match block.view() {
                Some(BlockView::Line(l)) => {
                    let live = is_live(&l.envelope, l.line.is_some());
                    flags.has_eraser_lines |= live
                        && l.line
                            .as_ref()
                            .is_some_and(|line| matches!(line.tool, 6 | 8));
                    b.add(&l.envelope, Member::Line(l));
                }
                Some(BlockView::Glyph(g)) => b.add(&g.envelope, Member::Glyph(g)),
                Some(BlockView::GroupItem(g)) => b.add(&g.envelope, Member::Group(g)),
                Some(BlockView::Image(i)) => {
                    flags.has_images |= is_live(&i.envelope, i.image.is_some());
                    b.add(&i.envelope, Member::Image(i));
                }
                Some(BlockView::Tombstone(t)) => b.add(&t.envelope, Member::Hidden),
                Some(BlockView::TreeNode(n)) => b.describe(n),
                Some(BlockView::SceneInfo(s)) => {
                    if info.is_none() {
                        info = Some(s);
                    }
                }
                Some(BlockView::RootText(t)) => {
                    if root_text.is_none() {
                        root_text = Some(t);
                    }
                }
                None => {
                    if let Some((envelope, value)) = raw_envelope(block) {
                        flags.has_images |=
                            block.header().kind == 0x0f && is_live(&envelope, value);
                        b.add(&envelope, Member::Hidden);
                    }
                }
                Some(_) => {}
            }
        }
        b.placed.insert(ROOT);
        let mut layers = Vec::new();
        for member in b.ordered(ROOT) {
            let Member::Group(item) = member else {
                continue;
            };
            let Some(node) = item.node.filter(|_| item.envelope.deleted_length == 0) else {
                continue;
            };
            if !b.placed.insert(node) {
                continue;
            }
            let props = b.nodes.get(&node).copied().unwrap_or_default();
            let items = b.items(node, 1, None);
            layers.push(LayerView {
                id: node,
                label: props.label.map_or("", |l| l.value.as_str()),
                visible: props.visible.is_none_or(|v| v.value),
                items,
            });
        }
        let text = root_text.map(|t| {
            let (view, unresolved) = text::build(t);
            b.unresolved |= unresolved;
            view
        });
        flags.unresolved_origins = b.unresolved;
        flags.deep_groups_skipped = b.deep_skipped;
        Ok(SceneView {
            layers,
            text,
            paper_size: info.and_then(|s| s.paper_size),
            background_visible: info
                .and_then(|s| s.background_visible.as_ref())
                .is_none_or(|l| l.value),
            root_document_visible: info
                .and_then(|s| s.root_document_visible.as_ref())
                .is_none_or(|l| l.value),
            flags,
        })
    }
}

/// One member of a group's child sequence.
#[derive(Clone, Copy)]
enum Member<'f> {
    Line(&'f LineItem),
    Glyph(&'f GlyphItem),
    Group(&'f GroupItem),
    Image(&'f ImageItem),
    /// Ordered but never drawn: tombstones and item blocks this build cannot read.
    Hidden,
}

#[derive(Default)]
struct Sequence<'f> {
    entries: Vec<seq::Entry>,
    members: Vec<Member<'f>>,
}

/// A node's registers, merged over every `0x02` block that names it.
#[derive(Default, Clone, Copy)]
struct Node<'f> {
    label: Option<&'f Lww<String>>,
    visible: Option<&'f Lww<bool>>,
    anchor_id: Option<&'f Lww<CrdtId>>,
    anchor_origin_x: Option<&'f Lww<f32>>,
}

impl Node<'_> {
    fn anchor(&self) -> Option<TextAnchor> {
        let char_id = self.anchor_id?.value;
        Some(TextAnchor {
            char_id,
            origin_x: self.anchor_origin_x.map_or(0.0, |x| x.value),
            origin_y: 0.0,
        })
    }
}

/// The later of two register writes [I]: higher counter, then higher author; a tie keeps the
/// first (one TreeNode per node is the norm; xochitl's LWW order is open, R3 §3.6 #4).
fn newer<'f, T>(old: Option<&'f Lww<T>>, new: Option<&'f Lww<T>>) -> Option<&'f Lww<T>> {
    match (old, new) {
        (Some(a), Some(b)) if (b.ts.counter, b.ts.author) > (a.ts.counter, a.ts.author) => Some(b),
        (Some(a), _) => Some(a),
        (None, b) => b,
    }
}

fn is_live(e: &ItemEnvelope, has_value: bool) -> bool {
    e.deleted_length == 0 && has_value
}

struct Builder<'f> {
    sequences: HashMap<CrdtId, Sequence<'f>>,
    nodes: HashMap<CrdtId, Node<'f>>,
    placed: HashSet<CrdtId>,
    unresolved: bool,
    /// A group deeper than `MAX_GROUP_DEPTH` was left out.
    deep_skipped: bool,
}

impl<'f> Builder<'f> {
    fn add(&mut self, e: &ItemEnvelope, member: Member<'f>) {
        let s = self.sequences.entry(e.parent).or_default();
        s.entries.push(seq::Entry {
            id: e.id,
            span: u64::from(e.deleted_length).max(1),
            left: e.left,
            right: e.right,
        });
        s.members.push(member);
    }

    fn describe(&mut self, n: &'f TreeNode) {
        let node = self.nodes.entry(n.node_id).or_default();
        node.label = newer(node.label, n.label.as_ref());
        node.visible = newer(node.visible, n.visible.as_ref());
        node.anchor_id = newer(node.anchor_id, n.anchor_id.as_ref());
        node.anchor_origin_x = newer(node.anchor_origin_x, n.anchor_origin_x.as_ref());
    }

    /// The members of `parent`'s sequence in CRDT order (one entry per piece; deleted runs
    /// may repeat a hidden member).
    fn ordered(&mut self, parent: CrdtId) -> Vec<Member<'f>> {
        let Some(sequence) = self.sequences.get(&parent) else {
            return Vec::new();
        };
        let ordered = seq::order(&sequence.entries);
        self.unresolved |= ordered.unresolved;
        ordered
            .pieces
            .iter()
            .filter_map(|p| sequence.members.get(p.entry).copied())
            .collect()
    }

    /// The live items of `parent`, a group at `depth` (a layer is 1). A sub-group that would sit
    /// deeper than [`MAX_GROUP_DEPTH`] is left out with everything under it, and reported.
    fn items(
        &mut self,
        parent: CrdtId,
        depth: usize,
        inherited: Option<TextAnchor>,
    ) -> Vec<ItemView<'f>> {
        let mut out = Vec::new();
        for member in self.ordered(parent) {
            match member {
                Member::Line(item) => {
                    if let Some(line) = item
                        .line
                        .as_ref()
                        .filter(|_| item.envelope.deleted_length == 0)
                    {
                        out.push(ItemView::Line(LineView {
                            id: item.envelope.id,
                            line,
                            anchor: inherited,
                        }));
                    }
                }
                Member::Glyph(item) => {
                    if is_live(&item.envelope, item.glyph.is_some()) {
                        out.push(ItemView::Glyph(item));
                    }
                }
                Member::Image(item) => {
                    if is_live(&item.envelope, item.image.is_some()) {
                        out.push(ItemView::Image(item));
                    }
                }
                Member::Group(item) => {
                    let Some(node) = item.node.filter(|_| item.envelope.deleted_length == 0) else {
                        continue;
                    };
                    if depth >= MAX_GROUP_DEPTH {
                        self.deep_skipped = true;
                        continue;
                    }
                    if !self.placed.insert(node) {
                        continue;
                    }
                    let anchor = self.nodes.get(&node).and_then(Node::anchor);
                    let items = self.items(node, depth + 1, anchor.or(inherited));
                    out.push(ItemView::Group(GroupView {
                        id: node,
                        anchor,
                        items,
                    }));
                }
                Member::Hidden => {}
            }
        }
        out
    }
}

/// The item envelope of an item block that has no typed view (an image this build cannot
/// read, or an item block of a newer version): fields 1-5 are common to every item type
/// (R3 §2.4). Returns the envelope and whether a non-empty value (field 6) is present.
pub(crate) fn raw_envelope(block: &Block) -> Option<(ItemEnvelope, bool)> {
    if block.view().is_some() || !matches!(block.header().kind, 0x03 | 0x04 | 0x05 | 0x08 | 0x0f) {
        return None;
    }
    let max = Cell::new(0);
    let mut r = Reader::new(block.raw(), 0, &max);
    let mut f = EnvelopeFields::default();
    // A malformed field ends the read; whatever was read before it still counts.
    let _ = envelope_fields(&mut r, &mut f);
    let envelope = ItemEnvelope {
        parent: f.parent?,
        id: f.id?,
        left: f.left?,
        right: f.right?,
        deleted_length: f.deleted?,
    };
    Some((envelope, f.value))
}

#[derive(Default)]
struct EnvelopeFields {
    parent: Option<CrdtId>,
    id: Option<CrdtId>,
    left: Option<CrdtId>,
    right: Option<CrdtId>,
    deleted: Option<u32>,
    value: bool,
}

fn envelope_fields(r: &mut Reader<'_>, f: &mut EnvelopeFields) -> Result<(), FormatError> {
    while let Some(tag) = r.peek_tag() {
        match tag {
            (1, TagType::Id) => f.parent = Some(r.id(1)?),
            (2, TagType::Id) => f.id = Some(r.id(2)?),
            (3, TagType::Id) => f.left = Some(r.id(3)?),
            (4, TagType::Id) => f.right = Some(r.id(4)?),
            (5, TagType::Byte4) => f.deleted = Some(r.u32f(5)?),
            (6, TagType::Sub) => f.value = !r.sub(6)?.at_end(),
            _ => r.skip_field()?,
        }
    }
    Ok(())
}

/// The last id of a deleted run held in an item block without a typed view, else 0
/// (spec §7.2 W7; typed blocks already count theirs in `max_counter`).
pub(crate) fn unread_run_end(block: &Block) -> u64 {
    match raw_envelope(block) {
        Some((e, _)) if e.deleted_length > 0 && !e.id.is_sentinel() => {
            e.id.counter.saturating_add(u64::from(e.deleted_length) - 1)
        }
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rm::blocks::{
        GroupItem, Line, LineItem, Point, RootText, SceneInfo, TextItem, TextStyle, TextValue,
        TombstoneItem, TreeNode, encode_block,
    };
    use crate::rm::file::{HEADER, RmFile};
    use crate::rm::wire::Writer;

    const N: CrdtId = CrdtId::NULL;
    const LAYER_1: CrdtId = CrdtId {
        author: 0,
        counter: 11,
    };

    fn id(author: u8, counter: u64) -> CrdtId {
        CrdtId { author, counter }
    }

    fn env(parent: CrdtId, item: CrdtId, left: CrdtId, deleted: u32) -> ItemEnvelope {
        ItemEnvelope {
            parent,
            id: item,
            left,
            right: N,
            deleted_length: deleted,
        }
    }

    fn stroke(tool: u32) -> Line {
        Line {
            tool,
            color: 0,
            thickness_scale: 2.0,
            starting_length: 0.0,
            points: vec![Point {
                x: 1.0,
                y: 2.0,
                speed: 3,
                width: 16,
                direction: 0,
                pressure: 128,
            }],
            argb: None,
            move_id: None,
        }
    }

    fn line(parent: CrdtId, item: CrdtId, left: CrdtId, tool: u32) -> Vec<u8> {
        let view = BlockView::Line(LineItem {
            envelope: env(parent, item, left, 0),
            line: Some(stroke(tool)),
        });
        encode_block(&view, 0x05, 2, 2).unwrap()
    }

    /// A stroke inserted between `left` and `right` (both stored origins).
    fn line_between(parent: CrdtId, item: CrdtId, left: CrdtId, right: CrdtId) -> Vec<u8> {
        let envelope = ItemEnvelope {
            right,
            ..env(parent, item, left, 0)
        };
        encode_block(
            &BlockView::Line(LineItem {
                envelope,
                line: Some(stroke(15)),
            }),
            0x05,
            2,
            2,
        )
        .unwrap()
    }

    fn deleted_line(parent: CrdtId, item: CrdtId, left: CrdtId, run: u32) -> Vec<u8> {
        encode_block(
            &BlockView::Line(LineItem {
                envelope: env(parent, item, left, run),
                line: None,
            }),
            0x05,
            2,
            2,
        )
        .unwrap()
    }

    fn tombstone(parent: CrdtId, item: CrdtId, left: CrdtId) -> Vec<u8> {
        encode_block(
            &BlockView::Tombstone(TombstoneItem {
                envelope: env(parent, item, left, 1),
            }),
            0x08,
            1,
            1,
        )
        .unwrap()
    }

    fn group(parent: CrdtId, item: CrdtId, left: CrdtId, node: CrdtId) -> Vec<u8> {
        encode_block(
            &BlockView::GroupItem(GroupItem {
                envelope: env(parent, item, left, 0),
                node: Some(node),
            }),
            0x04,
            1,
            1,
        )
        .unwrap()
    }

    fn tree_node(node: CrdtId, label: &str, visible: bool) -> Vec<u8> {
        let view = BlockView::TreeNode(TreeNode {
            node_id: node,
            label: Some(Lww {
                ts: id(0, 12),
                value: label.to_owned(),
            }),
            visible: Some(Lww {
                ts: N,
                value: visible,
            }),
            anchor_id: None,
            anchor_type: None,
            anchor_threshold: None,
            anchor_origin_x: None,
        });
        encode_block(&view, 0x02, 1, 2).unwrap()
    }

    fn anchored_node(node: CrdtId, char_id: CrdtId, origin_x: f32) -> Vec<u8> {
        let ts = id(1, 90);
        let view = BlockView::TreeNode(TreeNode {
            node_id: node,
            label: Some(Lww {
                ts: N,
                value: String::new(),
            }),
            visible: Some(Lww { ts: N, value: true }),
            anchor_id: Some(Lww { ts, value: char_id }),
            anchor_type: Some(Lww { ts, value: 1 }),
            anchor_threshold: Some(Lww { ts, value: 12.5 }),
            anchor_origin_x: Some(Lww {
                ts,
                value: origin_x,
            }),
        });
        encode_block(&view, 0x02, 1, 2).unwrap()
    }

    fn text_item(item: CrdtId, left: CrdtId, right: CrdtId, value: TextValue) -> TextItem {
        TextItem {
            id: item,
            left,
            right,
            deleted_length: 0,
            value,
        }
    }

    fn root_text(items: Vec<TextItem>, styles: Vec<TextStyle>) -> Vec<u8> {
        let view = BlockView::RootText(RootText {
            block_id: N,
            items,
            styles,
            pos_x: -468.0,
            pos_y: 234.0,
            width: 936.0,
        });
        encode_block(&view, 0x07, 1, 1).unwrap()
    }

    /// A `0x0F` block whose value this build cannot read (so it has no typed view).
    /// Hand-written: `encode_block` refuses image blocks.
    fn unreadable_image(item: CrdtId, left: CrdtId, deleted: u32) -> Vec<u8> {
        let mut w = Writer::new();
        w.id(1, LAYER_1);
        w.id(2, item);
        w.id(3, left);
        w.id(4, N);
        w.u32f(5, deleted);
        w.sub(6, |v| v.raw(&[0x07, 0xff, 0xff]));
        let payload = w.into_bytes();
        let mut out = (payload.len() as u32).to_le_bytes().to_vec();
        out.extend_from_slice(&[0, 2, 2, 0x0f]);
        out.extend_from_slice(&payload);
        out
    }

    fn file(parts: &[Vec<u8>]) -> RmFile {
        let mut bytes = HEADER.to_vec();
        for part in parts {
            bytes.extend_from_slice(part);
        }
        RmFile::parse(&bytes).unwrap()
    }

    fn ids(items: &[ItemView<'_>]) -> Vec<(u8, u64)> {
        items
            .iter()
            .map(|i| match i {
                ItemView::Line(l) => (l.id.author, l.id.counter),
                ItemView::Group(g) => (g.id.author, g.id.counter),
                ItemView::Glyph(g) => (g.envelope.id.author, g.envelope.id.counter),
                ItemView::Image(i) => (i.envelope.id.author, i.envelope.id.counter),
            })
            .collect()
    }

    /// Layer 1 with strokes 1:20 .. 1:24 where 1:21..23 were erased into one deleted run,
    /// an erase-split piece 1:40 stored between 1:22 and 1:23 (both inside the run), a tombstone
    /// and a later stroke. Stored in an order unlike the CRDT order.
    fn zorder_parts() -> Vec<Vec<u8>> {
        vec![
            group(ROOT, id(0, 13), N, LAYER_1),
            line(LAYER_1, id(1, 42), id(1, 41), 15),
            tombstone(LAYER_1, id(1, 41), id(1, 24)),
            line_between(LAYER_1, id(1, 40), id(1, 22), id(1, 23)),
            line(LAYER_1, id(1, 24), id(1, 23), 15),
            deleted_line(LAYER_1, id(1, 21), id(1, 20), 3),
            line(LAYER_1, id(1, 20), N, 15),
        ]
    }

    #[test]
    fn layers_follow_the_root_sequence_with_labels_and_visibility() {
        let f = file(&[
            tree_node(LAYER_1, "Layer 1", true),
            tree_node(id(1, 30), "Layer 2", false),
            group(ROOT, id(1, 31), id(0, 13), id(1, 30)),
            group(ROOT, id(0, 13), N, LAYER_1),
            line(LAYER_1, id(1, 40), N, 15),
            line(id(1, 30), id(1, 41), N, 17),
        ]);
        let scene = f.scene().unwrap();
        let layers = scene.layers();
        assert_eq!(
            layers
                .iter()
                .map(|l| (l.id, l.label, l.visible))
                .collect::<Vec<_>>(),
            vec![(LAYER_1, "Layer 1", true), (id(1, 30), "Layer 2", false)]
        );
        assert_eq!(ids(&layers[0].items), vec![(1, 40)]);
        assert_eq!(ids(&layers[1].items), vec![(1, 41)]);
        assert!(!scene.flags().unresolved_origins);
    }

    #[test]
    fn deleted_runs_are_expanded_and_items_keep_crdt_z_order() {
        let f = file(&zorder_parts());
        let scene = f.scene().unwrap();
        // 1:20, [1:21..22 deleted], 1:40, [1:23 deleted], 1:24, [1:41 tombstone], 1:42
        assert_eq!(
            ids(&scene.layers()[0].items),
            vec![(1, 20), (1, 40), (1, 24), (1, 42)]
        );
        assert_eq!(
            (scene.layers()[0].label, scene.layers()[0].visible),
            ("", true),
            "no TreeNode: unnamed, visible"
        );
        assert!(!scene.flags().unresolved_origins);
    }

    #[test]
    fn the_scene_does_not_depend_on_block_order() {
        let mut parts = zorder_parts();
        let want = vec![(1, 20), (1, 40), (1, 24), (1, 42)];
        for _ in 0..parts.len() {
            parts.rotate_left(1);
            assert_eq!(ids(&file(&parts).scene().unwrap().layers()[0].items), want);
            let mut reversed = parts.clone();
            reversed.reverse();
            assert_eq!(
                ids(&file(&reversed).scene().unwrap().layers()[0].items),
                want
            );
        }
    }

    #[test]
    fn anchored_groups_carry_their_anchor_to_their_lines() {
        let f = file(&[
            anchored_node(id(1, 50), id(2, 30), -460.0),
            group(ROOT, id(0, 13), N, LAYER_1),
            line(LAYER_1, id(1, 20), N, 15),
            group(LAYER_1, id(1, 21), id(1, 20), id(1, 50)),
            line(LAYER_1, id(1, 22), id(1, 21), 15),
            line(id(1, 50), id(1, 60), N, 15),
            line(id(1, 50), id(1, 61), id(1, 60), 15),
        ]);
        let scene = f.scene().unwrap();
        let items = &scene.layers()[0].items;
        assert_eq!(ids(items), vec![(1, 20), (1, 50), (1, 22)]);
        let want = TextAnchor {
            char_id: id(2, 30),
            origin_x: -460.0,
            origin_y: 0.0,
        };
        let ItemView::Group(g) = &items[1] else {
            panic!("not a group")
        };
        assert_eq!(g.anchor, Some(want));
        assert_eq!(ids(&g.items), vec![(1, 60), (1, 61)]);
        for item in &g.items {
            let ItemView::Line(l) = item else {
                panic!("not a line")
            };
            assert_eq!(l.anchor, Some(want));
        }
        let ItemView::Line(top) = &items[0] else {
            panic!("not a line")
        };
        assert_eq!(top.anchor, None);
    }

    #[test]
    fn a_node_is_placed_once_so_group_cycles_end() {
        let f = file(&[
            group(ROOT, id(0, 13), N, LAYER_1),
            group(ROOT, id(0, 14), id(0, 13), LAYER_1),
            group(LAYER_1, id(1, 21), N, id(1, 50)),
            group(id(1, 50), id(1, 70), N, LAYER_1),
            group(id(1, 50), id(1, 71), id(1, 70), id(1, 50)),
            group(id(1, 50), id(1, 72), id(1, 71), ROOT),
        ]);
        let scene = f.scene().unwrap();
        assert_eq!(scene.layers().len(), 1, "layer 1 is placed once");
        let ItemView::Group(g) = &scene.layers()[0].items[0] else {
            panic!("not a group")
        };
        assert!(g.items.is_empty());
    }

    #[test]
    fn deep_nesting_keeps_the_first_32_levels_and_is_flagged() {
        // The layer is depth 1 and places group 1:100 (depth 2); group 1:(100+j) places
        // 1:(101+j), so chain(k) nests groups down to depth k + 2. Every group holds one
        // stroke 1:(300+j), so each level that is drawn shows.
        let chain = |k: u64| {
            let mut parts = vec![
                group(ROOT, id(0, 13), N, LAYER_1),
                group(LAYER_1, id(1, 200), N, id(1, 100)),
            ];
            for j in 0..=k {
                parts.push(line(id(1, 100 + j), id(1, 300 + j), N, 15));
                if j < k {
                    parts.push(group(id(1, 100 + j), id(1, 201 + j), N, id(1, 101 + j)));
                }
            }
            parts
        };
        // (deepest level drawn, strokes drawn), following the group of each level.
        fn walk(scene: &SceneView<'_>) -> (usize, usize) {
            let (mut depth, mut strokes) = (1, 0);
            let mut items = &scene.layers()[0].items;
            loop {
                strokes += items
                    .iter()
                    .filter(|i| matches!(i, ItemView::Line(_)))
                    .count();
                match items.iter().find_map(|i| match i {
                    ItemView::Group(g) => Some(g),
                    _ => None,
                }) {
                    Some(g) => {
                        depth += 1;
                        items = &g.items;
                    }
                    None => return (depth, strokes),
                }
            }
        }
        let at_limit = file(&chain(30));
        let s = at_limit.scene().unwrap();
        assert_eq!(
            walk(&s),
            (32, 31),
            "depth 32 (MAX_GROUP_DEPTH): every level drawn"
        );
        assert_eq!(
            s.flags(),
            SceneFlags::default(),
            "positive control: nothing left out, nothing unresolved"
        );
        for k in [31, 200] {
            let over = file(&chain(k));
            let s = over.scene().unwrap();
            assert_eq!(
                walk(&s),
                (32, 31),
                "chain({k}): the first 32 levels drawn, deeper ones left out"
            );
            assert!(s.flags().deep_groups_skipped, "chain({k}): flagged");
            assert!(
                !s.flags().unresolved_origins,
                "chain({k}): every origin resolved; only the depth is reported"
            );
        }
    }

    #[test]
    fn typed_text_has_paragraphs_styles_formatting_and_split_runs() {
        // ids: "Title\nBody text" = 1:10..24 ('\n' = 1:15); bold on (1:30) between "Body " and
        // "text" splits that run; bold off (1:31); "\nItem" = 1:32..36; italic on (1:37);
        // "\nDone" = 1:38..42; a deleted run 1:50..52; "?" (1:60) typed inside that run;
        // "!" (1:53) after it. Items are stored out of order on purpose.
        let items = vec![
            text_item(id(1, 53), id(1, 52), N, TextValue::Text("!".to_owned())),
            text_item(
                id(1, 60),
                id(1, 51),
                id(1, 52),
                TextValue::Text("?".to_owned()),
            ),
            TextItem {
                id: id(1, 50),
                left: id(1, 42),
                right: N,
                deleted_length: 3,
                value: TextValue::Text(String::new()),
            },
            text_item(
                id(1, 38),
                id(1, 37),
                N,
                TextValue::Text("\nDone".to_owned()),
            ),
            text_item(id(1, 37), id(1, 36), N, TextValue::Format(3)),
            text_item(
                id(1, 32),
                id(1, 31),
                N,
                TextValue::Text("\nItem".to_owned()),
            ),
            text_item(id(1, 31), id(1, 24), N, TextValue::Format(2)),
            text_item(id(1, 30), id(1, 20), id(1, 21), TextValue::Format(1)),
            text_item(
                id(1, 10),
                N,
                N,
                TextValue::Text("Title\nBody text".to_owned()),
            ),
        ];
        let style = |char_id, code| TextStyle {
            char_id,
            ts: id(1, 5),
            style: code,
            f2: None,
            f3: None,
        };
        let styles = vec![
            style(N, 2),
            style(id(1, 15), 1),
            style(id(1, 32), 4),
            style(id(1, 38), 7),
        ];
        let f = file(&[root_text(items, styles)]);
        let scene = f.scene().unwrap();
        let text = scene.text().unwrap();
        assert_eq!((text.pos_x, text.pos_y, text.width), (-468.0, 234.0, 936.0));
        type Para = (CrdtId, ParagraphStyle, Vec<(String, CrdtId, bool, bool)>);
        let got: Vec<Para> = text
            .paragraphs
            .iter()
            .map(|p| {
                (
                    p.start_id,
                    p.style,
                    p.runs
                        .iter()
                        .map(|r| (r.text().to_owned(), r.first_id(), r.bold(), r.italic()))
                        .collect(),
                )
            })
            .collect();
        let run = |s: &str, at: CrdtId, bold: bool, italic: bool| (s.to_owned(), at, bold, italic);
        assert_eq!(
            got,
            vec![
                (
                    N,
                    ParagraphStyle::Title,
                    vec![run("Title", id(1, 10), false, false)]
                ),
                (
                    id(1, 15),
                    ParagraphStyle::Body,
                    vec![
                        run("Body ", id(1, 16), false, false),
                        run("text", id(1, 21), true, false)
                    ]
                ),
                (
                    id(1, 32),
                    ParagraphStyle::Bullet { level: 0 },
                    vec![run("Item", id(1, 33), false, false)]
                ),
                (
                    id(1, 38),
                    ParagraphStyle::Checkbox {
                        level: 0,
                        checked: true
                    },
                    vec![
                        run("Done", id(1, 39), false, true),
                        run("?", id(1, 60), false, true),
                        run("!", id(1, 53), false, true)
                    ]
                ),
            ]
        );
        assert!(!scene.flags().unresolved_origins);
    }

    #[test]
    fn a_run_split_many_times_is_sliced_piece_by_piece() {
        // "abcdéfgh" = 1:10..17, with a format code typed after each of 'a', 'c' and 'é'
        // (bold on, bold off, bold on): four pieces of one stored run, in reading order.
        let items = vec![
            text_item(id(1, 40), id(1, 14), id(1, 15), TextValue::Format(1)),
            text_item(id(1, 30), id(1, 10), id(1, 11), TextValue::Format(1)),
            text_item(id(1, 31), id(1, 12), id(1, 13), TextValue::Format(2)),
            text_item(id(1, 10), N, N, TextValue::Text("abcdéfgh".to_owned())),
        ];
        let f = file(&[root_text(items, Vec::new())]);
        let scene = f.scene().unwrap();
        let runs: Vec<(String, u64, bool)> = scene.text().unwrap().paragraphs[0]
            .runs
            .iter()
            .map(|r| (r.text().to_owned(), r.first_id().counter, r.bold()))
            .collect();
        assert_eq!(
            runs,
            vec![
                ("a".to_owned(), 10, false),
                ("bc".to_owned(), 11, true),
                ("dé".to_owned(), 13, false),
                ("fgh".to_owned(), 15, true),
            ]
        );
    }

    #[test]
    fn scene_info_and_flags() {
        let info = BlockView::SceneInfo(SceneInfo {
            current_layer: Some(Lww {
                ts: id(0, 14),
                value: LAYER_1,
            }),
            background_visible: Some(Lww {
                ts: id(1, 50),
                value: false,
            }),
            root_document_visible: None,
            paper_size: Some((1404, 1872)),
        });
        let gone = BlockView::Line(LineItem {
            envelope: env(LAYER_1, id(1, 22), id(1, 21), 1),
            line: Some(stroke(6)),
        });
        let f = file(&[
            encode_block(&info, 0x0d, 0, 1).unwrap(),
            group(ROOT, id(0, 13), N, LAYER_1),
            line(LAYER_1, id(1, 20), N, 6),
            line(LAYER_1, id(1, 21), id(9, 9), 15),
            encode_block(&gone, 0x05, 2, 2).unwrap(),
        ]);
        let scene = f.scene().unwrap();
        assert_eq!(scene.paper_size(), Some((1404, 1872)));
        assert!(!scene.background_visible());
        assert!(scene.root_document_visible(), "absent means visible");
        assert_eq!(
            scene.flags(),
            SceneFlags {
                unresolved_origins: true,
                has_eraser_lines: true,
                has_images: false,
                deep_groups_skipped: false
            }
        );
        // 1:21's left origin names no stored id: it starts the sequence like 1:20 (older first).
        assert_eq!(
            ids(&scene.layers()[0].items),
            vec![(1, 20), (1, 21)],
            "a value with deleted_length 1 is not drawn"
        );
        let empty = RmFile::parse(HEADER).unwrap();
        let e = empty.scene().unwrap();
        assert!(e.layers().is_empty() && e.text().is_none() && e.paper_size().is_none());
        assert!(e.background_visible() && e.root_document_visible());
        assert_eq!(e.flags(), SceneFlags::default());
    }

    #[test]
    fn an_erased_eraser_stroke_does_not_set_the_flag() {
        let f = file(&[
            group(ROOT, id(0, 13), N, LAYER_1),
            line(LAYER_1, id(1, 20), N, 15),
            deleted_line(LAYER_1, id(1, 21), id(1, 20), 1),
        ]);
        assert_eq!(f.scene().unwrap().flags(), SceneFlags::default());
        let with = file(&[
            group(ROOT, id(0, 13), N, LAYER_1),
            line(LAYER_1, id(1, 20), N, 8),
        ]);
        assert!(
            with.scene().unwrap().flags().has_eraser_lines,
            "positive control: a live tool-8 line sets it"
        );
    }

    #[test]
    fn an_unreadable_image_still_orders_its_neighbours_and_sets_has_images() {
        let f = file(&[
            group(ROOT, id(0, 13), N, LAYER_1),
            line(LAYER_1, id(1, 20), N, 15),
            unreadable_image(id(1, 21), id(1, 20), 0),
            line(LAYER_1, id(1, 22), id(1, 21), 15),
        ]);
        assert!(
            f.blocks()[2].view().is_none(),
            "the value does not parse, so A3 gives no typed view"
        );
        let scene = f.scene().unwrap();
        assert_eq!(ids(&scene.layers()[0].items), vec![(1, 20), (1, 22)]);
        assert_eq!(
            scene.flags(),
            SceneFlags {
                unresolved_origins: false,
                has_eraser_lines: false,
                has_images: true,
                deep_groups_skipped: false
            }
        );
        let erased = file(&[
            group(ROOT, id(0, 13), N, LAYER_1),
            unreadable_image(id(1, 21), N, 1),
        ]);
        assert!(
            !erased.scene().unwrap().flags().has_images,
            "a deleted placement is not an image"
        );
    }

    #[test]
    fn clock_counts_runs_timestamps_and_unread_blocks_but_not_sentinels() {
        let base = vec![
            root_text(
                vec![text_item(
                    id(1, 10),
                    N,
                    N,
                    TextValue::Text("hello".to_owned()),
                )],
                Vec::new(),
            ),
            anchored_node(id(1, 50), CrdtId::ANCHOR_BOTTOM, -460.0),
            deleted_line(LAYER_1, id(1, 20), N, 5),
        ];
        assert_eq!(
            file(&base).clock(),
            90,
            "the anchor's LWW timestamps; the sentinel value is ignored"
        );
        let mut with_image = base.clone();
        with_image.push(unreadable_image(id(1, 100), id(1, 24), 7));
        assert_eq!(
            file(&with_image).clock(),
            106,
            "an unread block's deleted run counts to its last id"
        );
        assert_eq!(RmFile::parse(HEADER).unwrap().clock(), 0);
        // The clock can reach the top of the counter space; minting `clock + 1` must refuse it.
        let top = file(&[deleted_line(LAYER_1, id(1, u64::MAX - 2), N, 9)]);
        assert_eq!(top.clock(), u64::MAX);
        assert_eq!(top.clock().checked_add(1), None);
    }
}
