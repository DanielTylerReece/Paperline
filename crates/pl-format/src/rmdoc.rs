// SPDX-License-Identifier: AGPL-3.0-or-later
//! `.rmdoc` archives (R3 §1.1): a zip whose entries are named as in the document index
//! (`<id>.content`, `<id>/<page>.rm`, …). Entry order is preserved both ways; writing is
//! deterministic. Limits are the blob limit (2 GiB uncompressed) and 100,000 entries.
//!
//! Users import `.rmdoc` files, so the reader trusts no field of one:
//! - Before `zip` parses anything, every end record it could use is checked (`end_records_fit`):
//!   an entry count must fit both the input and the 100,000-entry limit, because zip reserves its
//!   directory table for it, and a zip64 end record may carry no extensible data sector, which
//!   zip would copy (an input-sized copy per end record, retried for each one).
//! - The archive must start at byte 0, so zip probes where the end records point instead of
//!   searching the input (its search caches the position of every signature it passes).
//! - The whole central directory is checked before anything is inflated (`file_entries`), and
//!   no two entries may share bytes (an overlap would let one compressed stream fill many).
//! - Each entry is inflated to at most one byte past its declared size and must match it.
//!
//! Allocations sized by a declared value remain only inside zip: its directory table (about
//! 18 MB at the limit, for an input of at least 4.6 MB) and the name, extra and comment fields of
//! one header (at most 64 KiB each) before it reads them. `tests/rmdoc_bounds.rs` measures what
//! each hostile shape costs in memory.

use crate::ids::FormatError;
use std::collections::HashSet;
use std::io::{Cursor, Read, Write};
use zip::read::{ArchiveOffset, Config};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, DateTime, System, ZipArchive, ZipWriter};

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
/// A zip64 end record's size field without an extensible data sector (APPNOTE 4.3.14.1).
const ZIP64_END_SIZE: u64 = 44;
/// General-purpose flag bit 11: the name (and comment) are UTF-8.
const UTF8_FLAG: u16 = 1 << 11;
/// The most compressed bytes a directory entry may carry: an empty deflate stream is 2 bytes
/// from zlib (`03 00`, as Java's `ZipOutputStream` writes directories), 5 as an empty stored block.
const EMPTY_DEFLATE: u64 = 8;

/// A name's own shape: relative, `/`-separated parts that are neither empty nor `.` or `..`, and
/// no backslash or control character (C0, DEL or C1; NUL is one).
fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('/')
        && !name.contains('\\')
        && !name.chars().any(char::is_control)
        && name
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

/// Whether no file name is also a folder: of another file (`a` beside `a/b`), or the name of a
/// directory entry (`dirs`, without their trailing `/`).
fn no_file_is_a_folder(files: &HashSet<&str>, dirs: &[&str]) -> bool {
    files.iter().all(|name| {
        name.match_indices('/')
            .all(|(at, _)| name.get(..at).is_none_or(|folder| !files.contains(folder)))
    }) && dirs.iter().all(|dir| !files.contains(dir))
}

/// Reads every file entry in archive order; directory entries are skipped.
///
/// Errors: `Zip` for an unreadable archive, an encrypted, symlinked or unsupported entry,
/// entries that share bytes, a directory entry with data, a CRC-32 or size mismatch, or a bad or
/// repeated name (including a file that is also a folder); `TooLarge` above 100,000 entries or
/// 2 GiB of uncompressed data.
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
    // Headers and data of every entry must be disjoint (this reads each local header once).
    if archive
        .has_overlapping_entries()
        .map_err(|_| FormatError::Zip)?
    {
        return Err(FormatError::Zip);
    }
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

/// Checks every end record zip could use, before zip reserves or copies anything for it.
///
/// With the archive offset fixed at 0, zip reads a zip32 directory only where an end record's
/// offset field points and finds a central header signature, and a zip64 end record only where
/// the locator 20 bytes before an end record points. This checks the end record at every
/// signature in the window zip searches, whichever of them zip ends up using:
/// - a zip64 entry count above [`MAX_ENTRIES`] is `TooLarge` (a zip32 count is at most 65,535);
/// - an entry count whose 46-byte headers cannot fit between the directory's start and the end
///   of the input is `Zip` (zip would reserve its table for that count, then fail);
/// - a zip64 end record with an extensible data sector is `Zip` (no writer produces one; zip
///   would copy it, and fall back to the next end record after each failure).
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
        // The size of the rest of the record (offset 4).
        if le(bytes, record.saturating_add(4), 8) != Some(ZIP64_END_SIZE) {
            return Err(FormatError::Zip);
        }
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
/// central directory: names valid, distinct and never also a folder; a name flagged UTF-8 is
/// UTF-8; directory entries empty; no symlink; nothing encrypted; only stored or deflated data;
/// and declared sizes within `limit` in total. Directory entries are skipped.
fn file_entries(
    archive: &ZipArchive<Cursor<&[u8]>>,
    limit: u64,
) -> Result<Vec<(usize, String, u64)>, FormatError> {
    // zip keeps one entry per raw name, so a repeated raw name shows only here.
    if archive.has_duplicate_names() {
        return Err(FormatError::Zip);
    }
    let mut files = Vec::with_capacity(archive.len());
    let mut dirs = Vec::new();
    let mut total = 0u64;
    for index in 0..archive.len() {
        let entry = archive.by_index_data(index).map_err(|_| FormatError::Zip)?;
        // zip decodes a name that is not UTF-8 as CP437 even when it is flagged UTF-8.
        let flagged = entry.flags().as_u16() & UTF8_FLAG != 0;
        if flagged && std::str::from_utf8(entry.name_raw()).is_err() {
            return Err(FormatError::Zip);
        }
        let name = entry.name().map_err(|_| FormatError::Zip)?.into_owned();
        if entry.is_dir() {
            let carried = if entry.compression() == CompressionMethod::Deflated {
                EMPTY_DEFLATE
            } else {
                0
            };
            if entry.size() > 0 || entry.compressed_size() > carried {
                return Err(FormatError::Zip);
            }
            dirs.push(name);
            continue;
        }
        let supported = matches!(
            entry.compression(),
            CompressionMethod::Stored | CompressionMethod::Deflated
        );
        if entry.is_symlink() || entry.encrypted() || !supported || !valid_name(&name) {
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
    let dirs: Vec<&str> = dirs
        .iter()
        .map(|d| d.strip_suffix(['/', '\\']).unwrap_or(d))
        .collect();
    if !no_file_is_a_folder(&seen, &dirs) {
        return Err(FormatError::Zip);
    }
    Ok(files)
}

/// Writes `entries` in the given order. The bytes depend only on `entries`: every entry is a
/// Unix 0644 file timestamped 1980-01-01 00:00 (the zip epoch); `.pdf`, `.epub`, `.png`, `.jpg`,
/// `.jpeg` and `.zip` entries are stored and everything else is deflated.
///
/// Errors: `Zip` for a bad or repeated name, or a name that is also a folder of another;
/// `TooLarge` above 100,000 entries or 2 GiB of data.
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
        || !no_file_is_a_folder(&seen, &[])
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
        // zip's defaults for these follow the host (DOS on Windows); pin them.
        let options = SimpleFileOptions::default()
            .compression_method(method)
            .last_modified_time(DateTime::default())
            .system(System::Unix)
            .unix_permissions(0o644);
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
    /// declares `entries` and carries a `sector`-byte extensible data sector, the zip64 locator,
    /// and a zip32 end record that defers to both.
    fn with_zip64_end(zip: &[u8], entries: u64, sector: usize) -> Vec<u8> {
        let end = zip.len() - 22;
        assert_eq!(&zip[end..end + 4], b"PK\x05\x06");
        let field = |at: usize| u64::from(u32::from_le_bytes(zip[at..at + 4].try_into().unwrap()));
        let (cd_size, cd_offset) = (field(end + 12), field(end + 16));
        let mut out = zip[..end].to_vec();
        let record = out.len() as u64;
        out.extend_from_slice(b"PK\x06\x06");
        out.extend_from_slice(&(44 + sector as u64).to_le_bytes()); // size of the rest
        out.extend_from_slice(&[45, 0, 45, 0, 0, 0, 0, 0, 0, 0, 0, 0]); // versions, disks
        out.extend_from_slice(&entries.to_le_bytes()); // on this disk
        out.extend_from_slice(&entries.to_le_bytes()); // in total
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.resize(out.len() + sector, 0);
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
        let one = with_zip64_end(&zip, 1, 0);
        assert_eq!(
            read_rmdoc(&one),
            Ok(vec![("x.rm".to_owned(), b"ink".to_vec())]),
            "control: a well-formed zip64 end"
        );
        assert_eq!(
            read_rmdoc(&with_zip64_end(&zip, MAX_ENTRIES as u64, 0)),
            Err(FormatError::Zip),
            "at the limit: just inconsistent"
        );
        assert_eq!(
            read_rmdoc(&with_zip64_end(&zip, MAX_ENTRIES as u64 + 1, 0)),
            Err(FormatError::TooLarge)
        );
        assert_eq!(
            read_rmdoc(&with_zip64_end(&zip, u64::MAX, 0)),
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

    #[test]
    fn zip64_end_records_carry_no_extensible_data() {
        let zip = write_rmdoc(&[("x.rm".to_owned(), b"ink".to_vec())]).unwrap();
        let plain = with_zip64_end(&zip, 1, 0);
        assert_eq!(
            read_rmdoc(&plain).map(|e| e.len()),
            Ok(1),
            "control: no sector"
        );
        assert_eq!(
            read_rmdoc(&with_zip64_end(&zip, 1, 16)),
            Err(FormatError::Zip)
        );
    }

    /// CRC-32 (IEEE 802.3), for hand-built archives.
    fn crc32(data: &[u8]) -> u32 {
        let mut c = !0u32;
        for &b in data {
            c ^= u32::from(b);
            for _ in 0..8 {
                c = if c & 1 == 1 {
                    (c >> 1) ^ 0xedb8_8320
                } else {
                    c >> 1
                };
            }
        }
        !c
    }

    /// One entry for `build`: raw name bytes and flags, so archives no writer would produce can be
    /// made. `extra` goes in the central directory only.
    #[derive(Clone)]
    struct Raw {
        name: Vec<u8>,
        data: Vec<u8>,
        flags: u16,
        method: u16,
        crc: u32,
        size: u32,
        extra: Vec<u8>,
    }

    /// A stored entry with no flags.
    fn raw(name: &[u8], data: &[u8]) -> Raw {
        Raw {
            name: name.to_vec(),
            data: data.to_vec(),
            flags: 0,
            method: 0,
            crc: crc32(data),
            size: data.len() as u32,
            extra: Vec::new(),
        }
    }

    /// A zip32 archive of `entries` after `prefix`. With `adjust` its offsets count from the start
    /// of the file (as `zip -A` leaves them); otherwise from the end of the prefix.
    fn build(entries: &[Raw], prefix: &[u8], adjust: bool) -> Vec<u8> {
        let put16 = |out: &mut Vec<u8>, vs: &[u16]| {
            vs.iter()
                .for_each(|v| out.extend_from_slice(&v.to_le_bytes()))
        };
        let put32 = |out: &mut Vec<u8>, vs: &[u32]| {
            vs.iter()
                .for_each(|v| out.extend_from_slice(&v.to_le_bytes()))
        };
        let base = if adjust { 0 } else { prefix.len() };
        let mut out = prefix.to_vec();
        let mut offsets = Vec::new();
        for e in entries {
            offsets.push((out.len() - base) as u32);
            out.extend_from_slice(b"PK\x03\x04\x14\0");
            put16(&mut out, &[e.flags, e.method, 0, 0x21]);
            put32(&mut out, &[e.crc, e.data.len() as u32, e.size]);
            put16(&mut out, &[e.name.len() as u16, 0]);
            out.extend_from_slice(&e.name);
            out.extend_from_slice(&e.data);
        }
        let cd = out.len() - base;
        for (e, offset) in entries.iter().zip(offsets) {
            out.extend_from_slice(b"PK\x01\x02\x14\0\x14\0");
            put16(&mut out, &[e.flags, e.method, 0, 0x21]);
            put32(&mut out, &[e.crc, e.data.len() as u32, e.size]);
            put16(
                &mut out,
                &[e.name.len() as u16, e.extra.len() as u16, 0, 0, 0],
            );
            put32(&mut out, &[0, offset]); // external attributes, local header offset
            out.extend_from_slice(&e.name);
            out.extend_from_slice(&e.extra);
        }
        let cd_size = (out.len() - base - cd) as u32;
        out.extend_from_slice(b"PK\x05\x06\0\0\0\0");
        put16(&mut out, &[entries.len() as u16, entries.len() as u16]);
        put32(&mut out, &[cd_size, cd as u32]);
        out.extend_from_slice(&[0, 0]);
        out
    }

    /// An Info-ZIP Unicode Path extra field (0x7075) renaming the entry called `old` to `new`.
    fn unicode_path(old: &[u8], new: &[u8]) -> Vec<u8> {
        let mut x = 0x7075u16.to_le_bytes().to_vec();
        x.extend_from_slice(&((5 + new.len()) as u16).to_le_bytes());
        x.push(1);
        x.extend_from_slice(&crc32(old).to_le_bytes());
        x.extend_from_slice(new);
        x
    }

    #[test]
    fn an_archive_must_start_at_byte_zero() {
        let entries = [raw(b"a.content", b"{}"), raw(b"a/p.rm", b"ink")];
        let want = Ok(vec![
            ("a.content".to_owned(), b"{}".to_vec()),
            ("a/p.rm".to_owned(), b"ink".to_vec()),
        ]);
        assert_eq!(read_rmdoc(&build(&entries, b"", false)), want, "control");
        let prefix = [0x41; 4096];
        assert_eq!(
            read_rmdoc(&build(&entries, &prefix, true)),
            want,
            "offsets adjusted (zip -A)"
        );
        assert_eq!(
            read_rmdoc(&build(&entries, &prefix, false)),
            Err(FormatError::Zip),
            "unadjusted"
        );
    }

    #[test]
    fn data_descriptor_archives_read() {
        use zip::CompressionMethod::{Deflated, Stored};
        for method in [Stored, Deflated] {
            let mut w = zip::ZipWriter::new_stream(Vec::new());
            let options = zip::write::SimpleFileOptions::default().compression_method(method);
            w.start_file("doc/p.rm", options).unwrap();
            w.write_all(&[3u8; 10_000]).unwrap();
            w.start_file("doc.content", options).unwrap();
            w.write_all(b"{}").unwrap();
            let zip = w.finish().unwrap().into_inner();
            let flags = u16::from_le_bytes([zip[6], zip[7]]);
            assert_eq!(
                flags & 0x8,
                0x8,
                "{method:?}: written with data descriptors"
            );
            let want = vec![
                ("doc/p.rm".to_owned(), vec![3u8; 10_000]),
                ("doc.content".to_owned(), b"{}".to_vec()),
            ];
            assert!(read_rmdoc(&zip) == Ok(want), "{method:?}");
        }
    }

    #[test]
    fn entries_that_share_a_local_header_are_refused() {
        let pair = build(&[raw(b"a.rm", b"same"), raw(b"b.rm", b"same")], b"", false);
        assert_eq!(read_rmdoc(&pair).map(|e| e.len()), Ok(2), "control");
        // Point the second central header (local header offset at 42) at the first local header.
        let second = pair
            .windows(4)
            .enumerate()
            .filter(|(_, w)| w == CENTRAL)
            .nth(1)
            .unwrap()
            .0;
        let mut shared = pair;
        shared[second + 42..second + 46].copy_from_slice(&0u32.to_le_bytes());
        assert_eq!(read_rmdoc(&shared), Err(FormatError::Zip));
    }

    #[test]
    fn directory_entries_must_be_empty() {
        let p = raw(b"p.rm", b"1");
        let read = |entries: &[Raw]| read_rmdoc(&build(entries, b"", false)).map(|e| e.len());
        assert_eq!(
            read(&[raw(b"doc/", b""), p.clone()]),
            Ok(1),
            "an empty directory is skipped"
        );
        // An empty deflate stream (zlib's `03 00`): how Java's ZipOutputStream writes directories.
        let deflated = Raw {
            method: 8,
            data: vec![3, 0],
            crc: 0,
            size: 0,
            ..raw(b"doc/", b"")
        };
        assert_eq!(
            read(&[deflated, p.clone()]),
            Ok(1),
            "an empty deflated directory"
        );
        for dir in [b"doc/".as_slice(), b"doc\\"] {
            let carrying = [raw(dir, b"hidden bytes"), p.clone()];
            assert_eq!(read(&carrying), Err(FormatError::Zip), "{dir:?} with data");
        }
        let claims_empty = Raw {
            size: 0,
            crc: 0,
            ..raw(b"doc/", b"hidden bytes")
        };
        assert_eq!(
            read(&[claims_empty, p.clone()]),
            Err(FormatError::Zip),
            "stored bytes, size 0"
        );
        let mut renamed = raw(b"abc.rm", b"hidden bytes");
        renamed.extra = unicode_path(b"abc.rm", b"abc.r/");
        assert_eq!(
            read(&[renamed, p]),
            Err(FormatError::Zip),
            "renamed to a directory"
        );
    }

    /// Reads a one-entry archive whose name is `name` with general-purpose `flags`.
    fn one_named(name: &[u8], flags: u16) -> Result<Vec<(String, Vec<u8>)>, FormatError> {
        read_rmdoc(&build(
            &[Raw {
                flags,
                ..raw(name, b"1")
            }],
            b"",
            false,
        ))
    }

    #[test]
    fn a_name_flagged_utf8_must_be_utf8() {
        // 0x82 is é in CP437 (no UTF-8 flag, bit 11), and invalid as UTF-8.
        let e_acute = Ok(vec![("é.rm".to_owned(), b"1".to_vec())]);
        assert_eq!(one_named(b"\x82.rm", 0), e_acute, "CP437");
        assert_eq!(
            one_named("é.rm".as_bytes(), 0x800),
            e_acute,
            "flagged UTF-8, and UTF-8"
        );
        assert_eq!(
            one_named(b"\x82.rm", 0x800),
            Err(FormatError::Zip),
            "flagged, but not"
        );
    }

    #[test]
    fn names_have_no_control_characters() {
        for bad in [
            "a\nb.rm",
            "\u{1b}[2J.rm",
            "tab\t.rm",
            "del\u{7f}.rm",
            "nel\u{85}.rm",
            "\u{9f}.rm",
        ] {
            assert_eq!(
                one_named(bad.as_bytes(), 0x800),
                Err(FormatError::Zip),
                "{bad:?}"
            );
            assert_eq!(
                write_rmdoc(&[(bad.to_owned(), vec![1])]),
                Err(FormatError::Zip),
                "{bad:?}"
            );
        }
        assert_eq!(
            one_named("nbsp\u{a0}.rm".as_bytes(), 0x800).map(|e| e.len()),
            Ok(1),
            "control"
        );
    }

    #[test]
    fn no_file_is_also_a_folder() {
        let files = |names: &[&str]| -> Vec<(String, Vec<u8>)> {
            names
                .iter()
                .map(|n| (n.to_string(), b"1".to_vec()))
                .collect()
        };
        for pair in [["a", "a/b"], ["a/b", "a"], ["x/a", "x/a/b/c"]] {
            assert_eq!(
                write_rmdoc(&files(&pair)),
                Err(FormatError::Zip),
                "{pair:?}"
            );
            let entries: Vec<Raw> = pair.iter().map(|n| raw(n.as_bytes(), b"1")).collect();
            assert_eq!(
                read_rmdoc(&build(&entries, b"", false)),
                Err(FormatError::Zip),
                "{pair:?}"
            );
        }
        let dir_beside_file = build(&[raw(b"a/", b""), raw(b"a", b"1")], b"", false);
        assert_eq!(
            read_rmdoc(&dir_beside_file),
            Err(FormatError::Zip),
            "directory a/ and file a"
        );
        let siblings = write_rmdoc(&files(&["a", "ab/c", "a.content", "b/a"])).unwrap();
        assert_eq!(
            read_rmdoc(&siblings).map(|e| e.len()),
            Ok(4),
            "shared prefixes are fine"
        );
    }

    #[test]
    fn entries_are_written_as_unix_0644_files_on_any_host() {
        let zip = write_rmdoc(&sample()).unwrap();
        let mut archive = zip::ZipArchive::new(Cursor::new(&zip)).unwrap();
        for i in 0..archive.len() {
            let f = archive.by_index(i).unwrap();
            let got = (f.system(), f.unix_mode());
            assert_eq!(got, (zip::System::Unix, Some(0o100_644)), "{:?}", f.name());
        }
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

    /// Up to six entries with valid names (some non-ASCII, some stored by extension), none of
    /// them equal to or a folder of another, and random or repetitive bytes.
    fn any_entries() -> impl proptest::strategy::Strategy<Value = Vec<(String, Vec<u8>)>> {
        use proptest::prelude::*;
        let letter = proptest::sample::select(vec![
            'a', 'b', 'z', '0', '9', '-', '_', ' ', '.', 'é', '文', '\u{a0}',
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
            let clash = |a: &str, b: &str| a == b || b.starts_with(&format!("{a}/"));
            let mut kept: Vec<(String, Vec<u8>)> = Vec::new();
            for (name, data) in entries {
                if !kept.iter().any(|(k, _)| clash(k, &name) || clash(&name, k)) {
                    kept.push((name, data));
                }
            }
            kept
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
