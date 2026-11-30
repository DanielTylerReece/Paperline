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
    /// File entry name, or the document id in a root. Unique within an index.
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
    /// Entries in ordinal name order, names unique.
    lines: Vec<IndexLine>,
    /// Each entry's text as read, parallel to `lines`.
    raw: Vec<String>,
}

/// An entry while parsing: the line, its text and its 1-based physical line number.
struct Entry {
    line: IndexLine,
    raw: String,
    at: usize,
}

/// ASCII digits only (no sign, no space), within the type's range.
fn digits<T: std::str::FromStr>(s: &str) -> Option<T> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

/// A schema 4 summary `0:<id>:<count>:<total>`: the id and the count. Fields are split without
/// collecting, so a line of a million colons costs nothing.
fn parse_summary(s: &str) -> Option<(&str, usize)> {
    let mut f = s.split(':');
    let (Some("0"), Some(id), Some(count), Some(total), None) =
        (f.next(), f.next(), f.next(), f.next(), f.next())
    else {
        return None;
    };
    if id.is_empty() {
        return None;
    }
    digits::<u64>(total)?; // checked for form, never for value
    Some((id, digits::<usize>(count)?))
}

/// An entry `<hash>:<type>:<name>:<subfiles>:<size>`, exactly five fields.
fn parse_entry(s: &str) -> Option<IndexLine> {
    let mut f = s.split(':');
    let (Some(hash), Some(kind), Some(name), Some(subfiles), Some(size), None) =
        (f.next(), f.next(), f.next(), f.next(), f.next(), f.next())
    else {
        return None;
    };
    let kind = match kind {
        "0" => KIND_FILE,
        "80000000" => KIND_SUB_INDEX,
        _ => return None,
    };
    if name.is_empty() {
        return None;
    }
    Some(IndexLine {
        hash: Hash::from_hex(hash).ok()?,
        kind,
        name: name.to_owned(),
        subfiles: digits(subfiles)?,
        size: digits(size)?,
    })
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
    /// Parses an index of either schema (rules in the task table). One lazy pass: each line is
    /// decoded and checked when it is reached, so bad input fails at its first bad line and
    /// nothing is allocated for lines that were never valid. Errors: `TooLarge` above 64 MiB;
    /// `BadIndexLine` (1-based physical line) for a bad version line, summary or entry, and for
    /// the first entry, in reading order, whose name an earlier entry already has (R2 §9 S5);
    /// `CountMismatch` when a schema 4 summary count differs from the entries. Entries out of
    /// order are accepted and sorted (rmjs writes `localeCompare` order).
    pub fn parse(bytes: &[u8]) -> Result<Index, FormatError> {
        if bytes.len() > MAX_INDEX_BYTES {
            return Err(FormatError::TooLarge);
        }
        let mut it = bytes
            .split(|b| *b == b'\n')
            .enumerate()
            .filter(|(_, l)| !l.is_empty()) // R2 §3.3: readers ignore empty lines
            .map(|(i, l)| {
                let line = i + 1;
                std::str::from_utf8(l)
                    .map(|s| (line, s))
                    .map_err(|_| FormatError::BadIndexLine { line })
            });
        let schema = match it.next().transpose()? {
            Some((_, "3")) => Schema::V3,
            Some((_, "4")) => Schema::V4,
            Some((line, _)) => return Err(FormatError::BadIndexLine { line }),
            None => return Err(FormatError::BadIndexLine { line: 1 }),
        };
        let mut summary = None;
        let mut summary_id = None;
        let mut expected = None;
        if schema == Schema::V4 {
            let (line, s) = it
                .next()
                .transpose()?
                .ok_or(FormatError::BadIndexLine { line: 2 })?;
            let (id, count) = parse_summary(s).ok_or(FormatError::BadIndexLine { line })?;
            expected = Some(count);
            summary = Some(s.to_owned());
            summary_id = Some(id.to_owned());
        }
        let mut entries = Vec::new();
        for item in it {
            let (at, s) = item?;
            let line = parse_entry(s).ok_or(FormatError::BadIndexLine { line: at })?;
            entries.push(Entry {
                line,
                raw: s.to_owned(),
                at,
            });
        }
        // Ordinal (`str`, byte-wise) name order; equal names by physical line, so the second of
        // each pair is the repeat.
        entries.sort_unstable_by(|a, b| a.line.name.cmp(&b.line.name).then(a.at.cmp(&b.at)));
        let repeat = entries
            .windows(2)
            .filter_map(|w| match w {
                [a, b] if a.line.name == b.line.name => Some(b.at),
                _ => None,
            })
            .min();
        if let Some(line) = repeat {
            return Err(FormatError::BadIndexLine { line });
        }
        if expected.is_some_and(|n| n != entries.len()) {
            return Err(FormatError::CountMismatch);
        }
        let (lines, raw): (Vec<IndexLine>, Vec<String>) =
            entries.into_iter().map(|e| (e.line, e.raw)).unzip();
        let summary_id = summary_id.unwrap_or_else(|| v3_summary_id(&lines));
        Ok(Index {
            schema,
            summary,
            summary_id,
            lines,
            raw,
        })
    }

    /// Parses `bytes` and checks that `claimed` names those same bytes ([`Index::verify_name`]),
    /// so an index can never be verified against another blob's bytes. A name that matches
    /// neither algorithm is `BadHash`.
    pub fn parse_verified(bytes: &[u8], claimed: &Hash) -> Result<Index, FormatError> {
        let index = Index::parse(bytes)?;
        if index.verify_name(bytes, claimed) {
            Ok(index)
        } else {
            Err(FormatError::BadHash)
        }
    }

    /// An index built from entries (fixtures, A9): canonical lines in ordinal order; the schema 4
    /// summary totals the entry sizes, as rmapi and rmfakecloud write it (R2 §3.3). Names must be
    /// unique, or the result does not parse back.
    #[cfg_attr(not(feature = "fixtures"), allow(dead_code))] // only the fixtures call it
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

    /// The index text in `schema`. In the schema it was read in: the version line, the summary as
    /// read and each entry line as read, in ordinal name order, without empty lines and with a
    /// final `\n`; so a canonical index (sorted, no empty lines, final `\n`) comes back byte for
    /// byte, and any other comes back canonicalised. In the other schema the lines are
    /// regenerated: schema 4 writes type `0` and a computed summary, schema 3 writes `80000000`
    /// for the lines of a root.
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
    /// [`Index::parse_verified`] is the form that cannot be handed the wrong bytes.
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

/// True when a (possibly comma-separated) `x-goog-hash` value carries at least one `crc32c=`
/// item and every `crc32c=` item matches `bytes`. Other items (`md5=`) are ignored.
pub fn check_crc32c_header(header: &str, bytes: &[u8]) -> bool {
    let want = crc32c_header(bytes);
    let mut seen = false;
    for item in header.split(',').map(str::trim) {
        if item.starts_with("crc32c=") {
            if item != want {
                return false;
            }
            seen = true;
        }
    }
    seen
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

    #[test]
    fn a_repeated_name_is_a_bad_line_at_its_first_repeat_in_reading_order() {
        let other = "7bc22a055a97c1e0501160b47d9619f9ffc19d5b19f459fd565a3d075c25ab36";
        let cases = [
            (format!("3\n{}\n{}\n", line("a"), line("a")), 3),
            (
                format!(
                    "3\n{}\n{}\n\n{other}:80000000:b:1:9\n",
                    line("b"),
                    line("a")
                ) + &line("b"),
                5,
            ),
            (
                format!(
                    "3\n{}\n{}\n{}\n{}\n",
                    line("b"),
                    line("a"),
                    line("a"),
                    line("b")
                ),
                4,
            ),
            (format!("4\n0:.:2:4\n{}\n{}\n", line("doc"), line("doc")), 4),
        ];
        for (text, at) in cases {
            assert_eq!(
                Index::parse(text.as_bytes()),
                Err(FormatError::BadIndexLine { line: at }),
                "{text:?}"
            );
        }
        assert_eq!(
            Index::parse(format!("4\n0:.:3:4\n{}\n{}\n", line("doc"), line("doc")).as_bytes()),
            Err(FormatError::BadIndexLine { line: 4 }),
            "a line error is reported before the count"
        );
    }

    #[test]
    fn numbers_are_ascii_digits_in_range_and_lines_end_in_lf_only() {
        let ok =
            Index::parse(format!("3\n{H}:80000000:d:4294967295:18446744073709551615\n").as_bytes())
                .unwrap();
        assert_eq!(
            (ok.lines()[0].subfiles, ok.lines()[0].size),
            (u32::MAX, u64::MAX)
        );
        for bad in [
            format!("3\n{H}:80000000:d:4294967296:0\n"),
            format!("3\n{H}:0:d:0:18446744073709551616\n"),
            format!("3\n{H}:0:d:\u{0663}:0\n"),
            format!("3\n{H}:0:d:0:\u{00b2}\n"),
            format!("3\n{H}:0:d:0:\u{ff11}\n"),
            format!("3\n{H}:0:d:0:2\r\n"),
            format!("4\n0:.:1:2\r\n{}\n", line("d")),
            format!("4\n0:.:18446744073709551616:2\n{}\n", line("d")),
        ] {
            assert_eq!(
                Index::parse(bad.as_bytes()),
                Err(FormatError::BadIndexLine { line: 2 }),
                "{bad:?}"
            );
        }
        assert_eq!(
            Index::parse(format!("3\r\n{}\n", line("d")).as_bytes()),
            Err(FormatError::BadIndexLine { line: 1 })
        );
    }

    #[test]
    #[cfg_attr(miri, ignore = "64 MiB input is too slow under miri")]
    fn hostile_shapes_fail_at_their_first_bad_line() {
        let mut colons = b"3\n".to_vec();
        colons.extend(b":".repeat(MAX_INDEX_BYTES - 2)); // `repeat` is fast in a debug build
        assert_eq!(
            Index::parse(&colons),
            Err(FormatError::BadIndexLine { line: 2 })
        );
        colons[0] = b'4';
        assert_eq!(
            Index::parse(&colons),
            Err(FormatError::BadIndexLine { line: 2 }),
            "as a summary"
        );
        let mut lines = b"3\n".to_vec();
        lines.extend(b"a\n".repeat((MAX_INDEX_BYTES - 2) / 2));
        assert_eq!(
            Index::parse(&lines),
            Err(FormatError::BadIndexLine { line: 2 })
        );
        assert_eq!(
            Index::parse(&lines[2..]),
            Err(FormatError::BadIndexLine { line: 1 })
        );
        let mut blank = b"3\n".to_vec();
        blank.extend(b"\n".repeat(1 << 20)); // a debug build walks every empty line
        assert!(
            Index::parse(&blank).unwrap().lines().is_empty(),
            "empty lines are skipped"
        );
    }
}
