// SPDX-License-Identifier: AGPL-3.0-or-later
//! Blob and root-pointer verification (spec §6.2 step 5, §7.1 "Hashes"; R2 §3.2-3.5). Pure.

use base64::Engine as _;
use pl_format::ids::{FormatError, Hash};
use pl_format::index::{Index, Schema, check_crc32c_header};

use super::{BlobKind, RootPointer};
use crate::error::SyncError;

/// CRC first (when the server sent one), then the name. An index is checked with
/// `Index::parse_verified`, and every error it returns (a parse error comes before the name check, A5
/// note) is `HashMismatch`, so a bad index is retried once like any other bad download. With
/// `strict_v4` (the official cloud, or a server whose root reported `schemaVersion` ≥ 4) a v4-headed
/// index must be named by the SHA-256 of its bytes; hash-of-hashes names stay accepted for v3-headed
/// indexes and on servers reporting schema 3 such as rmfakecloud, whose `HASH_SCHEMA_VERSION=4` root
/// carries a `4` header under a hash-of-hashes name (R2 §3.2-3.3).
pub(crate) fn verify(
    claimed: &Hash,
    kind: BlobKind,
    bytes: &[u8],
    goog_hash: Option<&str>,
    strict_v4: bool,
) -> Result<(), SyncError> {
    if let Some(header) = goog_hash
        && !check_crc32c_header(header, bytes)
    {
        return Err(SyncError::CrcMismatch);
    }
    let named = match kind {
        BlobKind::File => Hash::of(bytes) == *claimed,
        BlobKind::Index => Index::parse_verified(bytes, claimed).is_ok_and(|index| {
            !strict_v4 || index.schema() != Schema::V4 || Hash::of(bytes) == *claimed
        }),
    };
    if named {
        Ok(())
    } else {
        Err(SyncError::HashMismatch)
    }
}

/// Whether an `x-goog-hash` value (comma-separated) carries at least one `crc32c=` item and every one
/// is this CRC-32C: the rule of `check_crc32c_header`, for a CRC computed chunk by chunk.
pub(crate) fn crc_matches(header: &str, crc: u32) -> bool {
    let expected = format!(
        "crc32c={}",
        base64::engine::general_purpose::STANDARD.encode(crc.to_be_bytes())
    );
    let mut seen = false;
    for item in header
        .split(',')
        .map(str::trim)
        .filter(|item| item.starts_with("crc32c="))
    {
        if item != expected {
            return false;
        }
        seen = true;
    }
    seen
}

#[derive(serde::Deserialize)]
struct RootJson {
    generation: i64,
    #[serde(default)]
    hash: Option<String>,
    #[serde(rename = "schemaVersion", default)]
    schema_version: Option<u8>,
}

/// `{"generation","hash","schemaVersion"}`; no hash (or `""`) only with generation 0.
pub(crate) fn parse_root(body: &[u8]) -> Result<RootPointer, SyncError> {
    let raw: RootJson =
        serde_json::from_slice(body).map_err(|_| SyncError::Format(FormatError::Json))?;
    let hash = match raw.hash.as_deref() {
        None | Some("") => None,
        Some(text) => Some(Hash::from_hex(text)?),
    };
    if hash.is_none() && raw.generation != 0 {
        return Err(SyncError::Format(FormatError::Unsupported(
            "a root pointer without a hash",
        )));
    }
    Ok(RootPointer {
        hash,
        generation: raw.generation,
        schema: raw.schema_version.unwrap_or(3),
    })
}

/// What a root reply says in `deletedImmutableAction` (R2 §7, §10 Q6: the official cloud can send it, its
/// meaning is unknown, rmfakecloud never does). Read for the debug log only (the official cloud's manual
/// checklist records it), never acted on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ImmutableAction {
    /// The key is not there.
    Absent,
    /// `null`.
    Null,
    /// A string that [`is_log_word`], such as `None` or `Rollback`.
    Word(String),
    /// Anything else (any other string, a number, an object, a reply that is not a JSON object), so a server
    /// cannot put arbitrary text into the log.
    Other,
}

/// Reads `deletedImmutableAction` from a root reply ([`ImmutableAction`]). The body is at most the root
/// reply limit, and serde_json's recursion limit bounds a nested value.
pub(crate) fn deleted_immutable_action(body: &[u8]) -> ImmutableAction {
    let Ok(serde_json::Value::Object(root)) = serde_json::from_slice::<serde_json::Value>(body)
    else {
        return ImmutableAction::Other;
    };
    match root.get("deletedImmutableAction") {
        None => ImmutableAction::Absent,
        Some(serde_json::Value::Null) => ImmutableAction::Null,
        Some(serde_json::Value::String(word)) if is_log_word(word) => {
            ImmutableAction::Word(word.clone())
        }
        Some(_) => ImmutableAction::Other,
    }
}

/// The longest server-chosen word a log line shows.
const LOG_WORD_MAX: usize = 32;
/// The most scopes a log line lists; the rest are only counted.
pub(crate) const LOG_SCOPES_MAX: usize = 32;

/// Whether a string the server chose may appear in a log line as it is (spec §13.3: log calls take ids and
/// enums): 1 to 32 characters of `[A-Za-z0-9:_-]`. Scope names (`sync:fox`, `hwcmail:-1`), plan and region
/// words and enum-like values pass; spaces, `@`, `/`, `.`, `<`, control and non-ASCII characters do not, so
/// an e-mail address, a URL or a name cannot. A bare id-shaped word of at most 32 characters (`4711`, a hex
/// id, `org:12345`) does pass: the filter bounds what a server can put in a log line, it does not prove a
/// short word is not an identifier. The one filter every server-chosen word passes before it is logged
/// (`deletedImmutableAction` here, the token claims in `auth`).
pub(crate) fn is_log_word(text: &str) -> bool {
    (1..=LOG_WORD_MAX).contains(&text.len())
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b':' | b'_' | b'-'))
}

/// A server-chosen string as a log line shows it: its Debug is the quoted word when it [`is_log_word`], else
/// `Other`.
pub(crate) struct LogWord<'a>(pub(crate) &'a str);

impl std::fmt::Debug for LogWord<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if is_log_word(self.0) {
            write!(f, "{:?}", self.0)
        } else {
            f.write_str("Other")
        }
    }
}

/// Scopes as a log line shows them: the first [`LOG_SCOPES_MAX`], each a [`LogWord`]; log the count past the
/// cap next to it ([`LogScopes::more`]).
pub(crate) struct LogScopes<'a>(pub(crate) &'a [String]);

impl LogScopes<'_> {
    /// How many scopes the list leaves out.
    pub(crate) fn more(&self) -> usize {
        self.0.len().saturating_sub(LOG_SCOPES_MAX)
    }
}

impl std::fmt::Debug for LogScopes<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list()
            .entries(
                self.0
                    .iter()
                    .take(LOG_SCOPES_MAX)
                    .map(|scope| LogWord(scope)),
            )
            .finish()
    }
}
