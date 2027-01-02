// SPDX-License-Identifier: AGPL-3.0-or-later
//! `PairingController` (contract C7 + CR-E1-4): server choice, probe, CA trust and the one-time-code
//! pairing. Thin shell over `logic::pairing` (Task E4).
//!
//! **Order.** Settings writes happen on the GUI thread, in call order (an O(1) enqueue on the
//! settings actor), and are decided against the choice this object last stored, not against the
//! actor's snapshot, which can lag. Only the engine restart runs on the background pool: it waits
//! for the writes enqueued before it and re-reads the settings, and the last restart to run wins, so
//! the server shown, the server stored and the engine agree whatever the pool's size. The CA file
//! is read and copied on the pool; its settings write comes back here. The probe runs on the
//! runtime. A probe answer older than the last `setServer`/`probe` is dropped; a pairing ends on
//! every path (`logic::pairing::flow`).
//!
//! **Invariant.** The server and the CA change through this object (E8 included). Another writer
//! (a hand-edited file, a test seam) is followed, not ignored: once every write of this object is in
//! the settings snapshot (its `WriteTracker` settled), a server or CA path the settings name that
//! differs from the one this object stored is shown instead and logged; and a choice is skipped as
//! unchanged only when both this object's last write and the settings name it.
use core::pin::Pin;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use cxx_qt::{CxxQtType, Threading};
use cxx_qt_lib::QString;
use pl_sync::engine::SyncHandle;

use crate::app_core::{self, Core, seams};
use crate::logic::SettingsAccess;
use crate::logic::pairing::flow::{PAIR_TIMEOUT, PairFlow, PairOutcome, PairStep};
use crate::logic::pairing::{self, ServerChoice, ca};
use crate::logic::shortcuts::{MAX_SETTING_BYTES, WriteTracker};
use crate::notify::GuiNotifier;

// The parent type of the constructor below (cxx-qt declares it in the bridge; its constructor
// declaration is expanded in this module).
use qobject::QObject;

#[cxx_qt::bridge]
pub mod qobject {
    unsafe extern "C++" {
        include!("cxx-qt-lib/qstring.h");
        /// Qt's string type.
        type QString = cxx_qt_lib::QString;
    }

    unsafe extern "C++Qt" {
        include!("paperline/instance_singleton.h");
        /// `paperline::bridge::PairingControllerBase`: a QObject with Q_OBJECT, derived from
        /// `paperline::InstanceSingleton<PairingController>`.
        #[qobject]
        #[namespace = "paperline::bridge"]
        type PairingControllerBase;
    }

    #[namespace = "paperline::bridge"]
    extern "RustQt" {
        #[qobject]
        #[qml_element]
        #[qml_singleton]
        #[base = PairingControllerBase]
        #[qproperty(QString, server_kind, cxx_name = "serverKind", READ, NOTIFY)]
        #[qproperty(QString, server_url, cxx_name = "serverUrl", READ, NOTIFY)]
        #[qproperty(QString, probe_state, cxx_name = "probeState", READ, NOTIFY)]
        #[qproperty(QString, probe_message, cxx_name = "probeMessage", READ, NOTIFY)]
        #[qproperty(QString, tls_fingerprint, cxx_name = "tlsFingerprint", READ, NOTIFY)]
        #[qproperty(QString, ca_fingerprint, cxx_name = "caFingerprint", READ, NOTIFY)]
        #[qproperty(QString, pair_state, cxx_name = "pairState", READ, NOTIFY)]
        #[qproperty(QString, pair_message, cxx_name = "pairMessage", READ, NOTIFY)]
        #[qproperty(bool, plain_http, cxx_name = "plainHttp", READ, NOTIFY)]
        type PairingController = super::PairingControllerRust;

        /// Chooses the server (`kind` official or rmfakecloud, `url` for a self-hosted one).
        #[qinvokable]
        #[cxx_name = "setServer"]
        fn set_server(self: Pin<&mut PairingController>, kind: &QString, url: &QString);
        /// Probes the chosen server.
        #[qinvokable]
        fn probe(self: Pin<&mut PairingController>);
        /// Trusts the CA certificate at `path` for the self-hosted server.
        #[qinvokable]
        #[cxx_name = "trustCa"]
        fn trust_ca(self: Pin<&mut PairingController>, path: &QString);
        /// Pairs with the one-time code.
        #[qinvokable]
        fn pair(self: Pin<&mut PairingController>, code: &QString);
        /// The code as the server expects it (pasted text cleaned up).
        #[qinvokable]
        #[cxx_name = "normalizeCode"]
        fn normalize_code(self: &PairingController, text: &QString) -> QString;
        /// Pairing succeeded.
        #[qsignal]
        fn paired(self: Pin<&mut PairingController>);
    }

    impl cxx_qt::Threading for PairingController {}
    // The one constructor takes the parent (BridgeInstances passes nullptr). Not
    // `impl cxx_qt::Initialize` (a default constructor): Qt 6.12 builds a default-constructible
    // QML singleton with `new T` and never calls the inherited `InstanceSingleton::create`.
    impl cxx_qt::Constructor<(*mut QObject,), BaseArguments = (*mut QObject,)> for PairingController {}
}

/// What reaches `drain_gui` from other threads. The sync hub's store subscription only pokes: it
/// wakes the drain when an engine starts or stops, so a pairing sent to a replaced engine ends.
enum PairMsg {
    /// A probe finished: its epoch and `(probeState, message id, tls fingerprint)`.
    Probe {
        epoch: u64,
        state: &'static str,
        message: &'static str,
        fingerprint: String,
    },
    /// `trustCa` copied the certificate: its fingerprint, the copy's path, and whether the copy's
    /// bytes were written now (then the engine reloads it even under an unchanged path).
    CaStored {
        fingerprint: String,
        path: String,
        written: bool,
    },
    /// `trustCa` refused the file: a message id (`ca::trust_ca_file`).
    CaRefused(&'static str),
    /// The configured CA's fingerprint, read at start.
    CaLoaded(String),
    /// The engine reported a pairing outcome.
    Pair(PairOutcome),
    /// A restart this object asked for finished.
    Restarted,
    /// `PAIR_TIMEOUT` passed for this pairing.
    PairTimeout(u64),
}

/// Rust state behind `PairingController`.
#[derive(Default)]
pub struct PairingControllerRust {
    server_kind: QString,
    server_url: QString,
    probe_state: QString,
    probe_message: QString,
    tls_fingerprint: QString,
    ca_fingerprint: QString,
    pair_state: QString,
    pair_message: QString,
    plain_http: bool,
    /// Wakes `drain_gui` with probe, CA, restart and pairing answers.
    notifier: Option<GuiNotifier<PairMsg>>,
    /// Counts `setServer`, `probe` and CA refusals; a probe answer of an older epoch is dropped.
    probe_epoch: u64,
    /// The server this object last stored, found stored at start, or followed from another writer
    /// (module doc, "Invariant"): what is shown.
    issued: Option<ServerChoice>,
    /// The CA file this object last stored in `server.ca_path` (or found or followed there).
    ca_path: Option<String>,
    /// This object's settings writes, published by the settings actor's listener: settled once all
    /// of them are in the snapshot, which is when another writer's change can be told apart.
    writes: WriteTracker,
    /// Engine restarts this object asked for that have not finished (a code waits for them).
    restarts: Arc<AtomicUsize>,
    /// The pairing this object asked for.
    flow: PairFlow,
    /// Which of [`SEAM_FIELDS`] a test's override shows now (never set outside tests).
    seam_shown: [bool; 5],
}

/// A `QString` property's storage in `PairingControllerRust`.
type Field<T> = fn(&mut PairingControllerRust) -> &mut T;
/// A property's NOTIFY signal.
type Changed = fn(Pin<&mut qobject::PairingController>);

/// The fields `Seams.pairing(json)` may set (tests only), in the order of [`seam_texts`], each with
/// the value it rests at: the two states and the texts beside them.
const SEAM_FIELDS: [(&str, &str); 5] = [
    ("probeState", "idle"),
    ("probeMessage", ""),
    ("tlsFingerprint", ""),
    ("pairState", "idle"),
    ("pairMessage", ""),
];
/// The values of `probeState` and `pairState`.
const PROBE_STATES: [&str; 6] = [
    "idle",
    "probing",
    "ok",
    "tls",
    "unreachable",
    "notRmfakecloud",
];
const PAIR_STATES: [&str; 6] = [
    "idle",
    "pairing",
    "paired",
    "codeRejected",
    "sync10",
    "error",
];
/// The longest fingerprint a test override shows.
const MAX_SEAM_FINGERPRINT: usize = 256;

/// The longest `kind` argument read (the two kinds are 11 and 8 bytes).
const MAX_KIND_UNITS: usize = 16;
/// The longest CA path read (Linux `PATH_MAX`).
const MAX_PATH_UNITS: usize = 4096;
/// How the CA file is opened: a FIFO or terminal swapped in after the stat is refused instead of
/// blocking a pool thread or becoming the controlling terminal (`ca` module).
const CA_OPEN_FLAGS: i32 = libc::O_NONBLOCK | libc::O_NOCTTY;

impl qobject::PairingController {
    /// Checks the choice and, when it differs from the server shown, stores it (here, in call
    /// order), shows it and restarts the engine on the background pool. A refused choice changes
    /// nothing but the probe line ("Choose a server first."); the same choice again changes
    /// nothing but that refusal, which it clears, so a running pairing goes on.
    fn set_server(mut self: Pin<&mut Self>, kind: &QString, url: &QString) {
        let Some(core) = app_core::current() else {
            return;
        };
        let choice = (qstring_len(kind) <= MAX_KIND_UNITS && qstring_len(url) <= MAX_SETTING_BYTES)
            .then(|| pairing::choose_server(&String::from(kind), &String::from(url)).ok())
            .flatten();
        let Some(choice) = choice else {
            self.as_mut().refuse_server();
            return;
        };
        // The server shown changes (and a pairing with the previous one is dropped) only for another
        // server; the same one is written again when the settings do not name it yet or any more.
        let other = !self
            .issued
            .as_ref()
            .is_some_and(|last| pairing::same_server(last, &choice));
        // The server shown is chosen again after a refused choice: "Choose a server first." is over.
        if !other && qstring_is(&self.probe_message, "noServer") {
            self.as_mut().set_text("idle", Self::probe_state_field());
            self.as_mut().set_text("", Self::probe_message_field());
        }
        let mut issued = self.issued.clone();
        match store_server(&core.settings, &self.writes, &mut issued, &choice) {
            Stored::Unchanged => return,
            Stored::Dropped => {
                tracing::warn!("the server choice was not stored: the settings queue is full");
                return;
            }
            Stored::Written => {}
        }
        if !other {
            self.restart_engine(&core);
            return;
        }
        self.as_mut().rust_mut().issued = issued;
        self.as_mut().rust_mut().flow.cancel();
        self.as_mut().next_probe_epoch();
        self.as_mut()
            .set_text(choice.kind, Self::server_kind_field());
        self.as_mut()
            .set_text(&choice.url, Self::server_url_field());
        self.as_mut().put(
            choice.plain_http,
            |r| &mut r.plain_http,
            Self::plain_http_changed,
        );
        self.as_mut().set_text("idle", Self::probe_state_field());
        self.as_mut().set_text("", Self::probe_message_field());
        self.as_mut().set_text("", Self::tls_fingerprint_field());
        // A pairing with the previous server is moot (its engine stops).
        self.as_mut().set_text("idle", Self::pair_state_field());
        self.as_mut().set_text("", Self::pair_message_field());
        self.restart_engine(&core);
    }

    /// Probes the server shown (rmfakecloud's `/health`, with the CA this object knows; the
    /// official cloud is not probed), on the runtime.
    fn probe(mut self: Pin<&mut Self>) {
        let Some(core) = app_core::current() else {
            return;
        };
        let Some(sender) = self.notifier.as_ref().map(GuiNotifier::sender) else {
            return;
        };
        let Ok(choice) = pairing::choose_server(
            &String::from(&self.server_kind),
            &String::from(&self.server_url),
        ) else {
            self.as_mut().refuse_server();
            return;
        };
        let epoch = self.as_mut().next_probe_epoch();
        self.as_mut().set_text("probing", Self::probe_state_field());
        self.as_mut().set_text("", Self::probe_message_field());
        self.as_mut().set_text("", Self::tls_fingerprint_field());
        let ca_path = self.ca_path.clone();
        core.rt.spawn(async move {
            let ca = match ca_path {
                Some(path) => tokio::task::spawn_blocking(move || {
                    ca::ca_bytes(Path::new(&path), CA_OPEN_FLAGS)
                })
                .await
                .ok()
                .flatten(),
                None => None,
            };
            let (state, message, fingerprint) = pairing::probe_server(&choice, ca).await;
            sender.send(PairMsg::Probe {
                epoch,
                state,
                message,
                fingerprint,
            });
        });
    }

    /// Trusts the CA file at `path`: on the background pool it is read (at most 64 KiB), required
    /// to hold one certificate and copied to `<config>/ca/<fingerprint>.pem`; then, here, named in
    /// `server.ca_path`, the engine restarts with it and the server is probed again. A refusal says
    /// why (`caNotAFile`, `caTooLarge`, `caMultiple`, …).
    fn trust_ca(mut self: Pin<&mut Self>, path: &QString) {
        let Some(core) = app_core::current() else {
            return;
        };
        let Some(sender) = self.notifier.as_ref().map(GuiNotifier::sender) else {
            return;
        };
        if qstring_len(path) > MAX_PATH_UNITS {
            tracing::warn!(kind = "caUnreadable", "the CA certificate was not trusted");
            self.as_mut().ca_refused("caUnreadable");
            return;
        }
        let source = PathBuf::from(String::from(path));
        let ca_dir = core.paths.config.join("ca");
        core.background.spawn(move || {
            let answer =
                ca::trust_ca_file(&source, &ca_dir, CA_OPEN_FLAGS).and_then(
                    |trusted| match trusted.path.to_str() {
                        Some(path) => Ok(PairMsg::CaStored {
                            fingerprint: trusted.fingerprint,
                            path: path.to_owned(),
                            written: trusted.written,
                        }),
                        None => Err("caNotStored"),
                    },
                );
            sender.send(answer.unwrap_or_else(|kind| {
                tracing::warn!(kind, "the CA certificate was not trusted");
                PairMsg::CaRefused(kind)
            }));
        });
    }

    /// Pairs with the code. An incomplete code is answered here; while this object's server change
    /// restarts the engine the code waits for the new engine; with no engine it fails.
    fn pair(mut self: Pin<&mut Self>, code: &QString) {
        let code = pairing::normalize_code(&bounded_code(code));
        if !pairing::code_complete(&code) {
            self.as_mut().set_text("idle", Self::pair_state_field());
            self.as_mut()
                .set_text("codeIncomplete", Self::pair_message_field());
            return;
        }
        let Some(core) = app_core::current() else {
            return;
        };
        let handle = core.sync.handle();
        let engine = handle.as_ref().map(SyncHandle::events);
        let restarting = self.restarts.load(Ordering::SeqCst) > 0;
        let step = self
            .as_mut()
            .rust_mut()
            .flow
            .begin(code, restarting, engine.as_ref());
        self.as_mut().take_step(&core, handle.as_ref(), step);
    }

    /// The code as the server expects it.
    fn normalize_code(&self, text: &QString) -> QString {
        QString::from(pairing::normalize_code(&bounded_code(text)).as_str())
    }

    /// Applies what arrived since the last frame (queued by the notifier's waker), then ends a
    /// pairing whose engine is no longer the one running.
    fn drain_gui(mut self: Pin<&mut Self>) {
        let mut messages = Vec::new();
        if let Some(notifier) = self.notifier.as_ref() {
            notifier.drain_into(&mut messages);
        }
        let Some(core) = app_core::current() else {
            return;
        };
        for message in messages {
            match message {
                PairMsg::Probe {
                    epoch,
                    state,
                    message,
                    fingerprint,
                } => {
                    // Not the last probe asked for (the server changed meanwhile, or a newer probe
                    // runs): its answer is about something no longer shown.
                    if epoch != self.probe_epoch {
                        continue;
                    }
                    self.as_mut().set_text(state, Self::probe_state_field());
                    self.as_mut().set_text(message, Self::probe_message_field());
                    self.as_mut()
                        .set_text(&fingerprint, Self::tls_fingerprint_field());
                }
                PairMsg::CaStored {
                    fingerprint,
                    path,
                    written,
                } => {
                    let mut known = self.ca_path.clone();
                    let stored = store_ca_path(&core.settings, &self.writes, &mut known, path);
                    if stored == Stored::Dropped {
                        tracing::warn!(kind = "caNotStored", "the CA certificate was not trusted");
                        self.as_mut().ca_refused("caNotStored");
                        continue;
                    }
                    self.as_mut().rust_mut().ca_path = known;
                    if ca_reload(&stored, written) {
                        self.restart_engine(&core);
                    }
                    self.as_mut()
                        .set_text(&fingerprint, Self::ca_fingerprint_field());
                    self.as_mut().probe();
                }
                PairMsg::CaRefused(id) => self.as_mut().ca_refused(id),
                PairMsg::CaLoaded(fingerprint) => {
                    self.as_mut()
                        .set_text(&fingerprint, Self::ca_fingerprint_field());
                }
                PairMsg::Pair(outcome) => {
                    let shown = self.as_mut().rust_mut().flow.outcome(outcome);
                    self.as_mut().show_outcome(shown);
                }
                PairMsg::Restarted => {
                    let handle = core.sync.handle();
                    let engine = handle.as_ref().map(SyncHandle::events);
                    let restarting = self.restarts.load(Ordering::SeqCst) > 0;
                    let step = self
                        .as_mut()
                        .rust_mut()
                        .flow
                        .restarted(restarting, engine.as_ref());
                    if let Some(step) = step {
                        self.as_mut().take_step(&core, handle.as_ref(), step);
                    }
                }
                PairMsg::PairTimeout(seq) => {
                    let shown = self.as_mut().rust_mut().flow.lapse(seq);
                    self.as_mut().show_outcome(shown);
                }
            }
        }
        if self.writes.settled() {
            self.as_mut().follow_settings(&core);
        }
        let engine = core.sync.handle().map(|h| h.events());
        let shown = self.as_mut().rust_mut().flow.engine_now(engine.as_ref());
        self.as_mut().show_outcome(shown);
        self.show_seam();
    }

    /// Shows a test's override (`Seams.pairing(json)`) over the probe and pairing lines. A field an
    /// earlier override showed and this one leaves out goes back to its rest value. Nothing is
    /// probed or paired by it, `paired()` is not emitted, and without an override it does nothing.
    fn show_seam(mut self: Pin<&mut Self>) {
        let texts = seams::pairing_override()
            .map(|json| seam_texts(&json))
            .unwrap_or_default();
        let fields = [
            Self::probe_state_field(),
            Self::probe_message_field(),
            Self::tls_fingerprint_field(),
            Self::pair_state_field(),
            Self::pair_message_field(),
        ];
        for (index, (text, field)) in texts.iter().zip(fields).enumerate() {
            let was_shown = std::mem::replace(
                &mut self.as_mut().rust_mut().seam_shown[index],
                text.is_some(),
            );
            match text {
                Some(text) => self.as_mut().set_text(text, field),
                None if was_shown => self.as_mut().set_text(SEAM_FIELDS[index].1, field),
                None => {}
            }
        }
    }

    /// Follows another writer's change of the server or the CA path (module doc, "Invariant"):
    /// called only when every write of this object is in the snapshot.
    fn follow_settings(mut self: Pin<&mut Self>, core: &Arc<Core>) {
        let snapshot = core.settings.snapshot();
        if let Some(stored) = pairing::reseed_server(self.issued.as_ref(), &snapshot) {
            tracing::warn!(
                "the server was changed outside PairingController; showing the stored one"
            );
            self.as_mut().rust_mut().flow.cancel();
            self.as_mut().next_probe_epoch();
            self.as_mut()
                .set_text(stored.kind, Self::server_kind_field());
            self.as_mut()
                .set_text(&stored.url, Self::server_url_field());
            self.as_mut().put(
                stored.plain_http,
                |r| &mut r.plain_http,
                Self::plain_http_changed,
            );
            self.as_mut().set_text("idle", Self::probe_state_field());
            self.as_mut().set_text("", Self::probe_message_field());
            self.as_mut().set_text("", Self::tls_fingerprint_field());
            self.as_mut().set_text("idle", Self::pair_state_field());
            self.as_mut().set_text("", Self::pair_message_field());
            self.as_mut().rust_mut().issued = Some(stored);
        }
        if let Some(stored) = pairing::reseed_ca_path(self.ca_path.as_deref(), &snapshot) {
            tracing::warn!(
                "the CA file was changed outside PairingController; showing the stored one"
            );
            self.as_mut().set_text("", Self::ca_fingerprint_field());
            if let Some(path) = stored.clone() {
                self.load_ca_fingerprint(core, path);
            }
            self.as_mut().rust_mut().ca_path = stored;
        }
    }

    /// Reads the fingerprint of the CA file at `path` on the background pool (`CaLoaded`).
    fn load_ca_fingerprint(&self, core: &Arc<Core>, path: String) {
        let Some(on_ca) = self.notifier.as_ref().map(GuiNotifier::sender) else {
            return;
        };
        core.background.spawn(
            move || match ca::ca_fingerprint(Path::new(&path), CA_OPEN_FLAGS) {
                Ok(fingerprint) => on_ca.send(PairMsg::CaLoaded(fingerprint)),
                Err(kind) => tracing::warn!(kind, "the configured CA certificate is not shown"),
            },
        );
    }

    /// Carries out a pairing step: sends the code (with its timeout), shows that it waits, or shows
    /// the failure.
    fn take_step(
        mut self: Pin<&mut Self>,
        core: &Arc<Core>,
        handle: Option<&SyncHandle>,
        step: PairStep,
    ) {
        match step {
            PairStep::Send { code, seq } => {
                self.as_mut().set_text("pairing", Self::pair_state_field());
                self.as_mut().set_text("", Self::pair_message_field());
                if let Some(handle) = handle {
                    handle.pair(code);
                }
                if let Some(sender) = self.notifier.as_ref().map(GuiNotifier::sender) {
                    core.rt.spawn(async move {
                        tokio::time::sleep(PAIR_TIMEOUT).await;
                        sender.send(PairMsg::PairTimeout(seq));
                    });
                }
            }
            PairStep::Wait => {
                self.as_mut().set_text("pairing", Self::pair_state_field());
                self.as_mut().set_text("", Self::pair_message_field());
            }
            PairStep::Fail(outcome) => self.show_outcome(Some(outcome)),
        }
    }

    /// Shows a pairing outcome; `paired()` fires for a success. A TLS failure's fingerprint goes to
    /// `tlsFingerprint`, so the screen can offer to trust it.
    fn show_outcome(mut self: Pin<&mut Self>, outcome: Option<PairOutcome>) {
        let Some(outcome) = outcome else {
            return;
        };
        self.as_mut()
            .set_text(outcome.state, Self::pair_state_field());
        self.as_mut()
            .set_text(outcome.message, Self::pair_message_field());
        if !outcome.fingerprint.is_empty() {
            self.as_mut()
                .set_text(&outcome.fingerprint, Self::tls_fingerprint_field());
        }
        if outcome.state == "paired" {
            self.as_mut().paired();
        }
    }

    /// Restarts the engine on the background pool (it re-reads the settings after the writes
    /// enqueued before it) and reports back, so a waiting code can go to the new engine.
    fn restart_engine(&self, core: &Arc<Core>) {
        let Some(sender) = self.notifier.as_ref().map(GuiNotifier::sender) else {
            return;
        };
        let restarts = Arc::clone(&self.restarts);
        restarts.fetch_add(1, Ordering::SeqCst);
        let job = Arc::clone(core);
        core.background.spawn(move || {
            job.sync.restart(&job);
            restarts.fetch_sub(1, Ordering::SeqCst);
            sender.send(PairMsg::Restarted);
        });
    }

    /// A server choice that was refused: the probe line asks for a server, and a running probe's
    /// answer no longer replaces it.
    fn refuse_server(mut self: Pin<&mut Self>) {
        self.as_mut().next_probe_epoch();
        self.as_mut()
            .set_text("unreachable", Self::probe_state_field());
        self.as_mut()
            .set_text("noServer", Self::probe_message_field());
    }

    /// A CA file that was not trusted: the probe line says why (`id`), and a running probe's
    /// answer no longer replaces it.
    fn ca_refused(mut self: Pin<&mut Self>, id: &'static str) {
        self.as_mut().next_probe_epoch();
        self.as_mut().set_text("tls", Self::probe_state_field());
        self.as_mut().set_text(id, Self::probe_message_field());
    }

    /// Starts a new probe epoch: answers of earlier probes are dropped.
    fn next_probe_epoch(self: Pin<&mut Self>) -> u64 {
        let mut rust = self.rust_mut();
        rust.probe_epoch = rust.probe_epoch.wrapping_add(1);
        rust.probe_epoch
    }

    /// Stores `value` in a `QString` property and emits its signal when it changed.
    fn set_text(
        mut self: Pin<&mut Self>,
        value: &str,
        (field, changed): (Field<QString>, Changed),
    ) {
        let differs = {
            let mut rust = self.as_mut().rust_mut();
            let slot = field(&mut rust);
            if qstring_is(slot, value) {
                false
            } else {
                *slot = QString::from(value);
                true
            }
        };
        if differs {
            changed(self);
        }
    }

    /// Stores `value` in a property and emits its signal when it changed.
    fn put<T: PartialEq>(mut self: Pin<&mut Self>, value: T, field: Field<T>, changed: Changed) {
        let differs = {
            let mut rust = self.as_mut().rust_mut();
            let slot = field(&mut rust);
            if *slot == value {
                false
            } else {
                *slot = value;
                true
            }
        };
        if differs {
            changed(self);
        }
    }

    fn server_kind_field() -> (Field<QString>, Changed) {
        (|r| &mut r.server_kind, Self::server_kind_changed)
    }
    fn server_url_field() -> (Field<QString>, Changed) {
        (|r| &mut r.server_url, Self::server_url_changed)
    }
    fn probe_state_field() -> (Field<QString>, Changed) {
        (|r| &mut r.probe_state, Self::probe_state_changed)
    }
    fn probe_message_field() -> (Field<QString>, Changed) {
        (|r| &mut r.probe_message, Self::probe_message_changed)
    }
    fn tls_fingerprint_field() -> (Field<QString>, Changed) {
        (|r| &mut r.tls_fingerprint, Self::tls_fingerprint_changed)
    }
    fn ca_fingerprint_field() -> (Field<QString>, Changed) {
        (|r| &mut r.ca_fingerprint, Self::ca_fingerprint_changed)
    }
    fn pair_state_field() -> (Field<QString>, Changed) {
        (|r| &mut r.pair_state, Self::pair_state_changed)
    }
    fn pair_message_field() -> (Field<QString>, Changed) {
        (|r| &mut r.pair_message, Self::pair_message_changed)
    }
}

/// The texts a test override sets, in the order of [`SEAM_FIELDS`]; `None` for a field it leaves
/// out. A state or message id the app does not have, and a fingerprint that is too long, count as
/// left out.
fn seam_texts(json: &serde_json::Value) -> [Option<String>; 5] {
    SEAM_FIELDS.map(|(name, _)| {
        let text = json.get(name)?.as_str()?;
        let known = match name {
            "probeState" => PROBE_STATES.contains(&text),
            "pairState" => PAIR_STATES.contains(&text),
            "tlsFingerprint" => text.len() <= MAX_SEAM_FINGERPRINT,
            _ => text.is_empty() || pairing::PAIRING_IDS.contains(&text),
        };
        known.then(|| text.to_owned())
    })
}

/// A `QString`'s length in UTF-16 units: never more than its UTF-8 length, so a string longer than
/// a byte limit is refused before it is copied.
fn qstring_len(s: &QString) -> usize {
    usize::try_from(s.len()).unwrap_or_default()
}

/// Whether `s` holds exactly `text` (compared as UTF-16, without a copy).
fn qstring_is(s: &QString, text: &str) -> bool {
    s.as_slice().iter().copied().eq(text.encode_utf16())
}

/// At most the first `MAX_CODE_INPUT` UTF-16 units of a typed or pasted code, as a `String` (a
/// code is 8 characters; anything past this bound is never copied).
fn bounded_code(text: &QString) -> String {
    let units = text.as_slice();
    String::from_utf16_lossy(&units[..units.len().min(pairing::MAX_CODE_INPUT)])
}

/// What a settings write did.
#[derive(Debug, PartialEq, Eq)]
enum Stored {
    /// The value is the one this object stored last: nothing written.
    Unchanged,
    /// Enqueued on the settings actor (in call order: this runs on the GUI thread).
    Written,
    /// The actor's full queue dropped it: nothing changed.
    Dropped,
}

/// Stores `choice` unless both `issued` (the server this object stored last; updated on a write)
/// and the settings name it already (`logic::pairing::server_stored`). One settings update:
/// `server.kind`, and `server.url` for a self-hosted server; tracked by `writes`.
fn store_server(
    settings: &dyn SettingsAccess,
    writes: &WriteTracker,
    issued: &mut Option<ServerChoice>,
    choice: &ServerChoice,
) -> Stored {
    let mut stored = false;
    settings.read(&mut |s| stored = pairing::server_stored(issued.as_ref(), choice, s));
    if stored {
        return Stored::Unchanged;
    }
    let written = choice.clone();
    if !writes.write(
        settings,
        Box::new(move |s| pairing::apply_server(s, &written)),
    ) {
        return Stored::Dropped;
    }
    *issued = Some(choice.clone());
    Stored::Written
}

/// Stores `path` as `server.ca_path` unless both `known` (the CA file this object stored last;
/// updated on a write) and the settings name it already; tracked by `writes`.
fn store_ca_path(
    settings: &dyn SettingsAccess,
    writes: &WriteTracker,
    known: &mut Option<String>,
    path: String,
) -> Stored {
    let stored = settings.get_str(pairing::CA_PATH_KEY);
    if known.as_deref() == Some(path.as_str()) && stored.as_deref() == Some(path.as_str()) {
        return Stored::Unchanged;
    }
    let written = path.clone();
    if !writes.write_key(
        settings,
        pairing::CA_PATH_KEY,
        Box::new(move |s| s.set_str(pairing::CA_PATH_KEY, &written)),
    ) {
        return Stored::Dropped;
    }
    *known = Some(path);
    Stored::Written
}

/// Whether the engine must load the CA again after a trust: the path changed, or the copy's bytes
/// were rewritten under the same path (a copy that was not private or was altered).
fn ca_reload(stored: &Stored, written: bool) -> bool {
    *stored == Stored::Written || written
}

impl cxx_qt::Constructor<(*mut QObject,)> for qobject::PairingController {
    type NewArguments = ();
    type BaseArguments = (*mut QObject,);
    type InitializeArguments = ();

    fn route_arguments(
        parent: (*mut QObject,),
    ) -> (
        Self::NewArguments,
        Self::BaseArguments,
        Self::InitializeArguments,
    ) {
        ((), parent, ())
    }

    fn new((): ()) -> PairingControllerRust {
        PairingControllerRust::default()
    }

    /// Runs once, right after construction: shows the configured server, subscribes once to the
    /// sync events (pairing outcomes) and the store (engine changes), and reads the configured CA's
    /// fingerprint on the background pool.
    fn initialize(mut self: Pin<&mut Self>, (): ()) {
        let Some(core) = app_core::current() else {
            tracing::error!("PairingController: no core");
            return;
        };
        let settings = core.settings.snapshot();
        let kind = settings.get_str(pairing::KIND_KEY);
        let shown = pairing::stored_server(
            kind.as_deref(),
            settings.get_str(pairing::URL_KEY).as_deref(),
        );
        self.as_mut()
            .set_text(shown.kind, Self::server_kind_field());
        self.as_mut().set_text(&shown.url, Self::server_url_field());
        self.as_mut().put(
            shown.plain_http,
            |r| &mut r.plain_http,
            Self::plain_http_changed,
        );
        self.as_mut().set_text("idle", Self::probe_state_field());
        self.as_mut().set_text("idle", Self::pair_state_field());
        // A first run has stored nothing: the shown default is not a stored choice.
        if kind.is_some() {
            self.as_mut().rust_mut().issued = Some(shown);
        }
        let ca_path = settings
            .get_str(pairing::CA_PATH_KEY)
            .filter(|p| !p.is_empty());
        self.as_mut().rust_mut().ca_path = ca_path.clone();
        let thread = self.qt_thread();
        let notifier = GuiNotifier::new(Box::new(move || {
            thread.queue(|object| object.drain_gui()).is_ok()
        }));
        let on_event = notifier.sender();
        core.sync.on_event(Box::new(move |event| {
            if let Some(outcome) = pairing::flow::pair_outcome(event) {
                on_event.send(PairMsg::Pair(outcome));
            }
        }));
        let on_store = notifier.sender();
        core.sync.on_store(Box::new(move |_store| on_store.poke()));
        let on_settings = notifier.sender();
        let writes = self.writes.clone();
        core.settings.on_change(Box::new(move || {
            // On the settings actor, after the update is in the snapshot.
            writes.publish();
            on_settings.poke();
        }));
        let on_seam = notifier.sender();
        seams::on_override(Box::new(move || on_seam.poke()));
        self.as_mut().rust_mut().notifier = Some(notifier);
        if let Some(path) = ca_path {
            self.load_ca_fingerprint(&core, path);
        }
    }
}

#[cfg(test)]
mod tests {
    //! The order of `setServer`'s writes and restarts, against the real settings actor and sync hub,
    //! with the restarts on a 2-thread pool (the background pool's size on machines with 8 or more
    //! cores). Engines point at closed loopback ports and are never paired: nothing is sent.
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use super::{Stored, ca_reload, seam_texts, store_ca_path, store_server};
    use crate::app_core::{Core, CoreConfig};
    use crate::logic::SettingsAccess;
    use crate::logic::pairing::{self, ServerChoice};
    use crate::logic::shortcuts::WriteTracker;

    fn core(root: &std::path::Path) -> Arc<Core> {
        let core = Core::start(CoreConfig {
            root: Some(root.to_owned()),
            font_dir: std::path::PathBuf::from("/nonexistent-paperline-fonts"),
            memory_keyring: true,
        })
        .unwrap();
        let start = Instant::now();
        while core.secrets.get().is_none() {
            assert!(start.elapsed() < Duration::from_secs(5), "keyring");
            std::thread::sleep(Duration::from_millis(5));
        }
        core
    }

    fn choice(url: &str) -> ServerChoice {
        pairing::choose_server("rmfakecloud", url).unwrap()
    }

    #[test]
    fn a_seam_override_takes_only_known_ids_and_a_bounded_fingerprint() {
        let set = |text: &str| Some(text.to_owned());
        assert_eq!(
            seam_texts(&serde_json::json!({
                "probeState": "tls",
                "probeMessage": "probeTls",
                "tlsFingerprint": "SHA256:synthetic",
                "pairState": "sync10",
                "pairMessage": "",
            })),
            [
                set("tls"),
                set("probeTls"),
                set("SHA256:synthetic"),
                set("sync10"),
                set(""),
            ]
        );
        assert_eq!(
            seam_texts(&serde_json::json!({
                "probeState": "bogus",
                "probeMessage": "offline",
                "tlsFingerprint": "x".repeat(257),
                "pairState": 3,
                "unknown": "x",
            })),
            [None, None, None, None, None]
        );
        assert_eq!(
            seam_texts(&serde_json::json!({})),
            [None, None, None, None, None]
        );
    }

    #[test]
    fn choices_in_a_row_leave_the_settings_and_the_engine_on_the_last_on_a_two_thread_pool() {
        let root = tempfile::tempdir().unwrap();
        let core = core(root.path());
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(2)
            .build()
            .unwrap();
        let (done, finished) = crossbeam_channel::unbounded();
        let ports = [9, 7, 9, 7, 7, 9, 5, 9, 7, 5, 5, 9];
        let writes = WriteTracker::new();
        let mut issued = None;
        let mut restarts = 0;
        for round in 0..4 {
            for (i, port) in ports.iter().enumerate() {
                let url = format!("http://127.0.0.1:{port}");
                match store_server(&core.settings, &writes, &mut issued, &choice(&url)) {
                    Stored::Written => {
                        restarts += 1;
                        let (job, done) = (Arc::clone(&core), done.clone());
                        pool.spawn(move || {
                            job.sync.restart(&job);
                            let _ = done.send(());
                        });
                    }
                    Stored::Unchanged => {
                        assert!(i > 0 || round > 0, "the first choice is a change");
                    }
                    Stored::Dropped => panic!("the settings queue is not full"),
                }
            }
        }
        for _ in 0..restarts {
            finished.recv_timeout(Duration::from_secs(30)).unwrap();
        }
        let last = issued.unwrap();
        assert_eq!(last.url, "http://127.0.0.1:9");
        assert_eq!(
            core.settings.get_str(pairing::URL_KEY).as_deref(),
            Some(last.url.as_str()),
            "stored = shown"
        );
        assert_eq!(
            core.sync
                .handle()
                .expect("an engine runs")
                .status()
                .server_label,
            "127.0.0.1:9",
            "engine = shown"
        );
        core.shutdown(Duration::from_millis(500));
    }

    #[test]
    fn the_same_choice_again_writes_nothing_and_a_first_run_choice_is_written() {
        let root = tempfile::tempdir().unwrap();
        let core = core(root.path());
        let writes = WriteTracker::new();
        let mut issued = None;
        let official = pairing::choose_server("official", "").unwrap();
        assert_eq!(
            store_server(&core.settings, &writes, &mut issued, &official),
            Stored::Written
        );
        assert!(core.settings.barrier(Duration::from_secs(2)));
        assert_eq!(
            store_server(&core.settings, &writes, &mut issued, &official),
            Stored::Unchanged,
            "this object and the settings both name it"
        );
        let mut known = None;
        let path = root.path().join("ca").join("x.pem").display().to_string();
        assert_eq!(
            store_ca_path(&core.settings, &writes, &mut known, path.clone()),
            Stored::Written
        );
        assert!(core.settings.barrier(Duration::from_secs(2)));
        assert_eq!(
            store_ca_path(&core.settings, &writes, &mut known, path.clone()),
            Stored::Unchanged
        );
        assert_eq!(
            core.settings.get_str(pairing::KIND_KEY).as_deref(),
            Some("official")
        );
        assert_eq!(core.settings.get_str(pairing::CA_PATH_KEY), Some(path));
        core.shutdown(Duration::from_millis(500));
    }

    /// Another writer (a hand-edited file, a test seam) changed the server or the CA path: going
    /// back to what this object stored last is written again, not skipped.
    #[test]
    fn a_choice_another_writer_replaced_is_written_again() {
        let root = tempfile::tempdir().unwrap();
        let core = core(root.path());
        let writes = WriteTracker::new();
        let mut issued = None;
        let mine = choice("http://127.0.0.1:9");
        assert_eq!(
            store_server(&core.settings, &writes, &mut issued, &mine),
            Stored::Written
        );
        core.settings
            .set_str(pairing::URL_KEY, "http://127.0.0.1:7");
        assert!(core.settings.barrier(Duration::from_secs(2)));
        assert_eq!(
            store_server(&core.settings, &writes, &mut issued, &mine),
            Stored::Written
        );
        assert!(core.settings.barrier(Duration::from_secs(2)));
        assert_eq!(
            core.settings.get_str(pairing::URL_KEY).as_deref(),
            Some("http://127.0.0.1:9")
        );
        let mut known = None;
        let path = root.path().join("ca").join("x.pem").display().to_string();
        store_ca_path(&core.settings, &writes, &mut known, path.clone());
        core.settings.set_str(pairing::CA_PATH_KEY, "");
        assert!(core.settings.barrier(Duration::from_secs(2)));
        assert_eq!(
            store_ca_path(&core.settings, &writes, &mut known, path.clone()),
            Stored::Written
        );
        assert!(core.settings.barrier(Duration::from_secs(2)));
        assert_eq!(core.settings.get_str(pairing::CA_PATH_KEY), Some(path));
        core.shutdown(Duration::from_millis(500));
    }

    /// The equivalent spelling of the server shown is the same server: nothing is written, so a
    /// running pairing is not cancelled.
    #[test]
    fn an_equivalent_spelling_of_the_stored_server_writes_nothing() {
        let root = tempfile::tempdir().unwrap();
        let core = core(root.path());
        let writes = WriteTracker::new();
        let mut issued = None;
        store_server(
            &core.settings,
            &writes,
            &mut issued,
            &choice("http://127.0.0.1:9/"),
        );
        assert!(core.settings.barrier(Duration::from_secs(2)));
        for spelling in [
            "http://127.0.0.1:9",
            "HTTP://127.0.0.1:9/",
            " http://127.0.0.1:9 ",
        ] {
            assert_eq!(
                store_server(&core.settings, &writes, &mut issued, &choice(spelling)),
                Stored::Unchanged,
                "{spelling}"
            );
        }
        core.shutdown(Duration::from_millis(500));
    }

    #[test]
    fn a_ca_rewritten_under_the_same_path_is_reloaded() {
        assert!(ca_reload(&Stored::Written, false), "a new path");
        assert!(ca_reload(&Stored::Unchanged, true), "same path, new bytes");
        assert!(!ca_reload(&Stored::Unchanged, false), "nothing changed");
    }
}
