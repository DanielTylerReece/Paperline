// SPDX-License-Identifier: AGPL-3.0-or-later
//! End-to-end read-only acceptance (Task F4 fills this).
//!
//! This file is the test crate's root, so its modules would resolve next to it; the `#[path]` attributes keep them
//! in `tests/acceptance/`, as in `tests/protocol.rs`.

#[path = "acceptance/container.rs"]
mod container;
#[path = "acceptance/dev_account.rs"]
mod dev_account;
