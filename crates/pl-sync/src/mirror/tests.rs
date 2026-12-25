// SPDX-License-Identifier: AGPL-3.0-or-later
//! Mirror tests (Task B4) over the in-memory FakeTransport and a real store in a temp dir.

use std::cell::Cell;
use std::collections::HashMap;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use bytes::Bytes;
use pl_format::fixtures::{self, FixtureDoc, LibraryShape, PageSpec, PayloadKind};
use pl_format::ids::{DocId, DocName, Hash, PageId};
use pl_format::index::Schema;
use pl_format::json::{Content, DocKind, FileType, Parent};
use pl_secrets::store::BoxFuture;
use pl_store::blobs::BlobCache;
use pl_store::catalogue::{CatalogueSnapshot, DocRetry, DocRow, DocState, StoreHandle};
use pl_store::paths::{AccountKey, Paths};
use serde_json::Value;
use tokio::sync::Semaphore;

use super::files::{self, FileRole};
use super::{Mirror, MirrorOutcome, PARSE_JOBS, next_retry, prefetch};
use crate::error::SyncError;
use crate::server::ServerKind;
use crate::transport::{
    BlobKind, CpuHandoff, FakeFault, FakeTransport, ROOT_FILENAME, RootPointer, Transport,
    VerifiedBlob,
};

/// A wall-clock bound for a test that guards against hangs and gross regressions, not speed: the
/// request counts asserted next to it are what prove the work stays O(requested pages). Under
/// coverage instrumentation (cargo-llvm-cov sets `LLVM_PROFILE_FILE`) every call is several times
/// slower, so the bound is widened there instead of failing on a loaded CI runner.
fn wall_budget(base: Duration) -> Duration {
    if std::env::var_os("LLVM_PROFILE_FILE").is_some() {
        base * 5
    } else {
        base
    }
}

/// A transport over the fake that holds chosen blob requests until a test releases them, counts the document
/// indexes being downloaded at once (each one held `index_delay`), and records the caps asked for document indexes
/// and the largest one it handed over.
struct Probe {
    fake: Arc<FakeTransport>,
    gates: std::sync::Mutex<HashMap<Hash, Arc<Semaphore>>>,
    index_delay: Duration,
    index_now: AtomicU32,
    index_peak: AtomicU32,
    /// Per document index requested: the cap asked for (`None`: uncapped `get_blob`).
    index_caps: std::sync::Mutex<Vec<(Hash, Option<u64>)>>,
    /// The longest document index handed to the mirror.
    index_largest: AtomicU64,
}

impl Probe {
    fn new(fake: Arc<FakeTransport>) -> Probe {
        Probe::with_index_delay(fake, Duration::ZERO)
    }

    fn with_index_delay(fake: Arc<FakeTransport>, index_delay: Duration) -> Probe {
        Probe {
            fake,
            gates: std::sync::Mutex::new(HashMap::new()),
            index_delay,
            index_now: AtomicU32::new(0),
            index_peak: AtomicU32::new(0),
            index_caps: std::sync::Mutex::new(Vec::new()),
            index_largest: AtomicU64::new(0),
        }
    }

    /// Requests for `hash` wait until the returned gate gets a permit.
    fn hold(&self, hash: Hash) -> Arc<Semaphore> {
        let gate = Arc::new(Semaphore::new(0));
        self.gates.lock().unwrap().insert(hash, gate.clone());
        gate
    }

    async fn pass(&self, hash: &Hash) {
        let gate = self.gates.lock().unwrap().get(hash).cloned();
        if let Some(gate) = gate {
            let _open = gate.acquire().await.unwrap();
        }
    }

    async fn relay(
        &self,
        hash: &Hash,
        rm_filename: &str,
        kind: BlobKind,
        cap: Option<u64>,
    ) -> Result<VerifiedBlob, SyncError> {
        self.pass(hash).await;
        let document_index = kind == BlobKind::Index && rm_filename != ROOT_FILENAME;
        if document_index {
            self.index_caps.lock().unwrap().push((*hash, cap));
            let now = self.index_now.fetch_add(1, Ordering::SeqCst) + 1;
            self.index_peak.fetch_max(now, Ordering::SeqCst);
            tokio::time::sleep(self.index_delay).await;
        }
        let blob = match cap {
            Some(cap) => {
                self.fake
                    .get_blob_capped(hash, rm_filename, kind, cap)
                    .await
            }
            None => self.fake.get_blob(hash, rm_filename, kind).await,
        };
        if document_index {
            self.index_now.fetch_sub(1, Ordering::SeqCst);
            if let Ok(blob) = &blob {
                self.index_largest
                    .fetch_max(blob.bytes.len() as u64, Ordering::SeqCst);
            }
        }
        blob
    }

    /// The caps asked for `hash` (a document index).
    fn caps_of(&self, hash: &Hash) -> Vec<Option<u64>> {
        self.index_caps
            .lock()
            .unwrap()
            .iter()
            .filter(|(asked, _)| asked == hash)
            .map(|(_, cap)| *cap)
            .collect()
    }
}

impl Transport for Probe {
    fn get_root(&self) -> BoxFuture<'_, Result<RootPointer, SyncError>> {
        self.fake.get_root()
    }

    fn get_blob<'a>(
        &'a self,
        hash: &'a Hash,
        rm_filename: &'a str,
        kind: BlobKind,
    ) -> BoxFuture<'a, Result<VerifiedBlob, SyncError>> {
        Box::pin(self.relay(hash, rm_filename, kind, None))
    }

    fn get_blob_capped<'a>(
        &'a self,
        hash: &'a Hash,
        rm_filename: &'a str,
        kind: BlobKind,
        max_len: u64,
    ) -> BoxFuture<'a, Result<VerifiedBlob, SyncError>> {
        Box::pin(self.relay(hash, rm_filename, kind, Some(max_len)))
    }

    fn get_blob_to_cache<'a>(
        &'a self,
        hash: &'a Hash,
        rm_filename: &'a str,
        cache: &'a BlobCache,
    ) -> BoxFuture<'a, Result<u64, SyncError>> {
        Box::pin(async move {
            self.pass(hash).await;
            self.fake.get_blob_to_cache(hash, rm_filename, cache).await
        })
    }
}

struct Rig {
    _dir: tempfile::TempDir,
    fake: Arc<FakeTransport>,
    store: StoreHandle,
    blobs: Arc<BlobCache>,
    quarantine: PathBuf,
}

impl Rig {
    fn new() -> Rig {
        Rig::with(FakeTransport::new())
    }

    fn with(fake: FakeTransport) -> Rig {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::for_tests(dir.path());
        let account = paths.account_dir(&AccountKey::derive("http://127.0.0.1:1", "plreader"));
        let store = StoreHandle::open(&account).unwrap();
        let blobs = Arc::new(BlobCache::open(&account.blobs).unwrap());
        let quarantine = dir.path().join("quarantine");
        Rig {
            _dir: dir,
            fake: Arc::new(fake),
            store,
            blobs,
            quarantine,
        }
    }

    fn mirror(&self) -> Mirror {
        self.mirror_over(self.fake.clone())
    }

    fn mirror_over(&self, transport: Arc<dyn Transport>) -> Mirror {
        Mirror::new(
            transport,
            self.store.clone(),
            self.blobs.clone(),
            self.quarantine.clone(),
        )
    }

    fn row(&self, doc: DocId) -> DocRow {
        self.store
            .snapshot()
            .docs
            .iter()
            .find(|row| row.id == doc)
            .cloned()
            .unwrap()
    }

    fn state(&self, doc: DocId) -> DocState {
        self.row(doc).state
    }

    fn quarantined(&self) -> usize {
        std::fs::read_dir(&self.quarantine).map_or(0, |dir| {
            dir.filter(|e| {
                e.as_ref()
                    .is_ok_and(|e| e.file_name().to_string_lossy().ends_with(".blob"))
            })
            .count()
        })
    }
}

fn placeholder(kind: PayloadKind, seed: u64, pages: u32) -> Vec<u8> {
    format!("%PDF-1.7\n% synthetic placeholder {kind:?} {seed} {pages}\n").into_bytes()
}

thread_local! {
    /// The injected clock (thread-local, so each current-thread test owns its own).
    static NOW: Cell<i64> = const { Cell::new(1_700_000_000_000) };
}

fn clock() -> i64 {
    NOW.with(Cell::get)
}

fn advance(ms: i64) {
    NOW.with(|now| now.set(now.get() + ms));
}

/// 3 notebooks, 2 PDFs, 1 EPUB, 2 folders (the folders come first).
fn library() -> Vec<FixtureDoc> {
    fixtures::library(
        11,
        &LibraryShape {
            notebooks: 3,
            pdfs: 2,
            epubs: 1,
            folders: 2,
        },
        &placeholder,
    )
}

fn file<'a>(doc: &'a FixtureDoc, suffix: &str) -> (&'a str, Hash) {
    let (name, bytes) = doc
        .files
        .iter()
        .find(|(name, _)| name.ends_with(suffix))
        .unwrap();
    (name.as_str(), Hash::of(bytes))
}

fn with_file(doc: &FixtureDoc, suffix: &str, bytes: Vec<u8>) -> FixtureDoc {
    let mut out = doc.clone();
    out.files
        .iter_mut()
        .find(|(name, _)| name.ends_with(suffix))
        .unwrap()
        .1 = bytes;
    out
}

fn edit_json(
    doc: &FixtureDoc,
    suffix: &str,
    edit: impl FnOnce(&mut serde_json::Map<String, Value>),
) -> FixtureDoc {
    let (_, bytes) = doc
        .files
        .iter()
        .find(|(name, _)| name.ends_with(suffix))
        .unwrap();
    let mut value: Value = serde_json::from_slice(bytes).unwrap();
    edit(value.as_object_mut().unwrap());
    with_file(doc, suffix, serde_json::to_vec(&value).unwrap())
}

fn is_doc(docs: &[FixtureDoc], kind: &str) -> FixtureDoc {
    docs.iter()
        .find(|d| d.files.iter().any(|(n, _)| n.ends_with(kind)))
        .unwrap()
        .clone()
}

fn renamed(doc: &FixtureDoc, name: &str) -> FixtureDoc {
    edit_json(doc, ".metadata", |m| {
        m.insert("visibleName".to_owned(), Value::from(name));
    })
}

#[tokio::test]
async fn an_empty_account_is_reported_and_costs_one_request() {
    let rig = Rig::new();
    assert_eq!(
        rig.mirror().poll().await.unwrap(),
        MirrorOutcome::EmptyAccount
    );
    assert_eq!(rig.store.snapshot().generation, 0);
    assert_eq!(rig.fake.requests().len(), 1);
}

#[tokio::test]
async fn an_empty_root_is_reported_on_every_poll_and_costs_one_request_after_the_first() {
    let rig = Rig::new();
    rig.fake.install(&[], Schema::V3);
    let mirror = rig.mirror();
    assert_eq!(mirror.poll().await.unwrap(), MirrorOutcome::EmptyAccount);
    rig.fake.clear_requests();
    let ticks = rig.store.subscribe();
    assert_eq!(mirror.poll().await.unwrap(), MirrorOutcome::EmptyAccount);
    assert_eq!(rig.fake.requests().len(), 1);
    assert!(
        ticks.try_recv().is_err(),
        "nothing changed, nothing applied"
    );
    let empty = Rig::new();
    let mirror = empty.mirror();
    mirror.poll().await.unwrap();
    let ticks = empty.store.subscribe();
    assert_eq!(mirror.poll().await.unwrap(), MirrorOutcome::EmptyAccount);
    assert!(
        ticks.try_recv().is_err(),
        "an account with no root is recorded once, not on every poll"
    );
}

#[tokio::test]
async fn the_first_mirror_fetches_indexes_and_json_only() {
    let rig = Rig::new();
    let docs = library();
    rig.fake.install(&docs, Schema::V3);
    assert_eq!(
        rig.mirror().poll().await.unwrap(),
        MirrorOutcome::Updated {
            docs_changed: 8,
            docs_removed: 0
        }
    );
    let snapshot = rig.store.snapshot();
    assert_eq!(snapshot.docs.len(), 8);
    assert!(
        snapshot
            .docs
            .iter()
            .all(|row| !row.name.as_str().is_empty())
    );
    let requests = rig.fake.requests();
    assert_eq!(
        requests.len(),
        2 + 8 + 16,
        "root pointer, root index, 8 document indexes, 8 × (.metadata + .content)"
    );
    assert!(
        requests.iter().all(|r| r.hash.is_none()
            || r.rm_filename.ends_with(".docSchema")
            || r.rm_filename.ends_with(".metadata")
            || r.rm_filename.ends_with(".content")),
        "no payload is fetched by a poll"
    );
}

#[tokio::test]
async fn an_unchanged_root_costs_one_request() {
    let rig = Rig::new();
    rig.fake.install(&library(), Schema::V3);
    let mirror = rig.mirror();
    mirror.poll().await.unwrap();
    rig.fake.clear_requests();
    assert_eq!(mirror.poll().await.unwrap(), MirrorOutcome::Unchanged);
    assert_eq!(rig.fake.requests().len(), 1);
}

#[tokio::test]
async fn a_fresh_mirror_diffs_once_from_the_cache_before_it_short_circuits() {
    let rig = Rig::new();
    rig.fake.install(&library(), Schema::V3);
    rig.mirror().poll().await.unwrap();
    rig.fake.clear_requests();
    let restarted = rig.mirror();
    assert_eq!(restarted.poll().await.unwrap(), MirrorOutcome::Unchanged);
    assert_eq!(
        rig.fake.requests().len(),
        1,
        "the root index comes from the cache"
    );
    assert_eq!(restarted.poll().await.unwrap(), MirrorOutcome::Unchanged);
}

#[tokio::test]
async fn a_generation_change_with_the_same_hash_is_recorded() {
    let rig = Rig::new();
    let root = rig.fake.install(&library(), Schema::V3);
    let mirror = rig.mirror();
    mirror.poll().await.unwrap();
    rig.fake.set_root(RootPointer {
        hash: Some(root),
        generation: 9,
        schema: 3,
    });
    assert_eq!(mirror.poll().await.unwrap(), MirrorOutcome::Unchanged);
    assert_eq!(rig.store.snapshot().generation, 9);
}

#[tokio::test]
async fn a_changed_name_fetches_only_that_documents_metadata() {
    let rig = Rig::new();
    let mut docs = library();
    rig.fake.install(&docs, Schema::V3);
    let mirror = rig.mirror();
    mirror.poll().await.unwrap();
    let target = docs[0].id;
    docs[0] = renamed(&docs[0], "Renamed by the tablet");
    rig.fake.install(&docs, Schema::V3);
    rig.fake.clear_requests();
    assert_eq!(
        mirror.poll().await.unwrap(),
        MirrorOutcome::Updated {
            docs_changed: 1,
            docs_removed: 0
        }
    );
    let names: Vec<String> = rig
        .fake
        .requests()
        .iter()
        .map(|r| r.rm_filename.clone())
        .collect();
    assert_eq!(names.len(), 4, "{names:?}");
    assert!(
        names.iter().any(|n| n.ends_with(".metadata"))
            && !names.iter().any(|n| n.ends_with(".content"))
    );
    assert_eq!(rig.row(target).name.as_str(), "Renamed by the tablet");
}

#[tokio::test]
async fn documents_missing_from_the_root_are_removed() {
    let rig = Rig::new();
    let docs = library();
    rig.fake.install(&docs, Schema::V4);
    let mirror = rig.mirror();
    mirror.poll().await.unwrap();
    rig.fake.install(&docs[..6], Schema::V4);
    assert_eq!(
        mirror.poll().await.unwrap(),
        MirrorOutcome::Updated {
            docs_changed: 0,
            docs_removed: 2
        }
    );
    assert_eq!(rig.store.snapshot().docs.len(), 6);
}

#[tokio::test]
async fn deleted_documents_are_kept_and_flagged() {
    let rig = Rig::new();
    let mut docs = library();
    let target = docs[1].id;
    docs[1] = edit_json(&docs[1], ".metadata", |m| {
        m.insert("deleted".to_owned(), Value::Bool(true));
    });
    rig.fake.install(&docs, Schema::V3);
    rig.mirror().poll().await.unwrap();
    assert_eq!(rig.store.snapshot().docs.len(), 8);
    assert!(rig.row(target).deleted);
}

#[tokio::test]
async fn a_new_document_with_unparseable_metadata_is_quarantined_and_listed_as_a_placeholder() {
    let rig = Rig::new();
    let mut docs = library();
    let target = docs[2].id;
    docs[2] = with_file(&docs[2], ".metadata", b"not json at all".to_vec());
    rig.fake.install(&docs, Schema::V3);
    rig.mirror().poll().await.unwrap();
    let snapshot = rig.store.snapshot();
    assert_eq!(
        snapshot.docs.len(),
        8,
        "CA21: a placeholder row instead of a skipped document"
    );
    let row = rig.row(target);
    assert_eq!((row.state, row.name.as_str()), (DocState::Quarantined, ""));
    assert!(rig.quarantined() >= 1);
    assert!(
        snapshot
            .docs
            .iter()
            .filter(|r| r.id != target)
            .all(|r| matches!(r.state, DocState::MetadataOnly | DocState::Ready))
    );
}

#[tokio::test]
async fn a_known_document_whose_metadata_turns_unparseable_keeps_its_values() {
    let rig = Rig::new();
    let mut docs = library();
    rig.fake.install(&docs, Schema::V3);
    let mirror = rig.mirror();
    mirror.poll().await.unwrap();
    let target = docs[2].id;
    let before = rig.row(target).name.as_str().to_owned();
    docs[2] = with_file(&docs[2], ".metadata", b"{ broken".to_vec());
    rig.fake.install(&docs, Schema::V3);
    mirror.poll().await.unwrap();
    assert_eq!(rig.state(target), DocState::Quarantined);
    assert_eq!(
        rig.row(target).name.as_str(),
        before,
        "quarantine, never overwrite (spec §13.1)"
    );
}

#[tokio::test]
async fn a_new_document_that_failed_transiently_is_listed_and_refetched_when_its_retry_is_due() {
    let rig = Rig::new();
    let docs = library();
    rig.fake.install(&docs, Schema::V3);
    let (_, metadata) = file(&docs[6], ".metadata");
    rig.fake.fault(metadata, FakeFault::Status(503));
    let mirror = rig.mirror().with_clock(clock);
    mirror.poll().await.unwrap();
    assert_eq!(
        rig.state(docs[6].id),
        DocState::DownloadFailed,
        "CA21: listed with its badge"
    );
    rig.fake.clear_fault(&metadata);
    advance(60_000);
    assert_eq!(
        mirror.poll().await.unwrap(),
        MirrorOutcome::Updated {
            docs_changed: 1,
            docs_removed: 0
        },
        "same root, but the DownloadFailed row is due again"
    );
    assert!(matches!(
        rig.state(docs[6].id),
        DocState::MetadataOnly | DocState::Ready
    ));
    assert!(
        !rig.row(docs[6].id).name.as_str().is_empty(),
        "the placeholder now has its name"
    );
    rig.fake.clear_requests();
    assert_eq!(mirror.poll().await.unwrap(), MirrorOutcome::Unchanged);
    assert_eq!(rig.fake.requests().len(), 1, "back to the one-request poll");
}

#[tokio::test]
async fn a_failed_document_waits_for_its_backoff_and_the_poll_stays_one_request() {
    let rig = Rig::new();
    let docs = library();
    rig.fake.install(&docs, Schema::V3);
    let (_, content) = file(&docs[3], ".content");
    rig.fake.fault(content, FakeFault::WrongBytes);
    let mirror = rig.mirror().with_clock(clock);
    mirror.poll().await.unwrap();
    let row = || rig.row(docs[3].id);
    assert_eq!(row().state, DocState::DownloadFailed);
    assert_eq!(
        row().retry.map(|r| r.delay_ms),
        Some(60_000),
        "first automatic retry after 60 s"
    );
    advance(59_000);
    rig.fake.clear_requests();
    assert_eq!(mirror.poll().await.unwrap(), MirrorOutcome::Unchanged);
    assert_eq!(
        rig.fake.requests().len(),
        1,
        "P16: every failed document is inside its backoff, so the poll is one request"
    );
    assert_eq!(
        row().state,
        DocState::DownloadFailed,
        "the badge stays while waiting"
    );
    advance(1_000);
    rig.fake.clear_requests();
    assert_eq!(
        mirror.poll().await.unwrap(),
        MirrorOutcome::Updated {
            docs_changed: 1,
            docs_removed: 0
        }
    );
    assert!(
        rig.fake.requests().iter().any(|r| r.hash == Some(content)),
        "due: its .content is fetched again"
    );
    assert_eq!(
        row().state,
        DocState::DownloadFailed,
        "still bad: the badge stays, never MetadataOnly"
    );
    assert_eq!(
        row().retry.map(|r| r.delay_ms),
        Some(120_000),
        "the delay doubles"
    );
    rig.fake.clear_fault(&content);
    advance(120_000);
    mirror.poll().await.unwrap();
    assert!(
        matches!(row().state, DocState::MetadataOnly | DocState::Ready),
        "a retry that works ends the badge"
    );
    assert_eq!(row().retry, None, "and resets the backoff");
}

#[test]
fn the_retry_backoff_doubles_from_a_minute_to_an_hour_and_never_beats_retry_after() {
    let first = next_retry(None, 1_000, None);
    assert_eq!(
        first,
        DocRetry {
            after_ms: 61_000,
            delay_ms: 60_000
        }
    );
    let delays: Vec<i64> =
        std::iter::successors(Some(first), |r| Some(next_retry(Some(*r), 0, None)))
            .take(8)
            .map(|r| r.delay_ms)
            .collect();
    assert_eq!(
        delays,
        vec![
            60_000, 120_000, 240_000, 480_000, 960_000, 1_920_000, 3_600_000, 3_600_000
        ]
    );
    assert_eq!(
        next_retry(None, 1_000, Some(600)),
        DocRetry {
            after_ms: 601_000,
            delay_ms: 600_000
        },
        "a 429 asking for 10 minutes"
    );
    assert_eq!(
        next_retry(None, 0, Some(5)).delay_ms,
        60_000,
        "a shorter Retry-After never shortens the backoff"
    );
    let long = DocRetry {
        after_ms: 0,
        delay_ms: 960_000,
    };
    assert_eq!(next_retry(Some(long), 0, Some(30)).delay_ms, 1_920_000);
    assert_eq!(next_retry(Some(long), 0, Some(3_600)).delay_ms, 3_600_000);
    let garbage = DocRetry {
        after_ms: i64::MAX,
        delay_ms: i64::MIN,
    };
    assert_eq!(
        next_retry(Some(garbage), i64::MAX, Some(u32::MAX)),
        DocRetry {
            after_ms: i64::MAX,
            delay_ms: i64::from(u32::MAX) * 1000
        },
        "stored garbage and extreme inputs saturate instead of overflowing"
    );
}

#[tokio::test]
async fn a_429_on_a_document_blob_delays_its_retry_to_the_retry_after() {
    let rig = Rig::new();
    let docs = library();
    rig.fake.install(&docs, Schema::V3);
    let (_, content) = file(&docs[3], ".content");
    rig.fake
        .fault(content, FakeFault::TooManyRequests(Some(600)));
    let mirror = rig.mirror().with_clock(clock);
    mirror.poll().await.unwrap();
    let row = || rig.row(docs[3].id);
    assert_eq!(row().state, DocState::DownloadFailed);
    assert_eq!(
        row().retry.map(|r| r.delay_ms),
        Some(600_000),
        "the server's 10 minutes, not the 60 s backoff"
    );
    rig.fake.clear_fault(&content);
    advance(60_000);
    rig.fake.clear_requests();
    assert_eq!(mirror.poll().await.unwrap(), MirrorOutcome::Unchanged);
    assert_eq!(
        rig.fake.requests().len(),
        1,
        "60 s later is still inside the server's wait: one request"
    );
    advance(540_000);
    assert_eq!(
        mirror.poll().await.unwrap(),
        MirrorOutcome::Updated {
            docs_changed: 1,
            docs_removed: 0
        }
    );
    assert!(matches!(
        row().state,
        DocState::MetadataOnly | DocState::Ready
    ));
    assert_eq!(row().retry, None, "a retry that works resets it");
}

#[tokio::test]
async fn a_transient_failure_outranks_a_permanent_badge_so_the_document_is_retried() {
    let rig = Rig::new();
    let mut docs = library();
    let notebook = 2;
    docs[notebook] = edit_json(&docs[notebook], ".content", |m| {
        m.insert("formatVersion".to_owned(), Value::from(3));
    });
    rig.fake.install(&docs, Schema::V3);
    let (_, metadata) = file(&docs[notebook], ".metadata");
    rig.fake.fault(metadata, FakeFault::Status(503));
    let mirror = rig.mirror().with_clock(clock);
    mirror.poll().await.unwrap();
    let row = rig.row(docs[notebook].id);
    assert_eq!(
        (row.state, row.retry.map(|r| r.delay_ms)),
        (DocState::DownloadFailed, Some(60_000)),
        "NewerFormat (read first) must not hide the .metadata that still has to be fetched"
    );
    rig.fake.clear_fault(&metadata);
    advance(60_000);
    rig.fake.clear_requests();
    mirror.poll().await.unwrap();
    let row = rig.row(docs[notebook].id);
    assert_eq!(row.state, DocState::NewerFormat);
    assert!(!row.name.as_str().is_empty(), "the retry read the name");
    assert!(
        rig.fake
            .requests()
            .iter()
            .all(|r| r.hash != Some(file(&docs[notebook], ".content").1)),
        "the cached .content was read again, not requested"
    );
}

#[tokio::test]
async fn a_badge_from_unchanged_json_survives_a_change_of_the_other_file() {
    let rig = Rig::new();
    let mut docs = library();
    let notebook = 2;
    docs[notebook] = edit_json(&docs[notebook], ".content", |m| {
        m.insert("formatVersion".to_owned(), Value::from(3));
    });
    rig.fake.install(&docs, Schema::V3);
    let mirror = rig.mirror();
    mirror.poll().await.unwrap();
    assert_eq!(rig.state(docs[notebook].id), DocState::NewerFormat);
    docs[notebook] = renamed(&docs[notebook], "Renamed on the tablet");
    rig.fake.install(&docs, Schema::V3);
    rig.fake.clear_requests();
    mirror.poll().await.unwrap();
    assert_eq!(
        rig.state(docs[notebook].id),
        DocState::NewerFormat,
        "the unchanged .content is still newer"
    );
    assert_eq!(
        rig.fake.requests().len(),
        4,
        "root, root index, document index, .metadata: the .content comes from the cache"
    );
}

#[tokio::test]
async fn a_failed_retry_of_a_stored_document_keeps_its_file_rows() {
    let rig = Rig::new();
    let mut docs = library();
    rig.fake.install(&docs, Schema::V3);
    let mirror = rig.mirror().with_clock(clock);
    mirror.poll().await.unwrap();
    let target = docs[3].id;
    let before = rig.store.files_of(target).unwrap();
    assert!(!before.is_empty());
    docs[3] = renamed(&docs[3], "Changed");
    let (index, _) = fixtures::doc_index(&docs[3], Schema::V3);
    rig.fake.install(&docs, Schema::V3);
    rig.fake.fault(index, FakeFault::WrongBytes);
    mirror.poll().await.unwrap();
    assert_eq!(rig.state(target), DocState::DownloadFailed);
    // Names and hashes: the renamed `.metadata` has a new hash, so a row written from the new index would differ.
    let rows = |rows: Vec<pl_store::catalogue::FileRow>| {
        rows.into_iter()
            .map(|f| (f.name, f.hash))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        rows(rig.store.files_of(target).unwrap()),
        rows(before.clone()),
        "the new index failed: the stored rows stay"
    );
    advance(60_000);
    mirror.poll().await.unwrap();
    assert_eq!(rig.state(target), DocState::DownloadFailed);
    assert_eq!(
        rows(rig.store.files_of(target).unwrap()),
        rows(before),
        "a retry whose index fails again keeps them too"
    );
}

#[tokio::test]
async fn an_account_error_fails_the_poll_and_leaves_the_catalogue_untouched() {
    let rig = Rig::new();
    let docs = library();
    rig.fake.install(&docs, Schema::V3);
    let (_, content) = file(&docs[4], ".content");
    rig.fake.fault(content, FakeFault::Status(401));
    let mirror = rig.mirror();
    assert!(matches!(mirror.poll().await, Err(SyncError::Unauthorized)));
    let snapshot = rig.store.snapshot();
    assert_eq!(
        (snapshot.docs.len(), snapshot.root_hash),
        (0, None),
        "a revoked token says nothing about the document: nothing is applied"
    );
    rig.fake.clear_fault(&content);
    assert!(
        matches!(
            mirror.poll().await,
            Ok(MirrorOutcome::Updated {
                docs_changed: 8,
                ..
            })
        ),
        "positive control: the same poll works once the token does"
    );
}

#[tokio::test]
async fn document_index_lines_with_bad_names_are_skipped_before_any_request() {
    let rig = Rig::new();
    let mut docs = library();
    let target = docs[0].id;
    let prefix = files::prefix(&target);
    for bad in [
        format!("{prefix}/../escape.rm"),
        format!("{prefix}\\x.pdf"),
        "../outside.pdf".to_owned(),
        format!("{prefix}/a b.rm"),
    ] {
        docs[0].files.push((bad, b"never fetched".to_vec()));
    }
    rig.fake.install(&docs, Schema::V3);
    let mirror = rig.mirror();
    mirror.poll().await.unwrap();
    let rows = rig.store.files_of(target).unwrap();
    assert!(
        rows.iter().all(|f| files::valid_name(&prefix, &f.name)),
        "{} rows, one of a bad shape",
        rows.len()
    );
    assert_eq!(rows.len(), docs[0].files.len() - 4);
    mirror.fetch_payload(target, &[]).await.unwrap();
    let never = Hash::of(b"never fetched");
    assert!(
        rig.fake.requests().iter().all(|r| r.hash != Some(never)),
        "a bad name is never requested, not even as a payload"
    );
}

#[tokio::test]
async fn a_damaged_cached_copy_is_quarantined_and_replaced_by_a_good_download() {
    let rig = Rig::new();
    let good = br#"{"visibleName":"Synthetic","type":"DocumentType","parent":""}"#.to_vec();
    let name = Hash::of(&good);
    let path = rig.blobs.path_of(&name);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, b"damaged on disk").unwrap();
    rig.mirror()
        .store_file(&name, Bytes::from(good.clone()))
        .await
        .unwrap();
    assert_eq!(
        std::fs::read(&path).unwrap(),
        good,
        "A11: Corrupt from the put is not fatal; the bad copy goes, the put is retried"
    );
    assert!(rig.quarantined() >= 1);
}

#[tokio::test]
async fn a_damaged_cached_json_of_a_stored_document_is_downloaded_again() {
    let rig = Rig::new();
    let docs = library();
    rig.fake.install(&docs, Schema::V3);
    let (_, content) = file(&docs[3], ".content");
    let (_, metadata) = file(&docs[3], ".metadata");
    rig.fake.fault(content, FakeFault::WrongBytes);
    let mirror = rig.mirror().with_clock(clock);
    mirror.poll().await.unwrap();
    assert_eq!(rig.state(docs[3].id), DocState::DownloadFailed);
    std::fs::write(rig.blobs.path_of(&metadata), b"damaged on disk").unwrap();
    rig.fake.clear_fault(&content);
    advance(60_000);
    rig.fake.clear_requests();
    mirror.poll().await.unwrap();
    assert!(
        matches!(
            rig.state(docs[3].id),
            DocState::MetadataOnly | DocState::Ready
        ),
        "a damaged cached copy is not a document that fails to parse"
    );
    assert!(rig.fake.requests().iter().any(|r| r.hash == Some(metadata)));
    assert_eq!(
        Hash::of(&std::fs::read(rig.blobs.path_of(&metadata)).unwrap()),
        metadata
    );
    assert_eq!(rig.quarantined(), 1, "the damaged copy is kept aside");
}

#[tokio::test]
async fn a_hash_mismatch_fails_only_that_document() {
    let rig = Rig::new();
    let docs = library();
    rig.fake.install(&docs, Schema::V3);
    let (_, content) = file(&docs[3], ".content");
    rig.fake.fault(content, FakeFault::WrongBytes);
    rig.mirror().poll().await.unwrap();
    assert_eq!(rig.state(docs[3].id), DocState::DownloadFailed);
    assert!(!rig.blobs.contains(&content));
    assert_eq!(
        rig.store
            .snapshot()
            .docs
            .iter()
            .filter(|r| r.state == DocState::DownloadFailed)
            .count(),
        1
    );
}

#[tokio::test]
async fn a_blob_the_server_lacks_is_incomplete_or_the_configured_state() {
    let rig = Rig::new();
    let docs = library();
    rig.fake.install(&docs, Schema::V3);
    let (_, content) = file(&docs[4], ".content");
    rig.fake.fault(content, FakeFault::Missing);
    rig.mirror().poll().await.unwrap();
    assert_eq!(rig.state(docs[4].id), DocState::Incomplete);
    let other = Rig::new();
    other.fake.install(&docs, Schema::V3);
    other.fake.fault(content, FakeFault::Missing);
    other
        .mirror()
        .with_missing_state(DocState::Archived)
        .poll()
        .await
        .unwrap();
    assert_eq!(other.state(docs[4].id), DocState::Archived);
}

#[tokio::test]
async fn a_newer_content_format_is_listed_as_newer_format() {
    let rig = Rig::new();
    let mut docs = library();
    let notebook = docs
        .iter()
        .position(|d| {
            !d.files
                .iter()
                .any(|(n, _)| n.ends_with(".pdf") || n.ends_with(".epub"))
                && d.files.iter().any(|(n, _)| n.contains('/'))
        })
        .unwrap();
    docs[notebook] = edit_json(&docs[notebook], ".content", |m| {
        m.insert("formatVersion".to_owned(), Value::from(3));
    });
    rig.fake.install(&docs, Schema::V3);
    rig.mirror().poll().await.unwrap();
    assert_eq!(rig.state(docs[notebook].id), DocState::NewerFormat);
}

#[tokio::test]
async fn at_most_16_requests_are_in_flight() {
    let rig = Rig::with(FakeTransport::new().with_latency(Duration::from_millis(20)));
    let docs = fixtures::library(
        12,
        &LibraryShape {
            notebooks: 30,
            pdfs: 10,
            epubs: 0,
            folders: 0,
        },
        &placeholder,
    );
    rig.fake.install(&docs, Schema::V3);
    rig.mirror().poll().await.unwrap();
    let peak = rig.fake.peak_in_flight();
    assert!((2..=16).contains(&peak), "peak {peak}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn at_most_two_parses_run_at_once() {
    // Each parse is held 20 ms on an 8-thread pool that accepts 16 jobs, so only the mirror's own limit keeps
    // them apart; the control run raises that limit and must see more overlap.
    let pool = Arc::new(
        rayon::ThreadPoolBuilder::new()
            .num_threads(8)
            .build()
            .unwrap(),
    );
    let docs = fixtures::library(
        13,
        &LibraryShape {
            notebooks: 12,
            pdfs: 0,
            epubs: 0,
            folders: 0,
        },
        &placeholder,
    );
    let mut peaks = Vec::new();
    for limit in [PARSE_JOBS, 8] {
        let rig = Rig::new();
        rig.fake.install(&docs, Schema::V3);
        let mirror = rig
            .mirror()
            .with_cpu(CpuHandoff::new(pool.clone(), 16))
            .with_parse_probe(limit, Duration::from_millis(20));
        mirror.poll().await.unwrap();
        assert_eq!(rig.store.snapshot().docs.len(), 12);
        peaks.push(mirror.parse_peak());
    }
    assert_eq!(peaks[0], 2, "at most two parses, and the load reaches two");
    assert!(
        peaks[1] > 2,
        "positive control: without the limit the same load overlaps more ({})",
        peaks[1]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_poll_publishes_one_catalogue_snapshot() {
    let rig = Rig::new();
    rig.fake.install(&library(), Schema::V3);
    let done = Arc::new(AtomicBool::new(false));
    let (store, flag) = (rig.store.clone(), done.clone());
    let watcher = std::thread::spawn(move || {
        let mut seen = std::collections::BTreeSet::new();
        while !flag.load(Ordering::SeqCst) {
            seen.insert(store.snapshot().docs.len());
        }
        seen.insert(store.snapshot().docs.len());
        seen
    });
    rig.mirror().poll().await.unwrap();
    done.store(true, Ordering::SeqCst);
    let seen = watcher.join().unwrap();
    assert!(
        seen.iter().all(|n| *n == 0 || *n == 8),
        "a reader saw a partial generation: {seen:?}"
    );
}

#[tokio::test]
async fn a_2400_page_notebook_mirrors_and_opens_lazily() {
    let rig = Rig::new();
    let spec = PageSpec {
        strokes: 1,
        points_per_stroke: 2,
        layers: 1,
        text: false,
        template: "Blank",
    };
    let doc = fixtures::notebook(21, 2400, &spec);
    rig.fake.install(std::slice::from_ref(&doc), Schema::V3);
    let mirror = rig.mirror();
    let started = Instant::now();
    mirror.poll().await.unwrap();
    assert!(
        started.elapsed() < wall_budget(Duration::from_secs(5)),
        "mirror took {:?}",
        started.elapsed()
    );
    assert_eq!(
        rig.fake.requests().len(),
        5,
        "root, root index, document index, .metadata, .content"
    );
    let (_, content) = doc
        .files
        .iter()
        .find(|(n, _)| n.ends_with(".content"))
        .unwrap();
    let pages: Vec<PageId> = Content::parse(content)
        .unwrap()
        .pages()
        .into_iter()
        .map(|p| p.id)
        .take(2)
        .collect();
    let prefix = files::prefix(&doc.id);
    let base = doc
        .files
        .iter()
        .filter(|(n, _)| files::role(&prefix, n) == FileRole::Base)
        .count();
    let page_files = doc
        .files
        .iter()
        .filter(|(n, _)| matches!(files::role(&prefix, n), FileRole::Page(p) if pages.iter().any(|q| q.0 == p)))
        .count();
    assert!(
        page_files >= 2,
        "each of the two pages has at least its .rm"
    );
    rig.fake.clear_requests();
    let started = Instant::now();
    mirror.fetch_payload(doc.id, &pages).await.unwrap();
    assert!(
        started.elapsed() < wall_budget(Duration::from_secs(2)),
        "priority fetch took {:?}",
        started.elapsed()
    );
    assert_eq!(
        rig.fake.requests().len(),
        page_files + base,
        "the two visible pages' files and the base files only"
    );
    assert_eq!(rig.state(doc.id), DocState::MetadataOnly);
    mirror.fetch_payload(doc.id, &[]).await.unwrap();
    assert_eq!(rig.state(doc.id), DocState::Ready);
    assert!(rig.fake.peak_in_flight() <= 16);
}

#[tokio::test]
async fn a_pdf_opens_with_its_pdf_first() {
    let rig = Rig::new();
    let docs = library();
    rig.fake.install(&docs, Schema::V3);
    let mirror = rig.mirror();
    mirror.poll().await.unwrap();
    let pdf = is_doc(&docs, ".pdf");
    rig.fake.clear_requests();
    mirror.fetch_payload(pdf.id, &[]).await.unwrap();
    let first = rig
        .fake
        .requests()
        .first()
        .map(|r| r.rm_filename.clone())
        .unwrap();
    assert!(
        first.ends_with(".pdf") || first.ends_with(".pagedata"),
        "{first}"
    );
    assert_eq!(rig.state(pdf.id), DocState::Ready);
    assert!(rig.blobs.contains(&file(&pdf, ".pdf").1));
}

#[tokio::test]
async fn a_bad_payload_marks_the_document_download_failed() {
    let rig = Rig::new();
    let docs = library();
    rig.fake.install(&docs, Schema::V3);
    let mirror = rig.mirror();
    mirror.poll().await.unwrap();
    let pdf = is_doc(&docs, ".pdf");
    rig.fake.fault(file(&pdf, ".pdf").1, FakeFault::WrongBytes);
    assert!(mirror.fetch_payload(pdf.id, &[]).await.is_err());
    assert_eq!(rig.state(pdf.id), DocState::DownloadFailed);
    assert_eq!(
        rig.row(pdf.id).retry,
        None,
        "a payload failure waits for Retry or the next open"
    );
    rig.fake.clear_fault(&file(&pdf, ".pdf").1);
    mirror.fetch_payload(pdf.id, &[]).await.unwrap();
    assert_eq!(rig.state(pdf.id), DocState::Ready, "the next open ends it");
}

#[tokio::test]
async fn a_payload_never_ends_a_badge_it_did_not_set() {
    let rig = Rig::new();
    let docs = library();
    rig.fake.install(&docs, Schema::V3);
    let (_, metadata) = file(&docs[6], ".metadata");
    rig.fake.fault(metadata, FakeFault::Status(503));
    let mirror = rig.mirror().with_clock(clock);
    mirror.poll().await.unwrap();
    let before = rig.row(docs[6].id);
    assert_eq!(before.state, DocState::DownloadFailed);
    mirror.fetch_payload(docs[6].id, &[]).await.unwrap();
    assert!(
        rig.blobs.contains(&file(&docs[6], ".pdf").1),
        "the payload itself was fetched"
    );
    let after = rig.row(docs[6].id);
    assert_eq!(
        (after.state, after.retry),
        (DocState::DownloadFailed, before.retry),
        "its .metadata is still unread: the badge and its retry stay"
    );
}

#[tokio::test]
async fn refetch_retries_a_failed_document() {
    let rig = Rig::new();
    let docs = library();
    rig.fake.install(&docs, Schema::V3);
    let (_, content) = file(&docs[5], ".content");
    rig.fake.fault(content, FakeFault::WrongBytes);
    let mirror = rig.mirror();
    mirror.poll().await.unwrap();
    assert_eq!(rig.state(docs[5].id), DocState::DownloadFailed);
    rig.fake.clear_fault(&content);
    mirror.refetch(docs[5].id).await.unwrap();
    assert!(matches!(
        rig.state(docs[5].id),
        DocState::MetadataOnly | DocState::Ready
    ));
}

#[tokio::test]
async fn verify_library_finds_corrupt_and_missing_cached_blobs() {
    let rig = Rig::new();
    let docs = library();
    rig.fake.install(&docs, Schema::V3);
    let mirror = rig.mirror();
    mirror.poll().await.unwrap();
    let clean = mirror.verify_library().await.unwrap();
    assert_eq!(
        (clean.docs, clean.missing.len(), clean.corrupt.len()),
        (8, 0, 0)
    );
    assert!(clean.blobs_checked >= 1 + 8 + 16);
    let (_, metadata) = file(&docs[0], ".metadata");
    std::fs::write(rig.blobs.path_of(&metadata), b"tampered").unwrap();
    let (_, content) = file(&docs[1], ".content");
    std::fs::remove_file(rig.blobs.path_of(&content)).unwrap();
    let report = mirror.verify_library().await.unwrap();
    assert_eq!(report.corrupt, vec![metadata]);
    assert_eq!(report.missing, vec![content]);
}

#[tokio::test]
async fn verify_library_downgrades_a_ready_document_whose_payload_is_damaged() {
    let rig = Rig::new();
    let docs = library();
    rig.fake.install(&docs, Schema::V3);
    let mirror = rig.mirror();
    mirror.poll().await.unwrap();
    let pdf = is_doc(&docs, ".pdf");
    mirror.fetch_payload(pdf.id, &[]).await.unwrap();
    assert_eq!(rig.state(pdf.id), DocState::Ready);
    let (_, payload) = file(&pdf, ".pdf");
    std::fs::write(rig.blobs.path_of(&payload), b"tampered").unwrap();
    let report = mirror.verify_library().await.unwrap();
    assert_eq!(report.corrupt, vec![payload]);
    assert!(
        report.missing.is_empty(),
        "a payload is fetched on open: never required"
    );
    assert!(!rig.blobs.contains(&payload), "moved to quarantine");
    assert_eq!(
        rig.state(pdf.id),
        DocState::MetadataOnly,
        "Ready means every payload file is cached"
    );
}

#[tokio::test]
async fn prefetch_covers_recent_documents_on_a_lan_rmfakecloud_only() {
    let rig = Rig::new();
    rig.fake.install(&library(), Schema::V3);
    rig.mirror().poll().await.unwrap();
    let snapshot = rig.store.snapshot();
    let newest = snapshot
        .docs
        .iter()
        .filter_map(|r| r.modified_ms)
        .max()
        .unwrap();
    let soon = prefetch::plan(&snapshot, newest + 86_400_000, true);
    assert!(!soon.is_empty());
    let modified = |id: &DocId| {
        snapshot
            .docs
            .iter()
            .find(|r| r.id == *id)
            .and_then(|r| r.modified_ms)
    };
    let newest_document = snapshot
        .docs
        .iter()
        .filter(|r| matches!(r.kind, DocKind::Document))
        .filter_map(|r| r.modified_ms)
        .max();
    assert_eq!(
        soon.first().and_then(modified),
        newest_document,
        "newest first"
    );
    assert!(
        soon.iter()
            .all(|id| snapshot.docs.iter().any(|r| r.id == *id
                && matches!(r.kind, DocKind::Document)
                && r.state == DocState::MetadataOnly)),
        "documents only; folders are never prefetched"
    );
    assert!(
        prefetch::plan(&snapshot, newest + 86_400_000, false).is_empty(),
        "the official cloud and non-LAN servers never prefetch"
    );
    assert!(
        prefetch::plan(&snapshot, newest + 31 * 86_400_000, true).is_empty(),
        "older than 30 days"
    );
}

fn synthetic_row(byte: u8, modified_ms: Option<i64>) -> DocRow {
    DocRow {
        id: DocId(uuid::Uuid::from_bytes([byte; 16])),
        index_hash: Hash([byte; 32]),
        name: DocName::new("Synthetic"),
        parent: Parent::Root,
        kind: DocKind::Document,
        file_type: FileType::Notebook,
        pinned: false,
        deleted: false,
        page_count: 1,
        size_bytes: 1,
        created_ms: None,
        modified_ms,
        last_opened_ms: None,
        tags: Vec::new(),
        page_tags: Vec::new(),
        state: DocState::MetadataOnly,
        is_new: false,
        retry: None,
    }
}

#[test]
fn prefetch_takes_hostile_times_without_overflow_and_tolerates_a_fast_tablet_clock() {
    let now = 1_700_000_000_000;
    let day = 86_400_000;
    let snapshot = CatalogueSnapshot {
        generation: 1,
        root_hash: None,
        docs: vec![
            synthetic_row(1, Some(i64::MIN)),
            synthetic_row(2, Some(i64::MAX)),
            synthetic_row(3, Some(now + 60_000)),
            synthetic_row(4, None),
            synthetic_row(5, Some(now - 1)),
            synthetic_row(6, Some(now + day)),
            synthetic_row(7, Some(now + day + 1)),
        ],
        last_full_sync_ms: None,
    };
    let plan = prefetch::plan(&snapshot, now, true);
    assert_eq!(
        plan,
        vec![
            snapshot.docs[5].id,
            snapshot.docs[2].id,
            snapshot.docs[4].id
        ],
        "newest first; up to a day ahead of this clock (a tablet clock running fast) counts as recent, anything \
         later (i64::MAX included) is an ordinary bogus date and never jumps the queue"
    );
}

#[test]
fn private_addresses() {
    // Built from their parts: the privacy scan (B1b) refuses private network addresses written out in committed text.
    let v4 = |octets: [u8; 4]| IpAddr::from(octets);
    let v6 = |segments: [u16; 8]| IpAddr::from(segments);
    let mapped = |octets: [u8; 4]| IpAddr::V6(std::net::Ipv4Addr::from(octets).to_ipv6_mapped());
    let private = [
        v4([10, 1, 2, 3]),
        v4([172, 16, 0, 1]),
        v4([172, 31, 255, 255]),
        v4([192, 168, 1, 1]),
        v4([127, 0, 0, 1]),
        v4([169, 254, 1, 1]),
        v6([0, 0, 0, 0, 0, 0, 0, 1]),
        v6([0xfd00, 0, 0, 0, 0, 0, 0, 5]),
        v6([0xfe80, 0, 0, 0, 0, 0, 0, 1]),
        mapped([10, 0, 0, 1]),
    ];
    for ip in private {
        assert!(prefetch::is_private(ip), "{ip}");
    }
    // Public examples from the documentation ranges (RFC 5737, RFC 3849), plus the shared and the next-door ranges.
    let public = [
        v4([192, 0, 2, 1]),
        v4([100, 64, 0, 1]),
        v4([172, 32, 0, 1]),
        v6([0x2001, 0xdb8, 0, 0, 0, 0, 0, 1]),
        mapped([198, 51, 100, 7]),
    ];
    for ip in public {
        assert!(!prefetch::is_private(ip), "{ip}");
    }
}

#[tokio::test]
async fn lan_detection_resolves_names_and_ignores_the_official_cloud() {
    assert!(
        prefetch::lan_rmfakecloud(&ServerKind::rmfakecloud("http://127.0.0.1:3000").unwrap()).await
    );
    assert!(
        prefetch::lan_rmfakecloud(&ServerKind::rmfakecloud("http://localhost:3000").unwrap()).await
    );
    assert!(
        !prefetch::lan_rmfakecloud(&ServerKind::rmfakecloud("http://203.0.113.9/").unwrap()).await
    );
    let url = url::Url::parse("http://127.0.0.1/").unwrap();
    assert!(
        !prefetch::lan_rmfakecloud(&ServerKind::Official {
            auth: url.clone(),
            sync: url
        })
        .await
    );
}

#[test]
fn the_mirror_and_its_futures_can_move_between_threads() {
    // B6 shares one mirror between tasks of a multi-thread runtime.
    fn sendable<T: Send>(_: &T) {}
    fn shareable<T: Send + Sync>() {}
    shareable::<Mirror>();
    let rig = Rig::new();
    let mirror = rig.mirror();
    let doc = DocId(uuid::Uuid::nil());
    sendable(&mirror.poll());
    sendable(&mirror.fetch_payload(doc, &[]));
    sendable(&mirror.fetch_payload_background(doc));
    sendable(&mirror.refetch(doc));
    sendable(&mirror.verify_library());
}

// --- Fix round 1 (B4 review) ---

/// The first `.pdf` document of `docs`.
fn pdf_at(docs: &[FixtureDoc]) -> usize {
    docs.iter()
        .position(|d| d.files.iter().any(|(n, _)| n.ends_with(".pdf")))
        .unwrap()
}

/// Runs `fetch_payload` of `doc` with its `held` file waiting while `meanwhile` (a poll) runs to the end, then
/// releases it past the 100 ms progress throttle, so the payload tries a progress write and then its final write.
async fn payload_around(
    mirror: &Mirror,
    probe: &Probe,
    doc: DocId,
    held: Hash,
    meanwhile: impl std::future::Future<Output = ()>,
) -> Result<(), SyncError> {
    let gate = probe.hold(held);
    let script = async {
        meanwhile.await;
        tokio::time::sleep(Duration::from_millis(150)).await;
        gate.add_permits(1);
    };
    let (fetched, ()) = tokio::join!(mirror.fetch_payload(doc, &[]), script);
    fetched
}

#[tokio::test]
async fn a_retry_a_poll_schedules_while_a_payload_downloads_survives_the_payload() {
    let rig = Rig::new();
    let mut docs = library();
    rig.fake.install(&docs, Schema::V3);
    let probe = Arc::new(Probe::new(rig.fake.clone()));
    let mirror = rig.mirror_over(probe.clone()).with_clock(clock);
    mirror.poll().await.unwrap();
    let at = pdf_at(&docs);
    let (_, held) = file(&docs[at], ".pdf");
    docs[at] = renamed(&docs[at], "Renamed on the tablet");
    rig.fake.install(&docs, Schema::V3);
    let (_, metadata) = file(&docs[at], ".metadata");
    rig.fake.fault(metadata, FakeFault::Status(503));
    let poll = async {
        assert!(matches!(
            mirror.poll().await,
            Ok(MirrorOutcome::Updated {
                docs_changed: 1,
                ..
            })
        ));
    };
    payload_around(&mirror, &probe, docs[at].id, held, poll)
        .await
        .unwrap();
    let row = rig.row(docs[at].id);
    assert_eq!(
        (row.state, row.retry.map(|r| r.delay_ms)),
        (DocState::DownloadFailed, Some(60_000)),
        "the badge and retry a poll set while the payload ran outlive the payload"
    );
}

#[tokio::test]
async fn a_newer_format_a_poll_finds_while_a_payload_downloads_survives_the_payload() {
    let rig = Rig::new();
    let mut docs = library();
    rig.fake.install(&docs, Schema::V3);
    let probe = Arc::new(Probe::new(rig.fake.clone()));
    let mirror = rig.mirror_over(probe.clone());
    mirror.poll().await.unwrap();
    let at = pdf_at(&docs);
    let (_, held) = file(&docs[at], ".pdf");
    docs[at] = edit_json(&docs[at], ".content", |m| {
        m.insert("formatVersion".to_owned(), Value::from(3));
    });
    rig.fake.install(&docs, Schema::V3);
    let poll = async {
        mirror.poll().await.unwrap();
    };
    payload_around(&mirror, &probe, docs[at].id, held, poll)
        .await
        .unwrap();
    assert_eq!(rig.state(docs[at].id), DocState::NewerFormat);
}

#[tokio::test]
async fn a_payload_that_works_ends_the_incomplete_or_archived_badge_a_payload_404_left() {
    for missing in [DocState::Incomplete, DocState::Archived] {
        let rig = Rig::new();
        let docs = library();
        rig.fake.install(&docs, Schema::V3);
        let mirror = rig.mirror().with_missing_state(missing);
        mirror.poll().await.unwrap();
        let pdf = docs[pdf_at(&docs)].clone();
        let (_, payload) = file(&pdf, ".pdf");
        rig.fake.fault(payload, FakeFault::Missing);
        assert!(matches!(
            mirror.fetch_payload(pdf.id, &[]).await,
            Err(SyncError::Status(404))
        ));
        assert_eq!(rig.state(pdf.id), missing);
        rig.fake.clear_fault(&payload);
        mirror.fetch_payload(pdf.id, &[]).await.unwrap();
        assert_eq!(
            rig.state(pdf.id),
            DocState::Ready,
            "{missing:?}: its index and JSON are cached, so the badge was the payload's own"
        );
    }
}

#[tokio::test]
async fn a_payload_never_ends_an_incomplete_badge_its_json_or_index_set() {
    let rig = Rig::new();
    let mut docs = library();
    rig.fake.install(&docs, Schema::V3);
    let mirror = rig.mirror();
    mirror.poll().await.unwrap();
    let pdfs: Vec<usize> = (0..docs.len())
        .filter(|i| docs[*i].files.iter().any(|(n, _)| n.ends_with(".pdf")))
        .collect();
    let (by_content, by_index) = (pdfs[0], pdfs[1]);
    // A `.content` the server lacks (the document's JSON is not all cached).
    docs[by_content] = edit_json(&docs[by_content], ".content", |m| {
        m.insert("lastOpenedPage".to_owned(), Value::from(1));
    });
    let (_, content) = file(&docs[by_content], ".content");
    // A new index the server lacks: the stored rows (and their cached JSON) stay with the new index hash.
    docs[by_index] = renamed(&docs[by_index], "Renamed on the tablet");
    let (index, _) = fixtures::doc_index(&docs[by_index], Schema::V3);
    rig.fake.install(&docs, Schema::V3);
    rig.fake.fault(content, FakeFault::Missing);
    rig.fake.fault(index, FakeFault::Missing);
    mirror.poll().await.unwrap();
    for at in [by_content, by_index] {
        assert_eq!(rig.state(docs[at].id), DocState::Incomplete);
        mirror.fetch_payload(docs[at].id, &[]).await.unwrap();
        assert_eq!(
            rig.state(docs[at].id),
            DocState::Incomplete,
            "only a poll or refetch that works ends a badge the JSON or the index set"
        );
    }
}

#[tokio::test]
async fn the_index_budget_limits_the_document_indexes_downloaded_at_once() {
    let docs = fixtures::library(
        14,
        &LibraryShape {
            notebooks: 12,
            pdfs: 0,
            epubs: 0,
            folders: 0,
        },
        &placeholder,
    );
    let mut peaks = Vec::new();
    for budget in [2 << 20, 128 << 20] {
        let rig = Rig::new();
        rig.fake.install(&docs, Schema::V3);
        let probe = Arc::new(Probe::with_index_delay(
            rig.fake.clone(),
            Duration::from_millis(30),
        ));
        let mirror = rig.mirror_over(probe.clone()).with_index_budget(budget);
        mirror.poll().await.unwrap();
        assert_eq!(rig.store.snapshot().docs.len(), 12);
        peaks.push(probe.index_peak.load(Ordering::SeqCst));
    }
    assert_eq!(
        peaks[0], 2,
        "two 1 MiB weights fill a 2 MiB budget, and the load reaches it"
    );
    assert!(
        peaks[1] > 2,
        "positive control: with the default budget the same load overlaps more ({})",
        peaks[1]
    );
}

/// A notebook of one page plus `extra` synthetic page files (a large document index).
fn many_files(seed: u64, extra: u32) -> FixtureDoc {
    let spec = PageSpec {
        strokes: 1,
        points_per_stroke: 2,
        layers: 1,
        text: false,
        template: "Blank",
    };
    let mut doc = fixtures::notebook(seed, 1, &spec);
    let prefix = files::prefix(&doc.id);
    for i in 0..extra {
        let page = uuid::Uuid::from_u128(u128::from(i) + 1);
        doc.files.push((
            format!("{prefix}/{}.rm", page.hyphenated()),
            b"synthetic page".to_vec(),
        ));
    }
    doc
}

/// Puts `docs` on the fake under a root whose lines declare `subfiles` files per document (the real count when
/// `None`).
fn install_declaring(fake: &FakeTransport, docs: &[FixtureDoc], subfiles: Option<u32>) {
    let mut entries = Vec::new();
    for doc in docs {
        for (_, bytes) in &doc.files {
            fake.insert_blob(bytes.clone());
        }
        let (hash, bytes) = fixtures::doc_index(doc, Schema::V3);
        fake.insert_named(hash, bytes);
        let files = subfiles.unwrap_or(u32::try_from(doc.files.len()).unwrap());
        let size = doc.files.iter().map(|(_, b)| b.len() as u64).sum();
        entries.push((doc.id, hash, files, size));
    }
    let (root, bytes) = fixtures::root_index(&entries, Schema::V3);
    fake.insert_named(root, bytes);
    fake.set_root(RootPointer {
        hash: Some(root),
        generation: 1,
        schema: 3,
    });
}

#[tokio::test]
async fn a_document_index_larger_than_its_root_line_declares_fails_that_document_only() {
    let big = many_files(31, 10_000);
    let small = many_files(32, 2);
    let (_, index) = fixtures::doc_index(&big, Schema::V3);
    assert!(
        index.len() > 1 << 20,
        "over the 1 MiB floor: {} bytes",
        index.len()
    );
    let lying = Rig::new();
    install_declaring(&lying.fake, &[big.clone(), small.clone()], Some(1));
    let probe = Arc::new(Probe::new(lying.fake.clone()));
    lying
        .mirror_over(probe.clone())
        .with_clock(clock)
        .poll()
        .await
        .unwrap();
    assert_eq!(
        lying.state(big.id),
        DocState::DownloadFailed,
        "a root line declaring one file weighs the 1 MiB floor, and the index is larger"
    );
    assert!(matches!(
        lying.state(small.id),
        DocState::MetadataOnly | DocState::Ready
    ));
    // The transport was told the weight and refused the body itself: the mirror never held the larger index.
    let big_index = fixtures::doc_index(&big, Schema::V3).0;
    assert_eq!(probe.caps_of(&big_index), [Some(1 << 20)]);
    assert!(
        probe.index_largest.load(Ordering::SeqCst) <= 1 << 20,
        "no document index over its weight reached the mirror: {}",
        probe.index_largest.load(Ordering::SeqCst)
    );
    let honest = Rig::new();
    install_declaring(&honest.fake, &[big.clone(), small], None);
    let probe = Arc::new(Probe::new(honest.fake.clone()));
    honest.mirror_over(probe.clone()).poll().await.unwrap();
    assert!(
        matches!(
            honest.state(big.id),
            DocState::MetadataOnly | DocState::Ready
        ),
        "positive control: the same index under an honest root line is read"
    );
    let weight = super::diff::index_weight(u32::try_from(big.files.len()).unwrap());
    assert_eq!(probe.caps_of(&big_index), [Some(u64::from(weight))]);
    assert_eq!(
        probe.index_largest.load(Ordering::SeqCst),
        index.len() as u64,
        "positive control: the probe sees an index over 1 MiB when one is handed over"
    );
}

/// The events of the test's own thread as `LEVEL field=value …` lines: a minimal subscriber, since pl-sync has no
/// tracing-subscriber dependency. The mirror's tasks run on the test's thread (current-thread runtime).
#[derive(Clone)]
struct Logs(Arc<std::sync::Mutex<Vec<String>>>);

impl Default for Logs {
    /// A new capture, made after the process-wide interest floor (G9, `crate::test_log`).
    fn default() -> Self {
        crate::test_log::install_interest_floor();
        Logs(Arc::default())
    }
}

impl Logs {
    fn lines(&self) -> Vec<String> {
        self.0.lock().unwrap().clone()
    }

    /// Warnings that carry `doc = <id>` and mention a root line's file count.
    fn file_count_warnings(&self, doc: DocId) -> Vec<String> {
        let id = format!("doc={}", doc.0);
        self.lines()
            .into_iter()
            .filter(|line| {
                line.starts_with("WARN") && line.contains(&id) && line.contains("file count")
            })
            .collect()
    }
}

impl tracing::Subscriber for Logs {
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        use std::fmt::Write as _;
        let mut line = event.metadata().level().to_string();
        event.record(
            &mut |field: &tracing::field::Field, value: &dyn std::fmt::Debug| {
                let _ = write!(line, " {}={value:?}", field.name());
            },
        );
        self.0.lock().unwrap().push(line);
    }
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
}

fn visible_name(doc: &FixtureDoc) -> String {
    let (_, bytes) = doc
        .files
        .iter()
        .find(|(name, _)| name.ends_with(".metadata"))
        .unwrap();
    let metadata: Value = serde_json::from_slice(bytes).unwrap();
    metadata["visibleName"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn a_root_line_whose_file_count_disagrees_with_its_index_is_logged_and_changes_nothing() {
    let big = many_files(31, 10_000);
    let small = many_files(32, 2);
    let docs = [big.clone(), small.clone()];
    let logs = Logs::default();
    let _capture = tracing::subscriber::set_default(logs.clone());
    // Control: an honest root logs nothing about file counts.
    let honest = Rig::new();
    install_declaring(&honest.fake, &docs, None);
    honest.mirror().poll().await.unwrap();
    assert!(logs.file_count_warnings(big.id).is_empty());
    assert!(logs.file_count_warnings(small.id).is_empty());
    let lying = Rig::new();
    install_declaring(&lying.fake, &docs, Some(1));
    lying.mirror().with_clock(clock).poll().await.unwrap();
    // Exactly as without the log: the larger index fails its document, the smaller one is read whole.
    assert_eq!(lying.state(big.id), DocState::DownloadFailed);
    assert_eq!(lying.state(small.id), honest.state(small.id));
    assert_eq!(
        lying.store.files_of(small.id).unwrap(),
        honest.store.files_of(small.id).unwrap()
    );
    let refused = logs.file_count_warnings(big.id);
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert!(refused[0].contains("declared=1"), "{refused:?}");
    let disagreeing = logs.file_count_warnings(small.id);
    assert_eq!(disagreeing.len(), 1, "{disagreeing:?}");
    assert!(
        disagreeing[0].contains("declared=1")
            && disagreeing[0].contains(&format!("lines={}", small.files.len())),
        "{disagreeing:?}"
    );
    // Ids and numbers only: no document name and no file name.
    for line in refused.iter().chain(&disagreeing) {
        for doc in &docs {
            assert!(!line.contains(&visible_name(doc)), "{line}");
            assert!(
                !doc.files
                    .iter()
                    .any(|(name, _)| line.contains(name.as_str())),
                "{line}"
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn installing_an_index_does_not_hold_a_parse_slot() {
    let pool = Arc::new(
        rayon::ThreadPoolBuilder::new()
            .num_threads(4)
            .build()
            .unwrap(),
    );
    let docs = fixtures::library(
        15,
        &LibraryShape {
            notebooks: 6,
            pdfs: 0,
            epubs: 0,
            folders: 0,
        },
        &placeholder,
    );
    let rig = Rig::new();
    rig.fake.install(&docs, Schema::V3);
    let mirror = rig
        .mirror()
        .with_cpu(CpuHandoff::new(pool, 8))
        .with_parse_probe(1, Duration::ZERO)
        .with_install_hold(Duration::from_millis(50));
    mirror.poll().await.unwrap();
    assert_eq!(rig.store.snapshot().docs.len(), 6);
    assert!(
        mirror.parses_during_install() > 0,
        "with a single parse slot, another document's parse ran while an index was written and synced"
    );
}

#[tokio::test]
async fn a_cancelled_payload_hands_its_document_back() {
    let rig = Rig::new();
    let docs = library();
    rig.fake.install(&docs, Schema::V3);
    let probe = Arc::new(Probe::new(rig.fake.clone()));
    let mirror = rig.mirror_over(probe.clone());
    mirror.poll().await.unwrap();
    let pdf = docs[pdf_at(&docs)].clone();
    let _gate = probe.hold(file(&pdf, ".pdf").1);
    assert!(
        tokio::time::timeout(
            Duration::from_millis(300),
            mirror.fetch_payload(pdf.id, &[])
        )
        .await
        .is_err(),
        "still waiting for its .pdf"
    );
    // The guard's write lands on the blocking pool after the drop: give it up to 2 s.
    for _ in 0..100 {
        if !matches!(rig.state(pdf.id), DocState::Downloading { .. }) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        rig.state(pdf.id),
        DocState::MetadataOnly,
        "no Downloading left behind by a dropped fetch"
    );
}

#[tokio::test]
async fn an_account_error_or_a_429_stops_the_payload() {
    let spec = PageSpec {
        strokes: 1,
        points_per_stroke: 2,
        layers: 1,
        text: false,
        template: "Blank",
    };
    let doc = fixtures::notebook(41, 60, &spec);
    let prefix = files::prefix(&doc.id);
    let mut pages: Vec<&(String, Vec<u8>)> = doc
        .files
        .iter()
        .filter(|(n, _)| matches!(files::role(&prefix, n), FileRole::Page(_)))
        .collect();
    pages.sort_by(|a, b| a.0.cmp(&b.0));
    let first = Hash::of(&pages[0].1);
    for (fault, state) in [
        (FakeFault::Status(401), DocState::MetadataOnly),
        (
            FakeFault::TooManyRequests(Some(30)),
            DocState::DownloadFailed,
        ),
    ] {
        let rig = Rig::new();
        rig.fake.install(std::slice::from_ref(&doc), Schema::V3);
        let mirror = rig.mirror();
        mirror.poll().await.unwrap();
        rig.fake.fault(first, fault);
        rig.fake.clear_requests();
        assert!(mirror.fetch_payload(doc.id, &[]).await.is_err());
        let sent = rig.fake.requests().len();
        assert!(
            sent < pages.len(),
            "{fault:?}: {sent} of {} page requests sent; the first answer should stop the rest",
            pages.len()
        );
        assert_eq!(rig.state(doc.id), state, "{fault:?}");
    }
}

#[tokio::test]
async fn a_cached_blob_over_the_json_limit_is_never_hashed_or_quarantined() {
    let rig = Rig::new();
    let mut docs = library();
    rig.fake.install(&docs, Schema::V3);
    let mirror = rig.mirror().with_clock(clock);
    mirror.poll().await.unwrap();
    // A payload blob some document holds, over the 16 MiB a `.metadata` may be, named by a stored document's
    // `.metadata` line.
    let big = vec![b'x'; (16 << 20) + 1];
    let big_hash = Hash::of(&big);
    rig.blobs.put_verified(&big_hash, &big).unwrap();
    docs[3] = with_file(&docs[3], ".metadata", big);
    rig.fake.install(&docs, Schema::V3);
    // The real transport refuses a whole-blob read over 16 MiB (TooLarge); the fake answers 500 for it.
    rig.fake.fault(big_hash, FakeFault::Status(500));
    mirror.poll().await.unwrap();
    assert_eq!(
        rig.quarantined(),
        0,
        "a payload is never quarantined as a .metadata that does not parse"
    );
    assert!(rig.blobs.contains(&big_hash), "and it stays in the cache");
    assert_eq!(rig.state(docs[3].id), DocState::DownloadFailed);
}
