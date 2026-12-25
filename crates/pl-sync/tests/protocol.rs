// SPDX-License-Identifier: AGPL-3.0-or-later
//! Protocol suite (spec §15.5), Task B7. Every test is #[ignore]d and calls
//! `require_protocol_env()`: run it with scripts/protocol-tests.sh.
//!
//! This file is the test crate's root, so its modules would resolve next to it (`tests/common.rs`, which
//! cargo would build as a test target of its own); the `#[path]` attributes keep them in `tests/protocol/`.

#[path = "protocol/common.rs"]
mod common;
#[path = "protocol/container.rs"]
mod container;
#[path = "protocol/dev_account.rs"]
mod dev_account;
#[path = "protocol/perf.rs"]
mod perf;
#[path = "protocol/readonly.rs"]
mod readonly;
