// SPDX-License-Identifier: AGPL-3.0-or-later
//! Paperline formats: lossless readers for the reMarkable document files. Pure: no I/O and no
//! dependency on another workspace crate. Nothing here panics on untrusted input.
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

pub mod crdt;
#[cfg(feature = "fixtures")]
pub mod fixtures;
pub mod ids;
pub mod index;
pub mod json;
pub mod rm;
pub mod rmdoc;
pub mod template;

#[cfg(test)]
mod raw_value_trigger;
