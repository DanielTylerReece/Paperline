// SPDX-License-Identifier: AGPL-3.0-or-later
//! Reads typed views from block payloads (R3 §2.4). Field layouts are documented on the types.
//!
//! Every block parser is a loop over tags ("parse by tag, never by position", spec §7.1): known
//! `(index, type)` pairs are read, any other field is stepped over (its ids still reach the
//! clock), and bytes that are not a field end the loop and stay raw. Every sub-block a view
//! reads only partly, or reads as raw values (paper size, text position, glyph rectangles, an
//! image quad, author entries), has the fields after what it read stepped over too, so the
//! clock sees every CrdtId in every field (spec §7.2 W7).
//!
//! Allocations follow the payload's length, never a count read from the file: a list count is
//! first checked against the bytes its smallest records would need ([`count`]), and the list is
//! reserved fallibly ([`reserve`]), so a failed allocation is an error, never an abort.

use super::{
    AuthorIds, BlockView, Glyph, GlyphItem, GroupItem, Image, ImageInfo, ImageItem, ItemEnvelope,
    Line, LineItem, MigrationInfo, PageInfo, Point, RootText, SceneInfo, SceneTreeOp, TextItem,
    TextStyle, TextValue, TombstoneItem, TreeNode,
};
use crate::crdt::{CrdtId, Lww};
use crate::ids::FormatError;
use crate::rm::file::{BlockHeader, catalogue_cur};
use crate::rm::wire::{Reader, TagType};
use std::cell::Cell;

type R<T> = Result<T, FormatError>;

/// Smallest author entry: `0:sub` tag and length (5), `varuint 16` (1), UUID (16), index (2).
const MIN_AUTHOR: usize = 24;
/// Smallest text item: `0:sub` tag and length (5), three tagged ids of at least three bytes
/// each (9), `5:b4` (5).
const MIN_TEXT_ITEM: usize = 19;
/// Smallest style entry: an untagged id (2), `1:id` (3), `2:sub` (5) holding `1:b1` (2).
const MIN_STYLE: usize = 12;
/// Smallest glyph rectangle: four f64.
const MIN_RECT: usize = 32;
/// Smallest image asset: `0:sub` (5), the asset id (16), `1:sub` (5) holding a string register
/// (`1:id` 3, `2:sub` 5, an empty string 2).
const MIN_ASSET: usize = 36;

/// The typed view of a block (the view rule on `Block::view`). `offset` is the payload's file
/// offset; `max` receives the block's highest CRDT counter.
pub(crate) fn parse_view(
    header: BlockHeader,
    raw: &[u8],
    offset: usize,
    max: &Cell<u64>,
) -> R<Option<BlockView>> {
    if catalogue_cur(header.kind).is_none() {
        scan(raw, offset, max);
        return Ok(Some(BlockView::Unknown));
    }
    let mut r = Reader::new(raw, offset, max);
    match typed(header, &mut r) {
        Ok(view) => Ok(Some(view)),
        // A layout this build does not know: a block marked newer than the catalogue (the same
        // test as `RmFile::is_newer_than_catalogue`, so such a page opens read-only instead of
        // failing), or the unverified image blocks.
        Err(_) if header.is_newer_than_catalogue() || matches!(header.kind, 0x0e | 0x0f) => {
            scan(raw, offset, max);
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

/// Best-effort clock scan of a payload with no typed reading: top-level ids and register
/// timestamps, until bytes that are not a field.
fn scan(raw: &[u8], offset: usize, max: &Cell<u64>) {
    fields(&mut Reader::new(raw, offset, max));
}

/// Steps over a field no parser names. Returns false when the bytes are not a field (trailing
/// bytes): the caller stops and the bytes stay raw.
fn other(r: &mut Reader<'_>) -> bool {
    if r.skip_field().is_ok() {
        true
    } else {
        let _ = r.rest();
        false
    }
}

/// Steps over every field left in `r`, so their ids reach the clock.
fn fields(r: &mut Reader<'_>) {
    while !r.at_end() && other(r) {}
}

fn need<T>(value: Option<T>, r: &Reader<'_>) -> R<T> {
    value.ok_or(FormatError::BadTag { at: r.offset() })
}

/// Reads a list count and checks that this many records of at least `min_bytes` each fit in
/// the bytes left. The list is then allocated within the payload's length: a few bytes cannot
/// ask for 2^40 entries.
fn count(r: &mut Reader<'_>, min_bytes: usize) -> R<usize> {
    let at = r.offset();
    let n = r.varuint()?;
    usize::try_from(n)
        .ok()
        .filter(|n| {
            n.checked_mul(min_bytes)
                .is_some_and(|need| need <= r.remaining())
        })
        .ok_or(FormatError::BadTag { at })
}

/// An empty list with room for `n` entries (a count already bounded by [`count`] or a length).
/// An allocation that cannot be made is `TooLarge`, never an abort.
fn reserve<T>(n: usize) -> R<Vec<T>> {
    let mut list = Vec::new();
    list.try_reserve_exact(n)
        .map_err(|_| FormatError::TooLarge)?;
    Ok(list)
}

fn typed(h: BlockHeader, r: &mut Reader<'_>) -> R<BlockView> {
    Ok(match h.kind {
        0x09 => BlockView::AuthorIds(author_ids(r)?),
        0x00 => BlockView::Migration(migration(r)?),
        0x0a => BlockView::PageInfo(page_info(r)?),
        0x0d => BlockView::SceneInfo(scene_info(r)?),
        0x01 => BlockView::SceneTree(scene_tree(r)?),
        0x02 => BlockView::TreeNode(tree_node(r)?),
        0x07 => BlockView::RootText(root_text(r)?),
        0x04 => {
            let (envelope, node) = item(r, group_value)?;
            BlockView::GroupItem(GroupItem { envelope, node })
        }
        0x05 => {
            let cur = h.cur_version;
            let (envelope, line) = item(r, |v| line_value(v, cur))?;
            BlockView::Line(LineItem { envelope, line })
        }
        0x03 => {
            let (envelope, glyph) = item(r, glyph_value)?;
            BlockView::Glyph(GlyphItem { envelope, glyph })
        }
        0x08 => {
            // A tombstone has no value; one that is present anyway is stepped over.
            let (envelope, _) = item(r, |v| {
                fields(v);
                Ok(())
            })?;
            BlockView::Tombstone(TombstoneItem { envelope })
        }
        0x0e => BlockView::ImageInfo(image_info(r)?),
        0x0f => {
            let (envelope, image) = item(r, image_value)?;
            BlockView::Image(ImageItem { envelope, image })
        }
        _ => BlockView::Unknown,
    })
}

// --- registers and strings (R3 §2.1) ---------------------------------------------------------

/// An LWW register `{1: timestamp, 2: value}`; `value` reads field 2.
fn lww<T>(mut s: Reader<'_>, value: impl FnOnce(&mut Reader<'_>) -> R<T>) -> R<Lww<T>> {
    let ts = s.id(1)?;
    let value = value(&mut s)?;
    fields(&mut s);
    Ok(Lww { ts, value })
}

fn lww_bool(s: Reader<'_>) -> R<Lww<bool>> {
    lww(s, |s| Ok(s.byte(2)? != 0))
}

fn lww_byte(s: Reader<'_>) -> R<Lww<u8>> {
    lww(s, |s| s.byte(2))
}

fn lww_f32(s: Reader<'_>) -> R<Lww<f32>> {
    lww(s, |s| s.f32f(2))
}

fn lww_id(s: Reader<'_>) -> R<Lww<CrdtId>> {
    lww(s, |s| s.id(2))
}

fn lww_string(s: Reader<'_>) -> R<Lww<String>> {
    lww(s, |s| Ok(string(s.sub(2)?)?.0))
}

/// A string sub-block: `varuint byteLen, u8 flag, UTF-8 bytes, [2:b4 format code]`.
fn string(mut s: Reader<'_>) -> R<(String, Option<u32>)> {
    let at = s.offset();
    let len = usize::try_from(s.varuint()?).map_err(|_| FormatError::BadTag { at })?;
    let _flag = s.u8()?;
    let text = std::str::from_utf8(s.take(len)?)
        .map_err(|_| FormatError::BadTag { at })?
        .to_owned();
    let code = if s.has(2, TagType::Byte4) {
        Some(s.u32f(2)?)
    } else {
        None
    };
    fields(&mut s);
    Ok((text, code))
}

// --- header blocks ---------------------------------------------------------------------------

fn author_ids(r: &mut Reader<'_>) -> R<AuthorIds> {
    let n = count(r, MIN_AUTHOR)?;
    let mut authors = reserve(n)?;
    for _ in 0..n {
        let mut s = r.sub(0)?;
        let at = s.offset();
        if s.varuint()? != 16 {
            return Err(FormatError::BadTag { at });
        }
        let bytes = <[u8; 16]>::try_from(s.take(16)?).map_err(|_| FormatError::BadTag { at })?;
        let index = s.u16()?;
        fields(&mut s);
        // RFC 4122 big-endian byte order (R3 §2.4). Never `from_bytes_le`.
        authors.push((index, uuid::Uuid::from_bytes(bytes)));
    }
    fields(r);
    Ok(AuthorIds { authors })
}

fn migration(r: &mut Reader<'_>) -> R<MigrationInfo> {
    let (mut id, mut is_device, mut unknown) = (None, None, None);
    while let Some(tag) = r.peek_tag() {
        match tag {
            (1, TagType::Id) => id = Some(r.id(1)?),
            (2, TagType::Byte1) => is_device = Some(r.byte(2)? != 0),
            (3, TagType::Byte1) => unknown = Some(r.byte(3)? != 0),
            _ => {
                if !other(r) {
                    break;
                }
            }
        }
    }
    Ok(MigrationInfo {
        migration_id: need(id, r)?,
        is_device: need(is_device, r)?,
        unknown,
    })
}

fn page_info(r: &mut Reader<'_>) -> R<PageInfo> {
    let mut f: [Option<u32>; 5] = [None; 5];
    while let Some(tag) = r.peek_tag() {
        match tag {
            (i @ 1..=5, TagType::Byte4) => {
                let value = r.u32f(i)?;
                if let Some(slot) = usize::try_from(i - 1).ok().and_then(|i| f.get_mut(i)) {
                    *slot = Some(value);
                }
            }
            _ => {
                if !other(r) {
                    break;
                }
            }
        }
    }
    let [loads, merges, chars, lines, folio] = f;
    Ok(PageInfo {
        loads_count: need(loads, r)?,
        merges_count: need(merges, r)?,
        text_chars_count: need(chars, r)?,
        text_lines_count: need(lines, r)?,
        type_folio_use_count: folio,
    })
}

fn scene_info(r: &mut Reader<'_>) -> R<SceneInfo> {
    let mut info = SceneInfo {
        current_layer: None,
        background_visible: None,
        root_document_visible: None,
        paper_size: None,
    };
    while let Some(tag) = r.peek_tag() {
        match tag {
            (1, TagType::Sub) => info.current_layer = Some(lww_id(r.sub(1)?)?),
            (2, TagType::Sub) => info.background_visible = Some(lww_bool(r.sub(2)?)?),
            (3, TagType::Sub) => info.root_document_visible = Some(lww_bool(r.sub(3)?)?),
            (5, TagType::Sub) => {
                let mut s = r.sub(5)?;
                info.paper_size = Some((s.u32()?, s.u32()?));
                fields(&mut s);
            }
            // Fields 6-9 (3.27) stay raw; skip_field reads their register timestamps.
            _ => {
                if !other(r) {
                    break;
                }
            }
        }
    }
    Ok(info)
}

fn scene_tree(r: &mut Reader<'_>) -> R<SceneTreeOp> {
    let (mut tree, mut node, mut update, mut parent) = (None, None, None, None);
    while let Some(tag) = r.peek_tag() {
        match tag {
            (1, TagType::Id) => tree = Some(r.id(1)?),
            (2, TagType::Id) => node = Some(r.id(2)?),
            (3, TagType::Byte1) => update = Some(r.byte(3)? != 0),
            (4, TagType::Sub) => {
                let mut s = r.sub(4)?;
                parent = Some(s.id(1)?);
                fields(&mut s);
            }
            _ => {
                if !other(r) {
                    break;
                }
            }
        }
    }
    Ok(SceneTreeOp {
        tree_id: need(tree, r)?,
        node_id: need(node, r)?,
        is_update: need(update, r)?,
        parent_id: need(parent, r)?,
    })
}

fn tree_node(r: &mut Reader<'_>) -> R<TreeNode> {
    let mut node_id = None;
    let mut n = TreeNode {
        node_id: CrdtId::NULL,
        label: None,
        visible: None,
        anchor_id: None,
        anchor_type: None,
        anchor_threshold: None,
        anchor_origin_x: None,
    };
    while let Some(tag) = r.peek_tag() {
        match tag {
            (1, TagType::Id) => node_id = Some(r.id(1)?),
            (2, TagType::Sub) => n.label = Some(lww_string(r.sub(2)?)?),
            (3, TagType::Sub) => n.visible = Some(lww_bool(r.sub(3)?)?),
            (7, TagType::Sub) => n.anchor_id = Some(lww_id(r.sub(7)?)?),
            (8, TagType::Sub) => n.anchor_type = Some(lww_byte(r.sub(8)?)?),
            (9, TagType::Sub) => n.anchor_threshold = Some(lww_f32(r.sub(9)?)?),
            (10, TagType::Sub) => n.anchor_origin_x = Some(lww_f32(r.sub(10)?)?),
            // Old firmware's non-LWW 4/5/6 anchors (R3 §2.4) stay raw.
            _ => {
                if !other(r) {
                    break;
                }
            }
        }
    }
    n.node_id = need(node_id, r)?;
    Ok(n)
}

// --- scene items -----------------------------------------------------------------------------

/// Reads the item envelope and, when field 6 is present and not empty, the value through `value`.
fn item<T>(
    r: &mut Reader<'_>,
    value: impl Fn(&mut Reader<'_>) -> R<T>,
) -> R<(ItemEnvelope, Option<T>)> {
    let (mut parent, mut id, mut left, mut right, mut deleted) = (None, None, None, None, None);
    let mut out = None;
    while let Some(tag) = r.peek_tag() {
        match tag {
            (1, TagType::Id) => parent = Some(r.id(1)?),
            (2, TagType::Id) => id = Some(r.id(2)?),
            (3, TagType::Id) => left = Some(r.id(3)?),
            (4, TagType::Id) => right = Some(r.id(4)?),
            (5, TagType::Byte4) => deleted = Some(r.u32f(5)?),
            (6, TagType::Sub) => {
                let mut v = r.sub(6)?;
                // A zero-length value occurs on deleted items (rmscene issue #17).
                if !v.at_end() {
                    out = Some(value(&mut v)?);
                }
            }
            _ => {
                if !other(r) {
                    break;
                }
            }
        }
    }
    let envelope = ItemEnvelope {
        parent: need(parent, r)?,
        id: need(id, r)?,
        left: need(left, r)?,
        right: need(right, r)?,
        deleted_length: need(deleted, r)?,
    };
    // A deleted run of N consumes ids id .. id + N - 1 (spec §7.2 W7).
    if envelope.deleted_length > 0 {
        r.bump(
            envelope
                .id
                .counter
                .saturating_add(u64::from(envelope.deleted_length) - 1),
        );
    }
    Ok((envelope, out))
}

fn item_type(v: &mut Reader<'_>, want: u8) -> R<()> {
    let at = v.offset();
    if v.u8()? == want {
        Ok(())
    } else {
        Err(FormatError::BadTag { at })
    }
}

fn group_value(v: &mut Reader<'_>) -> R<CrdtId> {
    item_type(v, 0x02)?;
    let mut node = None;
    while let Some(tag) = v.peek_tag() {
        match tag {
            (2, TagType::Id) => node = Some(v.id(2)?),
            _ => {
                if !other(v) {
                    break;
                }
            }
        }
    }
    need(node, v)
}

fn line_value(v: &mut Reader<'_>, cur_version: u8) -> R<Line> {
    item_type(v, 0x03)?;
    let (mut tool, mut color, mut scale, mut start, mut points) = (None, None, None, None, None);
    let (mut move_id, mut argb) = (None, None);
    while let Some(tag) = v.peek_tag() {
        match tag {
            (1, TagType::Byte4) => tool = Some(v.u32f(1)?),
            (2, TagType::Byte4) => color = Some(v.u32f(2)?),
            (3, TagType::Byte8) => scale = Some(v.f64f(3)?),
            (4, TagType::Byte4) => start = Some(v.f32f(4)?),
            (5, TagType::Sub) => points = Some(line_points(v.sub(5)?, cur_version)?),
            // Field 6 ("timestamp") is not in the view, but it is a clock value: read it.
            (6, TagType::Id) => {
                v.id(6)?;
            }
            (7, TagType::Id) => move_id = Some(v.id(7)?),
            (8, TagType::Byte4) => argb = Some(v.u32f(8)?),
            _ => {
                if !other(v) {
                    break;
                }
            }
        }
    }
    Ok(Line {
        tool: need(tool, v)?,
        color: need(color, v)?,
        thickness_scale: need(scale, v)?,
        starting_length: need(start, v)?,
        points: need(points, v)?,
        argb,
        move_id,
    })
}

/// Point records: 14 bytes for block version 2, 24 bytes (six f32) for version 1 (R3 §2.4).
/// The list is sized from the sub-block's length.
fn line_points(mut p: Reader<'_>, cur_version: u8) -> R<Vec<Point>> {
    let size = match cur_version {
        2 => 14,
        1 => 24,
        _ => return Err(FormatError::Unsupported("point version")),
    };
    if !p.remaining().is_multiple_of(size) {
        return Err(FormatError::BadTag { at: p.offset() });
    }
    let mut points = reserve(p.remaining() / size)?;
    while !p.at_end() {
        points.push(if cur_version == 2 {
            Point {
                x: p.f32()?,
                y: p.f32()?,
                speed: p.u16()?,
                width: p.u16()?,
                direction: p.u8()?,
                pressure: p.u8()?,
            }
        } else {
            // v1: x, y, speed/4, direction (radians), width/4, pressure 0..1. `as` saturates.
            let (x, y, speed, direction, width, pressure) =
                (p.f32()?, p.f32()?, p.f32()?, p.f32()?, p.f32()?, p.f32()?);
            Point {
                x,
                y,
                speed: (speed * 4.0) as u16,
                width: (width * 4.0).round() as u16,
                direction: (255.0 * direction / std::f32::consts::TAU) as u8,
                pressure: (pressure * 255.0) as u8,
            }
        });
    }
    Ok(points)
}

fn glyph_value(v: &mut Reader<'_>) -> R<Glyph> {
    item_type(v, 0x01)?;
    let mut g = Glyph {
        start: None,
        length: None,
        color: 0,
        text: String::new(),
        rects: Vec::new(),
        argb: None,
    };
    let (mut color, mut text) = (None, None);
    while let Some(tag) = v.peek_tag() {
        match tag {
            (2, TagType::Byte4) => g.start = Some(v.u32f(2)?),
            (3, TagType::Byte4) => g.length = Some(v.u32f(3)?),
            (4, TagType::Byte4) => color = Some(v.u32f(4)?),
            (5, TagType::Sub) => text = Some(string(v.sub(5)?)?.0),
            (6, TagType::Sub) => g.rects = rects(v.sub(6)?)?,
            (10, TagType::Byte4) => g.argb = Some(v.u32f(10)?),
            // Fields 7-9 (meaning unknown, R3 §2.4) stay raw.
            _ => {
                if !other(v) {
                    break;
                }
            }
        }
    }
    g.color = need(color, v)?;
    g.text = need(text, v)?;
    Ok(g)
}

/// Glyph rectangles: `varuint n, n × {f64 x, y, w, h}`.
fn rects(mut s: Reader<'_>) -> R<Vec<[f64; 4]>> {
    let n = count(&mut s, MIN_RECT)?;
    let mut rects = reserve(n)?;
    for _ in 0..n {
        rects.push([s.f64()?, s.f64()?, s.f64()?, s.f64()?]);
    }
    fields(&mut s);
    Ok(rects)
}

// --- images (rmscene PR #54; lenient: a failure here never fails the file) ---------------------

fn image_info(r: &mut Reader<'_>) -> R<ImageInfo> {
    let mut list = r.sub(1)?;
    let n = count(&mut list, MIN_ASSET)?;
    let mut assets = reserve(n)?;
    for _ in 0..n {
        let mut s = list.sub(0)?;
        let at = s.offset();
        let asset = <[u8; 16]>::try_from(s.take(16)?).map_err(|_| FormatError::BadTag { at })?;
        let name = lww_string(s.sub(1)?)?.value;
        // Field 2 (LWW bytes flags) stays raw; its timestamp is a clock value.
        fields(&mut s);
        assets.push((asset, name));
    }
    fields(&mut list);
    fields(r);
    Ok(ImageInfo { assets })
}

fn image_value(v: &mut Reader<'_>) -> R<Image> {
    item_type(v, 0x07)?;
    let (mut asset, mut quad, mut move_id) = (None, Vec::new(), None);
    while let Some(tag) = v.peek_tag() {
        match tag {
            (1, TagType::Sub) => asset = Some(asset_register(v.sub(1)?)?),
            (3, TagType::Sub) => quad = floats(v.sub(3)?)?,
            (5, TagType::Id) => move_id = Some(v.id(5)?),
            _ => {
                if !other(v) {
                    break;
                }
            }
        }
    }
    Ok(Image {
        asset: need(asset, v)?,
        quad,
        move_id,
    })
}

/// The `1:LWW bytes` asset register: its timestamp when present (a clock value), then a value
/// whose last 16 bytes are the asset id (the value's exact layout is unverified, R3 §2.4).
fn asset_register(mut s: Reader<'_>) -> R<[u8; 16]> {
    let at = s.offset();
    if s.has(1, TagType::Id) {
        s.id(1)?;
    }
    let bytes = s.rest();
    bytes
        .len()
        .checked_sub(16)
        .and_then(|from| bytes.get(from..))
        .and_then(|tail| <[u8; 16]>::try_from(tail).ok())
        .ok_or(FormatError::BadTag { at })
}

/// `varuint n; n × f32`.
fn floats(mut s: Reader<'_>) -> R<Vec<f32>> {
    let n = count(&mut s, 4)?;
    let mut out = reserve(n)?;
    for _ in 0..n {
        out.push(s.f32()?);
    }
    fields(&mut s);
    Ok(out)
}

// --- typed text ------------------------------------------------------------------------------

fn root_text(r: &mut Reader<'_>) -> R<RootText> {
    let (mut block_id, mut pos, mut width) = (None, None, None);
    let (mut items, mut styles) = (Vec::new(), Vec::new());
    while let Some(tag) = r.peek_tag() {
        match tag {
            (1, TagType::Id) => block_id = Some(r.id(1)?),
            (2, TagType::Sub) => {
                let mut body = r.sub(2)?;
                let mut text = body.sub(1)?;
                let mut list = text.sub(1)?;
                let n = count(&mut list, MIN_TEXT_ITEM)?;
                items = reserve(n)?;
                for _ in 0..n {
                    items.push(text_item(list.sub(0)?)?);
                }
                fields(&mut list);
                fields(&mut text);
                let mut style = body.sub(2)?;
                let mut list = style.sub(1)?;
                let m = count(&mut list, MIN_STYLE)?;
                styles = reserve(m)?;
                for _ in 0..m {
                    styles.push(text_style(&mut list)?);
                }
                fields(&mut list);
                fields(&mut style);
                fields(&mut body);
            }
            (3, TagType::Sub) => {
                let mut s = r.sub(3)?;
                pos = Some((s.f64()?, s.f64()?));
                fields(&mut s);
            }
            (4, TagType::Byte4) => width = Some(r.f32f(4)?),
            // Field 5: `5:sub { 1:sub { 1:id ts, 2:b4 f32 } }`. Kept raw; its timestamp is a
            // clock value one level deeper than `skip_field` looks.
            (5, TagType::Sub) => {
                let mut outer = r.sub(5)?;
                if outer.has(1, TagType::Sub) {
                    fields(&mut outer.sub(1)?);
                }
                fields(&mut outer);
            }
            _ => {
                if !other(r) {
                    break;
                }
            }
        }
    }
    let (pos_x, pos_y) = need(pos, r)?;
    Ok(RootText {
        block_id: need(block_id, r)?,
        items,
        styles,
        pos_x,
        pos_y,
        width: need(width, r)?,
    })
}

fn text_item(mut t: Reader<'_>) -> R<TextItem> {
    let (mut id, mut left, mut right, mut deleted) = (None, None, None, None);
    let mut value = TextValue::Text(String::new());
    while let Some(tag) = t.peek_tag() {
        match tag {
            (2, TagType::Id) => id = Some(t.id(2)?),
            (3, TagType::Id) => left = Some(t.id(3)?),
            (4, TagType::Id) => right = Some(t.id(4)?),
            (5, TagType::Byte4) => deleted = Some(t.u32f(5)?),
            (6, TagType::Sub) => {
                value = match string(t.sub(6)?)? {
                    (text, Some(code)) if text.is_empty() => TextValue::Format(code),
                    (text, _) => TextValue::Text(text),
                };
            }
            _ => {
                if !other(&mut t) {
                    break;
                }
            }
        }
    }
    let item = TextItem {
        id: need(id, &t)?,
        left: need(left, &t)?,
        right: need(right, &t)?,
        deleted_length: need(deleted, &t)?,
        value,
    };
    // Implicit ids (spec §7.2 W7): one per character (Unicode scalar value, as rmscene counts),
    // or one per deleted id; a format code takes one.
    let len = match &item.value {
        _ if item.deleted_length > 0 => u64::from(item.deleted_length),
        TextValue::Text(s) => s.chars().count() as u64,
        TextValue::Format(_) => 1,
    };
    t.bump(item.id.counter.saturating_add(len.saturating_sub(1)));
    Ok(item)
}

fn text_style(list: &mut Reader<'_>) -> R<TextStyle> {
    let char_id = list.crdt_id()?;
    let ts = list.id(1)?;
    let mut v = list.sub(2)?;
    // rmscene asserts this first byte is 17; it is tag 1/Byte1 (R3 §2.4).
    let style = v.byte(1)?;
    let f2 = if v.has(2, TagType::Byte1) {
        Some(v.byte(2)?)
    } else {
        None
    };
    let f3 = if v.has(3, TagType::Byte4) {
        Some(v.u32f(3)?)
    } else {
        None
    };
    fields(&mut v);
    Ok(TextStyle {
        char_id,
        ts,
        style,
        f2,
        f3,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_allocation_that_cannot_be_made_is_an_error_not_an_abort() {
        // Fix round 1: reserving goes through `try_reserve_exact`, so a list that cannot be
        // allocated is `TooLarge`. usize::MAX entries overflow the capacity computation, which
        // fails deterministically without touching the allocator.
        assert_eq!(
            reserve::<u64>(usize::MAX).err(),
            Some(FormatError::TooLarge)
        );
        assert_eq!(
            reserve::<Point>(usize::MAX / 2).err(),
            Some(FormatError::TooLarge)
        );
        let small: Vec<u8> = reserve(16).unwrap();
        assert!(small.is_empty() && small.capacity() >= 16);
    }
}
