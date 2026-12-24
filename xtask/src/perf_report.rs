// SPDX-License-Identifier: AGPL-3.0-or-later
//! `cargo xtask perf-report`: reserved by A1 (index CA26), filled by Task F2d.

mod budgets;
mod marks;
mod results;

/// Runs the command in `args` (its name first): (exit code, stdout, stderr).
pub fn run(args: &[String]) -> (u8, String, String) {
    let command = args.first().map_or("", String::as_str);
    (
        2,
        String::new(),
        format!("{command}: arrives with Task F2d\n"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;
    use std::path::Path;

    fn args(words: &[&str]) -> Vec<String> {
        std::iter::once("perf-report")
            .chain(words.iter().copied())
            .map(str::to_owned)
            .collect()
    }

    fn write(dir: &Path, rel: &str, text: &str) {
        let path = dir.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    const RUN_TOML: &str = "schema = 1\nclass = \"ci\"\ndate = \"2026-12-24\"\ncommit = \"0123abc\"\n\
                            build = \"RelWithDebInfo, test seams, PAPERLINE_PROFILING=OFF\"\n\
                            cpu_class = \"x86_64, 4 logical cores\"\nram_class = \"16-31 GiB\"\nruns = 1\nrhi = \"default\"\n";

    const MAIN: &str = "{\"t\":0,\"m\":\"main\",\"a\":0}\n";

    fn proc_sample(label: &str, t_s: u64, ticks: i64, wakeups: i64) -> serde_json::Value {
        json!({"label": label, "t": t_s * 1_000_000_000, "rss_kib": 153_600, "hwm_kib": 409_600, "utime": ticks,
               "stime": 0, "clk_tck": 100, "threads": [{"name": "paperline", "voluntary": wakeups, "involuntary": 0}]})
    }

    fn result(proc: Vec<serde_json::Value>) -> String {
        json!({"schema": 1, "name": "x", "ok": true, "screen": {"refresh_mhz": 60_000, "dpr": 1.0},
               "rhi": {"api": "vulkan", "device_type": "cpu"}, "steps": [], "proc": proc})
        .to_string()
    }

    /// A run directory as CI's `scenario-mem` job leaves it (`--only idle,mem --heaptrack`), with heaptrack's massif
    /// peak at `peak_mib`.
    fn ci_run(dir: &Path, peak_mib: u64) {
        write(dir, "run.toml", RUN_TOML);
        write(dir, "prepare/marks.jsonl", "not read\n");
        let idle = result(vec![
            proc_sample("p20", 60, 10, 5),
            proc_sample("idle_visible_begin", 60, 10, 5),
            proc_sample("idle_visible_end", 360, 13, 20),
            proc_sample("idle_min_begin", 365, 13, 20),
            proc_sample("idle_min_end", 665, 13, 26),
        ]);
        write(dir, "idle/1/result.json", &idle);
        write(dir, "idle/1/marks.jsonl", MAIN);
        write(
            dir,
            "mem/1/result.json",
            &result(vec![proc_sample("p21_peak", 90, 1, 1)]),
        );
        write(dir, "mem/1/marks.jsonl", MAIN);
        write(dir, "mem-heaptrack/1/result.json", &result(vec![]));
        write(dir, "mem-heaptrack/1/marks.jsonl", MAIN);
        write(
            dir,
            "mem-heaptrack/1/heaptrack.massif",
            &format!(
                "desc: heaptrack\nsnapshot=0\nmem_heap_B=1048576\nmem_heap_extra_B=0\nsnapshot=1\nmem_heap_B={}\n",
                peak_mib * 1_048_576
            ),
        );
    }

    fn results_toml(dir: &Path) -> toml::Table {
        toml::from_str(&fs::read_to_string(dir.join("results.toml")).unwrap()).unwrap()
    }

    fn row(table: &toml::Table, id: &str) -> toml::Table {
        table["result"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"].as_str() == Some(id))
            .unwrap()
            .as_table()
            .unwrap()
            .clone()
    }

    #[test]
    fn usage_errors_exit_2_with_the_usage_line() {
        let usage = "usage: cargo xtask perf-report <run-dir> [--assert reference|ci|none]\n";
        for (words, why) in [
            (&[][..], "perf-report: give the run directory\n"),
            (&["a", "b"][..], "perf-report: one run directory at most\n"),
            (
                &["a", "--assert"][..],
                "perf-report: --assert needs reference, ci or none\n",
            ),
            (
                &["a", "--assert", "all"][..],
                "perf-report: --assert needs reference, ci or none\n",
            ),
            (
                &["a", "--assert", "ci", "--assert", "ci"][..],
                "perf-report: --assert given twice\n",
            ),
            (
                &["a", "--fast"][..],
                "perf-report: unknown option `--fast`\n",
            ),
        ] {
            assert_eq!(
                run(&args(words)),
                (2, String::new(), format!("{why}{usage}")),
                "{words:?}"
            );
        }
    }

    #[test]
    fn ci_asserts_the_heap_peak_and_the_wakeups_and_writes_the_results_file() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let d = dir.to_str().unwrap();
        ci_run(dir, 300);
        let (code, out, err) = run(&args(&[d, "--assert", "ci"]));
        assert_eq!(code, 0, "{err}{out}");
        assert!(
            out.starts_with(
                "| Id | Metric | Budget | Measured | Statistic | Asserted | Pass |\n|---|---|---|---|---|---|---|\n"
            ),
            "{out}"
        );
        assert!(
            out.contains("| P21b | Peak heap | <= 598.4 MiB | 300 MiB | sample | yes | pass |\n"),
            "{out}"
        );
        let table = results_toml(dir);
        assert_eq!(
            (
                table["class"].as_str(),
                table["gpu_class"].as_str(),
                table["display"].as_str(),
                table["rhi"].as_str()
            ),
            (
                Some("ci"),
                Some("cpu"),
                Some("dpr 1, 60 Hz"),
                Some("default")
            )
        );
        assert_eq!(table["result"].as_array().unwrap().len(), 18);
        let p21b = row(&table, "P21b");
        assert_eq!(
            (p21b["measured"].as_float(), p21b["pass"].as_bool()),
            (Some(300.0), Some(true))
        );
        let p22c = row(&table, "P22c");
        assert_eq!(
            (
                p22c["measured"].as_float(),
                p22c["statistic"].as_str(),
                p22c["pass"].as_bool()
            ),
            (Some(15.0), Some("worst thread: paperline"), Some(true))
        );
        assert_eq!(row(&table, "P20")["measured"].as_float(), Some(150.0));
        assert_eq!(row(&table, "P21a")["measured"].as_float(), Some(400.0));
        assert_eq!(row(&table, "P22a")["measured"].as_float(), Some(0.01));
        assert!(
            row(&table, "P1a").get("pass").is_none(),
            "not asserted in CI"
        );

        // Above (352 + 192) MiB + 10 %: CI fails; without --assert nothing is asserted.
        ci_run(dir, 700);
        assert_eq!(run(&args(&[d, "--assert", "ci"])).0, 1);
        assert_eq!(
            row(&results_toml(dir), "P21b")["pass"].as_bool(),
            Some(false)
        );
        assert_eq!(run(&args(&[d])).0, 0);
        assert_eq!(run(&args(&["--assert", "none", d])).0, 0);
    }

    #[test]
    fn unreadable_input_exits_2_naming_the_file() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let d = dir.to_str().unwrap();
        let (code, _, err) = run(&args(&[d]));
        assert_eq!(code, 2);
        assert!(err.contains(&format!("{d}/run.toml")), "{err}");

        ci_run(dir, 300);
        write(dir, "idle/1/marks.jsonl", "nonsense\n");
        let (code, _, err) = run(&args(&[d]));
        assert_eq!(code, 2);
        assert!(
            err.contains(&format!(
                "{d}/idle/1/marks.jsonl: line 1: not a JSON object"
            )),
            "{err}"
        );

        ci_run(dir, 300);
        write(dir, "mem/1/result.json", "{");
        let (code, _, err) = run(&args(&[d]));
        assert_eq!(code, 2);
        assert!(err.contains(&format!("{d}/mem/1/result.json")), "{err}");

        ci_run(dir, 300);
        fs::remove_file(dir.join("mem/1/marks.jsonl")).unwrap();
        let (code, _, err) = run(&args(&[d]));
        assert_eq!(code, 2);
        assert!(err.contains(&format!("{d}/mem/1/marks.jsonl")), "{err}");

        ci_run(dir, 300);
        write(dir, "run.toml", "schema = 1\n");
        let (code, _, err) = run(&args(&[d]));
        assert_eq!(code, 2);
        assert!(
            err.contains("run.toml: class is missing or not a string"),
            "{err}"
        );
    }

    /// `warm/0` is the unmeasured warm-up; a run that left no `result.json` (it failed) is left out and named; a cold
    /// run whose eviction did not hold is left out of P1.
    #[test]
    fn the_warm_up_failed_runs_and_unevicted_cold_runs_are_left_out() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let d = dir.to_str().unwrap();
        write(dir, "run.toml", RUN_TOML);
        let start = |first_ms: u64| {
            format!(
                "{MAIN}{{\"t\":{},\"m\":\"first_frame\",\"a\":0}}\n{{\"t\":{},\"m\":\"thumbs_drawn\",\"a\":2}}\n",
                first_ms * 1_000_000,
                (first_ms + 100) * 1_000_000
            )
        };
        for (rel, first) in [("warm/0", 5000), ("warm/1", 500), ("cold/1", 900)] {
            write(dir, &format!("{rel}/marks.jsonl"), &start(first));
            write(dir, &format!("{rel}/result.json"), &result(vec![]));
        }
        write(dir, "warm/2/marks.jsonl", MAIN);
        write(dir, "cold/1/evicted", "no\n");
        let (code, out, err) = run(&args(&[d]));
        assert_eq!(code, 0, "{err}");
        assert!(
            err.contains("perf-report: warm/2: no result.json (the run failed), left out\n"),
            "{err}"
        );
        let table = results_toml(dir);
        let p2 = row(&table, "P2");
        assert_eq!(
            (p2["measured"].as_float(), p2["statistic"].as_str()),
            (Some(500.0), Some("median of 1"))
        );
        let p1a = row(&table, "P1a");
        assert!(p1a.get("measured").is_none());
        assert_eq!(
            p1a["note"].as_str(),
            Some("1 cold run left out: its page-cache eviction did not hold")
        );
        assert!(
            out.contains(
                "| P2 | Warm start to first frame | <= 600 ms | 500 ms | median of 1 | no | - |\n"
            ),
            "{out}"
        );
    }
}
