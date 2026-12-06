// SPDX-License-Identifier: AGPL-3.0-or-later
//! pl_bridge (`notify`, `logic`): wall time and allocations (divan + AllocProfiler).
use pl_bridge::logic::SettingsAccess;
#[global_allocator]
static ALLOC: divan::AllocProfiler = divan::AllocProfiler::system();

include!("cases.rs");
cases!(divan);

fn main() {
    divan::main();
}
