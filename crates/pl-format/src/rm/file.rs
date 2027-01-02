// SPDX-License-Identifier: AGPL-3.0-or-later
//! The lossless `.rm` v6 container (R3 §2.2, §3.2).
//!
//! ```text
//! File:   43 bytes ASCII  "reMarkable .lines file, version=6" + 10 spaces
//! Block:  u32 LE length (payload only) | u8 0 | u8 min_version | u8 current_version | u8 block_type | payload
//! ```
//!
//! Every block keeps its header and raw payload. Typed views (`rm::blocks`) are built beside the
//! raw bytes and never replace them, so `encode` returns the input byte for byte (spec §7.2 W1).

use crate::ids::FormatError;
use crate::rm::blocks::BlockView;
use crate::rm::scene::SceneView;
use bytes::Bytes;
use std::cell::Cell;

/// The file header: 33 characters of text and ten spaces.
pub const HEADER: &[u8; 43] = b"reMarkable .lines file, version=6          ";

/// Largest `.rm` accepted: the 2 GiB blob limit.
pub const MAX_RM_BYTES: usize = 1 << 31;

/// Most blocks accepted in one file. A page holds one block per scene item (stroke, glyph,
/// group placement, tombstone) and per tree node, after a fixed preamble of four blocks
/// (R3 §2.3), so the count follows what is drawn on one page; 2^20 is far beyond any page drawn
/// by hand. The limit bounds the block table: a block header is only eight bytes, so without it
/// a 2 GiB file of empty blocks would allocate 2^28 `Block`s. With it the table is at most
/// 2^20 × 264 bytes (each `Block` holds its typed view inline), about 264 MiB.
pub(crate) const MAX_RM_BLOCKS: usize = 1 << 20;

/// True if a file of `len` bytes exceeds [`MAX_RM_BYTES`].
fn too_large(len: usize) -> bool {
    len > MAX_RM_BYTES
}

/// A parsed `.rm` file.
pub struct RmFile {
    header: [u8; 43],
    blocks: Vec<Block>,
}

/// The eight-byte block header, without its always-zero second field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockHeader {
    /// Payload length in bytes.
    pub len: u32,
    /// Oldest reader version that can read this block.
    pub min_version: u8,
    /// Version that wrote this block.
    pub cur_version: u8,
    /// Block type (R3 §2.3).
    pub kind: u8,
}

impl BlockHeader {
    /// True if the type is outside the catalogue, or the current or minimum version is above
    /// it. The one test behind both `RmFile::is_newer_than_catalogue` and the view rule.
    pub(crate) fn is_newer_than_catalogue(&self) -> bool {
        catalogue_cur(self.kind).is_none_or(|cur| self.cur_version > cur || self.min_version > cur)
    }
}

/// One block: its header, its raw payload and, when the type is known, a typed view.
pub struct Block {
    header: BlockHeader,
    raw: Bytes,
    view: Option<BlockView>,
    /// Highest CRDT counter in this block, implicit run ids included (spec §7.2 W7).
    max_counter: u64,
}

/// The highest `current_version` this build understands per block type (R3 §2.3); `None` for a
/// type outside the catalogue. `0x06` (SceneTextItem) is not in it: rmscene has only a stub for
/// it (R3 §2.3).
pub(crate) fn catalogue_cur(kind: u8) -> Option<u8> {
    match kind {
        0x00 | 0x01 | 0x03 | 0x04 | 0x07 | 0x08 | 0x09 | 0x0a | 0x0d => Some(1),
        0x02 | 0x05 | 0x0f => Some(2),
        0x0e => Some(3),
        _ => None,
    }
}

impl Block {
    fn new(header: BlockHeader, raw: Bytes, payload_offset: usize) -> Result<Block, FormatError> {
        let max = Cell::new(0u64);
        let view = crate::rm::blocks::parse_view(header, &raw, payload_offset, &max)?;
        Ok(Block {
            header,
            raw,
            view,
            max_counter: max.get(),
        })
    }

    /// The block header.
    pub fn header(&self) -> BlockHeader {
        self.header
    }

    /// The payload exactly as read.
    pub fn raw(&self) -> &[u8] {
        &self.raw
    }

    /// The typed view (R3 §2.4):
    /// - `Some(BlockView::Unknown)` for a type outside the catalogue;
    /// - `Some(typed)` for a catalogued type that parses;
    /// - `None` for a catalogued type that does not parse and is marked newer than the catalogue
    ///   (current or minimum version above it; the page is read-only), or for an image block
    ///   (`0x0E`/`0x0F`, layout unverified) that does not parse.
    ///
    /// A catalogued type that is not newer and does not parse makes `RmFile::parse` fail
    /// (spec §13.1 "Malformed file").
    pub fn view(&self) -> Option<&BlockView> {
        self.view.as_ref()
    }

    /// Highest CRDT counter in this block.
    pub(crate) fn max_counter(&self) -> u64 {
        self.max_counter
    }
}

impl RmFile {
    /// Parses a `.rm` v6 file. Unknown block types and unknown fields are kept verbatim.
    pub fn parse(bytes: &[u8]) -> Result<RmFile, FormatError> {
        if too_large(bytes.len()) {
            return Err(FormatError::TooLarge);
        }
        let header = bytes.first_chunk::<43>().ok_or(FormatError::BadHeader)?;
        if header != HEADER {
            return Err(FormatError::BadHeader);
        }
        let all = Bytes::copy_from_slice(bytes);
        let mut blocks = Vec::new();
        let mut pos = 43usize;
        while pos < all.len() {
            let truncated = FormatError::Truncated { at: all.len() };
            let head = all.get(pos..pos + 8).ok_or(truncated.clone())?;
            let head = <[u8; 8]>::try_from(head).map_err(|_| truncated.clone())?;
            let [l0, l1, l2, l3, reserved, min_version, cur_version, kind] = head;
            if reserved != 0 {
                return Err(FormatError::BadHeader);
            }
            let len = u32::from_le_bytes([l0, l1, l2, l3]);
            let start = pos + 8;
            let end = start
                .checked_add(len as usize)
                .filter(|end| *end <= all.len())
                .ok_or(truncated)?;
            let header = BlockHeader {
                len,
                min_version,
                cur_version,
                kind,
            };
            if blocks.len() >= MAX_RM_BLOCKS {
                return Err(FormatError::TooLarge);
            }
            blocks.push(Block::new(header, all.slice(start..end), start)?);
            pos = end;
        }
        Ok(RmFile {
            header: *header,
            blocks,
        })
    }

    /// The file's bytes. For a parsed file this equals the input exactly.
    pub fn encode(&self) -> Vec<u8> {
        let payload: usize = self.blocks.iter().map(|b| b.raw.len() + 8).sum();
        let mut out = Vec::with_capacity(43 + payload);
        out.extend_from_slice(&self.header);
        for block in &self.blocks {
            out.extend_from_slice(&block.header.len.to_le_bytes());
            out.extend_from_slice(&[
                0,
                block.header.min_version,
                block.header.cur_version,
                block.header.kind,
            ]);
            out.extend_from_slice(&block.raw);
        }
        out
    }

    /// The blocks in file order.
    pub fn blocks(&self) -> &[Block] {
        &self.blocks
    }

    /// True if any block has a type outside the catalogue, or a current or minimum version above
    /// it (spec §7.3: such a page is read-only, VIEW-12). A minimum version above the catalogue
    /// means the writer says this build cannot read the block, so it errs on the read-only side.
    pub fn is_newer_than_catalogue(&self) -> bool {
        self.blocks
            .iter()
            .any(|b| b.header.is_newer_than_catalogue())
    }

    /// The file's Lamport clock (spec §7.2 W7): the highest counter of every CrdtId in every
    /// field, with text runs and deleted runs counted to their last id and the anchor
    /// sentinels excluded. A new id is `(me, clock + 1)`, minted with `checked_add`: a clock of
    /// `u64::MAX` (reachable from opaque bytes) means no id can be minted and the edit is refused.
    pub fn clock(&self) -> u64 {
        self.blocks
            .iter()
            .map(|b| b.max_counter().max(crate::rm::scene::unread_run_end(b)))
            .max()
            .unwrap_or(0)
    }

    /// The page's scene: layers and groups in CRDT z-order, and typed text (R3 §2.5, §2.8).
    pub fn scene(&self) -> Result<SceneView<'_>, FormatError> {
        SceneView::build(self)
    }

    /// The index of `author` in this file's author table (R3 §2.4), if registered with an index
    /// that fits a `CrdtId` (1..=255). Index 0 is the implicit initial author, never a
    /// registration, so an entry claiming it is ignored.
    pub fn author_index(&self, author: uuid::Uuid) -> Option<u8> {
        self.blocks.iter().find_map(|b| match b.view() {
            Some(BlockView::AuthorIds(table)) => table
                .authors
                .iter()
                .find(|(_, uuid)| *uuid == author)
                .and_then(|(index, _)| u8::try_from(*index).ok())
                .filter(|index| *index >= 1),
            _ => None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::FormatError;
    use crate::rm::testutil::{
        any_damage, file, image_info_payload, line_payload, migration_payload, page_info_payload,
        tree_node_payload,
    };

    #[test]
    fn the_header_is_43_bytes_ending_in_ten_spaces() {
        assert_eq!(HEADER.len(), 43);
        assert_eq!(&HEADER[..33], b"reMarkable .lines file, version=6");
        assert!(HEADER[33..].iter().all(|b| *b == b' '));
    }

    #[test]
    fn a_header_only_file_has_no_blocks_and_round_trips() {
        let bytes = file(&[]);
        let f = RmFile::parse(&bytes).unwrap();
        assert!(f.blocks().is_empty());
        assert_eq!(f.encode(), bytes);
        assert!(!f.is_newer_than_catalogue());
    }

    #[test]
    fn a_wrong_or_short_header_is_rejected() {
        assert_eq!(RmFile::parse(b"").err(), Some(FormatError::BadHeader));
        assert_eq!(
            RmFile::parse(&HEADER[..42]).err(),
            Some(FormatError::BadHeader)
        );
        let mut v5 = HEADER.to_vec();
        v5[32] = b'5';
        assert_eq!(RmFile::parse(&v5).err(), Some(FormatError::BadHeader));
        let mut nine_spaces = HEADER.to_vec();
        nine_spaces[42] = b'\n';
        assert_eq!(
            RmFile::parse(&nine_spaces).err(),
            Some(FormatError::BadHeader)
        );
    }

    #[test]
    fn blocks_keep_their_header_and_raw_payload_byte_for_byte() {
        // Unknown type 0x7e with bytes that are not valid tags, a zero-length block (of an
        // unknown type: a catalogued one has required fields), and a line block with the pre-3.2
        // min version (1,2) that rmscene would normalise to (2,2) (R3 §3.2).
        let line = line_payload(2);
        let bytes = file(&[
            (3, 9, 0x7e, &[0x12, 0xff, 0x00]),
            (1, 1, 0x7f, &[]),
            (1, 2, 0x05, &line),
        ]);
        let f = RmFile::parse(&bytes).unwrap();
        assert_eq!(f.blocks().len(), 3);
        let b0 = &f.blocks()[0];
        assert_eq!(
            b0.header(),
            BlockHeader {
                len: 3,
                min_version: 3,
                cur_version: 9,
                kind: 0x7e
            }
        );
        assert_eq!(b0.raw(), &[0x12, 0xff, 0x00]);
        assert_eq!(f.blocks()[1].header().len, 0);
        assert_eq!(
            f.blocks()[2].header(),
            BlockHeader {
                len: line.len() as u32,
                min_version: 1,
                cur_version: 2,
                kind: 0x05
            }
        );
        assert_eq!(f.blocks()[2].raw(), line.as_slice());
        assert_eq!(f.encode(), bytes);
    }

    #[test]
    fn a_block_running_past_the_end_is_truncated() {
        let mut bytes = file(&[(1, 1, 0x00, &migration_payload())]);
        bytes.pop();
        assert_eq!(
            RmFile::parse(&bytes).err(),
            Some(FormatError::Truncated { at: bytes.len() })
        );
        // Fewer than eight bytes of block header.
        let mut bytes = file(&[]);
        bytes.extend_from_slice(&[0, 0, 0, 0, 0]);
        assert_eq!(
            RmFile::parse(&bytes).err(),
            Some(FormatError::Truncated { at: bytes.len() })
        );
    }

    #[test]
    fn a_nonzero_reserved_byte_is_a_bad_header() {
        let mut bytes = file(&[(1, 1, 0x00, &migration_payload())]);
        bytes[43 + 4] = 1;
        assert_eq!(RmFile::parse(&bytes).err(), Some(FormatError::BadHeader));
    }

    #[test]
    fn the_catalogue_matches_r3_section_2_3() {
        let table: [(u8, u8); 13] = [
            (0x00, 1),
            (0x01, 1),
            (0x02, 2),
            (0x03, 1),
            (0x04, 1),
            (0x05, 2),
            (0x07, 1),
            (0x08, 1),
            (0x09, 1),
            (0x0a, 1),
            (0x0d, 1),
            (0x0e, 3),
            (0x0f, 2),
        ];
        for (kind, cur) in table {
            assert_eq!(catalogue_cur(kind), Some(cur), "{kind:#x}");
        }
        for unknown in [0x06u8, 0x0b, 0x0c, 0x10, 0x7e, 0xff] {
            assert_eq!(catalogue_cur(unknown), None, "{unknown:#x}");
        }
    }

    #[test]
    fn newer_means_an_unknown_type_or_a_version_above_the_catalogue() {
        let known = file(&[
            (1, 1, 0x00, &migration_payload()),
            (1, 2, 0x02, &tree_node_payload()),
            (2, 2, 0x05, &line_payload(2)),
            (3, 3, 0x0e, &image_info_payload()),
        ]);
        let f = RmFile::parse(&known).unwrap();
        assert!(!f.is_newer_than_catalogue());
        assert!(
            f.blocks().iter().all(|b| b.view().is_some()),
            "every block reads as its layout"
        );
        // Older versions of a known type are not "newer".
        let old = file(&[
            (1, 1, 0x05, &line_payload(1)),
            (0, 1, 0x0a, &page_info_payload()),
        ]);
        let f = RmFile::parse(&old).unwrap();
        assert!(!f.is_newer_than_catalogue());
        assert!(f.blocks().iter().all(|b| b.view().is_some()));
        let unknown_type = file(&[(1, 1, 0x7e, &[])]);
        assert!(
            RmFile::parse(&unknown_type)
                .unwrap()
                .is_newer_than_catalogue()
        );
        let newer_version = file(&[(2, 3, 0x05, &[])]);
        let f = RmFile::parse(&newer_version).unwrap();
        assert!(f.is_newer_than_catalogue());
        assert!(f.blocks()[0].view().is_none());
    }

    #[test]
    fn a_minimum_version_above_the_catalogue_is_newer() {
        // The current version is one this build reads, but the writer says readers below
        // version 3 cannot read the block: treat the page as newer (read-only). Its opaque
        // payload has no view rather than failing the file.
        let f = RmFile::parse(&file(&[(3, 2, 0x05, &[])])).unwrap();
        assert!(f.is_newer_than_catalogue());
        assert!(f.blocks()[0].view().is_none());
    }

    #[test]
    fn the_size_limit_is_two_gib_inclusive() {
        assert!(!too_large(0));
        assert!(!too_large(MAX_RM_BYTES));
        assert!(too_large(MAX_RM_BYTES + 1));
        assert!(too_large(usize::MAX));
    }

    #[test]
    #[cfg_attr(miri, ignore = "parses 2^20 blocks twice, slow under miri")]
    fn more_blocks_than_the_limit_is_too_large() {
        // Empty blocks are the cheapest way to make many blocks: eight bytes each.
        let empty = [0u8, 0, 0, 0, 0, 1, 1, 0x7e];
        let mut bytes = HEADER.to_vec();
        bytes.extend_from_slice(&empty.repeat(MAX_RM_BLOCKS));
        assert_eq!(
            RmFile::parse(&bytes).map(|f| f.blocks().len()),
            Ok(MAX_RM_BLOCKS)
        );
        bytes.extend_from_slice(&empty);
        assert_eq!(RmFile::parse(&bytes).err(), Some(FormatError::TooLarge));
    }

    #[test]
    fn an_empty_catalogued_block_is_malformed() {
        // An empty MigrationInfo at a catalogued version lacks its required fields.
        assert!(RmFile::parse(&file(&[(1, 1, 0x00, &[])])).is_err());
    }

    /// `size_of::<Block>()` when typed views landed (A3): the view is held inline (216 bytes)
    /// beside the header, the payload handle and the clock. Boxing it was rejected (it still
    /// costs the view's size per typed block, plus an allocation per stroke on the hot path).
    const BLOCK_BYTES: usize = 264;

    #[test]
    fn the_block_table_stays_bounded_with_views_inline() {
        // The block-count limit bounds the table at MAX_RM_BLOCKS × size_of::<Block>(), reached
        // by a file of empty blocks (eight bytes each): 264 B × 2^20 = 264 MiB. A Block that
        // grows past BLOCK_BYTES fails here, so the bound is revisited, not drifted past.
        let table = MAX_RM_BLOCKS * std::mem::size_of::<Block>();
        assert!(
            std::mem::size_of::<Block>() <= BLOCK_BYTES,
            "Block grew to {} bytes",
            std::mem::size_of::<Block>()
        );
        println!(
            "size_of::<Block>() = {} bytes, size_of::<BlockView>() = {} bytes, block table at the limit = {} MiB; \
             per list entry: TextItem {} bytes, Point {} bytes",
            std::mem::size_of::<Block>(),
            std::mem::size_of::<BlockView>(),
            table >> 20,
            std::mem::size_of::<crate::rm::blocks::TextItem>(),
            std::mem::size_of::<crate::rm::blocks::Point>(),
        );
    }

    /// Up to 16 blocks of any header bytes (reserved byte 0) and payloads of up to 64 bytes.
    fn any_blocks() -> impl proptest::strategy::Strategy<Value = Vec<(u8, u8, u8, Vec<u8>)>> {
        use proptest::prelude::*;
        proptest::collection::vec(
            (
                any::<u8>(),
                any::<u8>(),
                any::<u8>(),
                proptest::collection::vec(any::<u8>(), 0..64),
            ),
            0..16,
        )
    }

    proptest::proptest! {
        #![proptest_config(crate::rm::testutil::proptest_config(16))]
        #[test]
        fn every_well_framed_file_round_trips_byte_for_byte(blocks in any_blocks()) {
            // Random bytes are not the layout of a catalogued block at a version this build
            // reads (such a block is malformed, tested in rm::blocks): move those to an unknown
            // type, and keep unknown types and catalogued types marked newer.
            let blocks: Vec<(u8, u8, u8, Vec<u8>)> = blocks
                .into_iter()
                .map(|(min, cur, kind, payload)| {
                    let header = BlockHeader { len: 0, min_version: min, cur_version: cur, kind };
                    let kind = if header.is_newer_than_catalogue() { kind } else { kind | 0x40 };
                    (min, cur, kind, payload)
                })
                .collect();
            let framed: Vec<(u8, u8, u8, &[u8])> =
                blocks.iter().map(|(min, cur, kind, p)| (*min, *cur, *kind, p.as_slice())).collect();
            let bytes = file(&framed);
            let f = RmFile::parse(&bytes).unwrap();
            proptest::prop_assert_eq!(f.blocks().len(), blocks.len());
            for (block, (min, cur, kind, payload)) in f.blocks().iter().zip(&blocks) {
                let header = BlockHeader {
                    len: payload.len() as u32,
                    min_version: *min,
                    cur_version: *cur,
                    kind: *kind,
                };
                proptest::prop_assert_eq!(block.header(), header);
                proptest::prop_assert_eq!(block.raw(), payload.as_slice());
            }
            proptest::prop_assert_eq!(f.encode(), bytes);
        }
    }

    /// Damaged files never panic, and every one that still parses re-encodes to exactly its
    /// input. A deterministic runner counts the outcomes, so the test also proves that damaged
    /// bytes really do get past the framing into the block scan and the round-trip check.
    #[test]
    fn damaged_files_never_panic_and_round_trip_whenever_they_parse() {
        use proptest::test_runner::{Config, RngAlgorithm, TestRng, TestRunner};
        // Fewer cases under miri, which interprets each one; the thresholds below scale.
        const CASES: u32 = if cfg!(miri) { 64 } else { 1024 };
        let config = Config {
            cases: CASES,
            failure_persistence: None,
            ..Config::default()
        };
        let mut runner =
            TestRunner::new_with_rng(config, TestRng::deterministic_rng(RngAlgorithm::ChaCha));
        let (parsed_damaged, parsed_same, rejected) =
            (Cell::new(0u32), Cell::new(0u32), Cell::new(0u32));
        runner
            .run(&(any_blocks(), any_damage()), |(blocks, damage)| {
                let framed: Vec<(u8, u8, u8, &[u8])> = blocks
                    .iter()
                    .map(|(min, cur, kind, p)| (*min, *cur, *kind, p.as_slice()))
                    .collect();
                let original = file(&framed);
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
            "{CASES} damaged files: {damaged} parsed although changed, {same} unchanged, {rejected} rejected"
        );
        assert!(damaged >= CASES / 8, "changed files that parsed: {damaged}");
        assert!(rejected >= CASES / 8, "rejected files: {rejected}");
    }
}
