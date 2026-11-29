// SPDX-License-Identifier: AGPL-3.0-or-later
//! Document and root indexes, schema 3 and 4 (R2 §3.3-3.4; spec §7.1), and the `x-goog-hash`
//! CRC-32C header. Reading is strict where the spec says so; every entry line is kept as read,
//! so a canonical index serialises back to its own bytes.

use crate::ids::{FormatError, Hash};
use base64::Engine as _;

/// Largest index accepted (index Global Constraints).
pub(crate) const MAX_INDEX_BYTES: usize = 64 << 20;
/// Entry type of a file, and of any entry written in schema 4.
pub(crate) const KIND_FILE: u32 = 0;
/// Entry type of a document sub-index in a schema 3 root.
pub(crate) const KIND_SUB_INDEX: u32 = 0x8000_0000;

/// Index schema (the first line).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Schema {
    /// `3`: no summary; named by the hash-of-hashes.
    V3,
    /// `4`: a summary line; named by the sha256 of its bytes.
    V4,
}

/// One entry: `<hash>:<type>:<name>:<subfiles>:<size>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexLine {
    /// Blob name of the entry.
    pub hash: Hash,
    /// `0` or `0x8000_0000` (`80000000`), as read.
    pub kind: u32,
    /// File entry name, or the document id in a root.
    pub name: String,
    /// Files in the document (root lines); 0 for file lines.
    pub subfiles: u32,
    /// Size as written by the server or client; never validated.
    pub size: u64,
}

/// A parsed index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Index {
    schema: Schema,
    /// Schema 4 summary line as read or built, without its newline.
    summary: Option<String>,
    /// `.` for a root index, the document id for a document index.
    summary_id: String,
    /// Entries in ordinal name order.
    lines: Vec<IndexLine>,
    /// Each entry's text as read, parallel to `lines`.
    raw: Vec<String>,
}

/// ASCII digits only (no sign, no space), within the type's range.
fn digits<T: std::str::FromStr>(s: &str) -> Option<T> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

fn kind_text(kind: u32) -> &'static str {
    if kind == KIND_SUB_INDEX {
        "80000000"
    } else {
        "0"
    }
}

fn canonical_line(l: &IndexLine, kind: u32) -> String {
    format!(
        "{}:{}:{}:{}:{}",
        l.hash.to_hex(),
        kind_text(kind),
        l.name,
        l.subfiles,
        l.size
    )
}

fn summary_line(id: &str, lines: &[IndexLine]) -> String {
    let total = lines.iter().fold(0u64, |t, l| t.saturating_add(l.size));
    format!("0:{id}:{}:{total}", lines.len())
}

/// The summary id a schema 3 index would have in schema 4 [I].
fn v3_summary_id(lines: &[IndexLine]) -> String {
    if lines.is_empty() || lines.iter().any(|l| l.kind == KIND_SUB_INDEX) {
        return ".".to_owned();
    }
    let prefix = lines
        .first()
        .and_then(|l| l.name.split(['.', '/']).next())
        .unwrap_or("");
    if prefix.is_empty() {
        ".".to_owned()
    } else {
        prefix.to_owned()
    }
}

impl Index {
    /// Parses an index of either schema (rules in the task table).
    pub fn parse(bytes: &[u8]) -> Result<Index, FormatError> {
        if bytes.len() > MAX_INDEX_BYTES {
            return Err(FormatError::TooLarge);
        }
        let mut text = Vec::new();
        for (i, line) in bytes.split(|b| *b == b'\n').enumerate() {
            if line.is_empty() {
                continue; // R2 §3.3: readers ignore empty lines
            }
            let s =
                std::str::from_utf8(line).map_err(|_| FormatError::BadIndexLine { line: i + 1 })?;
            text.push((i + 1, s));
        }
        let mut it = text.into_iter();
        let schema = match it.next() {
            Some((_, "3")) => Schema::V3,
            Some((_, "4")) => Schema::V4,
            Some((line, _)) => return Err(FormatError::BadIndexLine { line }),
            None => return Err(FormatError::BadIndexLine { line: 1 }),
        };
        let mut summary = None;
        let mut summary_id = None;
        let mut expected = None;
        if schema == Schema::V4 {
            let (line, s) = it.next().ok_or(FormatError::BadIndexLine { line: 2 })?;
            let bad = FormatError::BadIndexLine { line };
            let fields: Vec<&str> = s.split(':').collect();
            let [zero, id, count, total] = fields.as_slice() else {
                return Err(bad);
            };
            if *zero != "0" || id.is_empty() || digits::<u64>(total).is_none() {
                return Err(bad);
            }
            expected = Some(digits::<usize>(count).ok_or(bad)?);
            summary = Some(s.to_owned());
            summary_id = Some((*id).to_owned());
        }
        let mut entries: Vec<(IndexLine, String)> = Vec::new();
        for (line, s) in it {
            let bad = || FormatError::BadIndexLine { line };
            let fields: Vec<&str> = s.split(':').collect();
            let [hash, kind, name, subfiles, size] = fields.as_slice() else {
                return Err(bad());
            };
            let hash = Hash::from_hex(hash).map_err(|_| bad())?;
            let kind = match *kind {
                "0" => KIND_FILE,
                "80000000" => KIND_SUB_INDEX,
                _ => return Err(bad()),
            };
            if name.is_empty() {
                return Err(bad());
            }
            let subfiles = digits::<u32>(subfiles).ok_or_else(bad)?;
            let size = digits::<u64>(size).ok_or_else(bad)?;
            entries.push((
                IndexLine {
                    hash,
                    kind,
                    name: (*name).to_owned(),
                    subfiles,
                    size,
                },
                s.to_owned(),
            ));
        }
        if expected.is_some_and(|n| n != entries.len()) {
            return Err(FormatError::CountMismatch);
        }
        entries.sort_by(|a, b| a.0.name.cmp(&b.0.name)); // stable; `str` order is byte order
        let (lines, raw): (Vec<IndexLine>, Vec<String>) = entries.into_iter().unzip();
        let summary_id = summary_id.unwrap_or_else(|| v3_summary_id(&lines));
        Ok(Index {
            schema,
            summary,
            summary_id,
            lines,
            raw,
        })
    }

    /// An index built from entries (fixtures, A9): canonical lines in ordinal order; the schema 4
    /// summary totals the entry sizes, as rmapi and rmfakecloud write it (R2 §3.3).
    #[allow(dead_code)] // called by fixtures (A9), which narrows this
    pub(crate) fn build(schema: Schema, summary_id: &str, mut lines: Vec<IndexLine>) -> Index {
        lines.sort_by(|a, b| a.name.cmp(&b.name));
        let raw = lines.iter().map(|l| canonical_line(l, l.kind)).collect();
        let summary = (schema == Schema::V4).then(|| summary_line(summary_id, &lines));
        Index {
            schema,
            summary,
            summary_id: summary_id.to_owned(),
            lines,
            raw,
        }
    }

    /// The schema it was read in.
    pub fn schema(&self) -> Schema {
        self.schema
    }

    /// Entries in ordinal name order.
    pub fn lines(&self) -> &[IndexLine] {
        &self.lines
    }

    /// The index text in `schema`: as read when `schema` is the parsed one, else regenerated.
    pub fn serialize(&self, schema: Schema) -> Vec<u8> {
        let mut out =
            String::with_capacity(self.raw.iter().map(|r| r.len() + 1).sum::<usize>() + 80);
        out.push_str(if schema == Schema::V3 { "3\n" } else { "4\n" });
        if schema == self.schema {
            if let Some(summary) = &self.summary {
                out.push_str(summary);
                out.push('\n');
            }
            for raw in &self.raw {
                out.push_str(raw);
                out.push('\n');
            }
        } else {
            if schema == Schema::V4 {
                out.push_str(&summary_line(&self.summary_id, &self.lines));
                out.push('\n');
            }
            for line in &self.lines {
                let kind = match schema {
                    Schema::V4 => KIND_FILE,
                    Schema::V3 if self.summary_id == "." => KIND_SUB_INDEX,
                    Schema::V3 => line.kind,
                };
                out.push_str(&canonical_line(line, kind));
                out.push('\n');
            }
        }
        out.into_bytes()
    }

    /// The blob name of this index in `schema` (R2 §3.4).
    pub fn name(&self, schema: Schema) -> Hash {
        match schema {
            Schema::V3 => {
                let concat: Vec<u8> = self.lines.iter().flat_map(|l| l.hash.0).collect();
                Hash::of(&concat)
            }
            Schema::V4 => Hash::of(&self.serialize(Schema::V4)),
        }
    }

    /// True when `claimed` names `bytes` (the bytes this index was parsed from) by either
    /// algorithm: sha256 of the bytes, or the hash-of-hashes (rmfakecloud quirk, R2 §3.3).
    pub fn verify_name(&self, bytes: &[u8], claimed: &Hash) -> bool {
        Hash::of(bytes) == *claimed || self.name(Schema::V3) == *claimed
    }
}

/// The `x-goog-hash` value for `bytes`: `crc32c=<base64 of the big-endian CRC-32C>`.
pub fn crc32c_header(bytes: &[u8]) -> String {
    let crc = crc32c::crc32c(bytes);
    format!(
        "crc32c={}",
        base64::engine::general_purpose::STANDARD.encode(crc.to_be_bytes())
    )
}

/// True when a (possibly comma-separated) `x-goog-hash` value carries the right CRC-32C.
pub fn check_crc32c_header(header: &str, bytes: &[u8]) -> bool {
    let want = crc32c_header(bytes);
    header.split(',').map(str::trim).any(|item| item == want)
}

#[cfg(test)]
mod tests {
    use super::*;

    const H: &str = "44136fa355b3678a1146ad16f7e8649e94fb4fc21fe77e8310c060f61caaff8a";

    fn line(name: &str) -> String {
        format!("{H}:0:{name}:0:2")
    }

    #[test]
    fn every_entry_needs_exactly_five_strict_fields() {
        for (bad, at) in [
            (format!("3\n{H}:0:a.content:0\n"), 2),
            (format!("3\n{H}:0:a:b.content:0:2\n"), 2),
            (format!("3\n{}:0:a.content:0:2\n", &H[..63]), 2),
            (format!("3\n{}:0:a.content:0:2\n", H.to_uppercase()), 2),
            (format!("3\n{H}:1:a.content:0:2\n"), 2),
            (format!("3\n{H}:0::0:2\n"), 2),
            (format!("3\n{H}:0:a.content:+0:2\n"), 2),
            (format!("3\n{H}:0:a.content:0:-2\n"), 2),
            (format!("3\n\n{H}:0:a.content:0:2 \n"), 3),
            ("5\n".to_owned(), 1),
        ] {
            assert_eq!(
                Index::parse(bad.as_bytes()),
                Err(FormatError::BadIndexLine { line: at }),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn either_type_in_either_schema_and_sizes_are_never_checked() {
        let v3 = format!("3\n{H}:80000000:doc:5:999999\n{H}:0:doc2.content:0:0\n");
        let i = Index::parse(v3.as_bytes()).unwrap();
        assert_eq!(
            i.lines()
                .iter()
                .map(|l| (l.kind, l.size))
                .collect::<Vec<_>>(),
            vec![(KIND_SUB_INDEX, 999_999), (KIND_FILE, 0)]
        );
        let v4 = format!("4\n0:.:2:1\n{H}:80000000:doc:5:999999\n{H}:0:doc2:1:7\n");
        assert_eq!(
            Index::parse(v4.as_bytes()).unwrap().lines().len(),
            2,
            "the summary total 1 is not checked"
        );
    }

    #[test]
    fn a_schema_4_summary_must_be_well_formed_and_its_count_must_match() {
        assert_eq!(
            Index::parse(format!("4\n0:.:3:0\n{}\n", line("a")).as_bytes()),
            Err(FormatError::CountMismatch)
        );
        assert_eq!(
            Index::parse(format!("4\n1:.:1:0\n{}\n", line("a")).as_bytes()),
            Err(FormatError::BadIndexLine { line: 2 })
        );
        assert_eq!(
            Index::parse(format!("4\n0::1:0\n{}\n", line("a")).as_bytes()),
            Err(FormatError::BadIndexLine { line: 2 })
        );
        assert_eq!(
            Index::parse(b"4\n"),
            Err(FormatError::BadIndexLine { line: 2 })
        );
        for summary in ["0:.:+1:0", "0:.:1:-0", "0:.:1", "0:.:1:0:0", "0:.: 1:0"] {
            assert_eq!(
                Index::parse(format!("4\n{summary}\n{}\n", line("a")).as_bytes()),
                Err(FormatError::BadIndexLine { line: 2 }),
                "{summary:?}"
            );
        }
    }

    #[test]
    fn lines_sort_by_bytes_not_by_locale() {
        let names = ["b", "a/b", "aB", "a.b", "ab", "a-b"];
        let text = format!(
            "3\n{}\n",
            names.iter().map(|n| line(n)).collect::<Vec<_>>().join("\n")
        );
        let i = Index::parse(text.as_bytes()).unwrap();
        let sorted = ["a-b", "a.b", "a/b", "aB", "ab", "b"];
        assert_eq!(
            i.lines()
                .iter()
                .map(|l| l.name.as_str())
                .collect::<Vec<_>>(),
            sorted
        );
        let canonical = format!(
            "3\n{}\n",
            sorted
                .iter()
                .map(|n| line(n))
                .collect::<Vec<_>>()
                .join("\n")
        );
        assert_eq!(i.serialize(Schema::V3), canonical.into_bytes());
    }

    #[test]
    fn a_canonical_index_serialises_to_its_own_bytes_and_blank_lines_are_ignored() {
        let text = format!(
            "4\n0:doc:2:0007\n{}\n{}\n",
            line("doc.content"),
            line("doc.metadata")
        );
        let i = Index::parse(text.as_bytes()).unwrap();
        assert_eq!(
            i.serialize(Schema::V4),
            text.as_bytes(),
            "the summary is kept as read, leading zeros included"
        );
        let gappy = format!(
            "4\n\n0:doc:2:0007\n{}\n\n{}",
            line("doc.content"),
            line("doc.metadata")
        );
        assert_eq!(
            Index::parse(gappy.as_bytes())
                .unwrap()
                .serialize(Schema::V4),
            text.as_bytes()
        );
    }

    #[test]
    fn converting_schemas_rewrites_types_and_the_summary() {
        let v4root = Index::parse(format!("4\n0:.:1:2\n{}\n", line("doc")).as_bytes()).unwrap();
        assert_eq!(
            v4root.serialize(Schema::V3),
            format!("3\n{H}:80000000:doc:0:2\n").into_bytes()
        );
        let v3root = Index::parse(format!("3\n{H}:80000000:doc:3:10\n").as_bytes()).unwrap();
        assert_eq!(
            v3root.serialize(Schema::V4),
            format!("4\n0:.:1:10\n{H}:0:doc:3:10\n").into_bytes()
        );
        let odd = Index::parse(format!("3\n{}\n", line(".content")).as_bytes()).unwrap();
        assert!(
            odd.serialize(Schema::V4).starts_with(b"4\n0:.:1:2\n"),
            "an empty document prefix falls back to '.'"
        );
    }

    #[test]
    #[cfg_attr(miri, ignore = "64 MiB input is too slow under miri")]
    fn limits_and_encoding() {
        assert_eq!(
            Index::parse(&vec![b'3'; MAX_INDEX_BYTES + 1]),
            Err(FormatError::TooLarge)
        );
        assert_eq!(
            Index::parse(b"3\n\xff\n"),
            Err(FormatError::BadIndexLine { line: 2 })
        );
        assert_eq!(
            Index::parse(b""),
            Err(FormatError::BadIndexLine { line: 1 })
        );
    }

    #[test]
    fn built_indexes_are_canonical_and_parse_back_equal() {
        let lines = vec![
            IndexLine {
                hash: Hash::EMPTY_SHA256,
                kind: KIND_FILE,
                name: "d.metadata".into(),
                subfiles: 0,
                size: 5,
            },
            IndexLine {
                hash: Hash::EMPTY_SHA256,
                kind: KIND_FILE,
                name: "d.content".into(),
                subfiles: 0,
                size: 2,
            },
        ];
        let built = Index::build(Schema::V4, "d", lines);
        let bytes = built.serialize(Schema::V4);
        let e = Hash::EMPTY_SHA256.to_hex();
        assert_eq!(
            bytes,
            format!("4\n0:d:2:7\n{e}:0:d.content:0:2\n{e}:0:d.metadata:0:5\n").into_bytes()
        );
        assert_eq!(Index::parse(&bytes).unwrap(), built);
        assert_eq!(built.name(Schema::V4), Hash::of(&bytes));
    }
}
