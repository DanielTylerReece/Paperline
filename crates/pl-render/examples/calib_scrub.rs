// SPDX-License-Identifier: AGPL-3.0-or-later
//! `cargo xtask calib-scrub <dir>` (Task C11b, spec §15.2): makes a directory of calibration pairs
//! (`<name>.rm` + `<name>.png`, the tablet's rendering of the page) safe to commit. Every `.rm`
//! gets the synthetic author ids of contract C0 and is refused if it holds anything but strokes
//! (typed text, highlights, images, a named layer); every `.png` is re-encoded with no ancillary
//! chunk. Any other entry in the directory refuses the whole directory, and nothing is written
//! unless every file can be scrubbed. Prints `calib-scrub: <n> pairs scrubbed`; a refusal prints
//! `calib-scrub: <name>: <reason>` and exits 1; a usage error exits 2.

#[path = "../tests/support/calib_tools.rs"]
mod calib_tools;

use std::path::Path;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    let [dir] = args.as_slice() else {
        eprintln!("usage: cargo xtask calib-scrub <dir>");
        return ExitCode::from(2);
    };
    match calib_tools::scrub_dir(Path::new(dir)) {
        Ok(n) => {
            println!("calib-scrub: {n} pairs scrubbed");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("calib-scrub: {e}");
            ExitCode::from(1)
        }
    }
}
