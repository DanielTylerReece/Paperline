// SPDX-License-Identifier: AGPL-3.0-or-later
//! Opt-in performance marks for the scenario harness (spec §14, §16.5; Task F2a). With PAPERLINE_PERF_MARKS set,
//! `app_core::perf` owns one `PerfSink`, which writes named marks and per-frame timings as JSON lines on a writer
//! thread; callers never block (a full queue drops and counts). A record holds a fixed name and integers only: no
//! document id, name, path or text, so a marks file can be attached to a report. `ViewportTracker` decides when the
//! visible viewport is partly and fully drawn (P3, P4, P6, P8).

use std::fmt;
use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::Path;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, bounded};

/// Number of mark kinds.
pub const MARK_COUNT: usize = 13;

/// A named instant. The codes are the C++ `PerfMarks::Mark` values.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Mark {
    /// The first statement of `main()` (time zero).
    Main = 0,
    /// The first swapped frame of the library window.
    FirstFrame = 1,
    /// The swap after the in-flight thumbnail count returned to 0; `a` is the thumbnails delivered so far.
    ThumbsDrawn = 2,
    /// The scenario driver is about to open a document.
    OpenRequested = 3,
    /// The swap after the first tile or ink mesh of a newly shown page was handed over; `a` is the page.
    ViewportAny = 4,
    /// The swap after every visible tile at its target level and the visible ink were handed over; `a` is the page.
    ViewportSharp = 5,
    /// The scenario driver is about to turn the page.
    PageTurn = 6,
    /// The scenario driver is about to start a gesture.
    GestureBegin = 7,
    /// The scenario driver is about to end a gesture.
    GestureEnd = 8,
    /// The canvas viewport changed; `a` is the zoom × 1000, rounded.
    Viewport = 9,
    /// The scenario driver is about to run a step; `a` is the step index.
    Step = 10,
    /// The library window exists; `a` is its screen's refresh rate in mHz.
    Screen = 11,
    /// The event loop returned.
    Quit = 12,
}

/// Every mark, in code order.
pub const MARKS: [Mark; MARK_COUNT] = [
    Mark::Main,
    Mark::FirstFrame,
    Mark::ThumbsDrawn,
    Mark::OpenRequested,
    Mark::ViewportAny,
    Mark::ViewportSharp,
    Mark::PageTurn,
    Mark::GestureBegin,
    Mark::GestureEnd,
    Mark::Viewport,
    Mark::Step,
    Mark::Screen,
    Mark::Quit,
];

impl Mark {
    /// The name written to the marks file.
    pub fn name(self) -> &'static str {
        match self {
            Mark::Main => "main",
            Mark::FirstFrame => "first_frame",
            Mark::ThumbsDrawn => "thumbs_drawn",
            Mark::OpenRequested => "open_requested",
            Mark::ViewportAny => "viewport_any",
            Mark::ViewportSharp => "viewport_sharp",
            Mark::PageTurn => "page_turn",
            Mark::GestureBegin => "gesture_begin",
            Mark::GestureEnd => "gesture_end",
            Mark::Viewport => "viewport",
            Mark::Step => "step",
            Mark::Screen => "screen",
            Mark::Quit => "quit",
        }
    }

    /// The mark with this code, if any.
    pub fn from_code(code: u8) -> Option<Mark> {
        MARKS.get(usize::from(code)).copied()
    }
}

/// One line of the marks file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Record {
    /// `{"t":<ns>,"m":"<mark name>","a":<i64>}`
    Mark {
        /// Nanoseconds on the marks clock.
        t_ns: u64,
        /// Which mark.
        mark: Mark,
        /// Its one integer (a page, a zoom in per mille, a step index, a refresh rate in mHz).
        arg: i64,
    },
    /// `{"t":<ns>,"f":<window id>,"sync":<ns>,"gui":<ns>,"render":<ns>}`, one per swapped frame.
    Frame {
        /// Nanoseconds on the marks clock.
        t_ns: u64,
        /// 0 the library window, documents from 1 in creation order.
        window: u32,
        /// Render-thread sync (`afterSynchronizing − beforeSynchronizing`).
        sync_ns: u32,
        /// GUI-thread work since the previous frame, less the sync.
        gui_ns: u32,
        /// `frameSwapped − afterSynchronizing`.
        render_ns: u32,
    },
    /// `{"t":<ns>,"dropped":<count>}`, written at a flush when records were dropped since the previous `dropped`
    /// line: a reader adds the lines up for the run's total.
    Dropped {
        /// Nanoseconds on the marks clock.
        t_ns: u64,
        /// Records dropped since the previous `dropped` line (a full queue, a writer that stopped on a write error,
        /// or a caller's own bounded queue, `PerfSink::count_dropped`).
        count: u64,
    },
}

/// Appends `record` as one JSON line.
pub fn encode_line(record: &Record, out: &mut Vec<u8>) {
    // Writing into a Vec cannot fail.
    let _ = match *record {
        Record::Mark { t_ns, mark, arg } => writeln!(
            out,
            "{{\"t\":{t_ns},\"m\":\"{}\",\"a\":{arg}}}",
            mark.name()
        ),
        Record::Frame {
            t_ns,
            window,
            sync_ns,
            gui_ns,
            render_ns,
        } => {
            writeln!(
                out,
                "{{\"t\":{t_ns},\"f\":{window},\"sync\":{sync_ns},\"gui\":{gui_ns},\"render\":{render_ns}}}"
            )
        }
        Record::Dropped { t_ns, count } => writeln!(out, "{{\"t\":{t_ns},\"dropped\":{count}}}"),
    };
}

enum Msg {
    Record(Record),
    Flush(Sender<()>),
}

/// A marks file being written. Every method is non-blocking except `flush`.
pub struct PerfSink {
    start: Instant,
    tx: Option<Sender<Msg>>,
    /// Per mark: time + 1 (0 = never), so a reader can tell "never" from t = 0.
    last_t: [AtomicU64; MARK_COUNT],
    last_arg: [AtomicI64; MARK_COUNT],
    dropped: AtomicU64,
    /// The part of `dropped` that `dropped` lines already carry.
    reported: AtomicU64,
    writer: Option<JoinHandle<()>>,
}

impl fmt::Debug for PerfSink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PerfSink { .. }")
    }
}

impl PerfSink {
    /// Creates (truncates) `path` and starts the writer thread with a queue of `capacity` records.
    pub fn open(path: &Path, capacity: usize) -> io::Result<PerfSink> {
        let file = File::create(path)?;
        let (tx, rx) = bounded(capacity.max(1));
        let writer = std::thread::Builder::new()
            .name("pl-perf".to_owned())
            .spawn(move || write_loop(rx, BufWriter::with_capacity(64 * 1024, file)))?;
        Ok(PerfSink::with_parts(tx, Some(writer)))
    }

    fn with_parts(tx: Sender<Msg>, writer: Option<JoinHandle<()>>) -> PerfSink {
        PerfSink {
            start: Instant::now(),
            tx: Some(tx),
            last_t: std::array::from_fn(|_| AtomicU64::new(0)),
            last_arg: std::array::from_fn(|_| AtomicI64::new(0)),
            dropped: AtomicU64::new(0),
            reported: AtomicU64::new(0),
            writer,
        }
    }

    /// A sink with no writer thread; the caller holds the queue (tests only).
    #[cfg(test)]
    fn detached(capacity: usize) -> (PerfSink, Receiver<Msg>) {
        let (tx, rx) = bounded(capacity.max(1));
        (PerfSink::with_parts(tx, None), rx)
    }

    /// Nanoseconds since the sink was opened.
    pub fn now_ns(&self) -> u64 {
        u64::try_from(self.start.elapsed().as_nanos()).unwrap_or(u64::MAX)
    }

    /// Records a mark now.
    pub fn mark(&self, mark: Mark, arg: i64) {
        let t_ns = self.now_ns();
        let i = mark as usize;
        if let (Some(a), Some(t)) = (self.last_arg.get(i), self.last_t.get(i)) {
            a.store(arg, Ordering::Relaxed);
            t.store(t_ns.saturating_add(1), Ordering::Release);
        }
        self.send(Record::Mark { t_ns, mark, arg });
    }

    /// Records one swapped frame of `window`.
    pub fn frame(&self, window: u32, sync_ns: u32, gui_ns: u32, render_ns: u32) {
        let t_ns = self.now_ns();
        self.send(Record::Frame {
            t_ns,
            window,
            sync_ns,
            gui_ns,
            render_ns,
        });
    }

    /// Time and argument of the latest `mark`, if it was ever recorded.
    pub fn last(&self, mark: Mark) -> Option<(u64, i64)> {
        let i = mark as usize;
        let t = self.last_t.get(i)?.load(Ordering::Acquire);
        if t == 0 {
            return None;
        }
        Some((t - 1, self.last_arg.get(i)?.load(Ordering::Relaxed)))
    }

    /// Records dropped so far, in total: the queue was full, or the writer had stopped on a write error.
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    /// Counts `n` records a caller dropped before they reached the sink (its own bounded queue), so the next
    /// `dropped` line carries them.
    pub fn count_dropped(&self, n: u64) {
        self.dropped.fetch_add(n, Ordering::Relaxed);
    }

    /// Writes everything queued so far, first a `dropped` line when records were dropped since the previous one;
    /// false when that took longer than `timeout` in total, or the writer stopped on a write error.
    pub fn flush(&self, timeout: Duration) -> bool {
        let Some(tx) = &self.tx else { return false };
        // One deadline for every stage (review m7). A timeout too large for the clock waits as long as needed.
        let deadline = Instant::now().checked_add(timeout);
        let total = self.dropped();
        let new = total.saturating_sub(self.reported.fetch_max(total, Ordering::AcqRel));
        if new > 0 {
            let line = Msg::Record(Record::Dropped {
                t_ns: self.now_ns(),
                count: new,
            });
            let queued = match deadline {
                Some(d) => tx.send_deadline(line, d).is_ok(),
                None => tx.send(line).is_ok(),
            };
            if !queued {
                // Not written: the next flush carries these too.
                self.reported.fetch_sub(new, Ordering::AcqRel);
                return false;
            }
        }
        let (done_tx, done_rx) = bounded(1);
        let asked = match deadline {
            Some(d) => tx.send_deadline(Msg::Flush(done_tx), d).is_ok(),
            None => tx.send(Msg::Flush(done_tx)).is_ok(),
        };
        asked
            && match deadline {
                Some(d) => done_rx.recv_deadline(d).is_ok(),
                None => done_rx.recv().is_ok(),
            }
    }

    fn send(&self, record: Record) {
        // Full (a slow disk) or disconnected (the writer stopped on a write error): either way the record is lost.
        if let Some(tx) = &self.tx
            && tx.try_send(Msg::Record(record)).is_err()
        {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }
}

impl Drop for PerfSink {
    fn drop(&mut self) {
        self.tx = None;
        if let Some(writer) = self.writer.take() {
            let _ = writer.join();
        }
    }
}

/// The writer thread. A write error (a full disk) ends it: the queue disconnects, so every later record counts as
/// dropped, and a flush reports false.
fn write_loop(rx: Receiver<Msg>, mut out: BufWriter<File>) {
    let mut line = Vec::with_capacity(96);
    while let Ok(msg) = rx.recv() {
        match msg {
            Msg::Record(record) => {
                line.clear();
                encode_line(&record, &mut line);
                if out.write_all(&line).is_err() {
                    return;
                }
            }
            Msg::Flush(done) => {
                if out.flush().is_err() {
                    // Disconnected before the flush hears of it (`done` goes unanswered), so a caller that saw
                    // the flush fail sees every later record counted as dropped.
                    drop(rx);
                    return;
                }
                let _ = done.send(());
            }
        }
    }
    let _ = out.flush();
}

/// How much of the visible viewport is drawn in the current epoch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ViewportState {
    /// The epoch `ViewportTracker::begin` started.
    pub epoch: u64,
    /// The page shown.
    pub page: u32,
    /// 0 nothing of the page yet, 1 something of the page drawn, 2 every visible tile at the target level and the
    /// visible ink handed to the scene graph.
    pub level: u8,
}

/// Tracks the tiles and ink the canvas backend hands over against the epoch's visible set.
#[derive(Debug, Default)]
pub struct ViewportTracker {
    epoch: u64,
    page: u32,
    visible: Vec<(u32, i8, u16, u16)>,
    delivered: Vec<bool>,
    remaining: usize,
    ink_pending: bool,
    any: bool,
    /// An epoch has begun: before the first, nothing is drawn (an inert canvas never begins one).
    begun: bool,
}

impl ViewportTracker {
    /// A tracker that has seen nothing.
    pub fn new() -> ViewportTracker {
        ViewportTracker::default()
    }

    /// A new epoch: `visible` are the visible tiles `(page, level, tx, ty)` at the target level; `ink_pending` is
    /// whether visible-page ink is still being tessellated. A new page forgets that anything was drawn.
    pub fn begin(
        &mut self,
        epoch: u64,
        page: u32,
        visible: &[(u32, i8, u16, u16)],
        ink_pending: bool,
    ) {
        if page != self.page {
            self.any = false;
        }
        self.epoch = epoch;
        self.page = page;
        self.visible.clear();
        self.visible.extend_from_slice(visible);
        self.visible.sort_unstable();
        self.visible.dedup();
        self.delivered.clear();
        self.delivered.resize(self.visible.len(), false);
        self.remaining = self.visible.len();
        self.ink_pending = ink_pending;
        self.begun = true;
    }

    /// A tile was handed to the scene graph.
    pub fn tile_delivered(&mut self, page: u32, level: i8, tx: u16, ty: u16) {
        if page == self.page {
            self.any = true;
        }
        if let Ok(i) = self.visible.binary_search(&(page, level, tx, ty))
            && let Some(done) = self.delivered.get_mut(i)
            && !*done
        {
            *done = true;
            self.remaining -= 1;
        }
    }

    /// An ink mesh of `page` was handed to the scene graph.
    pub fn ink_delivered(&mut self, page: u32) {
        if page == self.page {
            self.any = true;
        }
    }

    /// No visible-page ink is outstanding any more.
    pub fn ink_settled(&mut self) {
        self.ink_pending = false;
    }

    /// The current state.
    pub fn state(&self) -> ViewportState {
        let level = if !self.begun {
            0
        } else if self.remaining == 0 && !self.ink_pending {
            2
        } else if self.any {
            1
        } else {
            0
        };
        ViewportState {
            epoch: self.epoch,
            page: self.page,
            level,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::time::Duration;

    use super::*;

    /// A marks file in a directory of its own, removed with the `TempDir` even when the test fails.
    fn temp_file() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("marks.jsonl");
        (dir, path)
    }

    /// The records queued so far, in order (a detached sink's queue).
    fn queued(rx: &Receiver<Msg>) -> Vec<Record> {
        rx.try_iter()
            .filter_map(|m| match m {
                Msg::Record(r) => Some(r),
                Msg::Flush(_) => None,
            })
            .collect()
    }

    /// The counts of the `dropped` records in `records`.
    fn dropped_counts(records: &[Record]) -> Vec<u64> {
        records
            .iter()
            .filter_map(|r| match r {
                Record::Dropped { count, .. } => Some(*count),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_dead_writer_counts_every_record_it_loses_as_dropped() {
        let (sink, queue) = PerfSink::detached(16);
        drop(queue);
        sink.mark(Mark::Step, 1);
        sink.frame(0, 1, 2, 3);
        assert_eq!(sink.dropped(), 2);
        assert!(!sink.flush(Duration::from_millis(50)));
    }

    #[test]
    fn a_write_error_stops_the_writer_fails_the_flush_and_counts_what_follows() {
        // /dev/full takes the open and fails every write with ENOSPC: a full disk.
        let sink = PerfSink::open(Path::new("/dev/full"), 64).unwrap();
        sink.mark(Mark::Main, 0);
        assert!(
            !sink.flush(Duration::from_secs(5)),
            "the buffered line could not be written"
        );
        sink.mark(Mark::Quit, 0);
        assert_eq!(sink.dropped(), 1, "the writer is gone");
    }

    #[test]
    fn each_dropped_line_counts_the_records_dropped_since_the_previous_one() {
        let (sink, queue) = PerfSink::detached(4);
        for i in 0..6 {
            sink.mark(Mark::Step, i); // 4 queued, 2 dropped
        }
        assert_eq!(queued(&queue).len(), 4);
        // Nobody answers the flush, so it fails after queueing its `dropped` line.
        assert!(!sink.flush(Duration::from_millis(20)));
        assert_eq!(dropped_counts(&queued(&queue)), vec![2]);
        for i in 0..6 {
            sink.mark(Mark::Step, i); // 2 more
        }
        sink.count_dropped(3); // and 3 that a caller's own queue dropped
        let _ = queued(&queue);
        assert!(!sink.flush(Duration::from_millis(20)));
        assert_eq!(
            dropped_counts(&queued(&queue)),
            vec![5],
            "only what was dropped since the last line"
        );
        assert_eq!(sink.dropped(), 7, "the counter itself is the total");
        assert!(!sink.flush(Duration::from_millis(20)));
        assert_eq!(
            dropped_counts(&queued(&queue)),
            Vec::<u64>::new(),
            "nothing new"
        );
    }

    #[test]
    fn a_dropped_line_that_cannot_be_queued_is_written_by_the_next_flush() {
        let (sink, queue) = PerfSink::detached(1);
        sink.mark(Mark::Step, 0);
        sink.mark(Mark::Step, 1); // dropped: the queue holds one record
        assert!(!sink.flush(Duration::from_millis(20)), "the queue is full");
        assert_eq!(queued(&queue).len(), 1, "no dropped line got in");
        assert!(!sink.flush(Duration::from_millis(20)));
        assert_eq!(dropped_counts(&queued(&queue)), vec![1]);
    }

    #[test]
    fn flush_waits_at_most_its_timeout_in_total() {
        // A writer that takes one record late (at 0.9 × the timeout), then never reads again:
        // each stage of the flush has to wait for it. With one deadline the whole flush ends at
        // the timeout; with a timeout per stage it took about 1.9 × the timeout. The bound leaves
        // half a timeout for a loaded host (review round 2).
        let timeout = Duration::from_millis(1000);
        let (sink, queue) = PerfSink::detached(1);
        sink.mark(Mark::Step, 0);
        sink.mark(Mark::Step, 1); // dropped, so the flush first queues a `dropped` line
        let (stop_tx, stop_rx) = bounded::<()>(1);
        let reader = std::thread::spawn(move || {
            std::thread::sleep(timeout * 9 / 10);
            let _ = queue.recv();
            let _ = stop_rx.recv();
            drop(queue);
        });
        let start = Instant::now();
        assert!(!sink.flush(timeout));
        let took = start.elapsed();
        stop_tx.send(()).unwrap();
        reader.join().unwrap();
        assert!(took >= timeout, "{took:?}");
        assert!(took < timeout * 15 / 10, "{took:?}");
    }

    #[test]
    fn mark_codes_round_trip_and_names_are_unique() {
        for (i, mark) in MARKS.iter().enumerate() {
            assert_eq!(*mark as usize, i);
            assert_eq!(Mark::from_code(u8::try_from(i).unwrap()), Some(*mark));
        }
        assert_eq!(Mark::from_code(13), None);
        let names: HashSet<&str> = MARKS.iter().map(|m| m.name()).collect();
        assert_eq!(names.len(), MARK_COUNT);
        assert_eq!(Mark::FirstFrame.name(), "first_frame");
        assert_eq!(Mark::ViewportSharp.name(), "viewport_sharp");
    }

    #[test]
    fn lines_are_compact_json_objects() {
        let mut out = Vec::new();
        encode_line(
            &Record::Mark {
                t_ns: 5,
                mark: Mark::FirstFrame,
                arg: -2,
            },
            &mut out,
        );
        encode_line(
            &Record::Frame {
                t_ns: 9,
                window: 1,
                sync_ns: 2,
                gui_ns: 3,
                render_ns: 4,
            },
            &mut out,
        );
        encode_line(&Record::Dropped { t_ns: 10, count: 7 }, &mut out);
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "{\"t\":5,\"m\":\"first_frame\",\"a\":-2}\n{\"t\":9,\"f\":1,\"sync\":2,\"gui\":3,\"render\":4}\n{\"t\":10,\"dropped\":7}\n"
        );
    }

    #[test]
    fn a_sink_writes_every_record_in_order_and_flushes() {
        let (_dir, path) = temp_file();
        let sink = PerfSink::open(&path, 64).unwrap();
        sink.mark(Mark::Main, 0);
        sink.frame(0, 1, 2, 3);
        sink.mark(Mark::Step, 4);
        assert!(sink.flush(Duration::from_secs(5)));
        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 3, "{text}");
        assert!(lines[0].ends_with("\"m\":\"main\",\"a\":0}"));
        assert!(lines[1].contains("\"f\":0,\"sync\":1,\"gui\":2,\"render\":3"));
        assert!(lines[2].ends_with("\"m\":\"step\",\"a\":4}"));
        let times: Vec<u64> = lines
            .iter()
            .map(|l| {
                l.trim_start_matches("{\"t\":")
                    .split(',')
                    .next()
                    .unwrap()
                    .parse()
                    .unwrap()
            })
            .collect();
        assert!(times.windows(2).all(|w| w[0] <= w[1]), "{times:?}");
    }

    #[test]
    fn last_reports_the_latest_mark_of_each_kind() {
        let (sink, _queue) = PerfSink::detached(16);
        assert_eq!(sink.last(Mark::Viewport), None);
        sink.mark(Mark::Viewport, 250);
        sink.mark(Mark::Viewport, 4000);
        let (t, arg) = sink.last(Mark::Viewport).unwrap();
        assert_eq!(arg, 4000);
        assert!(t <= sink.now_ns());
        assert_eq!(sink.last(Mark::Quit), None);
    }

    #[test]
    fn a_full_queue_drops_and_counts_instead_of_blocking() {
        let (sink, _queue) = PerfSink::detached(2);
        for i in 0..5 {
            sink.mark(Mark::Step, i);
        }
        assert_eq!(sink.dropped(), 3);
        assert_eq!(
            sink.last(Mark::Step).map(|(_, a)| a),
            Some(4),
            "the last-mark table never drops"
        );
    }

    #[test]
    fn dropping_the_sink_writes_what_is_queued() {
        let (_dir, path) = temp_file();
        let sink = PerfSink::open(&path, 1024).unwrap();
        for i in 0..100 {
            sink.mark(Mark::Step, i);
        }
        drop(sink);
        assert_eq!(std::fs::read_to_string(&path).unwrap().lines().count(), 100);
    }

    #[test]
    fn open_fails_cleanly_on_a_path_that_cannot_be_created() {
        assert!(PerfSink::open(Path::new("/proc/pl-perf-cannot-exist/marks.jsonl"), 4).is_err());
    }

    #[test]
    fn a_new_tracker_has_drawn_nothing() {
        let t = ViewportTracker::new();
        assert_eq!(
            t.state(),
            ViewportState {
                epoch: 0,
                page: 0,
                level: 0
            }
        );
    }

    #[test]
    fn the_viewport_is_sharp_once_every_visible_tile_and_the_ink_arrived() {
        let mut t = ViewportTracker::new();
        t.begin(3, 10, &[(10, 2, 0, 0), (10, 2, 1, 0), (10, 2, 0, 1)], true);
        assert_eq!(t.state().level, 0);
        t.tile_delivered(10, 0, 0, 0); // a low-level tile of the page: something is drawn
        assert_eq!(
            t.state(),
            ViewportState {
                epoch: 3,
                page: 10,
                level: 1
            }
        );
        t.tile_delivered(10, 2, 0, 0);
        t.tile_delivered(10, 2, 0, 0); // a duplicate counts once
        t.tile_delivered(10, 2, 1, 0);
        t.tile_delivered(10, 2, 0, 1);
        assert_eq!(t.state().level, 1, "ink still pending");
        t.ink_settled();
        assert_eq!(t.state().level, 2);
    }

    #[test]
    fn a_new_epoch_on_the_same_page_keeps_something_drawn_and_a_new_page_does_not() {
        let mut t = ViewportTracker::new();
        t.begin(1, 4, &[(4, 0, 0, 0)], false);
        t.tile_delivered(4, 0, 0, 0);
        assert_eq!(t.state().level, 2);
        t.begin(2, 4, &[(4, 1, 0, 0), (4, 1, 1, 0)], false); // zoom: new target level, same page
        assert_eq!(
            t.state(),
            ViewportState {
                epoch: 2,
                page: 4,
                level: 1
            }
        );
        t.begin(3, 5, &[(5, 0, 0, 0)], false); // page turn
        assert_eq!(t.state().level, 0);
        t.ink_delivered(5);
        assert_eq!(t.state().level, 1);
    }

    #[test]
    fn a_blank_page_with_no_tiles_and_no_ink_is_sharp_at_once() {
        let mut t = ViewportTracker::new();
        t.begin(7, 2, &[], false);
        assert_eq!(t.state().level, 2);
    }

    #[test]
    fn tiles_of_other_pages_do_not_count() {
        let mut t = ViewportTracker::new();
        t.begin(1, 9, &[(9, 0, 0, 0)], false);
        t.tile_delivered(8, 0, 0, 0);
        assert_eq!(t.state().level, 0);
    }
}
