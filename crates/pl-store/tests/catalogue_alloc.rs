// SPDX-License-Identifier: AGPL-3.0-or-later
//! Allocation bounds of the catalogue (Task A12 review):
//! - (a) `snapshot()` allocates nothing on the caller;
//! - (b) a publish costs the same whether a document beside has 2 or 2,400 pages;
//! - (c) so does applying one small upsert beside it (only the touched row is reloaded);
//! - (d) page tags, which every snapshot clones, add allocations that grow with their number.
//!
//! Publishing runs on the store's writer thread, so (b)-(d) count what the other threads
//! allocate (`process_allocations` minus `thread_allocations`). The counts are Rust-side only:
//! bundled SQLite allocates with its own `malloc`. One test in its own binary, so nothing else
//! allocates while it measures.

#[path = "../../pl-format/tests/support/counting_alloc.rs"]
mod counting_alloc;

use counting_alloc::{
    RECENT, SLOTS, process_allocations, slot_allocations, slot_recent_sizes, this_thread_slot,
    thread_allocations,
};
use pl_format::ids::{DocId, Hash};
use pl_format::json::{Content, Metadata};
use pl_store::catalogue::{
    ContentRows, DocState, DocUpsert, GenerationChange, MetadataRows, RootRow, StoreHandle,
};
use pl_store::paths::{AccountKey, Paths};

const BIG: u128 = 1;
const SMALL: u128 = 2;
/// Not in the catalogue: a state change of it is a round trip that changes nothing.
const ABSENT: u128 = 99;

fn id(n: u128) -> DocId {
    DocId(uuid::Uuid::from_u128(n))
}

fn page_id(n: u32) -> String {
    format!("00000000-0000-4000-8000-{n:012x}")
}

fn metadata(name: &str) -> Option<MetadataRows> {
    let meta = Metadata::parse(
        format!(r#"{{"visibleName":"{name}","type":"DocumentType","parent":""}}"#).as_bytes(),
    )
    .unwrap();
    Some(MetadataRows::from(&meta))
}

/// A notebook of `pages` pages with one document tag and `page_tags` tags on its first page.
fn big(pages: u32, page_tags: u32) -> DocUpsert {
    let pages: Vec<String> = (0..pages)
        .map(|i| {
            format!(
                r#"{{"id":"{}","idx":{{"timestamp":"1:2","value":"a{i:06}"}}}}"#,
                page_id(i)
            )
        })
        .collect();
    let tags: Vec<String> = (0..page_tags)
        .map(|t| {
            format!(
                r#"{{"name":"tag {t:04}","pageId":"{}","timestamp":1}}"#,
                page_id(0)
            )
        })
        .collect();
    let content = Content::parse(
        format!(
            r#"{{"fileType":"notebook","formatVersion":2,"cPages":{{"pages":[{}]}},"tags":[{{"name":"work","timestamp":1}}],"pageTags":[{}]}}"#,
            pages.join(","),
            tags.join(",")
        )
        .as_bytes(),
    )
    .unwrap();
    DocUpsert {
        id: id(BIG),
        index_hash: Hash::of(b"big"),
        files: Vec::new(),
        metadata: metadata("Big"),
        content: Some(ContentRows::from(&content)),
        state: DocState::Ready,
        retry: None,
    }
}

fn small() -> DocUpsert {
    DocUpsert {
        id: id(SMALL),
        index_hash: Hash::of(b"small"),
        files: Vec::new(),
        metadata: metadata("Small"),
        content: None,
        state: DocState::MetadataOnly,
        retry: None,
    }
}

fn change(generation: i64, upserts: Vec<DocUpsert>) -> GenerationChange {
    GenerationChange {
        root: RootRow {
            hash: Some(Hash::of(&generation.to_le_bytes())),
            generation,
            schema: 4,
            fetched_ms: generation,
        },
        upserts,
        removed: Vec::new(),
    }
}

/// One measurement of `f`.
struct Sample {
    /// What the other threads (the store's writer, which builds every snapshot) allocated:
    /// `(allocations, bytes)`. The calling thread is left out: whether it parks on a reply, and so
    /// registers with that fresh channel (one allocation), depends on timing.
    others: (u64, u64),
    /// Every thread's own `(allocations, bytes)` delta, by slot, and its last allocation sizes
    /// once `f` returned, for telling which thread allocated an outlier's extra.
    slots: [(u64, u64); SLOTS],
    recent: [[u64; RECENT]; SLOTS],
    /// The calling thread's slot.
    mine: usize,
}

fn sampled(f: impl FnOnce()) -> Sample {
    let (all, all_bytes) = process_allocations();
    let (mine, my_bytes) = thread_allocations();
    let before = slot_allocations();
    f();
    let (all2, all_bytes2) = process_allocations();
    let (mine2, my_bytes2) = thread_allocations();
    let after = slot_allocations();
    let slots = std::array::from_fn(|s| (after[s].0 - before[s].0, after[s].1 - before[s].1));
    Sample {
        others: (
            (all2 - all) - (mine2 - mine),
            (all_bytes2 - all_bytes) - (my_bytes2 - my_bytes),
        ),
        slots,
        recent: std::array::from_fn(|s| slot_recent_sizes(s)),
        mine: this_thread_slot(),
    }
}

/// The threads that allocated during a sample: `slot N (this thread): +a allocations, +b bytes,
/// last sizes [..]`.
fn breakdown(sample: &Sample) -> String {
    let mut parts = Vec::new();
    for (s, &(n, bytes)) in sample.slots.iter().enumerate() {
        if n > 0 {
            let me = if s == sample.mine {
                " (this thread)"
            } else {
                ""
            };
            parts.push(format!(
                "slot {s}{me}: +{n} allocations, +{bytes} bytes, last sizes {:?}",
                sample.recent[s]
            ));
        }
    }
    parts.join("; ")
}

/// One publish: a state change of the small document, then a round trip that changes nothing,
/// which returns only once the writer is done with the first command and waiting again.
fn publish(store: &StoreHandle, step: u32) {
    store
        .set_doc_state(
            id(SMALL),
            DocState::Downloading {
                done: step,
                total: 1000,
            },
        )
        .unwrap();
    store.set_doc_state(id(ABSENT), DocState::Ready).unwrap();
}

/// One small upsert of the small document, then the same settling round trip.
fn small_apply(store: &StoreHandle, generation: i64) {
    store
        .apply_generation(change(generation, vec![small()]))
        .unwrap();
    store.set_doc_state(id(ABSENT), DocState::Ready).unwrap();
}

/// Samples of each cost; the smallest is the cost.
const SAMPLES: u32 = 7;
/// How far above the smallest a sample may be: the timing noise below, with room, and far less
/// than any cost that grew with pages (thousands of allocations at 2,400 pages).
const SPREAD: (u64, u64) = (4, 512);

/// The smallest `(allocations, bytes)` of `samples`. A one-time cost can land in any one sample:
/// on a loaded machine one such cost (+2 allocations, +144 bytes in about 4 runs in 10 at a load
/// average near 12) was traced to crossbeam setting up the writer thread's first wait, which
/// warm-up now takes. Such costs only add, while a cost that grew with the pages would raise
/// every sample by thousands, so the minimum is the deterministic cost.
fn least(samples: &[Sample]) -> (u64, u64) {
    samples.iter().map(|s| s.others).min().unwrap()
}

/// Every sample within `SPREAD` of the smallest: a cost paid in only some samples (every Nth
/// publish doing O(pages) work, say) would escape the minimum, but not this. A sample above the
/// smallest is printed with its per-thread breakdown (`--nocapture`), and one beyond the bound
/// fails with it.
fn check_spread(samples: &[Sample], what: &str) {
    let (n, bytes) = least(samples);
    for sample in samples {
        let (sn, sbytes) = sample.others;
        if (sn, sbytes) != (n, bytes) {
            eprintln!(
                "{what}: a sample of ({sn}, {sbytes}) against the least ({n}, {bytes}): {}",
                breakdown(sample)
            );
        }
        assert!(
            sn <= n + SPREAD.0 && sbytes <= bytes + SPREAD.1,
            "{what}: a sample of ({sn}, {sbytes}) is more than {SPREAD:?} above the least ({n}, {bytes}): {}",
            breakdown(sample)
        );
    }
}

/// What a publish and a small upsert cost beside the big document, each the least of `SAMPLES`
/// measurements taken after warming up (statement cache, thread-locals, channel wakers), every
/// sample within `SPREAD` of it.
fn costs(pages: u32, page_tags: u32) -> ((u64, u64), (u64, u64)) {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::for_tests(dir.path()).account_dir(&AccountKey::derive(
        "https://cloud.example.test",
        "user-0001",
    ));
    let store = StoreHandle::open(&paths).unwrap();
    store
        .apply_generation(change(1, vec![big(pages, page_tags), small()]))
        .unwrap();
    assert_eq!(
        store
            .snapshot()
            .docs
            .iter()
            .find(|d| d.id == id(BIG))
            .unwrap()
            .page_count,
        pages
    );
    for step in 0..4 {
        publish(&store, step);
        small_apply(&store, 2 + i64::from(step));
        // Let the writer park once: the first time it waits for a command rather than catching
        // the next one while spinning, crossbeam builds its thread's `Context` (48 bytes) and
        // grows the command channel's waker list (96 bytes). That happens once per thread, and
        // without this it fell into whichever sample a loaded machine first made the writer wait
        // in (traced: +2 allocations, +144 bytes on the writer, in run's `rx.recv()`).
        std::thread::sleep(std::time::Duration::from_millis(30));
    }
    let publishes: Vec<Sample> = (10..10 + SAMPLES)
        .map(|step| sampled(|| publish(&store, step)))
        .collect();
    let applies: Vec<Sample> = (10..10 + i64::from(SAMPLES))
        .map(|g| sampled(|| small_apply(&store, g)))
        .collect();
    let label = format!("{pages} pages, {page_tags} page tags");
    check_spread(&publishes, &format!("publish beside {label}"));
    check_spread(&applies, &format!("small upsert beside {label}"));
    (least(&publishes), least(&applies))
}

#[test]
fn snapshots_and_publishes_do_not_grow_with_pages() {
    // (a) A snapshot is an `arc-swap` load: no allocation on the calling thread.
    {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::for_tests(dir.path()).account_dir(&AccountKey::derive(
            "https://cloud.example.test",
            "user-0001",
        ));
        let store = StoreHandle::open(&paths).unwrap();
        store
            .apply_generation(change(1, vec![big(2400, 1), small()]))
            .unwrap();
        drop(store.snapshot()); // first use of this thread's arc-swap slot
        let before = thread_allocations().0;
        let snapshot = store.snapshot();
        assert_eq!(
            thread_allocations().0 - before,
            0,
            "snapshot() allocates nothing"
        );
        // Positive control: this thread's counter does see this thread's allocations.
        let before = thread_allocations().0;
        let rows = snapshot.docs.clone();
        assert!(thread_allocations().0 - before > 0);
        assert_eq!(rows.len(), 2);
    }

    // (b), (c) The same document with 2 or 2,400 pages: equal costs.
    let (publish_2, apply_2) = costs(2, 1);
    let (publish_2400, apply_2400) = costs(2400, 1);
    assert_eq!(
        publish_2, publish_2400,
        "a publish does not grow with a document's pages"
    );
    assert_eq!(
        apply_2, apply_2400,
        "a small upsert beside it does not either"
    );

    // (d) Positive control and the documented exception: page tags are cloned into every
    // snapshot, so each one adds to a publish (a name each, plus the vector holding them).
    let (publish_0, _) = costs(2, 0);
    let (publish_64, _) = costs(2, 64);
    let (publish_256, _) = costs(2, 256);
    eprintln!(
        "publish (allocations, bytes) beside 2 pages {publish_2:?}, 2,400 pages {publish_2400:?}; \
         small upsert {apply_2:?} / {apply_2400:?}; publish with 0, 64, 256 page tags \
         {publish_0:?} {publish_64:?} {publish_256:?}"
    );
    assert!(
        publish_0.0 < publish_64.0 && publish_64.0 < publish_256.0,
        "{publish_0:?} {publish_64:?} {publish_256:?}"
    );
    assert!(
        publish_256.0 - publish_0.0 >= 256,
        "at least one allocation per page tag: {publish_0:?} {publish_256:?}"
    );
    assert!(
        publish_256.1 - publish_64.1 > publish_64.1 - publish_0.1,
        "bytes grow with the tags too"
    );
}
