// SPDX-License-Identifier: AGPL-3.0-or-later
//! `cargo xtask render-demo | golden | calib-scrub`: reserved by A1 (index CA26), filled by Task C11a.

/// Runs the command in `args` (its name first): (exit code, stdout, stderr).
pub fn run(args: &[String]) -> (u8, String, String) {
    let command = args.first().map_or("", String::as_str);
    (
        2,
        String::new(),
        format!("{command}: arrives with Task C11a\n"),
    )
}
