// SPDX-License-Identifier: AGPL-3.0-or-later
//! `cargo xtask`: Paperline repository tooling.
//!
//! `cargo xtask bench-coverage [--compile-commands <file>]` fails when a function a workspace
//! library crate exposes has no benchmark case and no exemption (spec §16.2). It checks the
//! workspace containing the current directory, found at run time with `cargo locate-project
//! --workspace`. Before the Rust result it checks the QML component files under `app/qml/`
//! (`qml_coverage.rs`) and, given the `compile_commands.json` of a CMake build configured with
//! `-DCMAKE_EXPORT_COMPILE_COMMANDS=ON`, the C++ classes (`cpp_coverage.rs`, which runs
//! `clang++`); without it the C++ check is skipped with a note on stderr. Stdout holds the
//! `MISSING`/`STALE` findings and one summary line per half: `qml bench-coverage …`, `cpp
//! bench-coverage …`, then the Rust line `bench-coverage ok|FAILED: N public functions checked`,
//! always last. Exit codes: 0 clean, 1 findings (stdout), 2 errors (stderr, after every finding
//! has been collected).
//!
//! `cargo xtask bench-cases <cases.rs>` prints the cases that file declares, one per line, as
//! gungraun prints their benchmark ids (`gungraun::benches::<case> case`); an empty case list
//! prints nothing. `scripts/bench-gate.sh` checks each run against it. Exit codes: 0, or 2 on an
//! unreadable or malformed file (stderr).
//!
//! `cargo xtask worker-calls [--saved-baseline <name>] <cases.rs> <benches-dir>` checks that each
//! `worker:` case ran its worker function exactly once in its last gungraun run, or in the run
//! `--save-baseline=<name>` recorded (`scripts/bench-gate.sh` runs it after each working-tree
//! run). Exit codes: 0, 1 findings (`WORKER` lines), 2 errors.
//!
//! `cargo xtask bench-affected <base-rev>` prints, for each gungraun package, whether
//! `scripts/bench-gate.sh` must benchmark it to compare `<base-rev>` with the working tree: it
//! must when a workspace member in its dependency closure changed, and every package must when a
//! changed path lies in no member or in xtask (Task G12b, `bench_affected.rs`). Exit codes: 0, 2
//! errors.
//!
//! `cargo xtask qml-benchmarks` prints `<TestCase name>::<function>` for every `benchmark_*`
//! function of `tests/qml/tst_*.qml`, one per line, the names QuickTest selects them by
//! (`qml_coverage.rs`); `scripts/cpp-bench-gate.sh` runs them under Callgrind. Exit codes: 0, or
//! 2 on a benchmark in a TestCase without a name or a name found twice (stderr). `cargo xtask
//! gcc-only-flags` prints the GCC-only compile flags clang rejects, one per line (`GCC_ONLY` in
//! `cpp_coverage.rs`), for `scripts/check-cpp-lint.sh`. (Task E17 fix round 1.)
//!
//! `cargo xtask readonly-gate` proves M1's read-only rule from the sources: `reqwest` named only
//! in `crates/pl-sync/src/http.rs` and listed only by `crates/pl-sync/Cargo.toml`, no other HTTP
//! client, no write verb in product code, no generic request in `http.rs`, and `pl-testkit` only
//! ever a dev-dependency. Exit codes: 0 `readonly-gate ok`, 1 findings (stdout, one `READONLY`
//! line each), 2 errors (stderr).
//!
//! `cargo xtask render-demo [dir]` writes PDF, PNG and SVG of every synthetic render fixture
//! (default `$CARGO_TARGET_DIR/render-demo`, else `target/render-demo`); `cargo xtask golden
//! [--approve]` runs pl-render's render goldens, or rewrites them for review; `cargo xtask
//! calib-scrub <dir>` runs Task C11b's calibration scrubber (exit 2 until C11b adds it). Each
//! runs cargo (`$CARGO`, else `cargo`) from the workspace root with inherited output and exits
//! with its code, so xtask never links MuPDF; exit 2 on bad arguments or when cargo cannot start.
//!
//! Reserved (index CA26), each answering exit 2 until its task fills it: `gen-library` (Task
//! F2b), `perf-report` (Task F2d).

mod bench_affected;
mod bench_cases;
mod coverage;
mod cpp_coverage;
mod exemptions;
mod perf_report;
mod public_fns;
mod qml_coverage;
mod readonly;
mod reflib;
mod render;
mod workspace;

use std::path::Path;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (code, out, err) = match std::env::current_dir() {
        Ok(cwd) => cli(&args, &cwd),
        Err(e) => (
            2,
            String::new(),
            format!("bench-coverage: current directory: {e}\n"),
        ),
    };
    eprint!("{err}");
    print!("{out}");
    ExitCode::from(code)
}

/// Runs the command in `args` from `cwd`: (exit code, stdout, stderr).
fn cli(args: &[String], cwd: &Path) -> (u8, String, String) {
    match args {
        [command] if command == "bench-coverage" => bench_coverage(cwd, None),
        [command, flag, file] if command == "bench-coverage" && flag == "--compile-commands" => {
            bench_coverage(cwd, Some(file))
        }
        [command, file] if command == "bench-cases" => bench_cases(cwd, file),
        [command, file, dir] if command == "worker-calls" => worker_calls(cwd, file, dir, None),
        [command, flag, name, file, dir]
            if command == "worker-calls" && flag == "--saved-baseline" =>
        {
            worker_calls(cwd, file, dir, Some(name))
        }
        [command, base] if command == "bench-affected" => bench_affected(cwd, base),
        [command] if command == "readonly-gate" => readonly_gate(cwd),
        [command] if command == "qml-benchmarks" => qml_benchmarks(cwd),
        [command] if command == "gcc-only-flags" => (
            0,
            cpp_coverage::GCC_ONLY
                .iter()
                .map(|flag| format!("{flag}\n"))
                .collect(),
            String::new(),
        ),
        [command, ..] if matches!(command.as_str(), "render-demo" | "golden" | "calib-scrub") => {
            render::run(args, cwd)
        }
        // Reserved (index CA26): F2b and F2d fill these modules and never edit this match.
        [command, ..] if command == "gen-library" => reflib::run(args),
        [command, ..] if command == "perf-report" => perf_report::run(args),
        _ => usage(),
    }
}

/// `qml-benchmarks`, for the workspace containing `cwd`: `<TestCase name>::<function>` per line.
fn qml_benchmarks(cwd: &Path) -> (u8, String, String) {
    let listed =
        workspace::workspace_root(cwd).and_then(|root| qml_coverage::benchmark_functions(&root));
    match listed {
        Ok(functions) => (
            0,
            functions.iter().map(|f| format!("{f}\n")).collect(),
            String::new(),
        ),
        Err(error) => (2, String::new(), format!("qml-benchmarks: {error}\n")),
    }
}

/// `bench-affected <base-rev>`, for the workspace containing `cwd`: one `run|skip\t<package>\t<why>`
/// line per gungraun package.
fn bench_affected(cwd: &Path, base: &str) -> (u8, String, String) {
    match bench_affected::run(cwd, base) {
        Ok(lines) => (0, lines, String::new()),
        Err(error) => (2, String::new(), format!("bench-affected: {error}\n")),
    }
}

/// `readonly-gate`, for the workspace containing `cwd`.
fn readonly_gate(cwd: &Path) -> (u8, String, String) {
    match workspace::workspace_root(cwd).and_then(|root| readonly::run(&root)) {
        Ok(findings) if findings.is_empty() => (0, "readonly-gate ok\n".to_owned(), String::new()),
        Ok(findings) => {
            let mut out: String = findings
                .iter()
                .map(|f| format!("READONLY {}: {}: {}\n", f.file, f.rule, f.detail))
                .collect();
            out.push_str(&format!(
                "readonly-gate FAILED: {} findings\n",
                findings.len()
            ));
            (1, out, String::new())
        }
        Err(error) => (2, String::new(), format!("readonly-gate: {error}\n")),
    }
}

/// `bench-coverage [--compile-commands <file>]`, for the workspace containing `cwd`: the Rust
/// check, then QML, then C++ (with `compile_commands`, a path relative to `cwd`). Stdout lists
/// the QML and C++ results before the Rust ones, so the Rust summary line stays last.
fn bench_coverage(cwd: &Path, compile_commands: Option<&String>) -> (u8, String, String) {
    let root = match workspace::workspace_root(cwd) {
        Ok(root) => root,
        Err(error) => return (2, String::new(), format!("bench-coverage: {error}\n")),
    };
    let rust = match coverage::run(&root) {
        Ok(report) => report,
        Err(error) => return (2, String::new(), format!("bench-coverage: {error}\n")),
    };
    let mut err: String = rust
        .errors
        .iter()
        .map(|e| format!("bench-coverage: {e}\n"))
        .collect();
    let mut code = rust.exit_code();
    // coverage::run has read the file already, so it parses.
    let exempt = exemptions::load(&root.join("bench-exempt.toml")).unwrap_or_default();
    let mut out = String::new();
    match qml_coverage::run(&root, &exempt.qml) {
        Ok(report) => {
            for file in &report.missing {
                out.push_str(&format!("MISSING qml benchmark: {file}\n"));
            }
            for file in &report.stale {
                out.push_str(&format!(
                    "STALE qml exemption (no such component file): {file}\n"
                ));
            }
            let clean = report.missing.is_empty() && report.stale.is_empty();
            out.push_str(&format!(
                "qml bench-coverage {}: {} component files checked\n",
                if clean { "ok" } else { "FAILED" },
                report.checked
            ));
            code = code.max(u8::from(!clean));
        }
        Err(error) => {
            err.push_str(&format!("bench-coverage: qml: {error}\n"));
            code = 2;
        }
    }
    match compile_commands {
        None => err.push_str(
            "cpp bench-coverage skipped: pass --compile-commands <build>/compile_commands.json\n",
        ),
        Some(file) => match cpp_coverage::run(&root, &cwd.join(file), &exempt.cpp) {
            Ok(report) => {
                for m in &report.missing {
                    out.push_str(&format!(
                        "MISSING cpp benchmark: {}::{} ({})\n",
                        m.class, m.method, m.header
                    ));
                }
                for (class, method) in &report.stale {
                    out.push_str(&format!(
                        "STALE cpp exemption (no such class or counted member): {class}::{method}\n"
                    ));
                }
                let clean = report.missing.is_empty() && report.stale.is_empty();
                out.push_str(&format!(
                    "cpp bench-coverage {}: {} methods checked\n",
                    if clean { "ok" } else { "FAILED" },
                    report.checked
                ));
                code = code.max(u8::from(!clean));
            }
            Err(error) => {
                err.push_str(&format!("bench-coverage: cpp: {error}\n"));
                code = 2;
            }
        },
    }
    out.push_str(&rust.to_string());
    (code, out, err)
}

/// `bench-cases <cases.rs>`: the declared cases of one crate as gungraun prints them, one per
/// line. The path is read as given (relative to `cwd`), so `scripts/bench-gate.sh` can read the
/// base revision's file with the working tree's xtask, without building in the base checkout.
fn bench_cases(cwd: &Path, file: &str) -> (u8, String, String) {
    let path = cwd.join(file);
    let ids = std::fs::read_to_string(&path)
        .map_err(|e| e.to_string())
        .and_then(|source| bench_cases::gungraun_ids(&source, path.parent()));
    match ids {
        Ok(ids) => (
            0,
            ids.iter().map(|id| format!("{id}\n")).collect(),
            String::new(),
        ),
        Err(error) => (2, String::new(), format!("bench-cases: {file}: {error}\n")),
    }
}

/// `worker-calls [--saved-baseline <name>] <cases.rs> <benches-dir>`: each `worker:` case must have
/// run its worker function exactly once in its last gungraun run (with `--saved-baseline`, the
/// run that `--save-baseline=<name>` recorded) (`<benches-dir>` holds `<id>.case/` directories, as
/// gungraun writes them under `$GUNGRAUN_HOME/<package>/gungraun/benches`). Prints
/// `<id> <calls>` per worker case; exit 1 with a `WORKER` line per case that ran it another
/// number of times, 2 on errors.
fn worker_calls(
    cwd: &Path,
    file: &str,
    dir: &str,
    saved_baseline: Option<&String>,
) -> (u8, String, String) {
    let path = cwd.join(file);
    let found = std::fs::read_to_string(&path)
        .map_err(|e| e.to_string())
        .and_then(|source| {
            bench_cases::worker_calls(
                &source,
                path.parent(),
                &cwd.join(dir),
                saved_baseline.map(String::as_str),
            )
        });
    match found {
        Ok(cases) => {
            let mut out = String::new();
            let mut code = 0;
            for (id, glob, calls) in cases {
                out.push_str(&format!("{id} {calls}\n"));
                if calls != 1 {
                    out.push_str(&format!(
                        "WORKER {id}: `{glob}` ran {calls} times, not once: a setup or a drop also ran the worker, so the count is inflated\n"
                    ));
                    code = 1;
                }
            }
            (code, out, String::new())
        }
        Err(error) => (2, String::new(), format!("worker-calls: {file}: {error}\n")),
    }
}

/// Every command, the reserved ones included; the tasks that fill them keep this text.
const USAGE: &str = "usage: cargo xtask <bench-coverage [--compile-commands <file>] | bench-cases <cases.rs> | worker-calls [--saved-baseline <name>] <cases.rs> <benches-dir> | bench-affected <base-rev> | readonly-gate | qml-benchmarks | gcc-only-flags | render-demo [dir] | golden [--approve] | calib-scrub <dir> | gen-library [--shape reference|small] [--force] [dir] | perf-report <run-dir> [--assert reference|ci|none]>\n";

fn usage() -> (u8, String, String) {
    (2, String::new(), USAGE.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coverage::fixture;

    const CASE_A: &str = "a => pl_x::a { setup: (), run: |u: ()| pl_x::a() }";

    fn bench_coverage(cwd: &Path) -> (u8, String, String) {
        cli(&["bench-coverage".to_owned()], cwd)
    }

    const QML_OK: &str = "qml bench-coverage ok: 1 component files checked\n";
    const CPP_SKIPPED: &str =
        "cpp bench-coverage skipped: pass --compile-commands <build>/compile_commands.json\n";

    /// A Rust workspace fixture with one QML component file and its benchmark.
    fn workspace(lib: &str, exempt: &str) -> tempfile::TempDir {
        let dir = fixture::workspace(lib, CASE_A, exempt);
        fixture::write(dir.path(), "app/qml/Main.qml", "Item {}\n");
        fixture::write(
            dir.path(),
            "tests/qml/tst_main.qml",
            "TestCase {\n    function benchmark_Main_create() { create(); }\n}\n",
        );
        dir
    }

    #[test]
    fn exits_0_when_every_function_is_benched_even_from_a_subdirectory() {
        let dir = workspace("pub fn a() {}\n", "");
        let expected = (
            0,
            format!("{QML_OK}bench-coverage ok: 1 public functions checked\n"),
            CPP_SKIPPED.to_owned(),
        );
        assert_eq!(bench_coverage(dir.path()), expected);
        assert_eq!(bench_coverage(&dir.path().join("x/src")), expected);
    }

    #[test]
    fn exits_1_on_findings() {
        let dir = workspace("pub fn a() {}\npub fn b() {}\n", "");
        assert_eq!(
            bench_coverage(dir.path()),
            (
                1,
                format!(
                    "{QML_OK}MISSING benchmark: pl_x::b\nbench-coverage FAILED: 2 public functions checked\n"
                ),
                CPP_SKIPPED.to_owned()
            )
        );
    }

    #[test]
    fn exits_2_on_errors_and_prints_them_to_stderr() {
        let dir = workspace("pub fn a() {}\ninclude!(\"gen.rs\");\n", "");
        let (code, out, err) = bench_coverage(dir.path());
        assert_eq!(code, 2);
        assert_eq!(
            out,
            format!("{QML_OK}bench-coverage FAILED: 1 public functions checked\n")
        );
        assert!(
            err.starts_with("bench-coverage: x/src/lib.rs: invocation 1 of macro `include!`"),
            "{err}"
        );
        assert!(err.ends_with(CPP_SKIPPED), "{err}");
    }

    #[test]
    fn qml_and_cpp_findings_come_before_the_rust_line_and_fail_the_run() {
        let exempt = "[[exempt_qml]]\nfile = \"app/qml/Gone.qml\"\nreason = \"r\"\n\
                      [[exempt_cpp]]\nclass = \"Widget\"\nmethod = \"size\"\nreason = \"r\"\n\
                      [[exempt_cpp]]\nclass = \"Widget\"\nmethod = \"gone\"\nreason = \"r\"\n";
        let dir = workspace("pub fn a() {}\n", exempt);
        let root = dir.path();
        fixture::write(root, "app/qml/controls/PlButton.qml", "Item {}\n");
        fixture::write(
            root,
            "app/src/widget.h",
            "class Widget {\npublic:\n    Widget();\n    int size() const;\n    void reset();\n};\n",
        );
        fixture::write(root, "app/src/widget.cpp", "#include \"widget.h\"\n");
        fixture::write(
            root,
            "tests/cpp/tst_widget_bench.cpp",
            "class B : public QObject {\nprivate slots:\n    void bench_constructor() { QBENCHMARK { Widget w; } }\n};\n",
        );
        let commands = format!(
            "[{{\"directory\": \"{0}/app/src\", \"command\": \"clang++ -std=c++20 -c widget.cpp -o widget.o\", \"file\": \"widget.cpp\"}}]",
            root.display()
        );
        fixture::write(root, "build/compile_commands.json", &commands);
        let args = [
            "bench-coverage",
            "--compile-commands",
            "build/compile_commands.json",
        ]
        .map(str::to_owned);
        assert_eq!(
            cli(&args, root),
            (
                1,
                "MISSING qml benchmark: app/qml/controls/PlButton.qml\n\
                 STALE qml exemption (no such component file): app/qml/Gone.qml\n\
                 qml bench-coverage FAILED: 2 component files checked\n\
                 MISSING cpp benchmark: Widget::reset (app/src/widget.h)\n\
                 STALE cpp exemption (no such class or counted member): Widget::gone\n\
                 cpp bench-coverage FAILED: 3 methods checked\n\
                 bench-coverage ok: 1 public functions checked\n"
                    .to_owned(),
                String::new()
            )
        );
    }

    #[test]
    fn a_missing_qml_folder_or_compile_commands_file_exits_2() {
        let dir = fixture::workspace("pub fn a() {}\n", CASE_A, "");
        let args = ["bench-coverage", "--compile-commands", "nowhere.json"].map(str::to_owned);
        let (code, out, err) = cli(&args, dir.path());
        assert_eq!(
            (code, out.as_str()),
            (2, "bench-coverage ok: 1 public functions checked\n")
        );
        assert!(err.starts_with("bench-coverage: qml: app/qml: "), "{err}");
        assert!(err.contains("\nbench-coverage: cpp: "), "{err}");
    }

    fn bench_cases(cwd: &Path, file: &str, source: Option<&str>) -> (u8, String, String) {
        if let Some(source) = source {
            std::fs::write(cwd.join(file), source).unwrap();
        }
        cli(&["bench-cases".to_owned(), file.to_owned()], cwd)
    }

    fn cases_rs(cases: &str) -> String {
        format!(
            "macro_rules! cases {{ ($h:ident) => {{ pl_bench::benches! {{ $h; {cases} }} }}; }}\n"
        )
    }

    #[test]
    fn bench_cases_prints_each_declared_case_as_gungraun_prints_it() {
        let dir = tempfile::tempdir().unwrap();
        let source = cases_rs(&format!(
            "{CASE_A} zeta => pl_x::z {{ setup: 1u8, run: |n: u8| pl_x::z(n) }}"
        ));
        assert_eq!(
            bench_cases(dir.path(), "cases.rs", Some(&source)),
            (
                0,
                "gungraun::benches::a case\ngungraun::benches::zeta case\n".to_owned(),
                String::new()
            )
        );
    }

    #[test]
    fn bench_cases_prints_cases_that_borrow_their_input() {
        let dir = tempfile::tempdir().unwrap();
        let source = cases_rs(
            "r => pl_x::r { setup: vec![1u8], run: |v: &Vec<u8>| pl_x::r(v) } \
             m => pl_x::m { setup: vec![1u8], run: |v: &mut Vec<u8>| pl_x::m(v) }",
        );
        assert_eq!(
            bench_cases(dir.path(), "cases.rs", Some(&source)),
            (
                0,
                "gungraun::benches::r case\ngungraun::benches::m case\n".to_owned(),
                String::new()
            )
        );
    }

    #[test]
    fn bench_cases_prints_nothing_for_an_empty_case_list() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            bench_cases(dir.path(), "cases.rs", Some(&cases_rs(""))),
            (0, String::new(), String::new())
        );
    }

    #[test]
    fn bench_cases_reads_a_path_relative_to_the_current_directory() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("base/benches")).unwrap();
        std::fs::write(dir.path().join("base/benches/cases.rs"), cases_rs(CASE_A)).unwrap();
        assert_eq!(
            bench_cases(dir.path(), "base/benches/cases.rs", None),
            (0, "gungraun::benches::a case\n".to_owned(), String::new())
        );
    }

    #[test]
    fn bench_cases_exits_2_on_a_missing_or_malformed_file() {
        let dir = tempfile::tempdir().unwrap();
        let (code, out, err) = bench_cases(dir.path(), "missing.rs", None);
        assert_eq!((code, out.as_str()), (2, ""));
        assert!(err.starts_with("bench-cases: missing.rs: "), "{err}");
        assert_eq!(
            bench_cases(dir.path(), "bad.rs", Some("fn helper() {}\n")),
            (
                2,
                String::new(),
                "bench-cases: bad.rs: cases.rs may contain only `macro_rules! cases`\n".to_owned()
            )
        );
    }

    #[test]
    fn exits_2_outside_a_workspace_and_on_bad_usage() {
        let dir = tempfile::tempdir().unwrap();
        let (code, out, err) = bench_coverage(dir.path());
        assert_eq!((code, out.as_str()), (2, ""));
        assert!(
            err.starts_with("bench-coverage: cargo locate-project failed:"),
            "{err}"
        );
        assert_eq!(cli(&[], dir.path()), (2, String::new(), USAGE.to_owned()));
        assert_eq!(cli(&["bench-cases".to_owned()], dir.path()).0, 2);
        assert_eq!(
            cli(
                &["bench-coverage".to_owned(), "extra".to_owned()],
                dir.path()
            )
            .0,
            2
        );
        for args in [
            &["bench-coverage", "--compile-commands"][..],
            &["bench-coverage", "--other", "f.json"],
        ] {
            let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
            assert_eq!(cli(&args, dir.path()), (2, String::new(), USAGE.to_owned()));
        }
    }

    // E17 fix round 1, review M7: the bench gate's QML function list and the lint script's
    // GCC-only flags come from here, not from copies in the scripts.
    #[test]
    fn qml_benchmarks_and_gcc_only_flags_print_one_per_line() {
        let dir = workspace("pub fn a() {}\n", "");
        fixture::write(
            dir.path(),
            "tests/qml/tst_main.qml",
            "TestCase {\n    name: \"Main\"\n    function benchmark_Main_create() { create(); }\n}\n",
        );
        assert_eq!(
            cli(&["qml-benchmarks".to_owned()], &dir.path().join("x/src")),
            (0, "Main::benchmark_Main_create\n".to_owned(), String::new())
        );
        fixture::write(
            dir.path(),
            "tests/qml/tst_other.qml",
            "TestCase {\n    function benchmark_x() {}\n}\n",
        );
        assert_eq!(
            cli(&["qml-benchmarks".to_owned()], dir.path()),
            (
                2,
                String::new(),
                "qml-benchmarks: tests/qml/tst_other.qml:2: benchmark_x is in a TestCase without a name\n"
                    .to_owned()
            )
        );
        let outside = tempfile::tempdir().unwrap();
        let (code, _, err) = cli(&["qml-benchmarks".to_owned()], outside.path());
        assert_eq!(code, 2);
        assert!(
            err.starts_with("qml-benchmarks: cargo locate-project failed:"),
            "{err}"
        );
        assert_eq!(
            cli(&["gcc-only-flags".to_owned()], outside.path()),
            (0, "-mno-direct-extern-access\n".to_owned(), String::new())
        );
        for extra in ["qml-benchmarks", "gcc-only-flags"] {
            let args = [extra.to_owned(), "x".to_owned()];
            assert_eq!(cli(&args, outside.path()).0, 2);
            assert!(USAGE.contains(extra), "{extra}");
        }
    }

    #[test]
    fn bench_affected_needs_one_base_and_a_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let (code, out, err) = cli(
            &["bench-affected".to_owned(), "HEAD".to_owned()],
            dir.path(),
        );
        assert_eq!((code, out.as_str()), (2, ""));
        assert!(
            err.starts_with("bench-affected: cargo locate-project failed:"),
            "{err}"
        );
        assert_eq!(
            cli(&["bench-affected".to_owned()], dir.path()),
            (2, String::new(), USAGE.to_owned())
        );
        let too_many = ["bench-affected", "HEAD", "HEAD"].map(str::to_owned);
        assert_eq!(cli(&too_many, dir.path()).0, 2);
        assert!(USAGE.contains("bench-affected <base-rev>"));
    }

    #[test]
    fn readonly_gate_reports_ok_and_findings() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("Cargo.toml"), "[workspace]\nmembers = []\n").unwrap();
        std::fs::create_dir_all(dir.path().join("crates/pl-x/src")).unwrap();
        std::fs::write(dir.path().join("crates/pl-x/src/lib.rs"), "pub fn f() {}\n").unwrap();
        assert_eq!(
            cli(&["readonly-gate".to_owned()], dir.path()),
            (0, "readonly-gate ok\n".to_owned(), String::new())
        );
        std::fs::write(
            dir.path().join("crates/pl-x/src/lib.rs"),
            "use reqwest as r;\n",
        )
        .unwrap();
        assert_eq!(
            cli(&["readonly-gate".to_owned()], dir.path()),
            (
                1,
                "READONLY crates/pl-x/src/lib.rs: reqwest-file: identifier `reqwest`\nreadonly-gate FAILED: 1 findings\n".to_owned(),
                String::new()
            )
        );
    }

    #[test]
    fn reserved_commands_exit_2_naming_the_task_that_fills_them() {
        let dir = tempfile::tempdir().unwrap();
        // C11a's commands are real now and start cargo builds: `render::tests` covers them
        // without starting one.
        for (args, task) in [
            (&["gen-library", "--shape", "small"][..], "F2b"),
            (&["perf-report", "r"][..], "F2d"),
        ] {
            let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
            let expected = format!("{}: arrives with Task {task}\n", args[0]);
            assert_eq!(cli(&args, dir.path()), (2, String::new(), expected));
        }
        for command in [
            "readonly-gate",
            "bench-coverage",
            "render-demo",
            "golden [--approve]",
            "calib-scrub <dir>",
            "gen-library",
            "perf-report",
        ] {
            assert!(USAGE.contains(command), "{command}");
        }
    }
}
