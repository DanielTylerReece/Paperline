// SPDX-License-Identifier: AGPL-3.0-or-later
//! Wall time and allocations (divan + AllocProfiler).
use pl_secrets::store::SecretStore;

#[global_allocator]
static ALLOC: divan::AllocProfiler = divan::AllocProfiler::system();

include!("cases.rs");
cases!(divan);

fn main() {
    divan::main();
}
