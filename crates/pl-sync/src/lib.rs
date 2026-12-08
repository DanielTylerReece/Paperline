// SPDX-License-Identifier: AGPL-3.0-or-later
//! Paperline sync: pairing and auth, the read-only mirror of the server's library, and change
//! notifications. M1 sends no write request: `reqwest` is named only in `http`, which can send
//! only GET and the two token POSTs (`cargo xtask readonly-gate`).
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

pub mod auth;
pub mod engine;
pub mod error;
pub mod http;
pub mod mirror;
pub mod notify;
pub mod server;
pub mod transport;

#[cfg(test)]
mod raw_value_trigger;
