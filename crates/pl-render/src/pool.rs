// SPDX-License-Identifier: AGPL-3.0-or-later
//! The MuPDF worker pool (spec §8.2, §8.3): K dedicated threads, each its own MuPDF context
//! family, page-affinity routing, latest-wins priority queues, epoch cancellation. Types by Task
//! C2a, workers by C2b, tile planning and the CPU tile cache by C3.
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

pub(crate) mod buffers;
mod jobs;
pub(crate) mod jobs_text;
pub(crate) mod queue;
pub mod tiles;
mod worker;

/// Info's page boxes for `geom`'s agreement tests (MuPDF's layout against `PageGeometry`).
#[cfg(test)]
pub(crate) use jobs::page_info;

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak};

use crossbeam_channel::Sender;
use zeroize::Zeroizing;

use crate::error::RenderError;
use crate::geom::{DocKey, PdfInfo};
use crate::pool::queue::{Epochs, Job, JobKind};
use crate::pool::worker::{Control, Handle, Shared};
use crate::text::{PageLink, PageText, Quad};

/// Edge length of a raster tile in pixels.
pub const TILE_PX: u32 = 512;
/// Lowest zoom level (`1.25^-12`, about 7 % of 1:1).
pub const MIN_LEVEL: i8 = -12;
/// Highest zoom level (`1.25^12`, about 14.6× 1:1).
pub const MAX_LEVEL: i8 = 12;

/// Pixels per page unit at `level`: `1.25^level` (spec §8.3 "Zoom levels step by ×1.25").
///
/// Levels `MIN_LEVEL..=MAX_LEVEL` read a table computed at compile time, so the tile planner and
/// the workers get the same bits for a level; other levels use the same arithmetic at run time.
pub fn level_scale(level: i8) -> f32 {
    usize::try_from(i16::from(level) - i16::from(MIN_LEVEL))
        .ok()
        .and_then(|i| LEVEL_SCALES.get(i))
        .copied()
        .unwrap_or_else(|| scale_at(level))
}

/// How many zoom levels there are (`MIN_LEVEL..=MAX_LEVEL`).
const LEVELS: usize = (MAX_LEVEL as i16 - MIN_LEVEL as i16 + 1) as usize;

/// [`level_scale`] of every level from `MIN_LEVEL` to `MAX_LEVEL`, evaluated at compile time.
/// `geom::MAX_PAGE_PT` is derived from its last entry.
pub(crate) const LEVEL_SCALES: [f32; LEVELS] = {
    let mut table = [0.0_f32; LEVELS];
    let mut rest: &mut [f32] = &mut table;
    let mut level = MIN_LEVEL;
    while let [slot, tail @ ..] = rest {
        *slot = scale_at(level);
        level += 1;
        rest = tail;
    }
    table
};

/// `1.25^level` from basic IEEE operations only: repeated multiplication by 1.25 in `f64` (exact
/// up to `1.25^22`, since `5^22 < 2^53`), the reciprocal for a negative level, one rounding to
/// `f32`. `f32::powi`'s precision is documented as platform- and call-dependent; this gives the
/// same bits at compile time, at run time and on every platform.
const fn scale_at(level: i8) -> f32 {
    let mut scale = 1.0_f64;
    let mut n = level.unsigned_abs();
    while n > 0 {
        scale *= 1.25;
        n -= 1;
    }
    if level < 0 {
        scale = 1.0 / scale;
    }
    scale as f32
}

/// Which queue lane a job waits in. Declaration order is service order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Priority {
    /// On screen now.
    Visible,
    /// The extended viewport and the adjacent pages.
    Prefetch,
    /// Library and filmstrip thumbnails.
    Thumbnail,
}

/// Tiles wanted for one page at one zoom level.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TileRequest {
    /// The open document.
    pub doc: DocKey,
    /// 0-based page index in the PDF.
    pub page: u32,
    /// Zoom level, see [`level_scale`].
    pub level: i8,
    /// `(tx, ty)` tile coordinates, in the order they should render.
    pub tiles: Vec<(u16, u16)>,
    /// Queue lane.
    pub priority: Priority,
    /// The view epoch the request was made under.
    pub epoch: u64,
}

/// Identifies one rendered tile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TileKey {
    /// The open document.
    pub doc: DocKey,
    /// 0-based page index in the PDF.
    pub page: u32,
    /// Zoom level.
    pub level: i8,
    /// Tile column.
    pub tx: u16,
    /// Tile row.
    pub ty: u16,
}

/// How hard the caches may hold memory (spec §8.3, §13.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryMode {
    /// Full budgets.
    Normal,
    /// Every window hidden or minimised: budgets halve.
    Hidden,
    /// The system reported memory pressure: evict to 50 % now and pause prefetch.
    Pressure,
}

/// RGBA8888 premultiplied pixels with tightly packed rows; the allocation returns to its pool on
/// drop.
pub struct PooledBuffer {
    data: Vec<u8>,
    width: u32,
    height: u32,
    home: Weak<buffers::BufferPool>,
}

impl PooledBuffer {
    pub(crate) fn new(
        data: Vec<u8>,
        width: u32,
        height: u32,
        home: &Arc<buffers::BufferPool>,
    ) -> PooledBuffer {
        PooledBuffer {
            data,
            width,
            height,
            home: Arc::downgrade(home),
        }
    }

    /// The pixels, `width × height × 4` bytes.
    pub fn as_slice(&self) -> &[u8] {
        &self.data
    }

    /// Width in pixels.
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Height in pixels.
    pub fn height(&self) -> u32 {
        self.height
    }
}

impl Drop for PooledBuffer {
    fn drop(&mut self) {
        if let Some(home) = self.home.upgrade() {
            home.give(std::mem::take(&mut self.data));
        }
    }
}

impl std::fmt::Debug for PooledBuffer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "PooledBuffer({}x{})", self.width, self.height)
    }
}

/// A result from a worker. No `Debug`: `Text` carries document text.
pub enum RenderEvent {
    /// One rendered tile.
    Tile {
        /// Which tile.
        key: TileKey,
        /// Its pixels.
        buf: PooledBuffer,
        /// The epoch of the request that produced it.
        epoch: u64,
    },
    /// Page boxes for the whole document, or why they could not be read.
    Info {
        /// The document.
        doc: DocKey,
        /// The boxes.
        info: Result<PdfInfo, RenderError>,
    },
    /// The document is encrypted and no (or a wrong) password was given.
    NeedsPassword {
        /// The document.
        doc: DocKey,
    },
    /// Extracted text of a page.
    Text {
        /// The document.
        doc: DocKey,
        /// 0-based page index.
        page: u32,
        /// The text.
        text: Arc<PageText>,
        /// The request's epoch.
        epoch: u64,
    },
    /// Search hits on a page, in page units.
    SearchHits {
        /// The document.
        doc: DocKey,
        /// 0-based page index.
        page: u32,
        /// One quad per hit fragment (a hit across a line break has one per line), whole hits only,
        /// at most 512 quads in reading order.
        quads: Vec<Quad>,
        /// Hits were left out because the page had more than 512 quads of them, so E10 can say
        /// there are more matches than shown.
        truncated: bool,
        /// The request's epoch.
        epoch: u64,
    },
    /// The links on a page, in page units.
    Links {
        /// The document.
        doc: DocKey,
        /// 0-based page index.
        page: u32,
        /// The links.
        links: Vec<PageLink>,
    },
    /// A job on this page failed; the page shows the reason (spec §13.1).
    PageError {
        /// The document.
        doc: DocKey,
        /// 0-based page index.
        page: u32,
        /// Why.
        reason: RenderError,
    },
}

/// The MuPDF store all workers share when the caller passes 0 (spec §8.2).
const DEFAULT_STORE_BYTES: usize = 192 << 20;
/// Returned tile allocations kept for reuse while a window shows (none while hidden or under
/// memory pressure).
const KEPT_BUFFERS: usize = 64;
/// The smallest MuPDF store a worker gets, whatever the total: MuPDF reads a store of 0 as
/// unlimited, and a smaller one would evict glyphs and images on every tile.
const MIN_STORE_BYTES: usize = 4 << 20;
/// More workers than this is a caller bug: the count is clamped (the default is cores − 1).
const MAX_WORKERS: usize = 1024;

/// Pool statistics (tests).
#[cfg(test)]
pub(crate) struct Stats {
    /// Documents reopened after repeated failures.
    pub(crate) reopens: u64,
    /// Jobs that failed or panicked.
    pub(crate) page_errors: u64,
    /// Jobs a full queue lane dropped.
    pub(crate) queue_drops: u64,
    /// Display lists recorded (each a cache miss).
    pub(crate) lists_recorded: u64,
}

/// K MuPDF worker threads (spec §8.2): each has its own MuPDF context family, its own handle on
/// every open document and its own display-list cache; pages are routed to worker `page % K`.
/// Every method only enqueues and returns; none calls MuPDF on the caller's thread (one exception:
/// the first [`RenderPool::new`] of the process prepares MuPDF on the caller when no helper
/// thread can be started; see there). Results arrive as [`RenderEvent`]s on the channel given to
/// [`RenderPool::new`]. Dropping the pool (or [`RenderPool::shutdown`]) stops and joins the
/// workers.
pub struct RenderPool {
    shared: Arc<Shared>,
    handles: Vec<Handle>,
    /// Never sends: dropping it tells the workers the pool is shutting down (see `Shared::stop`).
    stop: Option<Sender<()>>,
}

impl RenderPool {
    /// Starts K worker threads named `pl-mupdf-<i>`; `workers == 0` means K = max(1, cores − 1)
    /// (spec §5.5). Each worker's MuPDF store gets `store_total_bytes / K` bytes, but at least
    /// 4 MiB (MuPDF reads 0 as unlimited); 0 means 192 MiB in total. A worker whose thread
    /// cannot start is left out, so [`RenderPool::workers`] is the real count; with none, every
    /// request is answered at once with an error.
    ///
    /// The first pool of the process also blocks, before its first worker starts, until MuPDF's
    /// shared context and its AES tables exist. They are built on a short-lived helper thread
    /// (`pl-mupdf-init`, joined before `new` returns; on the calling thread only if no thread can
    /// be started), because MuPDF builds both lazily with unlocked global writes, which must not
    /// race the workers (G15). Each worker then creates its own MuPDF context under one
    /// process-wide lock, so the workers of every pool create their contexts one at a time.
    pub fn new(workers: usize, store_total_bytes: usize, out: Sender<RenderEvent>) -> RenderPool {
        let k = if workers == 0 {
            std::thread::available_parallelism()
                .map(usize::from)
                .unwrap_or(1)
                .saturating_sub(1)
                .max(1)
        } else {
            workers
        };
        let total = if store_total_bytes == 0 {
            DEFAULT_STORE_BYTES
        } else {
            store_total_bytes
        };
        RenderPool::start(k, total, out, worker::spawn)
    }

    /// [`RenderPool::new`] with the worker spawner as a parameter, so a test can refuse threads.
    fn start(
        k: usize,
        total: usize,
        out: Sender<RenderEvent>,
        spawn: impl Fn(usize, usize, Arc<Shared>) -> std::io::Result<Handle>,
    ) -> RenderPool {
        let k = k.clamp(1, MAX_WORKERS);
        let (stop, stop_rx) = crossbeam_channel::bounded(0);
        let shared = Arc::new(Shared {
            out,
            stop: stop_rx,
            epochs: Epochs::default(),
            buffers: buffers::BufferPool::new(KEPT_BUFFERS),
            reopens: AtomicU64::new(0),
            page_errors: AtomicU64::new(0),
            queue_drops: AtomicU64::new(0),
            lists_recorded: AtomicU64::new(0),
        });
        // MuPDF's lazily built global state, before any worker exists (G15).
        worker::prepare_mupdf();
        let mut handles = Vec::with_capacity(k);
        for i in 0..k {
            match spawn(i, (total / k).max(MIN_STORE_BYTES), Arc::clone(&shared)) {
                Ok(handle) => handles.push(handle),
                Err(e) => {
                    tracing::warn!(worker = i, kind = ?e.kind(), "render worker did not start")
                }
            }
        }
        RenderPool {
            shared,
            handles,
            stop: Some(stop),
        }
    }

    /// The worker that renders `page` (info always runs on worker 0).
    fn worker_for(&self, page: u32) -> usize {
        page as usize % self.handles.len().max(1)
    }

    /// Queues `job` on worker `index`, latest wins unless older than the waiting job's epoch
    /// (spec §5.5; [`JobQueue::push`](queue::JobQueue::push)).
    fn enqueue(&self, index: usize, job: Job) {
        let Some(handle) = self.handles.get(index) else {
            self.reject(&job);
            return;
        };
        let dropped = handle.inbox.lock().jobs.push(job);
        if dropped {
            self.shared.queue_drops.fetch_add(1, Ordering::Relaxed);
        }
        handle.inbox.ready.notify_one();
    }

    /// Answers a job no worker can take, at once. `try_send`: the caller's thread never waits on
    /// its own full channel; an answer that does not fit is dropped.
    fn reject(&self, job: &Job) {
        let reason = RenderError::MuPdf("no render workers".into());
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
        let _ = self.shared.out.try_send(ev);
    }

    /// Opens the document at `path` as `key` on every worker, authenticating each with
    /// `password`. Worker 0 answers: [`RenderEvent::NeedsPassword`] once if the document is
    /// encrypted and the password is missing or wrong (jobs on it then fail with
    /// [`RenderError::Password`]), or [`RenderEvent::Info`] with the error if it does not open.
    /// Opening a `key` again replaces the document it named.
    pub fn open(&self, key: DocKey, path: PathBuf, password: Option<Zeroizing<String>>) {
        if self.handles.is_empty() {
            self.reject(&Job {
                doc: key,
                page: 0,
                priority: Priority::Visible,
                epoch: None,
                kind: JobKind::Info,
            });
            return;
        }
        for (i, handle) in self.handles.iter().enumerate() {
            // Each worker gets its own copy; `Zeroizing` wipes it when the worker drops it.
            handle.inbox.lock().control.push_back(Control::Open {
                doc: key,
                path: path.clone(),
                password: password.clone(),
                report: i == 0,
            });
            handle.inbox.ready.notify_one();
        }
    }

    /// Closes `key` on every worker and drops its queued jobs and epoch.
    pub fn close(&self, key: DocKey) {
        for handle in &self.handles {
            {
                let mut state = handle.inbox.lock();
                state.control.push_back(Control::Close(key));
                state.jobs.drop_doc(key);
            }
            handle.inbox.ready.notify_one();
        }
        self.shared.epochs.remove(key);
    }

    /// Asks for tiles of one page; answered with one [`RenderEvent::Tile`] per tile inside the
    /// page (tiles outside it are skipped). Latest wins per (document, page, priority), unless the
    /// new request's epoch is older than the waiting one's; the level is clamped to
    /// `MIN_LEVEL..=MAX_LEVEL`.
    /// Skipped, also between tiles, once the request's epoch is stale.
    pub fn request_tiles(&self, req: TileRequest) {
        let TileRequest {
            doc,
            page,
            level,
            tiles,
            priority,
            epoch,
        } = req;
        self.enqueue(
            self.worker_for(page),
            Job {
                doc,
                page,
                priority,
                epoch: Some(epoch),
                kind: JobKind::Tiles {
                    level: level.clamp(MIN_LEVEL, MAX_LEVEL),
                    tiles,
                },
            },
        );
    }

    /// Asks for the text of a page; answered with [`RenderEvent::Text`] unless `epoch` is stale.
    pub fn request_text(&self, doc: DocKey, page: u32, epoch: u64) {
        self.enqueue(
            self.worker_for(page),
            Job {
                doc,
                page,
                priority: Priority::Visible,
                epoch: Some(epoch),
                kind: JobKind::Text,
            },
        );
    }

    /// Asks for the hits of `needle` on a page; answered with [`RenderEvent::SearchHits`] unless
    /// `epoch` is stale. Find runs behind visible work (the Prefetch lane): under
    /// [`MemoryMode::Pressure`] the searches already queued are dropped without an answer and later
    /// ones wait until the mode is `Normal` or `Hidden` again, so a find in progress must ask again
    /// for the pages it has not heard back from.
    pub fn request_search(&self, doc: DocKey, page: u32, needle: String, epoch: u64) {
        self.enqueue(
            self.worker_for(page),
            Job {
                doc,
                page,
                priority: Priority::Prefetch,
                epoch: Some(epoch),
                kind: JobKind::Search(needle),
            },
        );
    }

    /// Asks for every page's box and rotation; answered on worker 0 with [`RenderEvent::Info`],
    /// read from the page dictionaries without loading a page.
    pub fn request_info(&self, doc: DocKey) {
        self.enqueue(
            0,
            Job {
                doc,
                page: 0,
                priority: Priority::Visible,
                epoch: None,
                kind: JobKind::Info,
            },
        );
    }

    /// Asks for the links of a page; answered with [`RenderEvent::Links`].
    pub fn request_links(&self, doc: DocKey, page: u32) {
        self.enqueue(
            self.worker_for(page),
            Job {
                doc,
                page,
                priority: Priority::Visible,
                epoch: None,
                kind: JobKind::Links,
            },
        );
    }

    /// Raises the view epoch of `doc` (it never goes down) and drops its queued jobs made under
    /// an older one. A tile job already running stops before its next tile.
    pub fn set_epoch(&self, doc: DocKey, epoch: u64) {
        if self.shared.epochs.raise(doc, epoch) {
            for handle in &self.handles {
                handle.inbox.lock().jobs.drop_stale(doc, epoch);
            }
        }
    }

    /// Adapts the caches to `mode` (spec §8.3, §13.1). `Hidden` and `Pressure`: every worker
    /// keeps 16 display lists per document instead of 32, and no returned tile buffer is kept for
    /// reuse (the kept ones are freed now). `Pressure` also empties the Prefetch lanes and pauses
    /// them; `Normal` and `Hidden` resume them. `Normal` restores the full caches.
    pub fn set_memory_mode(&self, mode: MemoryMode) {
        let kept = if mode == MemoryMode::Normal {
            KEPT_BUFFERS
        } else {
            0
        };
        self.shared.buffers.set_kept_limit(kept);
        let pressure = mode == MemoryMode::Pressure;
        for handle in &self.handles {
            {
                let mut state = handle.inbox.lock();
                // Only the latest mode matters: replace one still waiting rather than queue more.
                match state.control.back_mut() {
                    Some(Control::Mode(waiting)) => *waiting = mode,
                    _ => state.control.push_back(Control::Mode(mode)),
                }
                state.prefetch_paused = pressure;
                if pressure {
                    state.jobs.drop_lane(Priority::Prefetch);
                }
            }
            handle.inbox.ready.notify_one();
        }
    }

    /// How many workers are running.
    pub fn workers(&self) -> usize {
        self.handles.len()
    }

    /// Stops the workers and waits for them, even while the event channel is full; queued jobs
    /// are dropped. Afterwards the pool holds no sender of the event channel, so a receiver sees
    /// it disconnect unless the caller kept a sender of its own. Dropping the pool does the same.
    pub fn shutdown(self) {
        drop(self);
    }

    /// The pool's counters (tests).
    #[cfg(test)]
    pub(crate) fn stats(&self) -> Stats {
        Stats {
            reopens: self.shared.reopens.load(Ordering::Relaxed),
            page_errors: self.shared.page_errors.load(Ordering::Relaxed),
            queue_drops: self.shared.queue_drops.load(Ordering::Relaxed),
            lists_recorded: self.shared.lists_recorded.load(Ordering::Relaxed),
        }
    }
}

impl Drop for RenderPool {
    fn drop(&mut self) {
        // Wakes a worker waiting to send into a full event channel, and stops tile jobs.
        drop(self.stop.take());
        for handle in &self.handles {
            handle.inbox.lock().shutdown = true;
            handle.inbox.ready.notify_all();
        }
        for (i, handle) in self.handles.iter_mut().enumerate() {
            if let Some(thread) = handle.thread.take()
                && thread.join().is_err()
            {
                tracing::warn!(worker = i, "render worker panicked");
            }
        }
    }
}

// Contract checks for the types above. Named `type_tests` so Task C2b's `mod tests` (crate-private
// statistics) can be added next to it unchanged.
#[cfg(test)]
mod type_tests {
    use super::*;

    #[test]
    fn levels_step_by_a_quarter_from_about_7_percent_to_about_14_6_times() {
        assert_eq!(level_scale(0), 1.0);
        assert_eq!(level_scale(1), 1.25);
        assert!((level_scale(-1) - 0.8).abs() < 1e-6);
        assert!((level_scale(MAX_LEVEL) - 14.552).abs() < 1e-3);
        assert!((level_scale(MIN_LEVEL) - 0.068_72).abs() < 1e-5);
        for level in MIN_LEVEL..MAX_LEVEL {
            let step = level_scale(level + 1) / level_scale(level);
            assert!((step - 1.25).abs() < 1e-5, "level {level} steps by {step}");
        }
    }

    #[test]
    fn every_level_reads_its_compile_time_table_entry_within_half_an_ulp_of_1_25_pow_level() {
        assert_eq!(LEVEL_SCALES.len(), 25);
        for (level, &entry) in (MIN_LEVEL..=MAX_LEVEL).zip(LEVEL_SCALES.iter()) {
            assert_eq!(
                level_scale(level).to_bits(),
                entry.to_bits(),
                "level {level}"
            );
            // 1.25^n = 5^n / 4^n, from exact integers: exact in f64 for n <= 12, one rounding for
            // the reciprocal. A correctly rounded f32 is within half an ulp, at most 2^-24 × value.
            let n = u32::from(level.unsigned_abs());
            let (five, four) = (5_u64.pow(n) as f64, 4_u64.pow(n) as f64);
            let exact = if level < 0 { four / five } else { five / four };
            let err = (f64::from(entry) - exact).abs();
            assert!(
                err <= exact * (2_f64.powi(-24) + 2_f64.powi(-50)),
                "level {level}: {entry} is {err} from {exact}"
            );
        }
        assert_eq!(level_scale(4), 625.0 / 256.0, "exact in f32");
    }

    #[test]
    fn levels_outside_the_range_use_the_same_arithmetic() {
        let above = level_scale(MAX_LEVEL + 1);
        let exact = 5_u64.pow(13) as f64 / 4_u64.pow(13) as f64;
        assert!((f64::from(above) - exact).abs() <= exact * 2_f64.powi(-24));
        assert!((above / level_scale(MAX_LEVEL) - 1.25).abs() < 1e-6);
        assert!((level_scale(MIN_LEVEL) / level_scale(MIN_LEVEL - 1) - 1.25).abs() < 1e-6);
        for extreme in [i8::MIN, i8::MAX] {
            let s = level_scale(extreme);
            assert!(s.is_finite() && s > 0.0, "level {extreme} gives {s}");
        }
    }

    #[test]
    fn a_pooled_buffer_prints_only_its_size() {
        let pool = buffers::BufferPool::new(1);
        let buf = PooledBuffer::new(vec![7; 2 * 3 * 4], 2, 3, &pool);
        assert_eq!(format!("{buf:?}"), "PooledBuffer(2x3)");
        assert_eq!(
            (buf.width(), buf.height(), buf.as_slice().len()),
            (2, 3, 24)
        );
    }

    #[test]
    fn buffers_and_events_cross_threads_and_a_buffer_dropped_elsewhere_returns_home() {
        fn is_send<T: Send>() {}
        is_send::<PooledBuffer>();
        is_send::<RenderEvent>();
        let pool = buffers::BufferPool::new(1);
        let buf = PooledBuffer::new(pool.take(16), 2, 2, &pool);
        std::thread::spawn(move || drop(buf)).join().unwrap();
        assert_eq!(pool.free_count(), 1);
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crossbeam_channel::bounded;

    #[test]
    fn page_n_is_routed_to_worker_n_mod_k_and_info_to_worker_0() {
        let (tx, _rx) = bounded(4);
        let pool = RenderPool::new(3, 16 << 20, tx);
        assert_eq!(
            (
                pool.worker_for(0),
                pool.worker_for(4),
                pool.worker_for(2400)
            ),
            (0, 1, 0)
        );
    }

    #[test]
    fn three_consecutive_failures_reopen_the_document_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.pdf");
        std::fs::write(&path, pl_testkit::pdf::text_pdf(2, 612.0, 792.0, 1)).unwrap();
        let (tx, rx) = bounded(64);
        let pool = RenderPool::new(1, 16 << 20, tx);
        pool.open(DocKey(1), path, None);
        for _ in 0..3 {
            pool.request_tiles(TileRequest {
                doc: DocKey(1),
                page: 50,
                level: 0,
                tiles: vec![(0, 0)],
                priority: Priority::Visible,
                epoch: 0,
            });
            loop {
                if let RenderEvent::PageError { page: 50, .. } =
                    rx.recv_timeout(WAIT).expect("an event before the deadline")
                {
                    break;
                }
            }
        }
        pool.request_tiles(TileRequest {
            doc: DocKey(1),
            page: 0,
            level: 0,
            tiles: vec![(0, 0)],
            priority: Priority::Visible,
            epoch: 0,
        });
        while !matches!(
            rx.recv_timeout(WAIT).expect("an event before the deadline"),
            RenderEvent::Tile { .. }
        ) {}
        assert_eq!(pool.stats().reopens, 1);
        assert_eq!(pool.stats().page_errors, 3);
    }

    // --- Added by Task C2b beyond the plan's two.

    const WAIT: Duration = Duration::from_secs(20);

    /// A pool of `workers` with a two-page PDF open as `DocKey(1)`.
    fn open_pool(
        workers: usize,
    ) -> (
        tempfile::TempDir,
        RenderPool,
        crossbeam_channel::Receiver<RenderEvent>,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.pdf");
        std::fs::write(&path, pl_testkit::pdf::text_pdf(2, 612.0, 792.0, 1)).unwrap();
        let (tx, rx) = bounded(64);
        let pool = RenderPool::new(workers, 16 << 20, tx);
        pool.open(DocKey(1), path, None);
        (dir, pool, rx)
    }

    fn tiles(page: u32, priority: Priority) -> TileRequest {
        TileRequest {
            doc: DocKey(1),
            page,
            level: 0,
            tiles: vec![(0, 0)],
            priority,
            epoch: 0,
        }
    }

    /// The next tile; panics on a page error or after `WAIT`.
    fn next_tile(rx: &crossbeam_channel::Receiver<RenderEvent>) -> PooledBuffer {
        loop {
            match rx.recv_timeout(WAIT).expect("an event before the deadline") {
                RenderEvent::Tile { buf, .. } => return buf,
                RenderEvent::PageError { reason, .. } => panic!("page error: {reason}"),
                _ => {}
            }
        }
    }

    /// The next page error as `(page, reason)`; panics after `WAIT`.
    fn next_error(rx: &crossbeam_channel::Receiver<RenderEvent>) -> (u32, RenderError) {
        loop {
            if let RenderEvent::PageError { page, reason, .. } =
                rx.recv_timeout(WAIT).expect("an event before the deadline")
            {
                return (page, reason);
            }
        }
    }

    #[test]
    fn a_job_a_full_queue_lane_drops_is_counted() {
        let (tx, _rx) = bounded(4);
        let pool = RenderPool::new(1, 16 << 20, tx);
        pool.set_memory_mode(MemoryMode::Pressure); // the worker takes no Prefetch job from now on
        for page in 0..queue::LANE_CAP as u32 {
            pool.request_tiles(tiles(page, Priority::Prefetch));
        }
        assert_eq!(
            pool.stats().queue_drops,
            0,
            "a full lane, nothing dropped yet"
        );
        pool.request_tiles(tiles(1, Priority::Prefetch));
        assert_eq!(
            pool.stats().queue_drops,
            0,
            "replacing a waiting job drops nothing"
        );
        pool.request_tiles(tiles(5000, Priority::Prefetch));
        assert_eq!(pool.stats().queue_drops, 1, "the oldest job made room");
    }

    #[test]
    fn hidden_and_pressure_keep_no_tile_buffer_and_normal_reuses_them_again() {
        let (_dir, pool, rx) = open_pool(1);
        for mode in [MemoryMode::Hidden, MemoryMode::Pressure] {
            pool.set_memory_mode(mode);
            pool.request_tiles(tiles(0, Priority::Visible));
            drop(next_tile(&rx));
            assert_eq!(
                pool.shared.buffers.free_count(),
                0,
                "{mode:?}: the returned buffer was freed"
            );
        }
        pool.set_memory_mode(MemoryMode::Normal);
        pool.request_tiles(tiles(0, Priority::Visible));
        let first = next_tile(&rx);
        let reused = first.as_slice().as_ptr();
        drop(first);
        assert_eq!(pool.shared.buffers.free_count(), 1, "kept for reuse again");
        pool.request_tiles(tiles(1, Priority::Visible));
        let second = next_tile(&rx);
        assert_eq!(
            second.as_slice().as_ptr(),
            reused,
            "the next tile reused the kept allocation"
        );
        assert_eq!(pool.shared.buffers.free_count(), 0);
    }

    #[test]
    fn a_panicking_job_reports_a_page_error_and_the_worker_keeps_working() {
        let (_dir, pool, rx) = open_pool(1);
        pool.request_tiles(tiles(jobs::PANIC_PAGE, Priority::Visible));
        let (page, reason) = next_error(&rx);
        assert_eq!(page, jobs::PANIC_PAGE);
        assert!(matches!(reason, RenderError::MuPdf(m) if m == "internal error"));
        pool.request_tiles(tiles(1, Priority::Visible));
        next_tile(&rx);
        assert_eq!(pool.stats().page_errors, 1);
    }

    #[test]
    fn a_reopen_that_fails_keeps_the_open_document() {
        let (dir, pool, rx) = open_pool(1);
        pool.request_tiles(tiles(0, Priority::Visible));
        next_tile(&rx); // the document is open on the worker
        // Linux keeps the unlinked file readable through MuPDF's open handle, but a reopen fails.
        std::fs::remove_file(dir.path().join("a.pdf")).unwrap();
        for _ in 0..worker::REOPEN_AFTER {
            pool.request_tiles(tiles(50, Priority::Visible));
            assert_eq!(next_error(&rx).0, 50);
        }
        pool.request_tiles(tiles(1, Priority::Visible));
        next_tile(&rx);
        assert_eq!(pool.stats().reopens, 0, "the reopen failed");
        assert_eq!(pool.stats().page_errors, 3);
    }

    #[test]
    fn without_any_worker_every_request_is_answered_at_once() {
        let (tx, rx) = bounded(8);
        let refuse = |_: usize, _: usize, _: Arc<Shared>| Err(std::io::Error::other("no threads"));
        let pool = RenderPool::start(3, 16 << 20, tx, refuse);
        assert_eq!(pool.workers(), 0);
        pool.open(DocKey(1), PathBuf::from("unused.pdf"), None);
        pool.request_tiles(tiles(4, Priority::Visible));
        pool.request_info(DocKey(1));
        pool.request_search(DocKey(1), 2, "x".to_owned(), 0);
        let got: Vec<String> = rx
            .try_iter()
            .map(|ev| match ev {
                RenderEvent::Info {
                    doc: DocKey(1),
                    info: Err(e),
                } => format!("info: {e}"),
                RenderEvent::PageError {
                    doc: DocKey(1),
                    page,
                    reason,
                } => format!("page {page}: {reason}"),
                _ => "unexpected".to_owned(),
            })
            .collect();
        let no = "MuPDF: no render workers";
        assert_eq!(
            got,
            [
                format!("info: {no}"),
                format!("page 4: {no}"),
                format!("info: {no}"),
                format!("page 2: {no}")
            ]
        );
        pool.shutdown();
    }

    // --- Added in fix round 1 (review M1, M2, M5).

    #[test]
    fn a_reopen_authenticates_again_and_records_fresh_display_lists() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lock.pdf");
        let (tx, rx) = bounded(64);
        // The pool before encrypted_pdf: starting it builds MuPDF's AES tables once (G15), ahead
        // of this thread's AES use (G47).
        let pool = RenderPool::new(1, 16 << 20, tx);
        std::fs::write(&path, pl_testkit::pdf::encrypted_pdf("synthetic-pass", 1)).unwrap();
        pool.open(
            DocKey(1),
            path,
            Some(Zeroizing::new("synthetic-pass".to_owned())),
        );
        for _ in 0..2 {
            pool.request_tiles(tiles(0, Priority::Visible));
            next_tile(&rx);
        }
        assert_eq!(
            pool.stats().lists_recorded,
            1,
            "the second tile used the cached display list"
        );
        for _ in 0..worker::REOPEN_AFTER {
            pool.request_tiles(tiles(50, Priority::Visible));
            assert_eq!(next_error(&rx).0, 50);
        }
        assert_eq!(pool.stats().reopens, 1);
        pool.request_tiles(tiles(0, Priority::Visible));
        next_tile(&rx); // a page error here: the reopened document was not authenticated
        assert_eq!(
            pool.stats().lists_recorded,
            2,
            "the reopen emptied the display-list cache"
        );
    }

    #[test]
    fn every_worker_gets_a_bounded_store_never_zero() {
        let shares = |k: usize, total: usize| {
            let seen = std::sync::Mutex::new(Vec::new());
            let (tx, _rx) = bounded(1);
            let record = |_: usize, bytes: usize, _: Arc<Shared>| {
                seen.lock().unwrap().push(bytes);
                Err(std::io::Error::other("no threads"))
            };
            drop(RenderPool::start(k, total, tx, record));
            seen.into_inner().unwrap()
        };
        assert_eq!(shares(4, 64 << 20), vec![16 << 20; 4]);
        assert_eq!(
            shares(3, 2),
            vec![MIN_STORE_BYTES; 3],
            "never 0, which MuPDF reads as unlimited"
        );
        assert_eq!(shares(2, 1 << 20), vec![MIN_STORE_BYTES; 2]);
    }

    // --- G15: MuPDF's lazily built global state is built before any worker starts.

    #[test]
    fn the_shared_mupdf_context_exists_before_the_first_worker_is_spawned() {
        let prepared = || worker::PREPARE_CALLS.with(std::cell::Cell::get);
        let before = prepared();
        let seen = std::sync::Mutex::new(Vec::new());
        let (tx, _rx) = bounded(1);
        let record = |_: usize, _: usize, _: Arc<Shared>| {
            let exists = matches!(
                mupdf::set_store_max_size(0),
                Err(mupdf::Error::AlreadyInitialized)
            );
            seen.lock().unwrap().push((prepared() - before, exists));
            Err(std::io::Error::other("no threads"))
        };
        drop(RenderPool::start(2, 16 << 20, tx, record));
        assert_eq!(
            seen.into_inner().unwrap(),
            [(1, true), (1, true)],
            "start prepared MuPDF once, before its first spawn, and the shared context exists"
        );
    }

    #[test]
    fn reopens_back_off_while_a_document_keeps_failing() {
        let (dir, pool, rx) = open_pool(1);
        let fail = |n: u32| {
            for _ in 0..n {
                pool.request_tiles(tiles(50, Priority::Visible));
                assert_eq!(next_error(&rx).0, 50);
            }
        };
        let reopens = || pool.stats().reopens;
        fail(3);
        assert_eq!(
            reopens(),
            1,
            "the first reopen comes after 3 failures in a row"
        );
        fail(5);
        assert_eq!(reopens(), 1, "the next one waits for twice as many");
        fail(1);
        assert_eq!(reopens(), 2);
        pool.request_tiles(tiles(0, Priority::Visible));
        next_tile(&rx);
        fail(11);
        assert_eq!(
            reopens(),
            2,
            "a success restarts the run of failures, not the back-off"
        );
        fail(1);
        assert_eq!(reopens(), 3);
        pool.open(DocKey(1), dir.path().join("a.pdf"), None);
        fail(3);
        assert_eq!(
            reopens(),
            4,
            "opening the document again starts the back-off again"
        );
    }
}
