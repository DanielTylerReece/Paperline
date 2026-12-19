// SPDX-License-Identifier: AGPL-3.0-or-later
//! `cargo run -p pl-render --example calib_guide -- <out.pdf>` (Task C11b, spec §8.5 calibration
//! plan): writes the pen-calibration box guide (open decision 3 (a) of the M1 list: one page per
//! pen and one per eraser, boxes per width preset and pass, eleven pages) as one PDF, re-opens it
//! to check its page count, and prints the checklist for drawing the same passes freely in a
//! notebook (decision 3 (b), the route the fit uses). Exit 2 for a usage error, 1 when the PDF
//! cannot be written.

#[path = "../tests/support/calib_tools.rs"]
mod calib_tools;

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::AtomicBool;

use pl_render::export::{ExportFormat, ExportJob, FileIdentity, export};
use pl_render::golden::calib::guide_pages;
use pl_render::pens::PenRegistry;
use pl_render::vector::FontSet;

fn main() -> ExitCode {
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    let [out] = args.as_slice() else {
        eprintln!("usage: cargo run -p pl-render --example calib_guide -- <out.pdf>");
        return ExitCode::from(2);
    };
    let pages = guide_pages();
    let count = pages.len();
    let job = ExportJob {
        source_pdf: None,
        password: None,
        keep_password: false,
        pages,
        fonts: FontSet::default(),
        format: ExportFormat::Pdf,
        dest: PathBuf::from(out),
        // The tool's own output from an earlier run.
        replace: FileIdentity::of(Path::new(out)),
    };
    let written = match export(
        &job,
        &PenRegistry::builtin(),
        &|_, _| {},
        &AtomicBool::new(false),
    ) {
        Ok(files) => files,
        Err(e) => {
            eprintln!("calib-guide: {e}");
            return ExitCode::from(1);
        }
    };
    let Some(file) = written.first() else {
        eprintln!("calib-guide: no file was written");
        return ExitCode::from(1);
    };
    let reopened = file
        .path
        .to_str()
        .ok_or_else(|| "the path is not Unicode".to_owned())
        .and_then(|p| mupdf::Document::open(p).map_err(|e| e.to_string()))
        .and_then(|d| d.page_count().map_err(|e| e.to_string()));
    match reopened {
        Ok(n) if usize::try_from(n).is_ok_and(|n| n == count) => {}
        Ok(n) => {
            eprintln!("calib-guide: the guide has {n} pages, not {count}");
            return ExitCode::from(1);
        }
        Err(e) => {
            eprintln!("calib-guide: the written guide does not open: {e}");
            return ExitCode::from(1);
        }
    }
    for line in calib_tools::checklist() {
        println!("{line}");
    }
    println!(
        "calib-guide: {count} pages written to {}",
        file.path.display()
    );
    ExitCode::SUCCESS
}
