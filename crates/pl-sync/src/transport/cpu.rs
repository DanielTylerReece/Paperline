// SPDX-License-Identifier: AGPL-3.0-or-later
//! Hands one-shot CPU jobs (whole-blob SHA-256, index and JSON parsing) from the tokio runtime to
//! the bridge's rayon interactive pool (spec §5.5: "tokio to CPU hand-off uses bounded plus
//! send().await"). `depth` permits bound the jobs queued or running at once; waiting for a permit
//! is the back-pressure. Streamed payloads are hashed chunk by chunk as they arrive instead: each
//! chunk is microseconds of work overlapped with the network, so they never queue here.

use std::sync::Arc;

use pl_format::ids::FormatError;
use tokio::sync::Semaphore;

use crate::error::SyncError;

/// The hand-off (cheap to clone).
#[derive(Clone)]
pub struct CpuHandoff {
    pool: Option<Arc<rayon::ThreadPool>>,
    permits: Arc<Semaphore>,
}

fn worker_gone() -> SyncError {
    SyncError::Format(FormatError::Unsupported(
        "a CPU worker job did not complete",
    ))
}

impl CpuHandoff {
    /// Jobs run on `pool`, at most `depth` (≥ 1) queued or running at once.
    pub fn new(pool: Arc<rayon::ThreadPool>, depth: usize) -> CpuHandoff {
        CpuHandoff {
            pool: Some(pool),
            permits: Arc::new(Semaphore::new(depth.max(1))),
        }
    }

    /// Jobs run on the calling task (tests, benches, or no pool configured).
    pub fn inline() -> CpuHandoff {
        CpuHandoff {
            pool: None,
            permits: Arc::new(Semaphore::new(1)),
        }
    }

    /// Runs `job` on the pool and awaits its result. A job that panics (a bug reached by hostile input, or
    /// a debug-build overflow) returns `worker_gone()` instead of ending the process: rayon aborts on a panic
    /// that reaches it (no panic handler is set), so the job catches its own, on the pool and inline alike.
    pub(crate) async fn run<R: Send + 'static>(
        &self,
        job: impl FnOnce() -> R + Send + 'static,
    ) -> Result<R, SyncError> {
        let guarded = move || {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(job)).map_err(|_| worker_gone())
        };
        let Some(pool) = &self.pool else {
            return guarded();
        };
        let permit = self
            .permits
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| worker_gone())?;
        let (tx, rx) = tokio::sync::oneshot::channel();
        pool.spawn(move || {
            let _permit = permit;
            let _ = tx.send(guarded());
        });
        rx.await.map_err(|_| worker_gone())?
    }
}
