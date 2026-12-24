// SPDX-License-Identifier: AGPL-3.0-or-later
//! Thumbnail requests from `ThumbnailProvider` (C++) to the background pool (Task E5; spec §5.5
//! "thumbnails", §8.3; CA49, CA57).
//!
//! A request (`image://thumb/<doc>/<page|cover>/<width>[/<rev>]`) is queued, newest first, each id
//! once with every sink that asked for it, at most 512 ids (past that the oldest is dropped), and
//! drawn on the background pool by one drain job at a time. The job skips a request nobody wants
//! any more (QML cancelled it) and lets the pool run one job injected from outside (sync restarts,
//! settings, PDF Info clean-up) between two thumbnails, so a scrolled library never starves them
//! and the delegates on screen (the newest requests) are served first.
//!
//! A thumbnail is drawn only from complete inputs: the page's real geometry (a PDF's Info) and
//! every blob it needs (`.rm`, PDF, placed images). A request that lacks one fails with a retryable
//! reason (`not downloaded`, `no page info`), and the document's revision goes up when the input
//! arrives (`SyncEvent::PayloadReady`, a late Info, or [`INFO_RETRY_MS`] for an Info that never
//! came, at most three times), so `LibraryModel` and `DocumentSession` give its thumbnails a new
//! URL and QML asks again. The same happens to a request pushed out of the queue (`too many
//! thumbnails waiting`), once the queue has drained, and when a document's index changes after
//! one of its thumbnails was drawn from it (QML caches images by URL): seen at the next catalogue
//! tick, or when a thumbnail of the document is stamped, which covers a change during that draw and
//! a change between two of its thumbnails (one stamp per document, `stamp_delivered`). Nothing
//! polls.
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::ops::Deref;
use std::panic::AssertUnwindSafe;
use std::sync::{Arc, Condvar, LazyLock, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

use pl_format::ids::{DocId, Hash, PageId};
use pl_format::json::{Content, Metadata};
use pl_render::error::RenderError;
use pl_render::export::{ExportPage, RgbaImage};
use pl_render::geom::{DocKey, FileRef, PageDescriptor, PdfInfo, describe_pages};
use pl_render::pool::RenderEvent;
use pl_render::thumbs::{ThumbKey, thumb_content_hash};
use pl_store::blobs::BlobCache;
use pl_store::catalogue::{FileRow, StoreHandle};
use pl_sync::engine::SyncEvent;
use rayon::ThreadPool;

use crate::app_core::render_router::RenderSink;
use crate::app_core::{self, Core};
use crate::logic::thumbs::{
    INFO_RETRY_MS, ThumbId, ThumbRetry, ThumbWait, cover_page, image_asset_id, parse_thumb_id,
    placed_assets, width_bucket,
};

#[cxx_qt::bridge]
mod ffi {
    unsafe extern "C++" {
        include!("paperline/thumb_sink.h");
        /// Completed once from a worker thread.
        #[namespace = "paperline"]
        type ThumbSink;
        /// Hands over the thumbnail (RGBA8, `width` x `height`).
        fn deliver(self: &ThumbSink, width: u32, height: u32, rgba: &[u8]);
        /// Reports why no thumbnail came.
        fn fail(self: &ThumbSink, reason: &str);
        /// Whether nobody wants the thumbnail any more (cancelled, deleted or finished).
        fn cancelled(self: &ThumbSink) -> bool;
    }
    #[namespace = "paperline::bridge"]
    extern "Rust" {
        /// `id` is the part of `image://thumb/<id>` after the provider name (E5's grammar).
        fn thumb_request(id: &str, width: u32, sink: SharedPtr<ThumbSink>);
    }
    impl SharedPtr<ThumbSink> {}
}

// SAFETY: ThumbSink's three methods (`deliver`, `fail`, `cancelled`) are documented thread-safe
// (thumb_sink.h); the C++ implementation (app/src/thumbprovider.cpp) guards its state with a mutex.
unsafe impl Send for ffi::ThumbSink {}
// SAFETY: as above.
unsafe impl Sync for ffi::ThumbSink {}

// Fixed failure reasons (never a name or a path, spec §13.3).
const BAD_ID: &str = "bad thumbnail id";
const NO_CORE: &str = "no core";
const NOT_PAIRED: &str = "not paired";
const NO_CONTENT: &str = "no content";
const NO_PAGES: &str = "no pages";
const NO_SUCH_PAGE: &str = "no such page";
const NOT_DOWNLOADED: &str = "not downloaded";
const NO_PAGE_INFO: &str = "no page info";
const PDF_UNREADABLE: &str = "pdf unreadable";
const BLOB_UNREADABLE: &str = "blob unreadable";
const PAGE_TOO_LARGE: &str = "page too large";
const RENDER_FAILED: &str = "render failed";
const POOL_STOPPED: &str = "render pool stopped";
const QUEUE_FULL: &str = "too many thumbnails waiting";

/// The most thumbnail ids waiting at once; past it the oldest (the least likely to be on screen,
/// since the newest is drawn first) is dropped: its live sinks fail with `QUEUE_FULL`, a retryable
/// reason, and its document's revision goes up once the queue has drained, so a delegate still on
/// screen asks again under a new URL.
const MAX_QUEUED: usize = 512;
/// The most documents remembered for that retry between two drains (`ThumbRetry` holds 4,096).
const MAX_EVICTED: usize = 4096;
/// The most live sinks one id keeps (QML asks once per image; past it the oldest fail).
const MAX_SINKS: usize = 64;

/// How long one request waits for a PDF's Info (C2b may drop a request from a full lane with no
/// event at all: then the wait ends here and the document waits for a retry).
const INFO_WAIT: Duration = Duration::from_secs(3);
/// The largest `.rm` a thumbnail reads (a real page is far below a MiB; the canvas, not the
/// thumbnail, draws anything larger).
const MAX_RM_BYTES: usize = 64 << 20;
/// The image bytes one thumbnail reads at most; placed images past it are left out (the render
/// then is incomplete, and C9 keeps it in memory only).
const MAX_IMAGE_BYTES: usize = 64 << 20;
/// Parsed documents kept (`DocCache`), and their total weight.
const DOC_CACHE_ENTRIES: usize = 64;
const DOC_CACHE_WEIGHT: usize = 16 << 20;
/// PDF Info answers kept, and their total page boxes.
const INFO_CACHE_ENTRIES: usize = 64;
const INFO_CACHE_BOXES: usize = 1 << 18;
/// Info requests left open at once (one per PDF; the oldest is closed past it).
const MAX_PENDING_INFO: usize = 16;

/// Why a thumbnail was not drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Failure {
    /// A final reason: nothing is retried.
    Final(&'static str),
    /// A blob of the page (`.rm`, PDF or image) is not cached.
    Payload(Hash),
    /// The PDF's Info did not come in time.
    Info(Hash),
}

impl Failure {
    /// The reason given to the sink.
    fn reason(self) -> &'static str {
        match self {
            Failure::Final(reason) => reason,
            Failure::Payload(_) => NOT_DOWNLOADED,
            Failure::Info(_) => NO_PAGE_INFO,
        }
    }
    /// What a retryable failure waits for.
    fn wait(self) -> Option<ThumbWait> {
        match self {
            Failure::Final(_) => None,
            Failure::Payload(_) => Some(ThumbWait::Payload),
            Failure::Info(pdf) => Some(ThumbWait::Info(pdf)),
        }
    }
}

/// A drawn thumbnail and the document index it was drawn from.
struct Made {
    image: Arc<RgbaImage>,
    index: Option<Hash>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Milliseconds on a monotonic clock (for `ThumbRetry` and the Info retry time).
fn now_ms() -> u64 {
    static START: LazyLock<Instant> = LazyLock::new(Instant::now);
    u64::try_from(START.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// The variant name of a render error (MuPDF's text can contain the file path, pre-flight P3).
fn render_error_kind(error: &RenderError) -> &'static str {
    match error {
        RenderError::MuPdf(_) => "MuPdf",
        RenderError::Password => "Password",
        RenderError::Io(_) => "Io",
        RenderError::Output(_) => "Output",
        RenderError::Format(_) => "Format",
        RenderError::Cancelled => "Cancelled",
        RenderError::BadPenFile(_) => "BadPenFile",
        RenderError::Calibration(_) => "Calibration",
    }
}

// --- Revisions: re-request a thumbnail when what it waited for arrives (Step 4 item 9) ---

/// A listener of revision changes; one that returns `false` is dropped.
pub(crate) type RevisionListener = Box<dyn Fn() -> bool + Send + Sync>;

static RETRY: LazyLock<Mutex<ThumbRetry>> = LazyLock::new(|| Mutex::new(ThumbRetry::default()));
static LISTENERS: Mutex<Vec<RevisionListener>> = Mutex::new(Vec::new());
/// The core whose events `start` follows.
static STARTED: Mutex<Option<Weak<Core>>> = Mutex::new(None);

/// Follows `core`'s payload events and catalogue ticks (once per core; `LibraryModel` and every
/// `DocumentSession` call it): `PayloadReady` ends a payload wait, and each tick retries Info
/// waits older than [`INFO_RETRY_MS`] and notices documents whose index changed since a
/// thumbnail of theirs was drawn. Each bump calls the revision listeners.
pub(crate) fn start(core: &Arc<Core>) {
    {
        let mut started = lock(&STARTED);
        if started
            .as_ref()
            .and_then(Weak::upgrade)
            .is_some_and(|running| Arc::ptr_eq(&running, core))
        {
            return;
        }
        *started = Some(Arc::downgrade(core));
    }
    core.sync.on_event(Box::new(on_sync_event));
    let weak = Arc::downgrade(core);
    core.sync.on_catalogue(Box::new(move || {
        if let Some(core) = weak.upgrade() {
            on_tick(&core);
        }
    }));
}

/// A sync event (pump thread): `PayloadReady` ends a document's payload wait.
fn on_sync_event(event: &SyncEvent) {
    if let SyncEvent::PayloadReady(doc) = event
        && lock(&RETRY).payload_ready(doc)
    {
        notify();
    }
}

/// A catalogue tick (pump thread): retries Info waits that are [`INFO_RETRY_MS`] old and notices
/// documents whose index changed since one of their thumbnails was drawn.
fn on_tick(core: &Core) {
    let snapshot = core.sync.store().map(|store| store.snapshot());
    let bumped = {
        let mut retry = lock(&RETRY);
        let retried = retry.refresh(now_ms());
        let changed = snapshot
            .map(|s| retry.content_changed(&s))
            .unwrap_or_default();
        !retried.is_empty() || !changed.is_empty()
    };
    if bumped {
        notify();
    }
}

/// Calls `f` whenever a document's thumbnail revision goes up (on a worker thread); `f` returns
/// `false` once its owner is gone, and is then dropped.
pub(crate) fn on_revision(f: RevisionListener) {
    lock(&LISTENERS).push(f);
}

/// `doc`'s thumbnail revision (0 when none of its thumbnails had to be requested again).
pub(crate) fn revision(doc: &DocId) -> u32 {
    lock(&RETRY).revision(doc)
}

/// Calls every revision listener, dropping those whose owner is gone.
fn notify() {
    lock(&LISTENERS).retain(|listener| listener());
}

/// Records what a failed thumbnail of `doc` waits for, then checks whether it already arrived (a
/// `PayloadReady` or a late Info can land between the failure and this record): if so the
/// revision goes up at once.
fn record_wait(core: &Core, doc: DocId, failure: Failure) {
    let Some(wait) = failure.wait() else {
        return;
    };
    lock(&RETRY).wait(doc, wait, now_ms());
    let arrived = match failure {
        Failure::Payload(blob) => core.sync.blobs().is_some_and(|b| b.contains(&blob)),
        Failure::Info(pdf) => lock(&INFO).answers.contains_key(&pdf),
        Failure::Final(_) => false,
    };
    if !arrived {
        return;
    }
    let bumped = match wait {
        ThumbWait::Payload => lock(&RETRY).payload_ready(&doc),
        ThumbWait::Info(pdf) => !lock(&RETRY).info_ready(&pdf).is_empty(),
    };
    if bumped {
        notify();
    }
}

// --- The request queue ---

/// Where one thumbnail goes (the C++ sink, or a test's).
trait Deliver: Send + Sync {
    /// Hands over the image.
    fn deliver(&self, image: &RgbaImage);
    /// Reports why there is none.
    fn fail(&self, reason: &str);
    /// Whether nobody wants the thumbnail any more.
    fn cancelled(&self) -> bool;
}

impl Deliver for cxx::SharedPtr<ffi::ThumbSink> {
    fn deliver(&self, image: &RgbaImage) {
        if let Some(sink) = self.as_ref() {
            sink.deliver(image.width, image.height, &image.data);
        }
    }
    fn fail(&self, reason: &str) {
        if let Some(sink) = self.as_ref() {
            sink.fail(reason);
        }
    }
    fn cancelled(&self) -> bool {
        self.as_ref().is_none_or(ffi::ThumbSink::cancelled)
    }
}

/// Where one pending id stands.
struct Slot {
    /// Its place in `Queue::order`; `None` while it is being drawn.
    seq: Option<u64>,
    /// The sinks waiting for it.
    sinks: Vec<Box<dyn Deliver>>,
}

/// Pending requests: at most `MAX_QUEUED` waiting ids, the newest served first, each id once with
/// every sink that asked for it. Pushing, serving and dropping are O(log n).
#[derive(Default)]
struct Queue {
    /// Waiting ids by the sequence number of their latest request (the last one is the newest).
    order: BTreeMap<u64, ThumbId>,
    /// Every id waiting or being drawn.
    slots: HashMap<ThumbId, Slot>,
    next_seq: u64,
    /// A drain job is scheduled or running.
    draining: bool,
    /// Drain jobs inside their body (the tests' `quiesce` waits for 0).
    drains: usize,
    /// Documents with a live sink failed by a bound (`MAX_QUEUED`, `MAX_SINKS`): their revision
    /// goes up once the queue has drained.
    evicted: BTreeSet<DocId>,
}

impl Queue {
    /// Adds a request; the first value says whether the caller must start a drain job. An id
    /// already waiting moves to the front of the line and keeps its live sinks (cancelled ones are
    /// let go); an id being drawn gets the sink. A new id past `MAX_QUEUED` waiting ids pushes the
    /// oldest one out, and an id past `MAX_SINKS` sinks its oldest sinks: the live ones among them
    /// are returned, for the caller to fail with `QUEUE_FULL`, and their document is marked for a
    /// retry (cancelled ones are let go uncompleted).
    fn push(&mut self, id: ThumbId, sink: Box<dyn Deliver>) -> (bool, Vec<Box<dyn Deliver>>) {
        let seq = self.next_seq;
        self.next_seq += 1;
        let mut dropped = Vec::new();
        match self.slots.get_mut(&id) {
            Some(slot) => {
                slot.sinks.retain(|s| !s.cancelled());
                slot.sinks.push(sink);
                if slot.sinks.len() > MAX_SINKS {
                    let over = slot.sinks.len() - MAX_SINKS;
                    dropped.extend(slot.sinks.drain(..over));
                    mark_evicted(&mut self.evicted, id.doc);
                }
                if let Some(old) = slot.seq {
                    self.order.remove(&old);
                    slot.seq = Some(seq);
                    self.order.insert(seq, id);
                }
            }
            None => {
                if self.order.len() >= MAX_QUEUED
                    && let Some((_, oldest)) = self.order.pop_first()
                    && let Some(slot) = self.slots.remove(&oldest)
                {
                    let before = dropped.len();
                    dropped.extend(slot.sinks.into_iter().filter(|s| !s.cancelled()));
                    if dropped.len() > before {
                        mark_evicted(&mut self.evicted, oldest.doc);
                    }
                }
                self.slots.insert(
                    id,
                    Slot {
                        seq: Some(seq),
                        sinks: vec![sink],
                    },
                );
                self.order.insert(seq, id);
            }
        }
        (!std::mem::replace(&mut self.draining, true), dropped)
    }

    /// The newest waiting id that someone still wants (an id whose every sink is cancelled is let
    /// go, undrawn); `None` ends the drain job.
    fn next(&mut self) -> Option<ThumbId> {
        while let Some((_, id)) = self.order.pop_last() {
            let Some(slot) = self.slots.get_mut(&id) else {
                continue;
            };
            slot.sinks.retain(|s| !s.cancelled());
            if slot.sinks.is_empty() {
                self.slots.remove(&id);
                continue;
            }
            slot.seq = None;
            return Some(id);
        }
        self.draining = false;
        None
    }

    /// Every sink waiting for `id` (it is no longer pending).
    fn take(&mut self, id: &ThumbId) -> Vec<Box<dyn Deliver>> {
        self.slots
            .remove(id)
            .map(|slot| slot.sinks)
            .unwrap_or_default()
    }

    /// The documents pushed out since the last call.
    fn take_evicted(&mut self) -> BTreeSet<DocId> {
        std::mem::take(&mut self.evicted)
    }
}

/// Marks `doc` for a new revision once the queue has drained (at most `MAX_EVICTED` documents
/// between two drains).
fn mark_evicted(evicted: &mut BTreeSet<DocId>, doc: DocId) {
    if evicted.len() < MAX_EVICTED {
        evicted.insert(doc);
    }
}

static QUEUE: LazyLock<Mutex<Queue>> = LazyLock::new(|| Mutex::new(Queue::default()));

fn thumb_request(id: &str, width: u32, sink: cxx::SharedPtr<ffi::ThumbSink>) {
    if sink.is_null() {
        return;
    }
    let Some(mut tid) = parse_thumb_id(id) else {
        Deliver::fail(&sink, BAD_ID);
        return;
    };
    if width > 0 {
        tid.width = width_bucket(width);
    }
    let Some(core) = app_core::current() else {
        Deliver::fail(&sink, NO_CORE);
        return;
    };
    request(&core, tid, Box::new(sink));
}

/// Queues a thumbnail for `sink` on the core's background pool; returns at once.
fn request(core: &Arc<Core>, id: ThumbId, sink: Box<dyn Deliver>) {
    request_on(core, &core.background, id, sink);
}

/// `request` with the pool the drain job runs on (the tests use a pool of a known size).
fn request_on(core: &Arc<Core>, pool: &Arc<ThreadPool>, id: ThumbId, sink: Box<dyn Deliver>) {
    let (start, dropped) = lock(&QUEUE).push(id, sink);
    // Retryable: the queue marked their document, whose revision goes up once it has drained.
    for sink in dropped {
        sink.fail(QUEUE_FULL);
    }
    if start {
        schedule(core, pool);
    }
}

/// Starts the drain job on `pool`. Called from outside the pool (QML's image reader thread), so the
/// job is injected like any other background work.
fn schedule(core: &Arc<Core>, pool: &Arc<ThreadPool>) {
    let worker = Arc::clone(core);
    pool.spawn(move || drain(&worker));
}

/// The one drain job: draws the newest wanted thumbnail and goes on until the queue is empty.
/// Between two thumbnails it lets the pool run one job injected from outside (a sync restart, a
/// settings write, `finish_info`): rayon serves a worker's own deque before injected jobs, so a job
/// that re-queued itself after each thumbnail would hold the 1-thread background pool until the
/// whole queue was drawn.
///
/// Once the queue is empty, every document marked by a bound gets a new revision, so a delegate
/// still showing `QUEUE_FULL` asks again under a new URL. That holds even when another of its
/// thumbnails was delivered meanwhile (which clears the document's wait in `ThumbRetry`): the
/// failed delegate only asks again for a new URL.
fn drain(core: &Arc<Core>) {
    lock(&QUEUE).drains += 1;
    let evicted = loop {
        let mut queue = lock(&QUEUE);
        let Some(id) = queue.next() else {
            // Taken with the empty queue under one lock, so nothing marked later is lost.
            break queue.take_evicted();
        };
        drop(queue);
        draw(core, &id);
        let _ = rayon::yield_now();
    };
    if !evicted.is_empty() {
        let now = now_ms();
        let mut retry = lock(&RETRY);
        for doc in &evicted {
            // The thumbnail waited for room in the queue, and the room is there now.
            retry.wait(*doc, ThumbWait::Payload, now);
            retry.payload_ready(doc);
        }
        drop(retry);
        notify();
    }
    lock(&QUEUE).drains -= 1;
}

/// Draws `id` and hands the result to every sink that asked for it.
fn draw(core: &Arc<Core>, id: &ThumbId) {
    let made = std::panic::catch_unwind(AssertUnwindSafe(|| make(core, id))).unwrap_or_else(|_| {
        tracing::error!("a thumbnail render panicked");
        Err(Failure::Final(RENDER_FAILED))
    });
    #[cfg(test)]
    tests::after_make();
    let sinks = lock(&QUEUE).take(id);
    match made {
        Ok(made) => {
            // Stamped before the image goes out (G73): a change seen by whoever got the image is
            // then always compared with the stamp at its tick.
            if stamp_delivered(core, id.doc, made.index) {
                notify();
            }
            for sink in &sinks {
                sink.deliver(&made.image);
            }
        }
        Err(failure) => {
            record_wait(core, id.doc, failure);
            for sink in &sinks {
                sink.fail(failure.reason());
            }
        }
    }
}

/// Records that a thumbnail of `doc` drawn from the document index `index` (read by `make` before
/// its files) is delivered, and stamps it with that index against the catalogue now, under the
/// same lock (a tick after this sees the stamp, a tick before it is seen here). The document gets
/// its new revision at once when the thumbnail's index, or the stamp of another of its thumbnails
/// that this one replaces, is not the catalogue's (`ThumbRetry::stamp`), because no tick would
/// notice either: a change whose tick ran while the thumbnail was drawn found no stamp, and no later
/// tick may come; and a change between two of its thumbnails leaves the second's stamp equal to the
/// new index, hiding that the first is out of date (the stamp is kept per document, G80). `true`
/// when the revision went up (the caller notifies, without the lock).
fn stamp_delivered(core: &Core, doc: DocId, index: Option<Hash>) -> bool {
    let mut retry = lock(&RETRY);
    retry.delivered(&doc);
    let Some(index) = index else {
        return false;
    };
    let current = match core.sync.store() {
        Some(store) => {
            let snapshot = store.snapshot();
            snapshot
                .docs
                .binary_search_by(|d| d.id.cmp(&doc))
                .ok()
                .and_then(|i| snapshot.docs.get(i))
                .map(|d| d.index_hash)
        }
        // No catalogue to compare with: taken as current, so only a replaced stamp that differs
        // bumps now, and the next tick compares the rest.
        None => Some(index),
    };
    retry.stamp(doc, index, current)
}

// --- Drawing one thumbnail ---

/// Draws the thumbnail `id`, or says why not (Step 4 items 3-7). Blocking: background pool only.
fn make(core: &Arc<Core>, id: &ThumbId) -> Result<Made, Failure> {
    #[cfg(test)]
    tests::MAKES.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let store = core.sync.store().ok_or(Failure::Final(NOT_PAIRED))?;
    let blobs = core.sync.blobs().ok_or(Failure::Final(NOT_PAIRED))?;
    let thumbs = core.thumbs.load_full().ok_or(Failure::Final(NOT_PAIRED))?;
    // Read before the files, so a document changed meanwhile is noticed when the thumbnail is
    // stamped (`stamp_delivered`) or at the next tick.
    let index = {
        let snapshot = store.snapshot();
        snapshot
            .docs
            .binary_search_by(|d| d.id.cmp(&id.doc))
            .ok()
            .and_then(|i| snapshot.docs.get(i))
            .map(|d| d.index_hash)
    };
    let doc = doc_inputs(core, &store, &blobs, id.doc, index)?;
    let page = match id.page {
        Some(page) => page,
        None => doc.cover.ok_or(Failure::Final(NO_PAGES))?,
    };
    let desc = doc
        .pages
        .iter()
        .find(|d| d.page == page)
        .cloned()
        .ok_or(Failure::Final(NO_SUCH_PAGE))?;
    // Ink: the page's .rm must be here (never a render without the ink it has).
    let rm = match desc.rm {
        Some(hash) => Some(read_blob(&blobs, &hash, MAX_RM_BYTES)?),
        None => None,
    };
    // Images (decision #31 draws them): the bytes of every asset the .rm places, by the same
    // bytes' hash in the key (CA49).
    let mut images = Vec::new();
    let mut assets = Vec::new();
    let mut image_bytes = 0usize;
    for asset in rm.as_deref().map(placed_assets).unwrap_or_default() {
        let Some(file) = doc.images.get(&asset).and_then(|&i| doc.files.get(i)) else {
            continue;
        };
        let bytes = match blobs.get(&file.hash) {
            Ok(Some(bytes)) => bytes,
            Ok(None) => return Err(Failure::Payload(file.hash)),
            Err(_) => {
                tracing::debug!("a thumbnail leaves out an image that cannot be read");
                continue;
            }
        };
        if image_bytes.saturating_add(bytes.len()) > MAX_IMAGE_BYTES {
            tracing::debug!("a thumbnail leaves out images past its byte budget");
            continue;
        }
        image_bytes += bytes.len();
        assets.push((asset, Hash::of(&bytes)));
        images.push((asset, bytes));
    }
    let key = ThumbKey {
        doc: id.doc,
        page,
        content_hash: thumb_content_hash(&desc, &assets, false, core.pens.version()),
        width_px: id.width,
    };
    if let Some(image) = thumbs.get(&key) {
        return Ok(Made { image, index });
    }
    let input = ExportPage {
        desc,
        rm_bytes: rm.map(|bytes| Arc::<[u8]>::from(&bytes[..])),
        // `make` draws the built-in template the descriptor names itself and never a Methods one.
        template: None,
        // Typed text is not drawn in library thumbnails in M1 (OD-E5-2).
        text: Vec::new(),
        hide_template: false,
        anchors: Vec::new(),
        images: images
            .into_iter()
            .map(|(asset, bytes)| (asset, Arc::<[u8]>::from(&bytes[..])))
            .collect(),
    };
    let pdf_path = doc
        .pdf
        .and_then(|i| doc.files.get(i))
        .map(|f| blobs.path_of(&f.hash));
    match thumbs.make(key, &input, &core.pens, &core.fonts, pdf_path.as_deref()) {
        Ok(image) => Ok(Made { image, index }),
        Err(error) => {
            tracing::debug!(
                kind = render_error_kind(&error),
                "a thumbnail could not be drawn"
            );
            Err(Failure::Final(RENDER_FAILED))
        }
    }
}

/// A cached blob's bytes (mapped), at most `cap` of them: missing is a retryable payload wait, too
/// long or unreadable is final.
fn read_blob(
    blobs: &BlobCache,
    hash: &Hash,
    cap: usize,
) -> Result<impl Deref<Target = [u8]> + use<>, Failure> {
    match blobs.get(hash) {
        Ok(Some(map)) if map.len() <= cap => Ok(map),
        Ok(Some(_)) => Err(Failure::Final(PAGE_TOO_LARGE)),
        Ok(None) => Err(Failure::Payload(*hash)),
        Err(_) => Err(Failure::Final(BLOB_UNREADABLE)),
    }
}

// --- Per-document inputs (Step 4 item 8) ---

/// What every thumbnail of one document version needs: its files, its cover and its pages
/// described with their real geometry. The parsed `.content` itself is not kept (its JSON tree
/// costs 11-35 times its bytes).
struct DocInputs {
    files: Vec<FileRow>,
    /// The file of each image asset (index into `files`).
    images: HashMap<[u8; 16], usize>,
    /// The document's PDF (index into `files`).
    pdf: Option<usize>,
    cover: Option<PageId>,
    pages: Vec<PageDescriptor>,
}

impl DocInputs {
    /// What the entry costs, roughly, in bytes.
    fn weight(&self) -> usize {
        let files: usize = self.files.iter().map(|f| 96 + f.name.len()).sum();
        let pages: usize = self
            .pages
            .iter()
            .map(|p| 200 + p.template.as_ref().map_or(0, String::len))
            .sum();
        files + pages + 48 * self.images.len()
    }
}

/// Recently used documents by id, keyed by the document index they were read from (a changed
/// index reads the document again): at most 64 entries and about 16 MiB, oldest out first.
#[derive(Default)]
struct DocCache {
    entries: HashMap<DocId, (Hash, Arc<DocInputs>, usize)>,
    order: VecDeque<DocId>,
    weight: usize,
}

impl DocCache {
    fn get(&self, doc: &DocId, index: &Hash) -> Option<Arc<DocInputs>> {
        self.entries
            .get(doc)
            .filter(|(at, _, _)| at == index)
            .map(|(_, inputs, _)| Arc::clone(inputs))
    }

    fn insert(&mut self, doc: DocId, index: Hash, inputs: Arc<DocInputs>) {
        let weight = inputs.weight();
        if let Some((_, _, old)) = self.entries.remove(&doc) {
            self.weight -= old;
            self.order.retain(|d| *d != doc);
        }
        if weight > DOC_CACHE_WEIGHT {
            return;
        }
        while self.entries.len() >= DOC_CACHE_ENTRIES || self.weight + weight > DOC_CACHE_WEIGHT {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if let Some((_, _, old)) = self.entries.remove(&oldest) {
                self.weight -= old;
            }
        }
        self.entries.insert(doc, (index, inputs, weight));
        self.order.push_back(doc);
        self.weight += weight;
    }
}

static DOCS: LazyLock<Mutex<DocCache>> = LazyLock::new(|| Mutex::new(DocCache::default()));

/// `doc`'s inputs, from the cache when its index is unchanged. Reads the catalogue's file list,
/// parses the `.content` (missing or unreadable: "no content") and `.metadata` (optional), finds
/// the cover, and describes the pages: a PDF-backed document only once its PDF is cached and its
/// Info known (items 3 and 7), so no page is ever drawn with stand-in geometry.
fn doc_inputs(
    core: &Arc<Core>,
    store: &StoreHandle,
    blobs: &BlobCache,
    doc: DocId,
    index: Option<Hash>,
) -> Result<Arc<DocInputs>, Failure> {
    if let Some(hit) = index.and_then(|index| lock(&DOCS).get(&doc, &index)) {
        return Ok(hit);
    }
    let files = store
        .files_of(doc)
        .map_err(|_| Failure::Final(NO_CONTENT))?;
    let base = doc.0.hyphenated().to_string();
    let named = |ext: &str| {
        let name = format!("{base}.{ext}");
        files.iter().find(|f| f.name == name)
    };
    let content_row = named("content").ok_or(Failure::Final(NO_CONTENT))?;
    let content = match blobs.get(&content_row.hash) {
        Ok(Some(bytes)) => Content::parse(&bytes).map_err(|_| Failure::Final(NO_CONTENT))?,
        // Listed but not downloaded yet: wait for it like any other blob.
        Ok(None) => return Err(Failure::Payload(content_row.hash)),
        Err(_) => return Err(Failure::Final(NO_CONTENT)),
    };
    let metadata = named("metadata").and_then(|row| match blobs.get(&row.hash) {
        Ok(Some(bytes)) => Metadata::parse(&bytes).ok(),
        Ok(None) | Err(_) => None,
    });
    let cover = cover_page(&content, metadata.as_ref());
    drop(metadata);
    let pdf = files.iter().position(|f| f.name.ends_with(".pdf"));
    let info = match pdf.and_then(|i| files.get(i)) {
        Some(row) => {
            if !blobs.contains(&row.hash) {
                return Err(Failure::Payload(row.hash));
            }
            Some(pdf_info(core, blobs, row.hash)?)
        }
        None => None,
    };
    let refs: Vec<FileRef<'_>> = files
        .iter()
        .map(|f| FileRef {
            name: &f.name,
            hash: f.hash,
        })
        .collect();
    let pages = describe_pages(DocKey(0), &content, &refs, info.as_deref());
    drop(refs);
    drop(content);
    let mut images = HashMap::new();
    for (i, file) in files.iter().enumerate() {
        if let Some(asset) = image_asset_id(&doc, &file.name) {
            images.entry(asset).or_insert(i);
        }
    }
    let inputs = Arc::new(DocInputs {
        files,
        images,
        pdf,
        cover,
        pages,
    });
    if let Some(index) = index {
        lock(&DOCS).insert(doc, index, Arc::clone(&inputs));
    }
    Ok(inputs)
}

// --- PDF page boxes (Step 4 item 7) ---

/// One open Info request: the pool document it opened, since when, and where its answer lands.
struct Pending {
    key: DocKey,
    since_ms: u64,
    wait: Arc<InfoWait>,
}

/// Info answers by PDF hash (an unreadable PDF is remembered as such: its bytes never change),
/// and the requests still open.
#[derive(Default)]
struct InfoCache {
    answers: HashMap<Hash, Option<Arc<PdfInfo>>>,
    order: VecDeque<Hash>,
    boxes: usize,
    pending: HashMap<Hash, Pending>,
}

impl InfoCache {
    /// Keeps `answer` (at most 64 PDFs and 262,144 page boxes, oldest out first; a PDF with more
    /// boxes than that is not kept).
    fn insert(&mut self, pdf: Hash, answer: Option<Arc<PdfInfo>>) {
        let boxes = answer.as_ref().map_or(0, |info| info.pages.len());
        if boxes > INFO_CACHE_BOXES || self.answers.contains_key(&pdf) {
            return;
        }
        while self.answers.len() >= INFO_CACHE_ENTRIES || self.boxes + boxes > INFO_CACHE_BOXES {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if let Some(old) = self.answers.remove(&oldest) {
                self.boxes -= old.map_or(0, |info| info.pages.len());
            }
        }
        self.answers.insert(pdf, answer);
        self.order.push_back(pdf);
        self.boxes += boxes;
    }
}

static INFO: LazyLock<Mutex<InfoCache>> = LazyLock::new(|| Mutex::new(InfoCache::default()));

/// Receives one Info request's answer on the router thread: stores it, wakes the requests
/// waiting for it, and leaves the clean-up (cache, close, unroute, re-requests) to a background
/// job, never doing it inside the sink.
struct InfoWait {
    pdf: Hash,
    key: DocKey,
    core: Weak<Core>,
    /// `None` until the answer comes.
    answer: Mutex<Option<InfoAnswer>>,
    answered: Condvar,
}

/// What an Info request answered.
#[derive(Clone)]
enum InfoAnswer {
    /// The page boxes.
    Boxes(Arc<PdfInfo>),
    /// The PDF cannot be read (MuPDF refused it, or it needs a password): kept, never asked again.
    Unreadable,
    /// The file could not be read this time (I/O): not kept.
    Failed,
}

impl InfoWait {
    /// The answer, waiting at most `timeout` for it.
    fn wait_for(&self, timeout: Duration) -> Option<InfoAnswer> {
        let guard = lock(&self.answer);
        let (guard, _) = self
            .answered
            .wait_timeout_while(guard, timeout, |answer| answer.is_none())
            .unwrap_or_else(PoisonError::into_inner);
        guard.clone()
    }
}

impl RenderSink for InfoWait {
    fn on_render(&self, event: RenderEvent) {
        let answer = match event {
            RenderEvent::Info { info: Ok(info), .. } => InfoAnswer::Boxes(Arc::new(info)),
            RenderEvent::Info {
                info: Err(error), ..
            } => {
                tracing::debug!(
                    kind = render_error_kind(&error),
                    "a thumbnail's PDF has no page info"
                );
                match error {
                    RenderError::Io(_) | RenderError::Cancelled => InfoAnswer::Failed,
                    _ => InfoAnswer::Unreadable,
                }
            }
            RenderEvent::NeedsPassword { .. } => InfoAnswer::Unreadable,
            _ => return,
        };
        {
            let mut slot = lock(&self.answer);
            if slot.is_some() {
                return;
            }
            *slot = Some(answer);
        }
        self.answered.notify_all();
        if let Some(core) = self.core.upgrade() {
            let (pdf, key) = (self.pdf, self.key);
            let worker = Arc::clone(&core);
            core.background
                .spawn(move || finish_info(&worker, pdf, key));
        }
    }
}

/// After an answer (background pool): caches it, closes the request's pool document, and gives
/// the documents that waited for it a new revision.
fn finish_info(core: &Core, pdf: Hash, key: DocKey) {
    let answer = {
        let mut cache = lock(&INFO);
        if cache.pending.get(&pdf).is_none_or(|p| p.key != key) {
            // Replaced by a newer request, which owns the clean-up now.
            return;
        }
        let Some(pending) = cache.pending.remove(&pdf) else {
            return;
        };
        let answer = lock(&pending.wait.answer).clone();
        match &answer {
            Some(InfoAnswer::Boxes(info)) => cache.insert(pdf, Some(Arc::clone(info))),
            Some(InfoAnswer::Unreadable) => cache.insert(pdf, None),
            Some(InfoAnswer::Failed) | None => {}
        }
        answer
    };
    close_request(core, key);
    let kept = matches!(answer, Some(InfoAnswer::Boxes(_) | InfoAnswer::Unreadable));
    if kept && !lock(&RETRY).info_ready(&pdf).is_empty() {
        notify();
    }
}

/// Closes an Info request's pool document and stops routing its events.
fn close_request(core: &Core, key: DocKey) {
    core.render.with_pool(|pool| pool.close(key));
    core.render.unroute(key);
}

/// The page boxes of the PDF `pdf` (cached): asked from the render pool at most once at a time
/// per PDF, waiting at most [`INFO_WAIT`]. A PDF that cannot be opened is final; no answer in
/// time is a retryable wait, and the request stays open (a later request for the same PDF waits
/// on it, or replaces it once it is [`INFO_RETRY_MS`] old).
fn pdf_info(core: &Arc<Core>, blobs: &BlobCache, pdf: Hash) -> Result<Arc<PdfInfo>, Failure> {
    pdf_info_at(core, blobs, pdf, now_ms())
}

/// [`pdf_info`] at the time `now` (ms on the clock of `now_ms`).
fn pdf_info_at(
    core: &Arc<Core>,
    blobs: &BlobCache,
    pdf: Hash,
    now: u64,
) -> Result<Arc<PdfInfo>, Failure> {
    let wait = {
        let mut cache = lock(&INFO);
        match cache.answers.get(&pdf) {
            Some(Some(info)) => return Ok(Arc::clone(info)),
            Some(None) => return Err(Failure::Final(PDF_UNREADABLE)),
            None => {}
        }
        match cache.pending.get(&pdf) {
            Some(open) if now.saturating_sub(open.since_ms) < INFO_RETRY_MS => {
                Arc::clone(&open.wait)
            }
            _ => {
                let mut stale: Vec<DocKey> = cache
                    .pending
                    .remove(&pdf)
                    .map(|p| p.key)
                    .into_iter()
                    .collect();
                while cache.pending.len() >= MAX_PENDING_INFO {
                    let Some(oldest) = cache
                        .pending
                        .iter()
                        .min_by_key(|(_, p)| p.since_ms)
                        .map(|(h, _)| *h)
                    else {
                        break;
                    };
                    if let Some(p) = cache.pending.remove(&oldest) {
                        stale.push(p.key);
                    }
                }
                for key in stale {
                    close_request(core, key);
                }
                let key = core.render.next_key();
                let wait = Arc::new(InfoWait {
                    pdf,
                    key,
                    core: Arc::downgrade(core),
                    answer: Mutex::new(None),
                    answered: Condvar::new(),
                });
                let sink: Arc<dyn RenderSink> = wait.clone();
                core.render.route(key, Arc::downgrade(&sink));
                let path = blobs.path_of(&pdf);
                let asked = core.render.with_pool(|pool| {
                    pool.open(key, path, None);
                    pool.request_info(key);
                });
                if asked.is_none() {
                    core.render.unroute(key);
                    return Err(Failure::Final(POOL_STOPPED));
                }
                cache.pending.insert(
                    pdf,
                    Pending {
                        key,
                        since_ms: now,
                        wait: Arc::clone(&wait),
                    },
                );
                wait
            }
        }
    };
    match wait.wait_for(INFO_WAIT) {
        Some(InfoAnswer::Boxes(info)) => Ok(info),
        Some(InfoAnswer::Unreadable | InfoAnswer::Failed) => Err(Failure::Final(PDF_UNREADABLE)),
        None => Err(Failure::Info(pdf)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_core::CoreConfig;
    use crate::app_core::seams::synthetic_pdf;
    use pl_format::fixtures::{FixtureDoc, PageSpec};
    use pl_format::index::Schema;
    use pl_store::catalogue::{
        ContentRows, DocState, DocUpsert, GenerationChange, MetadataRows, RootRow,
    };
    use pl_store::paths::AccountKey;
    use std::sync::mpsc;

    fn core(root: &std::path::Path) -> Arc<Core> {
        Core::start(CoreConfig {
            root: Some(root.to_owned()),
            font_dir: std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts"),
            memory_keyring: true,
        })
        .unwrap()
    }

    /// Waits (at most 10 s) until `f` holds.
    fn wait_until(what: &str, mut f: impl FnMut() -> bool) {
        let start = Instant::now();
        while !f() {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "timed out: {what}"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Installs `docs` as the account's store; files named in `missing` are listed but not cached.
    fn install(
        core: &Arc<Core>,
        generation: i64,
        docs: &[FixtureDoc],
        missing: &[String],
    ) -> StoreHandle {
        let paths = core
            .paths
            .account_dir(&AccountKey::derive("seam://thumbs", "test"));
        let store = core
            .sync
            .store()
            .unwrap_or_else(|| StoreHandle::open(&paths).unwrap());
        let blobs = BlobCache::open(&paths.blobs).unwrap();
        let mut upserts = Vec::new();
        let mut roots = Vec::new();
        for doc in docs {
            let mut files = Vec::new();
            let (mut metadata, mut content, mut size) = (None, None, 0u64);
            for (name, bytes) in &doc.files {
                let hash = Hash::of(bytes);
                if !missing.contains(name) {
                    blobs.put_verified(&hash, bytes).unwrap();
                }
                if name.ends_with(".metadata") {
                    metadata = Some(MetadataRows::from(&Metadata::parse(bytes).unwrap()));
                } else if name.ends_with(".content") {
                    content = Some(ContentRows::from(&Content::parse(bytes).unwrap()));
                }
                size += bytes.len() as u64;
                files.push(FileRow {
                    name: name.clone(),
                    hash,
                    size: bytes.len() as u64,
                    cached: true,
                });
            }
            let (index_hash, index_bytes) = pl_format::fixtures::doc_index(doc, Schema::V3);
            blobs.put_index(&index_hash, &index_bytes).unwrap();
            roots.push((doc.id, index_hash, files.len() as u32, size));
            upserts.push(DocUpsert {
                id: doc.id,
                index_hash,
                files,
                metadata,
                content,
                state: DocState::Ready,
                retry: None,
            });
        }
        let (root_hash, root_bytes) = pl_format::fixtures::root_index(&roots, Schema::V3);
        blobs.put_index(&root_hash, &root_bytes).unwrap();
        store
            .apply_generation(GenerationChange {
                root: RootRow {
                    hash: Some(root_hash),
                    generation,
                    schema: 3,
                    fetched_ms: 1,
                },
                upserts,
                removed: vec![],
            })
            .unwrap();
        if core.sync.store().is_none() {
            core.sync
                .install_seam_store(store.clone(), Arc::new(blobs), paths);
            wait_until("the thumbnailer", || core.thumbs.load().is_some());
        }
        store
    }

    fn spec() -> PageSpec {
        PageSpec {
            strokes: 12,
            points_per_stroke: 30,
            layers: 1,
            text: false,
            template: "Blank",
        }
    }

    /// A one-page notebook whose page places one image, and that image as a 16 x 16 red PNG.
    fn image_notebook(seed: u64) -> (FixtureDoc, String) {
        let mut doc = pl_format::fixtures::notebook(seed, 1, &spec());
        let rm = pl_format::fixtures::image_page(5);
        let asset = uuid::Uuid::from_bytes(placed_assets(&rm)[0]);
        let (page_file, _) = doc
            .files
            .iter()
            .find(|(n, _)| n.ends_with(".rm"))
            .unwrap()
            .clone();
        let page = page_file.trim_end_matches(".rm").to_owned();
        for (name, bytes) in &mut doc.files {
            if name.ends_with(".rm") {
                *bytes = rm.clone();
            }
        }
        let image = format!("{page}/{asset}.png");
        doc.files.push((image.clone(), red_png(16)));
        (doc, image)
    }

    fn pdf_doc(seed: u64, pdf: Vec<u8>) -> FixtureDoc {
        pl_format::fixtures::pdf_shell(seed, pdf, 2, &[0])
    }

    fn rm_name(doc: &FixtureDoc) -> String {
        doc.files
            .iter()
            .find(|(n, _)| n.ends_with(".rm"))
            .unwrap()
            .0
            .clone()
    }

    fn file_hash(doc: &FixtureDoc, name: &str) -> Hash {
        Hash::of(&doc.files.iter().find(|(n, _)| n == name).unwrap().1)
    }

    fn cover(doc: &FixtureDoc, width: u32) -> ThumbId {
        ThumbId {
            doc: doc.id,
            page: None,
            width,
        }
    }

    /// Pixels of `image` for which `f(r, g, b)` holds.
    fn count(image: &RgbaImage, f: impl Fn(u8, u8, u8) -> bool) -> usize {
        image
            .data
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| f(p[0], p[1], p[2]))
            .count()
    }

    /// A `side` x `side` opaque red PNG (stored deflate blocks; no PNG crate in this package).
    fn red_png(side: u32) -> Vec<u8> {
        fn crc32(bytes: &[u8]) -> u32 {
            let mut crc = 0xFFFF_FFFFu32;
            for &b in bytes {
                crc ^= u32::from(b);
                for _ in 0..8 {
                    crc = if crc & 1 == 1 {
                        (crc >> 1) ^ 0xEDB8_8320
                    } else {
                        crc >> 1
                    };
                }
            }
            !crc
        }
        fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
            out.extend_from_slice(&(data.len() as u32).to_be_bytes());
            let mut body = kind.to_vec();
            body.extend_from_slice(data);
            out.extend_from_slice(&body);
            out.extend_from_slice(&crc32(&body).to_be_bytes());
        }
        let mut raw = Vec::new();
        for _ in 0..side {
            // Filter type 0 (none), then the row's pixels.
            raw.extend(
                std::iter::once(0u8)
                    .chain(std::iter::repeat_n([230u8, 20, 20], side as usize).flatten()),
            );
        }
        let (mut a, mut b) = (1u32, 0u32);
        for &x in &raw {
            a = (a + u32::from(x)) % 65_521;
            b = (b + a) % 65_521;
        }
        let mut zlib = vec![0x78, 0x01];
        let blocks: Vec<&[u8]> = raw.chunks(65_535).collect();
        for (i, block) in blocks.iter().enumerate() {
            zlib.push(u8::from(i + 1 == blocks.len()));
            let len = block.len() as u16;
            zlib.extend_from_slice(&len.to_le_bytes());
            zlib.extend_from_slice(&(!len).to_le_bytes());
            zlib.extend_from_slice(block);
        }
        zlib.extend_from_slice(&((b << 16) | a).to_be_bytes());
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&side.to_be_bytes());
        ihdr.extend_from_slice(&side.to_be_bytes());
        ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
        let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
        chunk(&mut out, b"IHDR", &ihdr);
        chunk(&mut out, b"IDAT", &zlib);
        chunk(&mut out, b"IEND", &[]);
        out
    }

    /// What one queued request ends with.
    #[derive(Debug, PartialEq)]
    enum Outcome {
        Image(u32, u32),
        Failed(String),
    }

    struct TestSink(
        Mutex<Option<mpsc::Sender<Outcome>>>,
        std::sync::atomic::AtomicBool,
    );

    impl Deliver for TestSink {
        fn deliver(&self, image: &RgbaImage) {
            if let Some(tx) = lock(&self.0).take() {
                let _ = tx.send(Outcome::Image(image.width, image.height));
            }
        }
        fn fail(&self, reason: &str) {
            if let Some(tx) = lock(&self.0).take() {
                let _ = tx.send(Outcome::Failed(reason.to_owned()));
            }
        }
        fn cancelled(&self) -> bool {
            self.1.load(std::sync::atomic::Ordering::SeqCst)
        }
    }

    fn sink() -> (Box<dyn Deliver>, mpsc::Receiver<Outcome>) {
        let (tx, rx) = mpsc::channel();
        (
            Box::new(TestSink(
                Mutex::new(Some(tx)),
                std::sync::atomic::AtomicBool::new(false),
            )),
            rx,
        )
    }

    /// A sink that runs `then` on the worker as the image is handed over (`draw` goes on only after
    /// it), and sends what it returned.
    struct HandOverSink<F>(Mutex<Option<(F, mpsc::Sender<u32>)>>);

    impl<F: FnOnce() -> u32 + Send> Deliver for HandOverSink<F> {
        fn deliver(&self, _: &RgbaImage) {
            let taken = lock(&self.0).take();
            if let Some((then, tx)) = taken {
                let _ = tx.send(then());
            }
        }
        fn fail(&self, _: &str) {
            // Dropping the sender ends the test's wait with an error.
            lock(&self.0).take();
        }
        fn cancelled(&self) -> bool {
            false
        }
    }

    /// `doc` with its page's ink replaced: another `.rm`, so another document index.
    fn edited(doc: &FixtureDoc) -> FixtureDoc {
        let mut edited = doc.clone();
        for (name, bytes) in &mut edited.files {
            if name.ends_with(".rm") {
                *bytes = pl_format::fixtures::image_page(13);
            }
        }
        edited
    }

    /// A sink whose request was already cancelled.
    fn cancelled_sink() -> (Box<dyn Deliver>, mpsc::Receiver<Outcome>) {
        let (tx, rx) = mpsc::channel();
        (
            Box::new(TestSink(
                Mutex::new(Some(tx)),
                std::sync::atomic::AtomicBool::new(true),
            )),
            rx,
        )
    }

    /// Calls of `make` (counted in tests only).
    pub(super) static MAKES: std::sync::atomic::AtomicUsize =
        std::sync::atomic::AtomicUsize::new(0);

    /// Run once by `draw` on the worker after `make` read the document's index and drew the
    /// thumbnail, before anything is recorded or handed over (tests only).
    static AFTER_MAKE: Mutex<Option<Box<dyn FnOnce() + Send>>> = Mutex::new(None);

    pub(super) fn after_make() {
        let hook = lock(&AFTER_MAKE).take();
        if let Some(hook) = hook {
            hook();
        }
    }

    /// Tests share the module's process-wide state (`RETRY`, `LISTENERS`, `INFO`, `DOCS`, `QUEUE`):
    /// each test holds this lock for its whole run and starts from a clean state, so plain
    /// `cargo test` (threads in one process) is as safe as nextest (one process per test).
    static SERIAL: Mutex<()> = Mutex::new(());

    fn serial() -> MutexGuard<'static, ()> {
        let guard = lock(&SERIAL);
        *lock(&RETRY) = ThumbRetry::default();
        lock(&LISTENERS).clear();
        *lock(&INFO) = InfoCache::default();
        *lock(&DOCS) = DocCache::default();
        *lock(&QUEUE) = Queue::default();
        *lock(&STARTED) = None;
        *lock(&AFTER_MAKE) = None;
        MAKES.store(0, std::sync::atomic::Ordering::SeqCst);
        guard
    }

    /// Waits until no drain job is scheduled or running (the next test must not meet this test's
    /// work). Reads the queue's own accounting, so it holds whatever the pool's size.
    fn quiesce() {
        wait_until("the queue is drained", || {
            let queue = lock(&QUEUE);
            !queue.draining && queue.drains == 0
        });
    }

    /// A background pool of exactly one thread, like the app's below 8 cores, whatever this host
    /// has.
    fn one_thread_pool() -> Arc<ThreadPool> {
        Arc::new(
            rayon::ThreadPoolBuilder::new()
                .num_threads(1)
                .build()
                .expect("a 1-thread pool"),
        )
    }

    /// Holds `pool` until the returned sender is used (or dropped).
    fn hold(pool: &ThreadPool) -> mpsc::Sender<()> {
        let (release, released) = mpsc::channel::<()>();
        let (held_tx, held) = mpsc::channel::<()>();
        pool.spawn(move || {
            let _ = held_tx.send(());
            let _ = released.recv_timeout(Duration::from_secs(20));
        });
        held.recv_timeout(Duration::from_secs(5))
            .expect("the pool is held");
        release
    }

    /// The page ids of `doc` in reading order.
    fn page_ids(doc: &FixtureDoc) -> Vec<PageId> {
        let (_, content) = doc
            .files
            .iter()
            .find(|(n, _)| n.ends_with(".content"))
            .unwrap();
        Content::parse(content)
            .unwrap()
            .pages()
            .into_iter()
            .map(|p| p.id)
            .collect()
    }

    fn outcome(rx: &mpsc::Receiver<Outcome>) -> Outcome {
        rx.recv_timeout(Duration::from_secs(20))
            .expect("the request ends")
    }
    #[test]
    fn a_notebook_cover_is_drawn_at_its_bucket_width_with_its_ink() {
        let _serial = serial();
        let root = tempfile::tempdir().unwrap();
        let core = core(root.path());
        let doc = pl_format::fixtures::notebook(3, 2, &spec());
        install(&core, 1, std::slice::from_ref(&doc), &[]);
        let made = make(&core, &cover(&doc, 256)).ok().unwrap();
        assert_eq!(made.image.width, 256);
        assert!(made.image.height > 256, "a portrait page");
        assert_eq!(made.image.data.len(), 256 * made.image.height as usize * 4);
        assert!(
            count(&made.image, |r, g, b| u32::from(r)
                + u32::from(g)
                + u32::from(b)
                < 384)
                > 0,
            "ink"
        );
        assert!(made.index.is_some(), "the document index it was drawn from");
        quiesce();
        core.shutdown(Duration::from_millis(500));
    }

    #[test]
    fn a_page_with_an_image_shows_it_in_its_thumbnail() {
        let _serial = serial();
        let root = tempfile::tempdir().unwrap();
        let core = core(root.path());
        let (doc, _) = image_notebook(4);
        install(&core, 1, std::slice::from_ref(&doc), &[]);
        let made = make(&core, &cover(&doc, 512)).ok().unwrap();
        let red = count(&made.image, |r, g, b| r > 180 && g < 90 && b < 90);
        assert!(red > 1000, "the placed image is drawn: {red} red pixels");
        quiesce();
        core.shutdown(Duration::from_millis(500));
    }

    #[test]
    fn a_page_whose_ink_or_image_is_not_cached_waits_for_the_payload() {
        let _serial = serial();
        let root = tempfile::tempdir().unwrap();
        let core = core(root.path());
        let (doc, image) = image_notebook(5);
        let rm = rm_name(&doc);
        install(
            &core,
            1,
            std::slice::from_ref(&doc),
            &[rm.clone(), image.clone()],
        );
        assert_eq!(
            make(&core, &cover(&doc, 256)).err(),
            Some(Failure::Payload(file_hash(&doc, &rm))),
            "ink first"
        );
        let blobs = core.sync.blobs().unwrap();
        let rm_bytes = &doc.files.iter().find(|(n, _)| *n == rm).unwrap().1;
        blobs.put_verified(&Hash::of(rm_bytes), rm_bytes).unwrap();
        assert_eq!(
            make(&core, &cover(&doc, 256)).err(),
            Some(Failure::Payload(file_hash(&doc, &image))),
            "then the image"
        );
        assert_eq!(
            Failure::Payload(file_hash(&doc, &image)).reason(),
            "not downloaded"
        );
        quiesce();
        core.shutdown(Duration::from_millis(500));
    }

    #[test]
    fn a_payload_wait_ends_when_the_payload_arrives_even_if_it_came_first() {
        let _serial = serial();
        let root = tempfile::tempdir().unwrap();
        let core = core(root.path());
        let doc = pl_format::fixtures::notebook(6, 1, &spec());
        let rm = rm_name(&doc);
        install(
            &core,
            1,
            std::slice::from_ref(&doc),
            std::slice::from_ref(&rm),
        );
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = Arc::clone(&calls);
        on_revision(Box::new(move || {
            counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            true
        }));
        let missing = make(&core, &cover(&doc, 128)).err().unwrap();
        record_wait(&core, doc.id, missing);
        assert_eq!(revision(&doc.id), 0, "still waiting");
        on_sync_event(&SyncEvent::PayloadReady(DocId(uuid::Uuid::from_u128(1))));
        assert_eq!(revision(&doc.id), 0, "another document's payload");
        on_sync_event(&SyncEvent::PayloadReady(doc.id));
        assert_eq!(revision(&doc.id), 1);
        assert_eq!(
            calls.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "the listeners heard it"
        );
        // The payload lands between the failure and its record: the record notices it at once.
        let rm_bytes = &doc.files.iter().find(|(n, _)| *n == rm).unwrap().1;
        let failure = Failure::Payload(Hash::of(rm_bytes));
        core.sync
            .blobs()
            .unwrap()
            .put_verified(&Hash::of(rm_bytes), rm_bytes)
            .unwrap();
        record_wait(&core, doc.id, failure);
        assert_eq!(revision(&doc.id), 2);
        assert!(make(&core, &cover(&doc, 128)).is_ok(), "drawn now");
        quiesce();
        core.shutdown(Duration::from_millis(500));
    }

    #[test]
    fn a_pdf_page_is_drawn_with_its_info_and_the_request_is_closed() {
        let _serial = serial();
        let root = tempfile::tempdir().unwrap();
        let core = core(root.path());
        let pdf = synthetic_pdf(2, 612.0, 792.0, true, false);
        let pdf_hash = Hash::of(&pdf);
        let doc = pdf_doc(7, pdf);
        install(&core, 1, std::slice::from_ref(&doc), &[]);
        let made = make(&core, &cover(&doc, 256)).ok().unwrap();
        assert_eq!(made.image.width, 256);
        assert!(
            (330..=332).contains(&made.image.height),
            "the PDF page's aspect: {}",
            made.image.height
        );
        wait_until("the request is closed", || lock(&INFO).pending.is_empty());
        assert!(
            matches!(lock(&INFO).answers.get(&pdf_hash), Some(Some(_))),
            "Info is kept"
        );
        quiesce();
        core.shutdown(Duration::from_millis(500));
    }

    #[test]
    fn a_pdf_that_is_not_cached_waits_and_one_that_does_not_open_fails_for_good() {
        let _serial = serial();
        let root = tempfile::tempdir().unwrap();
        let core = core(root.path());
        let missing = pdf_doc(8, synthetic_pdf(1, 612.0, 792.0, false, false));
        let junk = pdf_doc(9, b"this is not a PDF".to_vec());
        let pdf_name = missing
            .files
            .iter()
            .find(|(n, _)| n.ends_with(".pdf"))
            .unwrap()
            .0
            .clone();
        install(
            &core,
            1,
            &[missing.clone(), junk.clone()],
            std::slice::from_ref(&pdf_name),
        );
        assert_eq!(
            make(&core, &cover(&missing, 256)).err(),
            Some(Failure::Payload(file_hash(&missing, &pdf_name)))
        );
        assert_eq!(
            make(&core, &cover(&junk, 256)).err(),
            Some(Failure::Final(PDF_UNREADABLE))
        );
        let started = Instant::now();
        assert_eq!(
            make(&core, &cover(&junk, 256)).err(),
            Some(Failure::Final(PDF_UNREADABLE)),
            "remembered"
        );
        assert!(
            started.elapsed() < INFO_WAIT,
            "no second request to the pool"
        );
        quiesce();
        core.shutdown(Duration::from_millis(500));
    }

    #[test]
    fn an_info_that_does_not_come_is_a_wait_and_a_stale_request_is_replaced() {
        let _serial = serial();
        let root = tempfile::tempdir().unwrap();
        let core = core(root.path());
        let pdf = synthetic_pdf(1, 612.0, 792.0, false, false);
        let pdf_hash = Hash::of(&pdf);
        let doc = pdf_doc(10, pdf);
        install(&core, 1, std::slice::from_ref(&doc), &[]);
        let blobs = core.sync.blobs().unwrap();
        // An open request that never answers (a dropped job, C2b).
        let silent = core.render.next_key();
        let wait = Arc::new(InfoWait {
            pdf: pdf_hash,
            key: silent,
            core: Arc::downgrade(&core),
            answer: Mutex::new(None),
            answered: Condvar::new(),
        });
        lock(&INFO).pending.insert(
            pdf_hash,
            Pending {
                key: silent,
                since_ms: 0,
                wait,
            },
        );
        let started = Instant::now();
        assert_eq!(
            pdf_info_at(&core, &blobs, pdf_hash, 1).err(),
            Some(Failure::Info(pdf_hash)),
            "joins the open request"
        );
        assert!(started.elapsed() >= INFO_WAIT);
        assert_eq!(
            lock(&INFO).pending.get(&pdf_hash).map(|p| p.key),
            Some(silent),
            "still open"
        );
        let info = pdf_info_at(&core, &blobs, pdf_hash, INFO_RETRY_MS)
            .ok()
            .unwrap();
        assert_eq!(info.pages.len(), 1, "a new request replaced the stale one");
        wait_until("the new request is closed", || {
            lock(&INFO).pending.is_empty()
        });
        quiesce();
        core.shutdown(Duration::from_millis(500));
    }

    #[test]
    fn a_late_info_is_kept_and_its_waiting_documents_are_requested_again() {
        let _serial = serial();
        let root = tempfile::tempdir().unwrap();
        let core = core(root.path());
        let pdf = Hash::of(b"a late pdf");
        let doc = DocId(uuid::Uuid::from_u128(77));
        let key = core.render.next_key();
        let wait = Arc::new(InfoWait {
            pdf,
            key,
            core: Arc::downgrade(&core),
            answer: Mutex::new(None),
            answered: Condvar::new(),
        });
        lock(&INFO).pending.insert(
            pdf,
            Pending {
                key,
                since_ms: now_ms(),
                wait: Arc::clone(&wait),
            },
        );
        record_wait(&core, doc, Failure::Info(pdf));
        assert_eq!(revision(&doc), 0);
        wait.on_render(RenderEvent::Info {
            doc: key,
            info: Ok(PdfInfo {
                pages: vec![pl_render::geom::PdfPageBox {
                    crop_w_pt: 612.0,
                    crop_h_pt: 792.0,
                    rotate: 0,
                }],
            }),
        });
        wait_until("the late answer is handled", || revision(&doc) == 1);
        assert!(lock(&INFO).pending.is_empty());
        assert!(matches!(lock(&INFO).answers.get(&pdf), Some(Some(_))));
        quiesce();
        core.shutdown(Duration::from_millis(500));
    }

    #[test]
    fn requests_are_drawn_on_the_background_pool_and_failures_carry_fixed_reasons() {
        let _serial = serial();
        let root = tempfile::tempdir().unwrap();
        let core = core(root.path());
        let doc = pl_format::fixtures::notebook(11, 3, &spec());
        install(&core, 1, std::slice::from_ref(&doc), &[]);
        let (first, first_rx) = sink();
        let (second, second_rx) = sink();
        request(&core, cover(&doc, 128), first);
        request(&core, cover(&doc, 128), second);
        let Outcome::Image(w, h) = outcome(&first_rx) else {
            panic!("an image")
        };
        assert_eq!(
            (w, outcome(&second_rx)),
            (128, Outcome::Image(128, h)),
            "both sinks of one id"
        );
        let (unknown, unknown_rx) = sink();
        request(
            &core,
            ThumbId {
                doc: DocId(uuid::Uuid::from_u128(5)),
                page: None,
                width: 128,
            },
            unknown,
        );
        assert_eq!(
            outcome(&unknown_rx),
            Outcome::Failed("no content".to_owned())
        );
        let (paged, paged_rx) = sink();
        request(
            &core,
            ThumbId {
                doc: doc.id,
                page: Some(PageId(uuid::Uuid::from_u128(6))),
                width: 128,
            },
            paged,
        );
        assert_eq!(
            outcome(&paged_rx),
            Outcome::Failed("no such page".to_owned())
        );
        assert_eq!(
            revision(&doc.id),
            0,
            "final failures and deliveries keep the revision"
        );
        quiesce();
        core.shutdown(Duration::from_millis(500));
    }

    #[test]
    fn a_document_changed_after_its_thumbnail_was_drawn_gets_a_new_revision() {
        let _serial = serial();
        let root = tempfile::tempdir().unwrap();
        let core = core(root.path());
        let doc = pl_format::fixtures::notebook(12, 1, &spec());
        install(&core, 1, std::slice::from_ref(&doc), &[]);
        let (s, rx) = sink();
        request(&core, cover(&doc, 128), s);
        assert!(matches!(outcome(&rx), Outcome::Image(..)));
        on_tick(&core);
        assert_eq!(revision(&doc.id), 0, "unchanged");
        let edited = edited(&doc);
        install(&core, 2, std::slice::from_ref(&edited), &[]);
        on_tick(&core);
        assert_eq!(revision(&edited.id), 1, "its index changed");
        on_tick(&core);
        assert_eq!(revision(&edited.id), 1, "once per change");
        quiesce();
        core.shutdown(Duration::from_millis(500));
    }

    /// G73: the stamp is recorded before the image goes out, so a change that whoever got it sees
    /// at once (QML, or here the sink itself, before `draw` goes on) is noticed at its tick.
    #[test]
    fn a_document_changed_as_its_thumbnail_is_handed_over_gets_a_new_revision() {
        let _serial = serial();
        let root = tempfile::tempdir().unwrap();
        let core = core(root.path());
        let doc = pl_format::fixtures::notebook(15, 1, &spec());
        install(&core, 1, std::slice::from_ref(&doc), &[]);
        let edited = edited(&doc);
        let worker_core = Arc::clone(&core);
        let (tx, rx) = mpsc::channel();
        let then = move || {
            install(&worker_core, 2, std::slice::from_ref(&edited), &[]);
            on_tick(&worker_core);
            revision(&edited.id)
        };
        request(
            &core,
            cover(&doc, 128),
            Box::new(HandOverSink(Mutex::new(Some((then, tx))))),
        );
        let seen = rx
            .recv_timeout(Duration::from_secs(20))
            .expect("the image is handed over");
        assert_eq!(seen, 1, "the tick right after the hand-over saw the stamp");
        quiesce();
        on_tick(&core);
        assert_eq!(revision(&doc.id), 1, "once per change");
        core.shutdown(Duration::from_millis(500));
    }

    /// G73: a document that changes while its thumbnail is drawn (after `make` read its index), and
    /// whose tick runs before the thumbnail is stamped, gets a new revision when it is stamped: no
    /// later tick may ever come.
    #[test]
    fn a_document_changed_while_its_thumbnail_is_drawn_gets_a_new_revision() {
        let _serial = serial();
        let root = tempfile::tempdir().unwrap();
        let core = core(root.path());
        let doc = pl_format::fixtures::notebook(16, 1, &spec());
        install(&core, 1, std::slice::from_ref(&doc), &[]);
        let edited = edited(&doc);
        let worker_core = Arc::clone(&core);
        let (ticked_tx, ticked) = mpsc::channel();
        *lock(&AFTER_MAKE) = Some(Box::new(move || {
            install(&worker_core, 2, std::slice::from_ref(&edited), &[]);
            on_tick(&worker_core);
            let _ = ticked_tx.send(revision(&edited.id));
        }));
        let (s, rx) = sink();
        request(&core, cover(&doc, 128), s);
        assert!(matches!(outcome(&rx), Outcome::Image(..)));
        assert_eq!(
            ticked.recv_timeout(Duration::from_secs(5)),
            Ok(0),
            "the tick during the draw found nothing stamped"
        );
        assert_eq!(revision(&doc.id), 1, "noticed when it was stamped");
        quiesce();
        on_tick(&core);
        assert_eq!(revision(&doc.id), 1, "once per change");
        core.shutdown(Duration::from_millis(500));
    }

    /// G80: one stamp per document. Its cover at 128 px is drawn from the old index, the document
    /// changes, and before any tick (the pump runs the other tick subscribers first) its cover at
    /// 256 px is drawn from the new index. The 128 px cover is out of date and no tick would notice
    /// (the second stamp equals the new index), so the document gets its new revision as that stamp
    /// is recorded.
    #[test]
    fn a_document_changed_between_two_of_its_thumbnails_gets_a_new_revision() {
        let _serial = serial();
        let root = tempfile::tempdir().unwrap();
        let core = core(root.path());
        let doc = pl_format::fixtures::notebook(17, 1, &spec());
        install(&core, 1, std::slice::from_ref(&doc), &[]);
        let (s, rx) = sink();
        request(&core, cover(&doc, 128), s);
        assert!(matches!(outcome(&rx), Outcome::Image(..)));
        install(&core, 2, std::slice::from_ref(&edited(&doc)), &[]);
        let (s, rx) = sink();
        request(&core, cover(&doc, 256), s);
        assert!(matches!(outcome(&rx), Outcome::Image(..)));
        assert_eq!(
            revision(&doc.id),
            1,
            "the 128 px cover, drawn from the old index, is asked for again"
        );
        quiesce();
        on_tick(&core);
        assert_eq!(revision(&doc.id), 1, "once per change");
        core.shutdown(Duration::from_millis(500));
    }

    #[test]
    fn the_queue_serves_the_newest_request_first_and_each_id_once() {
        let _serial = serial();
        let id = |n: u128| ThumbId {
            doc: DocId(uuid::Uuid::from_u128(n)),
            page: None,
            width: 128,
        };
        let mut queue = Queue::default();
        assert!(
            queue.push(id(1), sink().0).0,
            "the first request schedules a drain"
        );
        assert!(!queue.push(id(2), sink().0).0);
        assert!(
            !queue.push(id(1), sink().0).0,
            "asked again: to the front, not twice"
        );
        assert_eq!(queue.next(), Some(id(1)));
        assert_eq!(queue.take(&id(1)).len(), 2);
        assert_eq!(queue.next(), Some(id(2)));
        assert_eq!(queue.take(&id(2)).len(), 1);
        assert_eq!(queue.next(), None);
        assert!(
            queue.push(id(3), sink().0).0,
            "a drained queue schedules again"
        );
    }

    #[test]
    fn the_document_and_info_caches_are_bounded() {
        let _serial = serial();
        let inputs = |pages: usize| {
            Arc::new(DocInputs {
                files: Vec::new(),
                images: HashMap::new(),
                pdf: None,
                cover: None,
                pages: (0..pages)
                    .map(|i| PageDescriptor {
                        doc: DocKey(0),
                        page: PageId(uuid::Uuid::from_u128(i as u128)),
                        number: 1,
                        geometry: pl_render::geom::PageGeometry::note(1404.0, 1872.0),
                        rm: None,
                        template: None,
                        background: pl_render::geom::Background::None,
                    })
                    .collect(),
            })
        };
        let mut docs = DocCache::default();
        for n in 0..200u128 {
            docs.insert(
                DocId(uuid::Uuid::from_u128(n)),
                Hash::of(&n.to_le_bytes()),
                inputs(1),
            );
        }
        assert_eq!(docs.entries.len(), DOC_CACHE_ENTRIES);
        assert!(
            docs.get(
                &DocId(uuid::Uuid::from_u128(199)),
                &Hash::of(&199u128.to_le_bytes())
            )
            .is_some(),
            "newest kept"
        );
        assert!(
            docs.get(
                &DocId(uuid::Uuid::from_u128(0)),
                &Hash::of(&0u128.to_le_bytes())
            )
            .is_none(),
            "oldest out"
        );
        let heavy = DOC_CACHE_WEIGHT / 200 / 4;
        for n in 0..64u128 {
            docs.insert(
                DocId(uuid::Uuid::from_u128(1000 + n)),
                Hash::of(&n.to_le_bytes()),
                inputs(heavy),
            );
        }
        assert!(docs.weight <= DOC_CACHE_WEIGHT, "{} bytes", docs.weight);
        assert!(
            docs.get(
                &DocId(uuid::Uuid::from_u128(1063)),
                &Hash::of(&63u128.to_le_bytes())
            )
            .is_some(),
            "the newest heavy entry is kept (a cache that dropped everything would fail here)"
        );
        assert_eq!(
            docs.weight,
            docs.entries.values().map(|(_, _, w)| w).sum::<usize>()
        );
        docs.insert(
            DocId(uuid::Uuid::from_u128(9)),
            Hash::of(b"huge"),
            inputs(DOC_CACHE_WEIGHT / 100),
        );
        assert!(
            docs.get(&DocId(uuid::Uuid::from_u128(9)), &Hash::of(b"huge"))
                .is_none(),
            "larger than the budget: not kept"
        );

        let boxes = |n: usize| {
            Some(Arc::new(PdfInfo {
                pages: vec![
                    pl_render::geom::PdfPageBox {
                        crop_w_pt: 1.0,
                        crop_h_pt: 1.0,
                        rotate: 0
                    };
                    n
                ],
            }))
        };
        let mut info = InfoCache::default();
        for n in 0..100u32 {
            info.insert(Hash::of(&n.to_le_bytes()), boxes(10));
        }
        assert_eq!(info.answers.len(), INFO_CACHE_ENTRIES);
        for n in 0..10u32 {
            info.insert(
                Hash::of(&(1000 + n).to_le_bytes()),
                boxes(INFO_CACHE_BOXES / 4),
            );
        }
        assert!(info.boxes <= INFO_CACHE_BOXES);
        assert!(
            info.answers.contains_key(&Hash::of(&1009u32.to_le_bytes())),
            "the newest large entry is kept"
        );
        info.insert(Hash::of(b"too many"), boxes(INFO_CACHE_BOXES + 1));
        assert!(!info.answers.contains_key(&Hash::of(b"too many")));
    }

    #[test]
    fn the_queue_keeps_at_most_512_ids_and_drops_the_oldest() {
        let _serial = serial();
        let id = |n: u128| ThumbId {
            doc: DocId(uuid::Uuid::from_u128(n)),
            page: None,
            width: 128,
        };
        let mut queue = Queue::default();
        let (oldest, oldest_rx) = sink();
        assert!(queue.push(id(0), oldest).1.is_empty());
        for n in 1..MAX_QUEUED as u128 {
            assert!(queue.push(id(n), sink().0).1.is_empty(), "{n}");
        }
        let (dropped_start, dropped) = queue.push(id(9_999), sink().0);
        assert!(!dropped_start);
        assert_eq!(dropped.len(), 1, "one id over the bound: the oldest goes");
        assert_eq!(
            queue.take_evicted(),
            BTreeSet::from([id(0).doc]),
            "and its document is marked for a retry"
        );
        for sink in dropped {
            sink.fail(QUEUE_FULL);
        }
        assert_eq!(
            oldest_rx.try_recv(),
            Ok(Outcome::Failed(QUEUE_FULL.to_owned()))
        );
        assert_eq!(
            queue.next(),
            Some(id(9_999)),
            "the newest stays queued and is served first"
        );
        let mut served = 1;
        while let Some(next) = queue.next() {
            assert_ne!(next, id(0), "the dropped id is not served");
            queue.take(&next);
            served += 1;
        }
        assert_eq!(served, MAX_QUEUED);
        // Asking again for an id already waiting moves it to the front in O(log n).
        let mut queue = Queue::default();
        for n in 0..MAX_QUEUED as u128 {
            queue.push(id(n), sink().0);
        }
        assert!(
            queue.push(id(3), sink().0).1.is_empty(),
            "no new id: nothing dropped"
        );
        assert_eq!(queue.next(), Some(id(3)));
        assert_eq!(queue.take(&id(3)).len(), 2);
        assert!(queue.take_evicted().is_empty(), "nothing was pushed out");
        // A pushed-out id that nobody wants any more is let go: not failed, not retried.
        let mut queue = Queue::default();
        let (gone, gone_rx) = cancelled_sink();
        queue.push(id(0), gone);
        for n in 1..MAX_QUEUED as u128 {
            queue.push(id(n), sink().0);
        }
        assert!(queue.push(id(9_999), sink().0).1.is_empty());
        assert!(gone_rx.try_recv().is_err());
        assert!(queue.take_evicted().is_empty());
        // One id keeps at most `MAX_SINKS` sinks: past it the oldest is failed and retried.
        let mut queue = Queue::default();
        let (first, first_rx) = sink();
        queue.push(id(7), first);
        for _ in 1..MAX_SINKS {
            assert!(queue.push(id(7), sink().0).1.is_empty());
        }
        let dropped = queue.push(id(7), sink().0).1;
        assert_eq!(dropped.len(), 1, "one sink over the bound");
        for sink in dropped {
            sink.fail(QUEUE_FULL);
        }
        assert_eq!(
            first_rx.try_recv(),
            Ok(Outcome::Failed(QUEUE_FULL.to_owned()))
        );
        assert_eq!(queue.take_evicted(), BTreeSet::from([id(7).doc]));
        assert_eq!(queue.next(), Some(id(7)));
        assert_eq!(queue.take(&id(7)).len(), MAX_SINKS);
    }

    #[test]
    fn a_request_nobody_wants_any_more_is_not_drawn() {
        let _serial = serial();
        let mut queue = Queue::default();
        let id = |n: u128| ThumbId {
            doc: DocId(uuid::Uuid::from_u128(n)),
            page: None,
            width: 128,
        };
        queue.push(id(1), sink().0);
        queue.push(id(2), cancelled_sink().0);
        assert_eq!(
            queue.next(),
            Some(id(1)),
            "the newest id is cancelled: skipped"
        );
        // Through the pipeline: the cancelled one is never handed to `make`, the live one is drawn.
        let root = tempfile::tempdir().unwrap();
        let core = core(root.path());
        let (live, cancelled) = (
            pl_format::fixtures::notebook(31, 1, &spec()),
            pl_format::fixtures::notebook(32, 1, &spec()),
        );
        install(&core, 1, &[live.clone(), cancelled.clone()], &[]);
        let (live_sink, live_rx) = sink();
        let (gone_sink, gone_rx) = cancelled_sink();
        {
            let mut queue = lock(&QUEUE);
            queue.push(cover(&live, 128), live_sink);
            queue.push(cover(&cancelled, 128), gone_sink);
            queue.draining = true;
        }
        schedule(&core, &one_thread_pool());
        assert!(matches!(outcome(&live_rx), Outcome::Image(128, _)));
        quiesce();
        assert_eq!(
            MAKES.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "only the live request was drawn"
        );
        assert!(
            gone_rx.try_recv().is_err(),
            "nothing is sent to a cancelled sink"
        );
        core.shutdown(Duration::from_millis(500));
    }

    #[test]
    fn outside_background_work_runs_between_two_thumbnails() {
        let _serial = serial();
        let root = tempfile::tempdir().unwrap();
        let core = core(root.path());
        let doc = pl_format::fixtures::notebook(33, 6, &spec());
        install(&core, 1, std::slice::from_ref(&doc), &[]);
        // The app's background pool has one thread below 8 cores; build exactly that, so a drain
        // that re-queued itself on its own deque fails this test on any host.
        let pool = one_thread_pool();
        // Hold the pool while everything is queued, so the order of what waits is known.
        let release = hold(&pool);
        let mut outcomes = Vec::new();
        for page in page_ids(&doc) {
            let (s, rx) = sink();
            request_on(
                &core,
                &pool,
                ThumbId {
                    doc: doc.id,
                    page: Some(page),
                    width: 512,
                },
                s,
            );
            outcomes.push(rx);
        }
        // Work from outside (a sync restart, a settings write, `finish_info`) queued after them.
        let (seen_tx, seen) = mpsc::channel();
        pool.spawn(move || {
            let _ = seen_tx.send(MAKES.load(std::sync::atomic::Ordering::SeqCst));
        });
        release.send(()).unwrap();
        let drawn_before = seen.recv_timeout(Duration::from_secs(60)).unwrap();
        for rx in &outcomes {
            assert!(matches!(outcome(rx), Outcome::Image(512, _)));
        }
        assert!(
            drawn_before < outcomes.len(),
            "the outside job ran after {drawn_before} of {} thumbnails on a 1-thread pool",
            outcomes.len()
        );
        quiesce();
        core.shutdown(Duration::from_millis(500));
    }

    #[test]
    fn a_request_pushed_out_of_the_queue_is_asked_for_again_once_it_has_room() {
        let _serial = serial();
        let root = tempfile::tempdir().unwrap();
        let core = core(root.path());
        let (pushed_out, abandoned) = (
            pl_format::fixtures::notebook(35, 2, &spec()),
            pl_format::fixtures::notebook(36, 1, &spec()),
        );
        install(&core, 1, &[pushed_out.clone(), abandoned.clone()], &[]);
        let pages = page_ids(&pushed_out);
        let page = |n: usize| ThumbId {
            doc: pushed_out.id,
            page: Some(pages[n]),
            width: 128,
        };
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = Arc::clone(&calls);
        on_revision(Box::new(move || {
            counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            true
        }));
        let pool = one_thread_pool();
        let release = hold(&pool);
        let (first, first_rx) = sink();
        request_on(&core, &pool, page(0), first);
        let (gone, gone_rx) = cancelled_sink();
        request_on(&core, &pool, cover(&abandoned, 128), gone);
        // 512 newer requests (unknown documents) push both out of the 512-id queue.
        let unknown = |n: u128| ThumbId {
            doc: DocId(uuid::Uuid::from_u128(50_000 + n)),
            page: None,
            width: 128,
        };
        for n in 0..MAX_QUEUED as u128 {
            let (s, _rx) = cancelled_sink();
            request_on(&core, &pool, unknown(n), s);
        }
        assert_eq!(
            first_rx.try_recv(),
            Ok(Outcome::Failed(QUEUE_FULL.to_owned())),
            "the oldest request is pushed out with a retryable reason"
        );
        assert!(
            gone_rx.try_recv().is_err(),
            "a cancelled one is let go uncompleted"
        );
        assert_eq!(
            revision(&pushed_out.id),
            0,
            "no new URL while the queue is full"
        );
        // Another page of the same document is drawn before the queue drains. That clears the
        // document's wait in `ThumbRetry`, but the failed delegate still needs a new URL.
        let (other, other_rx) = sink();
        request_on(&core, &pool, page(1), other);
        release.send(()).unwrap();
        assert!(matches!(outcome(&other_rx), Outcome::Image(128, _)));
        quiesce();
        assert_eq!(
            revision(&pushed_out.id),
            1,
            "once the queue has room, the pushed-out document gets a new URL"
        );
        assert_eq!(
            revision(&abandoned.id),
            0,
            "nobody waited for the cancelled one"
        );
        assert!(
            calls.load(std::sync::atomic::Ordering::SeqCst) >= 1,
            "the model heard it"
        );
        // QML asks again under the new URL (the revision segment is ignored for drawing): drawn.
        let (retried, retried_rx) = sink();
        request_on(&core, &pool, page(0), retried);
        assert!(matches!(outcome(&retried_rx), Outcome::Image(128, _)));
        quiesce();
        assert_eq!(revision(&pushed_out.id), 1, "delivered: no further retry");
        core.shutdown(Duration::from_millis(500));
    }

    #[test]
    fn a_listed_content_that_is_not_cached_waits_for_the_payload() {
        let _serial = serial();
        let root = tempfile::tempdir().unwrap();
        let core = core(root.path());
        let doc = pl_format::fixtures::notebook(34, 1, &spec());
        let content = doc
            .files
            .iter()
            .find(|(n, _)| n.ends_with(".content"))
            .unwrap()
            .0
            .clone();
        install(
            &core,
            1,
            std::slice::from_ref(&doc),
            std::slice::from_ref(&content),
        );
        assert_eq!(
            make(&core, &cover(&doc, 128)).err(),
            Some(Failure::Payload(file_hash(&doc, &content))),
            "retryable: the thumbnail is requested again when the blob arrives"
        );
        core.shutdown(Duration::from_millis(500));
    }
}
