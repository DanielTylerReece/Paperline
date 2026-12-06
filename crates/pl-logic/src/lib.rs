// SPDX-License-Identifier: AGPL-3.0-or-later
//! The behaviour behind the bridge QObjects, as plain Rust with no Qt in its dependency tree:
//! `logic` (one module per QObject, plus `SettingsAccess`) and `notify` (the coalescing path from
//! worker threads to a QObject). `pl_bridge` re-exports both modules, so their paths are also
//! `pl_bridge::logic::…` and `pl_bridge::notify::…`. Benchmarked in `benches/cases.rs`.
pub mod logic;
pub mod notify;
