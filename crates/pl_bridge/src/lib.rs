// SPDX-License-Identifier: AGPL-3.0-or-later
//! The only crate that crosses Rust <-> C++. QObjects are registered in the `Paperline.Bridge`
//! QML module and stay thin; `app_core` owns every thread (spec §5.5); `logic` holds the
//! behaviour the QObjects forward to, tested and benchmarked as plain Rust.
mod app_core;
pub mod app_info;
mod canvas;
mod canvas_mesh;
mod device;
mod export;
mod ffi_core;
mod library;
pub mod logic;
pub mod notify;
mod pairing;
mod session;
mod settings;
mod sync_status;
mod thumbs;
