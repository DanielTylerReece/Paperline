// SPDX-License-Identifier: AGPL-3.0-or-later
//! The one process-wide marks sink (Task F2a). Off unless PAPERLINE_PERF_MARKS names a file; `init` runs as the
//! first statement of main(), so the `main` mark is time zero. When off, every call is one relaxed atomic load.

use std::ffi::OsString;
use std::path::Path;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::logic::perf::{Mark, PerfSink};

/// The variable that turns the marks on.
pub(crate) const PERF_ENV: &str = "PAPERLINE_PERF_MARKS";
/// Queue length: about two minutes of frame records at 120 Hz in two windows plus marks.
const CAPACITY: usize = 32_768;

static SINK: OnceLock<Option<PerfSink>> = OnceLock::new();
static ON: AtomicBool = AtomicBool::new(false);

/// Opens the sink once if PAPERLINE_PERF_MARKS is set and records `main`; true when marks are on.
pub(crate) fn init() -> bool {
    init_from(std::env::var_os(PERF_ENV))
}

/// `init` with the variable's value given: the first call decides, later ones only report.
fn init_from(path: Option<OsString>) -> bool {
    let sink = SINK.get_or_init(|| path.and_then(|p| PerfSink::open(Path::new(&p), CAPACITY).ok()));
    if let Some(sink) = sink {
        if !ON.swap(true, Ordering::Relaxed) {
            sink.mark(Mark::Main, 0);
        }
        true
    } else {
        false
    }
}

/// `init` as if PAPERLINE_PERF_MARKS named `path`, without changing the environment (tests run in parallel threads
/// under `cargo test`, and edition 2024 makes `set_var` unsafe for that reason).
#[cfg(test)]
pub(crate) fn init_at(path: &Path) -> bool {
    init_from(Some(path.as_os_str().to_owned()))
}

/// Whether marks are on.
#[inline]
pub(crate) fn enabled() -> bool {
    ON.load(Ordering::Relaxed)
}

fn sink() -> Option<&'static PerfSink> {
    if enabled() {
        SINK.get().and_then(Option::as_ref)
    } else {
        None
    }
}

/// Records `mark` now (nothing when off).
pub(crate) fn mark(mark: Mark, arg: i64) {
    if let Some(s) = sink() {
        s.mark(mark, arg);
    }
}

/// Records one swapped frame of `window` (nothing when off).
pub(crate) fn frame(window: u32, sync_ns: u32, gui_ns: u32, render_ns: u32) {
    if let Some(s) = sink() {
        s.frame(window, sync_ns, gui_ns, render_ns);
    }
}

/// Counts `n` records a caller dropped before they reached the sink (`PerfMarks`' bounded per-window queue), so the
/// next `dropped` line carries them; nothing when off.
pub(crate) fn count_dropped(n: u64) {
    if let Some(s) = sink() {
        s.count_dropped(n);
    }
}

/// Time and argument of the latest `mark`; `None` when off or never recorded.
pub(crate) fn last(mark: Mark) -> Option<(u64, i64)> {
    sink().and_then(|s| s.last(mark))
}

/// Writes everything queued so far; false when off, on timeout, or when the writer stopped on a write error.
pub(crate) fn flush(timeout: Duration) -> bool {
    sink().is_some_and(|s| s.flush(timeout))
}

/// Nanoseconds on the marks clock, 0 when marks are off.
pub(crate) fn now_ns() -> u64 {
    sink().map_or(0, PerfSink::now_ns)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Each test runs in a process of its own (nextest), so each sees a fresh, uninitialised sink.

    #[test]
    fn without_the_variable_marks_are_off_and_every_call_does_nothing() {
        assert!(!init_from(None));
        assert!(!enabled());
        mark(Mark::Step, 1);
        frame(0, 1, 2, 3);
        assert_eq!(last(Mark::Step), None);
        assert!(!flush(Duration::from_secs(1)));
        assert_eq!(now_ns(), 0);
    }

    #[test]
    fn a_path_that_cannot_be_created_leaves_marks_off() {
        assert!(!init_at(Path::new(
            "/proc/pl-perf-cannot-exist/marks.jsonl"
        )));
        assert!(!enabled());
        assert_eq!(now_ns(), 0);
    }

    #[test]
    fn init_opens_the_file_once_records_main_once_and_takes_marks_and_frames() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("marks.jsonl");
        assert!(init_at(&path));
        assert!(
            init_at(&dir.path().join("other.jsonl")),
            "the first call decided"
        );
        assert!(enabled());
        mark(Mark::Step, 3);
        frame(1, 10, 20, 30);
        let (t, arg) = last(Mark::Step).unwrap();
        assert_eq!(arg, 3);
        assert!(t <= now_ns() && now_ns() > 0);
        assert!(last(Mark::Main).is_some());
        assert!(flush(Duration::from_secs(5)));
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text.matches("\"m\":\"main\"").count(), 1, "{text}");
        assert!(text.contains("\"m\":\"step\",\"a\":3}"), "{text}");
        assert!(
            text.contains("\"f\":1,\"sync\":10,\"gui\":20,\"render\":30}"),
            "{text}"
        );
        assert!(!dir.path().join("other.jsonl").exists());
    }
}
