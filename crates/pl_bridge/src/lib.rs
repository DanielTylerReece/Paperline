// SPDX-License-Identifier: AGPL-3.0-or-later
//! The only crate that crosses Rust <-> C++. QObjects are registered in the `Paperline.Bridge`
//! QML module and stay thin; `app_core` owns every thread (spec §5.5); `logic` holds the
//! behaviour the QObjects forward to, tested and benchmarked as plain Rust.
//!
//! `logic` and `notify` live in the Qt-free crate pl-logic (its benchmark binary links no Qt
//! library) and are re-exported here, so `crate::logic::…`, `crate::notify::…`,
//! `pl_bridge::logic::…` and `pl_bridge::notify::…` all name pl-logic's items (E1a split round,
//! controller decision).
pub use pl_logic::{logic, notify};

mod app_core;
pub mod app_info;
mod canvas;
mod canvas_mesh;
mod device;
mod export;
mod ffi_core;
mod library;
mod pairing;
mod session;
mod settings;
mod sync_status;
mod thumbs;
