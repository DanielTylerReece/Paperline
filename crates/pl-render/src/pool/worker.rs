// SPDX-License-Identifier: AGPL-3.0-or-later
//! One MuPDF worker thread: its own context family, its own documents and display lists. Task C2b.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )
)]

use std::collections::{HashMap, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Once, PoisonError};
use std::thread::JoinHandle;

use crossbeam_channel::{Receiver, Select, Sender, TryRecvError, TrySendError};
use zeroize::Zeroizing;

use crate::error::RenderError;
use crate::geom::DocKey;
use crate::pool::buffers::BufferPool;
use crate::pool::queue::{Epochs, Job, JobKind, JobQueue};
use crate::pool::{MemoryMode, RenderEvent, jobs};

/// Display lists kept per document per worker (spec §8.3); half of it while hidden or under
/// memory pressure.
pub(crate) const LIST_CAP: usize = 32;
/// Failures in a row that make a worker reopen a document the first time (spec §8.2).
pub(crate) const REOPEN_AFTER: u32 = 3;
/// Each reopen attempt doubles the failures in a row the next one needs (3, 6, 12, ...), up to
/// `REOPEN_AFTER << MAX_REOPEN_DOUBLINGS` (3,072): a damaged document whose pages keep failing
/// (prefetch walking a broken region, say) is reparsed a few times, not every third page.
const MAX_REOPEN_DOUBLINGS: u32 = 10;

/// State shared by the pool front and every worker.
pub(crate) struct Shared {
    /// The caller's event channel.
    pub(crate) out: Sender<RenderEvent>,
    /// Never carries a message: the pool drops the sending side when it shuts down, which wakes
    /// a worker waiting on a full `out` ([`Shared::send`]) and stops a tile job between tiles.
    pub(crate) stop: Receiver<()>,
    pub(crate) epochs: Epochs,
    pub(crate) buffers: Arc<BufferPool>,
    /// Documents reopened after [`REOPEN_AFTER`] failures in a row.
    pub(crate) reopens: AtomicU64,
    /// Jobs that failed or panicked.
    pub(crate) page_errors: AtomicU64,
    /// Jobs a full queue lane dropped (the job queued longest; not always the stalest request,
    /// because a refreshed job keeps its place).
    pub(crate) queue_drops: AtomicU64,
    /// Display lists recorded: page-entry cache misses.
    pub(crate) lists_recorded: AtomicU64,
}

impl Shared {
    /// Sends `ev` to the caller. A full channel blocks the worker (backpressure) until the caller
    /// takes an event or the pool shuts down; then the event is dropped. A receiver that is gone
    /// drops it too: nobody is listening.
    pub(crate) fn send(&self, ev: RenderEvent) {
        let ev = match self.out.try_send(ev) {
            Ok(()) | Err(TrySendError::Disconnected(_)) => return,
            Err(TrySendError::Full(ev)) => ev,
        };
        let mut wait = Select::new();
        let send = wait.send(&self.out);
        wait.recv(&self.stop);
        let ready = wait.select();
        if ready.index() == send {
            let _ = ready.send(&self.out, ev);
        } else {
            let _ = ready.recv(&self.stop);
        }
    }

    /// Whether the pool is shutting down.
    pub(crate) fn stopping(&self) -> bool {
        matches!(self.stop.try_recv(), Err(TryRecvError::Disconnected))
    }
}

/// A cached page: its display list and its fz page-space bounds.
pub(crate) struct PageEntry {
    pub(crate) list: mupdf::DisplayList,
    pub(crate) bounds: mupdf::Rect,
}

/// A document as one worker holds it.
pub(crate) struct OpenDoc {
    pub(crate) doc: mupdf::Document,
    pub(crate) path: PathBuf,
    pub(crate) password: Option<Zeroizing<String>>,
    pub(crate) locked: bool,
    pub(crate) failures: u32,
    /// Reopen attempts since the caller opened the document; sets the next threshold.
    pub(crate) reopen_attempts: u32,
    pub(crate) lists: quick_cache::unsync::Cache<u32, Rc<PageEntry>>,
}

/// A message that changes what a worker holds; applied before any job (spec §8.2).
pub(crate) enum Control {
    /// Open (or reopen) `doc`; `report` makes this worker the one that answers the caller.
    Open {
        doc: DocKey,
        path: PathBuf,
        password: Option<Zeroizing<String>>,
        report: bool,
    },
    Close(DocKey),
    Mode(MemoryMode),
}

/// What one worker has been asked to do.
#[derive(Default)]
pub(crate) struct InboxState {
    pub(crate) control: VecDeque<Control>,
    pub(crate) jobs: JobQueue,
    pub(crate) prefetch_paused: bool,
    pub(crate) shutdown: bool,
}

/// A worker's inbox: the pool front writes, the worker waits on `ready`.
#[derive(Default)]
pub(crate) struct Inbox {
    pub(crate) state: Mutex<InboxState>,
    pub(crate) ready: Condvar,
}

impl Inbox {
    /// The state, recovered if a panic poisoned the lock (spec §8.2 per-job isolation).
    pub(crate) fn lock(&self) -> MutexGuard<'_, InboxState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The pool front's handle on one worker.
pub(crate) struct Handle {
    pub(crate) inbox: Arc<Inbox>,
    pub(crate) thread: Option<JoinHandle<()>>,
}

/// Starts worker `index` (thread `pl-mupdf-<index>`) with a MuPDF store of `store_bytes`.
pub(crate) fn spawn(
    index: usize,
    store_bytes: usize,
    shared: Arc<Shared>,
) -> std::io::Result<Handle> {
    let inbox = Arc::new(Inbox::default());
    let worker_inbox = Arc::clone(&inbox);
    let thread = std::thread::Builder::new()
        .name(format!("pl-mupdf-{index}"))
        .spawn(move || run(index, store_bytes, &worker_inbox, &shared))?;
    Ok(Handle {
        inbox,
        thread: Some(thread),
    })
}

/// Held across every MuPDF context creation in this process that pl-render starts (G15). Each
/// `fz_new_context` seeds MuPDF 1.27.2's PRNG through `fz_seed48`, which writes a function-static
/// buffer under no lock (source/fitz/random.c:89-93), so two creations at once are a data race in
/// MuPDF's C (ThreadSanitizer, nightly run 48811474092; harmless in value, as nothing reads that
/// buffer). The creations are mupdf-rs's shared base context ([`prepare_mupdf`]) and each
/// worker's own ([`init_context`]); a clone of the shared context does not seed. MuPDF 1.28.5
/// replaced that PRNG (b4482e76cd), so once mupdf-rs vendors 1.28.5 or later this lock guards
/// nothing and can go.
static CONTEXT_CREATION: Mutex<()> = Mutex::new(());

/// [`CONTEXT_CREATION`] held by this thread until dropped.
struct Creating {
    _guard: MutexGuard<'static, ()>,
}

/// [`CONTEXT_CREATION`], recovered if a panic poisoned it.
fn creation_lock() -> Creating {
    let guard = CONTEXT_CREATION
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    #[cfg(test)]
    HOLDING_CREATION.with(|h| h.set(true));
    Creating { _guard: guard }
}

#[cfg(test)]
impl Drop for Creating {
    fn drop(&mut self) {
        HOLDING_CREATION.with(|h| h.set(false));
    }
}

/// MuPDF's process-wide state that it builds lazily with no lock, built once before any worker
/// starts (G15). `RenderPool::start` calls it before it spawns a worker, so that state is ordered
/// before everything a worker does:
///
/// - mupdf-rs's shared base context, otherwise created by the first MuPDF call of any thread
///   without a context of its own, at any time and on any thread, racing a worker's own creation
///   (see [`CONTEXT_CREATION`]);
/// - MuPDF's AES tables ([`build_aes_tables`]), otherwise built by the first AES use of the
///   process: in the app, the first encrypted PDF opened, which every worker opens at once.
///
/// Only the first call in the process does anything, and it returns when both are done (a failure
/// is logged). mupdf-rs creates the shared context on a thread's first MuPDF call and leaves that
/// thread a clone of it, so a short-lived helper thread (`pl-mupdf-init`) does the work and is
/// joined: the caller's thread gets no MuPDF context. Only when no thread can be started does the
/// caller do it itself. Holding [`CONTEXT_CREATION`] meanwhile cannot deadlock: the only other
/// holders are workers creating their own contexts, which never wait for the shared one.
pub(crate) fn prepare_mupdf() {
    static PREPARED: Once = Once::new();
    prepare_mupdf_once(&PREPARED);
}

/// [`prepare_mupdf`] with its `Once` as a parameter, so a test can run the work.
fn prepare_mupdf_once(ready: &Once) {
    #[cfg(test)]
    PREPARE_CALLS.with(|n| n.set(n.get() + 1));
    ready.call_once(|| {
        let _creating = creation_lock();
        #[cfg(test)]
        note_creation();
        let prepare = || {
            mupdf::Context::get(); // forces the shared base context
            build_aes_tables()
        };
        let helper = std::thread::Builder::new()
            .name("pl-mupdf-init".to_owned())
            .spawn(prepare);
        let outcome = match helper {
            Ok(helper) => helper.join(),
            Err(e) => {
                tracing::warn!(
                    kind = ?e.kind(),
                    "no helper thread: MuPDF's shared state is prepared on the calling thread"
                );
                catch_unwind(prepare)
            }
        };
        let outcome = bounded(outcome);
        #[cfg(test)]
        note_prepared(matches!(outcome, Ok(Ok(true))));
        if let Some((cause, error, message)) = preparation_problem(&outcome) {
            match error {
                Some(error) => tracing::warn!(cause, error, "{message}"),
                None => tracing::warn!(cause, "{message}"),
            }
        }
    });
}

/// The preparation's outcome with a warm-up error reduced to its bounded kind ([`error_kind`]):
/// MuPDF's message can name a file, so only the kind is ever logged (spec §13.3).
fn bounded(
    outcome: std::thread::Result<Result<bool, mupdf::Error>>,
) -> std::thread::Result<Result<bool, &'static str>> {
    outcome.map(|done| done.map_err(|e| error_kind(&RenderError::from(e))))
}

/// What a finished preparation logs, as `(cause, error kind, message)`; `None` when both parts
/// were done.
fn preparation_problem(
    outcome: &std::thread::Result<Result<bool, &'static str>>,
) -> Option<(&'static str, Option<&'static str>, &'static str)> {
    match outcome {
        Ok(Ok(true)) => None,
        Ok(Ok(false)) => Some((
            "inert",
            None,
            "MuPDF's AES warm-up wrote no AES-encrypted string: the AES tables were not built ahead of the workers",
        )),
        Ok(Err(kind)) => Some((
            "warm-up error",
            Some(*kind),
            "MuPDF's AES warm-up failed: the AES tables were not built ahead of the workers",
        )),
        // mupdf-rs panics when it cannot create the shared context, and PdfDocument::new panics
        // when MuPDF cannot create a document: either way the preparing thread panicked.
        Err(_) => Some((
            "panic",
            None,
            "MuPDF's shared state could not be prepared (a panic on the preparing thread)",
        )),
    }
}

/// Runs MuPDF's AES key schedule once, so its tables exist before any worker decrypts (G15):
/// `fz_aes_setkey_enc` builds them on the process's first AES use with no lock
/// (source/fitz/crypt-aes.c:105-196), and two first uses at once race on `aes_init_done` and the
/// tables (ThreadSanitizer, the first encrypted PDF opened on idle workers). Writing a tiny
/// encrypted PDF is the safe API's way in. MuPDF master still builds the tables this way (G15
/// investigation), so this stays until an upstream MuPDF builds them under a lock or ships
/// constant tables. Building MuPDF with `XYSSL_AES_ROM_TABLES` is not such a fix: in this source
/// the macro only skips the generation (crypt-aes.c:191-197), and the tables stay zero-initialised
/// statics with no constant version (:78-96), so AES would run on zeroed tables (G47).
///
/// Returns whether the written PDF holds the probe string AES-encrypted ([`reached_aes`]): the
/// proof that the key schedule ran. `false` means a mupdf-rs change made the warm-up inert.
fn build_aes_tables() -> Result<bool, mupdf::Error> {
    let doc = mupdf::pdf::PdfDocument::new();
    // One string for the writer to encrypt. AES-128 (security handler revision 4) encrypts it with
    // fz_aes_setkey_enc and checks passwords with MD5 and RC4 only, so this costs microseconds;
    // AES-256 would run its revision 6 password hash, about 2 MB of AES.
    doc.catalog()?
        .dict_put(AES_PROBE_KEY, doc.new_string(AES_PROBE)?)?;
    let mut options = mupdf::pdf::PdfWriteOptions::default();
    options
        .set_encryption(mupdf::pdf::Encryption::Aes128)
        .set_user_password("aes")
        .set_owner_password("aes");
    let mut pdf = Vec::new();
    doc.write_to_with_options(&mut pdf, options)?;
    Ok(reached_aes(&pdf))
}

/// The catalogue key and string [`build_aes_tables`] writes.
const AES_PROBE_KEY: &str = "PlAesProbe";
const AES_PROBE: &str = "pl-aes-warm-up";

/// Whether `pdf` holds [`AES_PROBE`] encrypted with AES-128: an `/AESV2` crypt filter, and the
/// probe's key followed by a hex string as long as AESV2 makes the probe (a 16-byte IV, then the
/// probe padded to whole 16-byte blocks). The probe is in the clear (`Encryption::None`), RC4
/// keeps its length, and a missing probe has no key, so each of those reads `false`.
fn reached_aes(pdf: &[u8]) -> bool {
    let find = |needle: &[u8]| pdf.windows(needle.len()).position(|w| w == needle);
    let Some(at) = find(format!("/{AES_PROBE_KEY}").as_bytes()) else {
        return false;
    };
    let rest = pdf.get(at + 1 + AES_PROBE_KEY.len()..).unwrap_or_default();
    let rest = rest.trim_ascii_start();
    let Some(hex) = rest.strip_prefix(b"<") else {
        return false;
    };
    let digits = hex.iter().take_while(|b| b.is_ascii_hexdigit()).count();
    let aesv2_len = 16 + (AES_PROBE.len() / 16 + 1) * 16;
    find(b"/AESV2").is_some()
        && hex.get(digits) == Some(&b'>')
        && digits == 2 * aesv2_len
        && find(AES_PROBE.as_bytes()).is_none()
}

/// Gives the calling worker a MuPDF context of its own (`mupdf::init_thread_context`), created
/// holding [`CONTEXT_CREATION`].
fn init_context(store_bytes: usize) -> Result<(), mupdf::Error> {
    let _creating = creation_lock();
    #[cfg(test)]
    note_creation();
    mupdf::init_thread_context(Some(store_bytes))
}

#[cfg(test)]
thread_local! {
    /// How often this thread called [`prepare_mupdf`] (tests).
    pub(crate) static PREPARE_CALLS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    /// Whether this thread holds [`CONTEXT_CREATION`]: set and cleared by [`Creating`] (tests).
    static HOLDING_CREATION: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Each preparation that ran: the calling thread and whether it fully succeeded (tests).
#[cfg(test)]
static PREPARATIONS: Mutex<Vec<(std::thread::ThreadId, bool)>> = Mutex::new(Vec::new());

/// Records one preparation in [`PREPARATIONS`] (tests).
#[cfg(test)]
fn note_prepared(ok: bool) {
    PREPARATIONS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push((std::thread::current().id(), ok));
}

/// Each MuPDF context creation started in this module: the creating thread and whether that
/// thread held [`CONTEXT_CREATION`] then (tests).
#[cfg(test)]
pub(crate) static CREATIONS: Mutex<Vec<(std::thread::ThreadId, bool)>> = Mutex::new(Vec::new());

/// Records one context creation in [`CREATIONS`] (tests).
#[cfg(test)]
fn note_creation() {
    let held = HOLDING_CREATION.with(std::cell::Cell::get);
    CREATIONS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push((std::thread::current().id(), held));
}

/// The worker loop. Every MuPDF object it creates is created and dropped on this thread.
fn run(index: usize, store_bytes: usize, inbox: &Inbox, shared: &Shared) {
    if init_context(store_bytes).is_err() {
        tracing::warn!(
            worker = index,
            "no MuPDF context of its own: this worker uses the shared context"
        );
    }
    let mut docs: HashMap<DocKey, OpenDoc> = HashMap::new();
    let mut mode = MemoryMode::Normal;
    while let Some((controls, job)) = next_work(inbox) {
        for control in controls {
            apply(control, &mut docs, &mut mode, shared, index);
        }
        if let Some(job) = job
            && !shared.epochs.is_stale(job.doc, job.epoch)
        {
            run_job(&job, &mut docs, shared, index);
        }
    }
    // `docs` drops here, on this thread, before the thread's MuPDF context does.
}

/// Waits for work: every queued control message, or else the next job. `None` on shutdown.
fn next_work(inbox: &Inbox) -> Option<(VecDeque<Control>, Option<Job>)> {
    let mut state = inbox.lock();
    loop {
        if state.shutdown {
            return None;
        }
        if !state.control.is_empty() {
            return Some((std::mem::take(&mut state.control), None));
        }
        let paused = state.prefetch_paused;
        if let Some(job) = state.jobs.pop(paused) {
            return Some((VecDeque::new(), Some(job)));
        }
        state = inbox
            .ready
            .wait(state)
            .unwrap_or_else(PoisonError::into_inner);
    }
}

/// Applies one control message. A Mode resizes every display-list cache in place (shrinking
/// evicts at once and keeps the lists the cache values most) and sizes those opened later.
fn apply(
    control: Control,
    docs: &mut HashMap<DocKey, OpenDoc>,
    mode: &mut MemoryMode,
    shared: &Shared,
    index: usize,
) {
    match control {
        Control::Open {
            doc,
            path,
            password,
            report,
        } => match open_document(&path, password.as_deref().map(String::as_str)) {
            Ok((handle, locked)) => {
                docs.insert(
                    doc,
                    OpenDoc {
                        doc: handle,
                        path,
                        password,
                        locked,
                        failures: 0,
                        reopen_attempts: 0,
                        lists: list_cache(*mode),
                    },
                );
                if locked && report {
                    shared.send(RenderEvent::NeedsPassword { doc });
                }
            }
            Err(e) => {
                // The key now names a file that did not open: drop what it named before.
                docs.remove(&doc);
                tracing::warn!(
                    doc = doc.0,
                    worker = index,
                    error = error_kind(&e),
                    "document did not open"
                );
                if report {
                    // The session shows "Unable to view" (VIEW-12).
                    shared.send(RenderEvent::Info { doc, info: Err(e) });
                }
            }
        },
        Control::Close(doc) => {
            docs.remove(&doc);
        }
        Control::Mode(m) => {
            *mode = m;
            for open in docs.values_mut() {
                set_list_capacity(&mut open.lists, m);
            }
        }
    }
}

/// Runs one job in isolation: an error or a panic becomes a `PageError` (an `Info` error for an
/// info job), drops the page's display list and counts towards reopening the document.
fn run_job(job: &Job, docs: &mut HashMap<DocKey, OpenDoc>, shared: &Shared, index: usize) {
    let Some(open) = docs.get_mut(&job.doc) else {
        report(shared, job, RenderError::MuPdf("document not open".into()));
        return;
    };
    if open.locked {
        report(shared, job, RenderError::Password);
        return;
    }
    let error = match catch_unwind(AssertUnwindSafe(|| jobs::run(job, open, shared))) {
        Ok(Ok(())) => {
            open.failures = 0;
            return;
        }
        Ok(Err(e)) => e,
        Err(_) => RenderError::MuPdf("internal error".into()),
    };
    shared.page_errors.fetch_add(1, Ordering::Relaxed);
    tracing::warn!(
        doc = job.doc.0,
        page = job.page,
        worker = index,
        error = error_kind(&error),
        "render job failed"
    );
    if !matches!(job.kind, JobKind::Info) {
        open.lists.remove(&job.page);
    }
    open.failures = open.failures.saturating_add(1);
    if open.failures >= reopen_threshold(open.reopen_attempts) {
        reopen(job.doc, open, shared, index);
    }
    // After any reopen: whoever sees this error sees the worker's state after it.
    report(shared, job, error);
}

/// The failures in a row that trigger the next reopen after `attempts` earlier ones.
fn reopen_threshold(attempts: u32) -> u32 {
    REOPEN_AFTER << attempts.min(MAX_REOPEN_DOUBLINGS)
}

/// Reopens (and re-authenticates) a document that failed [`reopen_threshold`] times in a row and
/// empties its display lists; keeps the open one if the file no longer opens. Either way the run
/// of failures starts again and the next reopen needs twice as many; a success restarts the run
/// but not the doubling, which only a new `open` from the caller resets.
fn reopen(key: DocKey, open: &mut OpenDoc, shared: &Shared, index: usize) {
    open.failures = 0;
    open.reopen_attempts = open.reopen_attempts.saturating_add(1);
    match open_document(&open.path, open.password.as_deref().map(String::as_str)) {
        Ok((doc, locked)) => {
            open.lists.clear();
            open.doc = doc;
            open.locked = locked;
            shared.reopens.fetch_add(1, Ordering::Relaxed);
            tracing::info!(
                doc = key.0,
                worker = index,
                "document reopened after repeated failures"
            );
        }
        Err(e) => tracing::warn!(
            doc = key.0,
            worker = index,
            error = error_kind(&e),
            "reopen failed: keeping the open document"
        ),
    }
}

/// Tells the caller why `job` failed.
fn report(shared: &Shared, job: &Job, reason: RenderError) {
    let ev = match job.kind {
        JobKind::Info => RenderEvent::Info {
            doc: job.doc,
            info: Err(reason),
        },
        _ => RenderEvent::PageError {
            doc: job.doc,
            page: job.page,
            reason,
        },
    };
    shared.send(ev);
}

/// Opens and, if needed, authenticates; `Ok((doc, locked))`.
pub(crate) fn open_document(
    path: &Path,
    password: Option<&str>,
) -> Result<(mupdf::Document, bool), RenderError> {
    let mut doc = mupdf::Document::open(path)?;
    let locked = if doc.needs_password()? {
        match password {
            Some(p) => !doc.authenticate(p)?,
            None => true,
        }
    } else {
        false
    };
    Ok((doc, locked))
}

/// How many display lists a document keeps per worker in `mode`.
fn list_cap(mode: MemoryMode) -> usize {
    match mode {
        MemoryMode::Normal => LIST_CAP,
        MemoryMode::Hidden | MemoryMode::Pressure => LIST_CAP / 2,
    }
}

/// An empty display-list LRU sized for `mode` (an unweighted cache counts items).
fn list_cache(mode: MemoryMode) -> quick_cache::unsync::Cache<u32, Rc<PageEntry>> {
    quick_cache::unsync::Cache::new(list_cap(mode))
}

/// Resizes a display-list LRU for `mode`: shrinking evicts down to the new size at once and keeps
/// the lists the cache values most; growing keeps everything.
fn set_list_capacity<V>(lists: &mut quick_cache::unsync::Cache<u32, V>, mode: MemoryMode) {
    lists.set_capacity(list_cap(mode) as u64);
}

/// A loggable name for an error: MuPDF's messages can contain the file path, so a
/// `RenderError` is never logged with its text (spec §13.3).
pub(crate) fn error_kind(e: &RenderError) -> &'static str {
    match e {
        RenderError::MuPdf(_) => "mupdf",
        RenderError::Password => "password",
        RenderError::Io(_) => "io",
        RenderError::Output(_) => "output",
        RenderError::Format(_) => "format",
        RenderError::Cancelled => "cancelled",
        RenderError::BadPenFile(_) => "pen file",
        RenderError::Calibration(_) => "calibration",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_and_pressure_halve_a_display_list_cache_and_normal_restores_it() {
        let mut lists: quick_cache::unsync::Cache<u32, u32> =
            quick_cache::unsync::Cache::new(list_cap(MemoryMode::Normal));
        for page in 0..40 {
            lists.insert(page, page);
        }
        assert_eq!(
            lists.len(),
            LIST_CAP,
            "an unweighted cache holds LIST_CAP items"
        );
        for mode in [MemoryMode::Hidden, MemoryMode::Pressure] {
            set_list_capacity(&mut lists, mode);
            assert_eq!(lists.capacity(), 16);
            assert!(
                lists.len() <= 16,
                "{mode:?} evicted at once: {}",
                lists.len()
            );
            assert!(!lists.is_empty(), "{mode:?} kept half, not nothing");
        }
        set_list_capacity(&mut lists, MemoryMode::Normal);
        assert_eq!(lists.capacity(), 32);
        for page in 100..140 {
            lists.insert(page, page);
        }
        assert_eq!(lists.len(), LIST_CAP, "room for LIST_CAP again");
        assert_eq!(list_cache(MemoryMode::Hidden).capacity(), 16);
        assert_eq!(list_cache(MemoryMode::Normal).capacity(), 32);
    }

    #[test]
    fn the_reopen_threshold_doubles_and_stops_doubling() {
        let got: Vec<u32> = [0, 1, 2, 10, 11, u32::MAX].map(reopen_threshold).to_vec();
        assert_eq!(got, [3, 6, 12, 3072, 3072, 3072]);
    }

    #[test]
    fn errors_are_logged_by_kind_without_their_text() {
        let e = RenderError::MuPdf("cannot open file '/synthetic/path.pdf'".into());
        assert_eq!(error_kind(&e), "mupdf");
        assert_eq!(error_kind(&RenderError::Password), "password");
    }

    #[test]
    fn a_wrong_password_leaves_the_document_locked_and_the_right_one_unlocks_it() {
        prepare_mupdf(); // the AES tables before this thread's AES use (G47)
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lock.pdf");
        std::fs::write(&path, pl_testkit::pdf::encrypted_pdf("synthetic-pass", 1)).unwrap();
        assert!(open_document(&path, None).unwrap().1);
        assert!(open_document(&path, Some("wrong")).unwrap().1);
        assert!(!open_document(&path, Some("synthetic-pass")).unwrap().1);
        let plain = dir.path().join("plain.pdf");
        std::fs::write(&plain, pl_testkit::pdf::text_pdf(1, 612.0, 792.0, 1)).unwrap();
        assert!(
            !open_document(&plain, None).unwrap().1,
            "no password needed"
        );
        assert!(open_document(&dir.path().join("missing.pdf"), None).is_err());
    }

    // --- G15: every MuPDF context creation holds CONTEXT_CREATION (fz_seed48's static buffer).

    /// The creations [`CREATIONS`] recorded on thread `id`.
    fn creations_on(id: std::thread::ThreadId) -> Vec<bool> {
        CREATIONS
            .lock()
            .unwrap()
            .iter()
            .filter(|(t, _)| *t == id)
            .map(|(_, held)| *held)
            .collect()
    }

    #[test]
    fn every_worker_creates_its_own_mupdf_context_holding_the_creation_lock() {
        let (tx, _rx) = crossbeam_channel::bounded(4);
        let pool = crate::pool::RenderPool::new(3, 16 << 20, tx);
        let workers: Vec<std::thread::ThreadId> = pool
            .handles
            .iter()
            .map(|h| h.thread.as_ref().unwrap().thread().id())
            .collect();
        assert_eq!(workers.len(), 3);
        pool.shutdown(); // joins: each worker created its context before it looked for work
        for id in workers {
            assert_eq!(
                creations_on(id),
                [true],
                "one creation on worker {id:?}, holding the lock"
            );
        }
    }

    #[test]
    fn preparing_holds_the_creation_lock_builds_the_shared_state_and_keeps_mupdf_off_the_caller() {
        // The process's own preparation first, on this thread, so the AES warm-up of the local
        // preparation below is never the process's first AES use (G47). The checks are all
        // about the scoped thread, which this call leaves untouched.
        prepare_mupdf();
        let ready = Once::new();
        std::thread::scope(|s| {
            s.spawn(|| {
                let me = std::thread::current().id();
                prepare_mupdf_once(&ready);
                assert!(ready.is_completed());
                assert_eq!(
                    creations_on(me),
                    [true],
                    "the caller held the lock while the helper prepared MuPDF"
                );
                let prepared: Vec<bool> = PREPARATIONS
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|(t, _)| *t == me)
                    .map(|(_, ok)| *ok)
                    .collect();
                assert_eq!(
                    prepared,
                    [true],
                    "the shared context and the AES tables were both built"
                );
                assert!(
                    matches!(
                        mupdf::set_store_max_size(0),
                        Err(mupdf::Error::AlreadyInitialized)
                    ),
                    "the shared context exists"
                );
                assert!(
                    init_context(MIN_TEST_STORE).is_ok(),
                    "the caller has not used MuPDF, so it can still take a context of its own"
                );
                prepare_mupdf_once(&ready);
                assert_eq!(
                    creations_on(me),
                    [true, true],
                    "a second call prepares nothing (the second entry is init_context's)"
                );
            });
        });
    }

    #[test]
    fn the_aes_warm_up_writes_its_probe_aes_encrypted_so_the_key_schedule_ran() {
        // The process's preparation first (G47): the probe proves the key schedule ran, whoever
        // built the tables.
        prepare_mupdf();
        assert!(
            build_aes_tables().unwrap(),
            "the warm-up's PDF holds the probe as an AESV2 string"
        );
        assert!(
            build_aes_tables().unwrap(),
            "and again: nothing is left over"
        );
    }

    #[test]
    fn reached_aes_accepts_only_an_aesv2_encrypted_probe() {
        let key = format!("/{AES_PROBE_KEY}");
        let aes = format!(
            "<</CF<</StdCF<</CFM/AESV2>>>>>> {key} <{}>",
            "A1".repeat(32)
        );
        assert!(reached_aes(aes.as_bytes()), "IV + one block, hex");
        let rc4 = format!("<</V 2>> {key} <{}>", "A1".repeat(AES_PROBE.len()));
        assert!(!reached_aes(rc4.as_bytes()), "RC4 keeps the probe's length");
        let rc4_in_aes_doc = format!("/AESV2 {key} <{}>", "A1".repeat(AES_PROBE.len()));
        assert!(
            !reached_aes(rc4_in_aes_doc.as_bytes()),
            "a probe not AES-sized"
        );
        let clear = format!("/AESV2 {key} ({AES_PROBE})");
        assert!(!reached_aes(clear.as_bytes()), "the probe in the clear");
        let leaked = format!("{aes} ({AES_PROBE})");
        assert!(!reached_aes(leaked.as_bytes()), "a clear copy anywhere");
        assert!(!reached_aes(b"/AESV2"), "no probe at all");
        let no_filter = format!("{key} <{}>", "A1".repeat(32));
        assert!(!reached_aes(no_filter.as_bytes()), "no AESV2 filter");
    }

    #[test]
    fn every_preparation_outcome_logs_the_right_message() {
        type Outcome = std::thread::Result<Result<bool, &'static str>>;
        let panic = |m: &'static str| -> Outcome { Err(Box::new(m)) };
        assert_eq!(preparation_problem(&Ok(Ok(true))), None);
        let (cause, error, message) = preparation_problem(&Ok(Ok(false))).unwrap();
        assert_eq!((cause, error), ("inert", None));
        assert!(message.contains("AES tables were not built"));
        let (cause, error, message) = preparation_problem(&Ok(Err("mupdf"))).unwrap();
        assert_eq!((cause, error), ("warm-up error", Some("mupdf")));
        assert!(message.contains("AES warm-up failed"));
        // A panic in the shared context's creation and one in the warm-up read the same.
        for m in ["failed to create MuPDF base context", "pdf_create_document"] {
            let (cause, error, message) = preparation_problem(&panic(m)).unwrap();
            assert_eq!((cause, error), ("panic", None));
            assert_eq!(
                message,
                "MuPDF's shared state could not be prepared (a panic on the preparing thread)"
            );
        }
    }

    #[test]
    fn a_warm_up_error_is_logged_by_its_bounded_kind_never_its_text() {
        let failed: std::thread::Result<Result<bool, mupdf::Error>> =
            Ok(Err(mupdf::Error::UnexpectedNullPtr));
        assert!(matches!(bounded(failed), Ok(Err("mupdf"))));
        assert!(matches!(bounded(Ok(Ok(true))), Ok(Ok(true))));
        assert!(matches!(bounded(Ok(Ok(false))), Ok(Ok(false))));
        assert!(bounded(Err(Box::new("boom"))).is_err());
        let (_, error, _) =
            preparation_problem(&bounded(Ok(Err(mupdf::Error::AlreadyInitialized)))).unwrap();
        assert_eq!(
            error,
            Some("mupdf"),
            "the kind error_kind gives a MuPDF error"
        );
    }

    #[test]
    fn the_creation_lock_marks_only_the_thread_that_holds_it() {
        let holding = || HOLDING_CREATION.with(std::cell::Cell::get);
        assert!(!holding());
        let creating = creation_lock();
        assert!(holding());
        std::thread::scope(|s| {
            s.spawn(|| assert!(!holding(), "another thread is not the holder"));
        });
        drop(creating);
        assert!(!holding());
    }

    /// A small store for a test thread's own MuPDF context.
    const MIN_TEST_STORE: usize = 4 << 20;
}
