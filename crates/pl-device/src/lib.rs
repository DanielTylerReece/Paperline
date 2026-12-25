// SPDX-License-Identifier: AGPL-3.0-or-later
//! Paperline tablet access over Wi-Fi SSH: discovery, a read-only SSH session and backup. M1
//! never writes to the tablet.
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

pub mod backup;
pub mod discover;
pub mod error;
pub mod ssh;
