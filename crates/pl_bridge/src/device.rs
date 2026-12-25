// SPDX-License-Identifier: AGPL-3.0-or-later
//! `DeviceController` (contract C7 + CR-E1-9): tablet discovery, the SSH host key, the device
//! password (write-only) and backups. Thin shell over `logic::device` (Task E9): the properties
//! mirror `DeviceView`, the invokables forward to `DeviceCore`, and `drain_gui` shows the core's
//! view (with the test seam's override on top) once per frame.
use core::pin::Pin;
use std::sync::Arc;

use cxx_qt::{CxxQtType, Threading};
use cxx_qt_lib::{
    DateFormat, QDateTime, QList, QMap, QMapPair_QString_QVariant, QString, QStringList, QTimeZone,
    QVariant,
};
use pl_device::discover::DiscoveryConfig;
use pl_device::ssh::TabletModel;
use pl_device::ssh::info::default_page_size;
use pl_secrets::secret::Secret;

use crate::app_core::settings_actor::SettingsHandle;
use crate::app_core::{self, seams};
use crate::logic::device::{
    self, CandidateView, DeviceCore, DeviceEnv, DeviceView, PendingKeyring,
};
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
        include!("cxx-qt-lib/qlist.h");
        /// QVariantList.
        type QList_QVariant = cxx_qt_lib::QList<cxx_qt_lib::QVariant>;
        include!("cxx-qt-lib/qstringlist.h");
        /// Qt's string list.
        type QStringList = cxx_qt_lib::QStringList;
    }

    unsafe extern "C++Qt" {
        include!("paperline/instance_singleton.h");
        /// `paperline::bridge::DeviceControllerBase`: a QObject with Q_OBJECT, derived from
        /// `paperline::InstanceSingleton<DeviceController>`.
        #[qobject]
        #[namespace = "paperline::bridge"]
        type DeviceControllerBase;
    }

    #[namespace = "paperline::bridge"]
    extern "RustQt" {
        #[qobject]
        #[qml_element]
        #[qml_singleton]
        #[base = DeviceControllerBase]
        #[qproperty(QString, state, READ, NOTIFY)]
        #[qproperty(QList_QVariant, candidates, READ, NOTIFY)]
        #[qproperty(QString, address, READ, NOTIFY)]
        #[qproperty(QString, found_by, cxx_name = "foundBy", READ, NOTIFY)]
        #[qproperty(QString, ssh, READ, NOTIFY)]
        #[qproperty(
            QString,
            host_key_fingerprint,
            cxx_name = "hostKeyFingerprint",
            READ,
            NOTIFY
        )]
        #[qproperty(
            QString,
            previous_host_key_fingerprint,
            cxx_name = "previousHostKeyFingerprint",
            READ,
            NOTIFY
        )]
        #[qproperty(QString, model, READ, NOTIFY)]
        // SET-03: the `notebook.page_size` new notebooks take on the tablet shown in `model`
        // (pl-device's `default_page_size`; `rm2` when no known model is shown).
        #[qproperty(QString, default_page_size, cxx_name = "defaultPageSize", READ, NOTIFY)]
        #[qproperty(QString, software, READ, NOTIFY)]
        #[qproperty(QString, info_read_at, cxx_name = "infoReadAt", READ, NOTIFY)]
        #[qproperty(bool, has_password, cxx_name = "hasPassword", READ, NOTIFY)]
        #[qproperty(QString, message, READ, NOTIFY)]
        #[qproperty(QString, message_text, cxx_name = "messageText", READ, NOTIFY)]
        #[qproperty(QString, backup_state, cxx_name = "backupState", READ, NOTIFY)]
        #[qproperty(QString, backup_phase, cxx_name = "backupPhase", READ, NOTIFY)]
        // G46 fix round 1: the retry pass shown (0 outside them) and how many there are at most.
        #[qproperty(i32, backup_pass, cxx_name = "backupPass", READ, NOTIFY)]
        #[qproperty(i32, backup_passes, cxx_name = "backupPasses", READ, CONSTANT, FINAL)]
        #[qproperty(f64, backup_done, cxx_name = "backupDone", READ, NOTIFY)]
        #[qproperty(f64, backup_total, cxx_name = "backupTotal", READ, NOTIFY)]
        #[qproperty(QString, backup_path, cxx_name = "backupPath", READ, NOTIFY)]
        // G46: the message ids of the kinds of file that changed during the finished backup.
        #[qproperty(QStringList, backup_changed, cxx_name = "backupChanged", READ, NOTIFY)]
        #[qproperty(QList_QVariant, backups, READ, NOTIFY)]
        // G39: the backup folder holds more backups than `backups` lists (their total is a lower
        // bound), and the list's message id (`backupsUnreadable`, or "").
        #[qproperty(bool, backups_cut, cxx_name = "backupsCut", READ, NOTIFY)]
        #[qproperty(QString, backups_message, cxx_name = "backupsMessage", READ, NOTIFY)]
        type DeviceController = super::DeviceControllerRust;

        /// Looks for the tablet on the local network.
        #[qinvokable]
        fn discover(self: Pin<&mut DeviceController>);
        /// Stops looking.
        #[qinvokable]
        #[cxx_name = "cancelDiscover"]
        fn cancel_discover(self: Pin<&mut DeviceController>);
        /// Uses the tablet at `addr`.
        #[qinvokable]
        fn choose(self: Pin<&mut DeviceController>, addr: &QString);
        /// Connects and reads the tablet's model and software.
        #[qinvokable]
        fn check(self: Pin<&mut DeviceController>);
        /// Trusts the host key shown.
        #[qinvokable]
        #[cxx_name = "acceptHostKey"]
        fn accept_host_key(self: Pin<&mut DeviceController>);
        /// Forgets the trusted host key.
        #[qinvokable]
        #[cxx_name = "forgetHostKey"]
        fn forget_host_key(self: Pin<&mut DeviceController>);
        /// Stores the tablet's SSH password in the keyring (write-only: nothing reads it back).
        #[qinvokable]
        #[cxx_name = "setPassword"]
        fn set_password(self: Pin<&mut DeviceController>, password: &QString);
        /// Removes the stored password.
        #[qinvokable]
        #[cxx_name = "removePassword"]
        fn remove_password(self: Pin<&mut DeviceController>);
        /// Starts a backup (read-only on the tablet).
        #[qinvokable]
        fn backup(self: Pin<&mut DeviceController>);
        /// Stops the running backup.
        #[qinvokable]
        #[cxx_name = "cancelBackup"]
        fn cancel_backup(self: Pin<&mut DeviceController>);
        /// Re-reads the list of backups.
        #[qinvokable]
        #[cxx_name = "refreshBackups"]
        fn refresh_backups(self: Pin<&mut DeviceController>);
        /// A backup ended (`verified`: every file's hash matched).
        #[qsignal]
        #[cxx_name = "backupFinished"]
        fn backup_finished(self: Pin<&mut DeviceController>, verified: bool, path: QString);
    }

    impl cxx_qt::Threading for DeviceController {}
    // The one constructor takes the parent (BridgeInstances passes nullptr). Not
    // `impl cxx_qt::Initialize` (a default constructor): Qt 6.12 builds a default-constructible
    // QML singleton with `new T` and never calls the inherited `InstanceSingleton::create`.
    impl cxx_qt::Constructor<(*mut QObject,), BaseArguments = (*mut QObject,)> for DeviceController {}
}

/// Rust state behind `DeviceController`.
#[derive(Default)]
pub struct DeviceControllerRust {
    state: QString,
    candidates: QList<QVariant>,
    address: QString,
    found_by: QString,
    ssh: QString,
    host_key_fingerprint: QString,
    previous_host_key_fingerprint: QString,
    model: QString,
    default_page_size: QString,
    software: QString,
    info_read_at: QString,
    has_password: bool,
    message: QString,
    message_text: QString,
    backup_state: QString,
    backup_phase: QString,
    backup_pass: i32,
    backup_passes: i32,
    backup_done: f64,
    backup_total: f64,
    backup_path: QString,
    backup_changed: QStringList,
    backups: QList<QVariant>,
    backups_cut: bool,
    backups_message: QString,
    /// Wakes `drain_gui` (every change of the core's view, the test seam).
    notifier: Option<GuiNotifier<()>>,
    /// The tablet (one per controller, for the whole session).
    device: Option<Arc<DeviceCore>>,
    /// The view the properties show.
    shown: DeviceView,
}

/// A `QString` property's storage in `DeviceControllerRust`.
type Text = fn(&mut DeviceControllerRust) -> &mut QString;
/// A property's NOTIFY signal.
type Changed = fn(Pin<&mut qobject::DeviceController>);

/// The tablet's SSH port: 22, or in test-seams builds PAPERLINE_SEAM_SSH_PORT (1-65535). Release
/// builds never read the variable.
fn ssh_port() -> u16 {
    #[cfg(feature = "test-seams")]
    if let Some(port) = std::env::var("PAPERLINE_SEAM_SSH_PORT")
        .ok()
        .and_then(|v| v.parse::<u16>().ok())
        .filter(|p| *p != 0)
    {
        return port;
    }
    22
}

/// The page size new notebooks take on the tablet whose product name `model` shows (the view's
/// `model` is `TabletModel::display_name`): pl-device's `default_page_size` for that model, and its
/// answer for an unknown model when none is known or read yet.
fn page_size_for(model: &str) -> &'static str {
    [
        TabletModel::Rm1,
        TabletModel::Rm2,
        TabletModel::PaperPro,
        TabletModel::PaperProMove,
    ]
    .iter()
    .find(|known| known.display_name() == model)
    .map_or_else(
        || default_page_size(&TabletModel::Unknown(String::new())),
        default_page_size,
    )
}

/// A string as a `QVariant`.
fn text_variant(value: &str) -> QVariant {
    QVariant::from(&QString::from(value))
}

/// The discovered hosts as a QVariantList of `{address, banner, foundBy}`.
fn candidate_list(candidates: &[CandidateView]) -> QList<QVariant> {
    let mut list = QList::<QVariant>::default();
    for candidate in candidates {
        let mut item = QMap::<QMapPair_QString_QVariant>::default();
        item.insert(QString::from("address"), text_variant(&candidate.address));
        item.insert(QString::from("banner"), text_variant(&candidate.banner));
        item.insert(QString::from("foundBy"), text_variant(candidate.found_by));
        list.append(QVariant::from(&item));
    }
    list
}

/// The backup folders as a QVariantList of `{path, model, taken, takenAt, bytes,
/// bytesApproximate, verified}` (the model as its product name where the slug names one; `takenAt`
/// the start time as `infoReadAt` shows a time, G39; `bytesApproximate` when `bytes` is a lower
/// bound, to be shown as "at least").
fn backup_list(backups: &[pl_device::backup::BackupSummary]) -> QList<QVariant> {
    let mut list = QList::<QVariant>::default();
    for backup in backups {
        let mut item = QMap::<QMapPair_QString_QVariant>::default();
        item.insert(
            QString::from("path"),
            text_variant(&backup.path.to_string_lossy()),
        );
        item.insert(
            QString::from("model"),
            text_variant(&device::model_name(&backup.model)),
        );
        item.insert(QString::from("taken"), text_variant(&backup.taken));
        item.insert(
            QString::from("takenAt"),
            QVariant::from(
                &taken_ms(&backup.taken).map_or_else(|| QString::from(&backup.taken), read_at),
            ),
        );
        // A double holds every size up to 2^53 bytes exactly.
        item.insert(
            QString::from("bytes"),
            QVariant::from(&(backup.bytes as f64)),
        );
        item.insert(
            QString::from("bytesApproximate"),
            QVariant::from(&backup.bytes_approximate),
        );
        item.insert(QString::from("verified"), QVariant::from(&backup.verified));
        list.append(QVariant::from(&item));
    }
    list
}

/// A backup's start time (`BackupSummary::taken`, RFC 3339 UTC: `2023-11-14T22:13:20Z`) in ms
/// since the epoch, or `None` when it is not such a time.
fn taken_ms(taken: &str) -> Option<i64> {
    QDateTime::from_string(&QString::from(taken), DateFormat::ISODate)
        .map(|time| time.to_msecs_since_epoch())
}

/// When the tablet information was read (or a backup was taken): the local date (ISO) and the
/// local time in the user's short format (the same time format as `SyncStatus.lastSync`).
fn read_at(ms: i64) -> QString {
    let zone = QTimeZone::system_time_zone();
    let date = QDateTime::from_msecs_since_epoch(ms, &zone)
        .date()
        .format(&QString::from("yyyy-MM-dd"));
    let time = crate::sync_status::qobject::format_local_time(ms);
    QString::from(&format!("{date} {time}"))
}

/// Where backups go when `tablet.backup_dir` is not set: `<XDG data>/paperline/tablet-backups`
/// (OD-E9-1). The QML tests' seam reads it too (G39), to put synthetic backups where the list looks.
pub(crate) fn default_backup_dir(paths: &pl_store::paths::Paths) -> std::path::PathBuf {
    paths.data.join("tablet-backups")
}

/// Tells `device` about every settings change, on the settings' own thread once the change is in
/// their snapshot: an address typed in Settings (`address_changed`) and another backup folder
/// (`backup_dir_changed`, G39: the list in Settings is of the folder it names). Each returns at once
/// when its setting did not change.
fn follow_settings(settings: &SettingsHandle, device: &Arc<DeviceCore>) {
    let watcher = Arc::downgrade(device);
    settings.on_change(Box::new(move || {
        if let Some(device) = watcher.upgrade() {
            device.address_changed();
            device.backup_dir_changed();
        }
    }));
}

impl qobject::DeviceController {
    fn discover(self: Pin<&mut Self>) {
        if let Some(device) = self.device.as_ref() {
            device.discover();
        }
    }

    fn cancel_discover(self: Pin<&mut Self>) {
        if let Some(device) = self.device.as_ref() {
            device.cancel_discover();
        }
    }

    /// Refuses an address `valid_address` rejects (a `user@`, a port, a space).
    fn choose(self: Pin<&mut Self>, addr: &QString) {
        let addr = addr.to_string();
        if !device::valid_address(&addr) {
            return;
        }
        if let Some(device) = self.device.as_ref() {
            device.choose(&addr);
        }
    }

    fn check(self: Pin<&mut Self>) {
        if let Some(device) = self.device.as_ref() {
            device.check();
        }
    }

    /// Trusts exactly the fingerprint QML shows (this object's `hostKeyFingerprint` property),
    /// never a newer one the core may already hold (I1).
    fn accept_host_key(self: Pin<&mut Self>) {
        let seen = self.host_key_fingerprint.to_string();
        if let Some(device) = self.device.as_ref() {
            device.accept_host_key(&seen);
        }
    }

    fn forget_host_key(self: Pin<&mut Self>) {
        if let Some(device) = self.device.as_ref() {
            device.forget_host_key();
        }
    }

    /// Write-only (spec §12.2): the text becomes a `Secret` (zeroed on drop) in the first
    /// statement and goes to the core; no property, log or signal ever carries it. The `QString`
    /// belongs to QML, which clears its field (E8).
    fn set_password(self: Pin<&mut Self>, password: &QString) {
        let secret = Secret::new(password.to_string().into_bytes());
        if let Some(device) = self.device.as_ref() {
            device.set_password(secret);
        }
    }

    fn remove_password(self: Pin<&mut Self>) {
        if let Some(device) = self.device.as_ref() {
            device.remove_password();
        }
    }

    fn backup(self: Pin<&mut Self>) {
        if let Some(device) = self.device.as_ref() {
            device.backup();
        }
    }

    fn cancel_backup(self: Pin<&mut Self>) {
        if let Some(device) = self.device.as_ref() {
            device.cancel_backup();
        }
    }

    fn refresh_backups(self: Pin<&mut Self>) {
        if let Some(device) = self.device.as_ref() {
            device.refresh_backups();
        }
    }

    /// Shows the core's view with the test seam's override on top (queued by the notifier's
    /// waker; `initialize` runs it once).
    fn drain_gui(mut self: Pin<&mut Self>) {
        if let Some(notifier) = self.notifier.as_ref() {
            notifier.drain_into(&mut Vec::new());
        }
        let Some(core) = self.device.clone() else {
            return;
        };
        let mut view = core.view();
        if let Some(seam) = seams::device_override() {
            device::apply_override(&mut view, &seam);
        }
        self.as_mut().show(view);
    }

    /// Sets every property whose value in `view` differs from what is shown and emits its signal;
    /// then `backupFinished` once per backup that ended since the last drain.
    fn show(mut self: Pin<&mut Self>, view: DeviceView) {
        let old = std::mem::take(&mut self.as_mut().rust_mut().shown);
        let texts: [(&str, &str, Text, Changed); 11] = [
            (view.state, old.state, |r| &mut r.state, Self::state_changed),
            (
                view.address.as_str(),
                old.address.as_str(),
                |r| &mut r.address,
                Self::address_changed,
            ),
            (
                view.found_by,
                old.found_by,
                |r| &mut r.found_by,
                Self::found_by_changed,
            ),
            (view.ssh, old.ssh, |r| &mut r.ssh, Self::ssh_changed),
            (
                view.host_key_fingerprint.as_str(),
                old.host_key_fingerprint.as_str(),
                |r| &mut r.host_key_fingerprint,
                Self::host_key_fingerprint_changed,
            ),
            (
                view.previous_host_key_fingerprint.as_str(),
                old.previous_host_key_fingerprint.as_str(),
                |r| &mut r.previous_host_key_fingerprint,
                Self::previous_host_key_fingerprint_changed,
            ),
            (
                view.model.as_str(),
                old.model.as_str(),
                |r| &mut r.model,
                Self::model_changed,
            ),
            (
                view.software.as_str(),
                old.software.as_str(),
                |r| &mut r.software,
                Self::software_changed,
            ),
            (
                view.backup_state,
                old.backup_state,
                |r| &mut r.backup_state,
                Self::backup_state_changed,
            ),
            (
                view.backup_phase,
                old.backup_phase,
                |r| &mut r.backup_phase,
                Self::backup_phase_changed,
            ),
            (
                view.backup_path.as_str(),
                old.backup_path.as_str(),
                |r| &mut r.backup_path,
                Self::backup_path_changed,
            ),
        ];
        for (new, before, field, changed) in texts {
            if new != before {
                let mut rust = self.as_mut().rust_mut();
                *field(&mut rust) = QString::from(new);
                changed(self.as_mut());
            }
        }
        // Compared with the property itself, so the first drain sets it before any model is shown.
        let size = QString::from(page_size_for(&view.model));
        if self.default_page_size != size {
            self.as_mut().rust_mut().default_page_size = size;
            self.as_mut().default_page_size_changed();
        }
        if view.message != old.message {
            self.as_mut().rust_mut().message = QString::from(view.message);
            self.as_mut().message_changed();
        }
        if view.message != old.message || view.host_key_fingerprint != old.host_key_fingerprint {
            let text = device::message_text(view.message, &view.host_key_fingerprint);
            if self.message_text != QString::from(text.as_str()) {
                self.as_mut().rust_mut().message_text = QString::from(text.as_str());
                self.as_mut().message_text_changed();
            }
        }
        if view.info_read_ms != old.info_read_ms {
            self.as_mut().rust_mut().info_read_at =
                view.info_read_ms.map_or_else(QString::default, read_at);
            self.as_mut().info_read_at_changed();
        }
        if view.has_password != old.has_password {
            self.as_mut().rust_mut().has_password = view.has_password;
            self.as_mut().has_password_changed();
        }
        if view.backup_pass != old.backup_pass {
            self.as_mut().rust_mut().backup_pass = i32::try_from(view.backup_pass).unwrap_or(0);
            self.as_mut().backup_pass_changed();
        }
        if view.backup_done != old.backup_done {
            // A double holds every byte count up to 2^53 exactly.
            self.as_mut().rust_mut().backup_done = view.backup_done as f64;
            self.as_mut().backup_done_changed();
        }
        if view.backup_total != old.backup_total {
            self.as_mut().rust_mut().backup_total = view.backup_total as f64;
            self.as_mut().backup_total_changed();
        }
        if view.candidates != old.candidates {
            self.as_mut().rust_mut().candidates = candidate_list(&view.candidates);
            self.as_mut().candidates_changed();
        }
        if view.backup_changed != old.backup_changed {
            let mut ids = QList::<QString>::default();
            for id in &view.backup_changed {
                ids.append(QString::from(*id));
            }
            self.as_mut().rust_mut().backup_changed = QStringList::from(&ids);
            self.as_mut().backup_changed_changed();
        }
        if view.backups != old.backups {
            self.as_mut().rust_mut().backups = backup_list(&view.backups);
            self.as_mut().backups_changed();
        }
        if view.backups_cut != old.backups_cut {
            self.as_mut().rust_mut().backups_cut = view.backups_cut;
            self.as_mut().backups_cut_changed();
        }
        if view.backups_message != old.backups_message {
            self.as_mut().rust_mut().backups_message = QString::from(view.backups_message);
            self.as_mut().backups_message_changed();
        }
        // One signal per finished backup (the core's counter), so a backup that started and
        // ended between two drains, or the same failure twice, still signals.
        let signals = device::backup_signals(old.backups_finished, view.backups_finished);
        let verified = view.backup_state == "verified";
        self.as_mut().rust_mut().shown = view;
        for _ in 0..signals {
            let path = self.backup_path.clone();
            self.as_mut().backup_finished(verified, path);
        }
    }
}

impl cxx_qt::Constructor<(*mut QObject,)> for qobject::DeviceController {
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

    fn new((): ()) -> DeviceControllerRust {
        DeviceControllerRust {
            backup_passes: i32::try_from(pl_device::backup::RETRY_PASSES).unwrap_or(i32::MAX),
            ..DeviceControllerRust::default()
        }
    }

    /// Runs once, right after construction: builds the tablet core over the app core (its
    /// settings, a keyring that waits until the Secret Service has answered, the runtime), one
    /// subscription each to the settings (an address typed in Settings) and the test seam, then
    /// the first frame. Nothing reaches the network until the user asks.
    fn initialize(mut self: Pin<&mut Self>, (): ()) {
        let Some(core) = app_core::current() else {
            tracing::error!("DeviceController: no core");
            return;
        };
        let thread = self.qt_thread();
        let notifier = GuiNotifier::new(Box::new(move || {
            thread.queue(|object| object.drain_gui()).is_ok()
        }));
        let on_change = notifier.sender();
        let (keyring, open) = PendingKeyring::new();
        core.secrets.on_ready(open);
        let device = DeviceCore::new(DeviceEnv {
            settings: Arc::new(core.settings.clone()),
            secrets: Arc::new(keyring),
            rt: core.rt.clone(),
            on_change: Box::new(move || on_change.poke()),
            network: None,
            ssh_port: ssh_port(),
            default_backup_dir: default_backup_dir(&core.paths),
            discovery: DiscoveryConfig::default(),
        });
        follow_settings(&core.settings, &device);
        let on_seam = notifier.sender();
        seams::on_override(Box::new(move || on_seam.poke()));
        self.as_mut().rust_mut().notifier = Some(notifier);
        self.as_mut().rust_mut().device = Some(device);
        self.drain_gui();
    }
}

#[cfg(all(test, feature = "test-seams"))]
mod seam_tests {
    #[test]
    fn the_seam_port_replaces_22_in_test_seam_builds() {
        // SAFETY: nextest runs each test in a process of its own, so no other thread reads the
        // environment while this one writes it.
        unsafe { std::env::set_var("PAPERLINE_SEAM_SSH_PORT", "2222") };
        assert_eq!(super::ssh_port(), 2222);
        // SAFETY: as above.
        unsafe { std::env::set_var("PAPERLINE_SEAM_SSH_PORT", "0") };
        assert_eq!(super::ssh_port(), 22, "0 is not a port");
        // SAFETY: as above.
        unsafe { std::env::set_var("PAPERLINE_SEAM_SSH_PORT", "70000") };
        assert_eq!(super::ssh_port(), 22, "out of range");
    }
}

#[cfg(all(test, not(feature = "test-seams")))]
mod release_tests {
    #[test]
    fn release_builds_never_read_the_seam_port() {
        // SAFETY: nextest runs each test in a process of its own, so no other thread reads the
        // environment while this one writes it.
        unsafe { std::env::set_var("PAPERLINE_SEAM_SSH_PORT", "2222") };
        assert_eq!(super::ssh_port(), 22);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pl_device::backup::BackupSummary;

    #[test]
    fn each_tablet_model_gives_its_page_size() {
        for (model, size) in [
            (TabletModel::Rm1, "rm2"),
            (TabletModel::Rm2, "rm2"),
            (TabletModel::PaperPro, "rmpp"),
            (TabletModel::PaperProMove, "rmppm"),
        ] {
            assert_eq!(page_size_for(model.display_name()), size, "{model:?}");
            assert_eq!(
                page_size_for(model.display_name()),
                default_page_size(&model)
            );
        }
    }

    #[test]
    fn an_unknown_or_unread_model_gives_the_fallback() {
        let fallback = default_page_size(&TabletModel::Unknown(String::new()));
        assert_eq!(fallback, "rm2");
        for model in ["", "Board", "reMarkable 3", "remarkable paper pro"] {
            assert_eq!(page_size_for(model), fallback, "{model}");
        }
    }

    /// Each listed backup's map carries whether its size is a lower bound (`bytesApproximate`),
    /// beside the other five keys, so the screen that renders the list can say "at least".
    #[test]
    fn the_backup_list_says_which_sizes_are_lower_bounds() {
        let summary = |bytes: u64, bytes_approximate: bool| BackupSummary {
            path: std::path::PathBuf::from("/backups/rm2-20231114-221320"),
            model: "rm2".to_owned(),
            taken: "2023-11-14T22:13:20Z".to_owned(),
            bytes,
            bytes_approximate,
            verified: false,
        };
        let list = backup_list(&[summary(10, true), summary(42, false)]);
        let item = |index: isize| {
            list.get(index)
                .and_then(|item| item.value::<QMap<QMapPair_QString_QVariant>>())
                .unwrap()
        };
        let field = |index: isize, key: &str| item(index).get(&QString::from(key)).unwrap();
        assert_eq!(field(0, "bytesApproximate").value::<bool>(), Some(true));
        assert_eq!(field(0, "bytes").value::<f64>(), Some(10.0));
        assert_eq!(field(1, "bytesApproximate").value::<bool>(), Some(false));
        assert_eq!(field(1, "bytes").value::<f64>(), Some(42.0));
        assert_eq!(item(0).len(), 7);
    }

    /// G39: each listed backup carries when it was taken as the card shows times (`infoReadAt`'s
    /// local date and short time), from its RFC 3339 start time; a start time that is not one is
    /// shown as it is.
    #[test]
    fn the_backup_list_shows_when_each_backup_was_taken() {
        assert_eq!(taken_ms("2023-11-14T22:13:20Z"), Some(1_700_000_000_000));
        assert_eq!(taken_ms("not a time"), None);
        let summary = |taken: &str| BackupSummary {
            path: std::path::PathBuf::from("/backups/rm2-20231114-221320"),
            model: "rm2".to_owned(),
            taken: taken.to_owned(),
            bytes: 1,
            bytes_approximate: false,
            verified: true,
        };
        let list = backup_list(&[summary("2023-11-14T22:13:20Z"), summary("not a time")]);
        let taken_at = |index: isize| {
            list.get(index)
                .and_then(|item| item.value::<QMap<QMapPair_QString_QVariant>>())
                .and_then(|item| item.get(&QString::from("takenAt")))
                .and_then(|value| value.value::<QString>())
                .map(|text| text.to_string())
        };
        let expected = read_at(1_700_000_000_000).to_string();
        assert!(expected.contains("2023-11-1"), "{expected}");
        assert_eq!(taken_at(0), Some(expected));
        assert_eq!(taken_at(1).as_deref(), Some("not a time"));
    }
}

#[cfg(test)]
mod settings_tests {
    //! The removal of the tablet's password over the app's own settings actor (G29): the marker
    //! reaches settings.toml whatever waits there, and a marker that cannot be saved is shown.
    use std::path::Path;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    use pl_device::discover::DiscoveryConfig;
    use pl_secrets::memory::MemoryStore;
    use pl_secrets::secret::{Secret, SecretKey, SecretKind};
    use pl_secrets::store::{BoxFuture, SecretError, SecretStore};
    use pl_store::settings::Settings;
    use pl_testkit::ssh::{SshFixture, tablet_tree};

    use crate::app_core::settings_actor::SettingsHandle;
    use crate::logic::SettingsAccess;
    use crate::logic::device::{
        ADDRESS_KEY, BACKUP_DIR_KEY, DeviceCore, DeviceEnv, HOST_KEY_KEY, WITHDRAWN_KEY,
    };

    const KEY: &str = "SHA256:synthetic-tablet-key";
    const PASSWORD: &str = "fixture-password";
    const WAIT: Duration = Duration::from_secs(20);

    /// A system keyring (it keeps what it stores) that refuses deletes as locked while `refuse` is
    /// set.
    struct Keyring {
        inner: MemoryStore,
        refuse: AtomicBool,
    }

    impl Keyring {
        fn new(refuse: bool) -> Arc<Keyring> {
            Arc::new(Keyring {
                inner: MemoryStore::new(),
                refuse: AtomicBool::new(refuse),
            })
        }
    }

    impl SecretStore for Keyring {
        fn get<'a>(
            &'a self,
            key: &'a SecretKey,
        ) -> BoxFuture<'a, Result<Option<Secret>, SecretError>> {
            self.inner.get(key)
        }
        fn set<'a>(
            &'a self,
            key: &'a SecretKey,
            value: Secret,
        ) -> BoxFuture<'a, Result<(), SecretError>> {
            self.inner.set(key, value)
        }
        fn delete<'a>(&'a self, key: &'a SecretKey) -> BoxFuture<'a, Result<(), SecretError>> {
            Box::pin(async move {
                if self.refuse.load(Ordering::SeqCst) {
                    return Err(SecretError::Locked);
                }
                self.inner.delete(key).await
            })
        }
        fn backend_name(&self) -> &str {
            self.inner.backend_name()
        }
        fn persistent(&self) -> bool {
            true
        }
    }

    fn password_key(fingerprint: &str) -> SecretKey {
        SecretKey {
            kind: SecretKind::SshPassword,
            scope: fingerprint.to_owned(),
        }
    }

    /// A core whose keyring refuses every delete and whose tablet never answers.
    fn core(
        rt: &tokio::runtime::Runtime,
        settings: &SettingsHandle,
        dir: &Path,
    ) -> Arc<DeviceCore> {
        core_with(rt, settings, dir, Keyring::new(true), 1)
    }

    fn core_with(
        rt: &tokio::runtime::Runtime,
        settings: &SettingsHandle,
        dir: &Path,
        keyring: Arc<Keyring>,
        ssh_port: u16,
    ) -> Arc<DeviceCore> {
        DeviceCore::new(DeviceEnv {
            settings: Arc::new(settings.clone()),
            secrets: keyring,
            rt: rt.handle().clone(),
            on_change: Box::new(|| {}),
            network: None,
            ssh_port,
            default_backup_dir: dir.join("backups"),
            discovery: DiscoveryConfig::default(),
        })
    }

    fn wait_for(what: &str, f: impl Fn() -> bool) {
        let start = Instant::now();
        while !f() {
            assert!(start.elapsed() < WAIT, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// The marker settings.toml holds.
    fn saved(path: &Path) -> Option<String> {
        Settings::load(path).ok()?.get_str(WITHDRAWN_KEY)
    }

    #[test]
    fn a_removal_under_a_full_settings_queue_reaches_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.toml");
        let rt = tokio::runtime::Runtime::new().unwrap();
        let settings = SettingsHandle::start(path.clone());
        settings.set_str(HOST_KEY_KEY, KEY);
        assert!(settings.barrier(WAIT));
        let device = core(&rt, &settings, dir.path());
        // The settings are busy, and more updates wait than they take.
        let (held_tx, held) = crossbeam_channel::bounded(1);
        let (release, released) = crossbeam_channel::bounded::<()>(1);
        settings.update(move |_| {
            let _ = held_tx.send(());
            let _ = released.recv_timeout(WAIT);
        });
        held.recv_timeout(WAIT).unwrap();
        for _ in 0..1_000 {
            settings.update(|_| {});
        }
        device.remove_password();
        wait_for("keyringNotChanged", || {
            device.view().message == "keyringNotChanged"
        });
        release.send(()).unwrap();
        let marker = format!(" {KEY}");
        wait_for("the marker in the file", || {
            saved(&path).as_deref() == Some(marker.as_str())
        });
        settings.stop();
        // The next start knows the removal.
        let again = SettingsHandle::start(path);
        let device = core(&rt, &again, dir.path());
        let view = device.view();
        assert!(view.has_password);
        assert_eq!(view.message, "keyringNotChanged");
        again.stop();
    }

    #[test]
    fn a_removal_the_settings_cannot_save_says_so_until_they_can() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("config");
        std::fs::create_dir(&folder).unwrap();
        let path = folder.join("settings.toml");
        let rt = tokio::runtime::Runtime::new().unwrap();
        let settings = SettingsHandle::start(path.clone());
        settings.set_str(HOST_KEY_KEY, KEY);
        assert!(settings.flush(WAIT));
        let device = core(&rt, &settings, dir.path());
        // A regular file where the settings folder was: the save fails even as root (CI).
        std::fs::remove_dir_all(&folder).unwrap();
        std::fs::write(&folder, b"").unwrap();
        device.remove_password();
        wait_for("withdrawalNotSaved", || {
            device.view().message == "withdrawalNotSaved"
        });
        assert_eq!(settings.save_error(), Some("notWritable"));
        std::fs::remove_file(&folder).unwrap();
        std::fs::create_dir(&folder).unwrap();
        wait_for("keyringNotChanged", || {
            device.view().message == "keyringNotChanged"
        });
        assert_eq!(saved(&path).as_deref(), Some(format!(" {KEY}").as_str()));
        settings.stop();
    }

    /// G29 fix round 1, I1: a settings.toml that is damaged, deleted or reset takes the removal's
    /// marker with it; the key confirmed again never signs in with what the keyring still holds.
    #[test]
    fn a_lost_settings_file_never_brings_a_removed_password_back() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let tree = tempfile::tempdir().unwrap();
        tablet_tree(tree.path(), 1, 1).unwrap();
        let fixture = rt.block_on(SshFixture::start(tree.path(), PASSWORD));
        let fingerprint = fixture.fingerprint();
        let port = fixture.addr().port();
        for lost in ["damaged", "deleted", "reset"] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("settings.toml");
            // Session 1: the user removed the password while the keyring refused the delete.
            let keyring = Keyring::new(true);
            rt.block_on(keyring.set(
                &password_key(&fingerprint),
                Secret::new(PASSWORD.as_bytes().to_vec()),
            ))
            .unwrap();
            let settings = SettingsHandle::start(path.clone());
            settings.set_str(ADDRESS_KEY, "127.0.0.1");
            settings.set_str(HOST_KEY_KEY, &fingerprint);
            assert!(settings.barrier(WAIT));
            let device = core_with(&rt, &settings, dir.path(), Arc::clone(&keyring), port);
            device.remove_password();
            wait_for("keyringNotChanged", || {
                device.view().message == "keyringNotChanged"
            });
            wait_for("the marker in the file", || {
                saved(&path).is_some_and(|m| m.contains(&fingerprint))
            });
            settings.stop();
            drop(device);
            match lost {
                "damaged" => std::fs::write(&path, b"[tablet\nnot toml").unwrap(),
                "deleted" => std::fs::remove_file(&path).unwrap(),
                _ => std::fs::write(&path, b"").unwrap(),
            }
            // Session 2: the defaults. The keyring works again and still holds the password; the
            // user enters the address and confirms the tablet's key again.
            keyring.refuse.store(false, Ordering::SeqCst);
            let settings = SettingsHandle::start(path.clone());
            settings.set_str(ADDRESS_KEY, "127.0.0.1");
            assert!(settings.barrier(WAIT));
            let device = core_with(&rt, &settings, dir.path(), Arc::clone(&keyring), port);
            device.check();
            wait_for("hostKeyUnknown", || device.view().ssh == "hostKeyUnknown");
            device.accept_host_key(&device.view().host_key_fingerprint);
            wait_for("the check's end", || {
                matches!(device.view().ssh, "authNeeded" | "reachable")
            });
            let view = device.view();
            assert_eq!(
                (view.ssh, view.message),
                ("authNeeded", "passwordNeeded"),
                "{lost}"
            );
            assert_eq!(fixture.auth_attempts(), 0, "{lost}: never sent");
            assert!(
                rt.block_on(keyring.get(&password_key(&fingerprint)))
                    .unwrap()
                    .is_none(),
                "{lost}: the leftover is deleted"
            );
            settings.stop();
        }
    }

    /// G39: a backup folder chosen in Settings reaches the core through the app's settings actor,
    /// and the list shows that folder's backups without anyone asking for a refresh.
    #[test]
    fn a_backup_folder_chosen_in_the_settings_is_listed() {
        let dir = tempfile::tempdir().unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let settings = SettingsHandle::start(dir.path().join("settings.toml"));
        let device = core_with(&rt, &settings, dir.path(), Keyring::new(false), 1);
        super::follow_settings(&settings, &device);
        let chosen = dir.path().join("chosen");
        std::fs::create_dir_all(chosen.join("rm2-20231114-221320")).unwrap();
        settings.set_str(BACKUP_DIR_KEY, chosen.to_str().unwrap());
        wait_for("the chosen folder's backup", || {
            device
                .view()
                .backups
                .first()
                .is_some_and(|b| b.path.starts_with(&chosen))
        });
        settings.stop();
    }

    /// G29 fix round 1, Minor 2: forgetting the key reaches settings.toml however many updates
    /// wait, so the next start does not trust it again.
    #[test]
    fn a_forget_under_a_full_settings_queue_reaches_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.toml");
        let rt = tokio::runtime::Runtime::new().unwrap();
        let settings = SettingsHandle::start(path.clone());
        settings.set_str(HOST_KEY_KEY, KEY);
        assert!(settings.barrier(WAIT));
        let keyring = Keyring::new(false);
        let device = core_with(&rt, &settings, dir.path(), keyring, 1);
        let (held_tx, held) = crossbeam_channel::bounded(1);
        let (release, released) = crossbeam_channel::bounded::<()>(1);
        settings.update(move |_| {
            let _ = held_tx.send(());
            let _ = released.recv_timeout(WAIT);
        });
        held.recv_timeout(WAIT).unwrap();
        for _ in 0..1_000 {
            settings.update(|_| {});
        }
        device.forget_host_key();
        wait_for("forgotten", || {
            device.view().host_key_fingerprint.is_empty()
        });
        release.send(()).unwrap();
        assert!(settings.flush(WAIT));
        assert_eq!(
            Settings::load(&path)
                .unwrap()
                .get_str(HOST_KEY_KEY)
                .as_deref(),
            Some("")
        );
        settings.stop();
    }
}
