// SPDX-License-Identifier: AGPL-3.0-or-later
//! Paperline secrets: a Secret Service client and zeroising secret types. A secret is never
//! written to disk in plain text: without a Secret Service it lives in memory only.

pub mod memory;
mod proxies;
pub mod secret;
pub mod service;
pub mod store;
