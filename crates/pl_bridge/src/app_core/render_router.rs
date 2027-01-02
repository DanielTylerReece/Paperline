// SPDX-License-Identifier: AGPL-3.0-or-later
//! Owns the MuPDF `RenderPool` and routes its events to the session that owns each `DocKey`
//! (thread "pl-render-router"). Unrouted events are dropped, which returns their pooled buffers.
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock, Weak};
use std::thread::JoinHandle;

use pl_render::geom::DocKey;
use pl_render::pool::{MemoryMode, RenderEvent, RenderPool};

/// Receives the render events of one document (a session's shared state, E10).
pub(crate) trait RenderSink: Send + Sync {
    /// Called on the router thread; must not block (push into a notifier or a ready list).
    fn on_render(&self, event: RenderEvent);
}

type Routes = Arc<Mutex<HashMap<DocKey, Weak<dyn RenderSink>>>>;

/// Events the pool's channel to the router holds. A worker with an answer for a full channel waits
/// (backpressure); the canvas tests hold a render worker that way (G65).
pub(crate) const EVENT_CAP: usize = 512;

/// The pool, its router thread and the key allocator.
pub(crate) struct RenderPoolHandle {
    pool: RwLock<Option<RenderPool>>,
    routes: Routes,
    next: AtomicU64,
    router: Mutex<Option<JoinHandle<()>>>,
    /// Bumped by every `set_memory_mode` (E10's find re-sends its in-flight searches when it moves).
    mode_changes: AtomicU64,
}

impl RenderPoolHandle {
    /// Starts `workers` MuPDF workers (0 = automatic, spec §5.5) with the 192 MiB store.
    pub(crate) fn start(workers: usize) -> RenderPoolHandle {
        let (tx, rx) = crossbeam_channel::bounded::<RenderEvent>(EVENT_CAP);
        let pool = RenderPool::new(workers, 192 << 20, tx);
        let routes: Routes = Arc::new(Mutex::new(HashMap::new()));
        let table = Arc::clone(&routes);
        let router = std::thread::Builder::new()
            .name("pl-render-router".to_owned())
            .spawn(move || {
                for event in rx {
                    let key = key_of(&event);
                    let sink = table
                        .lock()
                        .ok()
                        .and_then(|t| t.get(&key).and_then(Weak::upgrade));
                    if let Some(sink) = sink {
                        sink.on_render(event);
                    }
                }
            })
            .ok();
        RenderPoolHandle {
            pool: RwLock::new(Some(pool)),
            routes,
            next: AtomicU64::new(1),
            router: Mutex::new(router),
            mode_changes: AtomicU64::new(0),
        }
    }

    /// Runs `f` with the pool (O(1) read lock); `None` after shutdown.
    #[allow(
        dead_code,
        reason = "used by DocumentSession, CanvasBackend and ExportController (Tasks E10, E11, E15) and the seams' install_session (test-seams)"
    )]
    pub(crate) fn with_pool<R>(&self, f: impl FnOnce(&RenderPool) -> R) -> Option<R> {
        self.pool.read().ok().and_then(|p| p.as_ref().map(f))
    }

    /// Sets the pool's memory mode (the only way the app changes it: E11's window visibility, Normal
    /// and Hidden; no phase-E code sets `Pressure`) and counts the change. A mode change can leave
    /// queued searches unanswered (`RenderPool::request_search`; under `Pressure` they are dropped),
    /// so E10 re-sends a find's in-flight pages when the count moves; its 10 s re-send covers the
    /// common cause, a full Prefetch lane.
    #[allow(
        dead_code,
        reason = "called on window visibility changes by CanvasBackend (Task E11)"
    )]
    pub(crate) fn set_memory_mode(&self, mode: MemoryMode) {
        self.with_pool(|p| p.set_memory_mode(mode));
        self.mode_changes.fetch_add(1, Ordering::Relaxed);
    }

    /// How many times `set_memory_mode` ran (O(1)).
    #[allow(dead_code, reason = "read by the find state machine (Task E10)")]
    pub(crate) fn mode_changes(&self) -> u64 {
        self.mode_changes.load(Ordering::Relaxed)
    }

    /// A fresh session-local document key.
    #[allow(
        dead_code,
        reason = "used by DocumentSession (Task E10) and the seams' install_session (test-seams)"
    )]
    pub(crate) fn next_key(&self) -> DocKey {
        DocKey(self.next.fetch_add(1, Ordering::Relaxed))
    }

    /// Sends every event of `key` to `sink` until `unroute`.
    #[allow(
        dead_code,
        reason = "used by DocumentSession (Task E10) and the seams' install_session (test-seams)"
    )]
    pub(crate) fn route(&self, key: DocKey, sink: Weak<dyn RenderSink>) {
        if let Ok(mut t) = self.routes.lock() {
            t.insert(key, sink);
        }
    }

    /// Stops routing `key`.
    #[allow(
        dead_code,
        reason = "used by DocumentSession (Task E10) and the seams' install_session (test-seams)"
    )]
    pub(crate) fn unroute(&self, key: DocKey) {
        if let Ok(mut t) = self.routes.lock() {
            t.remove(&key);
        }
    }

    /// Shuts the workers down and joins the router (its channel closes with the pool).
    pub(crate) fn shutdown(&self) {
        let pool = self.pool.write().ok().and_then(|mut p| p.take());
        if let Some(pool) = pool {
            pool.shutdown();
        }
        if let Some(router) = self.router.lock().ok().and_then(|mut r| r.take()) {
            let _ = router.join();
        }
    }
}

fn key_of(event: &RenderEvent) -> DocKey {
    match event {
        RenderEvent::Tile { key, .. } => key.doc,
        RenderEvent::Info { doc, .. }
        | RenderEvent::NeedsPassword { doc }
        | RenderEvent::Text { doc, .. }
        | RenderEvent::SearchHits { doc, .. }
        | RenderEvent::Links { doc, .. }
        | RenderEvent::PageError { doc, .. } => *doc,
    }
}
