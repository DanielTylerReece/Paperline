// SPDX-License-Identifier: AGPL-3.0-or-later
//! Writes blocks from typed views. M1 uses this for synthetic fixtures only; M1 never writes a
//! block into a user's file (spec §18.2: "writers for round-trip only").
//!
//! Fields are written in ascending index order, exactly the layouts on the view types, so
//! encoding the view parsed from an encoded block gives the same bytes. A view does not keep
//! every field (line field 6, RootText field 5, unknown fields), so re-encoding a real block can
//! lose bytes: user files are written from their raw blocks (`RmFile::encode`), never from here.

use super::{BlockView, Glyph, ItemEnvelope, Line, RootText, TextValue, TreeNode};
use crate::crdt::{CrdtId, Lww};
use crate::ids::FormatError;
use crate::rm::wire::Writer;

/// Encodes one whole block: the 8-byte header and the payload for `view`, in the canonical
/// field order of R3 §2.4. `Unknown` and the image views are `Unsupported`, as are a `kind`
/// that is not the view's block type and a stroke whose `cur_version` is not point version 2.
pub fn encode_block(
    view: &BlockView,
    kind: u8,
    min_version: u8,
    cur_version: u8,
) -> Result<Vec<u8>, FormatError> {
    let expected = match view {
        BlockView::Migration(_) => 0x00,
        BlockView::SceneTree(_) => 0x01,
        BlockView::TreeNode(_) => 0x02,
        BlockView::Glyph(_) => 0x03,
        BlockView::GroupItem(_) => 0x04,
        BlockView::Line(_) => 0x05,
        BlockView::RootText(_) => 0x07,
        BlockView::Tombstone(_) => 0x08,
        BlockView::AuthorIds(_) => 0x09,
        BlockView::PageInfo(_) => 0x0a,
        BlockView::SceneInfo(_) => 0x0d,
        BlockView::ImageInfo(_) | BlockView::Image(_) => {
            return Err(FormatError::Unsupported("image blocks"));
        }
        BlockView::Unknown => return Err(FormatError::Unsupported("unknown block")),
    };
    if kind != expected {
        return Err(FormatError::Unsupported("block kind"));
    }
    let mut w = Writer::new();
    match view {
        BlockView::AuthorIds(a) => {
            w.varuint(a.authors.len() as u64);
            for (index, uuid) in &a.authors {
                w.sub(0, |s| {
                    s.varuint(16);
                    s.raw(uuid.as_bytes()); // RFC 4122 big-endian (R3 §2.4, spec §7.2 W6)
                    s.u16(*index);
                });
            }
        }
        BlockView::Migration(m) => {
            w.id(1, m.migration_id);
            w.byte(2, u8::from(m.is_device));
            if let Some(unknown) = m.unknown {
                w.byte(3, u8::from(unknown));
            }
        }
        BlockView::PageInfo(p) => {
            w.u32f(1, p.loads_count);
            w.u32f(2, p.merges_count);
            w.u32f(3, p.text_chars_count);
            w.u32f(4, p.text_lines_count);
            if let Some(folio) = p.type_folio_use_count {
                w.u32f(5, folio);
            }
        }
        BlockView::SceneInfo(s) => {
            if let Some(l) = &s.current_layer {
                w.sub(1, |x| {
                    x.id(1, l.ts);
                    x.id(2, l.value);
                });
            }
            lww_bool(&mut w, 2, s.background_visible.as_ref());
            lww_bool(&mut w, 3, s.root_document_visible.as_ref());
            if let Some((width, height)) = s.paper_size {
                w.sub(5, |x| {
                    x.u32(width);
                    x.u32(height);
                });
            }
        }
        BlockView::SceneTree(op) => {
            w.id(1, op.tree_id);
            w.id(2, op.node_id);
            w.byte(3, u8::from(op.is_update));
            w.sub(4, |x| x.id(1, op.parent_id));
        }
        BlockView::TreeNode(n) => tree_node(&mut w, n),
        BlockView::GroupItem(g) => {
            envelope(&mut w, &g.envelope);
            if let Some(node) = g.node {
                w.sub(6, |v| {
                    v.u8(0x02);
                    v.id(2, node);
                });
            }
        }
        BlockView::Line(l) => {
            envelope(&mut w, &l.envelope);
            if let Some(line) = &l.line {
                if cur_version != 2 {
                    return Err(FormatError::Unsupported("point version"));
                }
                w.sub(6, |v| line_value(v, line));
            }
        }
        BlockView::Glyph(g) => {
            envelope(&mut w, &g.envelope);
            if let Some(glyph) = &g.glyph {
                w.sub(6, |v| glyph_value(v, glyph));
            }
        }
        BlockView::Tombstone(t) => envelope(&mut w, &t.envelope),
        BlockView::RootText(t) => root_text(&mut w, t),
        BlockView::ImageInfo(_) | BlockView::Image(_) | BlockView::Unknown => {}
    }
    frame(w, kind, min_version, cur_version)
}

/// The block header and payload of a finished writer. `Writer::finish` turns a value that did
/// not fit its encoding into `TooLarge`, so no block is ever written with a wrong number in it.
fn frame(w: Writer, kind: u8, min_version: u8, cur_version: u8) -> Result<Vec<u8>, FormatError> {
    let payload = w.finish()?;
    let len = u32::try_from(payload.len()).map_err(|_| FormatError::TooLarge)?;
    let mut out = Vec::with_capacity(payload.len() + 8);
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(&[0, min_version, cur_version, kind]);
    out.extend_from_slice(&payload);
    Ok(out)
}

fn envelope(w: &mut Writer, e: &ItemEnvelope) {
    w.id(1, e.parent);
    w.id(2, e.id);
    w.id(3, e.left);
    w.id(4, e.right);
    w.u32f(5, e.deleted_length);
}

fn lww_bool(w: &mut Writer, index: u64, value: Option<&Lww<bool>>) {
    if let Some(l) = value {
        w.sub(index, |x| {
            x.id(1, l.ts);
            x.byte(2, u8::from(l.value));
        });
    }
}

fn string(w: &mut Writer, text: &str, code: Option<u32>) {
    w.varuint(text.len() as u64);
    w.u8(1); // the flag is always 1 (R3 §2.1)
    w.raw(text.as_bytes());
    if let Some(code) = code {
        w.u32f(2, code);
    }
}

fn tree_node(w: &mut Writer, n: &TreeNode) {
    w.id(1, n.node_id);
    if let Some(label) = &n.label {
        w.sub(2, |x| {
            x.id(1, label.ts);
            x.sub(2, |s| string(s, &label.value, None));
        });
    }
    lww_bool(w, 3, n.visible.as_ref());
    if let Some(a) = &n.anchor_id {
        w.sub(7, |x| {
            x.id(1, a.ts);
            x.id(2, a.value);
        });
    }
    if let Some(a) = &n.anchor_type {
        w.sub(8, |x| {
            x.id(1, a.ts);
            x.byte(2, a.value);
        });
    }
    for (index, value) in [(9, &n.anchor_threshold), (10, &n.anchor_origin_x)] {
        if let Some(a) = value {
            w.sub(index, |x| {
                x.id(1, a.ts);
                x.f32f(2, a.value);
            });
        }
    }
}

fn line_value(v: &mut Writer, line: &Line) {
    v.u8(0x03);
    v.u32f(1, line.tool);
    v.u32f(2, line.color);
    v.f64f(3, line.thickness_scale);
    v.f32f(4, line.starting_length);
    v.sub(5, |p| {
        for point in &line.points {
            p.f32(point.x);
            p.f32(point.y);
            p.u16(point.speed);
            p.u16(point.width);
            p.u8(point.direction);
            p.u8(point.pressure);
        }
    });
    // The tablet's default for fresh strokes (spec §7.2 W9).
    v.id(
        6,
        CrdtId {
            author: 0,
            counter: 1,
        },
    );
    if let Some(move_id) = line.move_id {
        v.id(7, move_id);
    }
    if let Some(argb) = line.argb {
        v.u32f(8, argb);
    }
}

fn glyph_value(v: &mut Writer, g: &Glyph) {
    v.u8(0x01);
    if let Some(start) = g.start {
        v.u32f(2, start);
    }
    if let Some(length) = g.length {
        v.u32f(3, length);
    }
    v.u32f(4, g.color);
    v.sub(5, |s| string(s, &g.text, None));
    v.sub(6, |r| {
        r.varuint(g.rects.len() as u64);
        for rect in &g.rects {
            for f in rect {
                r.f64(*f);
            }
        }
    });
    if let Some(argb) = g.argb {
        v.u32f(10, argb);
    }
}

fn root_text(w: &mut Writer, t: &RootText) {
    w.id(1, t.block_id);
    w.sub(2, |body| {
        body.sub(1, |a| {
            a.sub(1, |items| {
                items.varuint(t.items.len() as u64);
                for item in &t.items {
                    items.sub(0, |i| {
                        i.id(2, item.id);
                        i.id(3, item.left);
                        i.id(4, item.right);
                        i.u32f(5, item.deleted_length);
                        match &item.value {
                            // A deleted item carries no string (R3 §2.4).
                            TextValue::Text(text) if item.deleted_length > 0 && text.is_empty() => {
                            }
                            TextValue::Text(text) => i.sub(6, |s| string(s, text, None)),
                            TextValue::Format(code) => i.sub(6, |s| string(s, "", Some(*code))),
                        }
                    });
                }
            });
        });
        body.sub(2, |b| {
            b.sub(1, |styles| {
                styles.varuint(t.styles.len() as u64);
                for style in &t.styles {
                    styles.crdt_id(style.char_id);
                    styles.id(1, style.ts);
                    styles.sub(2, |v| {
                        v.byte(1, style.style);
                        if let Some(f2) = style.f2 {
                            v.byte(2, f2);
                        }
                        if let Some(f3) = style.f3 {
                            v.u32f(3, f3);
                        }
                    });
                }
            });
        });
    });
    w.sub(3, |p| {
        p.f64(t.pos_x);
        p.f64(t.pos_y);
    });
    w.f32f(4, t.width);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rm::wire::TagType;

    #[test]
    fn a_writer_overflow_becomes_too_large_instead_of_a_wrong_block() {
        // Binding A2 review fix: the encoder ends with `Writer::finish`, so a value that did not
        // fit its encoding (here a tag index above 2^60 - 1) is an error, never a block with a
        // wrong number in it.
        let mut w = Writer::new();
        w.tag((u64::MAX >> 4) + 1, TagType::Byte1);
        w.u8(0);
        assert_eq!(frame(w, 0x00, 1, 1), Err(FormatError::TooLarge));
        let mut w = Writer::new();
        w.byte(2, 1);
        assert_eq!(
            frame(w, 0x00, 1, 1),
            Ok(vec![2, 0, 0, 0, 0, 1, 1, 0x00, 0x21, 0x01])
        );
    }
}
