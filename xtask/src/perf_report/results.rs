// SPDX-License-Identifier: AGPL-3.0-or-later
//! `results.toml`, schema 1 (Task F2d Step 5; F7a commits the reference machine's): the run's facts copied from
//! `run.toml`, which `scripts/perf/run-scenarios.sh` writes, the GPU class and display the runs reported, and one
//! `[[result]]` per row of the measurement table. Machine facts are classes only (phase F's Privacy rule): nothing
//! else about the machine is written.

use crate::perf_report::budgets::Outcome;

/// The two comment lines every results file starts with.
const HEADER: &str = "# SPDX-License-Identifier: AGPL-3.0-or-later\n# Paperline performance results (spec §14), \
                      written by `cargo xtask perf-report`. Machine facts are classes only.\n";

/// One results file.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct ResultsFile {
    /// Always 1.
    pub schema: i64,
    /// Always `M1`.
    pub milestone: String,
    /// The run's date (UTC, `YYYY-MM-DD`).
    pub date: String,
    /// The commit the app was built from.
    pub commit: String,
    /// `reference`, `ci` or `build-host`.
    pub class: String,
    /// Architecture, logical cores, hybrid or not.
    pub cpu_class: String,
    /// RAM class (`16-31 GiB`, …).
    pub ram_class: String,
    /// The scene graph's device type (`integrated`, `discrete`, `cpu`, …).
    pub gpu_class: String,
    /// Display device-pixel ratio and refresh rate.
    pub display: String,
    /// The graphics API asked for (`vulkan`, `opengl` or `default`).
    pub rhi: String,
    /// The Qt Quick render loop the runs asked for (`threaded` from run-scenarios.sh; `unknown` when run.toml has
    /// none). P7b is read only from a threaded run (index CA104).
    pub render_loop: String,
    /// Build type, test seams, profiling.
    pub build: String,
    /// Measured runs per scenario.
    pub runs: i64,
    /// One entry per row of the measurement table.
    pub result: Vec<Outcome>,
}

/// The results file for the run whose `run.toml` is `run`, with the facts the runs reported.
pub fn from_run(
    run: &toml::Table,
    gpu_class: String,
    display: String,
    result: Vec<Outcome>,
) -> Result<ResultsFile, String> {
    if run.get("schema").and_then(toml::Value::as_integer) != Some(1) {
        return Err("run.toml: schema must be 1".to_owned());
    }
    let text = |key: &str| {
        run.get(key)
            .and_then(toml::Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| format!("run.toml: {key} is missing or not a string"))
    };
    let class = text("class")?;
    let date = text("date")?;
    let commit = text("commit")?;
    let build = text("build")?;
    let cpu_class = text("cpu_class")?;
    let ram_class = text("ram_class")?;
    let runs = run
        .get("runs")
        .and_then(toml::Value::as_integer)
        .filter(|&n| n > 0)
        .ok_or_else(|| "run.toml: runs is missing or not a positive integer".to_owned())?;
    let rhi = text("rhi")?;
    // Optional: a run.toml written before fix round 1 has none, and then P7b is not read.
    let render_loop = match run.get("render_loop") {
        None => "unknown".to_owned(),
        Some(value) => value
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| "run.toml: render_loop is not a string".to_owned())?,
    };
    Ok(ResultsFile {
        schema: 1,
        milestone: "M1".to_owned(),
        date,
        commit,
        class,
        cpu_class,
        ram_class,
        gpu_class,
        display,
        rhi,
        render_loop,
        build,
        runs,
        result,
    })
}

/// The file's text: the header comments, then the TOML.
pub fn render(file: &ResultsFile) -> Result<String, String> {
    let body = toml::to_string(file).map_err(|e| format!("results.toml: {e}"))?;
    Ok(format!("{HEADER}{body}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn outcome(id: &'static str, measured: Option<f64>) -> Outcome {
        Outcome {
            id,
            metric: "Cold start to first frame",
            unit: "ms",
            budget: 1000.0,
            measured,
            statistic: "median of 5".to_owned(),
            samples: 5,
            asserted: true,
            pass: measured.map(|m| m <= 1000.0),
            note: if measured.is_none() {
                "no data".to_owned()
            } else {
                String::new()
            },
        }
    }

    fn run_toml() -> toml::Table {
        toml::from_str(
            "schema = 1\nclass = \"reference\"\ndate = \"2026-12-05\"\ncommit = \"0123abc\"\n\
             build = \"Release, test seams, PAPERLINE_PROFILING=OFF\"\ncpu_class = \"x86_64, 12 logical cores, hybrid P/E\"\n\
             ram_class = \"16-31 GiB\"\nruns = 5\nrhi = \"vulkan\"\nrender_loop = \"threaded\"\n",
        )
        .unwrap()
    }

    #[test]
    fn a_results_file_round_trips_with_schema_1_and_its_rows() {
        let file = from_run(
            &run_toml(),
            "integrated".to_owned(),
            "dpr 1.5, 60 Hz".to_owned(),
            vec![outcome("P1a", Some(812.5)), outcome("P1b", None)],
        )
        .unwrap();
        let text = render(&file).unwrap();
        assert!(text.starts_with(HEADER), "{text}");
        let table: toml::Table = toml::from_str(&text).unwrap();
        assert_eq!(table["schema"].as_integer(), Some(1));
        assert_eq!(table["milestone"].as_str(), Some("M1"));
        let rows = table["result"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["measured"].as_float(), Some(812.5));
        assert_eq!(rows[0]["pass"].as_bool(), Some(true));
        assert!(rows[1].get("measured").is_none() && rows[1].get("pass").is_none());
        assert_eq!(rows[1]["note"].as_str(), Some("no data"));
    }

    /// Only the run's class facts reach the file: `run.toml`'s fields plus the GPU class and display.
    #[test]
    fn the_machine_facts_come_from_run_toml_and_a_missing_one_is_refused() {
        let file = from_run(
            &run_toml(),
            "cpu".to_owned(),
            "dpr 1, 60 Hz".to_owned(),
            Vec::new(),
        )
        .unwrap();
        assert_eq!(
            file,
            ResultsFile {
                schema: 1,
                milestone: "M1".to_owned(),
                date: "2026-12-05".to_owned(),
                commit: "0123abc".to_owned(),
                class: "reference".to_owned(),
                cpu_class: "x86_64, 12 logical cores, hybrid P/E".to_owned(),
                ram_class: "16-31 GiB".to_owned(),
                gpu_class: "cpu".to_owned(),
                display: "dpr 1, 60 Hz".to_owned(),
                rhi: "vulkan".to_owned(),
                render_loop: "threaded".to_owned(),
                build: "Release, test seams, PAPERLINE_PROFILING=OFF".to_owned(),
                runs: 5,
                result: Vec::new(),
            }
        );
        // A run.toml from before fix round 1 has no render_loop: unknown, so P7b cannot be read from it.
        let mut older = run_toml();
        older.remove("render_loop");
        assert_eq!(
            from_run(&older, String::new(), String::new(), Vec::new())
                .unwrap()
                .render_loop,
            "unknown"
        );
        let mut missing = run_toml();
        missing.remove("ram_class");
        assert_eq!(
            from_run(&missing, String::new(), String::new(), Vec::new()).err(),
            Some("run.toml: ram_class is missing or not a string".to_owned())
        );
        let mut schema = run_toml();
        schema.insert("schema".to_owned(), toml::Value::Integer(2));
        assert_eq!(
            from_run(&schema, String::new(), String::new(), Vec::new()).err(),
            Some("run.toml: schema must be 1".to_owned())
        );
        let mut runs = run_toml();
        runs.insert("runs".to_owned(), toml::Value::String("5".to_owned()));
        assert_eq!(
            from_run(&runs, String::new(), String::new(), Vec::new()).err(),
            Some("run.toml: runs is missing or not a positive integer".to_owned())
        );
    }
}
