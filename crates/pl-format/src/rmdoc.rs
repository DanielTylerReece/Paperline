// SPDX-License-Identifier: AGPL-3.0-or-later
//! `.rmdoc` archives (R3 §1.1): a zip whose entries are named as in the document index
//! (`<id>.content`, `<id>/<page>.rm`, …). Entry order is preserved both ways; writing is
//! deterministic. Limits are the blob limit (2 GiB uncompressed) and 100,000 entries.
//!
//! Users import `.rmdoc` files, so the reader trusts no field of one:
//! - Before `zip` parses anything, every end record it could use is checked (`end_records_fit`).
//!   zip reserves its directory table for the declared entry count, so that count must fit both
//!   the input and the 100,000-entry limit. That table (about 18 MB at the limit, for an input of
//!   at least 4.6 MB) is the only allocation sized by a declared value.
//! - The archive must start at byte 0, so zip probes where the end records point instead of
//!   searching the input (its search caches the position of every signature it passes).
//! - The whole central directory is checked before anything is inflated (`file_entries`).
//! - Each entry is inflated to at most one byte past its declared size and must match it.
//!
//! `tests/rmdoc_bounds.rs` measures what each hostile shape costs in memory.

use crate::ids::FormatError;
use std::collections::HashSet;
use std::io::{Cursor, Read, Write};
use zip::read::{ArchiveOffset, Config};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, DateTime, ZipArchive, ZipWriter};

/// Most entries in one archive.
pub(crate) const MAX_ENTRIES: usize = 100_000;
/// Most uncompressed bytes in one archive (the 2 GiB blob limit).
pub(crate) const MAX_TOTAL_BYTES: u64 = 1 << 31;

/// Payloads that are already compressed are stored, not deflated again.
const STORED: [&str; 6] = [".pdf", ".epub", ".png", ".jpg", ".jpeg", ".zip"];

/// zip looks for its end record in the last 64 KiB + 22 bytes (the comment limit plus the
/// record); this window covers that with room to spare.
const END_SEARCH: usize = (1 << 16) + 1024;
const END_SIG: &[u8] = b"PK\x05\x06";
const LOCATOR_SIG: &[u8] = b"PK\x06\x07";
const ZIP64_END_SIG: &[u8] = b"PK\x06\x06";
const CENTRAL_SIG: &[u8] = b"PK\x01\x02";
/// The fixed part of a central directory header, the least one entry takes.
const CENTRAL_HEADER: u64 = 46;

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('/')
        && !name.contains(['\\', '\0'])
        && name
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

/// Reads every file entry in archive order; directory entries are skipped.
///
/// Errors: `Zip` for an unreadable archive, an encrypted, symlinked or unsupported entry, a
/// CRC-32 or size mismatch, or a bad or repeated name; `TooLarge` above 100,000 entries or 2 GiB
/// of uncompressed data.
pub fn read_rmdoc(bytes: &[u8]) -> Result<Vec<(String, Vec<u8>)>, FormatError> {
    read_limited(bytes, MAX_TOTAL_BYTES)
}

pub(crate) fn read_limited(
    bytes: &[u8],
    limit: u64,
) -> Result<Vec<(String, Vec<u8>)>, FormatError> {
    end_records_fit(bytes)?;
    let config = Config {
        archive_offset: ArchiveOffset::Known(0),
    };
    let mut archive =
        ZipArchive::with_config(config, Cursor::new(bytes)).map_err(|_| FormatError::Zip)?;
    if archive.len() > MAX_ENTRIES {
        return Err(FormatError::TooLarge);
    }
    let files = file_entries(&archive, limit)?;
    let mut out = Vec::with_capacity(files.len());
    for (index, name, size) in files {
        let mut file = archive.by_index(index).map_err(|_| FormatError::Zip)?;
        let mut data = Vec::new();
        // One byte past the declared size tells an understated size from an exact one; the
        // CRC-32 is checked when the entry is read to its end.
        (&mut file)
            .take(size.saturating_add(1))
            .read_to_end(&mut data)
            .map_err(|_| FormatError::Zip)?;
        if data.len() as u64 != size {
            return Err(FormatError::Zip);
        }
        // The buffer grew by doubling; give the spare capacity back.
        data.shrink_to_fit();
        out.push((name, data));
    }
    Ok(out)
}

/// `len` bytes at `at`, if the input has them.
fn field(bytes: &[u8], at: usize, len: usize) -> Option<&[u8]> {
    bytes.get(at..at.checked_add(len)?)
}

/// A little-endian integer of `len` (at most 8) bytes at `at`.
fn le(bytes: &[u8], at: usize, len: usize) -> Option<u64> {
    let b = field(bytes, at, len)?;
    Some(b.iter().rev().fold(0, |v, &x| (v << 8) | u64::from(x)))
}

/// Whether `entries` central headers fit between `start` and the end of the input.
fn room_for(bytes: &[u8], entries: u64, start: u64) -> bool {
    let room = usize::try_from(start)
        .ok()
        .and_then(|start| bytes.len().checked_sub(start))
        .unwrap_or(0);
    entries.saturating_mul(CENTRAL_HEADER) <= room as u64
}

/// Checks every end record zip could use, before zip reserves a table for its entry count.
///
/// With the archive offset fixed at 0, zip reads a zip32 directory only where an end record's
/// offset field points and finds a central header signature, and a zip64 end record only where
/// the locator 20 bytes before an end record points. This checks the end record at every
/// signature in the window zip searches, whichever of them zip ends up using:
/// - a zip64 entry count above [`MAX_ENTRIES`] is `TooLarge` (a zip32 count is at most 65,535);
/// - an entry count whose 46-byte headers cannot fit between the directory's start and the end
///   of the input is `Zip` (zip would reserve its table for that count, then fail).
fn end_records_fit(bytes: &[u8]) -> Result<(), FormatError> {
    let from = bytes.len().saturating_sub(END_SEARCH);
    for end in (from..bytes.len()).filter(|&at| field(bytes, at, 4) == Some(END_SIG)) {
        // zip32: entries on this disk (offset 8) and in total (10); directory offset (16).
        let start = le(bytes, end.saturating_add(16), 4);
        for entries in [8, 10].map(|at| le(bytes, end.saturating_add(at), 2)) {
            if let (Some(entries), Some(start)) = (entries, start) {
                let directory = usize::try_from(start).ok().and_then(|s| field(bytes, s, 4));
                if directory == Some(CENTRAL_SIG) && !room_for(bytes, entries, start) {
                    return Err(FormatError::Zip);
                }
            }
        }
        // zip64: the locator 20 bytes before points (offset 8) at the zip64 end record.
        let Some(locator) = end.checked_sub(20) else {
            continue;
        };
        if field(bytes, locator, 4) != Some(LOCATOR_SIG) {
            continue;
        }
        let record = le(bytes, locator.saturating_add(8), 8).and_then(|r| usize::try_from(r).ok());
        let Some(record) = record.filter(|&r| field(bytes, r, 4) == Some(ZIP64_END_SIG)) else {
            continue;
        };
        // Entries on this disk (offset 24) and in total (32); directory offset (48).
        let start = le(bytes, record.saturating_add(48), 8).unwrap_or(u64::MAX);
        for entries in [24, 32].map(|at| le(bytes, record.saturating_add(at), 8)) {
            let entries = entries.unwrap_or(0);
            if entries > MAX_ENTRIES as u64 {
                return Err(FormatError::TooLarge);
            }
            if !room_for(bytes, entries, start) {
                return Err(FormatError::Zip);
            }
        }
    }
    Ok(())
}

/// The file entries as (index, name, declared size) in archive order, after checking the whole
/// central directory: names valid and distinct, no symlink, nothing encrypted, only stored or
/// deflated data, and declared sizes within `limit` in total. Directory entries are skipped.
fn file_entries(
    archive: &ZipArchive<Cursor<&[u8]>>,
    limit: u64,
) -> Result<Vec<(usize, String, u64)>, FormatError> {
    // zip keeps one entry per raw name, so a repeated raw name shows only here.
    if archive.has_duplicate_names() {
        return Err(FormatError::Zip);
    }
    let mut files = Vec::with_capacity(archive.len());
    let mut total = 0u64;
    for index in 0..archive.len() {
        let entry = archive.by_index_data(index).map_err(|_| FormatError::Zip)?;
        if entry.is_dir() {
            continue;
        }
        let supported = matches!(
            entry.compression(),
            CompressionMethod::Stored | CompressionMethod::Deflated
        );
        if entry.is_symlink() || entry.encrypted() || !supported {
            return Err(FormatError::Zip);
        }
        let name = entry.name().map_err(|_| FormatError::Zip)?.into_owned();
        if !valid_name(&name) {
            return Err(FormatError::Zip);
        }
        total = total.saturating_add(entry.size());
        if total > limit {
            return Err(FormatError::TooLarge);
        }
        files.push((index, name, entry.size()));
    }
    // Distinct after decoding too: two raw names can decode to one.
    let mut seen = HashSet::with_capacity(files.len());
    if !files.iter().all(|(_, name, _)| seen.insert(name.as_str())) {
        return Err(FormatError::Zip);
    }
    Ok(files)
}

/// Writes `entries` in the given order. The bytes depend only on `entries`: every entry is
/// timestamped 1980-01-01 00:00 (the zip epoch); `.pdf`, `.epub`, `.png`, `.jpg`, `.jpeg` and
/// `.zip` entries are stored and everything else is deflated.
///
/// Errors: `Zip` for a bad or repeated name; `TooLarge` above 100,000 entries or 2 GiB of data.
pub fn write_rmdoc(entries: &[(String, Vec<u8>)]) -> Result<Vec<u8>, FormatError> {
    write_limited(entries, MAX_TOTAL_BYTES)
}

pub(crate) fn write_limited(
    entries: &[(String, Vec<u8>)],
    limit: u64,
) -> Result<Vec<u8>, FormatError> {
    if entries.len() > MAX_ENTRIES {
        return Err(FormatError::TooLarge);
    }
    let total = entries
        .iter()
        .fold(0u64, |t, (_, d)| t.saturating_add(d.len() as u64));
    if total > limit {
        return Err(FormatError::TooLarge);
    }
    let mut seen = HashSet::with_capacity(entries.len());
    if !entries
        .iter()
        .all(|(name, _)| valid_name(name) && seen.insert(name.as_str()))
    {
        return Err(FormatError::Zip);
    }
    let mut w = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, data) in entries {
        let method = if STORED.iter().any(|ext| name.ends_with(ext)) {
            CompressionMethod::Stored
        } else {
            CompressionMethod::Deflated
        };
        let options = SimpleFileOptions::default()
            .compression_method(method)
            .last_modified_time(DateTime::default());
        w.start_file(name.as_str(), options)
            .map_err(|_| FormatError::Zip)?;
        w.write_all(data).map_err(|_| FormatError::Zip)?;
    }
    w.finish()
        .map(Cursor::into_inner)
        .map_err(|_| FormatError::Zip)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};

    fn sample() -> Vec<(String, Vec<u8>)> {
        let doc = "11111111-2222-4333-8444-555555555555";
        vec![
            (
                format!("{doc}.metadata"),
                br#"{"visibleName":"Synthetic"}"#.to_vec(),
            ),
            (format!("{doc}.pdf"), b"%PDF-1.7 placeholder".repeat(20)),
            (
                format!("{doc}/aaaaaaaa-0000-4000-8000-000000000001.rm"),
                vec![7u8; 5000],
            ),
            (format!("{doc}.content"), b"{}".to_vec()),
        ]
    }

    #[test]
    fn a_round_trip_keeps_order_and_bytes() {
        let entries = sample();
        let zip = write_rmdoc(&entries).unwrap();
        assert_eq!(
            read_rmdoc(&zip).unwrap(),
            entries,
            "not sorted: .content was given last and stays last"
        );
        assert_eq!(
            write_rmdoc(&[]).map(|z| read_rmdoc(&z).map(|e| e.len())),
            Ok(Ok(0))
        );
    }

    #[test]
    fn output_is_deterministic_with_the_zip_epoch_timestamp() {
        let a = write_rmdoc(&sample()).unwrap();
        let b = write_rmdoc(&sample()).unwrap();
        assert_eq!(a, b);
        // First local header: time and date at offsets 10..14 = 00:00:00 on 1980-01-01.
        assert_eq!(&a[0..4], b"PK\x03\x04");
        assert_eq!(&a[10..14], &[0x00, 0x00, 0x21, 0x00]);
    }

    #[test]
    fn already_compressed_payloads_are_stored() {
        let zip = write_rmdoc(&sample()).unwrap();
        let mut archive = zip::ZipArchive::new(Cursor::new(&zip)).unwrap();
        let methods: Vec<zip::CompressionMethod> = (0..archive.len())
            .map(|i| archive.by_index(i).unwrap().compression())
            .collect();
        use zip::CompressionMethod::{Deflated, Stored};
        assert_eq!(methods, vec![Deflated, Stored, Deflated, Deflated]);
    }

    #[test]
    fn names_are_checked_both_ways() {
        for bad in [
            "", "/abs.rm", "a\\b.rm", "a//b.rm", "a/./b.rm", "../x.rm", "doc/..", "dir/",
            "nul\0.rm",
        ] {
            assert_eq!(
                write_rmdoc(&[(bad.to_owned(), vec![1])]),
                Err(FormatError::Zip),
                "{bad:?}"
            );
        }
        // A hostile archive: write a harmless name of the same length, then patch the name bytes
        // (names are not covered by the CRC), so no zip writer has to accept the bad name.
        let hostile = rename(
            write_rmdoc(&[("aa/aa/etc/passwd".to_owned(), b"x".to_vec())]).unwrap(),
            b"aa/aa/etc/passwd",
            b"../../etc/passwd",
        );
        assert_eq!(read_rmdoc(&hostile), Err(FormatError::Zip));
    }

    /// Replaces every occurrence of `from` with `to` (same length) in an archive.
    fn rename(mut zip: Vec<u8>, from: &[u8], to: &[u8]) -> Vec<u8> {
        assert_eq!(from.len(), to.len());
        let mut at = 0;
        while let Some(i) = zip[at..].windows(from.len()).position(|w| w == from) {
            zip[at + i..at + i + to.len()].copy_from_slice(to);
            at += i + to.len();
        }
        zip
    }

    #[test]
    fn duplicate_names_are_refused() {
        let twice = vec![
            ("a.content".to_owned(), b"{}".to_vec()),
            ("a.content".to_owned(), b"{}".to_vec()),
        ];
        assert_eq!(write_rmdoc(&twice), Err(FormatError::Zip));
        let pair = vec![
            ("a.content".to_owned(), b"{}".to_vec()),
            ("b.content".to_owned(), b"{}".to_vec()),
        ];
        let dup = rename(write_rmdoc(&pair).unwrap(), b"b.content", b"a.content");
        assert_eq!(read_rmdoc(&dup), Err(FormatError::Zip));
    }

    #[test]
    fn directory_entries_are_skipped() {
        let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
        w.add_directory("doc/", zip::write::SimpleFileOptions::default())
            .unwrap();
        w.start_file("doc/p.rm", zip::write::SimpleFileOptions::default())
            .unwrap();
        w.write_all(b"rm").unwrap();
        let zip = w.finish().unwrap().into_inner();
        assert_eq!(
            read_rmdoc(&zip).unwrap(),
            vec![("doc/p.rm".to_owned(), b"rm".to_vec())]
        );
    }

    #[test]
    fn garbage_and_corruption_are_zip_errors() {
        assert_eq!(read_rmdoc(b"not a zip"), Err(FormatError::Zip));
        assert_eq!(read_rmdoc(b""), Err(FormatError::Zip));
        let mut zip = write_rmdoc(&[("x.pdf".to_owned(), b"0123456789abcdef".to_vec())]).unwrap();
        let at = zip
            .windows(16)
            .position(|w| w == b"0123456789abcdef")
            .unwrap();
        zip[at] ^= 0xff; // stored data no longer matches its CRC-32
        assert_eq!(read_rmdoc(&zip), Err(FormatError::Zip));
    }

    #[test]
    #[cfg_attr(miri, ignore = "inflates megabytes")]
    fn limits_stop_a_zip_bomb_and_oversized_writes() {
        let bomb = write_rmdoc(&[("zeros.rm".to_owned(), vec![0u8; 4 << 20])]).unwrap();
        assert!(
            bomb.len() < 64 << 10,
            "4 MiB of zeros deflates to a few KiB"
        );
        assert_eq!(read_limited(&bomb, 1 << 20), Err(FormatError::TooLarge));
        assert_eq!(
            read_limited(&bomb, 4 << 20).map(|e| e.len()),
            Ok(1),
            "exactly at the limit is fine"
        );
        assert_eq!(
            write_limited(&[("a.rm".to_owned(), vec![0; 11])], 10),
            Err(FormatError::TooLarge)
        );
        let many: Vec<(String, Vec<u8>)> = (0..=MAX_ENTRIES)
            .map(|i| (format!("{i}.rm"), Vec::new()))
            .collect();
        assert_eq!(write_rmdoc(&many), Err(FormatError::TooLarge));
    }

    // ---- Hostile archives beyond the brief's cases. Offsets are APPNOTE 4.3.7 (local header)
    // and 4.3.12 (central directory header).

    const LOCAL: &[u8; 4] = b"PK\x03\x04";
    const CENTRAL: &[u8; 4] = b"PK\x01\x02";

    /// Writes `value` at `offset` into every record of `zip` that starts with `sig`.
    fn patch(mut zip: Vec<u8>, sig: &[u8; 4], offset: usize, value: &[u8]) -> Vec<u8> {
        let starts: Vec<usize> = zip
            .windows(4)
            .enumerate()
            .filter(|(_, w)| w == sig)
            .map(|(i, _)| i)
            .collect();
        assert!(!starts.is_empty(), "no record to patch");
        for at in starts {
            zip[at + offset..at + offset + value.len()].copy_from_slice(value);
        }
        zip
    }

    #[test]
    fn symlinks_encrypted_and_unsupported_entries_are_refused() {
        let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
        w.add_symlink(
            "doc/p.rm",
            "../../etc/passwd",
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        let link = w.finish().unwrap().into_inner();
        assert_eq!(
            read_rmdoc(&link),
            Err(FormatError::Zip),
            "a symlink is not document data"
        );

        let plain = write_rmdoc(&[("x.pdf".to_owned(), b"0123456789abcdef".to_vec())]).unwrap();
        assert_eq!(
            read_rmdoc(&plain).map(|e| e.len()),
            Ok(1),
            "control: unpatched, it reads"
        );
        // General-purpose flag bit 0 (encrypted): local header offset 6, central offset 8.
        let encrypted = patch(patch(plain.clone(), LOCAL, 6, &[1, 0]), CENTRAL, 8, &[1, 0]);
        assert_eq!(read_rmdoc(&encrypted), Err(FormatError::Zip), "encrypted");
        // Compression method 12 (bzip2, not built in): local offset 8, central offset 10.
        let bzip2 = patch(patch(plain, LOCAL, 8, &[12, 0]), CENTRAL, 10, &[12, 0]);
        assert_eq!(
            read_rmdoc(&bzip2),
            Err(FormatError::Zip),
            "unsupported method"
        );
    }

    #[test]
    fn declared_sizes_must_match_the_data() {
        // The central directory's uncompressed size (offset 24) bounds the read.
        let plain = write_rmdoc(&[("x.pdf".to_owned(), b"0123456789abcdef".to_vec())]).unwrap();
        let larger = patch(plain.clone(), CENTRAL, 24, &(1u32 << 20).to_le_bytes());
        assert_eq!(
            read_rmdoc(&larger),
            Err(FormatError::Zip),
            "16 bytes that claim 1 MiB"
        );
        let smaller = patch(plain, CENTRAL, 24, &8u32.to_le_bytes());
        assert_eq!(
            read_rmdoc(&smaller),
            Err(FormatError::Zip),
            "16 bytes that claim 8"
        );
        // A claim above the limit is refused before anything is inflated.
        assert_eq!(
            read_limited(&larger, (1 << 20) - 1),
            Err(FormatError::TooLarge)
        );
        assert_eq!(
            read_limited(&larger, 1 << 20),
            Err(FormatError::Zip),
            "at the limit: the lie shows"
        );
    }

    /// `zip` (one entry, no comment) with its zip32 end record replaced by a zip64 end record that
    /// declares `entries`, the zip64 locator, and a zip32 end record that defers to both.
    fn with_zip64_end(zip: &[u8], entries: u64) -> Vec<u8> {
        let end = zip.len() - 22;
        assert_eq!(&zip[end..end + 4], b"PK\x05\x06");
        let field = |at: usize| u64::from(u32::from_le_bytes(zip[at..at + 4].try_into().unwrap()));
        let (cd_size, cd_offset) = (field(end + 12), field(end + 16));
        let mut out = zip[..end].to_vec();
        let record = out.len() as u64;
        out.extend_from_slice(b"PK\x06\x06");
        out.extend_from_slice(&44u64.to_le_bytes()); // size of the rest of the record
        out.extend_from_slice(&[45, 0, 45, 0, 0, 0, 0, 0, 0, 0, 0, 0]); // versions, disks
        out.extend_from_slice(&entries.to_le_bytes()); // on this disk
        out.extend_from_slice(&entries.to_le_bytes()); // in total
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(b"PK\x06\x07\0\0\0\0");
        out.extend_from_slice(&record.to_le_bytes());
        out.extend_from_slice(&1u32.to_le_bytes()); // disks
        out.extend_from_slice(
            b"PK\x05\x06\0\0\0\0\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\0\0",
        );
        out
    }

    #[test]
    fn a_zip64_entry_count_is_checked_against_the_limit() {
        let zip = write_rmdoc(&[("x.rm".to_owned(), b"ink".to_vec())]).unwrap();
        let one = with_zip64_end(&zip, 1);
        assert_eq!(
            read_rmdoc(&one),
            Ok(vec![("x.rm".to_owned(), b"ink".to_vec())]),
            "control: a well-formed zip64 end"
        );
        assert_eq!(
            read_rmdoc(&with_zip64_end(&zip, MAX_ENTRIES as u64)),
            Err(FormatError::Zip),
            "at the limit: just inconsistent"
        );
        assert_eq!(
            read_rmdoc(&with_zip64_end(&zip, MAX_ENTRIES as u64 + 1)),
            Err(FormatError::TooLarge)
        );
        assert_eq!(
            read_rmdoc(&with_zip64_end(&zip, u64::MAX)),
            Err(FormatError::TooLarge)
        );
    }

    #[test]
    #[cfg_attr(miri, ignore = "writes 165,537 entries")]
    fn zip64_archives_from_a_real_writer_read_up_to_the_entry_limit() {
        let archive = |n: usize| {
            let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
            let stored = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            for i in 0..n {
                w.start_file(format!("{i}"), stored).unwrap();
            }
            w.finish().unwrap().into_inner()
        };
        // One entry past the zip32 count: the writer adds a zip64 end record.
        let zip64 = archive(65_536);
        assert!(
            zip64.windows(4).any(|w| w == b"PK\x06\x06"),
            "a zip64 end record"
        );
        assert_eq!(read_rmdoc(&zip64).map(|e| e.len()), Ok(65_536));
        assert_eq!(
            read_rmdoc(&archive(MAX_ENTRIES + 1)),
            Err(FormatError::TooLarge)
        );
    }

    /// A deterministic proptest runner: same cases every run, nothing persisted.
    fn runner(cases: u32) -> proptest::test_runner::TestRunner {
        use proptest::test_runner::{Config, RngAlgorithm, TestRng, TestRunner};
        let config = Config {
            cases,
            failure_persistence: None,
            ..Config::default()
        };
        TestRunner::new_with_rng(config, TestRng::deterministic_rng(RngAlgorithm::ChaCha))
    }

    /// Up to six entries with distinct valid names (some non-ASCII, some stored by extension)
    /// and random or repetitive bytes.
    fn any_entries() -> impl proptest::strategy::Strategy<Value = Vec<(String, Vec<u8>)>> {
        use proptest::prelude::*;
        let letter = proptest::sample::select(vec![
            'a', 'b', 'z', '0', '9', '-', '_', ' ', '.', 'é', '文', '\u{1}',
        ]);
        let part = proptest::collection::vec(letter, 1..6)
            .prop_map(String::from_iter)
            .prop_filter("not . or ..", |p| p != "." && p != "..");
        let ext = proptest::sample::select(vec!["", ".rm", ".pdf", ".content", ".jpeg", ".zip"]);
        let name = (proptest::collection::vec(part, 1..4), ext)
            .prop_map(|(parts, ext)| parts.join("/") + ext);
        let data = prop_oneof![
            proptest::collection::vec(any::<u8>(), 0..300),
            (any::<u8>(), 0..5000usize).prop_map(|(b, n)| vec![b; n]),
        ];
        proptest::collection::vec((name, data), 0..6).prop_map(|entries| {
            let mut seen = HashSet::new();
            entries
                .into_iter()
                .filter(|(name, _)| seen.insert(name.clone()))
                .collect()
        })
    }

    #[test]
    #[cfg_attr(miri, ignore = "many cases")]
    fn any_valid_entries_round_trip_deterministically() {
        runner(128)
            .run(&any_entries(), |entries| {
                let zip = write_rmdoc(&entries).unwrap();
                proptest::prop_assert_eq!(write_rmdoc(&entries).unwrap(), zip.clone());
                proptest::prop_assert_eq!(read_rmdoc(&zip).unwrap(), entries);
                Ok(())
            })
            .unwrap();
    }

    #[test]
    #[cfg_attr(miri, ignore = "many cases")]
    fn damaged_archives_never_panic_and_only_yield_valid_entries() {
        use proptest::prelude::*;
        use std::cell::Cell;
        let damage = (
            any_entries(),
            any::<proptest::sample::Index>(),
            0..3u8,
            any::<u8>(),
        );
        // A flip, cut or insertion anywhere in a valid archive. Both outcomes must be common, so
        // damage really reaches the checks past the end records (a 20,000-case run once gave
        // 1,726 read and 18,274 refused).
        const CASES: u32 = 1024;
        let (read, refused) = (Cell::new(0u32), Cell::new(0u32));
        runner(CASES)
            .run(&damage, |(entries, at, kind, byte)| {
                let mut zip = write_rmdoc(&entries).unwrap();
                let i = at.index(zip.len());
                match kind {
                    0 => zip[i] ^= byte | 1, // flip at least one bit
                    1 => zip.truncate(i),
                    _ => zip.insert(i, byte),
                }
                match read_rmdoc(&zip) {
                    Ok(got) => {
                        let mut seen = HashSet::new();
                        for (name, _) in &got {
                            prop_assert!(valid_name(name) && seen.insert(name.clone()), "{name:?}");
                        }
                        read.set(read.get() + 1);
                    }
                    Err(e) => {
                        prop_assert!(
                            matches!(e, FormatError::Zip | FormatError::TooLarge),
                            "{e:?}"
                        );
                        refused.set(refused.get() + 1);
                    }
                }
                Ok(())
            })
            .unwrap();
        let (read, refused) = (read.get(), refused.get());
        eprintln!("{CASES} damaged archives: {read} still read, {refused} refused");
        assert!(
            read >= CASES / 16 && refused >= CASES / 2,
            "{read} read, {refused} refused"
        );
    }
}
