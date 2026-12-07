// SPDX-License-Identifier: AGPL-3.0-or-later
//! `DocumentSession` (contract C7 + CR-E1-8): one open document, created per window by
//! `WindowManager`. Thin shell over `logic::session` and `logic::find` (Task E10 fills the bodies
//! and assigns `session_id`; this declaration is final).
use core::pin::Pin;

use cxx_qt::CxxQtType;
use cxx_qt_lib::{QList, QMap, QMapPair_QString_QVariant, QString, QVariant};

#[cxx_qt::bridge]
pub mod qobject {
    unsafe extern "C++" {
        include!("cxx-qt-lib/qstring.h");
        /// Qt's string type.
        type QString = cxx_qt_lib::QString;
        include!("cxx-qt-lib/qlist.h");
        /// QVariantList.
        type QList_QVariant = cxx_qt_lib::QList<cxx_qt_lib::QVariant>;
        include!("cxx-qt-lib/qmap.h");
        /// QVariantMap.
        type QMap_QString_QVariant = cxx_qt_lib::QMap<cxx_qt_lib::QMapPair_QString_QVariant>;
    }

    #[namespace = "paperline::bridge"]
    extern "RustQt" {
        #[qobject]
        #[qml_element]
        #[qml_uncreatable]
        #[qproperty(u64, session_id, cxx_name = "sessionId", READ, NOTIFY)]
        #[qproperty(QString, doc_id, cxx_name = "docId", READ, NOTIFY)]
        #[qproperty(QString, title, READ, NOTIFY)]
        #[qproperty(QString, parent_name, cxx_name = "parentName", READ, NOTIFY)]
        #[qproperty(i32, page_count, cxx_name = "pageCount", READ, NOTIFY)]
        #[qproperty(i32, current_page, cxx_name = "currentPage", READ, NOTIFY)]
        #[qproperty(QString, status_text, cxx_name = "statusText", READ, NOTIFY)]
        #[qproperty(QString, message_id, cxx_name = "messageId", READ, NOTIFY)]
        #[qproperty(QString, state, READ, NOTIFY)]
        #[qproperty(i32, download_done, cxx_name = "downloadDone", READ, NOTIFY)]
        #[qproperty(i32, download_total, cxx_name = "downloadTotal", READ, NOTIFY)]
        #[qproperty(QString, find_text, cxx_name = "findText", READ, NOTIFY)]
        #[qproperty(bool, find_page_only, cxx_name = "findPageOnly", READ, NOTIFY)]
        #[qproperty(i32, find_count, cxx_name = "findCount", READ, NOTIFY)]
        #[qproperty(i32, find_index, cxx_name = "findIndex", READ, NOTIFY)]
        #[qproperty(QString, find_scanning, cxx_name = "findScanning", READ, NOTIFY)]
        // A page had more matches than shown (C4 round 2); a `//` comment, so it documents nothing else.
        #[qproperty(bool, find_truncated, cxx_name = "findTruncated", READ, NOTIFY)]
        #[qproperty(QList_QVariant, layers, READ, NOTIFY)]
        #[qproperty(QMap_QString_QVariant, page_info, cxx_name = "pageInfo", READ, NOTIFY)]
        #[qproperty(QMap_QString_QVariant, doc_info, cxx_name = "docInfo", READ, NOTIFY)]
        #[qproperty(bool, has_typed_text, cxx_name = "hasTypedText", READ, NOTIFY)]
        #[qproperty(bool, template_hidden, cxx_name = "templateHidden", READ, NOTIFY)]
        #[qproperty(QString, tray_state, cxx_name = "trayState", READ, WRITE = set_tray_state, NOTIFY)]
        #[qproperty(QString, inspector_state, cxx_name = "inspectorState", READ, WRITE = set_inspector_state, NOTIFY)]
        type DocumentSession = super::DocumentSessionRust;

        /// Setter of `trayState`.
        #[cxx_name = "setTrayState"]
        fn set_tray_state(self: Pin<&mut DocumentSession>, value: QString);
        /// Setter of `inspectorState`.
        #[cxx_name = "setInspectorState"]
        fn set_inspector_state(self: Pin<&mut DocumentSession>, value: QString);

        /// Opens a document of the library.
        #[qinvokable]
        fn open(self: Pin<&mut DocumentSession>, doc_id: &QString);
        /// Shows page `n` (0-based).
        #[qinvokable]
        #[cxx_name = "goToPage"]
        fn go_to_page(self: Pin<&mut DocumentSession>, n: i32);
        /// The password of a protected PDF (cleared from the field by the caller).
        #[qinvokable]
        #[cxx_name = "submitPassword"]
        fn submit_password(self: Pin<&mut DocumentSession>, text: &QString);
        /// Starts a search (`page_only`: the current page only).
        #[qinvokable]
        fn find(self: Pin<&mut DocumentSession>, text: &QString, page_only: bool);
        /// The next hit.
        #[qinvokable]
        #[cxx_name = "findNext"]
        fn find_next(self: Pin<&mut DocumentSession>);
        /// The previous hit.
        #[qinvokable]
        #[cxx_name = "findPrev"]
        fn find_prev(self: Pin<&mut DocumentSession>);
        /// Ends the search.
        #[qinvokable]
        #[cxx_name = "closeFind"]
        fn close_find(self: Pin<&mut DocumentSession>);
        /// Shows or hides layer `index`.
        #[qinvokable]
        #[cxx_name = "setLayerVisible"]
        fn set_layer_visible(self: Pin<&mut DocumentSession>, index: i32, on: bool);
        /// Hides or shows the page template.
        #[qinvokable]
        #[cxx_name = "setTemplateHidden"]
        fn set_template_hidden(self: Pin<&mut DocumentSession>, on: bool);
        /// The thumbnail URL of `page` (`image://thumb/...`, CA29).
        #[qinvokable]
        #[cxx_name = "thumbSource"]
        fn thumb_source(self: &DocumentSession, page: i32) -> QString;
        /// Retries a failed open or download.
        #[qinvokable]
        fn retry(self: Pin<&mut DocumentSession>);
        /// Closes the session.
        #[qinvokable]
        fn close(self: Pin<&mut DocumentSession>);
        /// The current page changed.
        #[qsignal]
        #[cxx_name = "pageChanged"]
        fn page_changed(self: Pin<&mut DocumentSession>);
        /// A short notice (`action`: an optional action id).
        #[qsignal]
        fn toast(self: Pin<&mut DocumentSession>, text: QString, action: QString);
        /// The first page can be drawn.
        #[qsignal]
        #[cxx_name = "renderReady"]
        fn render_ready(self: Pin<&mut DocumentSession>);
        /// The window should close (the document went away).
        #[qsignal]
        #[cxx_name = "closeRequested"]
        fn close_requested(self: Pin<&mut DocumentSession>);
    }

    impl cxx_qt::Threading for DocumentSession {}
    impl cxx_qt::Initialize for DocumentSession {}
}

/// Rust state behind `DocumentSession` (Task E10 adds private fields).
#[derive(Default)]
pub struct DocumentSessionRust {
    session_id: u64,
    doc_id: QString,
    title: QString,
    parent_name: QString,
    page_count: i32,
    current_page: i32,
    status_text: QString,
    message_id: QString,
    state: QString,
    download_done: i32,
    download_total: i32,
    find_text: QString,
    find_page_only: bool,
    find_count: i32,
    find_index: i32,
    find_scanning: QString,
    find_truncated: bool,
    layers: QList<QVariant>,
    page_info: QMap<QMapPair_QString_QVariant>,
    doc_info: QMap<QMapPair_QString_QVariant>,
    has_typed_text: bool,
    template_hidden: bool,
    tray_state: QString,
    inspector_state: QString,
}

impl qobject::DocumentSession {
    fn set_tray_state(mut self: Pin<&mut Self>, value: QString) {
        if self.tray_state != value {
            self.as_mut().rust_mut().tray_state = value;
            self.tray_state_changed();
        }
    }
    fn set_inspector_state(mut self: Pin<&mut Self>, value: QString) {
        if self.inspector_state != value {
            self.as_mut().rust_mut().inspector_state = value;
            self.inspector_state_changed();
        }
    }

    fn open(self: Pin<&mut Self>, _doc_id: &QString) {}
    fn go_to_page(self: Pin<&mut Self>, _n: i32) {}
    fn submit_password(self: Pin<&mut Self>, _text: &QString) {}
    fn find(self: Pin<&mut Self>, _text: &QString, _page_only: bool) {}
    fn find_next(self: Pin<&mut Self>) {}
    fn find_prev(self: Pin<&mut Self>) {}
    fn close_find(self: Pin<&mut Self>) {}
    fn set_layer_visible(self: Pin<&mut Self>, _index: i32, _on: bool) {}
    fn set_template_hidden(self: Pin<&mut Self>, _on: bool) {}
    fn thumb_source(&self, _page: i32) -> QString {
        QString::default()
    }
    fn retry(self: Pin<&mut Self>) {}
    fn close(self: Pin<&mut Self>) {}
}

impl cxx_qt::Initialize for qobject::DocumentSession {
    fn initialize(self: Pin<&mut Self>) {}
}
