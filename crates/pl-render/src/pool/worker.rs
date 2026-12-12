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
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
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
    /// Jobs a full queue lane dropped (its oldest; latest-wins makes it the stalest request).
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

/// The worker loop. Every MuPDF object it creates is created and dropped on this thread.
fn run(index: usize, store_bytes: usize, inbox: &Inbox, shared: &Shared) {
    if mupdf::init_thread_context(Some(store_bytes)).is_err() {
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
}
