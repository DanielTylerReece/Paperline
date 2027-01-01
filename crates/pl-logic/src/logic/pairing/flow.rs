// SPDX-License-Identifier: AGPL-3.0-or-later
//! The pairing a `PairingController` asked for ([`PairFlow`]) and the last known pairing
//! `SyncStatus` keeps ([`PairedCache`]): the two decisions the bridge objects make about time and
//! engines, kept here so they are tested.
//!
//! A pairing ends on every path: the engine's answer (`Paired`, `PairFailed`, `Sync10Refused`; a
//! job lost or a pairing an unpair overtook is `PairFailed(Other(0))`), the engine being replaced or
//! stopped (it aborts a running pairing without an event), or [`PAIR_TIMEOUT`] (a command the
//! engine's full queue dropped). An answer that arrives after the timeout still ends the pairing.
use std::time::Duration;

use crossbeam_channel::Receiver;
use pl_sync::engine::SyncEvent;

use super::pair_view;

/// How long a pairing may wait for the engine's answer before the controller says it failed: two
/// token requests of at most a minute each (pl-sync's 30 s connect and read timeouts) and a keyring
/// write, with room for an unlock prompt.
pub const PAIR_TIMEOUT: Duration = Duration::from_secs(180);

/// What the controller shows for a pairing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairOutcome {
    /// `pairState`: `paired`, `codeRejected`, `sync10` or `error`.
    pub state: &'static str,
    /// `pairMessage`: a message id, or "".
    pub message: &'static str,
    /// The rejected certificate's SHA-256 for a TLS failure (the screen offers to trust it), else "".
    pub fingerprint: String,
}

impl PairOutcome {
    fn failed(message: &'static str) -> PairOutcome {
        PairOutcome {
            state: "error",
            message,
            fingerprint: String::new(),
        }
    }
}

/// The pairing outcome a sync event reports: `Paired`, `PairFailed` (with the certificate's
/// fingerprint for a TLS failure) and `Sync10Refused`; `None` for every other event.
pub fn pair_outcome(event: &SyncEvent) -> Option<PairOutcome> {
    match event {
        SyncEvent::Paired(_) => Some(PairOutcome {
            state: "paired",
            message: "",
            fingerprint: String::new(),
        }),
        SyncEvent::PairFailed(error) => {
            let (state, message) = pair_view(error);
            let fingerprint = match error {
                pl_sync::engine::PairError::TlsUntrusted { fingerprint_sha256 } => {
                    fingerprint_sha256.clone()
                }
                _ => String::new(),
            };
            Some(PairOutcome {
                state,
                message,
                fingerprint,
            })
        }
        SyncEvent::Sync10Refused => Some(PairOutcome {
            state: "sync10",
            message: "sync10",
            fingerprint: String::new(),
        }),
        _ => None,
    }
}

/// What to do with a code ([`PairFlow::begin`], [`PairFlow::restarted`]).
#[derive(Debug, PartialEq, Eq)]
pub enum PairStep {
    /// Send `code` to the engine now (`pairState` "pairing"); a timeout for `seq` starts.
    Send {
        /// The code.
        code: String,
        /// The pairing's number, for [`PairFlow::lapse`].
        seq: u64,
    },
    /// The server is being switched: the code waits for the new engine (`pairState` "pairing").
    Wait,
    /// No engine to pair with: show this.
    Fail(PairOutcome),
}

/// Where a pairing stands.
#[derive(Debug, Default)]
enum Phase {
    /// No pairing.
    #[default]
    Idle,
    /// A code waits for a restart this object asked for.
    Waiting(String),
    /// A code went to the engine with this event channel.
    Sent {
        engine: Receiver<SyncEvent>,
        seq: u64,
    },
    /// As `Sent`, past [`PAIR_TIMEOUT`]: shown as failed; a late answer still ends it.
    Lapsed { engine: Receiver<SyncEvent> },
}

/// The pairing a `PairingController` asked for. Engines are told apart by their event channel.
#[derive(Debug, Default)]
pub struct PairFlow {
    phase: Phase,
    seq: u64,
}

impl PairFlow {
    /// No pairing.
    pub fn new() -> PairFlow {
        PairFlow::default()
    }

    /// A complete `code` to pair with. While this object's server change is restarting the engine,
    /// the code waits for the new engine; otherwise it goes to `engine` (the running engine's event
    /// channel), or fails with `noServer` when none runs. A pairing still running is replaced.
    pub fn begin(
        &mut self,
        code: String,
        restarting: bool,
        engine: Option<&Receiver<SyncEvent>>,
    ) -> PairStep {
        if restarting {
            self.phase = Phase::Waiting(code);
            return PairStep::Wait;
        }
        self.send(code, engine)
    }

    fn send(&mut self, code: String, engine: Option<&Receiver<SyncEvent>>) -> PairStep {
        match engine {
            Some(engine) => {
                self.seq = self.seq.wrapping_add(1);
                self.phase = Phase::Sent {
                    engine: engine.clone(),
                    seq: self.seq,
                };
                PairStep::Send {
                    code,
                    seq: self.seq,
                }
            }
            None => {
                self.phase = Phase::Idle;
                PairStep::Fail(PairOutcome::failed("noServer"))
            }
        }
    }

    /// A restart finished: a waiting code goes to the engine now running once no restart of this
    /// object is pending (`restarting` false). `None` when nothing waits.
    pub fn restarted(
        &mut self,
        restarting: bool,
        engine: Option<&Receiver<SyncEvent>>,
    ) -> Option<PairStep> {
        if restarting {
            return None;
        }
        match std::mem::take(&mut self.phase) {
            Phase::Waiting(code) => Some(self.send(code, engine)),
            other => {
                self.phase = other;
                None
            }
        }
    }

    /// The running engine (`None`: none). A pairing sent to another engine has ended without an
    /// answer (a replaced or stopped engine aborts it silently): it fails with `pairError`.
    pub fn engine_now(&mut self, engine: Option<&Receiver<SyncEvent>>) -> Option<PairOutcome> {
        let sent_to = match &self.phase {
            Phase::Sent { engine, .. } | Phase::Lapsed { engine } => engine,
            Phase::Idle | Phase::Waiting(_) => return None,
        };
        if engine.is_some_and(|now| now.same_channel(sent_to)) {
            return None;
        }
        let lapsed = matches!(self.phase, Phase::Lapsed { .. });
        self.phase = Phase::Idle;
        // A lapsed pairing already shows its failure.
        (!lapsed).then(|| PairOutcome::failed("pairError"))
    }

    /// The engine reported a pairing outcome ([`pair_outcome`]): it ends the pairing this object
    /// sent (also after its timeout). `None` when this object is not pairing: the engine also
    /// reports the account behind a stored pairing, and each account it switches to (`Paired`,
    /// and for a sync 1.0 account `Sync10Refused` after it), which is not a new pairing.
    pub fn outcome(&mut self, outcome: PairOutcome) -> Option<PairOutcome> {
        match self.phase {
            Phase::Sent { .. } | Phase::Lapsed { .. } => {
                self.phase = Phase::Idle;
                Some(outcome)
            }
            Phase::Idle | Phase::Waiting(_) => None,
        }
    }

    /// [`PAIR_TIMEOUT`] passed for pairing `seq`: if it still waits for the engine, it shows as
    /// failed (`pairError`); a later answer still ends it.
    pub fn lapse(&mut self, seq: u64) -> Option<PairOutcome> {
        match std::mem::take(&mut self.phase) {
            Phase::Sent { engine, seq: sent } if sent == seq => {
                self.phase = Phase::Lapsed { engine };
                Some(PairOutcome::failed("pairError"))
            }
            other => {
                self.phase = other;
                None
            }
        }
    }

    /// The server changed: a pairing for the previous one is dropped (a waiting code is not sent).
    pub fn cancel(&mut self) {
        self.phase = Phase::Idle;
    }
}

/// The last known pairing (`sync.paired`) as `SyncStatus` sees it: its own write until the
/// settings snapshot holds it, so a drain before the settings actor applies the write neither reads
/// the old value nor writes it again.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct PairedCache {
    written: Option<bool>,
}

impl PairedCache {
    /// Nothing written yet.
    pub fn new() -> PairedCache {
        PairedCache::default()
    }

    /// The last known pairing, given the value the settings hold now.
    pub fn known(&mut self, stored: bool) -> bool {
        if self.written == Some(stored) {
            self.written = None;
        }
        self.written.unwrap_or(stored)
    }

    /// The settings actor took a write of `value`.
    pub fn wrote(&mut self, value: bool) {
        self.written = Some(value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pl_sync::auth::AccountInfo;
    use pl_sync::engine::PairError;

    fn channel() -> Receiver<SyncEvent> {
        crossbeam_channel::bounded::<SyncEvent>(1).1
    }

    fn paired() -> PairOutcome {
        pair_outcome(&SyncEvent::Paired(AccountInfo {
            account_id: "reader".into(),
            scopes: vec![],
            sync15: true,
            level: None,
            expires_ms: 0,
        }))
        .unwrap()
    }

    fn failed(message: &'static str) -> PairOutcome {
        PairOutcome {
            state: "error",
            message,
            fingerprint: String::new(),
        }
    }

    #[test]
    fn only_pairing_events_are_outcomes_and_a_tls_failure_keeps_its_fingerprint() {
        assert_eq!(paired().state, "paired");
        assert_eq!(
            pair_outcome(&SyncEvent::PairFailed(PairError::CodeRejected)),
            Some(PairOutcome {
                state: "codeRejected",
                message: "codeRejected",
                fingerprint: String::new()
            })
        );
        assert_eq!(
            pair_outcome(&SyncEvent::PairFailed(PairError::TlsUntrusted {
                fingerprint_sha256: "ab".repeat(32)
            })),
            Some(PairOutcome {
                state: "error",
                message: "probeTls",
                fingerprint: "ab".repeat(32)
            })
        );
        assert_eq!(
            pair_outcome(&SyncEvent::Sync10Refused).map(|o| (o.state, o.message)),
            Some(("sync10", "sync10"))
        );
        for other in [
            SyncEvent::Unpaired,
            SyncEvent::Offline,
            SyncEvent::Progress,
            SyncEvent::VerifyFailed,
        ] {
            assert_eq!(pair_outcome(&other), None);
        }
    }

    #[test]
    fn a_sent_pairing_ends_with_the_engines_answer_and_only_a_requested_one_counts() {
        let engine = channel();
        let mut flow = PairFlow::new();
        assert_eq!(
            flow.outcome(paired()),
            None,
            "the report of a stored pairing's account or of an account switched to"
        );
        let PairStep::Send { code, .. } = flow.begin("abcd1234".into(), false, Some(&engine))
        else {
            panic!("sent");
        };
        assert_eq!(code, "abcd1234");
        assert_eq!(flow.engine_now(Some(&engine)), None, "same engine");
        assert_eq!(flow.outcome(paired()), Some(paired()));
        assert_eq!(flow.outcome(paired()), None, "once");
        // A job lost, or a pairing an unpair overtook: pl-sync's PairFailed(Other(0)).
        flow.begin("abcd1234".into(), false, Some(&engine));
        let lost = pair_outcome(&SyncEvent::PairFailed(PairError::Other(0))).unwrap();
        assert_eq!(flow.outcome(lost.clone()), Some(lost));
    }

    #[test]
    fn no_engine_fails_at_once() {
        let mut flow = PairFlow::new();
        assert_eq!(
            flow.begin("abcd1234".into(), false, None),
            PairStep::Fail(failed("noServer"))
        );
        assert_eq!(flow.outcome(paired()), None);
    }

    #[test]
    fn a_pairing_whose_engine_was_replaced_or_stopped_fails() {
        let (first, second) = (channel(), channel());
        let mut flow = PairFlow::new();
        flow.begin("abcd1234".into(), false, Some(&first));
        assert_eq!(flow.engine_now(Some(&second)), Some(failed("pairError")));
        assert_eq!(flow.engine_now(Some(&second)), None, "once");
        assert_eq!(flow.outcome(paired()), None, "ended");
        flow.begin("abcd1234".into(), false, Some(&second));
        assert_eq!(flow.engine_now(None), Some(failed("pairError")), "stopped");
    }

    #[test]
    fn a_code_waits_for_a_server_switch_then_goes_to_the_new_engine() {
        let engine = channel();
        let mut flow = PairFlow::new();
        assert_eq!(flow.begin("abcd1234".into(), true, None), PairStep::Wait);
        assert_eq!(
            flow.engine_now(None),
            None,
            "a waiting code has no engine yet"
        );
        assert_eq!(
            flow.restarted(true, Some(&engine)),
            None,
            "another restart is pending"
        );
        let Some(PairStep::Send { code, .. }) = flow.restarted(false, Some(&engine)) else {
            panic!("sent after the restarts");
        };
        assert_eq!(code, "abcd1234");
        assert_eq!(flow.restarted(false, Some(&engine)), None, "sent once");
        assert_eq!(flow.outcome(paired()), Some(paired()));
        flow.begin("abcd1234".into(), true, None);
        assert_eq!(
            flow.restarted(false, None),
            Some(PairStep::Fail(failed("noServer"))),
            "the switch left no engine"
        );
    }

    #[test]
    fn a_pairing_past_its_timeout_shows_failed_but_a_late_answer_still_ends_it() {
        let engine = channel();
        let mut flow = PairFlow::new();
        let PairStep::Send { seq, .. } = flow.begin("abcd1234".into(), false, Some(&engine)) else {
            panic!("sent");
        };
        assert_eq!(
            flow.lapse(seq.wrapping_add(1)),
            None,
            "another pairing's timer"
        );
        assert_eq!(flow.lapse(seq), Some(failed("pairError")));
        assert_eq!(flow.lapse(seq), None, "once");
        assert_eq!(
            flow.outcome(paired()),
            Some(paired()),
            "the keyring prompt was answered late"
        );
        // A lapsed pairing whose engine then goes is not reported twice.
        let PairStep::Send { seq, .. } = flow.begin("abcd1234".into(), false, Some(&engine)) else {
            panic!("sent");
        };
        flow.lapse(seq);
        assert_eq!(flow.engine_now(None), None);
        assert_eq!(flow.outcome(paired()), None, "ended");
    }

    #[test]
    fn a_server_change_drops_a_pairing() {
        let engine = channel();
        let mut flow = PairFlow::new();
        flow.begin("abcd1234".into(), true, None);
        flow.cancel();
        assert_eq!(
            flow.restarted(false, Some(&engine)),
            None,
            "the waiting code is not sent"
        );
        flow.begin("abcd1234".into(), false, Some(&engine));
        flow.cancel();
        assert_eq!(flow.outcome(paired()), None);
    }

    #[test]
    fn the_cached_pairing_is_the_own_write_until_the_settings_hold_it() {
        let mut cache = PairedCache::new();
        assert!(!cache.known(false));
        cache.wrote(true);
        assert!(cache.known(false), "written, not applied yet");
        assert!(cache.known(true), "applied");
        assert!(!cache.known(false), "the write is forgotten once applied");
        cache.wrote(false);
        assert!(!cache.known(true));
        assert!(!cache.known(false));
        assert!(cache.known(true));
    }
}
