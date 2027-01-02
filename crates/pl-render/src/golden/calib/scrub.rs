// SPDX-License-Identifier: AGPL-3.0-or-later
//! The calibration-page scrubber (spec §15.2): a tablet page made safe to commit to the public
//! repository. Published at `crate::golden::calib::scrub_rm`. Task C11b.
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

use std::collections::HashSet;

use pl_format::ids::FormatError;
use pl_format::rm::blocks::{AuthorIds, BlockView, PageInfo, TextValue, encode_block};
use pl_format::rm::file::RmFile;

use crate::error::RenderError;

/// Author index 1 in every committed page (contract C0).
const AUTHOR_A: uuid::Uuid = uuid::Uuid::from_u128(0x5a5a5a5a_0000_4000_8000_00000000000a);
/// Author index 2 in every committed page (contract C0).
const AUTHOR_B: uuid::Uuid = uuid::Uuid::from_u128(0x5a5a5a5a_0000_4000_8000_00000000000b);

/// The synthetic id of author index `index`: C0's `AUTHOR_A` and `AUTHOR_B` for 1 and 2, else
/// `5a5a5a5a-0000-4000-8000-0000000000NN` with NN the index in hex.
fn synthetic_author(index: u16) -> uuid::Uuid {
    match index {
        1 => AUTHOR_A,
        2 => AUTHOR_B,
        n => uuid::Uuid::from_u128(0x5a5a5a5a_0000_4000_8000_000000000000 | u128::from(n)),
    }
}

/// A layer name the tablet gives itself: empty (the root and sub-groups) or "Layer N" with up to
/// three digits.
fn is_tablet_label(label: &str) -> bool {
    label.is_empty()
        || label
            .strip_prefix("Layer ")
            .is_some_and(|n| (1..=3).contains(&n.len()) && n.bytes().all(|c| c.is_ascii_digit()))
}

/// A refusal of the scrubber.
fn refuse(why: &'static str) -> RenderError {
    RenderError::Format(FormatError::Unsupported(why))
}

/// The view a scrubbed page keeps for one block: author ids made synthetic, page statistics
/// zeroed, every other view as parsed. Refusals as [`scrub_rm`].
fn scrubbed(view: &BlockView) -> Result<BlockView, RenderError> {
    Ok(match view {
        BlockView::AuthorIds(a) => {
            let authors: Vec<(u16, uuid::Uuid)> = a
                .authors
                .iter()
                .map(|&(index, _)| (index, synthetic_author(index)))
                .collect();
            let unique: HashSet<uuid::Uuid> = authors.iter().map(|&(_, u)| u).collect();
            if unique.len() != authors.len() {
                return Err(refuse(
                    "calibration page whose authors cannot all get their own id",
                ));
            }
            BlockView::AuthorIds(AuthorIds { authors })
        }
        // Load, merge and text counts and the keyboard (Type Folio) count describe the tablet
        // and its use, not the strokes: zeroed (the keyboard count stays absent when absent).
        BlockView::PageInfo(p) => BlockView::PageInfo(PageInfo {
            loads_count: 0,
            merges_count: 0,
            text_chars_count: 0,
            text_lines_count: 0,
            type_folio_use_count: p.type_folio_use_count.map(|_| 0),
        }),
        BlockView::RootText(t) => {
            if t.items
                .iter()
                .any(|i| matches!(&i.value, TextValue::Text(s) if !s.is_empty()))
            {
                return Err(refuse("calibration page with typed text"));
            }
            BlockView::RootText(t.clone())
        }
        BlockView::TreeNode(n) => {
            if n.label.as_ref().is_some_and(|l| !is_tablet_label(&l.value)) {
                return Err(refuse("calibration page with a layer the user named"));
            }
            BlockView::TreeNode(n.clone())
        }
        BlockView::Migration(m) => BlockView::Migration(m.clone()),
        BlockView::SceneInfo(s) => BlockView::SceneInfo(s.clone()),
        BlockView::SceneTree(s) => BlockView::SceneTree(s.clone()),
        BlockView::GroupItem(g) => BlockView::GroupItem(g.clone()),
        BlockView::Line(l) => BlockView::Line(l.clone()),
        BlockView::Tombstone(t) => BlockView::Tombstone(t.clone()),
        BlockView::Glyph(_) => return Err(refuse("calibration page with highlighted text")),
        BlockView::ImageInfo(_) | BlockView::Image(_) => {
            return Err(refuse("calibration page with images"));
        }
        BlockView::Unknown => {
            return Err(refuse(
                "calibration page with a block this build cannot read",
            ));
        }
    })
}

/// A tablet calibration page made safe to commit (spec §15.2). Every block is rebuilt from its
/// typed view with `encode_block`, so only the fields Paperline models survive: anything else a
/// block carries (SceneInfo fields 6-9, the line's field 6, RootText's field 5, a field a future
/// firmware adds) is dropped rather than committed unread. The author table becomes the
/// synthetic identities of contract C0 (index 1 → `AUTHOR_A`, 2 → `AUTHOR_B`, any other index →
/// `5a5a5a5a-0000-4000-8000-0000000000NN` with NN the index in hex), and the page statistics
/// (load, merge and text counts, the keyboard count) become 0. Nothing the renderer reads is
/// lost: it reads the views. The result re-parses and re-encodes to itself; scrubbing it again
/// changes nothing.
///
/// # Errors
///
/// `Format` for bytes that do not parse or whose scene cannot be built;
/// `Format(Unsupported)` for a page that holds anything but strokes and the tablet's own
/// structure: typed text (any text item with characters, live or not), a text highlight (it
/// copies document text), images, a layer the user named (anything but "Layer N"), a block this
/// build cannot read (its content cannot be checked), a block the encoder refuses (such as a
/// stroke with version-1 points), or an author table that would map two indices to one id
/// (index 10 or 11 beside 1 or 2).
pub fn scrub_rm(bytes: &[u8]) -> Result<Vec<u8>, RenderError> {
    let file = RmFile::parse(bytes)?;
    let mut views = Vec::with_capacity(file.blocks().len());
    for b in file.blocks() {
        let view = b.view().ok_or(refuse(
            "calibration page with a block this build cannot read",
        ))?;
        views.push((b.header(), scrubbed(view)?));
    }
    if file.scene()?.flags().has_images {
        return Err(refuse("calibration page with images"));
    }
    let header = bytes
        .get(..43)
        .ok_or(RenderError::Format(FormatError::BadHeader))?;
    let mut out = Vec::with_capacity(bytes.len());
    out.extend_from_slice(header);
    for (h, view) in &views {
        out.extend(encode_block(view, h.kind, h.min_version, h.cur_version)?);
    }
    if RmFile::parse(&out)?.encode() != out {
        return Err(refuse("calibration page that does not re-encode to itself"));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tablet_layer_names_are_recognised() {
        for ok in ["", "Layer 1", "Layer 12", "Layer 999"] {
            assert!(is_tablet_label(ok), "{ok}");
        }
        for bad in [
            "Layer",
            "Layer ",
            "Layer 1000",
            "Layer 1a",
            "layer 1",
            "Notes",
            "Layer 5551234",
        ] {
            assert!(!is_tablet_label(bad), "{bad}");
        }
    }

    #[test]
    fn synthetic_authors_follow_contract_c0() {
        assert_eq!(
            synthetic_author(1).to_string(),
            "5a5a5a5a-0000-4000-8000-00000000000a"
        );
        assert_eq!(
            synthetic_author(2).to_string(),
            "5a5a5a5a-0000-4000-8000-00000000000b"
        );
        assert_eq!(
            synthetic_author(3).to_string(),
            "5a5a5a5a-0000-4000-8000-000000000003"
        );
        assert_eq!(
            synthetic_author(0xffff).to_string(),
            "5a5a5a5a-0000-4000-8000-00000000ffff"
        );
        assert_eq!(
            synthetic_author(10),
            synthetic_author(1),
            "why scrub_rm checks for collisions"
        );
    }
}
