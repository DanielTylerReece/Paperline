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
use crate::rm::wire::Reader;
use bytes::Bytes;
use std::cell::Cell;

/// The file header: 33 characters of text and ten spaces.
pub const HEADER: &[u8; 43] = b"reMarkable .lines file, version=6          ";

/// Largest `.rm` accepted: the 2 GiB blob limit.
pub const MAX_RM_BYTES: usize = 1 << 31;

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

/// One block: its header, its raw payload and, when the type is known, a typed view.
pub struct Block {
    header: BlockHeader,
    raw: Bytes,
    view: Option<BlockView>,
    /// Highest CRDT counter in this block, implicit run ids included (spec §7.2 W7).
    max_counter: u64,
}

/// The highest `current_version` this build understands per block type (R3 §2.3); `None` for a
/// type outside the catalogue. `0x06` (SceneTextItem) was never observed and is not in it.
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
        // Until typed views exist (A3) every block is scanned generically: top-level ids and
        // register timestamps. A payload that is not a tag sequence stops the scan; that is fine
        // because the scan is best effort here and A3 replaces it for every catalogued type.
        let max = Cell::new(0u64);
        let mut reader = Reader::new(&raw, payload_offset, &max);
        while !reader.at_end() {
            if reader.skip_field().is_err() {
                break;
            }
        }
        Ok(Block {
            header,
            raw,
            view: None,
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

    /// The typed view: `Some(BlockView::Unknown)` for a type outside the catalogue, `None` when a
    /// catalogued type could not be read as its known layout (a newer version).
    pub fn view(&self) -> Option<&BlockView> {
        self.view.as_ref()
    }

    /// Highest CRDT counter in this block.
    #[allow(dead_code)] // RmFile::clock (A4) reads it; A4 removes this
    pub(crate) fn max_counter(&self) -> u64 {
        self.max_counter
    }
}

impl RmFile {
    /// Parses a `.rm` v6 file. Unknown block types and unknown fields are kept verbatim.
    pub fn parse(bytes: &[u8]) -> Result<RmFile, FormatError> {
        if bytes.len() > MAX_RM_BYTES {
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

    /// True if any block has a type outside the catalogue or a version above it (spec §7.3:
    /// such a page is read-only, VIEW-12).
    pub fn is_newer_than_catalogue(&self) -> bool {
        self.blocks
            .iter()
            .any(|b| catalogue_cur(b.header.kind).is_none_or(|cur| b.header.cur_version > cur))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::FormatError;

    /// A file made of the header and the given `(min, cur, kind, payload)` blocks.
    pub(crate) fn file(blocks: &[(u8, u8, u8, &[u8])]) -> Vec<u8> {
        let mut out = HEADER.to_vec();
        for (min, cur, kind, payload) in blocks {
            out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            out.extend_from_slice(&[0, *min, *cur, *kind]);
            out.extend_from_slice(payload);
        }
        out
    }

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
        // Unknown type 0x7e with bytes that are not valid tags, a zero-length block, and a line
        // block with the pre-3.2 min version (1,2) that rmscene would normalise to (2,2) (R3 §3.2).
        let bytes = file(&[
            (3, 9, 0x7e, &[0x12, 0xff, 0x00]),
            (1, 1, 0x00, &[]),
            (1, 2, 0x05, &[0x1f, 0x00, 0x01]),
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
                len: 3,
                min_version: 1,
                cur_version: 2,
                kind: 0x05
            }
        );
        assert_eq!(f.encode(), bytes);
    }

    #[test]
    fn a_block_running_past_the_end_is_truncated() {
        let mut bytes = file(&[(1, 1, 0x00, &[1, 2, 3, 4])]);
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
        let mut bytes = file(&[(1, 1, 0x00, &[])]);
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
            (1, 1, 0x00, &[]),
            (1, 2, 0x02, &[]),
            (2, 2, 0x05, &[]),
            (3, 3, 0x0e, &[]),
        ]);
        assert!(!RmFile::parse(&known).unwrap().is_newer_than_catalogue());
        // Older versions of a known type are not "newer".
        let old = file(&[(1, 1, 0x05, &[]), (0, 1, 0x0a, &[])]);
        assert!(!RmFile::parse(&old).unwrap().is_newer_than_catalogue());
        let unknown_type = file(&[(1, 1, 0x7e, &[])]);
        assert!(
            RmFile::parse(&unknown_type)
                .unwrap()
                .is_newer_than_catalogue()
        );
        let newer_version = file(&[(2, 3, 0x05, &[])]);
        assert!(
            RmFile::parse(&newer_version)
                .unwrap()
                .is_newer_than_catalogue()
        );
    }

    #[test]
    fn views_are_absent_until_typed_parsing_exists() {
        let f = RmFile::parse(&file(&[(1, 1, 0x00, &[])])).unwrap();
        assert!(f.blocks()[0].view().is_none());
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
        #[test]
        fn every_well_framed_file_round_trips_byte_for_byte(blocks in any_blocks()) {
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

        #[test]
        fn arbitrary_bytes_after_the_header_never_panic_and_round_trip_when_they_parse(
            tail in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..512)
        ) {
            let mut bytes = HEADER.to_vec();
            bytes.extend_from_slice(&tail);
            if let Ok(f) = RmFile::parse(&bytes) {
                proptest::prop_assert_eq!(f.encode(), bytes);
            }
        }
    }
}
