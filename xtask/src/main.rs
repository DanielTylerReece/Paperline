// SPDX-License-Identifier: AGPL-3.0-or-later
//! `cargo xtask`: Paperline repository tooling.
//!
//! `cargo xtask bench-coverage` fails when a function a workspace library crate exposes has no
//! benchmark case and no exemption (spec §16.2). It checks the workspace containing the current
//! directory, found at run time with `cargo locate-project --workspace`. Exit codes: 0 clean,
//! 1 findings (stdout), 2 errors (stderr, after every finding has been collected).
//!
//! `cargo xtask bench-cases <cases.rs>` prints the cases that file declares, one per line, as
//! gungraun prints their benchmark ids (`gungraun::benches::<case> case`); an empty case list
//! prints nothing. `scripts/bench-gate.sh` checks each run against it. Exit codes: 0, or 2 on an
//! unreadable or malformed file (stderr).

mod bench_cases;
mod coverage;
mod exemptions;
mod public_fns;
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
        [command] if command == "bench-coverage" => bench_coverage(cwd),
        [command, file] if command == "bench-cases" => bench_cases(cwd, file),
        _ => usage(),
    }
}

/// `bench-coverage`, for the workspace containing `cwd`.
fn bench_coverage(cwd: &Path) -> (u8, String, String) {
    match workspace::workspace_root(cwd).and_then(|root| coverage::run(&root)) {
        Ok(report) => {
            let err = report
                .errors
                .iter()
                .map(|e| format!("bench-coverage: {e}\n"))
                .collect();
            (report.exit_code(), report.to_string(), err)
        }
        Err(error) => (2, String::new(), format!("bench-coverage: {error}\n")),
    }
}

/// `bench-cases <cases.rs>`: the declared cases of one crate as gungraun prints them, one per
/// line. The path is read as given (relative to `cwd`), so `scripts/bench-gate.sh` can read the
/// base revision's file with the working tree's xtask, without building in the base checkout.
fn bench_cases(cwd: &Path, file: &str) -> (u8, String, String) {
    let ids = std::fs::read_to_string(cwd.join(file))
        .map_err(|e| e.to_string())
        .and_then(|source| bench_cases::gungraun_ids(&source));
    match ids {
        Ok(ids) => (
            0,
            ids.iter().map(|id| format!("{id}\n")).collect(),
            String::new(),
        ),
        Err(error) => (2, String::new(), format!("bench-cases: {file}: {error}\n")),
    }
}

fn usage() -> (u8, String, String) {
    (
        2,
        String::new(),
        "usage: cargo xtask bench-coverage | cargo xtask bench-cases <cases.rs>\n".to_owned(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coverage::fixture;

    const CASE_A: &str = "a => pl_x::a { setup: (), run: |u: ()| pl_x::a() }";

    fn bench_coverage(cwd: &Path) -> (u8, String, String) {
        cli(&["bench-coverage".to_owned()], cwd)
    }

    #[test]
    fn exits_0_when_every_function_is_benched_even_from_a_subdirectory() {
        let dir = fixture::workspace("pub fn a() {}\n", CASE_A, "");
        let expected = (
            0,
            "bench-coverage ok: 1 public functions checked\n".to_owned(),
            String::new(),
        );
        assert_eq!(bench_coverage(dir.path()), expected);
        assert_eq!(bench_coverage(&dir.path().join("x/src")), expected);
    }

    #[test]
    fn exits_1_on_findings() {
        let dir = fixture::workspace("pub fn a() {}\npub fn b() {}\n", CASE_A, "");
        assert_eq!(
            bench_coverage(dir.path()),
            (
                1,
                "MISSING benchmark: pl_x::b\nbench-coverage FAILED: 2 public functions checked\n"
                    .to_owned(),
                String::new()
            )
        );
    }

    #[test]
    fn exits_2_on_errors_and_prints_them_to_stderr() {
        let dir = fixture::workspace("pub fn a() {}\ninclude!(\"gen.rs\");\n", CASE_A, "");
        let (code, out, err) = bench_coverage(dir.path());
        assert_eq!(code, 2);
        assert_eq!(out, "bench-coverage FAILED: 1 public functions checked\n");
        assert!(
            err.starts_with("bench-coverage: x/src/lib.rs: invocation 1 of macro `include!`"),
            "{err}"
        );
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
        assert_eq!(
            cli(&[], dir.path()),
            (
                2,
                String::new(),
                "usage: cargo xtask bench-coverage | cargo xtask bench-cases <cases.rs>\n"
                    .to_owned()
            )
        );
        assert_eq!(cli(&["bench-cases".to_owned()], dir.path()).0, 2);
        assert_eq!(
            cli(
                &["bench-coverage".to_owned(), "extra".to_owned()],
                dir.path()
            )
            .0,
            2
        );
    }
}
