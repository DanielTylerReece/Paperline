// SPDX-License-Identifier: AGPL-3.0-or-later
//! Paperline local store: the content-addressed blob cache, the SQLite catalogue, the XDG
//! directories and the settings file. Every call blocks: callers run it on a pool, never on the
//! GUI thread.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )
)]

pub mod blobs;
pub mod catalogue;
pub mod error;
pub(crate) mod fsutil;
pub mod paths;
pub mod settings;
#[doc(hidden)]
pub mod sqlite;
