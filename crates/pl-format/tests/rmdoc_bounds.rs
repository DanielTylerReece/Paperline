// SPDX-License-Identifier: AGPL-3.0-or-later
//! Memory bounds of the `.rmdoc` reader on hostile archives. A `.rmdoc` is a file users import,
//! so its end records, sizes and signatures are all attacker-chosen. Each test hand-assembles
//! one hostile shape and measures the reader with the counting allocator in `support/`.

#[path = "support/counting_alloc.rs"]
mod counting_alloc;

use counting_alloc::peak_bytes;
use pl_format::ids::FormatError;
use pl_format::rmdoc::{read_rmdoc, write_rmdoc};

/// What refusing a hostile shape may cost: the reader's own fixed buffers (an 8 KiB read buffer,
/// the inflater, three 64 KiB header fields), never anything sized by the input's claims.
const HOSTILE: usize = 1 << 20;

/// zip reserves its central-directory table for the declared entry count before it reads one
/// entry. The reader caps that count at 100,000 entries (and at what the input can hold) before
/// zip runs, so this is the most the table can cost.
const TABLE: usize = 24 << 20;

const CENTRAL: &[u8; 4] = b"PK\x01\x02";
const ZIP64_END: &[u8; 4] = b"PK\x06\x06";
const LOCATOR: &[u8; 4] = b"PK\x06\x07";
const END: &[u8; 4] = b"PK\x05\x06";

/// A central directory header with every field zero (stored, no name, offset 0): 46 bytes.
fn central() -> Vec<u8> {
    let mut h = CENTRAL.to_vec();
    h.resize(46, 0);
    h
}

/// A zip32 end record with no comment.
fn end32(entries: u16, cd_size: u32, cd_offset: u32) -> Vec<u8> {
    let mut e = END.to_vec();
    e.extend_from_slice(&[0, 0, 0, 0]); // this disk, disk with the central directory
    e.extend_from_slice(&entries.to_le_bytes()); // entries on this disk
    e.extend_from_slice(&entries.to_le_bytes()); // entries
    e.extend_from_slice(&cd_size.to_le_bytes());
    e.extend_from_slice(&cd_offset.to_le_bytes());
    e.extend_from_slice(&[0, 0]); // comment length
    e
}

/// A zip64 end record placed at `at`, its locator, and a zip32 end record that defers to them.
fn end64(at: u64, entries: u64, cd_size: u64, cd_offset: u64) -> Vec<u8> {
    let mut e = ZIP64_END.to_vec();
    e.extend_from_slice(&44u64.to_le_bytes()); // size of the rest of the record
    e.extend_from_slice(&[45, 0, 45, 0]); // version made by, version needed
    e.extend_from_slice(&[0; 8]); // this disk, disk with the central directory
    e.extend_from_slice(&entries.to_le_bytes()); // entries on this disk
    e.extend_from_slice(&entries.to_le_bytes()); // entries
    e.extend_from_slice(&cd_size.to_le_bytes());
    e.extend_from_slice(&cd_offset.to_le_bytes());
    e.extend_from_slice(LOCATOR);
    e.extend_from_slice(&[0; 4]); // disk with the zip64 end record
    e.extend_from_slice(&at.to_le_bytes());
    e.extend_from_slice(&1u32.to_le_bytes()); // disks
    e.extend(end32(u16::MAX, u32::MAX, u32::MAX));
    e
}

/// A zip64 archive whose central directory declares `entries` but holds one header: zeros up to
/// a central directory that starts `entries` bytes in, then zeros up to the zip64 end record,
/// placed exactly where 46-byte headers for every declared entry would end. That satisfies every
/// consistency check zip makes before it reserves a table for `entries`.
fn zip64_claiming(entries: u64) -> Vec<u8> {
    let cd_offset = entries;
    let cd_size = entries * 46;
    let mut zip = vec![0u8; cd_offset as usize];
    zip.extend(central());
    zip.resize((cd_offset + cd_size) as usize, 0);
    let at = zip.len() as u64;
    zip.extend(end64(at, entries, cd_size, cd_offset));
    zip
}

/// Uncompressed size field of the (only) central directory header.
fn set_central_size(zip: &mut [u8], size: u32) {
    let at = zip.windows(4).position(|w| w == CENTRAL).unwrap();
    zip[at + 24..at + 28].copy_from_slice(&size.to_le_bytes());
}

/// Reads `zip`, returning the entry count (never the data, which may be large) and the peak
/// number of bytes allocated while reading. The peak is printed for `--nocapture` runs.
fn measure(what: &str, zip: &[u8]) -> (Result<usize, FormatError>, usize) {
    let (r, peak) = peak_bytes(|| read_rmdoc(zip).map(|e| e.len()));
    eprintln!(
        "{what}: {} input bytes, peak {peak} bytes, {r:?}",
        zip.len()
    );
    (r, peak)
}

#[test]
#[cfg_attr(miri, ignore = "builds megabyte inputs")]
fn a_zip64_entry_count_above_the_limit_is_refused_before_any_table_is_reserved() {
    let (r, peak) = measure("zip64 claiming 2^18 entries", &zip64_claiming(1 << 18));
    assert!(
        peak <= HOSTILE,
        "{peak} bytes allocated refusing 2^18 declared entries"
    );
    assert_eq!(r, Err(FormatError::TooLarge));
}

#[test]
#[cfg_attr(miri, ignore = "builds megabyte inputs")]
fn a_declared_entry_count_at_the_limit_costs_at_most_the_capped_table() {
    let (r, peak) = measure("zip64 claiming 100,000 entries", &zip64_claiming(100_000));
    assert!(
        peak <= TABLE,
        "{peak} bytes for a table of 100,000 declared entries"
    );
    assert_eq!(
        r,
        Err(FormatError::Zip),
        "one header where 100,000 were declared"
    );
}

#[test]
#[cfg_attr(miri, ignore = "builds megabyte inputs")]
fn a_zip32_entry_count_the_input_cannot_hold_is_refused_before_any_table_is_reserved() {
    // 65,535 declared entries in a directory declared big enough for them, but only one 46-byte
    // header after 65,535 bytes of zeros: the headers would need 3 MB, the input has 64 KiB.
    let mut zip = vec![0u8; 65_535];
    zip.extend(central());
    zip.extend(end32(u16::MAX, 65_535 * 46, 65_535));
    let (r, peak) = measure("zip32 claiming 65,535 entries", &zip);
    assert!(
        peak <= HOSTILE,
        "{peak} bytes allocated refusing 65,535 declared entries in {} bytes",
        zip.len()
    );
    assert_eq!(r, Err(FormatError::Zip));
}

#[test]
#[cfg_attr(miri, ignore = "builds megabyte inputs")]
fn a_flood_of_central_header_signatures_is_not_indexed() {
    // An end record whose central directory is "somewhere in" 4 MiB of header signatures. A
    // reader that searches for the directory caches every signature it passes.
    let mut zip = CENTRAL.repeat(1 << 20);
    zip.extend(end32(1, 0, 0));
    let (r, peak) = measure("central header signature flood", &zip);
    assert!(
        peak <= HOSTILE,
        "{peak} bytes allocated refusing a {}-byte signature flood",
        zip.len()
    );
    assert_eq!(r, Err(FormatError::Zip));
}

#[test]
#[cfg_attr(miri, ignore = "builds megabyte inputs")]
fn a_flood_of_zip64_end_record_signatures_is_not_indexed() {
    let mut zip = ZIP64_END.repeat(1 << 20);
    zip.extend_from_slice(LOCATOR);
    zip.extend_from_slice(&[0; 4]);
    zip.extend_from_slice(&0u64.to_le_bytes()); // the zip64 end record is "at" the flood's start
    zip.extend_from_slice(&1u32.to_le_bytes());
    zip.extend(end32(u16::MAX, u32::MAX, u32::MAX));
    let (r, peak) = measure("zip64 end record signature flood", &zip);
    assert!(
        peak <= HOSTILE,
        "{peak} bytes allocated refusing a {}-byte signature flood",
        zip.len()
    );
    // Its record size reads as 0x0606_4b50_0606_4b50, not 44 (no extensible data sector).
    assert_eq!(r, Err(FormatError::Zip));
}

#[test]
#[cfg_attr(miri, ignore = "builds megabyte inputs")]
fn an_overstated_size_is_refused_without_inflating_anything() {
    let mut zip = write_rmdoc(&[("zeros.rm".to_owned(), vec![0u8; 16 << 20])]).unwrap();
    set_central_size(&mut zip, (1 << 31) + 1);
    let (r, peak) = measure("16 MiB claiming 2 GiB + 1", &zip);
    assert!(
        peak <= HOSTILE,
        "{peak} bytes allocated refusing a 2 GiB claim"
    );
    assert_eq!(
        r,
        Err(FormatError::TooLarge),
        "a declared size above the 2 GiB limit"
    );
}

#[test]
#[cfg_attr(miri, ignore = "builds megabyte inputs")]
fn an_understated_bomb_stops_at_its_declared_size() {
    let mut zip = write_rmdoc(&[("zeros.rm".to_owned(), vec![0u8; 16 << 20])]).unwrap();
    set_central_size(&mut zip, 1024);
    let (r, peak) = measure("16 MiB claiming 1 KiB", &zip);
    assert!(peak <= HOSTILE, "{peak} bytes allocated for a 1 KiB claim");
    assert_eq!(r, Err(FormatError::Zip), "16 MiB that claim to be 1 KiB");
}

#[test]
#[cfg_attr(miri, ignore = "builds megabyte inputs")]
fn a_valid_archive_costs_memory_in_proportion_to_its_data() {
    // Sizes one past a power of two, so a buffer grown by doubling would end up twice the data.
    let entries: Vec<(String, Vec<u8>)> = (0..8u8)
        .map(|i| {
            let ext = if i % 2 == 0 { "rm" } else { "pdf" };
            (format!("doc/{i}.{ext}"), vec![i; (1 << 20) + 1])
        })
        .collect();
    let zip = write_rmdoc(&entries).unwrap();
    let data: usize = entries.iter().map(|(_, d)| d.len()).sum();
    let (r, peak) = peak_bytes(|| read_rmdoc(&zip));
    eprintln!("valid archive: {data} data bytes, peak {peak} bytes");
    // The result itself, one entry's read buffer while it grows, and the reader's fixed buffers.
    let bound = data + (2 << 20) + (1 << 20);
    assert!(
        peak <= bound,
        "{peak} bytes peak for {data} bytes of data (bound {bound})"
    );
    let read = r.unwrap();
    assert!(read == entries, "the archive reads back as written");
    let kept: usize = read.iter().map(|(_, d)| d.capacity()).sum();
    assert_eq!(kept, data, "the returned buffers hold no spare capacity");
}

/// `records` zip64 end records near the start of `total` bytes of zeros, each sized to end at its
/// own locator in the tail, so each one's "extensible data sector" spans most of the input. Each
/// declares one entry in a directory at offset 0 (zeros), so zip would copy the sector, fail on
/// the directory, and fall back to the next end record.
fn zip64_sector_flood(total: usize, records: usize) -> Vec<u8> {
    let tail = 42 * records; // a locator and a zip32 end record per zip64 end record
    let mut zip = vec![0u8; total - tail];
    let tail_start = zip.len();
    for i in 0..records {
        let (at, locator) = (64 + 64 * i, tail_start + 42 * i);
        let mut r = ZIP64_END.to_vec();
        r.extend_from_slice(&((locator - at - 12) as u64).to_le_bytes()); // ends at its locator
        r.extend_from_slice(&[45, 0, 45, 0]); // version made by, version needed
        r.extend_from_slice(&[0; 8]); // this disk, disk with the central directory
        r.extend_from_slice(&1u64.to_le_bytes()); // entries on this disk
        r.extend_from_slice(&1u64.to_le_bytes()); // entries
        r.extend_from_slice(&[0; 16]); // directory size and offset
        zip[at..at + r.len()].copy_from_slice(&r);
    }
    for i in 0..records {
        zip.extend_from_slice(LOCATOR);
        zip.extend_from_slice(&[0; 4]);
        zip.extend_from_slice(&((64 + 64 * i) as u64).to_le_bytes());
        zip.extend_from_slice(&1u32.to_le_bytes());
        zip.extend(end32(u16::MAX, u32::MAX, u32::MAX));
    }
    assert_eq!(zip.len(), total);
    zip
}

#[test]
#[cfg_attr(miri, ignore = "builds megabyte inputs")]
fn a_zip64_end_record_with_an_extensible_data_sector_is_refused_before_it_is_copied() {
    let (r, peak) = measure(
        "zip64 end record with a 4 MiB sector",
        &zip64_sector_flood(4 << 20, 1),
    );
    assert!(
        peak <= HOSTILE,
        "{peak} bytes allocated refusing a 4 MiB sector"
    );
    assert_eq!(r, Err(FormatError::Zip));
}

#[test]
#[cfg_attr(miri, ignore = "builds megabyte inputs")]
fn a_flood_of_zip64_end_records_with_sectors_is_refused_at_once() {
    let zip = zip64_sector_flood(2 << 20, 1500);
    let started = std::time::Instant::now();
    let (r, peak) = measure("1,500 zip64 end records with 2 MiB sectors", &zip);
    eprintln!("  refused in {:?}", started.elapsed());
    assert!(
        peak <= HOSTILE,
        "{peak} bytes allocated refusing 1,500 sectors"
    );
    assert_eq!(r, Err(FormatError::Zip));
}

/// `copies` central directory entries (`00.rm`, `01.rm`, …) that all point at the one local
/// header holding `data` deflated, so the archive stays the size of one entry.
fn overlapping(copies: usize, data: &[u8]) -> Vec<u8> {
    let one = write_rmdoc(&[("00.rm".to_owned(), data.to_vec())]).unwrap();
    let end = one.len() - 22;
    let cd = u32::from_le_bytes(one[end + 16..end + 20].try_into().unwrap()) as usize;
    let record = &one[cd..end];
    let mut zip = one[..cd].to_vec();
    for i in 0..copies {
        let mut r = record.to_vec();
        let at = r.windows(5).position(|w| w == b"00.rm").unwrap();
        r[at..at + 5].copy_from_slice(format!("{i:02}.rm").as_bytes());
        zip.extend(r);
    }
    let cd_size = (zip.len() - cd) as u32;
    zip.extend(end32(copies as u16, cd_size, cd as u32));
    zip
}

#[test]
#[cfg_attr(miri, ignore = "builds megabyte inputs")]
fn entries_that_share_their_data_are_refused_before_inflating() {
    let zip = overlapping(16, &vec![0u8; 1 << 20]);
    assert_eq!(
        read_rmdoc(&overlapping(1, b"ink")).map(|e| e.len()),
        Ok(1),
        "control: one copy"
    );
    let (r, peak) = measure("16 entries sharing one 1 MiB deflate stream", &zip);
    assert!(
        peak <= HOSTILE,
        "{peak} bytes allocated for {} input bytes",
        zip.len()
    );
    assert_eq!(r, Err(FormatError::Zip));
}
