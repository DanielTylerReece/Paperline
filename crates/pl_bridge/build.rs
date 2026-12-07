// SPDX-License-Identifier: AGPL-3.0-or-later
//! Build script: generates the cxx-qt C++ for every bridge file and registers the
//! `Paperline.Bridge` QML module.
use std::path::PathBuf;

use cxx_qt_build::{CxxQtBuilder, QmlModule};

/// Every file with a `#[cxx_qt::bridge]`. Task E1 creates them all; Task E11 removes
/// `src/canvas_mesh.rs` (the M0 test mesh) from this list.
const BRIDGES: &[&str] = &[
    "src/app_info.rs",
    "src/canvas.rs",
    "src/canvas_mesh.rs",
    "src/device.rs",
    "src/export.rs",
    "src/ffi_core.rs",
    "src/library.rs",
    "src/pairing.rs",
    "src/session.rs",
    "src/settings.rs",
    "src/sync_status.rs",
    "src/thumbs.rs",
];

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
    // The singleton base classes are QObjects with Q_OBJECT (cxx-qt's generated downcast needs it):
    // moc runs over their header and its output is compiled into the bridge.
    let singleton_bases = include.join("paperline").join("instance_singleton.h");
    let builder = CxxQtBuilder::new_qml_module(QmlModule::new("Paperline.Bridge"))
        .qt_module("Qml")
        .cpp_file(singleton_bases);
    // SAFETY: the closure only adds an include directory and turns off one GCC warning; it changes
    // nothing else about cxx-qt's `cc::Build` (cxx-qt-build 0.10 marks `cc_builder` unsafe for that
    // reason).
    let builder = unsafe {
        builder.cc_builder(move |cc| {
            cc.include(&include);
            // A false positive in cxx's generated code: `rust::Vec<T>::Vec()` for a shared struct
            // passes `this` (not yet initialised) as a `const` pointer to the Rust constructor, which
            // GCC 16 reports as -Wmaybe-uninitialized. This build compiles only generated C++ (cxx,
            // cxx-qt, moc) and the inline code of include/paperline/*.h.
            cc.flag_if_supported("-Wno-maybe-uninitialized");
        })
    };
    builder.files(BRIDGES.iter().copied()).build();
}
