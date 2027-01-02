// SPDX-License-Identifier: AGPL-3.0-or-later
//! Paperline test support, dev-only (index CA13): the rmfakecloud container, the seeding client
//! (the only code that writes to a server, and only to loopback or a container it started), a
//! fault proxy, synthetic PDFs and an in-process SSH server. Only ever a `[dev-dependencies]`
//! entry (`cargo xtask readonly-gate`).

pub mod cloud;
pub mod fault;
pub mod pdf;
pub mod seed;
pub mod ssh;
