// SPDX-License-Identifier: AGPL-3.0-or-later
//! Optional compatibility check against third-party published test corpora (spec §15.2, §20 #28): the rmscene and
//! rmc test files (MIT), fetched at pinned commits by CI's `corpora` job and never committed. Ignored unless run
//! with `--ignored` and PAPERLINE_CORPORA_DIR naming the directory. Every v6 file must parse, re-encode byte for
//! byte and build its scene; a file of an older format version must be refused with an error, never a panic.

use std::path::{Path, PathBuf};

use pl_format::rm::file::{HEADER, RmFile};

fn rm_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .expect("readable corpus directory")
        .map(|e| e.expect("directory entry").path())
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            rm_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rm") {
            out.push(path);
        }
    }
}

#[test]
#[ignore = "needs PAPERLINE_CORPORA_DIR (CI job `corpora`)"]
fn third_party_v6_files_round_trip_and_older_files_are_refused() {
    let dir = std::env::var_os("PAPERLINE_CORPORA_DIR")
        .expect("set PAPERLINE_CORPORA_DIR to the fetched corpora");
    let mut files = Vec::new();
    rm_files(Path::new(&dir), &mut files);
    assert!(
        !files.is_empty(),
        "no .rm files under PAPERLINE_CORPORA_DIR"
    );
    let (mut v6, mut older) = (0_u32, 0_u32);
    let mut failures = Vec::new();
    for path in &files {
        let bytes = std::fs::read(path).expect("readable .rm file");
        let name = path
            .strip_prefix(&dir)
            .unwrap_or(path)
            .display()
            .to_string();
        if bytes.starts_with(HEADER) {
            v6 += 1;
            match RmFile::parse(&bytes) {
                Ok(file) => {
                    if file.encode() != bytes {
                        failures.push(format!("{name}: re-encoding differs"));
                    }
                    if let Err(e) = file.scene() {
                        failures.push(format!("{name}: scene: {e}"));
                    }
                }
                Err(e) => failures.push(format!("{name}: parse: {e}")),
            }
        } else {
            older += 1;
            if RmFile::parse(&bytes).is_ok() {
                failures.push(format!("{name}: a file without the v6 header was accepted"));
            }
        }
    }
    println!(
        "corpora: {v6} v6 files, {older} older files, {} failures",
        failures.len()
    );
    assert!(failures.is_empty(), "{failures:#?}");
}
