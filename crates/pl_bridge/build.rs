// SPDX-License-Identifier: AGPL-3.0-or-later
//! Build script: generates the cxx-qt C++ and registers the `Paperline.Bridge` QML module.
use cxx_qt_build::{CxxQtBuilder, QmlModule};

fn main() {
    CxxQtBuilder::new_qml_module(QmlModule::new("Paperline.Bridge"))
        .qt_module("Qml")
        .files(["src/app_info.rs", "src/canvas_mesh.rs"])
        .build();
}
