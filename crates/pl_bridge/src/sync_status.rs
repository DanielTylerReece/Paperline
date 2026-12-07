// SPDX-License-Identifier: AGPL-3.0-or-later
//! `SyncStatus` (contract C7 + CR-E1-3): connection, pairing, progress and notices. Thin shell over
//! `logic::pairing` (Task E4 fills the bodies; this declaration is final).
use core::pin::Pin;

use cxx_qt_lib::QString;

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

/// Rust state behind `SyncStatus` (Task E4 adds private fields).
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
}

impl qobject::SyncStatus {
    fn sync_now(self: Pin<&mut Self>) {}
    fn verify_library(self: Pin<&mut Self>) {}
    fn unpair(self: Pin<&mut Self>, _delete_cache: bool) {}
    fn window_focused(self: Pin<&mut Self>) {}
    fn dismiss_cloud_limit_warning(self: Pin<&mut Self>) {}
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

    /// Runs once, right after construction (the owner task fills it).
    fn initialize(self: Pin<&mut Self>, (): ()) {}
}
