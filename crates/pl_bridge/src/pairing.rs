// SPDX-License-Identifier: AGPL-3.0-or-later
//! `PairingController` (contract C7 + CR-E1-4): server choice, probe, CA trust and the one-time-code
//! pairing. Thin shell over `logic::pairing` (Task E4).
//!
//! The GUI thread only reads `self` and hands work off: settings writes, the CA file and the
//! engine restart run on the background pool, the probe on the runtime; their answers come back
//! through the notifier. A probe answer older than the last `setServer`/`probe` is dropped.
use core::pin::Pin;
use std::path::{Path, PathBuf};

use cxx_qt::{CxxQtType, Threading};
use cxx_qt_lib::QString;

use crate::app_core::{self, Core};
use crate::logic::SettingsAccess;
use crate::logic::pairing::{self, ServerChoice};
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

/// What reaches `drain_gui` from other threads.
enum PairMsg {
    /// A probe finished: its epoch and `(probeState, message id, tls fingerprint)`.
    Probe {
        epoch: u64,
        state: &'static str,
        message: &'static str,
        fingerprint: String,
    },
    /// `trustCa` finished: the stored CA's fingerprint, or why it was not trusted.
    Ca(Result<String, &'static str>),
    /// The configured CA's fingerprint, read at start.
    CaLoaded(String),
    /// The engine answered a pairing: `(pairState, message id)`.
    Pair(&'static str, &'static str),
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
    /// Wakes `drain_gui` with probe, CA and pairing answers.
    notifier: Option<GuiNotifier<PairMsg>>,
    /// Counts `setServer` and `probe` calls; a probe answer of an older epoch is dropped.
    probe_epoch: u64,
}

/// A `QString` property's storage in `PairingControllerRust`.
type Field<T> = fn(&mut PairingControllerRust) -> &mut T;
/// A property's NOTIFY signal.
type Changed = fn(Pin<&mut qobject::PairingController>);

/// The longest `kind` argument read (the two kinds are 11 and 8 bytes).
const MAX_KIND_UNITS: usize = 16;
/// The longest CA path read (Linux `PATH_MAX`).
const MAX_PATH_UNITS: usize = 4096;

impl qobject::PairingController {
    /// Checks the choice and shows it at once; the settings write and the engine restart run on the
    /// background pool (the hub waits for the write before it reads the settings). A refused choice
    /// changes nothing but the probe line ("Choose a server first.").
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
        let job = std::sync::Arc::clone(&core);
        core.background.spawn(move || store_server(&job, &choice));
    }

    /// Probes the server shown (rmfakecloud's `/health`, with the configured CA; the official cloud
    /// is not probed), on the runtime.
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
        let ca_path = core
            .settings
            .get_str(pairing::CA_PATH_KEY)
            .filter(|p| !p.is_empty());
        core.rt.spawn(async move {
            let ca = match ca_path {
                Some(path) => {
                    tokio::task::spawn_blocking(move || pairing::ca_bytes(Path::new(&path)))
                        .await
                        .ok()
                        .flatten()
                }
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

    /// Trusts the CA file at `path`: on the background pool it is read (at most 64 KiB), checked,
    /// copied to `<config>/ca/<fingerprint>.pem` and named in `server.ca_path`, and the engine
    /// restarts with it; then the server is probed again.
    fn trust_ca(mut self: Pin<&mut Self>, path: &QString) {
        let Some(core) = app_core::current() else {
            return;
        };
        let Some(sender) = self.notifier.as_ref().map(GuiNotifier::sender) else {
            return;
        };
        if qstring_len(path) > MAX_PATH_UNITS {
            tracing::warn!(kind = "caUnreadable", "the CA certificate was not trusted");
            self.as_mut().ca_refused();
            return;
        }
        let source = PathBuf::from(String::from(path));
        let job = std::sync::Arc::clone(&core);
        core.background.spawn(move || {
            let answer = trust_ca_file(&job, &source);
            if let Err(kind) = answer {
                tracing::warn!(kind, "the CA certificate was not trusted");
            }
            sender.send(PairMsg::Ca(answer));
        });
    }

    /// Sends the code to the engine; an incomplete code, or no engine, is answered here.
    fn pair(mut self: Pin<&mut Self>, code: &QString) {
        let code = pairing::normalize_code(&bounded_code(code));
        if !pairing::code_complete(&code) {
            self.as_mut().set_text("idle", Self::pair_state_field());
            self.as_mut()
                .set_text("codeIncomplete", Self::pair_message_field());
            return;
        }
        let Some(handle) = app_core::current().and_then(|core| core.sync.handle()) else {
            self.as_mut().set_text("error", Self::pair_state_field());
            self.as_mut()
                .set_text("noServer", Self::pair_message_field());
            return;
        };
        self.as_mut().set_text("pairing", Self::pair_state_field());
        self.as_mut().set_text("", Self::pair_message_field());
        handle.pair(code);
    }

    /// The code as the server expects it.
    fn normalize_code(&self, text: &QString) -> QString {
        QString::from(pairing::normalize_code(&bounded_code(text)).as_str())
    }

    /// Applies what arrived since the last frame (queued by the notifier's waker).
    fn drain_gui(mut self: Pin<&mut Self>) {
        let mut messages = Vec::new();
        if let Some(notifier) = self.notifier.as_ref() {
            notifier.drain_into(&mut messages);
        }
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
                PairMsg::Ca(Ok(fingerprint)) => {
                    self.as_mut()
                        .set_text(&fingerprint, Self::ca_fingerprint_field());
                    self.as_mut().probe();
                }
                PairMsg::Ca(Err(_)) => self.as_mut().ca_refused(),
                PairMsg::CaLoaded(fingerprint) => {
                    self.as_mut()
                        .set_text(&fingerprint, Self::ca_fingerprint_field());
                }
                PairMsg::Pair(state, message) => {
                    // Only the pairing this object asked for: the engine also reports, once per run,
                    // the account behind a stored pairing (`Paired`), which is not a new pairing.
                    if !qstring_is(&self.pair_state, "pairing") {
                        continue;
                    }
                    self.as_mut().set_text(state, Self::pair_state_field());
                    self.as_mut().set_text(message, Self::pair_message_field());
                    if state == "paired" {
                        self.as_mut().paired();
                    }
                }
            }
        }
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

    /// A CA that could not be trusted (the kind is logged by the caller): the probe line says the
    /// certificate is not trusted, and a running probe's answer no longer replaces it.
    fn ca_refused(mut self: Pin<&mut Self>) {
        self.as_mut().next_probe_epoch();
        self.as_mut().set_text("tls", Self::probe_state_field());
        self.as_mut()
            .set_text("probeTls", Self::probe_message_field());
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

/// Background pool: writes the chosen server (one settings update; nothing when the settings
/// already say so) and restarts the engine to match. The hub's restart waits for the write.
fn store_server(core: &std::sync::Arc<Core>, choice: &ServerChoice) {
    if pairing::server_unchanged(&core.settings.snapshot(), choice) {
        return;
    }
    let written = choice.clone();
    let enqueued = WriteTracker::new().write(
        &core.settings,
        Box::new(move |settings| pairing::apply_server(settings, &written)),
    );
    if !enqueued {
        tracing::warn!("the server choice was not stored: the settings queue is full");
        return;
    }
    core.sync.restart(core);
}

/// Background pool: trusts the CA file at `source` and restarts the engine with it. The answer is
/// its fingerprint, or an error kind (logged by the caller; never a path).
fn trust_ca_file(core: &std::sync::Arc<Core>, source: &Path) -> Result<String, &'static str> {
    let (fingerprint, stored) = pairing::trust_ca_file(source, &core.paths.config.join("ca"))?;
    let stored = stored.to_str().ok_or("caNotStored")?.to_owned();
    if core.settings.get_str(pairing::CA_PATH_KEY).as_deref() != Some(stored.as_str()) {
        let enqueued = WriteTracker::new().write(
            &core.settings,
            Box::new(move |settings| settings.set_str(pairing::CA_PATH_KEY, &stored)),
        );
        if !enqueued {
            return Err("caNotStored");
        }
    }
    core.sync.restart(core);
    Ok(fingerprint)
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
    /// sync events (pairing answers only) and reads the configured CA's fingerprint on the
    /// background pool.
    fn initialize(mut self: Pin<&mut Self>, (): ()) {
        let Some(core) = app_core::current() else {
            tracing::error!("PairingController: no core");
            return;
        };
        let settings = core.settings.snapshot();
        let shown = pairing::stored_server(
            settings.get_str(pairing::KIND_KEY).as_deref(),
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
        let thread = self.qt_thread();
        let notifier = GuiNotifier::new(Box::new(move || {
            thread.queue(|object| object.drain_gui()).is_ok()
        }));
        let on_event = notifier.sender();
        core.sync.on_event(Box::new(move |event| {
            if let Some((state, message)) = pairing::pair_event(event) {
                on_event.send(PairMsg::Pair(state, message));
            }
        }));
        if let Some(path) = settings
            .get_str(pairing::CA_PATH_KEY)
            .filter(|p| !p.is_empty())
        {
            let on_ca = notifier.sender();
            core.background
                .spawn(move || match pairing::ca_fingerprint(Path::new(&path)) {
                    Ok(fingerprint) => on_ca.send(PairMsg::CaLoaded(fingerprint)),
                    Err(kind) => {
                        tracing::warn!(kind, "the configured CA certificate is not usable")
                    }
                });
        }
        self.as_mut().rust_mut().notifier = Some(notifier);
    }
}
