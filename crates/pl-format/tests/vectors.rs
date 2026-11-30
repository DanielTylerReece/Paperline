// SPDX-License-Identifier: AGPL-3.0-or-later
//! R2 §3.4 test vectors, reproduced exactly (spec §15.1). Every value was also recomputed with
//! `sha256sum` and `rhash --crc32c` when the plan was written (2026-11-29). DOC is the C0 id
//! `DOC_TEST`. The index reader's memory bounds are measured here too, with a counting
//! allocator that keeps one tally per thread, so parallel tests do not disturb each other.

use pl_format::ids::{FormatError, Hash};
use pl_format::index::{Index, Schema, check_crc32c_header, crc32c_header};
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

const MAX: usize = 64 << 20;

const DOC: &str = "11111111-2222-4333-8444-555555555555";
const CONTENT: &[u8] = b"{}";
const METADATA: &[u8] = br#"{"createdTime":"1767225600000","lastModified":"1767225600000","parent":"","pinned":false,"type":"CollectionType","visibleName":"Test"}"#;
const CONTENT_SHA: &str = "44136fa355b3678a1146ad16f7e8649e94fb4fc21fe77e8310c060f61caaff8a";
const METADATA_SHA: &str = "7bc22a055a97c1e0501160b47d9619f9ffc19d5b19f459fd565a3d075c25ab36";
const V3_DOC_NAME: &str = "2e2dd8c0b2103771c6ec4e45a3dd074c582aa1edd087d7412f338a850a6ff971";
const V4_DOC_NAME: &str = "6d52ffa8c511ed3d751adc149e5e301dffff0d6b40e829734dbc26a1ac39989a";

fn hex(h: &str) -> Hash {
    Hash::from_hex(h).unwrap()
}

fn v3_doc() -> String {
    format!("3\n{CONTENT_SHA}:0:{DOC}.content:0:2\n{METADATA_SHA}:0:{DOC}.metadata:0:134\n")
}

fn v4_doc() -> String {
    format!(
        "4\n0:{DOC}:2:136\n{CONTENT_SHA}:0:{DOC}.content:0:2\n{METADATA_SHA}:0:{DOC}.metadata:0:134\n"
    )
}

#[test]
fn crc32c_values() {
    assert_eq!(
        crc32c_header(b"123456789"),
        "crc32c=4waSgw==",
        "the CRC-32C check value 0xE3069283"
    );
    assert_eq!(crc32c_header(b""), "crc32c=AAAAAA==");
    assert_eq!(crc32c_header(CONTENT), "crc32c=KXvQqg==");
    assert_eq!(crc32c_header(METADATA), "crc32c=q+chRg==");
    assert!(check_crc32c_header("crc32c=4waSgw==", b"123456789"));
    assert!(
        check_crc32c_header("md5=AAAA, crc32c=4waSgw==", b"123456789"),
        "GCS sends several hashes in one header"
    );
    assert!(!check_crc32c_header("crc32c=4waSgw==", b"123456780"));
    assert!(!check_crc32c_header("md5=AAAA", b"123456789"));
}

#[test]
fn file_blobs_are_named_by_sha256() {
    assert_eq!(METADATA.len(), 134);
    assert_eq!(Hash::of(CONTENT), hex(CONTENT_SHA));
    assert_eq!(Hash::of(METADATA), hex(METADATA_SHA));
}

#[test]
fn a_v3_doc_index_is_named_by_hash_of_hashes_not_by_its_bytes() {
    let bytes = v3_doc();
    let index = Index::parse(bytes.as_bytes()).unwrap();
    assert_eq!(index.schema(), Schema::V3);
    assert_eq!(index.name(Schema::V3), hex(V3_DOC_NAME));
    assert_eq!(
        Hash::of(bytes.as_bytes()),
        hex("ab5338203981cf7b4a55fdb4cc11a00aef1e3beda432760000dcccd991092305")
    );
    assert_eq!(index.serialize(Schema::V3), bytes.as_bytes());
    assert!(index.verify_name(bytes.as_bytes(), &hex(V3_DOC_NAME)));
}

#[test]
fn the_v3_root() {
    let bytes = format!("3\n{V3_DOC_NAME}:80000000:{DOC}:2:136\n");
    let index = Index::parse(bytes.as_bytes()).unwrap();
    assert_eq!(
        index.name(Schema::V3),
        hex("d9dee6c719f4d08ac8b63ec8f94c50918156c953a38af0bc188681bc9d78b8ed")
    );
    // Not in R2, computed for this plan: the bytes' own sha256, which is NOT the name.
    assert_eq!(
        Hash::of(bytes.as_bytes()),
        hex("9645b86a2b3367271d91e1ad5dfd141435f34b486bf01a816c5fa0d376e7713e")
    );
}

#[test]
fn v4_indexes_are_named_by_the_sha256_of_their_bytes() {
    let doc = v4_doc();
    let index = Index::parse(doc.as_bytes()).unwrap();
    assert_eq!(index.schema(), Schema::V4);
    assert_eq!(index.name(Schema::V4), hex(V4_DOC_NAME));
    assert_eq!(Hash::of(doc.as_bytes()), hex(V4_DOC_NAME));
    let root = format!("4\n0:.:1:136\n{V4_DOC_NAME}:0:{DOC}:2:136\n");
    assert_eq!(
        Index::parse(root.as_bytes()).unwrap().name(Schema::V4),
        hex("a1d00a876eda7c3b2fd18a71201e5f607be30731b279370ff9a5213efa315d2d")
    );
    let rmapi_style = format!("4\n0:.:1:136\n{V3_DOC_NAME}:0:{DOC}:2:136\n");
    assert_eq!(
        Index::parse(rmapi_style.as_bytes())
            .unwrap()
            .name(Schema::V4),
        hex("a1450a5b272338d0eaa386b09fbe40dbed207d9ef51935a20678e1230b984c76")
    );
    assert_eq!(crc32c_header(rmapi_style.as_bytes()), "crc32c=/VYZwA==");
}

#[test]
fn the_v3_doc_index_converts_to_the_v4_vector() {
    let index = Index::parse(v3_doc().as_bytes()).unwrap();
    assert_eq!(index.serialize(Schema::V4), v4_doc().into_bytes());
    assert_eq!(index.name(Schema::V4), hex(V4_DOC_NAME));
}

#[test]
fn the_empty_v3_index_is_named_by_the_empty_sha256() {
    let index = Index::parse(b"3\n").unwrap();
    assert!(index.lines().is_empty());
    assert_eq!(index.name(Schema::V3), Hash::EMPTY_SHA256);
}

#[test]
fn an_rmfakecloud_schema_4_root_named_by_hash_of_hashes_verifies() {
    // R2 §3.3: rmfakecloud with HASH_SCHEMA_VERSION=4 writes a `4` header and summary but keeps
    // 80000000 and names the root with hash-of-hashes.
    let root = format!("4\n0:.:1:136\n{V3_DOC_NAME}:80000000:{DOC}:2:136\n");
    let index = Index::parse(root.as_bytes()).unwrap();
    let hoh = index.name(Schema::V3);
    assert_eq!(
        hoh,
        hex("d9dee6c719f4d08ac8b63ec8f94c50918156c953a38af0bc188681bc9d78b8ed")
    );
    assert!(index.verify_name(root.as_bytes(), &hoh));
    assert!(index.verify_name(root.as_bytes(), &Hash::of(root.as_bytes())));
    assert!(!index.verify_name(root.as_bytes(), &hex(V4_DOC_NAME)));
    assert_eq!(
        index.serialize(Schema::V4),
        root.as_bytes(),
        "kept byte for byte, 80000000 included"
    );
}

#[test]
fn a_crc32c_header_needs_a_crc32c_item_and_every_one_must_match() {
    let data = b"123456789";
    assert!(check_crc32c_header("crc32c=4waSgw==,crc32c=4waSgw==", data));
    assert!(
        !check_crc32c_header("crc32c=AAAAAA==, crc32c=4waSgw==", data),
        "a wrong item first"
    );
    assert!(
        !check_crc32c_header("crc32c=4waSgw==, crc32c=AAAAAA==", data),
        "a wrong item last"
    );
    assert!(!check_crc32c_header("", data));
    assert!(!check_crc32c_header("crc32c=", data));
    assert!(!check_crc32c_header("md5=4waSgw==", data));
}

#[test]
fn an_unsorted_v3_doc_index_still_has_the_vector_name() {
    let unsorted =
        format!("3\n{METADATA_SHA}:0:{DOC}.metadata:0:134\n{CONTENT_SHA}:0:{DOC}.content:0:2\n");
    let index = Index::parse(unsorted.as_bytes()).unwrap();
    assert_eq!(
        index.name(Schema::V3),
        hex(V3_DOC_NAME),
        "hash-of-hashes over the ordinal order"
    );
    assert_eq!(
        index.serialize(Schema::V3),
        v3_doc().into_bytes(),
        "serialised canonical"
    );
    assert!(index.verify_name(unsorted.as_bytes(), &hex(V3_DOC_NAME)));
}

#[test]
fn a_v3_doc_index_does_not_verify_under_other_names() {
    let bytes = v3_doc();
    let index = Index::parse(bytes.as_bytes()).unwrap();
    let mut flipped = hex(V3_DOC_NAME);
    flipped.0[31] ^= 1;
    for wrong in [
        hex(V4_DOC_NAME),
        hex(METADATA_SHA),
        Hash::EMPTY_SHA256,
        flipped,
    ] {
        assert!(!index.verify_name(bytes.as_bytes(), &wrong), "{wrong:?}");
    }
}

#[test]
fn parse_verified_checks_the_bytes_it_parsed() {
    let v3 = v3_doc();
    let v4 = v4_doc();
    assert_eq!(
        Index::parse_verified(v3.as_bytes(), &hex(V3_DOC_NAME)).unwrap(),
        Index::parse(v3.as_bytes()).unwrap()
    );
    assert_eq!(
        Index::parse_verified(v4.as_bytes(), &hex(V4_DOC_NAME))
            .unwrap()
            .schema(),
        Schema::V4
    );
    assert_eq!(
        Index::parse_verified(v3.as_bytes(), &hex(V4_DOC_NAME)),
        Err(FormatError::BadHash),
        "v3 bytes, v4 name"
    );
    assert!(
        Index::parse_verified(v4.as_bytes(), &hex(V3_DOC_NAME)).is_ok(),
        "hash-of-hashes accepted (R2 §3.3)"
    );
    let root = format!("4\n0:.:1:136\n{V4_DOC_NAME}:0:{DOC}:2:136\n");
    let root_name = hex("a1d00a876eda7c3b2fd18a71201e5f607be30731b279370ff9a5213efa315d2d");
    assert!(Index::parse_verified(root.as_bytes(), &root_name).is_ok());
    assert_eq!(
        Index::parse_verified(v4.as_bytes(), &root_name),
        Err(FormatError::BadHash),
        "another blob's name"
    );
    assert_eq!(
        Index::parse_verified(b"5\n", &Hash::EMPTY_SHA256),
        Err(FormatError::BadIndexLine { line: 1 }),
        "parse errors first"
    );
}

#[test]
#[cfg_attr(miri, ignore = "64 MiB inputs are too slow under miri")]
fn hostile_indexes_are_refused_in_bounded_memory() {
    let mut colons = b"3\n".to_vec();
    colons.extend(b":".repeat(MAX - 2));
    let mut lines = b"3\n".to_vec();
    lines.extend(b"a\n".repeat((MAX - 2) / 2));
    let mut summary = colons.clone();
    summary[0] = b'4';
    for (what, input) in [
        ("a body of colons", &colons),
        ("`a` lines", &lines),
        ("a summary of colons", &summary),
    ] {
        let (result, peak) = peak_bytes(|| Index::parse(input));
        assert_eq!(result, Err(FormatError::BadIndexLine { line: 2 }), "{what}");
        assert!(
            peak <= 4096,
            "{what}: {peak} bytes allocated while refusing a 64 MiB input"
        );
    }
}

#[test]
#[cfg_attr(miri, ignore = "a 4 MiB index is too slow under miri")]
fn a_valid_index_costs_memory_in_proportion_to_its_entries() {
    // Shortest possible entries (one-character names), the worst ratio of entries to bytes.
    let mut text = String::from("3\n");
    let mut n = 0u32;
    while text.len() < 4 << 20 {
        let name = char::from(b'a' + u8::try_from(n % 26).unwrap());
        text.push_str(&format!("{CONTENT_SHA}:0:{name}{n:x}:0:2\n"));
        n += 1;
    }
    let (index, peak) = peak_bytes(|| Index::parse(text.as_bytes()).map(|i| i.lines().len()));
    assert_eq!(index, Ok(usize::try_from(n).unwrap()));
    // About 4x when measured (2026-11-29): the parse buffer plus the final lines and raw text
    // while one becomes the other. Vec doubling can take it to about 5.3x just past a power of 2.
    let ratio = peak as f64 / text.len() as f64;
    // Positive control: the parsed form holds at least the raw text, so a ratio at or below 1 means the
    // counting allocator is not installed or not counting, and the bounds here would pass for nothing.
    assert!(ratio > 1.0, "allocator not counting: {ratio:.2}x");
    assert!(
        ratio < 6.0,
        "peak {peak} bytes for a {} byte index: {ratio:.2}x",
        text.len()
    );
}
