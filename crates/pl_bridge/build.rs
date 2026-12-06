// SPDX-License-Identifier: AGPL-3.0-or-later
//! Build script: generates the cxx-qt C++ for every bridge file and registers the
//! `Paperline.Bridge` QML module.
use std::path::PathBuf;

use cxx_qt_build::{CxxQtBuilder, QmlModule};

/// Every file with a `#[cxx_qt::bridge]` (cxx-gen refuses a listed file without one). Task E1b
/// (Step 15) adds `canvas`, `device`, `export`, `ffi_core`, `library`, `pairing`, `session`,
/// `settings`, `sync_status` and `thumbs` as it declares their bridges; Task E11 removes
/// `src/canvas_mesh.rs` (the M0 test mesh) from this list.
const BRIDGES: &[&str] = &["src/app_info.rs", "src/canvas_mesh.rs"];

fn main() {
    // The commit shown in About (SET-05). CMake passes it; a plain cargo build says "unknown".
    println!("cargo::rerun-if-env-changed=PAPERLINE_COMMIT");
    let commit = std::env::var("PAPERLINE_COMMIT").unwrap_or_else(|_| "unknown".to_owned());
    println!("cargo::rustc-env=PAPERLINE_COMMIT={commit}");
    let include =
        PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"))
            .join("include");
    for header in ["instance_singleton.h", "qt_helpers.h", "thumb_sink.h"] {
        println!(
            "cargo::rerun-if-changed={}",
            include.join("paperline").join(header).display()
        );
    }
    let builder = CxxQtBuilder::new_qml_module(QmlModule::new("Paperline.Bridge")).qt_module("Qml");
    // SAFETY: the closure only adds an include directory; it changes nothing else about cxx-qt's
    // `cc::Build` (cxx-qt-build 0.10 marks `cc_builder` unsafe for that reason).
    let builder = unsafe {
        builder.cc_builder(move |cc| {
            cc.include(&include);
        })
    };
    builder.files(BRIDGES.iter().copied()).build();
}
