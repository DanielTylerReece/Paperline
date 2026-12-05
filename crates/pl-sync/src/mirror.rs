// SPDX-License-Identifier: AGPL-3.0-or-later
// Derived from: rmapi api/sync15/tree.go:270-361 and rmfakecloud internal/storage/models/hashtree.go:305-378 (AGPL-3.0).
//! The read path (spec §6.2; R2 §3.9): poll the root, diff the root index by line, fetch what
//! changed (16 requests at a time, every blob verified by the transport), and write the catalogue
//! in one transaction per generation. Payloads are fetched only when asked, visible pages first.
//!
//! Memory, with a hostile server in mind:
//! - At most 16 requests are in flight, and the transport reads each body whole up to its own limits
//!   (an index ≤ 64 MiB, a `.metadata` or `.content` ≤ 16 MiB).
//! - Document indexes are downloaded and parsed against a budget of [`INDEX_BUDGET`] (128 MiB), each
//!   weighed by what its root line declares (its file count times the longest valid line, at least
//!   1 MiB, at most 64 MiB). The weight is also the cap of that request (`Transport::get_blob_capped`):
//!   the transport stops reading a body once it passes the cap, so an index longer than its root line
//!   allows fails that document after at most its weight (and one network read) was read, and the
//!   index downloads in flight together hold at most the budget, whatever the server writes. A root
//!   line whose file count disagrees with the index is logged (the document id and the two numbers).
//!   The root index (≤ 64 MiB) is read once per poll, before any document.
//! - At most [`PARSE_JOBS`] parses run at once. A parsed `Metadata` or `Content` never leaves its CPU
//!   job, only the extracted rows do (A6 note: a parsed `Content` retains about 11× its size), and a
//!   parsed index is dropped as soon as its valid lines are copied out as file rows.
//! - Those file rows and the extracted JSON rows of every changed document stay in memory until the
//!   generation's one transaction (the plan's one transaction per generation), so a generation holds
//!   about as much as the document indexes it read.
//! - Nothing is allocated from a count or size the server wrote.
//!
//! Blocking work: SQLite calls, blob writes (which fsync), quarantine moves and cache checks run on
//! tokio's blocking pool, parsing and whole-blob hashing on the CPU hand-off; a parse slot is released
//! before the index it parsed is written and synced. Opening and mapping one cached blob is the only
//! file work done on an async worker.
//!
//! Payload state: `fetch_payload` writes a document's state only under the same `applying` lock as a
//! poll, after reading the row again, and never over a badge it does not own (see
//! `payload_owns_state`); a cancelled fetch hands its `Downloading` back to the state the files explain.
//!
//! Errors: a failure that concerns one document (a blob that still fails verification after the
//! transport's retry, a status, a 429, a cache write) marks only that document. One that concerns the
//! account (TLS, a revoked token, no device token, sync 1.0, the keyring), the catalogue (SQLite) or the
//! root fails the poll and leaves the catalogue as it was.
//!
//! Known limits: the blob cache installs with hard links (A11), so a cache directory on a filesystem
//! without them makes every put fail with `StoreError::Io` (the root index is put first, so the poll
//! returns it and the engine logs it as a store error: the cache must live on a filesystem with hard
//! links); the quarantine directory is bounded (≤ 256 MiB, ≤ 1,000 entries, oldest first; pl-store).

mod diff;
mod files;
pub(crate) mod prefetch;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::ops::Deref;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use futures_util::{StreamExt, TryStreamExt, stream};
use pl_format::ids::{DocId, FormatError, Hash, PageId};
use pl_format::index::Index;
use pl_format::json::{Content, Metadata};
use pl_store::blobs::{BlobCache, CheckedIndex};
use pl_store::catalogue::{
    ContentRows, DocRetry, DocState, DocUpsert, FileRow, GenerationChange, MetadataRows, RootRow,
    StoreHandle,
};
use pl_store::error::StoreError;
use tokio::sync::{Mutex, Semaphore, SemaphorePermit};

use crate::error::SyncError;
use crate::transport::{BlobKind, CpuHandoff, ROOT_FILENAME, Transport, verify};
use diff::DocJob;
use files::FileRole;

/// Requests in flight at once (spec §6.2 step 5).
const PARALLEL: usize = 16;
/// Of those, at most this many for background prefetch.
const BACKGROUND: usize = 4;
/// Parses at once (indexes, `.metadata`, `.content`, and the blob cache's check of an index): a hostile 64 MiB
/// index of tiny lines or a hostile 16 MiB JSON file parses to several hundred MiB, so 16 of them together would
/// not fit (pre-flight B4). Real `.metadata` files parse in microseconds, so holding a slot for them costs nothing.
const PARSE_JOBS: usize = 2;
/// First automatic retry of a document that failed to download (plan-edit round 2: per-document backoff).
const RETRY_FIRST_MS: i64 = 60_000;
/// Longest wait between automatic retries.
const RETRY_MAX_MS: i64 = 3_600_000;
/// `DocState::Downloading` is written at most this often (each write is durable and rebuilds the snapshot).
const STATE_EVERY: Duration = Duration::from_millis(100);
/// Highest `.content` formatVersion this build reads (R3 §1.3).
const MAX_CONTENT_FORMAT: u32 = 2;
/// Bytes of document index downloaded and parsed at once, weighed by what each root line declares.
const INDEX_BUDGET: u32 = 128 << 20;
/// Longest `.metadata` or `.content` read whole: the transport's whole-blob limit for files, which is also pl-format's JSON
/// limit (A6 `MAX_JSON_BYTES`).
const MAX_JSON_BYTES: usize = 16 << 20;

/// The next retry after a failure: 60 s, then twice the previous delay, at most 1 h; never sooner than the
/// server's `Retry-After` when one of the document's blobs answered 429 (the transport clamps it to an hour).
fn next_retry(previous: Option<DocRetry>, now_ms: i64, server_wait_s: Option<u32>) -> DocRetry {
    let backoff = previous
        .map_or(RETRY_FIRST_MS, |p| p.delay_ms.saturating_mul(2))
        .clamp(RETRY_FIRST_MS, RETRY_MAX_MS);
    let delay_ms = backoff.max(server_wait_s.map_or(0, |s| i64::from(s).saturating_mul(1000)));
    DocRetry {
        after_ms: now_ms.saturating_add(delay_ms),
        delay_ms,
    }
}

/// Why a document's fetch stopped: the state it leaves and, for a 429, the server's `Retry-After`.
#[derive(Debug, Clone, Copy)]
struct Failure {
    state: DocState,
    server_wait_s: Option<u32>,
}

impl From<DocState> for Failure {
    fn from(state: DocState) -> Failure {
        Failure {
            state,
            server_wait_s: None,
        }
    }
}

/// The state of a document two of whose files failed. `DownloadFailed` wins: it is the only state retried
/// automatically, so a permanent badge found first (a newer format, a quarantine, a blob the server lacks) never
/// hides a file that still has to be fetched. Otherwise the first state found stays.
fn worse(current: Option<DocState>, next: DocState) -> Option<DocState> {
    match (current, next) {
        (_, DocState::DownloadFailed) => Some(DocState::DownloadFailed),
        (Some(state), _) => Some(state),
        (None, next) => Some(next),
    }
}

/// Errors that say nothing about one document: the poll stops instead of marking every document.
fn concerns_the_account(error: &SyncError) -> bool {
    matches!(
        error,
        SyncError::Tls { .. }
            | SyncError::Unauthorized
            | SyncError::NotPaired
            | SyncError::Sync10
            | SyncError::Secret(_)
            | SyncError::WriteBlocked
    )
}

/// Whether a payload download may set the state of a document now in `state` (with `retry`): one its own files
/// explain (`MetadataOnly`, `Ready`, `Downloading`); one whose last payload download failed (`DownloadFailed`
/// without a scheduled retry); and an `Incomplete` or `Archived` once the document's index, `.metadata` and
/// `.content` are all cached (`json_cached`), because then that badge came from a payload blob the server lacked.
/// Everything else came from the document's JSON (`DownloadFailed` with a retry, `Quarantined`, `NewerFormat`) or
/// from an index or JSON file the server lacks, and only a poll or `refetch` that works may end it.
fn payload_owns_state(
    state: DocState,
    retry: Option<DocRetry>,
    json_cached: impl FnOnce() -> bool,
) -> bool {
    match state {
        DocState::MetadataOnly | DocState::Ready | DocState::Downloading { .. } => true,
        DocState::DownloadFailed => retry.is_none(),
        DocState::Incomplete | DocState::Archived => json_cached(),
        DocState::Quarantined | DocState::NewerFormat => false,
    }
}

/// A document's state and retry and its index hash, as the catalogue holds them now.
#[derive(Clone, Copy)]
struct Current {
    state: DocState,
    retry: Option<DocRetry>,
    index_hash: Hash,
}

/// Hands a document whose payload fetch was dropped (cancelled) back to the state its files explain, so no
/// `Downloading` is left behind (the catalogue clears one only when it is opened again). The write runs on a task
/// after the drop, under the mirror's `applying` lock, and only over a `Downloading` (anything else was written by
/// someone since).
struct PayloadGuard {
    armed: bool,
    doc: DocId,
    store: StoreHandle,
    applying: Arc<Mutex<()>>,
}

impl Drop for PayloadGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let (doc, store, applying) = (self.doc, self.store.clone(), self.applying.clone());
        runtime.spawn(async move {
            let _applying = applying.lock().await;
            let handed_back = tokio::task::spawn_blocking(move || -> Result<(), StoreError> {
                let snapshot = store.snapshot();
                let downloading = snapshot
                    .docs
                    .binary_search_by_key(&doc, |row| row.id)
                    .ok()
                    .and_then(|at| snapshot.docs.get(at))
                    .is_some_and(|row| matches!(row.state, DocState::Downloading { .. }));
                if downloading {
                    let rows = store.files_of(doc)?;
                    store.set_doc_state(doc, ready_if_cached(&files::prefix(&doc), &rows))?;
                }
                Ok(())
            })
            .await;
            if !matches!(handed_back, Ok(Ok(()))) {
                tracing::warn!(doc = %doc.0, "a cancelled payload fetch left its Downloading state");
            }
        });
    }
}

/// Bytes of a blob: a cached copy mapped read-only, or a fresh download. Either moves into a CPU job.
enum Blob {
    /// From the cache (sound to parse: the cache writes a temp file and links it, never in place).
    Mapped(memmap2::Mmap),
    /// From the transport, already verified.
    Fresh(Bytes),
}

impl Deref for Blob {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        match self {
            Blob::Mapped(map) => map,
            Blob::Fresh(bytes) => bytes,
        }
    }
}

/// What a poll did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MirrorOutcome {
    /// Same root hash (generation possibly recorded).
    Unchanged,
    /// No root, or a root with no documents (ACC-03), on every poll that finds it so.
    EmptyAccount,
    /// The catalogue moved to a new root.
    Updated {
        /// Documents added or changed.
        docs_changed: u32,
        /// Documents no longer in the root.
        docs_removed: u32,
    },
}

/// Result of "Verify library" (ACC-07); computed locally, sent nowhere.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VerifyReport {
    /// Documents in the catalogue.
    pub docs: u32,
    /// Cached blobs checked, once per document that lists them (a blob several documents share is hashed once).
    pub blobs_checked: u64,
    /// Required blobs (indexes, `.metadata`, `.content`) absent from the cache.
    pub missing: Vec<Hash>,
    /// Cached blobs whose bytes no longer match their name (moved to quarantine).
    pub corrupt: Vec<Hash>,
}

/// Progress of the running poll.
#[derive(Default)]
struct Progress {
    done: AtomicU32,
    total: AtomicU32,
    active: AtomicBool,
}

/// Clears `Progress::active` when a poll's fetch ends, also when the poll is cancelled.
struct Active<'a>(&'a Progress);

impl Drop for Active<'_> {
    fn drop(&mut self) {
        self.0.active.store(false, Ordering::SeqCst);
    }
}

/// Test instrumentation: parses running now and at most so far, and how long each is held; index installs
/// running now, how long each is held, and how many parses started while one was running.
#[cfg(test)]
#[derive(Default)]
struct ParseProbe {
    now: AtomicU32,
    peak: AtomicU32,
    hold: std::sync::Mutex<Duration>,
    installing: AtomicU32,
    install_hold: std::sync::Mutex<Duration>,
    during_install: AtomicU32,
}

/// One index install in progress, held as long as the probe asks (tests).
#[cfg(test)]
struct Installing(Arc<ParseProbe>);

#[cfg(test)]
impl Installing {
    fn enter(probe: &Arc<ParseProbe>) -> Installing {
        probe.installing.fetch_add(1, Ordering::SeqCst);
        let hold = probe
            .install_hold
            .lock()
            .map_or(Duration::ZERO, |held| *held);
        if !hold.is_zero() {
            std::thread::sleep(hold);
        }
        Installing(probe.clone())
    }
}

#[cfg(test)]
impl Drop for Installing {
    fn drop(&mut self) {
        self.0.installing.fetch_sub(1, Ordering::SeqCst);
    }
}

/// The mirror of one account.
pub struct Mirror {
    transport: Arc<dyn Transport>,
    store: StoreHandle,
    blobs: Arc<BlobCache>,
    quarantine_dir: PathBuf,
    cpu: CpuHandoff,
    missing_state: DocState,
    /// The [`PARALLEL`] request permits every request of the mirror and of payload downloads takes.
    permits: Semaphore,
    /// The [`BACKGROUND`] lane permits a background download takes before its request permit.
    background: Semaphore,
    /// The [`PARSE_JOBS`] parse slots.
    parses: Semaphore,
    /// Bytes of document index the mirror may be downloading and parsing at once ([`INDEX_BUDGET`], weighed by
    /// what each root line declares).
    index_budget: Semaphore,
    /// The budget's size (a weight is never larger, so an acquire always completes).
    index_budget_bytes: u32,
    /// One poll, `refetch` or library check at a time: each applies a generation built from what it read, so two
    /// at once could write an older root over a newer one. A payload's state writes take it too (after reading the
    /// document's row again), so a payload never writes over a badge a poll applied while it ran.
    applying: Arc<Mutex<()>>,
    progress: Progress,
    /// This mirror has diffed a root index at least once (a fresh mirror never short-circuits).
    diffed: AtomicBool,
    /// Milliseconds since the epoch (tests inject one).
    clock: fn() -> i64,
    #[cfg(test)]
    probe: Arc<ParseProbe>,
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// The mirror never closes its semaphores, so a failed acquire cannot happen.
fn closed() -> SyncError {
    SyncError::Store(StoreError::Corrupt("a mirror semaphore was closed"))
}

/// Runs blocking store or file work off the async workers.
async fn blocking<R: Send + 'static>(
    job: impl FnOnce() -> Result<R, SyncError> + Send + 'static,
) -> Result<R, SyncError> {
    tokio::task::spawn_blocking(job)
        .await
        .map_err(|_| SyncError::Store(StoreError::Corrupt("a store task did not finish")))?
}

/// `Ready` when every payload file of `rows` (as `files_of` read them, `cached` included) is cached, else
/// `MetadataOnly`.
fn ready_if_cached(prefix: &str, rows: &[FileRow]) -> DocState {
    let all = rows
        .iter()
        .filter(|f| files::is_payload(files::role(prefix, &f.name)))
        .all(|f| f.cached);
    if all {
        DocState::Ready
    } else {
        DocState::MetadataOnly
    }
}

fn extract_metadata(bytes: &[u8]) -> Result<MetadataRows, FormatError> {
    Metadata::parse(bytes).map(|parsed| MetadataRows::from(&parsed))
}

fn extract_content(bytes: &[u8]) -> Result<(u32, ContentRows), FormatError> {
    Content::parse(bytes).map(|parsed| (parsed.format_version(), ContentRows::from(&parsed)))
}

impl Mirror {
    /// A mirror over `transport` into `store` and `blobs`; unparseable blobs are moved to `quarantine_dir`.
    pub fn new(
        transport: Arc<dyn Transport>,
        store: StoreHandle,
        blobs: Arc<BlobCache>,
        quarantine_dir: PathBuf,
    ) -> Mirror {
        Mirror {
            transport,
            store,
            blobs,
            quarantine_dir,
            cpu: CpuHandoff::inline(),
            missing_state: DocState::Incomplete,
            permits: Semaphore::new(PARALLEL),
            background: Semaphore::new(BACKGROUND),
            parses: Semaphore::new(PARSE_JOBS),
            index_budget: Semaphore::new(INDEX_BUDGET as usize),
            index_budget_bytes: INDEX_BUDGET,
            applying: Arc::new(Mutex::new(())),
            progress: Progress::default(),
            diffed: AtomicBool::new(false),
            clock: now_ms,
            #[cfg(test)]
            probe: Arc::default(),
        }
    }

    /// Reads the time from `clock` (tests move it past a retry backoff).
    #[cfg(test)]
    pub(crate) fn with_clock(mut self, clock: fn() -> i64) -> Mirror {
        self.clock = clock;
        self
    }

    /// Allows `limit` parses at once and holds each `hold` long (the parse-limit test and its control).
    #[cfg(test)]
    pub(crate) fn with_parse_probe(mut self, limit: usize, hold: Duration) -> Mirror {
        self.parses = Semaphore::new(limit);
        if let Ok(mut held) = self.probe.hold.lock() {
            *held = hold;
        }
        self
    }

    /// Most parses that ran at once so far.
    #[cfg(test)]
    pub(crate) fn parse_peak(&self) -> u32 {
        self.probe.peak.load(Ordering::SeqCst)
    }

    /// Holds each index install `hold` long (the parse-slot test).
    #[cfg(test)]
    pub(crate) fn with_install_hold(self, hold: Duration) -> Mirror {
        if let Ok(mut held) = self.probe.install_hold.lock() {
            *held = hold;
        }
        self
    }

    /// Parses that started while an index install was running.
    #[cfg(test)]
    pub(crate) fn parses_during_install(&self) -> u32 {
        self.probe.during_install.load(Ordering::SeqCst)
    }

    /// Weighs in-flight document indexes against `bytes` instead of [`INDEX_BUDGET`].
    #[cfg(test)]
    pub(crate) fn with_index_budget(mut self, bytes: u32) -> Mirror {
        self.index_budget = Semaphore::new(bytes as usize);
        self.index_budget_bytes = bytes;
        self
    }

    /// Parses on `cpu` instead of the calling task (CR-B3).
    pub fn with_cpu(mut self, cpu: CpuHandoff) -> Mirror {
        self.cpu = cpu;
        self
    }

    /// State for a blob the server answers 404 for (`Archived` on the official cloud, B8).
    #[allow(dead_code)] // B6 (engine) passes B8's `ServerKind::missing_blob_state`
    pub(crate) fn with_missing_state(mut self, state: DocState) -> Mirror {
        self.missing_state = state;
        self
    }

    /// `(documents done, documents to fetch)` while a poll is fetching.
    #[allow(dead_code)] // B6 (engine) publishes it in the status snapshot
    pub(crate) fn progress(&self) -> Option<(u32, u32)> {
        self.progress.active.load(Ordering::SeqCst).then(|| {
            (
                self.progress.done.load(Ordering::SeqCst),
                self.progress.total.load(Ordering::SeqCst),
            )
        })
    }

    async fn apply(&self, change: GenerationChange) -> Result<(), SyncError> {
        let store = self.store.clone();
        blocking(move || Ok(store.apply_generation(change)?)).await
    }

    async fn set_state(&self, doc: DocId, state: DocState) -> Result<(), SyncError> {
        let store = self.store.clone();
        blocking(move || Ok(store.set_doc_state(doc, state)?)).await
    }

    /// The document's file rows, `cached` read from the blob cache now (pl-store).
    async fn files_of(&self, doc: DocId) -> Result<Vec<FileRow>, SyncError> {
        let store = self.store.clone();
        blocking(move || Ok(store.files_of(doc)?)).await
    }

    async fn stored_root(&self) -> Result<Option<RootRow>, SyncError> {
        let store = self.store.clone();
        blocking(move || Ok(store.root()?)).await
    }

    fn state_for(&self, error: &SyncError) -> DocState {
        match error {
            SyncError::Status(404) => self.missing_state,
            _ => DocState::DownloadFailed,
        }
    }

    /// The state a transport or cache error leaves a document in, with a 429's `Retry-After`; an error that
    /// concerns the account comes back as itself, to fail the poll.
    fn failure_of(&self, error: SyncError) -> Result<Failure, SyncError> {
        if concerns_the_account(&error) {
            return Err(error);
        }
        let server_wait_s = match &error {
            SyncError::TooManyRequests { retry_after_s } => *retry_after_s,
            _ => None,
        };
        Ok(Failure {
            state: self.state_for(&error),
            server_wait_s,
        })
    }

    /// The retry a result schedules: for `DownloadFailed` the next step of the backoff, or a 429's `Retry-After`
    /// when that is later; nothing otherwise (a success resets it; `Quarantined`, `Incomplete` and the rest are
    /// not transient).
    fn retry_for(
        &self,
        state: DocState,
        previous: Option<DocRetry>,
        server_wait_s: Option<u32>,
    ) -> Option<DocRetry> {
        (state == DocState::DownloadFailed)
            .then(|| next_retry(previous, (self.clock)(), server_wait_s))
    }

    /// Moves a cached blob out of its namespace (`quarantine` or `quarantine_index`, A11: a move, never a copy)
    /// with a one-line report, on the blocking pool (it copies and fsyncs). A failure is logged: the caller goes
    /// on as if the copy were gone (a later put of good bytes over it is refused and handled by `store_blob`).
    async fn quarantine(&self, hash: &Hash, kind: BlobKind, report: &'static str) {
        let (blobs, name, dir) = (self.blobs.clone(), *hash, self.quarantine_dir.clone());
        let moved = blocking(move || {
            Ok(match kind {
                BlobKind::File => blobs.quarantine(&name, report, &dir),
                BlobKind::Index => blobs.quarantine_index(&name, report, &dir),
            })
        })
        .await;
        match moved {
            Ok(Ok(())) => tracing::warn!(hash = %hash.to_hex(), report, "blob quarantined"),
            Ok(Err(error)) => tracing::warn!(hash = %hash.to_hex(), ?error, "quarantine failed"),
            Err(error) => tracing::warn!(hash = %hash.to_hex(), ?error, "quarantine failed"),
        }
    }

    /// The cached blob of `kind`, mapped, from its own namespace (file blobs and indexes never mix, A11). A cached
    /// copy that cannot be mapped (over its size limit, or not a regular file) is damaged: it is quarantined and
    /// reported absent, so it is downloaded again. Other I/O errors are returned.
    async fn cached(
        &self,
        hash: &Hash,
        kind: BlobKind,
    ) -> Result<Option<memmap2::Mmap>, SyncError> {
        let mapped = match kind {
            BlobKind::File => self.blobs.get(hash),
            BlobKind::Index => self.blobs.get_index(hash),
        };
        match mapped {
            Ok(map) => Ok(map),
            Err(StoreError::Io(error)) => Err(SyncError::Store(StoreError::Io(error))),
            Err(_) => {
                self.quarantine(
                    hash,
                    kind,
                    "the cached copy is over its size limit or not a regular file",
                )
                .await;
                Ok(None)
            }
        }
    }

    /// One request for at most `max_len` bytes (a longer body is `TooLarge`, and the transport stops reading it once
    /// it passes the cap), under one of the shared permits; the transport verifies the bytes (B2).
    async fn download(
        &self,
        hash: &Hash,
        rm_filename: &str,
        kind: BlobKind,
        max_len: u64,
    ) -> Result<Bytes, SyncError> {
        let _permit = self.permits.acquire().await.map_err(|_| closed())?;
        Ok(self
            .transport
            .get_blob_capped(hash, rm_filename, kind, max_len)
            .await?
            .bytes)
    }

    /// One of the [`PARSE_JOBS`] slots.
    async fn parse_slot(&self) -> Result<SemaphorePermit<'_>, SyncError> {
        self.parses.acquire().await.map_err(|_| closed())
    }

    /// `job` as it runs in a parse slot (in tests, counted and held by the probe).
    #[cfg(test)]
    fn probed<R>(
        &self,
        job: impl FnOnce() -> R + Send + 'static,
    ) -> impl FnOnce() -> R + Send + 'static {
        let probe = self.probe.clone();
        move || {
            if probe.installing.load(Ordering::SeqCst) > 0 {
                probe.during_install.fetch_add(1, Ordering::SeqCst);
            }
            let now = probe.now.fetch_add(1, Ordering::SeqCst) + 1;
            probe.peak.fetch_max(now, Ordering::SeqCst);
            let hold = probe.hold.lock().map_or(Duration::ZERO, |held| *held);
            if !hold.is_zero() {
                std::thread::sleep(hold);
            }
            let out = job();
            probe.now.fetch_sub(1, Ordering::SeqCst);
            out
        }
    }

    /// `job` as it runs in a parse slot.
    #[cfg(not(test))]
    fn probed<R>(
        &self,
        job: impl FnOnce() -> R + Send + 'static,
    ) -> impl FnOnce() -> R + Send + 'static {
        job
    }

    /// Runs a parse on the CPU hand-off in a parse slot.
    async fn parse<R: Send + 'static>(
        &self,
        job: impl FnOnce() -> R + Send + 'static,
    ) -> Result<R, SyncError> {
        let _slot = self.parse_slot().await?;
        self.cpu.run(self.probed(job)).await
    }

    /// Caches a verified `.metadata` or `.content` with `put_verified` (which re-hashes). `Corrupt` (another blob is
    /// already cached under this name: a copy damaged on disk) is not fatal (A11 rule): the cached copy is
    /// re-verified; a good one is kept, a bad one is quarantined and the put is retried once.
    async fn store_file(&self, hash: &Hash, bytes: Bytes) -> Result<(), SyncError> {
        let (blobs, name, quarantine_dir) =
            (self.blobs.clone(), *hash, self.quarantine_dir.clone());
        blocking(move || {
            match blobs.put_verified(&name, &bytes) {
                Err(StoreError::Corrupt(_)) => {}
                other => return Ok(other?),
            }
            if blobs.get(&name)?.is_some_and(|map| Hash::of(&map) == name) {
                tracing::warn!(hash = %name.to_hex(), "a different blob that also verifies is cached under this name; kept");
                return Ok(());
            }
            let report = "the cached copy failed verification when a fresh download arrived";
            blobs.quarantine(&name, report, &quarantine_dir)?;
            Ok(blobs.put_verified(&name, &bytes)?)
        })
        .await
    }

    /// Writes a checked index into the index namespace on the blocking pool, outside any parse slot (its parse is
    /// done: only the write and fsync are left), and returns its parse. `Corrupt` (another text with the same child
    /// hashes, or a copy damaged on disk, is cached under this name) is not fatal (A11 rule): the cached copy is
    /// re-verified in a parse slot; a good one is kept, a bad one is quarantined and the install retried once.
    async fn install_index(&self, hash: &Hash, checked: CheckedIndex) -> Result<Index, SyncError> {
        let name = *hash;
        let blobs = self.blobs.clone();
        #[cfg(test)]
        let probe = self.probe.clone();
        let (checked, installed) = blocking(move || {
            #[cfg(test)]
            let _installing = Installing::enter(&probe);
            let installed = blobs.install_index(&checked);
            Ok((checked, installed))
        })
        .await?;
        match installed {
            Ok(()) => return Ok(checked.into_index()),
            Err(StoreError::Corrupt(_)) => {}
            Err(other) => return Err(other.into()),
        }
        let blobs = self.blobs.clone();
        let cached_ok = self
            .parse(move || -> Result<bool, StoreError> {
                Ok(blobs
                    .get_index(&name)?
                    .is_some_and(|map| Index::parse_verified(&map, &name).is_ok()))
            })
            .await??;
        if cached_ok {
            tracing::warn!(hash = %name.to_hex(), "a different index that also verifies is cached under this name; kept");
            return Ok(checked.into_index());
        }
        let (blobs, quarantine_dir) = (self.blobs.clone(), self.quarantine_dir.clone());
        blocking(move || {
            let report = "the cached copy failed verification when a fresh download arrived";
            blobs.quarantine_index(&name, report, &quarantine_dir)?;
            blobs.install_index(&checked)?;
            Ok(checked.into_index())
        })
        .await
    }

    /// A parsed, verified index of at most `max_len` bytes (a longer one is `TooLarge`: for a document index, more
    /// than its root line declared). A cached index is parsed again; one that no longer parses or no longer matches
    /// its name (damaged on disk) is moved out with `quarantine_index` and downloaded again. A download is parsed once
    /// in a parse slot and written after the slot is released. A download that fails verification was never cached,
    /// so the failure stays in memory: the poll or the document fails, nothing is quarantined (A11). Every parse
    /// failure is `HashMismatch` (a parse error comes before the name check, A5).
    async fn fetch_index(
        &self,
        hash: &Hash,
        rm_filename: &str,
        max_len: usize,
    ) -> Result<Index, SyncError> {
        let claimed = *hash;
        if let Some(map) = self.cached(hash, BlobKind::Index).await? {
            if map.len() > max_len {
                return Err(SyncError::TooLarge);
            }
            if let Ok(index) = self
                .parse(move || Index::parse_verified(&map, &claimed))
                .await?
            {
                return Ok(index);
            }
            self.quarantine(
                hash,
                BlobKind::Index,
                "the cached index no longer parses or matches its name",
            )
            .await;
        }
        let bytes = self
            .download(hash, rm_filename, BlobKind::Index, max_len as u64)
            .await?;
        // The transport refuses a longer body already; checked again, since a transport could ignore the cap.
        if bytes.len() > max_len {
            return Err(SyncError::TooLarge);
        }
        let checked = self
            .parse(move || CheckedIndex::check(&claimed, bytes))
            .await?
            .map_err(|_| SyncError::HashMismatch)?;
        self.install_index(hash, checked).await
    }

    /// The rows of a verified `.metadata` or `.content`, extracted on the CPU hand-off in a parse slot (the parsed
    /// file is dropped there, A6 note). With `from_cache`, a cached copy is used when there is one, checked against
    /// its name first: a copy damaged on disk is quarantined and downloaded again, since damage is not a file that
    /// fails to parse. A cached blob over [`MAX_JSON_BYTES`] (a payload another document holds) is treated as
    /// absent, never hashed or quarantined: the transport then refuses the download. Bytes that verify but do not
    /// parse are quarantined: `Quarantined`, and the catalogue keeps the document's previous values (CA17). The
    /// outer error concerns the account and fails the poll.
    async fn read_json<R: Send + 'static>(
        &self,
        hash: &Hash,
        rm_filename: &str,
        from_cache: bool,
        report: &'static str,
        extract: fn(&[u8]) -> Result<R, FormatError>,
    ) -> Result<Result<R, Failure>, SyncError> {
        let claimed = *hash;
        let mut use_cache = from_cache;
        // At most twice: a damaged cached copy sends the second round to the server, whose bytes are verified.
        loop {
            let cached = if use_cache {
                match self.cached(hash, BlobKind::File).await {
                    Ok(cached) => cached.filter(|map| map.len() <= MAX_JSON_BYTES),
                    Err(error) => return self.failure_of(error).map(Err),
                }
            } else {
                None
            };
            let blob = match cached {
                Some(map) => Blob::Mapped(map),
                None => match self
                    .download(hash, rm_filename, BlobKind::File, MAX_JSON_BYTES as u64)
                    .await
                {
                    Ok(bytes) => {
                        if let Err(error) = self.store_file(hash, bytes.clone()).await {
                            return self.failure_of(error).map(Err);
                        }
                        Blob::Fresh(bytes)
                    }
                    Err(error) => return self.failure_of(error).map(Err),
                },
            };
            let parsed = self
                .parse(move || {
                    // A fresh download was verified by the transport; a cached copy is checked here.
                    let intact = match &blob {
                        Blob::Mapped(map) => Hash::of(map) == claimed,
                        Blob::Fresh(_) => true,
                    };
                    intact.then(|| extract(&blob))
                })
                .await;
            let rows = match parsed {
                Ok(Some(rows)) => rows,
                Ok(None) => {
                    self.quarantine(
                        hash,
                        BlobKind::File,
                        "the cached copy no longer matches its name",
                    )
                    .await;
                    use_cache = false;
                    continue;
                }
                Err(error) => return self.failure_of(error).map(Err),
            };
            return match rows {
                Ok(rows) => Ok(Ok(rows)),
                Err(_) => {
                    self.quarantine(hash, BlobKind::File, report).await;
                    Ok(Err(DocState::Quarantined.into()))
                }
            };
        }
    }

    /// Whether every one of `hashes` is in the blob cache (stats, on the blocking pool; false if that fails).
    async fn all_cached(&self, hashes: Vec<Hash>) -> bool {
        let blobs = self.blobs.clone();
        blocking(move || Ok(hashes.iter().all(|hash| blobs.contains(hash))))
            .await
            .unwrap_or(false)
    }

    /// `Ready` when every payload file is cached, else `MetadataOnly`.
    async fn complete_state(&self, prefix: &str, files: &[FileRow]) -> DocState {
        let payload: Vec<Hash> = files
            .iter()
            .filter(|f| files::is_payload(files::role(prefix, &f.name)))
            .map(|f| f.hash)
            .collect();
        if self.all_cached(payload).await {
            DocState::Ready
        } else {
            DocState::MetadataOnly
        }
    }

    /// One poll (spec §6.2 steps 2-7).
    pub async fn poll(&self) -> Result<MirrorOutcome, SyncError> {
        let _applying = self.applying.lock().await;
        self.poll_locked().await
    }

    async fn poll_locked(&self) -> Result<MirrorOutcome, SyncError> {
        let pointer = self.transport.get_root().await?;
        let snapshot = self.store.snapshot();
        let now = (self.clock)();
        let root = RootRow {
            hash: pointer.hash,
            generation: pointer.generation,
            schema: pointer.schema,
            fetched_ms: now,
        };
        let Some(root_hash) = pointer.hash else {
            // ACC-03. Recorded when it changes something (and once, so the catalogue knows the account was read).
            let changes = snapshot.root_hash.is_some()
                || !snapshot.docs.is_empty()
                || snapshot.generation != pointer.generation
                || snapshot.last_full_sync_ms.is_none();
            if changes {
                let removed = snapshot.docs.iter().map(|row| row.id).collect();
                self.apply(GenerationChange {
                    root,
                    upserts: Vec::new(),
                    removed,
                })
                .await?;
            }
            return Ok(MirrorOutcome::EmptyAccount);
        };
        // A DownloadFailed row whose retry is due (CA21 placeholder or a failed refresh) is fetched again, so the
        // unchanged root is diffed then; while every failed row is inside its backoff the poll stays one request.
        let due = snapshot.docs.iter().any(|row| {
            row.state == DocState::DownloadFailed && row.retry.is_some_and(|r| r.after_ms <= now)
        });
        if snapshot.root_hash == Some(root_hash) && self.diffed.load(Ordering::SeqCst) && !due {
            if snapshot.generation != pointer.generation {
                self.apply(GenerationChange {
                    root,
                    upserts: Vec::new(),
                    removed: Vec::new(),
                })
                .await?;
            }
            // Every root line becomes a row (a placeholder at worst), so no rows means a root with no documents.
            return Ok(if snapshot.docs.is_empty() {
                MirrorOutcome::EmptyAccount
            } else {
                MirrorOutcome::Unchanged
            });
        }
        let index = self
            .fetch_index(&root_hash, ROOT_FILENAME, diff::MAX_INDEX_WEIGHT as usize)
            .await?;
        let plan = diff::plan(&index, &snapshot, now);
        drop(index);
        if plan.skipped > 0 {
            tracing::warn!(
                skipped = plan.skipped,
                "root lines skipped (not a canonical UUID, or repeated)"
            );
        }
        if plan.lines == 0 {
            if snapshot.root_hash != Some(root_hash) || snapshot.generation != pointer.generation {
                self.apply(GenerationChange {
                    root,
                    upserts: Vec::new(),
                    removed: plan.removed,
                })
                .await?;
            }
            self.diffed.store(true, Ordering::SeqCst);
            return Ok(MirrorOutcome::EmptyAccount);
        }
        if plan.fetch.is_empty() && plan.removed.is_empty() {
            // The same root again, seen by a fresh mirror (or only skipped lines changed).
            self.diffed.store(true, Ordering::SeqCst);
            if snapshot.root_hash != Some(root_hash) || snapshot.generation != pointer.generation {
                self.apply(GenerationChange {
                    root,
                    upserts: Vec::new(),
                    removed: Vec::new(),
                })
                .await?;
            }
            return Ok(MirrorOutcome::Unchanged);
        }
        self.progress.done.store(0, Ordering::SeqCst);
        self.progress
            .total
            .store(count(plan.fetch.len()), Ordering::SeqCst);
        self.progress.active.store(true, Ordering::SeqCst);
        let active = Active(&self.progress);
        // Documents 16 at a time. Upserts hold extracted rows only (A12: `MetadataRows`, `ContentRows`), so one
        // transaction for the whole generation stays small. The first error that concerns the account (or the
        // catalogue) stops the rest and leaves the catalogue untouched.
        let upserts: Vec<DocUpsert> = stream::iter(plan.fetch)
            .map(|job| self.fetch_doc(job))
            .buffer_unordered(PARALLEL)
            .try_collect()
            .await?;
        drop(active);
        let outcome = MirrorOutcome::Updated {
            docs_changed: count(upserts.len()),
            docs_removed: count(plan.removed.len()),
        };
        self.apply(GenerationChange {
            root,
            upserts,
            removed: plan.removed,
        })
        .await?;
        self.diffed.store(true, Ordering::SeqCst);
        Ok(outcome)
    }

    async fn fetch_doc(&self, job: DocJob) -> Result<DocUpsert, SyncError> {
        let upsert = self.fetch_doc_inner(job).await;
        self.progress.done.fetch_add(1, Ordering::SeqCst);
        upsert
    }

    /// One document's index, then its `.metadata` and `.content` (those whose hashes changed, or both with
    /// `refetch_json`), into one upsert. A file that fails marks only this document.
    async fn fetch_doc_inner(&self, job: DocJob) -> Result<DocUpsert, SyncError> {
        // The stored rows: what changed is judged against them, and they stay when the new index cannot be read.
        let old = if job.known {
            self.files_of(job.id).await?
        } else {
            Vec::new()
        };
        let name = format!("{}.docSchema", files::prefix(&job.id));
        // The index is weighed against the budget from download to parse (and until its lines are copied out); a
        // weight never exceeds the budget, so the acquire always completes.
        let weight = job.index_weight.min(self.index_budget_bytes);
        let budget = self
            .index_budget
            .acquire_many(weight)
            .await
            .map_err(|_| closed())?;
        // An index that does not parse failed the transport's verification (B2): DownloadFailed, fetched again once
        // its retry is due; a cached one that no longer parses was quarantined and downloaded again by fetch_index;
        // one longer than its root line declared is TooLarge: DownloadFailed too.
        let index = match self
            .fetch_index(&job.index_hash, &name, job.index_weight as usize)
            .await
        {
            Ok(index) => index,
            Err(error) => {
                // Ids and numbers only (the lines are not read, so neither is any name).
                if matches!(error, SyncError::TooLarge)
                    && let Some(declared) = job.declared_files
                {
                    tracing::warn!(
                        doc = %job.id.0,
                        declared,
                        weight = job.index_weight,
                        "document index longer than its root line's file count allows"
                    );
                }
                let failure = self.failure_of(error)?;
                return Ok(DocUpsert {
                    id: job.id,
                    index_hash: job.index_hash,
                    files: old,
                    metadata: None,
                    content: None,
                    state: failure.state,
                    retry: self.retry_for(failure.state, job.retry, failure.server_wait_s),
                });
            }
        };
        let lines = index.lines().len();
        if let Some(declared) = job.declared_files
            && u32::try_from(lines).ok() != Some(declared)
        {
            // The weight trusts the declared count (a server writing 0 fails every index over 1 MiB): worth seeing.
            tracing::warn!(
                doc = %job.id.0,
                declared,
                lines,
                "root line's file count disagrees with its document index"
            );
        }
        let prefix = files::prefix(&job.id);
        // Names are not authenticated for hash-of-hashes indexes (A5 note): lines of another shape are skipped
        // before any request or row. `cached` is not stored (pl-store reads the cache in `files_of`).
        let files: Vec<FileRow> = index
            .lines()
            .iter()
            .filter(|line| files::valid_name(&prefix, &line.name))
            .map(|line| FileRow {
                name: line.name.clone(),
                hash: line.hash,
                size: line.size,
                cached: false,
            })
            .collect();
        let skipped = index.lines().len().saturating_sub(files.len());
        drop(index);
        drop(budget);
        if skipped > 0 {
            tracing::warn!(doc = %job.id.0, skipped, "document index lines skipped: names not of the document's shape");
        }
        let unchanged: HashMap<&str, Hash> = if job.refetch_json {
            HashMap::new()
        } else {
            old.iter().map(|f| (f.name.as_str(), f.hash)).collect()
        };
        // A new document's JSON is downloaded (a cached copy could only be another document's identical bytes, and
        // a first mirror then costs a fixed number of requests); a stored document's is read from the cache when
        // there (a retry or a badge re-check costs no request for a file that did not change).
        let from_cache = job.known;
        let mut state = None;
        // The longest Retry-After any of the document's blobs asked for (Option's order: None < Some).
        let mut server_wait_s: Option<u32> = None;
        let (mut metadata, mut content) = (None, None);
        let mut saw_metadata = false;
        for file in &files {
            let fresh = unchanged.get(file.name.as_str()) != Some(&file.hash);
            match files::role(&prefix, &file.name) {
                FileRole::Metadata => {
                    saw_metadata = true;
                    if fresh {
                        match self
                            .read_json(
                                &file.hash,
                                &file.name,
                                from_cache,
                                ".metadata does not parse",
                                extract_metadata,
                            )
                            .await?
                        {
                            Ok(rows) => metadata = Some(rows),
                            Err(failure) => {
                                state = worse(state, failure.state);
                                server_wait_s = server_wait_s.max(failure.server_wait_s);
                            }
                        }
                    }
                }
                FileRole::Content if fresh => {
                    match self
                        .read_json(
                            &file.hash,
                            &file.name,
                            from_cache,
                            ".content does not parse",
                            extract_content,
                        )
                        .await?
                    {
                        Ok((format_version, rows)) => {
                            if format_version > MAX_CONTENT_FORMAT {
                                state = worse(state, DocState::NewerFormat);
                            }
                            content = Some(rows);
                        }
                        Err(failure) => {
                            state = worse(state, failure.state);
                            server_wait_s = server_wait_s.max(failure.server_wait_s);
                        }
                    }
                }
                _ => {}
            }
        }
        if !saw_metadata {
            state = worse(state, self.missing_state);
        }
        let state = match state {
            Some(state) => state,
            None => self.complete_state(&prefix, &files).await,
        };
        let retry = self.retry_for(state, job.retry, server_wait_s);
        Ok(DocUpsert {
            id: job.id,
            index_hash: job.index_hash,
            files,
            metadata,
            content,
            state,
            retry,
        })
    }

    /// Payload files of `doc`: base files first, then the pages in `pages_first` in that order (every page when it
    /// is empty); thumbnails never. Progress goes to `DocState::Downloading` (at most every 100 ms), then `Ready` or
    /// `MetadataOnly`; a failure leaves `DownloadFailed` (a 404: `Incomplete` or the configured state) with no
    /// automatic retry and is returned. A document whose state came from its JSON or from a blob the server lacks
    /// keeps that state (its files are still fetched). An unknown document has nothing to fetch.
    pub async fn fetch_payload(&self, doc: DocId, pages_first: &[PageId]) -> Result<(), SyncError> {
        self.fetch_payload_with(doc, pages_first, false).await
    }

    /// The whole payload at background priority (prefetch, rest of a document after its first pages).
    #[allow(dead_code)] // B6 (engine) runs prefetch and the rest of an opened document through it
    pub(crate) async fn fetch_payload_background(&self, doc: DocId) -> Result<(), SyncError> {
        self.fetch_payload_with(doc, &[], true).await
    }

    async fn fetch_payload_with(
        &self,
        doc: DocId,
        pages_first: &[PageId],
        background: bool,
    ) -> Result<(), SyncError> {
        if self.current(doc).is_none() {
            return Ok(());
        }
        let rows = self.files_of(doc).await?;
        let prefix = files::prefix(&doc);
        let rank_of: HashMap<uuid::Uuid, usize> = pages_first
            .iter()
            .enumerate()
            .map(|(i, page)| (page.0, i.saturating_add(1)))
            .collect();
        let payload: Vec<&FileRow> = rows
            .iter()
            .filter(|f| files::is_payload(files::role(&prefix, &f.name)))
            .collect();
        let total = count(payload.len());
        let mut done = count(payload.iter().filter(|f| f.cached).count());
        let mut todo: Vec<(usize, &FileRow)> = payload
            .iter()
            .filter(|f| !f.cached)
            .filter_map(|f| match files::role(&prefix, &f.name) {
                FileRole::Base => Some((0, *f)),
                FileRole::Page(page) => match rank_of.get(&page) {
                    Some(rank) => Some((*rank, *f)),
                    None if pages_first.is_empty() => Some((usize::MAX, *f)),
                    None => None,
                },
                _ => None,
            })
            .collect();
        // Stable: base files, then each requested page, each in name order.
        todo.sort_by_key(|(rank, _)| *rank);
        // Owned names and hashes: a stream closure over borrowed rows is not general enough over their lifetime
        // for the future to be `Send` (rustc's higher-ranked closure inference), and the engine needs it `Send`.
        let todo: Vec<(Hash, String)> = todo
            .into_iter()
            .map(|(_, file)| (file.hash, file.name.clone()))
            .collect();
        drop(rows);
        // From here a cancelled fetch hands the document back to its files' state (review Minor 4).
        let mut guard = PayloadGuard {
            armed: !todo.is_empty(),
            doc,
            store: self.store.clone(),
            applying: self.applying.clone(),
        };
        if !todo.is_empty() {
            self.write_progress(doc, &prefix, done, total).await?;
        }
        let lane = background.then_some(&self.background);
        let mut first_error = None;
        {
            let mut results = std::pin::pin!(
                stream::iter(todo)
                    .map(|(hash, name): (Hash, String)| async move {
                        let _slow = match lane {
                            Some(lane) => Some(lane.acquire().await.map_err(|_| closed())?),
                            None => None,
                        };
                        let _permit = self.permits.acquire().await.map_err(|_| closed())?;
                        self.transport
                            .get_blob_to_cache(&hash, &name, &self.blobs)
                            .await
                            .map(|_| ())
                    })
                    .buffer_unordered(PARALLEL)
            );
            let mut written = Instant::now();
            while let Some(result) = results.next().await {
                match result {
                    Ok(()) => {
                        done = done.saturating_add(1);
                        if written.elapsed() >= STATE_EVERY {
                            self.write_progress(doc, &prefix, done, total).await?;
                            written = Instant::now();
                        }
                    }
                    Err(error) => {
                        // An answer about the account, or the server asking to slow down, would come back for every
                        // other file too: stop asking (the requests still in flight are dropped with the stream).
                        let stop = concerns_the_account(&error)
                            || matches!(error, SyncError::TooManyRequests { .. });
                        first_error.get_or_insert(error);
                        if stop {
                            break;
                        }
                    }
                }
            }
        }
        self.settle_payload(doc, &prefix, first_error.as_ref())
            .await?;
        guard.armed = false;
        first_error.map_or(Ok(()), Err)
    }

    /// The document's state and retry and its index hash, as the catalogue holds them now; `None` when the
    /// catalogue does not know it.
    fn current(&self, doc: DocId) -> Option<Current> {
        let snapshot = self.store.snapshot();
        let at = snapshot
            .docs
            .binary_search_by_key(&doc, |row| row.id)
            .ok()?;
        snapshot.docs.get(at).map(|row| Current {
            state: row.state,
            retry: row.retry,
            index_hash: row.index_hash,
        })
    }

    /// Whether the document's index, `.metadata` and `.content` are all cached (`rows` as `files_of` read them):
    /// then an `Incomplete` or `Archived` it carries came from a payload blob, not from its JSON or its index.
    fn json_cached(&self, index_hash: &Hash, prefix: &str, rows: &[FileRow]) -> bool {
        let cached = |role: FileRole| {
            rows.iter()
                .find(|f| files::role(prefix, &f.name) == role)
                .is_some_and(|f| f.cached)
        };
        cached(FileRole::Metadata)
            && cached(FileRole::Content)
            && self.blobs.get_index(index_hash).ok().flatten().is_some()
    }

    /// Whether a payload of `doc` may write its state now (`rows` as `files_of` read them).
    fn payload_owns(&self, now: Current, prefix: &str, rows: &[FileRow]) -> bool {
        payload_owns_state(now.state, now.retry, || {
            self.json_cached(&now.index_hash, prefix, rows)
        })
    }

    /// A `Downloading` progress write. It is skipped while a poll, `refetch` or library check holds `applying` (that
    /// one is about to write the row, or just has), and unless the payload still owns the document's state, read
    /// again here: a badge a poll applied while the payload ran is never overwritten (review Important 1).
    async fn write_progress(
        &self,
        doc: DocId,
        prefix: &str,
        done: u32,
        total: u32,
    ) -> Result<(), SyncError> {
        let Ok(_applying) = self.applying.try_lock() else {
            return Ok(());
        };
        let Some(now) = self.current(doc) else {
            return Ok(());
        };
        // A `Downloading` is this payload's own (no poll writes one); anything else is judged with the rows.
        let owned = matches!(now.state, DocState::Downloading { .. }) || {
            let rows = self.files_of(doc).await?;
            self.payload_owns(now, prefix, &rows)
        };
        if owned {
            self.set_state(doc, DocState::Downloading { done, total })
                .await?;
        }
        Ok(())
    }

    /// The payload's final state write, under `applying` (it waits for a poll, `refetch` or library check to finish)
    /// and against the row and file rows as they are now: `error`'s state (a 404 is `Incomplete` or the configured
    /// state, anything about the document `DownloadFailed`), else the state the files explain. A state the payload
    /// does not own is left as it is.
    async fn settle_payload(
        &self,
        doc: DocId,
        prefix: &str,
        error: Option<&SyncError>,
    ) -> Result<(), SyncError> {
        let _applying = self.applying.lock().await;
        let Some(now) = self.current(doc) else {
            return Ok(());
        };
        let rows = self.files_of(doc).await?;
        if !self.payload_owns(now, prefix, &rows) {
            return Ok(());
        }
        let state = match error {
            Some(error) if !concerns_the_account(error) => self.state_for(error),
            // Done, or stopped by something that is not the document's fault: its files decide.
            _ => ready_if_cached(prefix, &rows),
        };
        self.set_state(doc, state).await
    }

    /// Re-fetches one document's index and JSON (the Retry badge); one catalogue transaction.
    #[allow(dead_code)] // B6 (engine) runs it for `SyncHandle::retry`
    pub(crate) async fn refetch(&self, doc: DocId) -> Result<(), SyncError> {
        let _applying = self.applying.lock().await;
        let job = {
            let snapshot = self.store.snapshot();
            let Ok(at) = snapshot.docs.binary_search_by_key(&doc, |row| row.id) else {
                return Ok(());
            };
            let Some(row) = snapshot.docs.get(at) else {
                return Ok(());
            };
            DocJob {
                id: doc,
                index_hash: row.index_hash,
                refetch_json: true,
                retry: row.retry,
                known: true,
                // No root line at hand: any index up to the transport's limit (one document, under `applying`).
                index_weight: diff::MAX_INDEX_WEIGHT,
                declared_files: None,
            }
        };
        let Some(root) = self.stored_root().await? else {
            return Ok(());
        };
        let upsert = self.fetch_doc_inner(job).await?;
        self.apply(GenerationChange {
            root,
            upserts: vec![upsert],
            removed: Vec::new(),
        })
        .await
    }

    /// "Verify library" (ACC-07): brings the catalogue to the server root, then re-hashes every cached blob of
    /// every catalogued document locally (both namespaces). A blob that no longer matches its name is moved to
    /// quarantine, and a `Ready` document whose payload is no longer all cached becomes `MetadataOnly` (it is
    /// fetched again on open). Nothing is sent anywhere.
    pub async fn verify_library(&self) -> Result<VerifyReport, SyncError> {
        let _applying = self.applying.lock().await;
        self.poll_locked().await?;
        let snapshot = self.store.snapshot();
        // The v4-name strictness of the transport (B2), from the schema the applied root reported.
        let strict_v4 = self
            .stored_root()
            .await?
            .is_some_and(|root| root.schema >= 4);
        let mut check = Check {
            report: VerifyReport {
                docs: count(snapshot.docs.len()),
                ..VerifyReport::default()
            },
            seen: HashMap::new(),
            strict_v4,
        };
        if let Some(root) = snapshot.root_hash {
            self.check(&mut check, root, BlobKind::Index, true).await?;
        }
        for row in &snapshot.docs {
            self.check(&mut check, row.index_hash, BlobKind::Index, true)
                .await?;
            let prefix = files::prefix(&row.id);
            let mut payload_cached = true;
            for file in self.files_of(row.id).await? {
                let role = files::role(&prefix, &file.name);
                let required = matches!(role, FileRole::Metadata | FileRole::Content);
                let intact = self
                    .check(&mut check, file.hash, BlobKind::File, required)
                    .await?;
                payload_cached &= intact || !files::is_payload(role);
            }
            if row.state == DocState::Ready && !payload_cached {
                self.set_state(row.id, DocState::MetadataOnly).await?;
            }
        }
        let mut report = check.report;
        report.missing.sort();
        report.missing.dedup();
        report.corrupt.sort();
        report.corrupt.dedup();
        Ok(report)
    }

    /// Checks one cached blob of `verify_library`, hashing it once however many documents list it; true when it is
    /// cached and intact. An index is checked as the transport checks it (a parse, in a parse slot).
    async fn check(
        &self,
        check: &mut Check,
        hash: Hash,
        kind: BlobKind,
        required: bool,
    ) -> Result<bool, SyncError> {
        let key = (hash, kind == BlobKind::Index);
        let verdict = match check.seen.get(&key) {
            Some(verdict) => *verdict,
            None => {
                let mapped = match kind {
                    BlobKind::File => self.blobs.get(&hash),
                    BlobKind::Index => self.blobs.get_index(&hash),
                };
                let verdict = match mapped {
                    Ok(None) => None,
                    Ok(Some(map)) => {
                        let strict_v4 = check.strict_v4;
                        let job =
                            move || verify::verify(&hash, kind, &map, None, strict_v4).is_ok();
                        Some(match kind {
                            BlobKind::Index => self.parse(job).await?,
                            BlobKind::File => self.cpu.run(job).await?,
                        })
                    }
                    Err(StoreError::Io(error)) => {
                        return Err(SyncError::Store(StoreError::Io(error)));
                    }
                    // Over its size limit, or not a regular file.
                    Err(_) => Some(false),
                };
                if verdict == Some(false) {
                    self.quarantine(
                        &hash,
                        kind,
                        "verify_library: the bytes do not match the name",
                    )
                    .await;
                }
                check.seen.insert(key, verdict);
                verdict
            }
        };
        match verdict {
            None => {
                if required {
                    check.report.missing.push(hash);
                }
                Ok(false)
            }
            Some(intact) => {
                check.report.blobs_checked = check.report.blobs_checked.saturating_add(1);
                if !intact {
                    check.report.corrupt.push(hash);
                }
                Ok(intact)
            }
        }
    }
}

/// The running state of one `verify_library`.
struct Check {
    report: VerifyReport,
    /// `(name, is an index)` → `None` absent, `Some(intact)`.
    seen: HashMap<(Hash, bool), Option<bool>>,
    strict_v4: bool,
}
