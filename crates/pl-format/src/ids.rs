// SPDX-License-Identifier: AGPL-3.0-or-later
//! Identifiers shared by every format: content hashes, document and page ids, the document
//! name wrapper that cannot be logged, and the crate's error type.

use sha2::{Digest, Sha256};
use std::fmt;

/// A SHA-256 digest: the name of a blob (R2 §3.4).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Hash(pub [u8; 32]);

impl Hash {
    /// SHA-256 of zero bytes: the name of an empty v3 index (R2 §3.4).
    pub const EMPTY_SHA256: Hash = Hash([
        0xe3, 0xb0, 0xc4, 0x42, 0x98, 0xfc, 0x1c, 0x14, 0x9a, 0xfb, 0xf4, 0xc8, 0x99, 0x6f, 0xb9,
        0x24, 0x27, 0xae, 0x41, 0xe4, 0x64, 0x9b, 0x93, 0x4c, 0xa4, 0x95, 0x99, 0x1b, 0x78, 0x52,
        0xb8, 0x55,
    ]);

    /// SHA-256 of `bytes`.
    pub fn of(bytes: &[u8]) -> Hash {
        let digest = Sha256::digest(bytes);
        let mut out = [0u8; 32];
        out.copy_from_slice(digest.as_slice());
        Hash(out)
    }

    /// Parses exactly 64 lowercase hex characters.
    pub fn from_hex(s: &str) -> Result<Hash, FormatError> {
        if s.len() != 64
            || !s
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(FormatError::BadHash);
        }
        let mut out = [0u8; 32];
        hex::decode_to_slice(s, &mut out).map_err(|_| FormatError::BadHash)?;
        Ok(Hash(out))
    }

    /// 64 lowercase hex characters.
    pub fn to_hex(&self) -> String {
        hex::encode(self.0)
    }
}

impl fmt::Debug for Hash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hex())
    }
}

/// A document (or folder, or template) id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DocId(pub uuid::Uuid);

/// A page id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PageId(pub uuid::Uuid);

/// A user-visible name. It has no `Debug` or `Display`, so it cannot reach a log (spec §13.3).
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DocName(String);

impl DocName {
    /// Wraps a name. The type parameter is named (not `impl Into<String>`) so a benchmark case
    /// can name an instance, `DocName::new::<String>`.
    pub fn new<S: Into<String>>(name: S) -> DocName {
        DocName(name.into())
    }

    /// The name, for display in the UI only.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Why a file could not be read. Messages carry positions and fixed words, never file content.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FormatError {
    /// The input ended inside a structure.
    #[error("truncated at byte {at}")]
    Truncated {
        /// Offset of the first missing byte.
        at: usize,
    },
    /// The `.rm` file header or a block header is not the v6 one.
    #[error("bad header")]
    BadHeader,
    /// A tag, varuint or field has an impossible value.
    #[error("bad tag at byte {at}")]
    BadTag {
        /// Offset of the offending byte.
        at: usize,
    },
    /// An index line is not five well-formed fields (1-based line number).
    #[error("bad index line {line}")]
    BadIndexLine {
        /// 1-based line number.
        line: usize,
    },
    /// A hash is not 64 lowercase hex characters, or bytes do not match their claimed name (`Index::parse_verified`).
    #[error("bad hash")]
    BadHash,
    /// A schema 4 index summary disagrees with its entries.
    #[error("index count mismatch")]
    CountMismatch,
    /// The input exceeds a size limit.
    #[error("too large")]
    TooLarge,
    /// JSON that does not parse or has the wrong top-level type.
    #[error("bad JSON")]
    Json,
    /// A zip container that cannot be read or written.
    #[error("bad zip")]
    Zip,
    /// A Methods template that cannot be evaluated; the text is an evaluator message.
    #[error("template: {0}")]
    Template(String),
    /// A structure this version does not handle.
    #[error("unsupported: {0}")]
    Unsupported(&'static str),
}

#[cfg(test)]
mod tests {
    use super::*;

    const EMPTY: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

    #[test]
    fn hash_of_empty_input_is_the_sha256_of_nothing() {
        assert_eq!(Hash::of(b""), Hash::EMPTY_SHA256);
        assert_eq!(Hash::EMPTY_SHA256.to_hex(), EMPTY);
    }

    #[test]
    fn hash_of_the_r2_content_vector() {
        // R2 §3.4: .content bytes `{}`.
        assert_eq!(
            Hash::of(b"{}").to_hex(),
            "44136fa355b3678a1146ad16f7e8649e94fb4fc21fe77e8310c060f61caaff8a"
        );
    }

    #[test]
    fn hex_round_trips_and_debug_prints_hex() {
        let h = Hash::from_hex(EMPTY).unwrap();
        assert_eq!(h, Hash::EMPTY_SHA256);
        assert_eq!(format!("{h:?}"), EMPTY);
    }

    #[test]
    fn from_hex_rejects_everything_but_64_lowercase_hex() {
        for bad in [
            "",
            "e3b0",
            &EMPTY[..63],
            &format!("{EMPTY}0"),
            &EMPTY.to_uppercase(),
            &EMPTY.replace('e', "g"),
        ] {
            assert_eq!(Hash::from_hex(bad), Err(FormatError::BadHash), "{bad}");
        }
    }

    #[test]
    fn doc_name_keeps_its_text_and_orders_by_it() {
        let a = DocName::new("Alpha");
        let b = DocName::new(String::from("Beta"));
        assert_eq!(a.as_str(), "Alpha");
        assert!(a < b);
    }

    #[test]
    fn ids_order_like_their_uuids() {
        let lo = DocId(uuid::Uuid::from_u128(1));
        let hi = DocId(uuid::Uuid::from_u128(2));
        assert!(lo < hi);
        assert_eq!(
            format!("{:?}", PageId(uuid::Uuid::nil())),
            "PageId(00000000-0000-0000-0000-000000000000)"
        );
    }

    #[test]
    fn format_error_messages_carry_positions_not_content() {
        assert_eq!(
            FormatError::Truncated { at: 43 }.to_string(),
            "truncated at byte 43"
        );
        assert_eq!(
            FormatError::BadIndexLine { line: 3 }.to_string(),
            "bad index line 3"
        );
        assert_eq!(
            FormatError::Unsupported("group depth").to_string(),
            "unsupported: group depth"
        );
    }
}
