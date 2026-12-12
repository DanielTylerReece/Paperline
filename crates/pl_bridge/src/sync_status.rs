// SPDX-License-Identifier: AGPL-3.0-or-later
//! `SyncStatus` (contract C7 + CR-E1-3): connection, pairing, progress and notices. Thin shell over
//! `logic::pairing` (Task E4).
//!
//! The engine's status snapshot is authoritative and its events are hints (pl-sync): every drain
//! reads the running engine's snapshot again, whatever woke it. Until an engine has answered (its
//! first publish, `SyncHandle::answered`), the view shows the last known pairing (`sync.paired`), so
//! a paired installation opens into its library before any network (P1).
use core::pin::Pin;
use std::sync::Arc;

use crossbeam_channel::Receiver;
use cxx_qt::{CxxQtType, Threading};
use cxx_qt_lib::QString;
use pl_sync::engine::{SyncEvent, SyncHandle, SyncStatusSnapshot};

use crate::app_core::{self, seams};
use crate::logic::SettingsAccess;
use crate::logic::pairing::flow::PairedCache;
use crate::logic::pairing::{self, EngineGate, StatusEvent, StatusInputs, StatusView};
use crate::logic::shortcuts::WriteTracker;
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
        include!("paperline/qt_helpers.h");
        /// A local wall-clock time in the user's short format, from ms since the epoch.
        #[namespace = "paperline"]
        fn format_local_time(ms: i64) -> QString;
    }

    unsafe extern "C++Qt" {
        include!("paperline/instance_singleton.h");
        /// `paperline::bridge::SyncStatusBase`: a QObject with Q_OBJECT, derived from
        /// `paperline::InstanceSingleton<SyncStatus>`.
        #[qobject]
        #[namespace = "paperline::bridge"]
        type SyncStatusBase;
    }

    #[namespace = "paperline::bridge"]
    extern "RustQt" {
        #[qobject]
        #[qml_element]
        #[qml_singleton]
        #[base = SyncStatusBase]
        #[qproperty(bool, paired, READ, NOTIFY)]
        #[qproperty(bool, connected, READ, NOTIFY)]
        #[qproperty(QString, server_label, cxx_name = "serverLabel", READ, NOTIFY)]
        #[qproperty(QString, server_kind, cxx_name = "serverKind", READ, NOTIFY)]
        #[qproperty(QString, last_sync, cxx_name = "lastSync", READ, NOTIFY)]
        #[qproperty(i32, fetch_done, cxx_name = "fetchDone", READ, NOTIFY)]
        #[qproperty(i32, fetch_total, cxx_name = "fetchTotal", READ, NOTIFY)]
        #[qproperty(QString, notice, READ, NOTIFY)]
        #[qproperty(QString, notice_text, cxx_name = "noticeText", READ, NOTIFY)]
        #[qproperty(QString, tls_fingerprint, cxx_name = "tlsFingerprint", READ, NOTIFY)]
        #[qproperty(QString, account_name, cxx_name = "accountName", READ, NOTIFY)]
        #[qproperty(QString, keyring_backend, cxx_name = "keyringBackend", READ, NOTIFY)]
        #[qproperty(bool, keyring_persistent, cxx_name = "keyringPersistent", READ, NOTIFY)]
        #[qproperty(
            bool,
            cloud_limit_warning,
            cxx_name = "cloudLimitWarning",
            READ,
            NOTIFY
        )]
        // An unpair was requested and has not finished (B6, CA39); E8 shows it. (A `//` comment: a `///`
        // here would become a doc attribute of the whole `SyncStatus` type.)
        #[qproperty(bool, unpair_pending, cxx_name = "unpairPending", READ, NOTIFY)]
        type SyncStatus = super::SyncStatusRust;

        /// Polls now (ACC-06).
        #[qinvokable]
        #[cxx_name = "syncNow"]
        fn sync_now(self: Pin<&mut SyncStatus>);
        /// Local cache check (ACC-07); answers with `verified`.
        #[qinvokable]
        #[cxx_name = "verifyLibrary"]
        fn verify_library(self: Pin<&mut SyncStatus>);
        /// Unpairs (ACC-05); `delete_cache` also wipes the account's catalogue and caches.
        #[qinvokable]
        fn unpair(self: Pin<&mut SyncStatus>, delete_cache: bool);
        /// A Paperline window gained focus (spec §6.6 focus poll).
        #[qinvokable]
        #[cxx_name = "windowFocused"]
        fn window_focused(self: Pin<&mut SyncStatus>);
        /// Hides the LIB-14 warning for good (local setting).
        #[qinvokable]
        #[cxx_name = "dismissCloudLimitWarning"]
        fn dismiss_cloud_limit_warning(self: Pin<&mut SyncStatus>);
        /// "Verify library" finished.
        #[qsignal]
        fn verified(self: Pin<&mut SyncStatus>, docs: i32, missing: i32, corrupt: i32);
    }

    impl cxx_qt::Threading for SyncStatus {}
    // The one constructor takes the parent (BridgeInstances passes nullptr). Not
    // `impl cxx_qt::Initialize` (a default constructor): Qt 6.12 builds a default-constructible
    // QML singleton with `new T` and never calls the inherited `InstanceSingleton::create`.
    impl cxx_qt::Constructor<(*mut QObject,), BaseArguments = (*mut QObject,)> for SyncStatus {}
}

/// What reaches `drain_gui` from other threads: a sync event already reduced by
/// `logic::pairing::status_event`, or the keyring's answer. Every other wake-up is a plain poke.
enum StatusMsg {
    /// A sync event that changes what the view keeps.
    Event(StatusEvent),
    /// The keyring answered: its name and whether it keeps secrets after exit.
    Keyring(String, bool),
}

/// Rust state behind `SyncStatus`.
#[derive(Default)]
pub struct SyncStatusRust {
    paired: bool,
    connected: bool,
    server_label: QString,
    server_kind: QString,
    last_sync: QString,
    fetch_done: i32,
    fetch_total: i32,
    notice: QString,
    notice_text: QString,
    tls_fingerprint: QString,
    account_name: QString,
    keyring_backend: QString,
    keyring_persistent: bool,
    cloud_limit_warning: bool,
    unpair_pending: bool,
    /// Wakes `drain_gui` (sync events, the store, the keyring, the settings, the test seam).
    notifier: Option<GuiNotifier<StatusMsg>>,
    /// What the view needs besides the snapshot; each drain refreshes the settings-backed fields.
    inputs: StatusInputs,
    /// Holds a new engine's status back until the engine has answered.
    gate: EngineGate,
    /// `dismissCloudLimitWarning` was called (the setting may not be stored yet).
    warning_dismissed: bool,
    /// The last known pairing: this object's `sync.paired` write until the settings hold it.
    paired_cache: PairedCache,
    /// The view the properties show.
    shown: StatusView,
}

/// What [`EngineGate::observe`] needs of the running engine: its event channel, its status and
/// whether it had answered. `answered` is read first, so a `true` vouches that the status read after
/// it is the engine's own, never the placeholder `SyncEngine::start` stores (G21).
fn running_engine(handle: &SyncHandle) -> (Receiver<SyncEvent>, Arc<SyncStatusSnapshot>, bool) {
    let answered = handle.answered();
    (handle.events(), handle.status(), answered)
}

/// A `bool` or `i32` property's storage in `SyncStatusRust`.
type Field<T> = fn(&mut SyncStatusRust) -> &mut T;
/// A property's NOTIFY signal.
type Changed = fn(Pin<&mut qobject::SyncStatus>);

impl qobject::SyncStatus {
    /// Polls now; while the keyring cannot be read the engine reads it again first (B6f: one read
    /// at a time; this object never reads the keyring). No engine: no-op.
    fn sync_now(self: Pin<&mut Self>) {
        if let Some(handle) = app_core::current().and_then(|core| core.sync.handle()) {
            handle.sync_now();
        }
    }

    /// Checks the local cache; `verified` answers. No engine: no-op.
    fn verify_library(self: Pin<&mut Self>) {
        if let Some(handle) = app_core::current().and_then(|core| core.sync.handle()) {
            handle.verify_library();
        }
    }

    /// Unpairs. An unpair asked for while a pairing runs waits for that pairing (B6, CA39);
    /// `unpairPending` shows meanwhile. No engine: no-op.
    fn unpair(self: Pin<&mut Self>, delete_cache: bool) {
        if let Some(handle) = app_core::current().and_then(|core| core.sync.handle()) {
            handle.unpair(delete_cache);
        }
    }

    /// Tells the engine a window gained focus (it polls at most once per 30 s) and reads its status
    /// again. Without an engine only the status is read.
    fn window_focused(self: Pin<&mut Self>) {
        if let Some(handle) = app_core::current().and_then(|core| core.sync.handle()) {
            handle.window_focused();
        }
        self.poke();
    }

    /// Hides the cloud-limit warning at once and stores the choice
    /// (`library.cloud_warning_dismissed`).
    fn dismiss_cloud_limit_warning(mut self: Pin<&mut Self>) {
        let Some(core) = app_core::current() else {
            return;
        };
        // A value written already, or that the settings hold, is not written again (a write arms
        // a save).
        if !self.warning_dismissed
            && core.settings.get_bool(pairing::WARNING_DISMISSED_KEY) != Some(true)
        {
            core.settings.set_bool(pairing::WARNING_DISMISSED_KEY, true);
        }
        self.as_mut().rust_mut().warning_dismissed = true;
        self.as_mut().rust_mut().shown.cloud_limit_warning = false;
        self.put(
            false,
            |r| &mut r.cloud_limit_warning,
            Self::cloud_limit_warning_changed,
        );
    }

    /// Applies what arrived since the last frame and shows the running engine's status (queued by
    /// the notifier's waker; `initialize` runs it once).
    fn drain_gui(mut self: Pin<&mut Self>) {
        let mut messages = Vec::new();
        if let Some(notifier) = self.notifier.as_ref() {
            notifier.drain_into(&mut messages);
        }
        let Some(core) = app_core::current() else {
            return;
        };
        let engine = core.sync.handle().map(|h| running_engine(&h));
        let settings = core.settings.snapshot();
        let mut verified = Vec::new();
        let (view, write) = {
            let mut pinned = self.as_mut().rust_mut();
            let rust: &mut SyncStatusRust = &mut pinned;
            let (snapshot, new_engine) = rust.gate.observe(
                engine
                    .as_ref()
                    .map(|(events, status, answered)| (events, status, *answered)),
            );
            let inputs = &mut rust.inputs;
            if new_engine {
                pairing::forget_engine(inputs);
            }
            for message in messages {
                match message {
                    StatusMsg::Event(event) => {
                        if let Some(counts) = pairing::apply_status_event(inputs, event) {
                            verified.push(counts);
                        }
                    }
                    StatusMsg::Keyring(name, persistent) => {
                        inputs.keyring = Some((name, persistent));
                    }
                }
            }
            inputs.cached_paired = rust
                .paired_cache
                .known(settings.get_bool(pairing::PAIRED_KEY).unwrap_or_default());
            inputs.server = pairing::configured_server(&settings);
            inputs.warning_dismissed = rust.warning_dismissed
                || settings
                    .get_bool(pairing::WARNING_DISMISSED_KEY)
                    .unwrap_or_default();
            let view = pairing::status_view(snapshot.as_deref(), inputs);
            // For the next start's first frame; never `false` for a keyring that could not be
            // read (B6f). Only a change is written.
            let write = pairing::cached_paired_update(snapshot.as_deref(), inputs.cached_paired);
            (view, write)
        };
        if let Some(paired) = write
            && WriteTracker::new().write(
                &core.settings,
                Box::new(move |s| s.set_bool(pairing::PAIRED_KEY, paired)),
            )
        {
            self.as_mut().rust_mut().paired_cache.wrote(paired);
        }
        let mut view = view;
        if let Some(seam) = seams::sync_override() {
            pairing::apply_override(&mut view, &seam);
        }
        self.as_mut().show(view);
        for (docs, missing, corrupt) in verified {
            self.as_mut().verified(docs, missing, corrupt);
        }
    }

    /// Sets every property whose value in `view` differs from what is shown and emits its signal.
    fn show(mut self: Pin<&mut Self>, view: StatusView) {
        let old = std::mem::take(&mut self.as_mut().rust_mut().shown);
        self.as_mut()
            .put(view.paired, |r| &mut r.paired, Self::paired_changed);
        self.as_mut().put(
            view.connected,
            |r| &mut r.connected,
            Self::connected_changed,
        );
        if view.server_label != old.server_label {
            self.as_mut().rust_mut().server_label = QString::from(view.server_label.as_str());
            self.as_mut().server_label_changed();
        }
        if view.server_kind != old.server_kind {
            self.as_mut().rust_mut().server_kind = QString::from(view.server_kind.as_str());
            self.as_mut().server_kind_changed();
        }
        if view.last_sync_ms != old.last_sync_ms {
            self.as_mut().rust_mut().last_sync = view
                .last_sync_ms
                .map_or_else(QString::default, qobject::format_local_time);
            self.as_mut().last_sync_changed();
        }
        self.as_mut().put(
            view.fetch_done,
            |r| &mut r.fetch_done,
            Self::fetch_done_changed,
        );
        self.as_mut().put(
            view.fetch_total,
            |r| &mut r.fetch_total,
            Self::fetch_total_changed,
        );
        if view.notice != old.notice {
            self.as_mut().rust_mut().notice = QString::from(view.notice);
            self.as_mut().rust_mut().notice_text =
                QString::from(pairing::message_text(view.notice));
            self.as_mut().notice_changed();
            self.as_mut().notice_text_changed();
        }
        if view.tls_fingerprint != old.tls_fingerprint {
            self.as_mut().rust_mut().tls_fingerprint = QString::from(view.tls_fingerprint.as_str());
            self.as_mut().tls_fingerprint_changed();
        }
        if view.account_name != old.account_name {
            self.as_mut().rust_mut().account_name = QString::from(view.account_name.as_str());
            self.as_mut().account_name_changed();
        }
        if view.keyring_backend != old.keyring_backend {
            self.as_mut().rust_mut().keyring_backend = QString::from(view.keyring_backend.as_str());
            self.as_mut().keyring_backend_changed();
        }
        self.as_mut().put(
            view.keyring_persistent,
            |r| &mut r.keyring_persistent,
            Self::keyring_persistent_changed,
        );
        self.as_mut().put(
            view.cloud_limit_warning,
            |r| &mut r.cloud_limit_warning,
            Self::cloud_limit_warning_changed,
        );
        self.as_mut().put(
            view.unpair_pending,
            |r| &mut r.unpair_pending,
            Self::unpair_pending_changed,
        );
        self.as_mut().rust_mut().shown = view;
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

    /// Queues a `drain_gui`.
    fn poke(&self) {
        if let Some(notifier) = self.notifier.as_ref() {
            notifier.sender().poke();
        }
    }
}

impl cxx_qt::Constructor<(*mut QObject,)> for qobject::SyncStatus {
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

    fn new((): ()) -> SyncStatusRust {
        SyncStatusRust::default()
    }

    /// Runs once, right after construction: one subscription each to the sync events, the store
    /// (which changes when an engine starts or stops), the keyring's answer, the settings and the
    /// test seam; then the first frame (the last known pairing until the engine answers).
    fn initialize(mut self: Pin<&mut Self>, (): ()) {
        let Some(core) = app_core::current() else {
            tracing::error!("SyncStatus: no core");
            return;
        };
        let thread = self.qt_thread();
        let notifier = GuiNotifier::new(Box::new(move || {
            thread.queue(|object| object.drain_gui()).is_ok()
        }));
        let on_event = notifier.sender();
        core.sync
            .on_event(Box::new(move |event| match pairing::status_event(event) {
                StatusEvent::Other => on_event.poke(),
                reduced => on_event.send(StatusMsg::Event(reduced)),
            }));
        let on_store = notifier.sender();
        core.sync.on_store(Box::new(move |_store| on_store.poke()));
        let on_keyring = notifier.sender();
        core.secrets.on_ready(Box::new(move |secrets| {
            on_keyring.send(StatusMsg::Keyring(
                secrets.backend_name().to_owned(),
                secrets.persistent(),
            ));
        }));
        let on_settings = notifier.sender();
        core.settings
            .on_change(Box::new(move || on_settings.poke()));
        let on_seam = notifier.sender();
        seams::on_override(Box::new(move || on_seam.poke()));
        self.as_mut().rust_mut().notifier = Some(notifier);
        self.drain_gui();
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::app_core::{Core, CoreConfig};

    #[test]
    fn an_engine_that_answered_unpaired_before_the_view_existed_corrects_a_stale_pairing() {
        // G21 (E4's first-run routing): the engine starts, publishes (unpaired: the placeholder's values) and goes
        // idle before a view exists, as it can while QML loads at app start. A view made after that shows the
        // engine's status at once and corrects `sync.paired = true` from an earlier run.
        let root = tempfile::tempdir().unwrap();
        let core = Core::start(CoreConfig {
            root: Some(root.path().to_owned()),
            font_dir: "/nonexistent-paperline-fonts".into(),
            memory_keyring: true,
        })
        .unwrap();
        let (tx, progress) = crossbeam_channel::bounded(256);
        core.sync.on_event(Box::new(move |event| {
            if *event == SyncEvent::Progress {
                let _ = tx.try_send(());
            }
        }));
        core.settings.set_bool(pairing::PAIRED_KEY, true);
        core.settings.set_str(pairing::KIND_KEY, "rmfakecloud");
        // Never paired, so the engine sends nothing to it (RFC 5737).
        core.settings
            .set_str(pairing::URL_KEY, "https://192.0.2.10/");
        core.sync.restart(&core);
        progress
            .recv_timeout(Duration::from_secs(10))
            .expect("the engine's first publish");
        let handle = core.sync.handle().expect("an engine runs");
        let (events, status, answered) = running_engine(&handle);
        assert!(answered, "its first publish came before its Progress");
        // A view made now: a gate that has seen no engine.
        let mut gate = EngineGate::new();
        let (shown, new) = gate.observe(Some((&events, &status, answered)));
        assert!(new);
        let shown = shown.expect("the engine answered: its status shows at once");
        assert!(!shown.paired);
        assert_eq!(
            pairing::cached_paired_update(Some(&shown), true),
            Some(false),
            "the stale pairing is corrected"
        );
        core.shutdown(Duration::from_millis(500));
    }
}
