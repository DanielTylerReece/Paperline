// SPDX-License-Identifier: AGPL-3.0-or-later
//! Memory bounds of the `.rmdoc` reader on hostile archives. A `.rmdoc` is a file users import,
//! so its end records, sizes and signatures are all attacker-chosen. Each test hand-assembles
//! one hostile shape and measures the reader with a counting allocator that keeps one tally per
//! thread (the harness of `vectors.rs`; a global allocator belongs to one test binary, so this
//! file carries its own).

use pl_format::ids::FormatError;
use pl_format::rmdoc::{read_rmdoc, write_rmdoc};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

/// The system allocator, counting the bytes each thread has live and the peak since a reset.
struct Counting;

thread_local! {
    static LIVE: Cell<isize> = const { Cell::new(0) };
    static PEAK: Cell<isize> = const { Cell::new(0) };
}

fn count(delta: isize) {
    // `try_with` because the allocator also runs while a thread's locals are torn down.
    let _ = LIVE.try_with(|live| {
        let now = live.get() + delta;
        live.set(now);
        let _ = PEAK.try_with(|peak| peak.set(peak.get().max(now)));
    });
}

// SAFETY: every call is forwarded unchanged to `System`; the tally is plain thread-local
// arithmetic that never allocates.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: same contract as the caller's.
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() {
            count(layout.size() as isize);
        }
        p
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: same contract as the caller's.
        let p = unsafe { System.alloc_zeroed(layout) };
        if !p.is_null() {
            count(layout.size() as isize);
        }
        p
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: same contract as the caller's.
        unsafe { System.dealloc(ptr, layout) };
        count(-(layout.size() as isize));
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: same contract as the caller's.
        let p = unsafe { System.realloc(ptr, layout, new_size) };
        if !p.is_null() {
            count(new_size as isize - layout.size() as isize);
        }
        p
    }
}

#[global_allocator]
static ALLOC: Counting = Counting;

/// Runs `f` and returns its result with the most bytes this thread had allocated at once while it
/// ran, above what was live when it started (the result's own heap is included).
fn peak_bytes<R>(f: impl FnOnce() -> R) -> (R, usize) {
    let base = LIVE.with(Cell::get);
    PEAK.with(|p| p.set(base));
    let r = f();
    let peak = PEAK.with(Cell::get);
    (r, usize::try_from(peak - base).unwrap_or(0))
}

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
    // Its entry counts read as 0x0606_4b50_0606_4b50.
    assert_eq!(r, Err(FormatError::TooLarge));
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
