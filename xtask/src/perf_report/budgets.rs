// SPDX-License-Identifier: AGPL-3.0-or-later
//! The spec §14 measurement rules made exact (Task F2d's measurement table): what each row reads from a run's marks
//! and `result.json`, the statistics, the budgets, and [`evaluate`], which turns a run directory's runs into one
//! [`Outcome`] per row.
//!
//! Every pairing reads only steps that succeeded: a gesture that ran out of time still marks `gesture_end` from its
//! deadline (index CA109), and a failed step's marks measure nothing.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::perf_report::marks::Run;

/// The median; `None` for no values.
pub fn median(values: &[f64]) -> Option<f64> {
    let _ = values;
    None
}

/// The nearest-rank percentile: `sorted[ceil(p / 100 * n) - 1]`; `None` for no values.
pub fn percentile(values: &[f64], p: f64) -> Option<f64> {
    let _ = (values, p);
    None
}

/// P1/P2: (`first_frame` − `main`, last `thumbs_drawn` − `main`) in ms.
pub fn start_ms(run: &Run) -> (Option<f64>, Option<f64>) {
    let _ = run;
    (None, None)
}

/// P3/P4: per `open` step measuring `measure`, its `open_requested` to the first `viewport_sharp` after it, in ms.
pub fn open_ms(run: &Run, measure: &str) -> Vec<f64> {
    let _ = (run, measure);
    Vec::new()
}

/// P5: (turns, turns that passed) over the `P5` steps, with `period_ns` the display's refresh period.
pub fn page_turns(run: &Run, period_ns: f64) -> (usize, usize) {
    let _ = (run, period_ns);
    (0, 0)
}

/// P6: per `P6` step, its `page_turn` to the target page's first `viewport_any` and first `viewport_sharp`, in ms.
pub fn jumps_ms(run: &Run) -> (Vec<f64>, Vec<f64>) {
    let _ = run;
    (Vec::new(), Vec::new())
}

/// P7: over the `P7` steps' gestures, the frame intervals per document window, and every frame's GUI and sync
/// times, in ms.
pub fn gesture_frames(run: &Run) -> (Vec<f64>, Vec<f64>, Vec<f64>) {
    let _ = run;
    (Vec::new(), Vec::new(), Vec::new())
}

/// P8: per `P7` gesture, its `gesture_end` to the first `viewport_sharp` after it and before the next
/// `gesture_begin`, in ms.
pub fn settle_ms(run: &Run) -> Vec<f64> {
    let _ = run;
    Vec::new()
}

/// The `proc` sample of `result.json` labelled `label`.
pub fn sample<'a>(run: &'a Run, label: &str) -> Option<&'a Value> {
    let _ = (run, label);
    None
}

/// CPU use between two samples, in % of one core.
pub fn cpu_percent(begin: &Value, end: &Value) -> Option<f64> {
    let _ = (begin, end);
    None
}

/// The thread name with the most voluntary context switches between two samples, and that count.
pub fn worst_wakeups(begin: &Value, end: &Value) -> Option<(u64, String)> {
    let _ = (begin, end);
    None
}

/// The §8.3 heap budget in MiB for a scene graph on `device_type`.
pub fn heap_budget_mib(device_type: &str) -> f64 {
    let _ = device_type;
    0.0
}

/// The largest `mem_heap_B` of heaptrack's massif output, in MiB.
pub fn massif_peak_mib(text: &str) -> Option<f64> {
    let _ = text;
    None
}

/// The P7a budget for a display refreshing at `refresh_mhz` (mHz): 8.3 ms at 100 Hz or more, else 16.7 ms.
pub fn frame_budget_ms(refresh_mhz: f64) -> f64 {
    let _ = refresh_mhz;
    0.0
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
}

/// One [`Outcome`] per row of the measurement table, in its order.
pub fn evaluate(set: &RunSet, mode: AssertMode) -> Vec<Outcome> {
    let _ = (set, mode);
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::perf_report::marks::{Run, parse};
    use serde_json::json;

    const MS: u64 = 1_000_000;

    fn run(marks: &str, result: serde_json::Value) -> Run {
        Run {
            marks: parse(marks).unwrap(),
            result,
        }
    }

    fn step(index: u64, op: &str, measure: &str, b: u64, e: u64) -> serde_json::Value {
        json!({"index": index, "op": op, "measure": measure, "ok": true, "t_begin": b, "t_end": e, "detail": ""})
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
    /// gesture begins, and a gesture whose `wait_sharp` found the view already sharp has no P8 value.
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
                step(4, "fling", "P7", 0, 1600 * MS),
                step(5, "wait_sharp", "P8", 1600 * MS, 1900 * MS),
                step(6, "zoom", "P7", 1900 * MS, 3500 * MS),
                sharp_before,
                step(8, "zoom", "P7", 4600 * MS, 6200 * MS),
                step(9, "wait_sharp", "P8", 6200 * MS, 6500 * MS),
                step(10, "zoom", "", 6590 * MS, 7000 * MS),
            ]}),
        );
        assert_eq!(settle_ms(&r), vec![120.0]);
    }

    #[test]
    fn idle_cpu_and_wakeups_come_from_the_two_samples() {
        let b = json!({"t": 0, "utime": 100, "stime": 50, "clk_tck": 100, "threads": [{"name": "paperline", "voluntary": 10, "involuntary": 1}, {"name": "pl-perf", "voluntary": 5, "involuntary": 0}]});
        let e = json!({"t": 300_000_000_000_u64, "utime": 106, "stime": 52, "clk_tck": 100, "threads": [{"name": "paperline", "voluntary": 25, "involuntary": 3}, {"name": "pl-perf", "voluntary": 47, "involuntary": 0}]});
        let cpu = cpu_percent(&b, &e).unwrap();
        assert!((cpu - 8.0 / 100.0 / 300.0 * 100.0).abs() < 1e-9, "{cpu}");
        assert_eq!(worst_wakeups(&b, &e), Some((42, "pl-perf".to_owned())));
    }

    /// Rule 9's edges: threads of one name are summed, a thread that started after the first sample counts from 0,
    /// and an unreadable value (-1) or no elapsed time gives no figure.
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
            assert_eq!(
                (o.measured, o.asserted, o.pass, o.note.as_str()),
                (None, false, None, "no data"),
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
        let start = |first: u64, thumbs: u64| {
            run(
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
        runs.insert("cold".to_owned(), vec![start(800, 1300), start(900, 1400)]);
        runs.insert("warm".to_owned(), vec![start(500, 700)]);
        runs.insert("interact".to_owned(), vec![interact]);
        runs.insert("idle".to_owned(), vec![idle]);
        runs.insert("mem".to_owned(), vec![mem]);
        runs.insert("mem-heaptrack".to_owned(), vec![heaptrack]);
        RunSet {
            runs,
            massif: Some("snapshot=0\nmem_heap_B=314572800\n".to_owned()),
            cold_evicted: vec![true, false],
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
        assert_eq!(
            p1a.note,
            "1 cold run left out: its page-cache eviction did not hold"
        );
        assert_eq!(row("P1b").measured, Some(1300.0));
        assert_eq!(row("P2").measured, Some(500.0));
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
}
