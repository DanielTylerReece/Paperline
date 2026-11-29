// SPDX-License-Identifier: AGPL-3.0-or-later
//! `cargo xtask`: Paperline repository tooling.
//!
//! `cargo xtask bench-coverage` fails when a function a workspace library crate exposes has no
//! benchmark case and no exemption (spec §16.2). It checks the workspace containing the current
//! directory, found at run time with `cargo locate-project --workspace`. Exit codes: 0 clean,
//! 1 findings (stdout), 2 errors (stderr, after every finding has been collected).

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

/// Runs the command in `args` for the workspace containing `cwd`: (exit code, stdout, stderr).
fn cli(args: &[String], cwd: &Path) -> (u8, String, String) {
    let [command] = args else {
        return usage();
    };
    if command != "bench-coverage" {
        return usage();
    }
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

fn usage() -> (u8, String, String) {
    (
        2,
        String::new(),
        "usage: cargo xtask bench-coverage\n".to_owned(),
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
                "usage: cargo xtask bench-coverage\n".to_owned()
            )
        );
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
