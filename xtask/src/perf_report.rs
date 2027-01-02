// SPDX-License-Identifier: AGPL-3.0-or-later
//! `cargo xtask perf-report <run-dir> [--assert reference|ci|none]` (Task F2d; reserved by A1, index CA26): turns one
//! `scripts/perf/run-scenarios.sh` run into `<run-dir>/results.toml` (schema 1, `results.rs`) and a Markdown table on
//! stdout, and checks the spec §14 budgets the run's class asserts (`--assert`, default `none`: build-host numbers are
//! informational).
//!
//! It reads `run.toml`; `<scenario>/<n>/{marks.jsonl,result.json,exit,output.log}` for the scenarios `cold`,
//! `warm`, `interact`, `idle`, `mem` and `mem-heaptrack`, `n` from 1, and the same files of `pair/`, `prepare/` and of
//! the warm-up `warm/0`, which are checked but never measured (a left-out warm-up counts against the warm runs; under
//! an assert mode a missing `pair/` or `prepare/` is unreadable input); `cold/<n>/evicted` (`yes` or `no`); and
//! `mem-heaptrack/1/heaptrack.massif`. Every count and size is bounded before it is read.
//!
//! A run is left out of every row, and named on stderr, when it is invalid (F2d fix round 1): its `exit` is not 0,
//! its `result.json` does not say `"ok": true`, its `output.log` holds the app's "the marks file is incomplete" line
//! (index CA104), or its marks sink dropped records. Each row of that scenario fails when asserted, the massif of a
//! left-out `mem-heaptrack` run is not read, and under `--assert reference|ci` any left-out run, `prepare` included,
//! makes the check fail. A run directory without a `result.json` is unreadable input.
//!
//! Exit codes: 0; 1 when an asserted row failed (an asserted row without data fails) or, under an assert mode, a run
//! was left out; 2 on bad arguments or unreadable input (the message names the file).

mod budgets;
mod marks;
mod results;

use std::fs::{self, File};
use std::io::{BufRead, BufReader, ErrorKind, Read};
use std::path::{Path, PathBuf};

use serde_json::Value;

use budgets::{AssertMode, Outcome, RunSet};
use marks::Run;

/// The usage line, printed with every argument error.
const USAGE: &str = "usage: cargo xtask perf-report <run-dir> [--assert reference|ci|none]";

/// The measured scenarios, as run-scenarios.sh names their directories.
const SCENARIOS: [&str; 6] = ["cold", "warm", "interact", "idle", "mem", "mem-heaptrack"];

/// Run directories per scenario at most.
const MAX_RUNS: usize = 1000;
/// `run.toml` and `evicted` at most.
const MAX_SMALL: u64 = 1 << 20;
/// A `result.json` at most (its `proc` samples list up to 4,096 threads each).
const MAX_RESULT: u64 = 64 << 20;
/// A marks file at most.
const MAX_MARKS: u64 = 1 << 30;
/// heaptrack's massif output at most; it is streamed and only its `mem_heap_B=` lines are kept.
const MAX_MASSIF: u64 = 16 << 30;
/// A launch's `output.log` (the app's stdout and stderr) at most; it is streamed.
const MAX_OUTPUT_LOG: u64 = 4 << 30;
/// A streamed line is read in pieces of at most this many bytes.
const MAX_LINE: u64 = 1 << 20;

/// Runs the command in `args` (its name first): (exit code, stdout, stderr).
pub fn run(args: &[String]) -> (u8, String, String) {
    let (dir, mode) = match parse(args.get(1..).unwrap_or_default()) {
        Ok(parsed) => parsed,
        Err(why) => return (2, String::new(), format!("perf-report: {why}\n{USAGE}\n")),
    };
    let mut notes = String::new();
    let (run_toml, set) = match load(&dir, mode, &mut notes) {
        Ok(loaded) => loaded,
        Err(why) => return (2, String::new(), format!("{notes}perf-report: {why}\n")),
    };
    let outcomes = budgets::evaluate(&set, mode);
    let invalid_run =
        mode != AssertMode::None && set.left_out.values().any(|runs| !runs.is_empty());
    let failed = invalid_run || outcomes.iter().any(|o| o.asserted && o.pass == Some(false));
    let table = markdown(&outcomes);
    let (gpu_class, display) = facts(&set);
    let text = results::from_run(&run_toml, gpu_class, display, outcomes)
        .and_then(|file| results::render(&file));
    let path = dir.join("results.toml");
    match text.map(|text| fs::write(&path, text)) {
        Ok(Ok(())) => (u8::from(failed), table, notes),
        Ok(Err(e)) => (
            2,
            String::new(),
            format!("{notes}perf-report: {}: {e}\n", path.display()),
        ),
        Err(why) => (
            2,
            String::new(),
            format!("{notes}perf-report: {}: {why}\n", dir.display()),
        ),
    }
}

/// Parses the arguments after the command word: the run directory and the assert mode.
fn parse(args: &[String]) -> Result<(PathBuf, AssertMode), String> {
    let (mut dir, mut mode) = (None, None);
    let mut words = args.iter();
    while let Some(word) = words.next() {
        match word.as_str() {
            "--assert" if mode.is_some() => return Err("--assert given twice".to_owned()),
            "--assert" => {
                mode = Some(match words.next().map(String::as_str) {
                    Some("reference") => AssertMode::Reference,
                    Some("ci") => AssertMode::Ci,
                    Some("none") => AssertMode::None,
                    _ => return Err("--assert needs reference, ci or none".to_owned()),
                });
            }
            option if option.starts_with('-') => {
                return Err(format!("unknown option `{option}`"));
            }
            _ if dir.is_some() => return Err("one run directory at most".to_owned()),
            path => dir = Some(PathBuf::from(path)),
        }
    }
    let dir = dir.ok_or_else(|| "give the run directory".to_owned())?;
    Ok((dir, mode.unwrap_or(AssertMode::None)))
}

/// Reads `path` as text, refusing a file larger than `limit` bytes.
fn read_capped(path: &Path, limit: u64) -> Result<String, String> {
    let named = |e: std::io::Error| format!("{}: {e}", path.display());
    let file = File::open(path).map_err(named)?;
    let len = file.metadata().map_err(named)?.len();
    let mut text = String::new();
    file.take(limit + 1)
        .read_to_string(&mut text)
        .map_err(named)?;
    if len > limit || text.len() as u64 > limit {
        return Err(format!(
            "{}: larger than the {limit} bytes this report reads",
            path.display()
        ));
    }
    Ok(text)
}

/// The run directory's `run.toml` and runs; notes about runs left out go to `notes`.
fn load(dir: &Path, mode: AssertMode, notes: &mut String) -> Result<(toml::Table, RunSet), String> {
    let toml_path = dir.join("run.toml");
    let run_toml: toml::Table = toml::from_str(&read_capped(&toml_path, MAX_SMALL)?)
        .map_err(|e| format!("{}: {e}", toml_path.display()))?;
    // Checked before any run is read: a broken run.toml fails at once.
    results::from_run(&run_toml, String::new(), String::new(), Vec::new())
        .map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut set = RunSet {
        render_loop: run_toml
            .get("render_loop")
            .and_then(toml::Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        ..RunSet::default()
    };
    fn leave_out(set: &mut RunSet, notes: &mut String, scenario: &str, label: &str, why: &str) {
        notes.push_str(&format!("perf-report: {label}: {why}, left out\n"));
        set.left_out
            .entry(scenario.to_owned())
            .or_default()
            .push(format!("{label}: {why}"));
    }
    // run-scenarios.sh always runs pair, then prepare, first: an asserted check needs their records (the last-touch
    // review, R-M1; pair is its own launch since CI's second scenario-mem run).
    for name in ["pair", "prepare"] {
        let launch = dir.join(name);
        if launch.is_dir() {
            if let (_, _, Some(why)) = read_launch(&launch)? {
                leave_out(&mut set, notes, name, name, &why);
            }
        } else if mode != AssertMode::None {
            return Err(format!(
                "{}: missing (every run starts from pair and prepare, so an asserted check needs it)",
                launch.display()
            ));
        }
    }
    // The warm-up is never measured, but a failed one makes the warm runs suspect: it is checked like them.
    let warm_up = dir.join("warm").join("0");
    if warm_up.is_dir()
        && let (_, _, Some(why)) = read_launch(&warm_up)?
    {
        leave_out(&mut set, notes, "warm", "warm/0", &why);
    }
    for scenario in SCENARIOS {
        for (n, run_dir) in numbered(&dir.join(scenario))? {
            let (result, marks, invalid) = read_launch(&run_dir)?;
            if let Some(why) = invalid {
                leave_out(&mut set, notes, scenario, &format!("{scenario}/{n}"), &why);
                continue;
            }
            if scenario == "cold" {
                set.cold_evicted.push(evicted(&run_dir, n, notes)?);
            }
            set.runs.entry(scenario.to_owned()).or_default().push(Run {
                name: format!("{scenario}/{n}"),
                marks,
                result,
            });
        }
    }
    // Only a mem-heaptrack run that succeeded measures P21b.
    let heaptrack_ran = set
        .runs
        .get("mem-heaptrack")
        .is_some_and(|runs| runs.iter().any(|r| r.name == "mem-heaptrack/1"));
    let massif = dir.join("mem-heaptrack").join("1").join("heaptrack.massif");
    if heaptrack_ran && massif.exists() {
        set.massif = Some(massif_heap_lines(&massif)?);
    }
    Ok((run_toml, set))
}

/// One launch directory: its `result.json` and marks (both required: a launch without a result is unreadable input,
/// not a run to leave out quietly), and why the run is invalid, if it is.
fn read_launch(run_dir: &Path) -> Result<(Value, marks::Marks, Option<String>), String> {
    let exit = read_exit(&run_dir.join("exit"))?;
    let result_path = run_dir.join("result.json");
    if !result_path.exists() {
        let status = exit.map_or_else(|| "not recorded".to_owned(), |code| code.to_string());
        return Err(format!(
            "{}: missing (the launch wrote no result; its exit status was {status})",
            result_path.display()
        ));
    }
    let result: Value = serde_json::from_str(&read_capped(&result_path, MAX_RESULT)?)
        .map_err(|e| format!("{}: {e}", result_path.display()))?;
    if !result.is_object() {
        return Err(format!("{}: not a JSON object", result_path.display()));
    }
    let marks_path = run_dir.join("marks.jsonl");
    let marks = marks::parse(&read_capped(&marks_path, MAX_MARKS)?)
        .map_err(|e| format!("{}: {e}", marks_path.display()))?;
    let invalid = if let Some(code) = exit.filter(|&code| code != 0) {
        Some(format!("exit {code}"))
    } else if result.get("ok").and_then(Value::as_bool) != Some(true) {
        Some("the scenario failed (ok: false)".to_owned())
    } else if says_marks_incomplete(&run_dir.join("output.log"))? {
        Some("the marks file is incomplete".to_owned())
    } else if marks.dropped > 0 {
        Some(format!("the marks sink dropped {} records", marks.dropped))
    } else {
        None
    };
    Ok((result, marks, invalid))
}

/// A launch's `exit` file: the app's exit status as run-scenarios.sh recorded it; `None` when there is none.
fn read_exit(path: &Path) -> Result<Option<i64>, String> {
    if !path.exists() {
        return Ok(None);
    }
    let text = read_capped(path, MAX_SMALL)?;
    text.trim()
        .parse::<i64>()
        .map(Some)
        .map_err(|_| format!("{}: not an exit status", path.display()))
}

/// The line `main.cpp` prints when the marks could not be flushed (index CA104: the run is invalid; the app still
/// exits 0 with a good result.json).
const MARKS_INCOMPLETE: &[u8] = b"paperline: PAPERLINE_PERF_MARKS: the marks file is incomplete";

/// Whether a launch's `output.log` (absent: no) holds MARKS_INCOMPLETE, read as a stream.
fn says_marks_incomplete(path: &Path) -> Result<bool, String> {
    if !path.exists() {
        return Ok(false);
    }
    let mut found = false;
    stream_lines(path, MAX_OUTPUT_LOG, |line| {
        found |= line
            .windows(MARKS_INCOMPLETE.len())
            .any(|w| w == MARKS_INCOMPLETE);
    })?;
    Ok(found)
}

/// A scenario directory's run directories by number, from 1 (0 is the unmeasured warm-up), named in plain decimal;
/// none when the scenario did not run.
fn numbered(dir: &Path) -> Result<Vec<(u32, PathBuf)>, String> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("{}: {e}", dir.display())),
    };
    let mut runs = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| format!("{}: {e}", dir.display()))?;
        let name = entry.file_name();
        let Some(n) = name
            .to_str()
            .and_then(|s| s.parse::<u32>().ok().filter(|n| n.to_string() == s))
        else {
            continue;
        };
        if n == 0 || !entry.path().is_dir() {
            continue;
        }
        if runs.len() == MAX_RUNS {
            return Err(format!("{}: more than {MAX_RUNS} runs", dir.display()));
        }
        runs.push((n, entry.path()));
    }
    runs.sort_unstable_by_key(|(n, _)| *n);
    Ok(runs)
}

/// Whether cold run `n`'s page-cache eviction held (`evicted` is `yes`); a missing record counts as not evicted.
fn evicted(run_dir: &Path, n: u32, notes: &mut String) -> Result<bool, String> {
    let path = run_dir.join("evicted");
    if !path.exists() {
        notes.push_str(&format!(
            "perf-report: cold/{n}: no evicted record, taken as not evicted\n"
        ));
        return Ok(false);
    }
    match read_capped(&path, MAX_SMALL)?.trim() {
        "yes" => Ok(true),
        "no" => Ok(false),
        _ => Err(format!("{}: expected yes or no", path.display())),
    }
}

/// The `mem_heap_B=` lines of heaptrack's massif output, read as a stream, so a large file costs one line of memory.
fn massif_heap_lines(path: &Path) -> Result<String, String> {
    let mut kept = String::new();
    stream_lines(path, MAX_MASSIF, |line| {
        if line.starts_with(b"mem_heap_B=") {
            kept.push_str(&String::from_utf8_lossy(line));
            if !kept.ends_with('\n') {
                kept.push('\n');
            }
        }
    })?;
    Ok(kept)
}

/// Calls `each` with every line of `path` (pieces of at most MAX_LINE bytes), refusing a file larger than `limit`, so
/// a large file costs one line of memory.
fn stream_lines(path: &Path, limit: u64, mut each: impl FnMut(&[u8])) -> Result<(), String> {
    let named = |e: std::io::Error| format!("{}: {e}", path.display());
    let file = File::open(path).map_err(named)?;
    if file.metadata().map_err(named)?.len() > limit {
        return Err(format!(
            "{}: larger than the {limit} bytes this report reads",
            path.display()
        ));
    }
    let mut reader = BufReader::new(file.take(limit));
    let mut line = Vec::new();
    loop {
        line.clear();
        if (&mut reader)
            .take(MAX_LINE)
            .read_until(b'\n', &mut line)
            .map_err(named)?
            == 0
        {
            return Ok(());
        }
        each(&line);
    }
}

/// The results file's `gpu_class` and `display`: what the runs reported, the interact runs first; `unknown` when no
/// run reported them.
fn facts(set: &RunSet) -> (String, String) {
    let order = ["interact", "mem-heaptrack", "mem", "idle", "warm", "cold"];
    let results: Vec<&Value> = order
        .iter()
        .flat_map(|s| set.runs.get(*s).into_iter().flatten())
        .map(|r| &r.result)
        .collect();
    let gpu = results
        .iter()
        .find_map(|r| {
            r.pointer("/rhi/device_type")
                .and_then(Value::as_str)
                .filter(|d| !d.is_empty() && *d != "unknown")
        })
        .unwrap_or("unknown")
        .to_owned();
    let display = results
        .iter()
        .find_map(|r| {
            let screen = r.get("screen")?;
            let mhz = screen.get("refresh_mhz")?.as_f64().filter(|m| *m > 0.0)?;
            let dpr = screen.get("dpr")?.as_f64()?;
            Some(format!("dpr {dpr}, {} Hz", (mhz / 100.0).round() / 10.0))
        })
        .unwrap_or_else(|| "unknown".to_owned());
    (gpu, display)
}

/// The Markdown table of the outcomes, then a line per note.
fn markdown(rows: &[Outcome]) -> String {
    let mut out = String::from(
        "| Id | Metric | Budget | Measured | Statistic | Asserted | Pass |\n|---|---|---|---|---|---|---|\n",
    );
    let mut notes = String::new();
    for o in rows {
        let unit = if o.unit == "fraction" {
            String::new()
        } else {
            format!(" {}", o.unit)
        };
        let budget = if o.id == "P5" {
            format!(">= {}", o.budget)
        } else {
            format!("<= {}{unit}", o.budget)
        };
        let measured = o
            .measured
            .map_or_else(|| "no data".to_owned(), |m| format!("{m}{unit}"));
        let pass = match o.pass {
            Some(true) => "pass",
            Some(false) => "FAIL",
            None => "-",
        };
        let asserted = if o.asserted { "yes" } else { "no" };
        out.push_str(&format!(
            "| {} | {} | {budget} | {measured} | {} | {asserted} | {pass} |\n",
            o.id, o.metric, o.statistic
        ));
        if !o.note.is_empty() && o.note != "no data" {
            notes.push_str(&format!("- {}: {}\n", o.id, o.note));
        }
    }
    if !notes.is_empty() {
        out.push('\n');
        out.push_str(&notes);
    }
    out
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
                            cpu_class = \"x86_64, 4 logical cores\"\nram_class = \"16-31 GiB\"\nruns = 1\nrhi = \"default\"\n\
                            render_loop = \"threaded\"\n";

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
    /// A launch as run-scenarios.sh leaves it: result.json, marks, its exit status and the app's output.
    fn launched(dir: &Path, rel: &str, result: &str) {
        write(dir, &format!("{rel}/result.json"), result);
        write(dir, &format!("{rel}/marks.jsonl"), MAIN);
        write(dir, &format!("{rel}/exit"), "0\n");
        write(dir, &format!("{rel}/output.log"), "qt.qpa: a warning\n");
    }

    fn ci_run(dir: &Path, peak_mib: u64) {
        write(dir, "run.toml", RUN_TOML);
        launched(dir, "pair", &result(vec![]));
        launched(dir, "prepare", &result(vec![]));
        let idle = result(vec![
            proc_sample("p20", 60, 10, 5),
            proc_sample("idle_visible_begin", 60, 10, 5),
            proc_sample("idle_visible_end", 360, 13, 20),
            proc_sample("idle_min_begin", 365, 13, 20),
            proc_sample("idle_min_end", 665, 13, 26),
        ]);
        launched(dir, "idle/1", &idle);
        launched(
            dir,
            "mem/1",
            &result(vec![proc_sample("p21_peak", 90, 1, 1)]),
        );
        launched(dir, "mem-heaptrack/1", &result(vec![]));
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
        assert_eq!(table["render_loop"].as_str(), Some("threaded"));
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
            "no data, and not asserted in CI"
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

    /// `warm/0` is the unmeasured warm-up; a cold run whose eviction did not hold is left out of P1 but still logged;
    /// a run directory without a `result.json` is unreadable input (exit 2), never a run quietly left out.
    #[test]
    fn the_warm_up_and_unevicted_cold_runs_are_left_out_and_a_missing_result_is_an_error() {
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
            launched(dir, rel, &result(vec![]));
            write(dir, &format!("{rel}/marks.jsonl"), &start(first));
        }
        write(dir, "cold/1/evicted", "no\n");
        let (code, out, err) = run(&args(&[d]));
        assert_eq!(code, 0, "{err}");
        let table = results_toml(dir);
        let p2 = row(&table, "P2");
        assert_eq!(
            (
                p2["measured"].as_float(),
                p2["statistic"].as_str(),
                p2["note"].as_str()
            ),
            (
                Some(500.0),
                Some("median of 1"),
                Some("each run (ms): warm/1 500")
            )
        );
        let p1a = row(&table, "P1a");
        assert!(p1a.get("measured").is_none());
        assert_eq!(
            p1a["note"].as_str(),
            Some(
                "no data; each run (ms): cold/1 900 (left out); 1 cold run left out: its page-cache eviction did not hold"
            )
        );
        assert!(
            out.contains(
                "| P2 | Warm start to first frame | <= 600 ms | 500 ms | median of 1 | no | pass |\n"
            ),
            "{out}"
        );
        assert!(out.contains("- P2: each run (ms): warm/1 500\n"), "{out}");

        write(dir, "warm/2/marks.jsonl", MAIN);
        write(dir, "warm/2/exit", "139\n");
        let (code, _, err) = run(&args(&[d]));
        assert_eq!(code, 2);
        assert!(
            err.contains(&format!(
                "{d}/warm/2/result.json: missing (the launch wrote no result; its exit status was 139)"
            )),
            "{err}"
        );
    }

    /// Fix round 1 (review I2, I3, M3): a run that exited non-zero, says `ok: false`, reported an incomplete marks
    /// file or dropped marks is left out and named; its rows fail when asserted, the massif of a left-out
    /// mem-heaptrack run is not read, and under --assert ci or reference any such run (prepare included) fails the
    /// check. With --assert none it is informational.
    #[test]
    fn a_failed_or_invalid_run_fails_an_asserted_check() {
        let incomplete = "paperline: PAPERLINE_PERF_MARKS: the marks file is incomplete\n";
        let cases: [(&str, &str, &str, &str); 7] = [
            (
                "mem-heaptrack/1/exit",
                "3\n",
                "mem-heaptrack/1: exit 3",
                "P21b",
            ),
            (
                "idle/1/result.json",
                "{\"schema\":1,\"ok\":false,\"steps\":[],\"proc\":[]}",
                "idle/1: the scenario failed (ok: false)",
                "P22c",
            ),
            (
                "idle/1/output.log",
                incomplete,
                "idle/1: the marks file is incomplete",
                "P22c",
            ),
            (
                "mem-heaptrack/1/marks.jsonl",
                "{\"t\":0,\"m\":\"main\",\"a\":0}\n{\"t\":9,\"dropped\":4}\n",
                "mem-heaptrack/1: the marks sink dropped 4 records",
                "P21b",
            ),
            ("mem/1/exit", "3\n", "mem/1: exit 3", "P21a"),
            ("prepare/exit", "2\n", "prepare: exit 2", ""),
            ("pair/exit", "3\n", "pair: exit 3", ""),
        ];
        for (file, text, why, id) in cases {
            let tmp = tempfile::tempdir().unwrap();
            let dir = tmp.path();
            let d = dir.to_str().unwrap();
            ci_run(dir, 300);
            write(dir, file, text);
            let (code, _, err) = run(&args(&[d, "--assert", "ci"]));
            assert_eq!(code, 1, "{file}: {err}");
            assert!(
                err.contains(&format!("perf-report: {why}, left out\n")),
                "{file}: {err}"
            );
            if !id.is_empty() {
                let r = row(&results_toml(dir), id);
                assert_eq!(
                    r["note"]
                        .as_str()
                        .map(|n| n.contains(&format!("left out: {why}"))),
                    Some(true),
                    "{file}: {r:?}"
                );
                if id != "P21a" {
                    assert_eq!(r["pass"].as_bool(), Some(false), "{file}");
                }
            }
            if id == "P21b" {
                assert!(
                    row(&results_toml(dir), "P21b").get("measured").is_none(),
                    "{file}: the left-out run's massif must not be read"
                );
            }
            assert_eq!(
                run(&args(&[d])).0,
                0,
                "{file}: informational without --assert"
            );
        }
    }

    /// The last-touch review (R-M1): the warm-up `warm/0` is checked like a measured run (a failed one fails P2 when
    /// asserted and an asserted check), and an asserted check needs `prepare/`, which every run-scenarios.sh run has.
    #[test]
    fn the_warm_up_is_checked_and_an_asserted_check_needs_prepare() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let d = dir.to_str().unwrap();
        ci_run(dir, 300);
        launched(dir, "warm/0", &result(vec![]));
        write(dir, "warm/0/exit", "3\n");
        let (code, _, err) = run(&args(&[d, "--assert", "ci"]));
        assert_eq!(code, 1, "{err}");
        assert!(
            err.contains("perf-report: warm/0: exit 3, left out\n"),
            "{err}"
        );
        assert_eq!(
            row(&results_toml(dir), "P2")["note"].as_str(),
            Some("no data; left out: warm/0: exit 3")
        );
        assert_eq!(run(&args(&[d])).0, 0);

        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let d = dir.to_str().unwrap();
        ci_run(dir, 300);
        fs::remove_dir_all(dir.join("prepare")).unwrap();
        let (code, _, err) = run(&args(&[d, "--assert", "ci"]));
        assert_eq!(code, 2, "{err}");
        assert!(
            err.contains(&format!(
                "{d}/prepare: missing (every run starts from pair and prepare, so an asserted check needs it)"
            )),
            "{err}"
        );
        assert_eq!(run(&args(&[d])).0, 0, "informational without --assert");

        ci_run(dir, 300);
        fs::remove_dir_all(dir.join("pair")).unwrap();
        let (code, _, err) = run(&args(&[d, "--assert", "ci"]));
        assert_eq!(code, 2, "{err}");
        assert!(
            err.contains(&format!(
                "{d}/pair: missing (every run starts from pair and prepare, so an asserted check needs it)"
            )),
            "{err}"
        );
    }
}
