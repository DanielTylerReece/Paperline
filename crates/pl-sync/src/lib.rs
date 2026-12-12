// SPDX-License-Identifier: AGPL-3.0-or-later
//! Paperline sync: pairing and auth, the read-only mirror of the server's library, and change
//! notifications. M1 sends no write request: `reqwest` is named only in `http`, which can send
//! only GET and the two token POSTs (`cargo xtask readonly-gate`).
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

pub mod auth;
pub mod engine;
pub mod error;
pub mod http;
pub mod mirror;
pub mod notify;
pub mod server;
pub mod transport;

#[cfg(test)]
mod raw_value_trigger;

/// Tests only: the floor under the unit tests' log captures (G9), the same as `tests/support`'s for
/// the integration tests.
#[cfg(test)]
pub(crate) mod test_log {
    /// tracing-core works out a callsite's interest once, at its first use, and caches it for the
    /// whole process until a dispatcher next registers. While a single dispatcher is registered,
    /// that first use asks only the calling thread's default: a test thread with no subscriber
    /// answers `never`, and the cache then hides the callsite from every capture in the process (a
    /// capturing test running beside it under plain `cargo test` lost its lines). This global
    /// subscriber never goes away, so once a capture exists at least two dispatchers are registered
    /// and a registration asks every one of them; it answers `sometimes`, so the cached interest is
    /// never `never` and each event asks its own thread's subscriber. It drops the events of
    /// threads without a capture.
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

    /// Installs the floor as the global default, once per process. Every unit-test capture calls
    /// this when it is made, before its subscriber is registered. Nothing else in this test binary
    /// sets a global default; if something did, the captures would be unprotected, so that fails.
    pub(crate) fn install_interest_floor() {
        static FLOOR: std::sync::Once = std::sync::Once::new();
        FLOOR.call_once(|| {
            tracing::subscriber::set_global_default(InterestFloor)
                .expect("no other global tracing subscriber in pl-sync's unit tests");
        });
    }

    mod tests {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        /// Counts the events of the threads it is the default of.
        #[derive(Clone, Default)]
        struct Count(Arc<AtomicUsize>);

        impl tracing::Subscriber for Count {
            fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
                true
            }
            fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
                tracing::span::Id::from_u64(1)
            }
            fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
            fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
            fn event(&self, _: &tracing::Event<'_>) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
            fn enter(&self, _: &tracing::span::Id) {}
            fn exit(&self, _: &tracing::span::Id) {}
        }

        fn probe() {
            tracing::debug!("probe");
        }

        /// Deterministic under nextest (the only test in its process, so the capture below is the
        /// only registration besides the floor): without the floor the spawned thread caches
        /// `never` for the probe's callsite and the capture counts 0. Under plain `cargo test`
        /// other captures may be registered too, which can only make it pass.
        #[test]
        fn a_callsite_first_reached_on_a_thread_without_a_subscriber_is_still_captured() {
            super::install_interest_floor();
            let count = Count::default();
            let _capture = tracing::subscriber::set_default(count.clone());
            std::thread::spawn(probe).join().unwrap();
            probe();
            assert_eq!(
                count.0.load(Ordering::SeqCst),
                1,
                "the capture saw its own thread's line, and only that"
            );
        }
    }
}
