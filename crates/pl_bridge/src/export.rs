// SPDX-License-Identifier: AGPL-3.0-or-later
//! `ExportController` (contract C7): exports documents to PDF, PNG, SVG or `.rmdoc` off
//! the GUI thread. Thin shell over `logic::export` (Task E15 fills the bodies; this declaration is
//! final).
use core::pin::Pin;

use cxx_qt_lib::{QList, QString, QStringList, QVariant};

// The parent type of the constructor below (cxx-qt declares it in the bridge; its constructor
// declaration is expanded in this module).
use qobject::QObject;

#[cxx_qt::bridge]
pub mod qobject {
    unsafe extern "C++" {
        include!("cxx-qt-lib/qstring.h");
        /// Qt's string type.
        type QString = cxx_qt_lib::QString;
        include!("cxx-qt-lib/qstringlist.h");
        /// Qt's string list.
        type QStringList = cxx_qt_lib::QStringList;
        include!("cxx-qt-lib/qlist.h");
        /// QVariantList.
        type QList_QVariant = cxx_qt_lib::QList<cxx_qt_lib::QVariant>;
    }

    unsafe extern "C++Qt" {
        include!("paperline/instance_singleton.h");
        /// `paperline::bridge::ExportControllerBase`: a QObject with Q_OBJECT, derived from
        /// `paperline::InstanceSingleton<ExportController>`.
        #[qobject]
        #[namespace = "paperline::bridge"]
        type ExportControllerBase;
    }

    #[namespace = "paperline::bridge"]
    extern "RustQt" {
        #[qobject]
        #[qml_element]
        #[qml_singleton]
        #[base = ExportControllerBase]
        #[qproperty(bool, running, READ, NOTIFY)]
        #[qproperty(i32, done, READ, NOTIFY)]
        #[qproperty(i32, total, READ, NOTIFY)]
        type ExportController = super::ExportControllerRust;

        /// Exports `doc_ids` as `format` (`pages`: the page numbers, empty for all) into `dest`.
        #[qinvokable]
        fn start(
            self: Pin<&mut ExportController>,
            doc_ids: &QStringList,
            format: &QString,
            pages: &QList_QVariant,
            dest: &QString,
            dpi: i32,
            keep_password: bool,
        );
        /// Stops the running export.
        #[qinvokable]
        fn cancel(self: Pin<&mut ExportController>);
        /// The export ended (`message`: a message id).
        #[qsignal]
        fn finished(self: Pin<&mut ExportController>, ok: bool, message: QString);
    }

    impl cxx_qt::Threading for ExportController {}
    // The one constructor takes the parent (BridgeInstances passes nullptr). Not
    // `impl cxx_qt::Initialize` (a default constructor): Qt 6.12 builds a default-constructible
    // QML singleton with `new T` and never calls the inherited `InstanceSingleton::create`.
    impl cxx_qt::Constructor<(*mut QObject,), BaseArguments = (*mut QObject,)> for ExportController {}
}

/// Rust state behind `ExportController` (Task E15 adds private fields).
#[derive(Default)]
pub struct ExportControllerRust {
    running: bool,
    done: i32,
    total: i32,
}

impl qobject::ExportController {
    fn start(
        self: Pin<&mut Self>,
        _doc_ids: &QStringList,
        _format: &QString,
        _pages: &QList<QVariant>,
        _dest: &QString,
        _dpi: i32,
        _keep_password: bool,
    ) {
    }
    fn cancel(self: Pin<&mut Self>) {}
}

impl cxx_qt::Constructor<(*mut QObject,)> for qobject::ExportController {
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

    fn new((): ()) -> ExportControllerRust {
        ExportControllerRust::default()
    }

    /// Runs once, right after construction (the owner task fills it).
    fn initialize(self: Pin<&mut Self>, (): ()) {}
}
