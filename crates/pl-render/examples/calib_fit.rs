// SPDX-License-Identifier: AGPL-3.0-or-later
//! `cargo run --release -p pl-render --example calib_fit -- <dir>` (Task C11b, spec §8.5
//! calibration plan): fits every pen drawn in a directory of scrubbed calibration pairs
//! (`<name>.rm` + `<name>.png`, the tablet's rendering at 226 dpi) against the tablet's
//! rendering, up to 300 Nelder–Mead evaluations per pen after the grid search, and prints one
//! row per tool: `| tool | before | grid | after | held-out | threshold | evaluations | pass |`.
//! Only when every pen reaches its held-out threshold does it rewrite
//! `crates/pl-render/pen-models.toml` (of the checkout it was built from) with the fitted values
//! and `version` + 1; otherwise it exits 1 and leaves the file alone. That file is the only copy
//! of the bundled values, so nothing else needs editing: only the render and thumbnail goldens,
//! which show the new pens, are approved again. Exit 2 for a usage error. Takes minutes per pen.

#[path = "../tests/support/calib_tools.rs"]
mod calib_tools;

use std::path::Path;
use std::process::ExitCode;

/// Nelder–Mead evaluations per pen.
const MAX_EVALS: u32 = 300;

fn main() -> ExitCode {
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    let [dir] = args.as_slice() else {
        eprintln!("usage: cargo run --release -p pl-render --example calib_fit -- <dir>");
        return ExitCode::from(2);
    };
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("pen-models.toml");
    let fail = |e: String| {
        eprintln!("calib-fit: {e}");
        ExitCode::from(1)
    };
    let toml = match std::fs::read_to_string(&file) {
        Ok(t) => t,
        Err(e) => return fail(format!("{}: {e}", file.display())),
    };
    let pages = match calib_tools::load_pages(Path::new(dir)) {
        Ok(p) if p.is_empty() => {
            return fail(format!(
                "no calibration pairs in {}",
                Path::new(dir).display()
            ));
        }
        Ok(p) => p,
        Err(e) => return fail(e),
    };
    let fit = match calib_tools::fit_dir(&pages, &toml, MAX_EVALS) {
        Ok(f) => f,
        Err(e) => return fail(e),
    };
    for line in calib_tools::table(&fit.rows) {
        println!("{line}");
    }
    let Some(new) = fit.toml else {
        return fail(format!(
            "not every pen reached its held-out threshold; {} is unchanged",
            file.display()
        ));
    };
    let mut part = file.clone().into_os_string();
    part.push(".part");
    if let Err(e) = std::fs::write(&part, &new).and_then(|()| std::fs::rename(&part, &file)) {
        return fail(format!("{}: {e}", file.display()));
    }
    println!("calib-fit: wrote {}", file.display());
    println!(
        "calib-fit: next, approve the render goldens again (cargo xtask golden --approve) and the \
         thumbnail goldens (PL_THUMB_GOLDEN_APPROVE=1 cargo nextest run -p pl-render --test \
         thumbs -E 'test(thumbnails_match_their_goldens)'), and review the PNGs before committing"
    );
    ExitCode::SUCCESS
}
