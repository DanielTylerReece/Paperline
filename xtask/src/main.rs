// SPDX-License-Identifier: AGPL-3.0-or-later
//! `cargo xtask`: Paperline repository tooling.
//!
//! `cargo xtask bench-coverage` fails when a `pub fn` in a workspace library crate has no
//! benchmark case and no exemption (spec §16.2).

mod bench_cases;
mod coverage;
mod exemptions;
mod public_fns;
mod workspace;

use std::path::Path;
use std::process::ExitCode;

fn main() -> ExitCode {
    let command = std::env::args().nth(1);
    match command.as_deref() {
        Some("bench-coverage") => {
            let root = Path::new(env!("CARGO_MANIFEST_DIR"))
                .parent()
                .expect("xtask lives one level below the workspace root");
            match coverage::run(root) {
                Ok(report) => {
                    print!("{report}");
                    if report.is_clean() {
                        ExitCode::SUCCESS
                    } else {
                        ExitCode::FAILURE
                    }
                }
                Err(error) => {
                    eprintln!("bench-coverage: {error}");
                    ExitCode::from(2)
                }
            }
        }
        _ => {
            eprintln!("usage: cargo xtask bench-coverage");
            ExitCode::from(2)
        }
    }
}
