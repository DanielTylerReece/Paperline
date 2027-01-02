// SPDX-License-Identifier: AGPL-3.0-or-later
//! Thread pools (spec §5.5; sizes are automatic, never user tunables): tokio 2 threads; rayon
//! interactive max(1, cores − 1); rayon background 1-2 at a lowered OS priority; MuPDF workers
//! K = max(1, cores − 1) inside pl-render's `RenderPool`.
use std::sync::Arc;

/// Nice value of background-pool threads (lower priority than the GUI and the interactive pool).
pub(crate) const BACKGROUND_NICE: i32 = 10;

/// Thread counts for a machine with `cores` logical cores.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PoolSizes {
    pub tokio: usize,
    pub interactive: usize,
    pub background: usize,
    pub mupdf: usize,
}

/// Spec §5.5 table.
pub(crate) fn sizes(cores: usize) -> PoolSizes {
    let rest = cores.saturating_sub(1).max(1);
    PoolSizes {
        tokio: 2,
        interactive: rest,
        background: if cores >= 8 { 2 } else { 1 },
        mupdf: rest,
    }
}

/// The tokio runtime and the two rayon pools.
pub(crate) struct Pools {
    pub rt: tokio::runtime::Runtime,
    pub interactive: Arc<rayon::ThreadPool>,
    pub background: Arc<rayon::ThreadPool>,
    pub sizes: PoolSizes,
}

/// Builds the three pools for this machine.
pub(crate) fn start() -> std::io::Result<Pools> {
    let cores = std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
    let sizes = sizes(cores);
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(sizes.tokio)
        .thread_name("pl-tokio")
        .enable_all()
        .build()?;
    let interactive = rayon::ThreadPoolBuilder::new()
        .num_threads(sizes.interactive)
        .thread_name(|i| format!("pl-ui-{i}"))
        .build()
        .map_err(std::io::Error::other)?;
    let background = rayon::ThreadPoolBuilder::new()
        .num_threads(sizes.background)
        .thread_name(|i| format!("pl-bg-{i}"))
        .start_handler(|_| lower_priority())
        .build()
        .map_err(std::io::Error::other)?;
    Ok(Pools {
        rt,
        interactive: Arc::new(interactive),
        background: Arc::new(background),
        sizes,
    })
}

/// The calling thread's Linux thread id.
fn gettid() -> libc::id_t {
    // SAFETY: gettid takes no arguments and cannot fail.
    let tid = unsafe { libc::syscall(libc::SYS_gettid) };
    tid as libc::id_t
}

/// The calling thread's nice value.
pub(crate) fn current_nice() -> i32 {
    // SAFETY: getpriority reads the calling thread's nice value; -1 is also a valid value, which is
    // fine for the use here (a comparison with BACKGROUND_NICE).
    unsafe { libc::getpriority(libc::PRIO_PROCESS, gettid()) }
}

/// Lowers the calling thread to `BACKGROUND_NICE` (never raises it: an unprivileged process may
/// not). On Linux the nice value is per thread, so `PRIO_PROCESS` with the thread id changes only
/// this thread (sched(7)).
fn lower_priority() {
    let target = current_nice().max(BACKGROUND_NICE);
    // SAFETY: setpriority on the calling thread's own id with a value at or above its current one.
    let rc = unsafe { libc::setpriority(libc::PRIO_PROCESS, gettid(), target) };
    if rc != 0 {
        tracing::warn!(
            errno = std::io::Error::last_os_error().raw_os_error(),
            "a background pool thread keeps its priority"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_follow_the_spec_table() {
        assert_eq!(
            sizes(1),
            PoolSizes {
                tokio: 2,
                interactive: 1,
                background: 1,
                mupdf: 1
            }
        );
        assert_eq!(
            sizes(4),
            PoolSizes {
                tokio: 2,
                interactive: 3,
                background: 1,
                mupdf: 3
            }
        );
        assert_eq!(
            sizes(8),
            PoolSizes {
                tokio: 2,
                interactive: 7,
                background: 2,
                mupdf: 7
            }
        );
        assert_eq!(
            sizes(16),
            PoolSizes {
                tokio: 2,
                interactive: 15,
                background: 2,
                mupdf: 15
            }
        );
    }

    #[test]
    fn background_threads_run_at_a_lower_priority_and_others_do_not() {
        let pools = start().unwrap();
        let bg = pools.background.install(current_nice);
        let ui = pools.interactive.install(current_nice);
        assert!(bg >= BACKGROUND_NICE, "background nice {bg}");
        assert!(
            ui < BACKGROUND_NICE || current_nice() >= BACKGROUND_NICE,
            "interactive nice {ui}"
        );
        assert_eq!(
            pools.interactive.current_num_threads(),
            pools.sizes.interactive
        );
        assert_eq!(
            pools.background.current_num_threads(),
            pools.sizes.background
        );
    }
}
