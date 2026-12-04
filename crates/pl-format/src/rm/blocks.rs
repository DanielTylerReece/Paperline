// SPDX-License-Identifier: AGPL-3.0-or-later
//! Typed views of the `.rm` v6 blocks (R3 §2.3, §2.4). Views are read beside the raw payload;
//! they hold the fields Paperline uses and never stand in for the bytes (spec §7.2 W1).
//! Types that carry typed or highlighted text have no `Debug` (spec §13.3).

mod encode;
mod parse;

use crate::crdt::{CrdtId, Lww};

pub use encode::encode_block;
pub(crate) use parse::parse_view;

/// Typed view of one block.
pub enum BlockView {
    /// `0x09` author table.
    AuthorIds(AuthorIds),
    /// `0x00` migration info.
    Migration(MigrationInfo),
    /// `0x0A` page statistics.
    PageInfo(PageInfo),
    /// `0x0D` scene info.
    SceneInfo(SceneInfo),
    /// `0x01` scene-tree operation (create or move a group node).
    SceneTree(SceneTreeOp),
    /// `0x02` group node properties.
    TreeNode(TreeNode),
    /// `0x07` typed text.
    RootText(RootText),
    /// `0x04` a child group placed in a sequence.
    GroupItem(GroupItem),
    /// `0x05` a stroke.
    Line(LineItem),
    /// `0x03` a text highlight.
    Glyph(GlyphItem),
    /// `0x08` a deleted item with no value.
    Tombstone(TombstoneItem),
    /// `0x0E` image asset declarations (3.27+).
    ImageInfo(ImageInfo),
    /// `0x0F` an image placement (3.27+).
    Image(ImageItem),
    /// A block type outside the catalogue (kept verbatim).
    Unknown,
}

/// `0x09`: `varuint n; n × [0:sub { varuint 16, 16 bytes UUID, u16 LE author_index }]`.
/// UUID bytes are RFC 4122 big-endian (R3 §2.4); rmscene's `bytes_le` reading is wrong.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorIds {
    /// `(author index, UUID)` in file order. Indices are 1..n; 0 is the implicit initial author.
    pub authors: Vec<(u16, uuid::Uuid)>,
}

/// `0x00`: `1:id migration_id, 2:b1 is_device, [3:b1 unknown]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationInfo {
    /// The migration id (R3 §2.4).
    pub migration_id: CrdtId,
    /// 1 = written by a tablet, 0 = written by an app [I].
    pub is_device: bool,
    /// Field 3, written since 3.2.2.
    pub unknown: Option<bool>,
}

/// `0x0A`: `1:b4 loads, 2:b4 merges, 3:b4 text chars, 4:b4 text lines, [5:b4 type folio use]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageInfo {
    /// Times the page was loaded.
    pub loads_count: u32,
    /// CRDT merges performed on the page.
    pub merges_count: u32,
    /// Characters of typed text.
    pub text_chars_count: u32,
    /// Lines of typed text.
    pub text_lines_count: u32,
    /// Keyboard use count (since 3.2.2).
    pub type_folio_use_count: Option<u32>,
}

/// `0x0D`: `1:LWW id current_layer, 2:LWW bool background_visible, 3:LWW bool
/// root_document_visible, [5:sub {u32 w, u32 h} paper_size]`; fields 6-9 (3.27) stay raw.
#[derive(Debug, Clone, PartialEq)]
pub struct SceneInfo {
    /// The layer new strokes go to.
    pub current_layer: Option<Lww<CrdtId>>,
    /// Template visibility [I].
    pub background_visible: Option<Lww<bool>>,
    /// PDF background visibility [I].
    pub root_document_visible: Option<Lww<bool>>,
    /// Paper size in page units; may be absent while fields 6+ exist (rmscene PR #59).
    pub paper_size: Option<(u32, u32)>,
}

/// `0x01`: `1:id tree_id, 2:id node_id, 3:b1 is_update, 4:sub { 1:id parent_id }`.
/// Create: `node_id = 0:0`, creates group `tree_id` under `parent_id`. Move: `node_id = X`,
/// operation `tree_id` moves node X to `parent_id` (`0:0` = detached).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SceneTreeOp {
    /// The new node (create) or the operation's id (move).
    pub tree_id: CrdtId,
    /// `0:0` for a create, else the node being moved.
    pub node_id: CrdtId,
    /// Field 3 as stored.
    pub is_update: bool,
    /// The parent group.
    pub parent_id: CrdtId,
}

/// `0x02`: `1:id node_id, 2:LWW string label, 3:LWW bool visible, [7:LWW id anchor_id,
/// 8:LWW byte anchor_type, 9:LWW float anchor_threshold, 10:LWW float anchor_origin_x]`.
/// Label text is a layer name, which is user content: no `Debug`.
#[derive(Clone, PartialEq)]
pub struct TreeNode {
    /// The group this block describes.
    pub node_id: CrdtId,
    /// Layer name; `""` for sub-groups.
    pub label: Option<Lww<String>>,
    /// Layer visibility.
    pub visible: Option<Lww<bool>>,
    /// Text character the group is anchored to, or an anchor sentinel.
    pub anchor_id: Option<Lww<CrdtId>>,
    /// Anchor kind (R3 §2.4).
    pub anchor_type: Option<Lww<u8>>,
    /// Anchor threshold (R3 §2.4).
    pub anchor_threshold: Option<Lww<f32>>,
    /// The group's x origin (R3 §2.4).
    pub anchor_origin_x: Option<Lww<f32>>,
}

/// The envelope shared by scene items (`0x03/0x04/0x05/0x08/0x0F`):
/// `1:id parent_id, 2:id item_id, 3:id left_id, 4:id right_id, 5:b4 deleted_length, [6:sub value]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ItemEnvelope {
    /// The group whose child sequence this item belongs to.
    pub parent: CrdtId,
    /// The item's id; a deleted run covers `id .. id + deleted_length - 1`.
    pub id: CrdtId,
    /// CRDT left origin (`0:0` = sequence start).
    pub left: CrdtId,
    /// CRDT right origin (`0:0` = sequence end).
    pub right: CrdtId,
    /// 0 = live; N > 0 = N consecutive deleted ids.
    pub deleted_length: u32,
}

/// `0x05` stroke.
#[derive(Debug, Clone, PartialEq)]
pub struct LineItem {
    /// Sequence envelope.
    pub envelope: ItemEnvelope,
    /// The stroke; `None` = deleted.
    pub line: Option<Line>,
}

/// Line value: `u8 0x03, 1:b4 tool, 2:b4 color, 3:b8 thickness_scale, 4:b4 starting_length,
/// 5:sub points, 6:id timestamp, [7:id move_id], [8:b4 ARGB]`.
#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    /// Tool id (R3 §2.6).
    pub tool: u32,
    /// Colour code (R3 §2.6); 9 = see `argb`.
    pub color: u32,
    /// Base width multiplier.
    pub thickness_scale: f64,
    /// Field 4; meaning unknown (R3 §2.4).
    pub starting_length: f32,
    /// The points, always in the v2 units (v1 records are converted on read).
    pub points: Vec<Point>,
    /// Explicit colour `A<<24 | R<<16 | G<<8 | B` (field 8).
    pub argb: Option<u32>,
    /// The deleted item this line replaced when it was moved (field 7).
    pub move_id: Option<CrdtId>,
}

/// One stroke point, v2 record (14 bytes on disk, R3 §2.4).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point {
    /// Page units, origin at the horizontal centre.
    pub x: f32,
    /// Page units, origin at the top.
    pub y: f32,
    /// Pen speed.
    pub speed: u16,
    /// 4 × pixel width.
    pub width: u16,
    /// Tilt angle, 0..2π mapped to 0..255.
    pub direction: u8,
    /// 0..255.
    pub pressure: u8,
}

/// `0x04`: value `u8 0x02, 2:id node_id`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupItem {
    /// Sequence envelope.
    pub envelope: ItemEnvelope,
    /// The SceneTree node placed here; `None` = deleted.
    pub node: Option<CrdtId>,
}

/// `0x03` text highlight. Holds copied document text: no `Debug`.
#[derive(Clone, PartialEq)]
pub struct GlyphItem {
    /// Sequence envelope.
    pub envelope: ItemEnvelope,
    /// The highlight; `None` = deleted.
    pub glyph: Option<Glyph>,
}

/// Glyph value: `u8 0x01, [2:b4 start], [3:b4 length], 4:b4 color, 5:sub string, 6:sub rects
/// (varuint n, n × {f64 x, y, w, h}), [10:b4 ARGB]`; fields 7-9 stay raw.
#[derive(Clone, PartialEq)]
pub struct Glyph {
    /// Character offset in the page's text layer.
    pub start: Option<u32>,
    /// Characters covered.
    pub length: Option<u32>,
    /// Colour code.
    pub color: u32,
    /// The highlighted text.
    pub text: String,
    /// Rectangles `[x, y, w, h]` in page units.
    pub rects: Vec<[f64; 4]>,
    /// Explicit colour.
    pub argb: Option<u32>,
}

/// `0x08`: an envelope with no value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TombstoneItem {
    /// Sequence envelope.
    pub envelope: ItemEnvelope,
}

/// `0x07` typed text: `1:id block_id, 2:sub { 1:sub { 1:sub { varuint n; n × 0:sub item } },
/// 2:sub { 1:sub { varuint m; m × style } } }, 3:sub { f64 pos_x, f64 pos_y }, 4:b4 f32 width`;
/// field 5 stays raw. No `Debug`.
#[derive(Clone, PartialEq)]
pub struct RootText {
    /// Always `0:0`.
    pub block_id: CrdtId,
    /// Text items in file order (not reading order).
    pub items: Vec<TextItem>,
    /// Paragraph style registers.
    pub styles: Vec<TextStyle>,
    /// Text origin x (RM2: -468).
    pub pos_x: f64,
    /// Text origin y (RM2: 234).
    pub pos_y: f64,
    /// Text width (RM2: 936).
    pub width: f32,
}

/// A text item: `2:id item_id, 3:id left, 4:id right, 5:b4 deleted_length, [6:sub string]`.
/// A run of k characters occupies ids `id .. id + k - 1`.
#[derive(Clone, PartialEq)]
pub struct TextItem {
    /// First id of the run.
    pub id: CrdtId,
    /// Left origin.
    pub left: CrdtId,
    /// Right origin.
    pub right: CrdtId,
    /// Deleted ids this item covers (0 = live).
    pub deleted_length: u32,
    /// Text or a format code.
    pub value: TextValue,
}

/// What a text item holds.
#[derive(Clone, PartialEq)]
pub enum TextValue {
    /// Characters (empty for a deleted item).
    Text(String),
    /// An inline format code: 1 bold on, 2 bold off, 3 italic on, 4 italic off. Occupies one id.
    Format(u32),
}

/// A paragraph style register: `CrdtId char_id (untagged), 1:id timestamp,
/// 2:sub { 1:b1 style, [2:b1 f2], [3:b4 f3] }`. Keyed by the id of the `\n` that starts the
/// paragraph (`0:0` for the first paragraph).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextStyle {
    /// The paragraph's starting `\n`.
    pub char_id: CrdtId,
    /// The write's id.
    pub ts: CrdtId,
    /// Style code (R3 §2.4 table).
    pub style: u8,
    /// Second byte (heading level marker).
    pub f2: Option<u8>,
    /// Third value (nesting level).
    pub f3: Option<u32>,
}

/// `0x0E`: `1:sub { varuint n; n × 0:sub { 16 bytes asset UUID, 1:LWW string filename, .. } }`.
/// Layout from rmscene PR #54, unverified (R3 §2.4).
#[derive(Clone, PartialEq, Eq)]
pub struct ImageInfo {
    /// `(asset id bytes as stored, PNG file name)`.
    pub assets: Vec<([u8; 16], String)>,
}

/// `0x0F`: value `u8 0x07, 1:LWW bytes asset(16), 2:id, 3:sub { varuint n; n × f32 }, .., [5:id move_id]`.
#[derive(Debug, Clone, PartialEq)]
pub struct ImageItem {
    /// Sequence envelope.
    pub envelope: ItemEnvelope,
    /// The placement; `None` = deleted.
    pub image: Option<Image>,
}

/// An image placement.
#[derive(Debug, Clone, PartialEq)]
pub struct Image {
    /// Asset id bytes as stored (byte order unverified, R3 §6 Q9).
    pub asset: [u8; 16],
    /// Quad as `4 × (x, y, u, v)`.
    pub quad: Vec<f32>,
    /// The placement this one replaced.
    pub move_id: Option<CrdtId>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::FormatError;
    use crate::rm::file::{HEADER, RmFile};
    use crate::rm::testutil::{
        A, AUTHOR_A, envelope, id, image_info_payload, line_payload, lww_bool, one,
        root_text_payload,
    };
    use crate::rm::wire::Writer;

    fn view_of(bytes: &[u8]) -> RmFile {
        RmFile::parse(bytes).unwrap()
    }

    #[test]
    fn author_uuids_are_read_big_endian() {
        let mut w = Writer::new();
        w.varuint(1);
        w.sub(0, |s| {
            s.varuint(16);
            s.raw(&[
                0x5a, 0x5a, 0x5a, 0x5a, 0, 0, 0x40, 0, 0x80, 0, 0, 0, 0, 0, 0, 0x0a,
            ]);
            s.u16(1);
        });
        let f = view_of(&one(1, 1, 0x09, &w.into_bytes()));
        let Some(BlockView::AuthorIds(a)) = f.blocks()[0].view() else {
            panic!("not an author block")
        };
        assert_eq!(
            a.authors,
            vec![(1, uuid::Uuid::parse_str(AUTHOR_A).unwrap())]
        );
        // rmscene's bytes_le reading would give a different UUID (R3 §2.4, §3.6 pitfall 1).
        let le = uuid::Uuid::from_bytes_le([
            0x5a, 0x5a, 0x5a, 0x5a, 0, 0, 0x40, 0, 0x80, 0, 0, 0, 0, 0, 0, 0x0a,
        ]);
        assert_ne!(a.authors[0].1, le);
        assert_eq!(
            f.author_index(uuid::Uuid::parse_str(AUTHOR_A).unwrap()),
            Some(1)
        );
        assert_eq!(f.author_index(le), None);
    }

    #[test]
    fn author_index_above_255_is_not_a_crdt_author() {
        let mut w = Writer::new();
        w.varuint(1);
        w.sub(0, |s| {
            s.varuint(16);
            s.raw(&[7; 16]);
            s.u16(300);
        });
        let f = view_of(&one(1, 1, 0x09, &w.into_bytes()));
        assert_eq!(f.author_index(uuid::Uuid::from_bytes([7; 16])), None);
    }

    #[test]
    fn author_index_zero_is_the_implicit_author_and_never_returned() {
        // Index 0 is the implicit initial author (R3 §2.4); a table entry claiming it is not a
        // registration, so `author_index` keeps to 1..=255 as documented.
        let mut w = Writer::new();
        w.varuint(2);
        for (bytes, index) in [([7u8; 16], 0u16), ([8; 16], 255)] {
            w.sub(0, |s| {
                s.varuint(16);
                s.raw(&bytes);
                s.u16(index);
            });
        }
        let f = view_of(&one(1, 1, 0x09, &w.into_bytes()));
        assert_eq!(f.author_index(uuid::Uuid::from_bytes([7; 16])), None);
        assert_eq!(f.author_index(uuid::Uuid::from_bytes([8; 16])), Some(255));
    }

    #[test]
    fn what_follows_untagged_sub_block_contents_still_feeds_the_clock() {
        // Fix round 1: paper size, RootText position, glyph rectangles, an image quad and an
        // author entry are read as raw values; fields after those values are stepped over too.
        let mut w = Writer::new();
        w.sub(5, |s| {
            s.u32(1404);
            s.u32(1872);
            s.id(3, id(1, 77));
        });
        let f = view_of(&one(0, 1, 0x0d, &w.into_bytes()));
        assert!(
            matches!(f.blocks()[0].view(), Some(BlockView::SceneInfo(s)) if s.paper_size == Some((1404, 1872)))
        );
        assert_eq!(f.blocks()[0].max_counter(), 77, "paper size");

        let mut w = Writer::new();
        w.id(1, CrdtId::NULL);
        w.sub(3, |p| {
            p.f64(-468.0);
            p.f64(234.0);
            p.id(3, id(1, 78));
        });
        w.f32f(4, 936.0);
        let f = view_of(&one(1, 1, 0x07, &w.into_bytes()));
        assert!(matches!(f.blocks()[0].view(), Some(BlockView::RootText(t)) if t.pos_y == 234.0));
        assert_eq!(f.blocks()[0].max_counter(), 78, "text position");

        let mut w = Writer::new();
        envelope(&mut w, id(0, 11), A, CrdtId::NULL, CrdtId::NULL, 0);
        w.sub(6, |v| {
            v.u8(0x01);
            v.u32f(4, 9);
            v.sub(5, |s| {
                s.varuint(0);
                s.u8(1);
            });
            v.sub(6, |r| {
                r.varuint(1);
                for f in [1.0f64, 2.0, 3.0, 4.0] {
                    r.f64(f);
                }
                r.id(3, id(1, 79));
            });
        });
        let f = view_of(&one(1, 1, 0x03, &w.into_bytes()));
        assert!(
            matches!(f.blocks()[0].view(), Some(BlockView::Glyph(g)) if g.glyph.as_ref().is_some_and(|g| g.rects.len() == 1))
        );
        assert_eq!(f.blocks()[0].max_counter(), 79, "glyph rectangles");

        let mut w = Writer::new();
        envelope(&mut w, id(0, 11), A, CrdtId::NULL, CrdtId::NULL, 0);
        w.sub(6, |v| {
            v.u8(0x07);
            v.sub(1, |s| s.raw(&[0x42; 16]));
            v.sub(3, |q| {
                q.varuint(2);
                q.f32(0.5);
                q.f32(1.5);
                q.id(3, id(1, 85));
            });
        });
        let f = view_of(&one(2, 2, 0x0f, &w.into_bytes()));
        assert!(
            matches!(f.blocks()[0].view(), Some(BlockView::Image(i)) if i.image.as_ref().is_some_and(|i| i.quad == [0.5, 1.5]))
        );
        assert_eq!(f.blocks()[0].max_counter(), 85, "image quad");

        let mut w = Writer::new();
        w.varuint(1);
        w.sub(0, |s| {
            s.varuint(16);
            s.raw(&[7; 16]);
            s.u16(1);
            s.id(3, id(1, 86));
        });
        let f = view_of(&one(1, 1, 0x09, &w.into_bytes()));
        assert_eq!(f.author_index(uuid::Uuid::from_bytes([7; 16])), Some(1));
        assert_eq!(f.blocks()[0].max_counter(), 86, "author entry");
    }

    #[test]
    fn scene_info_reads_by_tag_and_tolerates_a_missing_field_5() {
        // rmscene PR #59: 3.27 can omit field 5 and still write 6+. Field 9 is a byte, not a bool.
        let mut w = Writer::new();
        w.sub(1, |s| {
            s.id(1, CrdtId::NULL);
            s.id(2, id(0, 11));
        });
        lww_bool(&mut w, 2, CrdtId::NULL, true);
        lww_bool(&mut w, 3, id(1, 33), false);
        w.sub(6, |s| {
            s.id(1, id(1, 90));
            s.sub(2, |v| v.raw(&[0; 32]));
        });
        w.sub(9, |s| {
            s.id(1, id(2, 95));
            s.sub(2, |v| v.u8(2));
        });
        let bytes = one(0, 1, 0x0d, &w.into_bytes());
        let f = view_of(&bytes);
        let Some(BlockView::SceneInfo(s)) = f.blocks()[0].view() else {
            panic!()
        };
        assert_eq!(
            s.current_layer,
            Some(Lww {
                ts: CrdtId::NULL,
                value: id(0, 11)
            })
        );
        assert_eq!(
            s.background_visible,
            Some(Lww {
                ts: CrdtId::NULL,
                value: true
            })
        );
        assert_eq!(
            s.root_document_visible,
            Some(Lww {
                ts: id(1, 33),
                value: false
            })
        );
        assert_eq!(s.paper_size, None);
        assert_eq!(
            f.blocks()[0].max_counter(),
            95,
            "timestamps of fields kept raw still feed the clock"
        );
        assert_eq!(f.encode(), bytes);
    }

    #[test]
    fn scene_info_paper_size() {
        let mut w = Writer::new();
        w.sub(5, |s| {
            s.u32(1404);
            s.u32(1872);
        });
        let f = view_of(&one(0, 1, 0x0d, &w.into_bytes()));
        let Some(BlockView::SceneInfo(s)) = f.blocks()[0].view() else {
            panic!()
        };
        assert_eq!(s.paper_size, Some((1404, 1872)));
    }

    #[test]
    fn a_v2_line_with_move_id_and_argb() {
        let mut w = Writer::new();
        envelope(&mut w, id(0, 11), A, id(1, 19), CrdtId::NULL, 0);
        w.sub(6, |v| {
            v.u8(0x03);
            v.u32f(1, 18);
            v.u32f(2, 9);
            v.f64f(3, 2.0);
            v.f32f(4, 0.0);
            v.sub(5, |p| {
                for i in 0..2u16 {
                    p.f32(-10.0 + f32::from(i));
                    p.f32(20.5);
                    p.u16(3);
                    p.u16(112);
                    p.u8(64);
                    p.u8(200);
                }
            });
            v.id(6, id(1, 77));
            v.id(7, id(1, 5));
            v.u32f(8, 0xff12_3456);
        });
        let bytes = one(2, 2, 0x05, &w.into_bytes());
        let f = view_of(&bytes);
        let Some(BlockView::Line(item)) = f.blocks()[0].view() else {
            panic!()
        };
        assert_eq!(
            item.envelope,
            ItemEnvelope {
                parent: id(0, 11),
                id: A,
                left: id(1, 19),
                right: CrdtId::NULL,
                deleted_length: 0
            }
        );
        let line = item.line.as_ref().unwrap();
        assert_eq!(
            (
                line.tool,
                line.color,
                line.thickness_scale,
                line.starting_length
            ),
            (18, 9, 2.0, 0.0)
        );
        assert_eq!(line.points.len(), 2);
        assert_eq!(
            line.points[1],
            Point {
                x: -9.0,
                y: 20.5,
                speed: 3,
                width: 112,
                direction: 64,
                pressure: 200
            }
        );
        assert_eq!(line.move_id, Some(id(1, 5)));
        assert_eq!(line.argb, Some(0xff12_3456));
        assert_eq!(
            f.blocks()[0].max_counter(),
            77,
            "line field 6 is a clock value (spec §7.2 W7)"
        );
    }

    #[test]
    fn v1_points_are_converted_to_v2_units() {
        // 24-byte records: x, y, speed/4, direction (rad), width/4, pressure (0..1) (R3 §2.4).
        let mut w = Writer::new();
        envelope(&mut w, id(0, 11), A, CrdtId::NULL, CrdtId::NULL, 0);
        w.sub(6, |v| {
            v.u8(0x03);
            v.u32f(1, 2);
            v.u32f(2, 0);
            v.f64f(3, 2.0);
            v.f32f(4, 0.0);
            v.sub(5, |p| {
                for f in [1.0f32, 2.0, 2.5, std::f32::consts::PI, 4.0, 0.5] {
                    p.f32(f);
                }
            });
            v.id(6, id(0, 1));
        });
        let f = view_of(&one(1, 1, 0x05, &w.into_bytes()));
        let Some(BlockView::Line(item)) = f.blocks()[0].view() else {
            panic!()
        };
        let p = item.line.as_ref().unwrap().points[0];
        assert_eq!(
            (p.x, p.y, p.speed, p.width, p.pressure),
            (1.0, 2.0, 10, 16, 127)
        );
        assert_eq!(p.direction, 127, "π maps to half of 255, truncated");
    }

    #[test]
    fn deleted_items_have_no_value_and_a_deleted_run_consumes_ids() {
        let mut w = Writer::new();
        envelope(
            &mut w,
            id(0, 11),
            id(1, 100),
            CrdtId::NULL,
            CrdtId::NULL,
            1000,
        );
        let no_value = one(2, 2, 0x05, &w.into_bytes());
        let f = view_of(&no_value);
        let Some(BlockView::Line(item)) = f.blocks()[0].view() else {
            panic!()
        };
        assert!(item.line.is_none());
        assert_eq!(item.envelope.deleted_length, 1000);
        assert_eq!(f.blocks()[0].max_counter(), 100 + 1000 - 1);

        // A zero-length value sub-block on a deleted item (rmscene issue #17).
        let mut w = Writer::new();
        envelope(&mut w, id(0, 11), id(1, 100), CrdtId::NULL, CrdtId::NULL, 1);
        w.sub(6, |_| {});
        let f = view_of(&one(2, 2, 0x05, &w.into_bytes()));
        let Some(BlockView::Line(item)) = f.blocks()[0].view() else {
            panic!()
        };
        assert!(item.line.is_none());

        let mut w = Writer::new();
        envelope(&mut w, id(0, 11), id(1, 9), id(1, 8), CrdtId::NULL, 1);
        let f = view_of(&one(1, 1, 0x08, &w.into_bytes()));
        assert!(
            matches!(f.blocks()[0].view(), Some(BlockView::Tombstone(t)) if t.envelope.id == id(1, 9))
        );
    }

    #[test]
    fn tree_blocks() {
        let mut w = Writer::new();
        w.id(1, id(0, 11));
        w.id(2, CrdtId::NULL);
        w.byte(3, 1);
        w.sub(4, |s| s.id(1, id(0, 1)));
        let f = view_of(&one(1, 1, 0x01, &w.into_bytes()));
        let Some(BlockView::SceneTree(op)) = f.blocks()[0].view() else {
            panic!()
        };
        assert_eq!(
            *op,
            SceneTreeOp {
                tree_id: id(0, 11),
                node_id: CrdtId::NULL,
                is_update: true,
                parent_id: id(0, 1)
            }
        );

        let mut w = Writer::new();
        w.id(1, id(1, 38));
        w.sub(2, |s| {
            s.id(1, id(0, 12));
            s.sub(2, |t| {
                t.varuint(7);
                t.u8(1);
                t.raw(b"Layer 1");
            });
        });
        lww_bool(&mut w, 3, CrdtId::NULL, true);
        w.sub(7, |s| {
            s.id(1, id(1, 40));
            s.id(2, CrdtId::ANCHOR_TOP);
        });
        w.sub(8, |s| {
            s.id(1, id(1, 40));
            s.byte(2, 2);
        });
        w.sub(9, |s| {
            s.id(1, id(1, 40));
            s.f32f(2, 32.5);
        });
        w.sub(10, |s| {
            s.id(1, id(1, 40));
            s.f32f(2, -460.0);
        });
        let f = view_of(&one(1, 2, 0x02, &w.into_bytes()));
        let Some(BlockView::TreeNode(n)) = f.blocks()[0].view() else {
            panic!()
        };
        assert_eq!(n.node_id, id(1, 38));
        assert_eq!(
            n.label.as_ref().map(|l| (l.ts, l.value.as_str())),
            Some((id(0, 12), "Layer 1"))
        );
        assert_eq!(
            n.visible,
            Some(Lww {
                ts: CrdtId::NULL,
                value: true
            })
        );
        assert_eq!(
            n.anchor_id,
            Some(Lww {
                ts: id(1, 40),
                value: CrdtId::ANCHOR_TOP
            })
        );
        assert_eq!(n.anchor_type.map(|a| a.value), Some(2));
        assert_eq!(n.anchor_threshold.map(|a| a.value), Some(32.5));
        assert_eq!(n.anchor_origin_x.map(|a| a.value), Some(-460.0));
        assert_eq!(
            f.blocks()[0].max_counter(),
            40,
            "the anchor sentinel is not a clock value"
        );
    }

    #[test]
    fn root_text_items_styles_geometry_and_implicit_ids() {
        let bytes = one(1, 1, 0x07, &root_text_payload());
        let f = view_of(&bytes);
        let Some(BlockView::RootText(t)) = f.blocks()[0].view() else {
            panic!()
        };
        assert!(t.block_id.is_null());
        assert_eq!(t.items.len(), 4);
        assert!(matches!(&t.items[0].value, TextValue::Text(s) if s == "ab"));
        assert!(matches!(t.items[1].value, TextValue::Format(1)));
        assert_eq!((t.items[2].deleted_length, t.items[2].left), (3, id(1, 18)));
        assert!(matches!(&t.items[2].value, TextValue::Text(s) if s.is_empty()));
        assert!(matches!(&t.items[3].value, TextValue::Text(s) if s == "\nc"));
        assert_eq!(
            t.styles[0],
            TextStyle {
                char_id: CrdtId::NULL,
                ts: id(1, 15),
                style: 1,
                f2: None,
                f3: None
            }
        );
        assert_eq!(
            t.styles[1],
            TextStyle {
                char_id: id(2, 30),
                ts: id(2, 32),
                style: 3,
                f2: Some(2),
                f3: Some(3)
            }
        );
        assert_eq!((t.pos_x, t.pos_y, t.width), (-468.0, 234.0, 936.0));
        // Highest explicit id is the field-5 timestamp 1:99; runs: "ab" ends at 17, the deleted
        // run at 21, "\nc" at 2:31.
        assert_eq!(f.blocks()[0].max_counter(), 99);
        assert_eq!(f.encode(), bytes);
    }

    #[test]
    fn a_text_run_at_the_top_of_the_clock_counts_its_last_character() {
        let mut w = Writer::new();
        w.id(1, CrdtId::NULL);
        w.sub(2, |s| {
            s.sub(1, |a| {
                a.sub(1, |items| {
                    items.varuint(1);
                    items.sub(0, |t| {
                        t.id(2, id(1, 50));
                        t.id(3, CrdtId::NULL);
                        t.id(4, CrdtId::NULL);
                        t.u32f(5, 0);
                        t.sub(6, |st| {
                            st.varuint(6);
                            st.u8(1);
                            st.raw("héllo".as_bytes()); // 5 characters, 6 bytes
                        });
                    });
                });
            });
            s.sub(2, |b| b.sub(1, |styles| styles.varuint(0)));
        });
        w.sub(3, |p| {
            p.f64(-468.0);
            p.f64(234.0);
        });
        w.f32f(4, 936.0);
        let f = view_of(&one(1, 1, 0x07, &w.into_bytes()));
        assert_eq!(
            f.blocks()[0].max_counter(),
            54,
            "ids are per character, not per byte"
        );
    }

    #[test]
    fn glyph_range_with_optional_fields_and_unknown_fields() {
        let mut w = Writer::new();
        envelope(&mut w, id(0, 11), A, CrdtId::NULL, CrdtId::NULL, 0);
        w.sub(6, |v| {
            v.u8(0x01);
            v.u32f(2, 37);
            v.u32f(3, 5);
            v.u32f(4, 9);
            v.sub(5, |s| {
                s.varuint(5);
                s.u8(1);
                s.raw(b"lorem");
            });
            v.sub(6, |r| {
                r.varuint(1);
                for f in [1.0f64, 2.0, 30.0, 4.0] {
                    r.f64(f);
                }
            });
            v.id(7, id(1, 60));
            v.id(8, id(1, 60));
            v.byte(9, 1);
            v.u32f(10, 0xff12_3456);
        });
        let f = view_of(&one(1, 1, 0x03, &w.into_bytes()));
        let Some(BlockView::Glyph(g)) = f.blocks()[0].view() else {
            panic!()
        };
        let g = g.glyph.as_ref().unwrap();
        assert_eq!(
            (g.start, g.length, g.color, g.text.as_str()),
            (Some(37), Some(5), 9, "lorem")
        );
        assert_eq!(g.rects, vec![[1.0, 2.0, 30.0, 4.0]]);
        assert_eq!(g.argb, Some(0xff12_3456));
        assert_eq!(f.blocks()[0].max_counter(), 60);
    }

    #[test]
    fn unknown_fields_and_trailing_bytes_do_not_break_a_view_and_survive_encode() {
        let mut w = Writer::new();
        w.id(1, id(1, 1));
        w.byte(2, 1);
        w.byte(3, 0);
        w.u32f(12, 7); // a field no version defines
        w.raw(&[0x12, 0x34]); // bytes that are not a tag
        let bytes = one(1, 1, 0x00, &w.into_bytes());
        let f = view_of(&bytes);
        let Some(BlockView::Migration(m)) = f.blocks()[0].view() else {
            panic!()
        };
        assert_eq!(
            (m.migration_id, m.is_device, m.unknown),
            (id(1, 1), true, Some(false))
        );
        assert_eq!(f.encode(), bytes);
        assert!(
            !f.is_newer_than_catalogue(),
            "unknown fields in a known block do not make a page newer (spec §7.3)"
        );
    }

    #[test]
    fn unknown_fields_inside_known_sub_blocks_still_feed_the_clock() {
        // Spec §7.2 W7: every CrdtId in the file counts, including ids in fields no view names.
        // SceneTree: the parent sub-block carries an extra id field.
        let mut w = Writer::new();
        w.id(1, id(0, 11));
        w.id(2, CrdtId::NULL);
        w.byte(3, 1);
        w.sub(4, |s| {
            s.id(1, id(0, 1));
            s.id(2, id(1, 50));
        });
        let f = view_of(&one(1, 1, 0x01, &w.into_bytes()));
        assert!(
            matches!(f.blocks()[0].view(), Some(BlockView::SceneTree(op)) if op.parent_id == id(0, 1))
        );
        assert_eq!(
            f.blocks()[0].max_counter(),
            50,
            "scene-tree parent sub-block"
        );

        // TreeNode: the label register carries a third field.
        let mut w = Writer::new();
        w.id(1, id(0, 11));
        w.sub(2, |s| {
            s.id(1, id(0, 12));
            s.sub(2, |t| {
                t.varuint(0);
                t.u8(1);
            });
            s.id(3, id(1, 52));
        });
        let f = view_of(&one(1, 2, 0x02, &w.into_bytes()));
        assert!(
            matches!(f.blocks()[0].view(), Some(BlockView::TreeNode(n)) if n.label.as_ref().is_some_and(|l| l.value.is_empty()))
        );
        assert_eq!(
            f.blocks()[0].max_counter(),
            52,
            "register with an extra field"
        );

        // AuthorIds: a field after the author list.
        let mut w = Writer::new();
        w.varuint(0);
        w.id(1, id(1, 44));
        let f = view_of(&one(1, 1, 0x09, &w.into_bytes()));
        assert!(
            matches!(f.blocks()[0].view(), Some(BlockView::AuthorIds(a)) if a.authors.is_empty())
        );
        assert_eq!(f.blocks()[0].max_counter(), 44, "after the author list");

        // RootText: a style register's value carries an extra id field.
        let mut w = Writer::new();
        w.id(1, CrdtId::NULL);
        w.sub(2, |s| {
            s.sub(1, |a| a.sub(1, |items| items.varuint(0)));
            s.sub(2, |b| {
                b.sub(1, |styles| {
                    styles.varuint(1);
                    styles.crdt_id(CrdtId::NULL);
                    styles.id(1, id(1, 15));
                    styles.sub(2, |v| {
                        v.byte(1, 1);
                        v.id(7, id(1, 121));
                    });
                });
            });
        });
        w.sub(3, |p| {
            p.f64(-468.0);
            p.f64(234.0);
        });
        w.f32f(4, 936.0);
        let f = view_of(&one(1, 1, 0x07, &w.into_bytes()));
        assert!(
            matches!(f.blocks()[0].view(), Some(BlockView::RootText(t)) if t.styles.len() == 1)
        );
        assert_eq!(f.blocks()[0].max_counter(), 121, "style value sub-block");
    }

    #[test]
    fn a_malformed_catalogued_block_fails_the_file_but_a_newer_version_degrades_to_no_view() {
        // A line block whose value sub-block is cut short inside the points.
        let mut w = Writer::new();
        envelope(&mut w, id(0, 11), A, CrdtId::NULL, CrdtId::NULL, 0);
        w.sub(6, |v| {
            v.u8(0x03);
            v.u32f(1, 15);
            v.u32f(2, 0);
            v.f64f(3, 2.0);
            v.f32f(4, 0.0);
            v.sub(5, |p| p.raw(&[0; 13])); // not a multiple of 14
            v.id(6, id(0, 1));
        });
        let payload = w.into_bytes();
        assert!(matches!(
            RmFile::parse(&one(2, 2, 0x05, &payload)),
            Err(FormatError::BadTag { .. })
        ));
        let newer = view_of(&one(2, 3, 0x05, &payload));
        assert!(newer.blocks()[0].view().is_none());
        assert!(newer.is_newer_than_catalogue());
        // An item whose value has the wrong item type for its block.
        let mut w = Writer::new();
        envelope(&mut w, id(0, 11), A, CrdtId::NULL, CrdtId::NULL, 0);
        w.sub(6, |v| v.u8(0x02));
        assert!(RmFile::parse(&one(2, 2, 0x05, &w.into_bytes())).is_err());
    }

    #[test]
    fn a_minimum_version_above_the_catalogue_degrades_like_a_newer_current_version() {
        // Same test as `is_newer_than_catalogue`: the writer says readers below version 3
        // cannot read this block, so a layout that does not parse opens read-only instead of
        // failing the whole file.
        let f = view_of(&one(3, 2, 0x05, &[0xff, 0x00]));
        assert!(f.blocks()[0].view().is_none());
        assert!(f.is_newer_than_catalogue());
        let f = view_of(&one(3, 2, 0x05, &[]));
        assert!(f.blocks()[0].view().is_none());
        // One that still parses keeps its view, and the page is still newer (read-only).
        let f = view_of(&one(3, 2, 0x05, &line_payload(2)));
        assert!(matches!(f.blocks()[0].view(), Some(BlockView::Line(l)) if l.line.is_some()));
        assert!(f.is_newer_than_catalogue());
    }

    #[test]
    fn list_counts_are_checked_against_their_bytes_before_anything_is_allocated() {
        // A count is never trusted to size an allocation: each must fit in the bytes that follow
        // (at the smallest record size), or the block is malformed. Counts of 2^40 would abort
        // the process if any of these lists were allocated from them.
        let huge = 1u64 << 40;
        let at_count = HEADER.len() + 8;

        let mut w = Writer::new();
        w.varuint(huge);
        w.sub(0, |s| {
            s.varuint(16);
            s.raw(&[7; 16]);
            s.u16(1);
        });
        assert_eq!(
            RmFile::parse(&one(1, 1, 0x09, &w.into_bytes())).err(),
            Some(FormatError::BadTag { at: at_count })
        );
        // One author needs 24 bytes; claiming two with 24 present is malformed.
        let mut w = Writer::new();
        w.varuint(2);
        w.sub(0, |s| {
            s.varuint(16);
            s.raw(&[7; 16]);
            s.u16(1);
        });
        assert_eq!(
            RmFile::parse(&one(1, 1, 0x09, &w.into_bytes())).err(),
            Some(FormatError::BadTag { at: at_count })
        );

        let text = |items: u64, styles: u64| {
            let mut w = Writer::new();
            w.id(1, CrdtId::NULL);
            w.sub(2, |s| {
                s.sub(1, |a| a.sub(1, |l| l.varuint(items)));
                s.sub(2, |b| b.sub(1, |l| l.varuint(styles)));
            });
            w.sub(3, |p| {
                p.f64(0.0);
                p.f64(0.0);
            });
            w.f32f(4, 0.0);
            one(1, 1, 0x07, &w.into_bytes())
        };
        assert!(matches!(
            RmFile::parse(&text(huge, 0)),
            Err(FormatError::BadTag { .. })
        ));
        assert!(matches!(
            RmFile::parse(&text(0, huge)),
            Err(FormatError::BadTag { .. })
        ));
        assert!(RmFile::parse(&text(0, 0)).is_ok());

        let mut w = Writer::new();
        envelope(&mut w, id(0, 11), A, CrdtId::NULL, CrdtId::NULL, 0);
        w.sub(6, |v| {
            v.u8(0x01);
            v.u32f(4, 9);
            v.sub(5, |s| {
                s.varuint(0);
                s.u8(1);
            });
            v.sub(6, |r| r.varuint(huge));
        });
        assert!(matches!(
            RmFile::parse(&one(1, 1, 0x03, &w.into_bytes())),
            Err(FormatError::BadTag { .. })
        ));

        // Image blocks never fail a file (their layout is unverified): the view is absent.
        let mut w = Writer::new();
        w.sub(1, |l| l.varuint(huge));
        assert!(
            view_of(&one(3, 3, 0x0e, &w.into_bytes())).blocks()[0]
                .view()
                .is_none()
        );
        let mut w = Writer::new();
        envelope(&mut w, id(0, 11), A, CrdtId::NULL, CrdtId::NULL, 0);
        w.sub(6, |v| {
            v.u8(0x07);
            v.sub(1, |s| s.raw(&[0x42; 16]));
            v.sub(3, |q| q.varuint(huge));
        });
        assert!(
            view_of(&one(2, 2, 0x0f, &w.into_bytes())).blocks()[0]
                .view()
                .is_none()
        );
    }

    #[test]
    fn unknown_block_types_get_the_unknown_view_and_image_blocks_never_fail_a_file() {
        let f = view_of(&one(1, 1, 0x7e, &[0xff, 0xff]));
        assert!(matches!(f.blocks()[0].view(), Some(BlockView::Unknown)));
        for kind in [0x0eu8, 0x0f] {
            let f = view_of(&one(2, 2, kind, &[0xff, 0xff, 0xff]));
            assert!(f.blocks()[0].view().is_none(), "{kind:#x}");
        }
    }

    #[test]
    fn well_formed_image_blocks_have_views_and_feed_the_clock() {
        let f = view_of(&one(3, 3, 0x0e, &image_info_payload()));
        let Some(BlockView::ImageInfo(info)) = f.blocks()[0].view() else {
            panic!()
        };
        assert_eq!(info.assets.len(), 1);
        assert_eq!(info.assets[0].0, [0x42; 16]);
        assert_eq!(info.assets[0].1, "a.png");
        assert_eq!(
            f.blocks()[0].max_counter(),
            70,
            "the flags register's timestamp counts"
        );

        // A placement: 1:LWW bytes {1:ts, 2:sub 16 bytes}, 2:id, 3:quad, 4:indices, 5:move_id.
        let mut w = Writer::new();
        envelope(&mut w, id(0, 11), A, CrdtId::NULL, CrdtId::NULL, 0);
        w.sub(6, |v| {
            v.u8(0x07);
            v.sub(1, |l| {
                l.id(1, id(1, 90));
                l.sub(2, |b| b.raw(&[0x42; 16]));
            });
            v.id(2, id(1, 81));
            v.sub(3, |q| {
                q.varuint(16);
                for i in 0..16u8 {
                    q.f32(f32::from(i));
                }
            });
            v.sub(4, |t| {
                t.varuint(6);
                for i in [0u32, 1, 2, 2, 3, 0] {
                    t.u32(i);
                }
            });
            v.id(5, id(1, 5));
        });
        let f = view_of(&one(2, 2, 0x0f, &w.into_bytes()));
        let Some(BlockView::Image(item)) = f.blocks()[0].view() else {
            panic!()
        };
        let image = item.image.as_ref().unwrap();
        assert_eq!(image.asset, [0x42; 16]);
        assert_eq!(image.quad.len(), 16);
        assert_eq!(image.quad[15], 15.0);
        assert_eq!(image.move_id, Some(id(1, 5)));
        assert_eq!(
            f.blocks()[0].max_counter(),
            90,
            "the asset register's timestamp counts"
        );
    }

    #[test]
    fn encode_block_round_trips_every_fixture_view() {
        let line = Line {
            tool: 15,
            color: 0,
            thickness_scale: 2.0,
            starting_length: 0.0,
            points: vec![
                Point {
                    x: 1.0,
                    y: 2.0,
                    speed: 3,
                    width: 16,
                    direction: 5,
                    pressure: 128
                };
                3
            ],
            argb: None,
            move_id: Some(id(1, 4)),
        };
        let env = ItemEnvelope {
            parent: id(0, 11),
            id: A,
            left: id(1, 19),
            right: CrdtId::NULL,
            deleted_length: 0,
        };
        let dead = ItemEnvelope {
            deleted_length: 4,
            ..env
        };
        let views: Vec<(BlockView, u8, u8, u8)> = vec![
            (
                BlockView::AuthorIds(AuthorIds {
                    authors: vec![(1, uuid::Uuid::parse_str(AUTHOR_A).unwrap())],
                }),
                0x09,
                1,
                1,
            ),
            (
                BlockView::Migration(MigrationInfo {
                    migration_id: id(1, 1),
                    is_device: true,
                    unknown: Some(false),
                }),
                0x00,
                1,
                1,
            ),
            (
                BlockView::PageInfo(PageInfo {
                    loads_count: 1,
                    merges_count: 0,
                    text_chars_count: 3,
                    text_lines_count: 1,
                    type_folio_use_count: Some(0),
                }),
                0x0a,
                0,
                1,
            ),
            (
                BlockView::SceneInfo(SceneInfo {
                    current_layer: Some(Lww {
                        ts: CrdtId::NULL,
                        value: id(0, 11),
                    }),
                    background_visible: Some(Lww {
                        ts: CrdtId::NULL,
                        value: true,
                    }),
                    root_document_visible: Some(Lww {
                        ts: CrdtId::NULL,
                        value: true,
                    }),
                    paper_size: Some((1404, 1872)),
                }),
                0x0d,
                0,
                1,
            ),
            (
                BlockView::SceneTree(SceneTreeOp {
                    tree_id: id(0, 11),
                    node_id: CrdtId::NULL,
                    is_update: true,
                    parent_id: id(0, 1),
                }),
                0x01,
                1,
                1,
            ),
            (
                BlockView::TreeNode(TreeNode {
                    node_id: id(0, 11),
                    label: Some(Lww {
                        ts: id(0, 12),
                        value: "Layer 1".to_owned(),
                    }),
                    visible: Some(Lww {
                        ts: CrdtId::NULL,
                        value: true,
                    }),
                    anchor_id: None,
                    anchor_type: None,
                    anchor_threshold: None,
                    anchor_origin_x: None,
                }),
                0x02,
                1,
                2,
            ),
            (
                BlockView::GroupItem(GroupItem {
                    envelope: ItemEnvelope {
                        parent: id(0, 1),
                        id: id(0, 13),
                        left: CrdtId::NULL,
                        right: CrdtId::NULL,
                        deleted_length: 0,
                    },
                    node: Some(id(0, 11)),
                }),
                0x04,
                1,
                1,
            ),
            (
                BlockView::Line(LineItem {
                    envelope: env,
                    line: Some(line),
                }),
                0x05,
                2,
                2,
            ),
            (
                BlockView::Line(LineItem {
                    envelope: dead,
                    line: None,
                }),
                0x05,
                2,
                2,
            ),
            (
                BlockView::Tombstone(TombstoneItem { envelope: dead }),
                0x08,
                1,
                1,
            ),
            (
                BlockView::Glyph(GlyphItem {
                    envelope: env,
                    glyph: Some(Glyph {
                        start: Some(1),
                        length: Some(2),
                        color: 9,
                        text: "ab".to_owned(),
                        rects: vec![[0.0, 1.0, 2.0, 3.0]],
                        argb: Some(0xff12_3456),
                    }),
                }),
                0x03,
                1,
                1,
            ),
        ];
        let mut file = HEADER.to_vec();
        for (view, kind, min, cur) in &views {
            file.extend_from_slice(&encode_block(view, *kind, *min, *cur).unwrap());
        }
        let f = RmFile::parse(&file).unwrap();
        assert_eq!(f.blocks().len(), views.len());
        assert_eq!(f.encode(), file);
        for (block, (view, kind, min, cur)) in f.blocks().iter().zip(&views) {
            // Re-encoding the parsed view gives the same block bytes: parse and encode agree.
            let again = encode_block(block.view().unwrap(), *kind, *min, *cur).unwrap();
            assert_eq!(
                again,
                encode_block(view, *kind, *min, *cur).unwrap(),
                "{kind:#x}"
            );
            assert_eq!(block.header().kind, *kind);
            assert_eq!(&again[8..], block.raw(), "{kind:#x}");
        }
        assert!(!f.is_newer_than_catalogue());
    }

    #[test]
    fn encode_block_writes_fresh_strokes_the_way_the_tablet_does() {
        // Field 6 = 0:1 (the tablet's default for a fresh stroke, spec §7.2 W9), and the ARGB
        // field only when one is given.
        let line = Line {
            tool: 15,
            color: 0,
            thickness_scale: 2.0,
            starting_length: 0.0,
            points: vec![],
            argb: None,
            move_id: None,
        };
        let env = ItemEnvelope {
            parent: id(0, 11),
            id: A,
            left: CrdtId::NULL,
            right: CrdtId::NULL,
            deleted_length: 0,
        };
        let block = encode_block(
            &BlockView::Line(LineItem {
                envelope: env,
                line: Some(line),
            }),
            0x05,
            2,
            2,
        )
        .unwrap();
        // ... 5:sub (empty) = 5c 00 00 00 00, then 6:id 0:1 = 6f 00 01, and nothing after.
        assert!(block.ends_with(&[0x5c, 0, 0, 0, 0, 0x6f, 0x00, 0x01]));
        assert_eq!(
            &block[..8],
            &[(block.len() - 8) as u8, 0, 0, 0, 0, 2, 2, 0x05]
        );
    }

    #[test]
    fn encode_block_rejects_what_fixtures_must_not_write() {
        let env = ItemEnvelope {
            parent: id(0, 11),
            id: A,
            left: CrdtId::NULL,
            right: CrdtId::NULL,
            deleted_length: 0,
        };
        let tomb = BlockView::Tombstone(TombstoneItem { envelope: env });
        assert_eq!(
            encode_block(&tomb, 0x05, 1, 1),
            Err(FormatError::Unsupported("block kind"))
        );
        assert_eq!(
            encode_block(&BlockView::Unknown, 0x7e, 1, 1),
            Err(FormatError::Unsupported("unknown block"))
        );
        let line = Line {
            tool: 15,
            color: 0,
            thickness_scale: 2.0,
            starting_length: 0.0,
            points: vec![],
            argb: None,
            move_id: None,
        };
        let v1 = BlockView::Line(LineItem {
            envelope: env,
            line: Some(line),
        });
        assert_eq!(
            encode_block(&v1, 0x05, 1, 1),
            Err(FormatError::Unsupported("point version"))
        );
        let img = BlockView::Image(ImageItem {
            envelope: env,
            image: None,
        });
        assert_eq!(
            encode_block(&img, 0x0f, 2, 2),
            Err(FormatError::Unsupported("image blocks"))
        );
        let info = BlockView::ImageInfo(ImageInfo { assets: vec![] });
        assert_eq!(
            encode_block(&info, 0x0e, 3, 3),
            Err(FormatError::Unsupported("image blocks"))
        );
    }

    #[test]
    fn root_text_encodes_and_reads_back() {
        let original = RmFile::parse(&one(1, 1, 0x07, &root_text_payload())).unwrap();
        let Some(view) = original.blocks()[0].view() else {
            panic!()
        };
        let block = encode_block(view, 0x07, 1, 1).unwrap();
        let mut bytes = HEADER.to_vec();
        bytes.extend_from_slice(&block);
        let again = RmFile::parse(&bytes).unwrap();
        let (Some(BlockView::RootText(a)), Some(BlockView::RootText(b))) =
            (original.blocks()[0].view(), again.blocks()[0].view())
        else {
            panic!()
        };
        assert!(a == b);
        // Field 5 is not in the view, so the re-encoded block is shorter and its clock lower.
        assert!(again.blocks()[0].raw().len() < original.blocks()[0].raw().len());
        assert_eq!(again.blocks()[0].max_counter(), 32);
    }

    /// Synthetic typed views for the round-trip properties: every encodable variant, with
    /// arbitrary ids, strings and finite numbers (NaN would make `==` fail on equal bytes).
    mod arbitrary {
        use super::*;
        use proptest::collection::vec;
        use proptest::option::of;
        use proptest::prelude::*;

        /// A view with the block header it is encoded under. `Debug` prints the encoded block,
        /// since the views carrying text have no `Debug`.
        pub(super) struct Case {
            pub(super) view: BlockView,
            pub(super) kind: u8,
            pub(super) min: u8,
            pub(super) cur: u8,
        }

        impl std::fmt::Debug for Case {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                let block = encode_block(&self.view, self.kind, self.min, self.cur);
                write!(
                    f,
                    "{:#04x} ({}, {}): {block:02x?}",
                    self.kind, self.min, self.cur
                )
            }
        }

        fn crdt() -> impl Strategy<Value = CrdtId> {
            (any::<u8>(), any::<u64>()).prop_map(|(author, counter)| CrdtId { author, counter })
        }

        fn f32s() -> impl Strategy<Value = f32> {
            -1.0e6f32..1.0e6
        }

        fn f64s() -> impl Strategy<Value = f64> {
            -1.0e9f64..1.0e9
        }

        fn lww<T: std::fmt::Debug>(
            value: impl Strategy<Value = T>,
        ) -> impl Strategy<Value = Lww<T>> {
            (crdt(), value).prop_map(|(ts, value)| Lww { ts, value })
        }

        fn envelope() -> impl Strategy<Value = ItemEnvelope> {
            (crdt(), crdt(), crdt(), crdt(), any::<u32>()).prop_map(
                |(parent, id, left, right, deleted_length)| ItemEnvelope {
                    parent,
                    id,
                    left,
                    right,
                    deleted_length,
                },
            )
        }

        fn point() -> impl Strategy<Value = Point> {
            (
                f32s(),
                f32s(),
                any::<u16>(),
                any::<u16>(),
                any::<u8>(),
                any::<u8>(),
            )
                .prop_map(|(x, y, speed, width, direction, pressure)| Point {
                    x,
                    y,
                    speed,
                    width,
                    direction,
                    pressure,
                })
        }

        fn case(view: BlockView, kind: u8, min: u8, cur: u8) -> Case {
            Case {
                view,
                kind,
                min,
                cur,
            }
        }

        fn header_views() -> impl Strategy<Value = Case> {
            prop_oneof![
                vec((any::<u16>(), any::<[u8; 16]>()), 0..4).prop_map(|a| case(
                    BlockView::AuthorIds(AuthorIds {
                        authors: a
                            .into_iter()
                            .map(|(i, b)| (i, uuid::Uuid::from_bytes(b)))
                            .collect()
                    }),
                    0x09,
                    1,
                    1
                )),
                (crdt(), any::<bool>(), of(any::<bool>())).prop_map(|(m, d, u)| case(
                    BlockView::Migration(MigrationInfo {
                        migration_id: m,
                        is_device: d,
                        unknown: u
                    }),
                    0x00,
                    1,
                    1
                )),
                (any::<[u32; 4]>(), of(any::<u32>())).prop_map(|([l, m, c, t], folio)| case(
                    BlockView::PageInfo(PageInfo {
                        loads_count: l,
                        merges_count: m,
                        text_chars_count: c,
                        text_lines_count: t,
                        type_folio_use_count: folio
                    }),
                    0x0a,
                    0,
                    1
                )),
                (
                    of(lww(crdt())),
                    of(lww(any::<bool>())),
                    of(lww(any::<bool>())),
                    of(any::<(u32, u32)>())
                )
                    .prop_map(|(layer, bg, root, paper)| case(
                        BlockView::SceneInfo(SceneInfo {
                            current_layer: layer,
                            background_visible: bg,
                            root_document_visible: root,
                            paper_size: paper
                        }),
                        0x0d,
                        0,
                        1
                    )),
                (crdt(), crdt(), any::<bool>(), crdt()).prop_map(|(t, n, u, p)| case(
                    BlockView::SceneTree(SceneTreeOp {
                        tree_id: t,
                        node_id: n,
                        is_update: u,
                        parent_id: p
                    }),
                    0x01,
                    1,
                    1
                )),
                (
                    crdt(),
                    of(lww(any::<String>())),
                    of(lww(any::<bool>())),
                    of(lww(crdt())),
                    of(lww(any::<u8>())),
                    of(lww(f32s())),
                    of(lww(f32s()))
                )
                    .prop_map(
                        |(node_id, label, visible, a_id, a_type, a_th, a_x)| case(
                            BlockView::TreeNode(TreeNode {
                                node_id,
                                label,
                                visible,
                                anchor_id: a_id,
                                anchor_type: a_type,
                                anchor_threshold: a_th,
                                anchor_origin_x: a_x
                            }),
                            0x02,
                            1,
                            2
                        )
                    ),
            ]
        }

        fn item_views() -> impl Strategy<Value = Case> {
            let line = (
                any::<u32>(),
                any::<u32>(),
                f64s(),
                f32s(),
                vec(point(), 0..6),
                of(any::<u32>()),
                of(crdt()),
            )
                .prop_map(
                    |(tool, color, thickness_scale, starting_length, points, argb, move_id)| Line {
                        tool,
                        color,
                        thickness_scale,
                        starting_length,
                        points,
                        argb,
                        move_id,
                    },
                );
            // `Glyph` has no Debug, so a strategy cannot yield one: carry its parts as a tuple
            // until the case is built.
            let glyph = (
                of(any::<u32>()),
                of(any::<u32>()),
                any::<u32>(),
                any::<String>(),
                vec([f64s(), f64s(), f64s(), f64s()], 0..3),
                of(any::<u32>()),
            );
            prop_oneof![
                (envelope(), of(crdt())).prop_map(|(envelope, node)| case(
                    BlockView::GroupItem(GroupItem { envelope, node }),
                    0x04,
                    1,
                    1
                )),
                (envelope(), of(line)).prop_map(|(envelope, line)| case(
                    BlockView::Line(LineItem { envelope, line }),
                    0x05,
                    2,
                    2
                )),
                (envelope(), of(glyph)).prop_map(|(envelope, glyph)| case(
                    BlockView::Glyph(GlyphItem {
                        envelope,
                        glyph: glyph.map(|(start, length, color, text, rects, argb)| Glyph {
                            start,
                            length,
                            color,
                            text,
                            rects,
                            argb
                        })
                    }),
                    0x03,
                    1,
                    1
                )),
                envelope().prop_map(|envelope| case(
                    BlockView::Tombstone(TombstoneItem { envelope }),
                    0x08,
                    1,
                    1
                )),
            ]
        }

        fn root_text() -> impl Strategy<Value = Case> {
            let value = prop_oneof![
                any::<String>().prop_map(|s| (Some(s), None)),
                any::<u32>().prop_map(|c| (None, Some(c))),
            ];
            let item = (crdt(), crdt(), crdt(), any::<u32>(), value);
            let style = (
                crdt(),
                crdt(),
                any::<u8>(),
                of(any::<u8>()),
                of(any::<u32>()),
            );
            (
                crdt(),
                vec(item, 0..5),
                vec(style, 0..4),
                f64s(),
                f64s(),
                f32s(),
            )
                .prop_map(|(block_id, items, styles, pos_x, pos_y, width)| {
                    let items = items
                        .into_iter()
                        .map(|(id, left, right, deleted_length, value)| TextItem {
                            id,
                            left,
                            right,
                            deleted_length,
                            value: match value {
                                (Some(text), _) => TextValue::Text(text),
                                (None, code) => TextValue::Format(code.unwrap_or_default()),
                            },
                        })
                        .collect();
                    let styles = styles
                        .into_iter()
                        .map(|(char_id, ts, style, f2, f3)| TextStyle {
                            char_id,
                            ts,
                            style,
                            f2,
                            f3,
                        })
                        .collect();
                    case(
                        BlockView::RootText(RootText {
                            block_id,
                            items,
                            styles,
                            pos_x,
                            pos_y,
                            width,
                        }),
                        0x07,
                        1,
                        1,
                    )
                })
        }

        /// Any encodable view (images and `Unknown` are not encodable).
        pub(super) fn any_case() -> impl Strategy<Value = Case> {
            prop_oneof![header_views(), item_views(), root_text()]
        }

        /// The same view: same variant, equal contents.
        pub(super) fn same(a: &BlockView, b: &BlockView) -> bool {
            match (a, b) {
                (BlockView::AuthorIds(x), BlockView::AuthorIds(y)) => x == y,
                (BlockView::Migration(x), BlockView::Migration(y)) => x == y,
                (BlockView::PageInfo(x), BlockView::PageInfo(y)) => x == y,
                (BlockView::SceneInfo(x), BlockView::SceneInfo(y)) => x == y,
                (BlockView::SceneTree(x), BlockView::SceneTree(y)) => x == y,
                (BlockView::TreeNode(x), BlockView::TreeNode(y)) => x == y,
                (BlockView::RootText(x), BlockView::RootText(y)) => x == y,
                (BlockView::GroupItem(x), BlockView::GroupItem(y)) => x == y,
                (BlockView::Line(x), BlockView::Line(y)) => x == y,
                (BlockView::Glyph(x), BlockView::Glyph(y)) => x == y,
                (BlockView::Tombstone(x), BlockView::Tombstone(y)) => x == y,
                (BlockView::ImageInfo(x), BlockView::ImageInfo(y)) => x == y,
                (BlockView::Image(x), BlockView::Image(y)) => x == y,
                (BlockView::Unknown, BlockView::Unknown) => true,
                _ => false,
            }
        }

        /// The file of `cases`, block by block.
        pub(super) fn encode_all(cases: &[Case]) -> Vec<u8> {
            let mut bytes = HEADER.to_vec();
            for c in cases {
                bytes.extend_from_slice(&encode_block(&c.view, c.kind, c.min, c.cur).unwrap());
            }
            bytes
        }
    }

    proptest::proptest! {
        /// Fix round 1: any encodable view parses back to an equal view, and the parsed view
        /// re-encodes to exactly the block's bytes.
        #[test]
        #[cfg_attr(miri, ignore = "proptest's failure file calls getcwd, unsupported by miri")]
        fn typed_views_round_trip_through_encode_and_parse(
            cases in proptest::collection::vec(arbitrary::any_case(), 1..8)
        ) {
            let bytes = arbitrary::encode_all(&cases);
            let f = RmFile::parse(&bytes).unwrap();
            proptest::prop_assert_eq!(f.blocks().len(), cases.len());
            proptest::prop_assert_eq!(f.encode(), bytes.clone());
            proptest::prop_assert!(!f.is_newer_than_catalogue());
            for (block, c) in f.blocks().iter().zip(&cases) {
                let view = block.view().unwrap();
                proptest::prop_assert!(arbitrary::same(view, &c.view), "{c:?}");
                let again = encode_block(view, c.kind, c.min, c.cur).unwrap();
                proptest::prop_assert_eq!(&again[8..], block.raw());
            }
        }
    }

    /// Damaged typed files never panic, and every one that still parses re-encodes to exactly
    /// its input. A deterministic runner counts the outcomes, so the test also proves damage
    /// reaches the typed parsers (rejections) and that many damaged files still read.
    #[test]
    #[cfg_attr(miri, ignore = "1,024 proptest cases are slow under miri")]
    fn damaged_typed_files_never_panic_and_round_trip_whenever_they_parse() {
        use crate::rm::testutil::any_damage;
        use proptest::test_runner::{Config, RngAlgorithm, TestRng, TestRunner};
        use std::cell::Cell;
        const CASES: u32 = 1024;
        let config = Config {
            cases: CASES,
            failure_persistence: None,
            ..Config::default()
        };
        let mut runner =
            TestRunner::new_with_rng(config, TestRng::deterministic_rng(RngAlgorithm::ChaCha));
        let (parsed_damaged, parsed_same, rejected) =
            (Cell::new(0u32), Cell::new(0u32), Cell::new(0u32));
        let strategy = (
            proptest::collection::vec(arbitrary::any_case(), 1..6),
            any_damage(),
        );
        runner
            .run(&strategy, |(cases, damage)| {
                let original = arbitrary::encode_all(&cases);
                let bytes = damage.apply(&original);
                match RmFile::parse(&bytes) {
                    Ok(f) => {
                        proptest::prop_assert_eq!(f.encode(), bytes.clone());
                        let counter = if bytes == original {
                            &parsed_same
                        } else {
                            &parsed_damaged
                        };
                        counter.set(counter.get() + 1);
                    }
                    Err(_) => rejected.set(rejected.get() + 1),
                }
                Ok(())
            })
            .unwrap();
        let (damaged, same, rejected) = (parsed_damaged.get(), parsed_same.get(), rejected.get());
        println!(
            "{CASES} damaged typed files: {damaged} parsed although changed, {same} unchanged, {rejected} rejected"
        );
        assert!(damaged >= CASES / 8, "changed files that parsed: {damaged}");
        assert!(rejected >= CASES / 8, "rejected files: {rejected}");
    }
}
