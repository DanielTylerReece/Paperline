// SPDX-License-Identifier: AGPL-3.0-or-later
//! `PairingController` (contract C7 + CR-E1-4): server choice, probe, CA trust and the one-time-code
//! pairing. Thin shell over `logic::pairing` (Task E4 fills the bodies; this declaration is final).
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

/// Rust state behind `PairingController` (Task E4 adds private fields).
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
}

impl qobject::PairingController {
    fn set_server(self: Pin<&mut Self>, _kind: &QString, _url: &QString) {}
    fn probe(self: Pin<&mut Self>) {}
    fn trust_ca(self: Pin<&mut Self>, _path: &QString) {}
    fn pair(self: Pin<&mut Self>, _code: &QString) {}
    fn normalize_code(&self, _text: &QString) -> QString {
        QString::default()
    }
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

    /// Runs once, right after construction (the owner task fills it).
    fn initialize(self: Pin<&mut Self>, (): ()) {}
}
