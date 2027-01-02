// SPDX-License-Identifier: AGPL-3.0-or-later
//! The spec §14 measurement rules made exact (Task F2d's measurement table): what each row reads from a run's marks
//! and `result.json`, the statistics, the budgets, and [`evaluate`], which turns a run directory's runs into one
//! [`Outcome`] per row.
//!
//! Every pairing reads only steps that succeeded: a gesture that ran out of time still marks `gesture_end` from its
//! deadline (index CA109), and a failed step's marks measure nothing.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::perf_report::marks::{FrameLine, MarkLine, Run, StepWindow, steps};

/// A `wait_sharp` step's detail when the view was already sharp after a fling (index CA109): no settle to measure.
const SHARP_BEFORE: &str = "sharp before the step";

/// The refresh rate assumed when a run reports none (`screen.refresh_mhz` 0 or absent), in mHz.
const DEFAULT_REFRESH_MHZ: f64 = 60_000.0;

// The canvas's settle points, in ms after a gesture's `gesture_end`. P8 is "sharp tiles after a gesture settles"
// (spec §14), so each gesture's P8 runs from its settle point (controller rulings CA111(2): wheel and fling in fix
// round 1, pinch in the last touch). `the_settle_constants_match_the_canvas_timers_and_the_driver_names` reads the C++
// below, so a change there fails a test instead of drifting.

/// CanvasInput's wheel-end timer, `kWheelEndMs` (`app/src/canvasinput.cpp`): the wheel gesture ends this long after its
/// last event.
const WHEEL_END_MS: f64 = 100.0;

/// PageCanvas's settle timer, `kSettleMs` (`app/src/pagecanvas.h`, `logic::canvas::SETTLE_MS`): when the last gesture
/// source ends, `PageCanvas::endGesture` starts it, and the settled view's tiles are planned when it fires.
const SETTLE_MS: f64 = 100.0;

/// A wheel gesture (every fling, a Ctrl+wheel zoom) settles after the wheel-end timer and then the settle timer: the
/// scenario driver's own `kFlingSettleNs` (`app/src/scenario/scenariorunner.h`).
pub const WHEEL_SETTLE_MS: f64 = WHEEL_END_MS + SETTLE_MS;

/// A pinch ends at once (`EndNativeGesture` ends the pinch source), so it settles after the settle timer alone.
pub const PINCH_SETTLE_MS: f64 = SETTLE_MS;

/// P7b's condition (index CA104), recorded in its note.
const P7B_RULE: &str = "P7b is read only from a threaded one-window run";

/// Nanoseconds to milliseconds.
fn ms(ns: f64) -> f64 {
    ns / 1e6
}

/// `t` − `origin` in ms (negative when `t` is earlier).
fn since(t: u64, origin: u64) -> f64 {
    ms(t as f64 - origin as f64)
}

fn sorted(values: &[f64]) -> Vec<f64> {
    let mut v = values.to_vec();
    v.sort_by(f64::total_cmp);
    v
}

/// The median; `None` for no values.
pub fn median(values: &[f64]) -> Option<f64> {
    let v = sorted(values);
    let n = v.len();
    match n {
        0 => None,
        _ if n % 2 == 1 => Some(v[n / 2]),
        _ => Some((v[n / 2 - 1] + v[n / 2]) / 2.0),
    }
}

/// The nearest-rank percentile: `sorted[ceil(p / 100 * n) - 1]`; `None` for no values.
pub fn percentile(values: &[f64], p: f64) -> Option<f64> {
    let v = sorted(values);
    let last = v.len().checked_sub(1)?;
    // p × n first: exact for whole numbers, so p = 99 of 100 values is rank 99, never 99.000…01 rounded up to 100.
    let rank = (p * v.len() as f64 / 100.0).ceil();
    // A rank below 1 (p = 0, or NaN) is the smallest value: the cast saturates at 0.
    Some(v[(rank as usize).saturating_sub(1).min(last)])
}

/// What [`start_ms`] returns: (first frame, last thumbnails) in ms from `main`.
type Starts = (Option<f64>, Option<f64>);

/// P1/P2: (`first_frame` − `main`, last `thumbs_drawn` − `main`) in ms.
pub fn start_ms(run: &Run) -> (Option<f64>, Option<f64>) {
    let marks = &run.marks;
    // The sink's clock starts at perf_init, so `main` is about 0 when it is missing.
    let main = marks.first_after("main", 0).map_or(0, |m| m.t);
    let first = marks
        .first_after("first_frame", 0)
        .map(|m| since(m.t, main));
    let thumbs = marks.named("thumbs_drawn").last().map(|m| since(m.t, main));
    (first, thumbs)
}

/// The steps of `run` that succeeded and measure `measure`.
fn measured_steps(run: &Run, measure: &str) -> Vec<StepWindow> {
    steps(&run.result)
        .into_iter()
        .filter(|s| s.ok && s.measure == measure)
        .collect()
}

/// The marks named `name` inside `step`'s window, both ends included.
fn inside<'a>(
    run: &'a Run,
    name: &'a str,
    step: &StepWindow,
) -> impl Iterator<Item = &'a MarkLine> + 'a {
    let (begin, end) = (step.t_begin, step.t_end);
    run.marks
        .named(name)
        .filter(move |m| m.t >= begin && m.t <= end)
}

/// The first mark named `name` for page `page` at or after `t`.
fn first_of_page<'a>(run: &'a Run, name: &str, page: i64, t: u64) -> Option<&'a MarkLine> {
    run.marks
        .marks
        .iter()
        .find(|m| m.name == name && m.arg == page && m.t >= t)
}

/// P3/P4: per `open` step measuring `measure`, its `open_requested` to the first `viewport_sharp` after it, in ms.
pub fn open_ms(run: &Run, measure: &str) -> Vec<f64> {
    measured_steps(run, measure)
        .iter()
        .filter(|s| s.op == "open")
        .filter_map(|s| {
            let open = run
                .marks
                .named("open_requested")
                .find(|m| m.t >= s.t_begin && m.t < s.t_end)?;
            let sharp = run.marks.first_after("viewport_sharp", open.t)?;
            Some(since(sharp.t, open.t))
        })
        .collect()
}

/// Whether one prefetched turn showed its page in the next frame without a dropped frame (rule 5).
fn turn_passes(run: &Run, turn: &MarkLine, period_ns: f64) -> bool {
    let frames = &run.marks.frames;
    let Some(next) = frames.iter().find(|f| f.window != 0 && f.t > turn.t) else {
        return false;
    };
    if (next.t - turn.t) as f64 > 2.0 * period_ns {
        return false;
    }
    let shown = run.marks.marks.iter().any(|m| {
        (m.name == "viewport_any" || m.name == "viewport_sharp")
            && m.arg == turn.arg
            && m.t >= turn.t
            && m.t as f64 <= next.t as f64 + 0.5e6
    });
    let Some(sharp) = first_of_page(run, "viewport_sharp", turn.arg, turn.t) else {
        return false;
    };
    let window: Vec<u64> = frames
        .iter()
        .filter(|f| f.window == next.window && f.t >= turn.t && f.t <= sharp.t)
        .map(|f| f.t)
        .collect();
    shown
        && window
            .windows(2)
            .all(|w| (w[1] - w[0]) as f64 <= 1.5 * period_ns)
}

/// P5: (turns, turns that passed) over the `P5` steps, with `period_ns` the display's refresh period.
pub fn page_turns(run: &Run, period_ns: f64) -> (usize, usize) {
    let (mut turns, mut passed) = (0, 0);
    for step in measured_steps(run, "P5") {
        for turn in inside(run, "page_turn", &step) {
            turns += 1;
            if turn_passes(run, turn, period_ns) {
                passed += 1;
            }
        }
    }
    (turns, passed)
}

/// P6: per `P6` step, its `page_turn` to the target page's first `viewport_any` and first `viewport_sharp`, in ms.
pub fn jumps_ms(run: &Run) -> (Vec<f64>, Vec<f64>) {
    let (mut any, mut sharp) = (Vec::new(), Vec::new());
    for step in measured_steps(run, "P6") {
        let Some(turn) = inside(run, "page_turn", &step).next() else {
            continue;
        };
        if let Some(m) = first_of_page(run, "viewport_any", turn.arg, turn.t) {
            any.push(since(m.t, turn.t));
        }
        if let Some(m) = first_of_page(run, "viewport_sharp", turn.arg, turn.t) {
            sharp.push(since(m.t, turn.t));
        }
    }
    (any, sharp)
}

/// The gesture of a `P7` step: its first `gesture_begin` and the first `gesture_end` after it, both inside the step.
fn gesture(run: &Run, step: &StepWindow) -> Option<(u64, u64)> {
    let begin = inside(run, "gesture_begin", step).next()?;
    let end = inside(run, "gesture_end", step).find(|m| m.t >= begin.t)?;
    Some((begin.t, end.t))
}

/// P7: over the `P7` steps' gestures, the frame intervals per document window and every document frame's sync time,
/// and the GUI times of the gestures during which only one window drew, in ms.
pub fn gesture_frames(run: &Run) -> (Vec<f64>, Vec<f64>, Vec<f64>) {
    let (mut intervals, mut gui, mut sync) = (Vec::new(), Vec::new(), Vec::new());
    for step in measured_steps(run, "P7") {
        let Some((begin, end)) = gesture(run, &step) else {
            continue;
        };
        let during: Vec<&FrameLine> = run
            .marks
            .frames
            .iter()
            .filter(|f| f.t >= begin && f.t <= end)
            .collect();
        // `gui` holds only while one window draws (index CA104): another window's swap, the library window's
        // included, leaves this gesture without P7b values.
        let one_window = during.windows(2).all(|w| w[0].window == w[1].window);
        let mut last: BTreeMap<u32, u64> = BTreeMap::new();
        for f in during.into_iter().filter(|f| f.window != 0) {
            if let Some(previous) = last.insert(f.window, f.t) {
                intervals.push(ms((f.t - previous) as f64));
            }
            if one_window {
                gui.push(ms(f.gui as f64));
            }
            sync.push(ms(f.sync as f64));
        }
    }
    (intervals, gui, sync)
}

/// Over the `P7` steps' gestures: (gestures during which only one window drew, gestures), for P7b's note.
fn one_window_gestures(run: &Run) -> (usize, usize) {
    let (mut qualified, mut total) = (0, 0);
    for step in measured_steps(run, "P7") {
        let Some((begin, end)) = gesture(run, &step) else {
            continue;
        };
        total += 1;
        let during: Vec<u32> = run
            .marks
            .frames
            .iter()
            .filter(|f| f.t >= begin && f.t <= end)
            .map(|f| f.window)
            .collect();
        if during.windows(2).all(|w| w[0] == w[1]) {
            qualified += 1;
        }
    }
    (qualified, total)
}

/// Whether a gesture step drove the canvas's wheel path: every fling, and a zoom whose detail names the Ctrl+wheel
/// fallback (the driver's detail is `events <n>, <input>`, index CA109).
fn wheel_gesture(step: &StepWindow) -> bool {
    step.op == "fling" || step.detail.ends_with(", wheel") || step.detail.ends_with(", ctrl-wheel")
}

/// P8: per `P7` gesture, from its settle point (`gesture_end` plus WHEEL_SETTLE_MS for a wheel gesture, plus
/// PINCH_SETTLE_MS for a pinch) to the first `viewport_sharp` after `gesture_end` and before the next `gesture_begin`, in
/// ms; 0 when that sharp frame came before the settle point.
pub fn settle_ms(run: &Run) -> Vec<f64> {
    let all = steps(&run.result);
    let mut out = Vec::new();
    for step in all.iter().filter(|s| s.ok && s.measure == "P7") {
        let already_sharp = all
            .iter()
            .any(|s| s.index == step.index + 1 && s.op == "wait_sharp" && s.detail == SHARP_BEFORE);
        if already_sharp {
            continue;
        }
        let Some((_, end)) = gesture(run, step) else {
            continue;
        };
        let next_begin = run
            .marks
            .named("gesture_begin")
            .find(|m| m.t > end)
            .map_or(u64::MAX, |m| m.t);
        if let Some(sharp) = run
            .marks
            .named("viewport_sharp")
            .find(|m| m.t > end)
            .filter(|m| m.t < next_begin)
        {
            let settle = if wheel_gesture(step) {
                WHEEL_SETTLE_MS
            } else {
                PINCH_SETTLE_MS
            };
            out.push((since(sharp.t, end) - settle).max(0.0));
        }
    }
    out
}

/// The `proc` sample of `result.json` labelled `label`.
pub fn sample<'a>(run: &'a Run, label: &str) -> Option<&'a Value> {
    run.result
        .get("proc")?
        .as_array()?
        .iter()
        .find(|s| s.get("label").and_then(Value::as_str) == Some(label))
}

/// A sample's non-negative integer field; `None` when it is absent or -1 (could not be read).
fn field(sample: &Value, key: &str) -> Option<u64> {
    sample.get(key).and_then(Value::as_u64)
}

/// CPU use between two samples, in % of one core.
pub fn cpu_percent(begin: &Value, end: &Value) -> Option<f64> {
    let ticks = |s: &Value| field(s, "utime")?.checked_add(field(s, "stime")?);
    let used = ticks(end)?.checked_sub(ticks(begin)?)?;
    let clk_tck = field(end, "clk_tck").filter(|&c| c > 0)?;
    let elapsed = field(end, "t")?
        .checked_sub(field(begin, "t")?)
        .filter(|&d| d > 0)?;
    Some(used as f64 / clk_tck as f64 / (elapsed as f64 / 1e9) * 100.0)
}

/// Voluntary context switches per thread name, threads of one name summed.
fn switches_by_name(sample: &Value) -> BTreeMap<String, u64> {
    let mut sums = BTreeMap::new();
    let threads = sample.get("threads").and_then(Value::as_array);
    for thread in threads.into_iter().flatten() {
        let (Some(name), Some(voluntary)) = (
            thread.get("name").and_then(Value::as_str),
            field(thread, "voluntary"),
        ) else {
            continue;
        };
        let sum: &mut u64 = sums.entry(name.to_owned()).or_default();
        *sum = sum.saturating_add(voluntary);
    }
    sums
}

/// A sample's thread entries, each with its id, name and voluntary context switches; `None` when one entry lacks a
/// readable id (`tid`, written by F2c's `procsample` since the controller's per-thread ruling on P22c) or its name.
fn threads_by_tid(sample: &Value) -> Option<BTreeMap<u64, (String, Option<u64>)>> {
    let mut threads = BTreeMap::new();
    for thread in sample.get("threads").and_then(Value::as_array)? {
        let tid = field(thread, "tid").filter(|&tid| tid > 0)?;
        let name = thread.get("name").and_then(Value::as_str)?.to_owned();
        threads.insert(tid, (name, field(thread, "voluntary")));
    }
    Some(threads)
}

/// Whether every thread entry of both samples carries its thread id, so wakeups can be counted per thread.
pub fn samples_have_tids(begin: &Value, end: &Value) -> bool {
    threads_by_tid(begin).is_some() && threads_by_tid(end).is_some()
}

/// The thread with the most voluntary context switches between two samples, and that count.
///
/// With thread ids in both samples (the controller's ruling: no single thread may wake more than 30 times in a
/// window), per thread, named `<name> (tid <id>)`: a thread that started after `begin`, or whose id came back under
/// another name, counts from 0, and a thread that exited drops out. Without them (results written before the
/// ruling), per name, threads of one name summed (brief rule 9), named by the name alone.
pub fn worst_wakeups(begin: &Value, end: &Value) -> Option<(u64, String)> {
    let mut worst: Option<(u64, String)> = None;
    let mut keep = |woke: u64, name: String| {
        if worst.as_ref().is_none_or(|(most, _)| woke > *most) {
            worst = Some((woke, name));
        }
    };
    if let (Some(before), Some(after)) = (threads_by_tid(begin), threads_by_tid(end)) {
        // By thread id, so a tie goes to the oldest thread.
        for (tid, (name, voluntary)) in after {
            let Some(voluntary) = voluntary else {
                continue;
            };
            let from = match before.get(&tid) {
                Some((was, Some(v))) if *was == name => *v,
                _ => 0,
            };
            keep(
                voluntary.saturating_sub(from),
                format!("{name} (tid {tid})"),
            );
        }
    } else {
        let before = switches_by_name(begin);
        // By name, so a tie goes to the first name; a thread that started after `begin` counts from 0.
        for (name, after) in switches_by_name(end) {
            keep(
                after.saturating_sub(before.get(&name).copied().unwrap_or(0)),
                name,
            );
        }
    }
    worst
}

/// The §8.3 heap budget in MiB for a scene graph on `device_type`.
pub fn heap_budget_mib(device_type: &str) -> f64 {
    // MuPDF store 192 + CPU tiles 64 + ink meshes 64 + thumbnails 32; a CPU device keeps GPU textures (192) in heap.
    let caches = 192.0 + 64.0 + 64.0 + 32.0;
    if device_type == "cpu" {
        caches + 192.0
    } else {
        caches
    }
}

/// The largest `mem_heap_B` of heaptrack's massif output, in MiB.
pub fn massif_peak_mib(text: &str) -> Option<f64> {
    text.lines()
        .filter_map(|line| {
            line.trim()
                .strip_prefix("mem_heap_B=")?
                .trim()
                .parse::<u64>()
                .ok()
        })
        .max()
        .map(|bytes| bytes as f64 / 1_048_576.0)
}

/// The P7a budget for a display refreshing at `refresh_mhz` (mHz): 8.3 ms at 100 Hz or more, else 16.7 ms.
pub fn frame_budget_ms(refresh_mhz: f64) -> f64 {
    if refresh_mhz >= 100_000.0 { 8.3 } else { 16.7 }
}

/// Which rows a run asserts: every row on a reference-class machine, P21b and P22c in CI, none on the build host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssertMode {
    /// Every row (a reference-class machine).
    Reference,
    /// P21b and P22c only (deterministic enough on shared runners).
    Ci,
    /// Nothing (build-host numbers are informational).
    None,
}

/// One row of the measurement table, measured.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Outcome {
    /// The §14 id (`P1a`, …).
    pub id: &'static str,
    /// What it measures.
    pub metric: &'static str,
    /// `ms`, `fraction`, `MiB`, `%` or `wakeups`.
    pub unit: &'static str,
    /// The budget, in `unit` (P5: the fraction of turns that must pass).
    pub budget: f64,
    /// The measured value; absent when the scenario did not run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub measured: Option<f64>,
    /// How `measured` was formed (`median of 5`, `p99 of 812 frames`, `every turn`, `sample`, `worst thread: …`).
    pub statistic: String,
    /// The number of values behind `measured`.
    pub samples: usize,
    /// Whether this run's class asserts the row.
    pub asserted: bool,
    /// Whether `measured` is within `budget`; absent for a row without data that is not asserted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pass: Option<bool>,
    /// Why data is missing or was left out.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub note: String,
}

/// All runs of one run directory, by scenario name ("cold", "warm", "interact", "idle", "mem", "mem-heaptrack").
#[derive(Debug, Default)]
pub struct RunSet {
    /// The runs of each scenario, in run order.
    pub runs: BTreeMap<String, Vec<Run>>,
    /// heaptrack's massif output of the `mem-heaptrack` run.
    pub massif: Option<String>,
    /// Per `cold` run, in the same order: whether page-cache eviction held before it.
    pub cold_evicted: Vec<bool>,
    /// Per scenario, the runs left out because they failed or are invalid (`<scenario>/<n>: <why>`).
    pub left_out: BTreeMap<String, Vec<String>>,
    /// The Qt Quick render loop the runs asked for (`run.toml`'s `render_loop`; empty when unknown).
    pub render_loop: String,
}

/// What one row measured, before rounding and judging.
struct Measured {
    value: Option<f64>,
    statistic: String,
    samples: usize,
    /// Each run's value, runs left out by rule, the row's definition: joined into its note.
    notes: Vec<String>,
    /// Replaces `value <= budget` (P5: every turn passed).
    pass: Option<bool>,
}

impl Measured {
    fn median(values: &[f64]) -> Measured {
        Measured {
            value: median(values),
            statistic: format!("median of {}", values.len()),
            samples: values.len(),
            notes: Vec::new(),
            pass: None,
        }
    }

    fn p99(values: &[f64]) -> Measured {
        Measured {
            value: percentile(values, 99.0),
            statistic: format!("p99 of {} frames", values.len()),
            samples: values.len(),
            notes: Vec::new(),
            pass: None,
        }
    }

    fn sample(value: Option<f64>) -> Measured {
        Measured {
            value,
            statistic: "sample".to_owned(),
            samples: usize::from(value.is_some()),
            notes: Vec::new(),
            pass: None,
        }
    }

    /// Adds a note (an empty one is skipped).
    fn note(mut self, note: String) -> Measured {
        if !note.is_empty() {
            self.notes.push(note);
        }
        self
    }
}

/// One row of the measurement table.
struct Row {
    id: &'static str,
    metric: &'static str,
    unit: &'static str,
    budget: f64,
    /// The scenario whose runs it reads.
    source: &'static str,
}

/// Rounds to `places` decimals.
fn round_to(value: f64, places: i32) -> f64 {
    let scale = 10_f64.powi(places);
    (value * scale).round() / scale
}

/// The row's outcome: `measured` rounded for its unit (ms to the µs, MiB to 0.01, fractions and % to 0.0001, counts
/// whole) and judged as rounded, so the file never shows a value that passes as a failure. A run of its scenario that
/// was left out (failed or invalid, `left_out`) fails the row when it is asserted, whatever the other runs measured.
fn judge(row: Row, m: Measured, asserted: bool, left_out: &[String]) -> Outcome {
    let places = match row.unit {
        "ms" => 3,
        "MiB" => 2,
        "%" | "fraction" => 4,
        _ => 0,
    };
    let measured = m
        .value
        .filter(|v| v.is_finite())
        .map(|v| round_to(v, places));
    let pass = if asserted && !left_out.is_empty() {
        Some(false)
    } else {
        match measured {
            Some(v) => Some(m.pass.unwrap_or(v <= row.budget)),
            None => asserted.then_some(false),
        }
    };
    let mut notes = Vec::new();
    if measured.is_none() {
        notes.push("no data".to_owned());
    }
    notes.extend(m.notes);
    if !left_out.is_empty() {
        notes.push(format!("left out: {}", left_out.join(", ")));
    }
    Outcome {
        id: row.id,
        metric: row.metric,
        unit: row.unit,
        budget: row.budget,
        measured,
        statistic: m.statistic,
        samples: m.samples,
        asserted,
        pass,
        note: notes.join("; "),
    }
}

/// A run's display refresh rate in mHz, 60 Hz when it reports none.
fn refresh_mhz(run: &Run) -> f64 {
    run.result
        .pointer("/screen/refresh_mhz")
        .and_then(Value::as_f64)
        .filter(|r| *r > 0.0)
        .unwrap_or(DEFAULT_REFRESH_MHZ)
}

/// P8's definition, recorded in its note (built from the settle constants, so it cannot disagree with the measurement).
fn p8_definition() -> String {
    format!(
        "measured from the settle point: gesture_end + {WHEEL_SETTLE_MS} ms for a wheel gesture (a fling, a Ctrl+wheel \
         zoom), + {PINCH_SETTLE_MS} ms for a pinch, 0 when the view was sharp before it"
    )
}

/// "Each run logged" (the brief's P1/P2 statistic): every run's value in ms, a run P1 leaves out marked.
fn each_run(values: &[(&str, Option<f64>, bool)]) -> String {
    if values.is_empty() {
        return String::new();
    }
    let listed: Vec<String> = values
        .iter()
        .map(|(name, value, kept)| {
            let value = value.map_or_else(|| "no value".to_owned(), |v| round_to(v, 3).to_string());
            let mark = if *kept { "" } else { " (left out)" };
            format!("{name} {value}{mark}")
        })
        .collect();
    format!("each run (ms): {}", listed.join(", "))
}

/// One [`Outcome`] per row of the measurement table, in its order.
pub fn evaluate(set: &RunSet, mode: AssertMode) -> Vec<Outcome> {
    let runs = |name: &str| set.runs.get(name).map_or(&[][..], Vec::as_slice);
    let (cold, warm, interact, idle, mem) = (
        runs("cold"),
        runs("warm"),
        runs("interact"),
        runs("idle"),
        runs("mem"),
    );
    let row = |id, metric, unit, budget, source| Row {
        id,
        metric,
        unit,
        budget,
        source,
    };
    let mut rows: Vec<(Row, Measured)> = Vec::with_capacity(18);

    // P1 reads only the cold runs whose page-cache eviction held; every cold run is logged.
    let evicted = set.cold_evicted.iter().chain(std::iter::repeat(&false));
    let cold_starts: Vec<(&str, Starts, bool)> = cold
        .iter()
        .zip(evicted)
        .map(|(r, held)| (r.name.as_str(), start_ms(r), *held))
        .collect();
    let kept = cold_starts.iter().filter(|(_, _, held)| *held).count();
    let eviction = match cold.len() - kept {
        0 => String::new(),
        1 => "1 cold run left out: its page-cache eviction did not hold".to_owned(),
        n => format!("{n} cold runs left out: their page-cache eviction did not hold"),
    };
    // `thumbs`: P1b's value (last thumbs_drawn), else P1a's (first_frame).
    let pick = |s: &Starts, thumbs: bool| if thumbs { s.1 } else { s.0 };
    let held = |thumbs: bool| -> Vec<f64> {
        cold_starts
            .iter()
            .filter(|(_, _, held)| *held)
            .filter_map(|(_, s, _)| pick(s, thumbs))
            .collect()
    };
    let logged = |thumbs: bool| {
        let values: Vec<_> = cold_starts
            .iter()
            .map(|(name, s, held)| (*name, pick(s, thumbs), *held))
            .collect();
        each_run(&values)
    };
    rows.push((
        row("P1a", "Cold start to first frame", "ms", 1000.0, "cold"),
        Measured::median(&held(false))
            .note(logged(false))
            .note(eviction.clone()),
    ));
    rows.push((
        row(
            "P1b",
            "Cold start until every visible thumbnail is drawn",
            "ms",
            1500.0,
            "cold",
        ),
        Measured::median(&held(true))
            .note(logged(true))
            .note(eviction),
    ));
    let warm_starts: Vec<(&str, Option<f64>, bool)> = warm
        .iter()
        .map(|r| (r.name.as_str(), start_ms(r).0, true))
        .collect();
    let p2: Vec<f64> = warm_starts.iter().filter_map(|(_, v, _)| *v).collect();
    rows.push((
        row("P2", "Warm start to first frame", "ms", 600.0, "warm"),
        Measured::median(&p2).note(each_run(&warm_starts)),
    ));

    let opens =
        |measure: &str| -> Vec<f64> { interact.iter().flat_map(|r| open_ms(r, measure)).collect() };
    rows.push((
        row(
            "P3",
            "Open notebook (dense page) to fully drawn first page",
            "ms",
            150.0,
            "interact",
        ),
        Measured::median(&opens("P3")),
    ));
    rows.push((
        row(
            "P4",
            "Open PDF (500 pages, cached) to first sharp page",
            "ms",
            200.0,
            "interact",
        ),
        Measured::median(&opens("P4")),
    ));

    let (turns, passed) = interact.iter().fold((0, 0), |(t, p), r| {
        let (rt, rp) = page_turns(r, 1e12 / refresh_mhz(r));
        (t + rt, p + rp)
    });
    rows.push((
        row("P5", "Page turn, prefetched", "fraction", 1.0, "interact"),
        Measured {
            value: (turns > 0).then(|| passed as f64 / turns as f64),
            statistic: "every turn".to_owned(),
            samples: turns,
            notes: Vec::new(),
            pass: Some(passed == turns),
        },
    ));

    let (mut any, mut sharp) = (Vec::new(), Vec::new());
    let (mut intervals, mut gui, mut sync) = (Vec::new(), Vec::new(), Vec::new());
    let mut settle = Vec::new();
    let (mut qualified, mut gestures) = (0, 0);
    for r in interact {
        let (a, s) = jumps_ms(r);
        any.extend(a);
        sharp.extend(s);
        let (i, g, y) = gesture_frames(r);
        intervals.extend(i);
        gui.extend(g);
        sync.extend(y);
        settle.extend(settle_ms(r));
        let (q, g) = one_window_gestures(r);
        qualified += q;
        gestures += g;
    }
    rows.push((
        row(
            "P6a",
            "Page turn, not prefetched, to low-res",
            "ms",
            100.0,
            "interact",
        ),
        Measured::median(&any),
    ));
    rows.push((
        row(
            "P6b",
            "Page turn, not prefetched, to sharp",
            "ms",
            200.0,
            "interact",
        ),
        Measured::median(&sharp),
    ));
    let frame_budget = frame_budget_ms(interact.first().map_or(0.0, refresh_mhz));
    rows.push((
        row(
            "P7a",
            "Pan and zoom frame time",
            "ms",
            frame_budget,
            "interact",
        ),
        Measured::p99(&intervals),
    ));
    // Index CA104: `gui` reads about 0 on any other render loop, so P7b needs the threaded one.
    let p7b = if set.render_loop == "threaded" {
        Measured::p99(&gui).note(format!(
            "{P7B_RULE} ({qualified} of {gestures} gestures qualified)"
        ))
    } else {
        let render_loop = if set.render_loop.is_empty() {
            "unknown"
        } else {
            set.render_loop.as_str()
        };
        Measured::p99(&[]).note(format!(
            "{P7B_RULE}, and this run's render loop is {render_loop}"
        ))
    };
    rows.push((
        row("P7b", "GUI-thread work per frame", "ms", 4.0, "interact"),
        p7b,
    ));
    rows.push((
        row("P7c", "Render-thread sync", "ms", 2.0, "interact"),
        Measured::p99(&sync),
    ));
    rows.push((
        row(
            "P8",
            "Sharp tiles after a gesture settles",
            "ms",
            150.0,
            "interact",
        ),
        Measured::median(&settle).note(p8_definition()),
    ));

    let kib = |runs: &[Run], label: &str, key: &str| {
        runs.iter()
            .find_map(|r| field(sample(r, label)?, key))
            .map(|k| k as f64 / 1024.0)
    };
    rows.push((
        row("P20", "Idle memory", "MiB", 180.0, "idle"),
        Measured::sample(kib(idle, "p20", "rss_kib")),
    ));
    rows.push((
        row("P21a", "Peak memory", "MiB", 750.0, "mem"),
        Measured::sample(kib(mem, "p21_peak", "hwm_kib")),
    ));
    let device = runs("mem-heaptrack")
        .iter()
        .chain(mem)
        .find_map(|r| {
            r.result
                .pointer("/rhi/device_type")
                .and_then(Value::as_str)
                .filter(|d| !d.is_empty())
        })
        .unwrap_or_default();
    rows.push((
        row(
            "P21b",
            "Peak heap",
            "MiB",
            round_to(1.1 * heap_budget_mib(device), 1),
            "mem-heaptrack",
        ),
        Measured::sample(set.massif.as_deref().and_then(massif_peak_mib)),
    ));

    let window = |begin: &str, end: &str| {
        idle.iter()
            .find_map(|r| Some((sample(r, begin)?, sample(r, end)?)))
    };
    let visible = window("idle_visible_begin", "idle_visible_end");
    let minimised = window("idle_min_begin", "idle_min_end");
    rows.push((
        row("P22a", "Idle CPU, visible window", "%", 0.3, "idle"),
        Measured::sample(visible.and_then(|(b, e)| cpu_percent(b, e))),
    ));
    rows.push((
        row("P22b", "Idle CPU, minimised", "%", 0.05, "idle"),
        Measured::sample(minimised.and_then(|(b, e)| cpu_percent(b, e))),
    ));
    // Per thread when the samples carry thread ids (the controller's ruling); results written before it are summed per
    // name, as brief rule 9 had it, and say so.
    let summed = [visible, minimised]
        .into_iter()
        .flatten()
        .any(|(b, e)| !samples_have_tids(b, e));
    let worst = [visible, minimised]
        .into_iter()
        .flatten()
        .filter_map(|(b, e)| worst_wakeups(b, e));
    let (mut most, mut windows): (Option<(u64, String)>, usize) = (None, 0);
    for (woke, name) in worst {
        windows += 1;
        if most.as_ref().is_none_or(|(m, _)| woke > *m) {
            most = Some((woke, name));
        }
    }
    rows.push((
        row("P22c", "Timer wakeups", "wakeups", 30.0, "idle"),
        Measured {
            value: most.as_ref().map(|(woke, _)| *woke as f64),
            statistic: most
                .as_ref()
                .map_or("worst thread".to_owned(), |(_, name)| {
                    format!("worst thread: {name}")
                }),
            samples: windows,
            notes: if summed && windows > 0 {
                vec!["summed per thread name: the samples carry no thread ids".to_owned()]
            } else {
                Vec::new()
            },
            pass: None,
        },
    ));

    let asserted = |id: &str| match mode {
        AssertMode::Reference => true,
        AssertMode::Ci => matches!(id, "P21b" | "P22c"),
        AssertMode::None => false,
    };
    rows.into_iter()
        .map(|(row, m)| {
            let asserted = asserted(row.id);
            let left_out = set.left_out.get(row.source).map_or(&[][..], Vec::as_slice);
            judge(row, m, asserted, left_out)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::perf_report::marks::{Run, parse};
    use serde_json::json;

    const MS: u64 = 1_000_000;

    fn run(marks: &str, result: serde_json::Value) -> Run {
        named_run("run/1", marks, result)
    }

    fn named_run(name: &str, marks: &str, result: serde_json::Value) -> Run {
        Run {
            name: name.to_owned(),
            marks: parse(marks).unwrap(),
            result,
        }
    }

    fn step(index: u64, op: &str, measure: &str, b: u64, e: u64) -> serde_json::Value {
        json!({"index": index, "op": op, "measure": measure, "ok": true, "t_begin": b, "t_end": e, "detail": ""})
    }

    /// A gesture step as the driver records it: `events <n>, <input>` (wheel, pinch or ctrl-wheel; index CA109).
    fn gesture_step(index: u64, op: &str, input: &str, b: u64, e: u64) -> serde_json::Value {
        let mut s = step(index, op, "P7", b, e);
        s["detail"] = json!(format!("events 30, {input}"));
        s
    }

    fn failed(index: u64, op: &str, measure: &str, b: u64, e: u64) -> serde_json::Value {
        json!({"index": index, "op": op, "measure": measure, "ok": false, "t_begin": b, "t_end": e, "detail": ""})
    }

    fn mark(t_ms: u64, name: &str, arg: i64) -> String {
        format!("{{\"t\":{},\"m\":\"{name}\",\"a\":{arg}}}\n", t_ms * MS)
    }

    fn frame(t_ms: u64, window: u32) -> String {
        format!(
            "{{\"t\":{},\"f\":{window},\"sync\":1,\"gui\":1,\"render\":1}}\n",
            t_ms * MS
        )
    }

    #[test]
    fn median_and_nearest_rank_percentile() {
        assert_eq!(median(&[]), None);
        assert_eq!(median(&[3.0, 1.0, 2.0]), Some(2.0));
        assert_eq!(median(&[4.0, 1.0, 2.0, 3.0]), Some(2.5));
        let v: Vec<f64> = (1..=100).map(f64::from).collect();
        assert_eq!(percentile(&v, 99.0), Some(99.0));
        assert_eq!(percentile(&v, 100.0), Some(100.0));
        assert_eq!(percentile(&[5.0], 99.0), Some(5.0));
    }

    #[test]
    fn start_times_run_from_main() {
        let r = run(
            &format!(
                "{{\"t\":0,\"m\":\"main\",\"a\":0}}\n{{\"t\":{},\"m\":\"first_frame\",\"a\":0}}\n{{\"t\":{},\"m\":\"thumbs_drawn\",\"a\":3}}\n{{\"t\":{},\"m\":\"thumbs_drawn\",\"a\":9}}\n",
                800 * MS,
                900 * MS,
                1300 * MS
            ),
            json!({}),
        );
        assert_eq!(start_ms(&r), (Some(800.0), Some(1300.0)));
    }

    #[test]
    fn open_runs_from_open_requested_to_the_first_sharp_mark_in_the_step() {
        let marks = format!(
            "{{\"t\":{},\"m\":\"open_requested\",\"a\":4}}\n{{\"t\":{},\"m\":\"viewport_any\",\"a\":0}}\n{{\"t\":{},\"m\":\"viewport_sharp\",\"a\":0}}\n{{\"t\":{},\"m\":\"viewport_sharp\",\"a\":0}}\n",
            10 * MS,
            60 * MS,
            130 * MS,
            400 * MS
        );
        let r = run(
            &marks,
            json!({"steps": [step(1, "open", "P3", 9 * MS, 20 * MS), step(2, "wait_sharp", "P3", 20 * MS, 131 * MS)]}),
        );
        assert_eq!(open_ms(&r, "P3"), vec![120.0]);
        assert!(open_ms(&r, "P4").is_empty());
    }

    #[test]
    fn a_prefetched_turn_passes_only_if_the_next_frame_shows_it_without_drops() {
        let p = 16_666_667.0;
        // Turn 1 at 100 ms: frame at 110 ms carries viewport_sharp for page 6: pass.
        // Turn 2 at 800 ms: first frame at 850 ms (3 periods later): fail.
        let marks = format!(
            "{{\"t\":{},\"m\":\"page_turn\",\"a\":6}}\n{{\"t\":{},\"m\":\"viewport_sharp\",\"a\":6}}\n{{\"t\":{},\"f\":1,\"sync\":1,\"gui\":1,\"render\":1}}\n\
             {{\"t\":{},\"m\":\"page_turn\",\"a\":7}}\n{{\"t\":{},\"m\":\"viewport_sharp\",\"a\":7}}\n{{\"t\":{},\"f\":1,\"sync\":1,\"gui\":1,\"render\":1}}\n",
            100 * MS,
            110 * MS,
            110 * MS,
            800 * MS,
            850 * MS,
            850 * MS
        );
        let r = run(
            &marks,
            json!({"steps": [step(3, "page_turns", "P5", 90 * MS, 900 * MS)]}),
        );
        assert_eq!(page_turns(&r, p), (2, 1));
    }

    /// Rule 5's other clauses: a frame interval above 1.5 periods before the target is sharp fails the turn; the
    /// library window's frames are not document frames; a mark of the target page from before the turn shows
    /// nothing of it.
    #[test]
    fn a_turn_fails_on_a_dropped_frame_and_counts_only_document_frames_and_its_own_marks() {
        let p = 16_666_667.0;
        let mut m = String::new();
        // Turn 1: shown at once (viewport_any), but 40 ms (2.4 periods) pass before the sharp frame: fail.
        m += &mark(100, "page_turn", 6);
        m += &mark(110, "viewport_any", 6);
        m += &frame(110, 1);
        m += &mark(150, "viewport_sharp", 6);
        m += &frame(150, 1);
        // Turn 2: a library-window frame comes first and is no document frame; then shown and sharp: pass.
        m += &mark(300, "page_turn", 7);
        m += &frame(305, 0);
        m += &mark(310, "viewport_any", 7);
        m += &frame(310, 1);
        m += &frame(326, 1);
        m += &mark(342, "viewport_sharp", 7);
        m += &frame(342, 1);
        // Turn 3: page 8 was last shown before the turn; this turn shows it only a frame late: fail.
        m += &mark(450, "viewport_any", 8);
        m += &mark(500, "page_turn", 8);
        m += &frame(510, 1);
        m += &mark(526, "viewport_any", 8);
        m += &mark(526, "viewport_sharp", 8);
        m += &frame(526, 1);
        let r = run(
            &m,
            json!({"steps": [step(3, "page_turns", "P5", 90 * MS, 600 * MS)]}),
        );
        assert_eq!(page_turns(&r, p), (3, 1));
    }

    #[test]
    fn jumps_run_from_the_turn_to_the_target_pages_first_any_and_sharp_marks() {
        let mut m = String::new();
        // A P5 turn is no jump.
        m += &mark(900, "page_turn", 3);
        m += &mark(905, "viewport_any", 3);
        m += &mark(1000, "page_turn", 50);
        m += &mark(1010, "viewport_any", 49);
        m += &mark(1060, "viewport_any", 50);
        m += &mark(1180, "viewport_sharp", 50);
        m += &mark(1300, "page_turn", 100);
        m += &mark(1390, "viewport_any", 100);
        m += &mark(1490, "viewport_sharp", 100);
        let r = run(
            &m,
            json!({"steps": [
                step(6, "page_turns", "P5", 890 * MS, 990 * MS),
                step(7, "jump", "P6", 995 * MS, 1200 * MS),
                step(8, "jump", "P6", 1290 * MS, 1500 * MS),
            ]}),
        );
        assert_eq!(jumps_ms(&r), (vec![60.0, 90.0], vec![180.0, 190.0]));
    }

    #[test]
    fn gesture_frames_are_the_intervals_between_begin_and_end() {
        let mut m = format!("{{\"t\":{},\"m\":\"gesture_begin\",\"a\":0}}\n", 0);
        for (i, t) in [10_u64, 26, 43, 60, 90].iter().enumerate() {
            m.push_str(&format!(
                "{{\"t\":{},\"f\":1,\"sync\":{},\"gui\":{},\"render\":1}}\n",
                t * MS,
                (i as u64 + 1) * MS,
                3 * MS
            ));
        }
        m.push_str(&format!(
            "{{\"t\":{},\"m\":\"gesture_end\",\"a\":0}}\n{{\"t\":{},\"f\":1,\"sync\":1,\"gui\":1,\"render\":1}}\n",
            91 * MS,
            200 * MS
        ));
        let r = run(&m, json!({"steps": [step(4, "fling", "P7", 0, 92 * MS)]}));
        let (intervals, gui, sync) = gesture_frames(&r);
        assert_eq!(intervals, vec![16.0, 17.0, 17.0, 30.0]);
        assert_eq!(gui.len(), 5);
        assert_eq!(sync, vec![1.0, 2.0, 3.0, 4.0, 5.0]);
    }

    /// Index CA109: a gesture that ran out of time marks `gesture_end` from its deadline and its step fails; neither
    /// P7 nor P8 reads it.
    #[test]
    fn a_failed_gesture_step_measures_nothing() {
        let mut m = mark(0, "gesture_begin", 0);
        m += &frame(10, 1);
        m += &frame(26, 1);
        m += &mark(91, "gesture_end", 0);
        m += &mark(120, "viewport_sharp", 0);
        let r = run(&m, json!({"steps": [failed(4, "fling", "P7", 0, 92 * MS)]}));
        assert_eq!(gesture_frames(&r), (vec![], vec![], vec![]));
        assert!(settle_ms(&r).is_empty());
    }

    /// The F2c and G93 hand-offs (index CA109): P8 pairs a gesture's end with the first sharp frame before the next
    /// gesture begins, and a gesture whose `wait_sharp` found the view already sharp has no P8 value. (These are
    /// pinches, so each value runs from `gesture_end` + PINCH_SETTLE_MS.)
    #[test]
    fn settle_pairs_a_gesture_end_with_the_next_sharp_frame_before_the_next_gesture() {
        let mut m = String::new();
        m += &mark(10, "gesture_begin", 0);
        m += &mark(1500, "gesture_end", 0);
        m += &mark(1620, "viewport_sharp", 0);
        m += &mark(1910, "gesture_begin", 0);
        m += &mark(3400, "gesture_end", 0);
        m += &mark(3450, "viewport_sharp", 0);
        m += &mark(4610, "gesture_begin", 0);
        m += &mark(6100, "gesture_end", 0);
        m += &mark(6600, "gesture_begin", 0);
        m += &mark(6700, "viewport_sharp", 0);
        m += &mark(6900, "gesture_end", 0);
        let mut sharp_before = step(7, "wait_sharp", "P8", 3500 * MS, 4600 * MS);
        sharp_before["detail"] = json!("sharp before the step");
        let r = run(
            &m,
            json!({"steps": [
                gesture_step(4, "zoom", "pinch", 0, 1600 * MS),
                step(5, "wait_sharp", "P8", 1600 * MS, 1900 * MS),
                gesture_step(6, "zoom", "pinch", 1900 * MS, 3500 * MS),
                sharp_before,
                gesture_step(8, "zoom", "pinch", 4600 * MS, 6200 * MS),
                step(9, "wait_sharp", "P8", 6200 * MS, 6500 * MS),
                step(10, "zoom", "", 6590 * MS, 7000 * MS),
            ]}),
        );
        assert_eq!(settle_ms(&r), vec![20.0]);
    }

    /// Controller rulings (CA111(2), extended to pinches in the last touch): every gesture is measured from its
    /// settle point, `gesture_end` + WHEEL_SETTLE_MS for a wheel gesture (every fling, a zoom that fell back to
    /// Ctrl+wheel) and + PINCH_SETTLE_MS for a pinch; a sharp frame before the settle point counts 0.
    #[test]
    fn each_gesture_is_measured_from_its_settle_point() {
        let mut m = String::new();
        m += &mark(10, "gesture_begin", 0);
        m += &mark(1000, "gesture_end", 0);
        m += &mark(1350, "viewport_sharp", 0);
        m += &mark(2010, "gesture_begin", 0);
        m += &mark(3000, "gesture_end", 0);
        m += &mark(3120, "viewport_sharp", 0);
        m += &mark(4010, "gesture_begin", 0);
        m += &mark(5000, "gesture_end", 0);
        m += &mark(5100, "viewport_sharp", 0);
        m += &mark(6010, "gesture_begin", 0);
        m += &mark(7000, "gesture_end", 0);
        m += &mark(7060, "viewport_sharp", 0);
        let r = run(
            &m,
            json!({"steps": [
                gesture_step(1, "fling", "wheel", 0, 1100 * MS),
                gesture_step(3, "zoom", "pinch", 2000 * MS, 3100 * MS),
                gesture_step(5, "zoom", "ctrl-wheel", 4000 * MS, 5050 * MS),
                gesture_step(7, "zoom", "pinch", 6000 * MS, 7050 * MS),
            ]}),
        );
        assert_eq!((WHEEL_SETTLE_MS, PINCH_SETTLE_MS), (200.0, 100.0));
        assert_eq!(settle_ms(&r), vec![150.0, 20.0, 0.0, 0.0]);
    }

    /// The settle constants against the C++ they stand for, read from the sources so a change fails here instead of
    /// drifting:
    ///   - the timers: CanvasInput's wheel-end `kWheelEndMs`, PageCanvas's settle `kSettleMs`, the driver's fling
    ///     settle `kFlingSettleNs`;
    ///   - the wheel path: the wheel-end timer ends the wheel source;
    ///   - the pinch path: `EndNativeGesture` ends the pinch source, the last source ending calls
    ///     `PageCanvas::endGesture`, which starts the settle timer;
    ///   - what `wheel_gesture` reads (the last-touch review, R-M3): the driver's input names and its
    ///     `events <n>, <input>` step detail.
    #[test]
    fn the_settle_constants_match_the_canvas_timers_and_the_driver_names() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let read = |file: &str| std::fs::read_to_string(root.join(file)).unwrap();
        let constant = |file: &str, name: &str| -> f64 {
            let text = read(file);
            let at = text
                .find(&format!("{name} = "))
                .unwrap_or_else(|| panic!("{name} in {file}"));
            let digits: String = text[at + name.len() + 3..]
                .chars()
                .take_while(|c| c.is_ascii_digit() || *c == '\'')
                .filter(char::is_ascii_digit)
                .collect();
            digits.parse().unwrap()
        };
        // The text after `from`, up to the first `until` (a function body, a switch case).
        let section = |file: &str, from: &str, until: &str| -> String {
            let text = read(file);
            let at = text
                .find(from)
                .unwrap_or_else(|| panic!("{from} in {file}"));
            let rest = &text[at + from.len()..];
            rest[..rest.find(until).unwrap_or(rest.len())].to_owned()
        };
        let wheel_end = constant("app/src/canvasinput.cpp", "kWheelEndMs");
        let settle = constant("app/src/pagecanvas.h", "kSettleMs");
        let driver = constant("app/src/scenario/scenariorunner.h", "kFlingSettleNs") / 1e6;
        assert_eq!(WHEEL_SETTLE_MS, wheel_end + settle);
        assert_eq!(WHEEL_SETTLE_MS, driver);
        assert_eq!(PINCH_SETTLE_MS, settle);

        let input = read("app/src/canvasinput.cpp");
        assert!(input.contains("m_wheelEnd.setInterval(kWheelEndMs);"));
        assert!(input.contains("[this] { end(kWheelSource); }"));
        let end_native = section(
            "app/src/canvasinput.cpp",
            "case Qt::EndNativeGesture:",
            "case ",
        );
        assert!(end_native.contains("end(kPinchSource);"), "{end_native}");
        let end = section(
            "app/src/canvasinput.cpp",
            "void CanvasInput::end(Source source)",
            "\n}\n",
        );
        assert!(end.contains("m_canvas->endGesture();"), "{end}");
        let canvas = read("app/src/pagecanvas.cpp");
        assert!(canvas.contains("m_settle.setInterval(kSettleMs);"));
        let end_gesture = section(
            "app/src/pagecanvas.cpp",
            "void PageCanvas::endGesture()",
            "\n}\n",
        );
        assert!(end_gesture.contains("m_settle.start();"), "{end_gesture}");

        let synth = read("app/src/scenario/inputsynth.cpp");
        assert!(synth.contains(
            "kind == Kind::Fling ? QStringLiteral(\"wheel\") : QStringLiteral(\"pinch\")"
        ));
        assert!(synth.contains("m_input = QStringLiteral(\"ctrl-wheel\");"));
        let runner = read("app/src/scenario/scenariorunner.cpp");
        assert!(runner.contains(
            "succeed(QStringLiteral(\"events \") + n(events) + QStringLiteral(\", \") + input);"
        ));
    }

    /// Index CA104's hand-off: `gui` holds only with one window drawing, so a gesture during which another window
    /// (the library window included) swapped gives no P7b values; its intervals and sync times still count.
    #[test]
    fn gui_times_come_only_from_gestures_with_one_window_drawing() {
        let mut m = mark(0, "gesture_begin", 0);
        m += &frame(10, 1);
        m += &frame(15, 0);
        m += &frame(26, 1);
        m += &mark(30, "gesture_end", 0);
        m += &mark(100, "gesture_begin", 0);
        m += &frame(110, 1);
        m += &frame(126, 1);
        m += &mark(130, "gesture_end", 0);
        let r = run(
            &m,
            json!({"steps": [
                gesture_step(1, "fling", "wheel", 0, 40 * MS),
                gesture_step(2, "fling", "wheel", 90 * MS, 140 * MS),
            ]}),
        );
        let (intervals, gui, sync) = gesture_frames(&r);
        assert_eq!(intervals, vec![16.0, 16.0]);
        assert_eq!(gui.len(), 2, "only the second gesture's two frames");
        assert_eq!(sync.len(), 4);
    }

    #[test]
    fn idle_cpu_and_wakeups_come_from_the_two_samples() {
        let b = json!({"t": 0, "utime": 100, "stime": 50, "clk_tck": 100, "threads": [{"name": "paperline", "voluntary": 10, "involuntary": 1}, {"name": "pl-perf", "voluntary": 5, "involuntary": 0}]});
        let e = json!({"t": 300_000_000_000_u64, "utime": 106, "stime": 52, "clk_tck": 100, "threads": [{"name": "paperline", "voluntary": 25, "involuntary": 3}, {"name": "pl-perf", "voluntary": 47, "involuntary": 0}]});
        let cpu = cpu_percent(&b, &e).unwrap();
        assert!((cpu - 8.0 / 100.0 / 300.0 * 100.0).abs() < 1e-9, "{cpu}");
        assert_eq!(worst_wakeups(&b, &e), Some((42, "pl-perf".to_owned())));
    }

    /// Rule 9's edges, for samples without thread ids (results written before the controller's per-thread ruling):
    /// threads of one name are summed, a thread that started after the first sample counts from 0, and an unreadable
    /// value (-1) or no elapsed time gives no figure.
    #[test]
    fn wakeups_sum_a_names_threads_and_unreadable_samples_give_nothing() {
        let b = json!({"t": 0, "utime": 1, "stime": 1, "clk_tck": 100, "threads": [{"name": "paperline", "voluntary": 3, "involuntary": 0}, {"name": "tokio-rt", "voluntary": 2, "involuntary": 0}]});
        let e = json!({"t": 1_000_000_000_u64, "utime": 1, "stime": 1, "clk_tck": 100, "threads": [
            {"name": "paperline", "voluntary": 20, "involuntary": 0},
            {"name": "tokio-rt", "voluntary": 12, "involuntary": 0},
            {"name": "tokio-rt", "voluntary": 9, "involuntary": 0},
        ]});
        assert_eq!(worst_wakeups(&b, &e), Some((19, "tokio-rt".to_owned())));
        let mut unreadable = e.clone();
        unreadable["utime"] = json!(-1);
        assert_eq!(cpu_percent(&b, &unreadable), None);
        assert_eq!(cpu_percent(&b, &b), None);
        assert_eq!(cpu_percent(&b, &e), Some(0.0));
    }

    #[test]
    fn the_heap_budget_counts_gpu_textures_only_on_a_cpu_device() {
        assert_eq!(heap_budget_mib("integrated"), 352.0);
        assert_eq!(heap_budget_mib("cpu"), 544.0);
        let massif = "desc: heaptrack\nsnapshot=0\nmem_heap_B=1048576\nsnapshot=1\nmem_heap_B=314572800\nsnapshot=2\nmem_heap_B=2097152\n";
        assert_eq!(massif_peak_mib(massif), Some(300.0));
        assert_eq!(massif_peak_mib("nothing"), None);
    }

    #[test]
    fn the_frame_budget_follows_the_refresh_rate() {
        assert_eq!(frame_budget_ms(60_000.0), 16.7);
        assert_eq!(frame_budget_ms(120_000.0), 8.3);
        assert_eq!(frame_budget_ms(0.0), 16.7);
    }

    const IDS: [&str; 18] = [
        "P1a", "P1b", "P2", "P3", "P4", "P5", "P6a", "P6b", "P7a", "P7b", "P7c", "P8", "P20",
        "P21a", "P21b", "P22a", "P22b", "P22c",
    ];

    #[test]
    fn evaluate_lists_every_row_in_table_order_with_its_budget_and_unit() {
        let rows = evaluate(&RunSet::default(), AssertMode::None);
        assert_eq!(rows.iter().map(|o| o.id).collect::<Vec<_>>(), IDS);
        assert_eq!(
            rows.iter().map(|o| o.budget).collect::<Vec<_>>(),
            [
                1000.0, 1500.0, 600.0, 150.0, 200.0, 1.0, 100.0, 200.0, 16.7, 4.0, 2.0, 150.0,
                180.0, 750.0, 387.2, 0.3, 0.05, 30.0
            ]
        );
        assert_eq!(
            rows.iter().map(|o| o.unit).collect::<Vec<_>>(),
            [
                "ms", "ms", "ms", "ms", "ms", "fraction", "ms", "ms", "ms", "ms", "ms", "ms",
                "MiB", "MiB", "MiB", "%", "%", "wakeups"
            ]
        );
        for o in &rows {
            let note = match o.id {
                "P7b" => {
                    "no data; P7b is read only from a threaded one-window run, and this run's render loop is unknown"
                }
                "P8" => {
                    "no data; measured from the settle point: gesture_end + 200 ms for a wheel gesture (a fling, a \
                     Ctrl+wheel zoom), + 100 ms for a pinch, 0 when the view was sharp before it"
                }
                _ => "no data",
            };
            assert_eq!(
                (o.measured, o.asserted, o.pass, o.note.as_str()),
                (None, false, None, note),
                "{}",
                o.id
            );
        }
    }

    /// A missing scenario must not pass silently: an asserted row without data fails. CI asserts P21b and P22c only.
    #[test]
    fn an_asserted_row_without_data_fails_and_ci_asserts_only_p21b_and_p22c() {
        let reference = evaluate(&RunSet::default(), AssertMode::Reference);
        assert_eq!(reference.len(), IDS.len());
        for o in reference {
            assert_eq!((o.asserted, o.pass), (true, Some(false)), "{}", o.id);
        }
        let ci = evaluate(&RunSet::default(), AssertMode::Ci);
        assert_eq!(
            ci.iter()
                .filter(|o| o.asserted)
                .map(|o| o.id)
                .collect::<Vec<_>>(),
            ["P21b", "P22c"]
        );
        for o in ci {
            let asserted = matches!(o.id, "P21b" | "P22c");
            assert_eq!(o.pass, asserted.then_some(false), "{}", o.id);
        }
    }

    fn proc_sample(
        label: &str,
        t_s: u64,
        ticks: (i64, i64),
        threads: &[(&str, i64)],
    ) -> serde_json::Value {
        let threads: Vec<_> = threads
            .iter()
            .map(|(name, v)| json!({"name": name, "voluntary": v, "involuntary": 0}))
            .collect();
        json!({"label": label, "t": t_s * 1_000_000_000, "rss_kib": 102_400, "hwm_kib": 614_400, "utime": ticks.0,
               "stime": ticks.1, "clk_tck": 100, "threads": threads})
    }

    fn full_set() -> RunSet {
        let start = |name: &str, first: u64, thumbs: u64| {
            named_run(
                name,
                &format!(
                    "{}{}{}",
                    mark(0, "main", 0),
                    mark(first, "first_frame", 0),
                    mark(thumbs, "thumbs_drawn", 4)
                ),
                json!({"steps": []}),
            )
        };
        let mut interact = String::new();
        interact += &mark(100, "page_turn", 1);
        interact += &mark(105, "viewport_sharp", 1);
        interact += &frame(105, 1);
        interact += &mark(200, "gesture_begin", 0);
        interact += &frame(204, 1);
        interact += &frame(212, 1);
        interact += &mark(213, "gesture_end", 0);
        let screen = json!({"refresh_mhz": 120_000, "dpr": 1.5});
        let interact = run(
            &interact,
            json!({"screen": screen, "rhi": {"api": "vulkan", "device_type": "integrated"}, "steps": [
                step(1, "page_turns", "P5", 90 * MS, 150 * MS),
                step(2, "fling", "P7", 190 * MS, 220 * MS),
            ]}),
        );
        let idle = run(
            "",
            json!({"steps": [], "proc": [
                proc_sample("p20", 60, (90, 40), &[]),
                proc_sample("idle_visible_begin", 60, (100, 50), &[("paperline", 10), ("pl-perf", 5)]),
                proc_sample("idle_visible_end", 360, (106, 52), &[("paperline", 25), ("pl-perf", 47)]),
                proc_sample("idle_min_begin", 365, (106, 52), &[("paperline", 25), ("pl-perf", 47)]),
                proc_sample("idle_min_end", 665, (106, 53), &[("paperline", 27), ("pl-perf", 50)]),
            ]}),
        );
        let mem = run(
            "",
            json!({"steps": [], "proc": [proc_sample("p21_peak", 90, (1, 1), &[])]}),
        );
        let heaptrack = run(
            "",
            json!({"steps": [], "rhi": {"api": "vulkan", "device_type": "cpu"}}),
        );
        let mut runs = BTreeMap::new();
        runs.insert(
            "cold".to_owned(),
            vec![start("cold/1", 800, 1300), start("cold/2", 900, 1400)],
        );
        runs.insert("warm".to_owned(), vec![start("warm/1", 500, 700)]);
        runs.insert("interact".to_owned(), vec![interact]);
        runs.insert("idle".to_owned(), vec![idle]);
        runs.insert("mem".to_owned(), vec![mem]);
        runs.insert("mem-heaptrack".to_owned(), vec![heaptrack]);
        RunSet {
            runs,
            massif: Some("snapshot=0\nmem_heap_B=314572800\n".to_owned()),
            cold_evicted: vec![true, false],
            render_loop: "threaded".to_owned(),
            ..RunSet::default()
        }
    }

    #[test]
    fn evaluate_measures_each_row_from_its_scenario() {
        let rows = evaluate(&full_set(), AssertMode::Reference);
        let row = |id: &str| rows.iter().find(|o| o.id == id).unwrap().clone();
        let p1a = row("P1a");
        assert_eq!(
            (p1a.measured, p1a.samples, p1a.statistic.as_str(), p1a.pass),
            (Some(800.0), 1, "median of 1", Some(true))
        );
        // "Each run logged" (the brief's table), the unevicted one marked.
        assert_eq!(
            p1a.note,
            "each run (ms): cold/1 800, cold/2 900 (left out); 1 cold run left out: its page-cache eviction did not hold"
        );
        assert_eq!(row("P1b").measured, Some(1300.0));
        assert_eq!(
            row("P1b").note,
            "each run (ms): cold/1 1300, cold/2 1400 (left out); 1 cold run left out: its page-cache eviction did not hold"
        );
        assert_eq!(row("P2").measured, Some(500.0));
        assert_eq!(row("P2").note, "each run (ms): warm/1 500");
        // The threaded loop and one window drawing: P7b is read (1 ns of GUI work rounds to 0 ms).
        let p7b = row("P7b");
        assert_eq!((p7b.measured, p7b.pass), (Some(0.0), Some(true)));
        assert_eq!(
            p7b.note,
            "P7b is read only from a threaded one-window run (1 of 1 gestures qualified)"
        );
        let p5 = row("P5");
        assert_eq!(
            (p5.measured, p5.samples, p5.statistic.as_str(), p5.pass),
            (Some(1.0), 1, "every turn", Some(true))
        );
        // 120 Hz: the P7a budget is 8.3 ms; the one 8 ms interval passes.
        let p7a = row("P7a");
        assert_eq!(
            (p7a.budget, p7a.measured, p7a.statistic.as_str(), p7a.pass),
            (8.3, Some(8.0), "p99 of 1 frames", Some(true))
        );
        assert_eq!(row("P20").measured, Some(100.0));
        assert_eq!(row("P21a").measured, Some(600.0));
        // The mem-heaptrack run drew on a CPU device: (352 + 192) MiB + 10 %.
        let p21b = row("P21b");
        assert_eq!(
            (p21b.budget, p21b.measured, p21b.pass),
            (598.4, Some(300.0), Some(true))
        );
        assert_eq!(row("P22a").measured, Some(0.0267));
        assert_eq!(row("P22b").measured, Some(0.0033));
        let p22c = row("P22c");
        assert_eq!(
            (p22c.measured, p22c.statistic.as_str(), p22c.pass),
            (Some(42.0), "worst thread: pl-perf", Some(false))
        );
        assert_eq!(row("P3").pass, Some(false), "no P3 step: asserted, no data");
    }

    /// Index CA104's hand-off: on any other render loop `gui` reads about 0, so P7b has no data and fails when asserted.
    #[test]
    fn p7b_needs_the_threaded_render_loop() {
        let set = RunSet {
            render_loop: "basic".to_owned(),
            ..full_set()
        };
        let rows = evaluate(&set, AssertMode::Reference);
        let p7b = rows.iter().find(|o| o.id == "P7b").unwrap();
        assert_eq!((p7b.measured, p7b.pass), (None, Some(false)));
        assert_eq!(
            p7b.note,
            "no data; P7b is read only from a threaded one-window run, and this run's render loop is basic"
        );
        let p7a = rows.iter().find(|o| o.id == "P7a").unwrap();
        assert_eq!(p7a.measured, Some(8.0), "frame intervals do not need it");
    }

    /// Fix round 1 (review I2): a run left out because it failed or is invalid gives its rows no samples, and every
    /// row of its scenario fails when asserted, even with data from the other runs; unasserted, the row is measured
    /// from the rest and says what was left out.
    #[test]
    fn a_row_whose_runs_were_left_out_fails_when_asserted() {
        let mut left_out = BTreeMap::new();
        left_out.insert("idle".to_owned(), vec!["idle/2: exit 3".to_owned()]);
        left_out.insert(
            "interact".to_owned(),
            vec![
                "interact/2: the marks file is incomplete".to_owned(),
                "interact/3: the scenario failed (ok: false)".to_owned(),
            ],
        );
        let set = RunSet {
            left_out,
            ..full_set()
        };
        let row = |rows: &[Outcome], id: &str| rows.iter().find(|o| o.id == id).unwrap().clone();
        let reference = evaluate(&set, AssertMode::Reference);
        let p20 = row(&reference, "P20");
        assert_eq!((p20.measured, p20.pass), (Some(100.0), Some(false)));
        assert_eq!(p20.note, "left out: idle/2: exit 3");
        let p5 = row(&reference, "P5");
        assert_eq!((p5.measured, p5.pass), (Some(1.0), Some(false)));
        assert_eq!(
            p5.note,
            "left out: interact/2: the marks file is incomplete, interact/3: the scenario failed (ok: false)"
        );
        assert_eq!(row(&reference, "P21a").pass, Some(true), "mem lost nothing");
        assert_eq!(
            row(&evaluate(&full_set(), AssertMode::Ci), "P21b").pass,
            Some(true)
        );
        let mut heaptrack_failed = set.left_out.clone();
        heaptrack_failed.insert(
            "mem-heaptrack".to_owned(),
            vec!["mem-heaptrack/1: exit 2".to_owned()],
        );
        let ci = evaluate(
            &RunSet {
                left_out: heaptrack_failed,
                ..full_set()
            },
            AssertMode::Ci,
        );
        let p21b = row(&ci, "P21b");
        assert_eq!((p21b.measured, p21b.pass), (Some(300.0), Some(false)));
        assert_eq!(p21b.note, "left out: mem-heaptrack/1: exit 2");
        assert_eq!(row(&ci, "P20").pass, Some(true), "not asserted in CI");
        let none = evaluate(&set, AssertMode::None);
        assert_eq!(row(&none, "P20").pass, Some(true));
    }

    /// The last-touch review (R-M4): P7b's note says how many gestures had one window drawing, so a reader sees how
    /// much the CA104 rule dropped.
    #[test]
    fn p7b_says_how_many_gestures_qualified() {
        let mut m = mark(0, "gesture_begin", 0);
        m += &frame(10, 1);
        m += &frame(15, 0);
        m += &frame(26, 1);
        m += &mark(30, "gesture_end", 0);
        m += &mark(100, "gesture_begin", 0);
        m += &frame(110, 1);
        m += &frame(126, 1);
        m += &mark(130, "gesture_end", 0);
        let interact = run(
            &m,
            json!({"steps": [
                gesture_step(1, "fling", "wheel", 0, 40 * MS),
                gesture_step(2, "fling", "wheel", 90 * MS, 140 * MS),
            ]}),
        );
        let mut runs = BTreeMap::new();
        runs.insert("interact".to_owned(), vec![interact]);
        let set = RunSet {
            runs,
            render_loop: "threaded".to_owned(),
            ..RunSet::default()
        };
        let rows = evaluate(&set, AssertMode::None);
        let p7b = rows.iter().find(|o| o.id == "P7b").unwrap();
        assert_eq!(
            (p7b.samples, p7b.note.as_str()),
            (
                2,
                "P7b is read only from a threaded one-window run (1 of 2 gestures qualified)"
            )
        );
    }

    fn thread(name: &str, tid: i64, voluntary: i64) -> serde_json::Value {
        json!({"name": name, "tid": tid, "voluntary": voluntary, "involuntary": 0})
    }

    /// The controller's ruling on P22c: no single thread may wake more than 30 times in a window, so with thread ids
    /// (F2c's `procsample` writes them) wakeups count per thread. Two `pl-tokio` workers that woke 10 and 26 times
    /// (36 summed, CI's third run) give 26, named with the thread's id; a thread that started after the first sample
    /// counts from 0, a thread id reused under another name is a new thread, and an exited thread drops out.
    #[test]
    fn wakeups_count_per_thread_id_when_the_samples_carry_them() {
        let b = json!({"t": 0, "threads": [thread("paperline", 100, 5), thread("pl-tokio", 101, 31), thread("pl-tokio", 102, 21), thread("gone", 103, 1)]});
        let e = json!({"t": 300_000_000_000_u64, "threads": [thread("paperline", 100, 9), thread("pl-tokio", 101, 41), thread("pl-tokio", 102, 47), thread("pl-new", 104, 12)]});
        assert!(samples_have_tids(&b, &e));
        assert_eq!(
            worst_wakeups(&b, &e),
            Some((26, "pl-tokio (tid 102)".to_owned()))
        );
        let reused = json!({"t": 1, "threads": [thread("other", 101, 30)]});
        assert_eq!(
            worst_wakeups(&b, &reused),
            Some((30, "other (tid 101)".to_owned()))
        );
        // One entry without its id: the samples cannot be matched per thread, so names are summed (and noted).
        let mut partial = e.clone();
        partial["threads"][0].as_object_mut().unwrap().remove("tid");
        assert!(!samples_have_tids(&b, &partial));
        assert_eq!(
            worst_wakeups(&b, &partial),
            Some((36, "pl-tokio".to_owned()))
        );
    }

    /// An idle run whose visible window goes from `begin` to `end`; the minimised window stays at `end` (no wakeups).
    fn idle_set(begin: &[(&str, i64, i64)], end: &[(&str, i64, i64)]) -> RunSet {
        let sample = |label: &str, t_s: u64, threads: &[(&str, i64, i64)]| {
            let threads: Vec<_> = threads
                .iter()
                .map(|(name, tid, v)| thread(name, *tid, *v))
                .collect();
            json!({"label": label, "t": t_s * 1_000_000_000, "rss_kib": 1, "hwm_kib": 1, "utime": 1, "stime": 1,
                   "clk_tck": 100, "threads": threads})
        };
        let idle = run(
            "",
            json!({"steps": [], "proc": [
                sample("idle_visible_begin", 60, begin),
                sample("idle_visible_end", 360, end),
                sample("idle_min_begin", 365, end),
                sample("idle_min_end", 665, end),
            ]}),
        );
        let mut runs = BTreeMap::new();
        runs.insert("idle".to_owned(), vec![idle]);
        RunSet {
            runs,
            ..RunSet::default()
        }
    }

    /// P22c as CI asserts it: two same-named threads whose wakeups only together exceed 30 pass; one thread over 30
    /// fails, named with its id; samples without thread ids fall back to the per-name sum, with a note.
    #[test]
    fn p22c_fails_only_when_one_thread_wakes_more_than_30_times() {
        let p22c = |set: &RunSet| {
            evaluate(set, AssertMode::Ci)
                .into_iter()
                .find(|o| o.id == "P22c")
                .unwrap()
        };
        let pair = idle_set(
            &[("pl-tokio", 101, 31), ("pl-tokio", 102, 21)],
            &[("pl-tokio", 101, 41), ("pl-tokio", 102, 47)],
        );
        let o = p22c(&pair);
        assert_eq!(
            (o.measured, o.statistic.as_str(), o.pass, o.note.as_str()),
            (
                Some(26.0),
                "worst thread: pl-tokio (tid 102)",
                Some(true),
                ""
            )
        );
        let one = idle_set(&[("pl-tokio", 101, 0)], &[("pl-tokio", 101, 31)]);
        let o = p22c(&one);
        assert_eq!(
            (o.measured, o.statistic.as_str(), o.pass),
            (Some(31.0), "worst thread: pl-tokio (tid 101)", Some(false))
        );
        // Without thread ids (results written before the ruling), the per-name sum, noted.
        let mut old = pair;
        for runs in old.runs.values_mut() {
            for r in runs {
                for s in r.result["proc"].as_array_mut().unwrap() {
                    for t in s["threads"].as_array_mut().unwrap() {
                        t.as_object_mut().unwrap().remove("tid");
                    }
                }
            }
        }
        let o = p22c(&old);
        assert_eq!(
            (o.measured, o.statistic.as_str(), o.pass, o.note.as_str()),
            (
                Some(36.0),
                "worst thread: pl-tokio",
                Some(false),
                "summed per thread name: the samples carry no thread ids"
            )
        );
    }
}
