// SPDX-License-Identifier: AGPL-3.0-or-later
//! Tests only: the floor under pl-sync's test log captures (G9). One copy for both kinds of test:
//! the lib declares it as `#[cfg(test)] mod test_log`, and `tests/support/mod.rs` includes this file
//! with `#[path]`. Integration test crates are built with `cfg(test)` too, so this file holds no
//! test of its own (it would run in every integration binary; `tests/log_capture.rs` must stay one
//! test): the lib's is in `lib.rs`.
//!
//! tracing-core works out a callsite's interest once, at its first use, and caches it for the whole
//! process until a dispatcher next registers. While a single dispatcher is registered, that first
//! use asks only the calling thread's default: a test thread with no subscriber answers `never`,
//! and the cache then hides the callsite from every capture in the process (a capturing test
//! running beside it under plain `cargo test`, which runs a binary's tests as threads of one
//! process, lost its lines). The floor never goes away, so once a capture exists at least two
//! dispatchers are registered and a registration asks every one of them; it answers `sometimes`,
//! so the cached interest is never `never` and each event asks its own thread's subscriber. It
//! drops the events of threads without a capture.

/// The global subscriber that keeps every callsite's cached interest above `never`.
struct InterestFloor;

impl tracing::Subscriber for InterestFloor {
    fn register_callsite(
        &self,
        _: &'static tracing::Metadata<'static>,
    ) -> tracing::subscriber::Interest {
        tracing::subscriber::Interest::sometimes()
    }
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        false
    }
    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn event(&self, _: &tracing::Event<'_>) {}
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
}

/// Installs the floor as the global default, once per process. Every capture calls this when it is
/// made, before its subscriber is registered. Nothing else in pl-sync's test binaries sets a global
/// default; if something did, the captures would be unprotected, so that fails here.
pub(crate) fn install_interest_floor() {
    static FLOOR: std::sync::Once = std::sync::Once::new();
    FLOOR.call_once(|| {
        tracing::subscriber::set_global_default(InterestFloor)
            .expect("no other global tracing subscriber in pl-sync's test binaries");
    });
}
