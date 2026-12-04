// SPDX-License-Identifier: AGPL-3.0-or-later
//! Tagged primitives of the `.rm` v6 stream (R3 §2.1, from rmscene `tagged_block_common.py`).
//!
//! | Primitive | Encoding |
//! |---|---|
//! | varuint | LEB128, 7 bits per byte, low first |
//! | tag | varuint `x`: `index = x >> 4`, `type = x & 0xF` |
//! | tag types | `0xF` CrdtId, `0x1` 1 byte, `0x4` 4 bytes, `0x8` 8 bytes, `0xC` sub-block (u32 LE length, bytes) |
//! | CrdtId | u8 author + varuint counter |
//! | integers, floats | little-endian |
//!
//! A [`Reader`] over a sub-block holds only that sub-block's bytes, so no read can pass its end
//! (rmscene PR #60). Every CrdtId read raises the shared clock cell (spec §7.2 W7).

use crate::crdt::CrdtId;
use crate::ids::FormatError;
use std::cell::Cell;

/// The low four bits of a tag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TagType {
    /// `0xF`: a CrdtId.
    Id,
    /// `0x1`: one byte.
    Byte1,
    /// `0x4`: four bytes (u32 or f32).
    Byte4,
    /// `0x8`: eight bytes (f64).
    Byte8,
    /// `0xC`: a length-prefixed sub-block.
    Sub,
}

impl TagType {
    fn from_bits(bits: u64) -> Option<TagType> {
        match bits {
            0xF => Some(TagType::Id),
            0x1 => Some(TagType::Byte1),
            0x4 => Some(TagType::Byte4),
            0x8 => Some(TagType::Byte8),
            0xC => Some(TagType::Sub),
            _ => None,
        }
    }

    fn bits(self) -> u64 {
        match self {
            TagType::Id => 0xF,
            TagType::Byte1 => 0x1,
            TagType::Byte4 => 0x4,
            TagType::Byte8 => 0x8,
            TagType::Sub => 0xC,
        }
    }
}

/// A bounds-checked cursor over one block payload or sub-block.
pub(crate) struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
    /// File offset of `buf[0]`, so errors name file positions.
    base: usize,
    max: &'a Cell<u64>,
}

impl<'a> Reader<'a> {
    /// A reader over `buf`, whose first byte sits at file offset `base`; `max` collects the clock.
    pub(crate) fn new(buf: &'a [u8], base: usize, max: &'a Cell<u64>) -> Reader<'a> {
        Reader {
            buf,
            pos: 0,
            base,
            max,
        }
    }

    /// File offset of the next unread byte.
    pub(crate) fn offset(&self) -> usize {
        self.base + self.pos
    }

    /// Unread bytes.
    pub(crate) fn remaining(&self) -> usize {
        self.buf.len() - self.pos
    }

    /// True when every byte has been read.
    pub(crate) fn at_end(&self) -> bool {
        self.pos >= self.buf.len()
    }

    /// Raises the clock to at least `counter` (text runs and deleted runs consume ids implicitly).
    pub(crate) fn bump(&self, counter: u64) {
        if counter > self.max.get() {
            self.max.set(counter);
        }
    }

    fn truncated(&self) -> FormatError {
        FormatError::Truncated {
            at: self.base + self.buf.len(),
        }
    }

    /// The next `n` bytes.
    pub(crate) fn take(&mut self, n: usize) -> Result<&'a [u8], FormatError> {
        let end = self.pos.checked_add(n).ok_or_else(|| self.truncated())?;
        let bytes = self
            .buf
            .get(self.pos..end)
            .ok_or_else(|| self.truncated())?;
        self.pos = end;
        Ok(bytes)
    }

    /// Every unread byte.
    pub(crate) fn rest(&mut self) -> &'a [u8] {
        let bytes = self.buf.get(self.pos..).unwrap_or_default();
        self.pos = self.buf.len();
        bytes
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], FormatError> {
        let bytes = self.take(N)?;
        <[u8; N]>::try_from(bytes).map_err(|_| self.truncated())
    }

    /// One byte.
    pub(crate) fn u8(&mut self) -> Result<u8, FormatError> {
        self.array::<1>().map(|[b]| b)
    }

    /// Little-endian u16.
    pub(crate) fn u16(&mut self) -> Result<u16, FormatError> {
        self.array().map(u16::from_le_bytes)
    }

    /// Little-endian u32.
    pub(crate) fn u32(&mut self) -> Result<u32, FormatError> {
        self.array().map(u32::from_le_bytes)
    }

    /// Little-endian f32.
    pub(crate) fn f32(&mut self) -> Result<f32, FormatError> {
        self.array().map(f32::from_le_bytes)
    }

    /// Little-endian f64.
    pub(crate) fn f64(&mut self) -> Result<f64, FormatError> {
        self.array().map(f64::from_le_bytes)
    }

    /// LEB128 unsigned integer: at most ten bytes, and the tenth may only carry bit 63.
    pub(crate) fn varuint(&mut self) -> Result<u64, FormatError> {
        let mut value = 0u64;
        for i in 0..10u32 {
            let at = self.offset();
            let byte = self.u8()?;
            let bits = u64::from(byte & 0x7f);
            if i == 9 && bits > 1 {
                return Err(FormatError::BadTag { at });
            }
            value |= bits << (7 * i);
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
        Err(FormatError::BadTag {
            at: self.offset() - 1,
        })
    }

    /// An untagged CrdtId. Raises the clock unless it is an anchor sentinel.
    pub(crate) fn crdt_id(&mut self) -> Result<CrdtId, FormatError> {
        let author = self.u8()?;
        let counter = self.varuint()?;
        let id = CrdtId { author, counter };
        if !id.is_sentinel() {
            self.bump(counter);
        }
        Ok(id)
    }

    /// The next tag: `(index, type)`.
    pub(crate) fn tag(&mut self) -> Result<(u64, TagType), FormatError> {
        let at = self.offset();
        let x = self.varuint()?;
        let ty = TagType::from_bits(x & 0xF).ok_or(FormatError::BadTag { at })?;
        Ok((x >> 4, ty))
    }

    /// The next tag without consuming it; `None` at the end or if it is not a valid tag.
    pub(crate) fn peek_tag(&self) -> Option<(u64, TagType)> {
        let mut probe = Reader {
            buf: self.buf,
            pos: self.pos,
            base: self.base,
            max: self.max,
        };
        probe.tag().ok()
    }

    /// True if the next field has this index and type. Never looks past this reader's bytes.
    pub(crate) fn has(&self, index: u64, ty: TagType) -> bool {
        self.peek_tag() == Some((index, ty))
    }

    fn expect(&mut self, index: u64, ty: TagType) -> Result<(), FormatError> {
        let at = self.offset();
        if self.tag()? == (index, ty) {
            Ok(())
        } else {
            Err(FormatError::BadTag { at })
        }
    }

    /// Field `index` as a CrdtId.
    pub(crate) fn id(&mut self, index: u64) -> Result<CrdtId, FormatError> {
        self.expect(index, TagType::Id)?;
        self.crdt_id()
    }

    /// Field `index` as one byte.
    pub(crate) fn byte(&mut self, index: u64) -> Result<u8, FormatError> {
        self.expect(index, TagType::Byte1)?;
        self.u8()
    }

    /// Field `index` as a u32.
    pub(crate) fn u32f(&mut self, index: u64) -> Result<u32, FormatError> {
        self.expect(index, TagType::Byte4)?;
        self.u32()
    }

    /// Field `index` as an f32.
    pub(crate) fn f32f(&mut self, index: u64) -> Result<f32, FormatError> {
        self.expect(index, TagType::Byte4)?;
        self.f32()
    }

    /// Field `index` as an f64.
    pub(crate) fn f64f(&mut self, index: u64) -> Result<f64, FormatError> {
        self.expect(index, TagType::Byte8)?;
        self.f64()
    }

    /// Field `index` as a sub-block: a reader over exactly its bytes.
    pub(crate) fn sub(&mut self, index: u64) -> Result<Reader<'a>, FormatError> {
        self.expect(index, TagType::Sub)?;
        self.sub_body()
    }

    fn sub_body(&mut self) -> Result<Reader<'a>, FormatError> {
        let len = self.u32()? as usize;
        let base = self.offset();
        let buf = self.take(len)?;
        Ok(Reader {
            buf,
            pos: 0,
            base,
            max: self.max,
        })
    }

    /// Steps over one field of any type. CrdtIds are read (they feed the clock). A sub-block that
    /// starts with tag `1/Id` is taken to be a register `{1: timestamp, 2: value}` and its
    /// timestamp is read too; reading too many ids can only raise the clock, which is the safe
    /// direction (a new id must be above everything in the file).
    pub(crate) fn skip_field(&mut self) -> Result<(), FormatError> {
        let (_, ty) = self.tag()?;
        match ty {
            TagType::Id => {
                self.crdt_id()?;
            }
            TagType::Byte1 => {
                self.take(1)?;
            }
            TagType::Byte4 => {
                self.take(4)?;
            }
            TagType::Byte8 => {
                self.take(8)?;
            }
            TagType::Sub => {
                let mut sub = self.sub_body()?;
                if sub.has(1, TagType::Id) {
                    let _ = sub.id(1);
                }
            }
        }
        Ok(())
    }
}

/// Builds block payloads (fixtures only in M1).
///
/// A value that does not fit its encoding (a tag index above 2^60 - 1, a sub-block longer than
/// `u32::MAX` bytes) sets a sticky overflow flag instead of writing a wrong number silently;
/// [`Writer::finish`] reports it as [`FormatError::TooLarge`]. Encoders return `finish()`.
pub(crate) struct Writer {
    out: Vec<u8>,
    /// Set by any value that did not fit; never cleared.
    overflow: bool,
}

impl Writer {
    /// An empty writer.
    pub(crate) fn new() -> Writer {
        Writer {
            out: Vec::new(),
            overflow: false,
        }
    }

    /// The bytes written, ignoring the overflow flag. Only for callers whose values are small by
    /// construction (tests, fixtures); an encoder uses [`Writer::finish`]. It does not exist in
    /// a build without tests or fixtures, so product code cannot skip the check.
    #[cfg(any(test, feature = "fixtures"))]
    pub(crate) fn into_bytes(self) -> Vec<u8> {
        self.out
    }

    /// The bytes written, or `TooLarge` if any value did not fit its encoding.
    pub(crate) fn finish(self) -> Result<Vec<u8>, FormatError> {
        if self.overflow {
            Err(FormatError::TooLarge)
        } else {
            Ok(self.out)
        }
    }

    /// `len` as a sub-block's u32 length; a longer sub-block sets the overflow flag.
    fn sub_len(&mut self, len: usize) -> u32 {
        u32::try_from(len).unwrap_or_else(|_| {
            self.overflow = true;
            u32::MAX
        })
    }

    /// Raw bytes.
    pub(crate) fn raw(&mut self, bytes: &[u8]) {
        self.out.extend_from_slice(bytes);
    }

    /// One byte.
    pub(crate) fn u8(&mut self, v: u8) {
        self.out.push(v);
    }

    /// Little-endian u16.
    pub(crate) fn u16(&mut self, v: u16) {
        self.raw(&v.to_le_bytes());
    }

    /// Little-endian u32.
    pub(crate) fn u32(&mut self, v: u32) {
        self.raw(&v.to_le_bytes());
    }

    /// Little-endian f32.
    pub(crate) fn f32(&mut self, v: f32) {
        self.raw(&v.to_le_bytes());
    }

    /// Little-endian f64.
    pub(crate) fn f64(&mut self, v: f64) {
        self.raw(&v.to_le_bytes());
    }

    /// LEB128 unsigned integer.
    pub(crate) fn varuint(&mut self, mut v: u64) {
        loop {
            let byte = (v & 0x7f) as u8;
            v >>= 7;
            if v == 0 {
                self.out.push(byte);
                return;
            }
            self.out.push(byte | 0x80);
        }
    }

    /// An untagged CrdtId.
    pub(crate) fn crdt_id(&mut self, id: CrdtId) {
        self.u8(id.author);
        self.varuint(id.counter);
    }

    /// A tag. An index above 2^60 - 1 does not fit beside the type bits and sets the overflow flag.
    pub(crate) fn tag(&mut self, index: u64, ty: TagType) {
        if index > u64::MAX >> 4 {
            self.overflow = true;
        }
        self.varuint((index << 4) | ty.bits());
    }

    /// Field `index` holding a CrdtId.
    pub(crate) fn id(&mut self, index: u64, id: CrdtId) {
        self.tag(index, TagType::Id);
        self.crdt_id(id);
    }

    /// Field `index` holding one byte.
    pub(crate) fn byte(&mut self, index: u64, v: u8) {
        self.tag(index, TagType::Byte1);
        self.u8(v);
    }

    /// Field `index` holding a u32.
    pub(crate) fn u32f(&mut self, index: u64, v: u32) {
        self.tag(index, TagType::Byte4);
        self.u32(v);
    }

    /// Field `index` holding an f32.
    pub(crate) fn f32f(&mut self, index: u64, v: f32) {
        self.tag(index, TagType::Byte4);
        self.f32(v);
    }

    /// Field `index` holding an f64.
    pub(crate) fn f64f(&mut self, index: u64, v: f64) {
        self.tag(index, TagType::Byte8);
        self.f64(v);
    }

    /// Field `index` holding a sub-block whose body `body` writes; the length is filled in after.
    pub(crate) fn sub(&mut self, index: u64, body: impl FnOnce(&mut Writer)) {
        self.tag(index, TagType::Sub);
        let len_at = self.out.len();
        self.u32(0);
        let start = self.out.len();
        body(self);
        let len = self.sub_len(self.out.len() - start);
        if let Some(slot) = self.out.get_mut(len_at..start) {
            slot.copy_from_slice(&len.to_le_bytes());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crdt::CrdtId;
    use crate::ids::FormatError;
    use std::cell::Cell;

    fn reader<'a>(buf: &'a [u8], max: &'a Cell<u64>) -> Reader<'a> {
        Reader::new(buf, 100, max)
    }

    #[test]
    fn varuint_vectors() {
        // LEB128, low 7 bits first (R3 §2.1).
        let cases: [(u64, &[u8]); 6] = [
            (0, &[0x00]),
            (127, &[0x7f]),
            (128, &[0x80, 0x01]),
            (388, &[0x84, 0x03]),
            (
                0xFFFF_FFFF_FFFE,
                &[0xfe, 0xff, 0xff, 0xff, 0xff, 0xff, 0x3f],
            ),
            (
                u64::MAX,
                &[0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x01],
            ),
        ];
        for (value, bytes) in cases {
            let max = Cell::new(0);
            let mut r = reader(bytes, &max);
            assert_eq!(r.varuint().unwrap(), value, "{value}");
            assert!(r.at_end());
            let mut w = Writer::new();
            w.varuint(value);
            assert_eq!(w.into_bytes(), bytes, "{value}");
        }
    }

    #[test]
    fn varuint_longer_than_ten_bytes_or_overflowing_is_rejected() {
        let max = Cell::new(0);
        let eleven = [0x80u8; 11];
        assert_eq!(
            reader(&eleven, &max).varuint(),
            Err(FormatError::BadTag { at: 109 })
        );
        let overflow = [0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x02];
        assert_eq!(
            reader(&overflow, &max).varuint(),
            Err(FormatError::BadTag { at: 109 })
        );
        assert_eq!(
            reader(&[0x80], &max).varuint(),
            Err(FormatError::Truncated { at: 101 })
        );
    }

    #[test]
    fn tags_split_into_index_and_type() {
        let max = Cell::new(0);
        assert_eq!(reader(&[0x1f], &max).tag().unwrap(), (1, TagType::Id));
        assert_eq!(reader(&[0x21], &max).tag().unwrap(), (2, TagType::Byte1));
        assert_eq!(reader(&[0x54], &max).tag().unwrap(), (5, TagType::Byte4));
        assert_eq!(reader(&[0x38], &max).tag().unwrap(), (3, TagType::Byte8));
        assert_eq!(reader(&[0x6c], &max).tag().unwrap(), (6, TagType::Sub));
        // Index 10 needs two bytes: (10 << 4) | 4 = 0xA4 -> a4 01.
        assert_eq!(
            reader(&[0xa4, 0x01], &max).tag().unwrap(),
            (10, TagType::Byte4)
        );
        assert_eq!(
            reader(&[0x12], &max).tag(),
            Err(FormatError::BadTag { at: 100 })
        );
    }

    #[test]
    fn crdt_id_is_a_u8_author_and_a_varuint_counter_and_feeds_the_clock() {
        let max = Cell::new(0);
        let mut r = reader(
            &[
                0x01, 0x92, 0x01, 0x00, 0xfe, 0xff, 0xff, 0xff, 0xff, 0xff, 0x3f, 0x02, 0x05,
            ],
            &max,
        );
        assert_eq!(
            r.crdt_id().unwrap(),
            CrdtId {
                author: 1,
                counter: 146
            }
        );
        assert_eq!(max.get(), 146);
        assert_eq!(r.crdt_id().unwrap(), CrdtId::ANCHOR_TOP);
        assert_eq!(max.get(), 146, "sentinels are not clock values");
        assert_eq!(
            r.crdt_id().unwrap(),
            CrdtId {
                author: 2,
                counter: 5
            }
        );
        assert_eq!(max.get(), 146, "the clock is a maximum");
        r.bump(200);
        assert_eq!(max.get(), 200);
    }

    #[test]
    fn typed_fields_check_their_tag() {
        let mut w = Writer::new();
        w.id(
            1,
            CrdtId {
                author: 1,
                counter: 7,
            },
        );
        w.byte(2, 9);
        w.u32f(3, 0xdead_beef);
        w.f32f(4, 1.5);
        w.f64f(5, -2.25);
        let bytes = w.into_bytes();
        let max = Cell::new(0);
        let mut r = reader(&bytes, &max);
        assert_eq!(
            r.id(1).unwrap(),
            CrdtId {
                author: 1,
                counter: 7
            }
        );
        assert_eq!(r.byte(2).unwrap(), 9);
        assert_eq!(r.u32f(3).unwrap(), 0xdead_beef);
        assert_eq!(r.f32f(4).unwrap(), 1.5);
        assert_eq!(r.f64f(5).unwrap(), -2.25);
        assert!(r.at_end());
        // Asking for the wrong index or type is an error at the tag's offset and consumes nothing useful.
        let mut r = reader(&bytes, &max);
        assert_eq!(r.id(2), Err(FormatError::BadTag { at: 100 }));
        let mut r = reader(&bytes, &max);
        assert_eq!(r.byte(1), Err(FormatError::BadTag { at: 100 }));
    }

    #[test]
    fn has_peeks_without_consuming_and_is_false_at_the_end() {
        let mut w = Writer::new();
        w.byte(3, 1);
        let bytes = w.into_bytes();
        let max = Cell::new(0);
        let mut r = reader(&bytes, &max);
        assert!(r.has(3, TagType::Byte1));
        assert!(!r.has(3, TagType::Byte4));
        assert!(!r.has(2, TagType::Byte1));
        assert_eq!(r.byte(3).unwrap(), 1);
        assert!(!r.has(3, TagType::Byte1));
        assert_eq!(r.peek_tag(), None);
    }

    #[test]
    fn a_sub_block_reader_cannot_see_past_its_end() {
        // rmscene PR #60 (R3 §2.1): after the last field of a sub-block, the parent's next bytes
        // may look like an optional field's tag. 0x84 0x01 is "tag 8/Byte4" and also a length.
        let mut w = Writer::new();
        w.sub(6, |s| s.byte(1, 7));
        w.raw(&[0x84, 0x01, 0x00, 0x00, 0xaa, 0xbb]);
        let bytes = w.into_bytes();
        let max = Cell::new(0);
        let mut r = reader(&bytes, &max);
        let mut sub = r.sub(6).unwrap();
        assert_eq!(sub.byte(1).unwrap(), 7);
        assert!(sub.at_end());
        assert!(
            !sub.has(8, TagType::Byte4),
            "the parent's bytes are not visible"
        );
        assert_eq!(sub.u32f(8), Err(FormatError::Truncated { at: 100 + 7 }));
        assert_eq!(r.rest(), &[0x84, 0x01, 0x00, 0x00, 0xaa, 0xbb]);
    }

    #[test]
    fn a_sub_block_longer_than_its_parent_is_truncated() {
        let max = Cell::new(0);
        // tag 1/Sub, length 5, only 2 bytes follow.
        let mut r = reader(&[0x1c, 0x05, 0x00, 0x00, 0x00, 0x01, 0x02], &max);
        assert_eq!(r.sub(1).err(), Some(FormatError::Truncated { at: 107 }));
    }

    #[test]
    fn skip_field_steps_over_every_type_and_counts_ids_and_lww_timestamps() {
        let mut w = Writer::new();
        w.id(
            1,
            CrdtId {
                author: 1,
                counter: 40,
            },
        );
        w.byte(2, 1);
        w.u32f(3, 1);
        w.f64f(4, 1.0);
        w.sub(5, |s| {
            s.id(
                1,
                CrdtId {
                    author: 2,
                    counter: 90,
                },
            ); // LWW shape: the timestamp is counted
            s.raw(&[0xff; 9]); // an opaque value is not parsed
        });
        w.sub(6, |s| s.raw(&[0x00, 0x01])); // not LWW shaped: skipped whole
        let bytes = w.into_bytes();
        let max = Cell::new(0);
        let mut r = reader(&bytes, &max);
        while !r.at_end() {
            r.skip_field().unwrap();
        }
        assert_eq!(max.get(), 90);
    }

    #[test]
    fn writer_sub_blocks_carry_their_length() {
        let mut w = Writer::new();
        w.sub(2, |s| {
            s.u8(0xaa);
            s.sub(1, |t| t.u16(0x0102));
        });
        // tag 2/Sub = 0x2c, len 8; 0xaa; tag 1/Sub = 0x1c, len 2; 02 01
        assert_eq!(
            w.into_bytes(),
            vec![0x2c, 8, 0, 0, 0, 0xaa, 0x1c, 2, 0, 0, 0, 0x02, 0x01]
        );
    }

    #[test]
    fn a_tag_index_that_does_not_fit_makes_the_writer_too_large() {
        // A tag is `index << 4 | type` in a u64, so the index has 60 bits.
        let mut w = Writer::new();
        w.tag(u64::MAX >> 4, TagType::Byte1);
        assert_eq!(
            w.finish(),
            Ok(vec![
                0xf1, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x01
            ])
        );
        let mut w = Writer::new();
        w.sub(1, |s| s.byte((u64::MAX >> 4) + 1, 0));
        w.byte(2, 0); // the flag is sticky: later good fields do not clear it
        assert_eq!(w.finish(), Err(FormatError::TooLarge));
    }

    #[cfg(target_pointer_width = "64")] // a usize above u32::MAX needs a 64-bit target
    #[test]
    fn a_sub_block_longer_than_u32_makes_the_writer_too_large() {
        // Checked without allocating 4 GiB: the length conversion is its own step.
        let mut w = Writer::new();
        assert_eq!(w.sub_len(u32::MAX as usize), u32::MAX);
        assert_eq!(w.finish(), Ok(vec![]));
        let mut w = Writer::new();
        w.sub_len(u32::MAX as usize + 1);
        assert_eq!(w.finish(), Err(FormatError::TooLarge));
    }

    #[test]
    fn fixed_width_reads_are_little_endian_and_bounds_checked() {
        let max = Cell::new(0);
        let mut r = reader(&[0x01, 0x02, 0x03, 0x04, 0x05], &max);
        assert_eq!(r.u16().unwrap(), 0x0201);
        assert_eq!(r.remaining(), 3);
        assert_eq!(r.u32(), Err(FormatError::Truncated { at: 105 }));
        assert_eq!(r.take(3).unwrap(), &[0x03, 0x04, 0x05]);
        assert_eq!(r.u8(), Err(FormatError::Truncated { at: 105 }));
    }

    proptest::proptest! {
        #[test]
        #[cfg_attr(miri, ignore = "proptest's failure file calls getcwd, unsupported by miri")]
        fn every_u64_and_crdt_id_round_trips_through_the_writer(value: u64, author: u8) {
            let id = CrdtId { author, counter: value };
            let mut w = Writer::new();
            w.varuint(value);
            w.crdt_id(id);
            let bytes = w.into_bytes();
            let max = Cell::new(0);
            let mut r = reader(&bytes, &max);
            proptest::prop_assert_eq!(r.varuint().unwrap(), value);
            proptest::prop_assert_eq!(r.crdt_id().unwrap(), id);
            proptest::prop_assert!(r.at_end());
        }

        #[test]
        #[cfg_attr(miri, ignore = "proptest's failure file calls getcwd, unsupported by miri")]
        fn skipping_arbitrary_bytes_never_panics_or_leaves_the_buffer(
            bytes in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..256)
        ) {
            let max = Cell::new(0);
            let mut r = reader(&bytes, &max);
            while !r.at_end() {
                let before = r.offset();
                if r.skip_field().is_err() {
                    break;
                }
                proptest::prop_assert!(r.offset() > before, "every skipped field consumes bytes");
            }
            proptest::prop_assert!(r.offset() <= 100 + bytes.len());
        }
    }
}
