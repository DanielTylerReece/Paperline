// SPDX-License-Identifier: AGPL-3.0-or-later
//! The log capture of `tests/support` under plain `cargo test` (G9). This binary holds ONE test on
//! purpose: it relies on being the only capture in its process, so that before the capture there
//! is exactly the registration the support code makes. Under nextest every test has a process of
//! its own; plain `cargo test` gives each test binary one process, and only a binary of its own
//! keeps another test's subscriber out.

mod support;

use support::Logs;

/// One `pl_sync` debug line from one callsite, whichever thread calls it.
fn probe() {
    tracing::debug!(target: "pl_sync::probe", "probe");
}

#[test]
fn a_callsite_first_reached_on_a_thread_without_a_subscriber_is_still_captured() {
    let logs = Logs::default();
    let _capture = logs.capture_thread();
    // Another test's thread, with no subscriber of its own, reaches the callsite first. Without the
    // interest floor, this capture was then the only dispatcher registered, so tracing-core asked
    // only that thread's default (none: `never`) and cached `never` for the callsite process-wide.
    std::thread::spawn(probe).join().unwrap();
    probe();
    assert_eq!(
        logs.named("probe").len(),
        1,
        "the capture saw its own thread's line, and only that: {:?}",
        logs.all()
    );
}
