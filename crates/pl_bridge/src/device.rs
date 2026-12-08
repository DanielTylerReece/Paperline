// SPDX-License-Identifier: AGPL-3.0-or-later
//! `DeviceController` (contract C7 + CR-E1-9): tablet discovery, the SSH host key, the device
//! password (write-only) and backups. Thin shell over `logic::device` (Task E9 fills the bodies;
//! this declaration is final).
use core::pin::Pin;

use cxx_qt_lib::{QList, QString, QVariant};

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
        #[qproperty(QString, software, READ, NOTIFY)]
        #[qproperty(QString, info_read_at, cxx_name = "infoReadAt", READ, NOTIFY)]
        #[qproperty(bool, has_password, cxx_name = "hasPassword", READ, NOTIFY)]
        #[qproperty(QString, message, READ, NOTIFY)]
        #[qproperty(QString, message_text, cxx_name = "messageText", READ, NOTIFY)]
        #[qproperty(QString, backup_state, cxx_name = "backupState", READ, NOTIFY)]
        #[qproperty(QString, backup_phase, cxx_name = "backupPhase", READ, NOTIFY)]
        #[qproperty(f64, backup_done, cxx_name = "backupDone", READ, NOTIFY)]
        #[qproperty(f64, backup_total, cxx_name = "backupTotal", READ, NOTIFY)]
        #[qproperty(QString, backup_path, cxx_name = "backupPath", READ, NOTIFY)]
        #[qproperty(QList_QVariant, backups, READ, NOTIFY)]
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

/// Rust state behind `DeviceController` (Task E9 adds private fields).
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
    software: QString,
    info_read_at: QString,
    has_password: bool,
    message: QString,
    message_text: QString,
    backup_state: QString,
    backup_phase: QString,
    backup_done: f64,
    backup_total: f64,
    backup_path: QString,
    backups: QList<QVariant>,
}

impl qobject::DeviceController {
    fn discover(self: Pin<&mut Self>) {}
    fn cancel_discover(self: Pin<&mut Self>) {}
    fn choose(self: Pin<&mut Self>, _addr: &QString) {}
    fn check(self: Pin<&mut Self>) {}
    fn accept_host_key(self: Pin<&mut Self>) {}
    fn forget_host_key(self: Pin<&mut Self>) {}
    fn set_password(self: Pin<&mut Self>, _password: &QString) {}
    fn remove_password(self: Pin<&mut Self>) {}
    fn backup(self: Pin<&mut Self>) {}
    fn cancel_backup(self: Pin<&mut Self>) {}
    fn refresh_backups(self: Pin<&mut Self>) {}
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
        DeviceControllerRust::default()
    }

    /// Runs once, right after construction (the owner task fills it).
    fn initialize(self: Pin<&mut Self>, (): ()) {}
}
