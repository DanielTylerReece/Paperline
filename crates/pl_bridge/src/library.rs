// SPDX-License-Identifier: AGPL-3.0-or-later
//! `LibraryModel` (contract C7 + CR-E1-6): the library list model, its view state, filters, tags,
//! selection and zoom. Thin shell over `logic::library` (Task E5 fills the bodies and the roles;
//! this declaration is final).
use core::pin::Pin;

use cxx_qt::CxxQtType;
use cxx_qt_lib::{
    QHash, QHashPair_i32_QByteArray, QList, QMap, QMapPair_QString_QVariant, QModelIndex, QString,
    QStringList, QVariant,
};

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
        include!("cxx-qt-lib/qvariant.h");
        /// Qt's variant.
        type QVariant = cxx_qt_lib::QVariant;
        include!("cxx-qt-lib/qlist.h");
        /// QVariantList.
        type QList_QVariant = cxx_qt_lib::QList<cxx_qt_lib::QVariant>;
        /// The role list of `dataChanged`.
        type QList_i32 = cxx_qt_lib::QList<i32>;
        include!("cxx-qt-lib/qmap.h");
        /// QVariantMap.
        type QMap_QString_QVariant = cxx_qt_lib::QMap<cxx_qt_lib::QMapPair_QString_QVariant>;
        include!("cxx-qt-lib/qmodelindex.h");
        /// Qt's model index.
        type QModelIndex = cxx_qt_lib::QModelIndex;
        include!("cxx-qt-lib/qhash.h");
        /// The return type of `roleNames`.
        type QHash_i32_QByteArray = cxx_qt_lib::QHash<cxx_qt_lib::QHashPair_i32_QByteArray>;
    }

    unsafe extern "C++Qt" {
        include!("paperline/instance_singleton.h");
        /// `paperline::bridge::LibraryModelBase`: a QAbstractListModel with Q_OBJECT, derived from
        /// `paperline::InstanceSingleton<LibraryModel, QAbstractListModel>`.
        #[qobject]
        #[namespace = "paperline::bridge"]
        type LibraryModelBase;
    }

    #[namespace = "paperline::bridge"]
    extern "RustQt" {
        #[qobject]
        #[qml_element]
        #[qml_singleton]
        #[base = LibraryModelBase]
        #[qproperty(QString, view, READ, WRITE = set_view, NOTIFY)]
        #[qproperty(QString, folder_id, cxx_name = "folderId", READ, NOTIFY)]
        #[qproperty(QStringList, breadcrumb, READ, NOTIFY)]
        #[qproperty(QStringList, breadcrumb_ids, cxx_name = "breadcrumbIds", READ, NOTIFY)]
        #[qproperty(QString, filter, READ, WRITE = set_filter, NOTIFY)]
        #[qproperty(QString, sort_key, cxx_name = "sortKey", READ, WRITE = set_sort_key, NOTIFY)]
        #[qproperty(bool, descending, READ, WRITE = set_descending, NOTIFY)]
        #[qproperty(i32, count_all, cxx_name = "countAll", READ, NOTIFY)]
        #[qproperty(i32, count_notebooks, cxx_name = "countNotebooks", READ, NOTIFY)]
        #[qproperty(i32, count_pdf, cxx_name = "countPdf", READ, NOTIFY)]
        #[qproperty(i32, count_epub, cxx_name = "countEpub", READ, NOTIFY)]
        #[qproperty(i32, count_folders, cxx_name = "countFolders", READ, NOTIFY)]
        // Rows in the model (a `//` comment: a `///` here would document the whole type).
        #[qproperty(i32, count, READ, NOTIFY)]
        #[qproperty(i32, selection_count, cxx_name = "selectionCount", READ, NOTIFY)]
        #[qproperty(i32, current_row, cxx_name = "currentRow", READ, WRITE = set_current_row, NOTIFY)]
        // "grid" or "list" (settings key `library.layout`). Not `layout`: its NOTIFY `layoutChanged()`
        // would hide QAbstractItemModel::layoutChanged (E1b review I-1).
        #[qproperty(QString, layout_mode, cxx_name = "layoutMode", READ, WRITE = set_layout_mode, NOTIFY)]
        #[qproperty(f64, grid_zoom, cxx_name = "gridZoom", READ, WRITE = set_grid_zoom, NOTIFY)]
        #[qproperty(QString, empty_reason, cxx_name = "emptyReason", READ, NOTIFY)]
        #[qproperty(QString, tag_tab, cxx_name = "tagTab", READ, WRITE = set_tag_tab, NOTIFY)]
        #[qproperty(QStringList, selected_tags, cxx_name = "selectedTags", READ, WRITE = set_selected_tags, NOTIFY)]
        #[qproperty(QList_QVariant, all_tags, cxx_name = "allTags", READ, NOTIFY)]
        #[qproperty(i32, count_tag_pages, cxx_name = "countTagPages", READ, NOTIFY)]
        #[qproperty(i32, count_tag_documents, cxx_name = "countTagDocuments", READ, NOTIFY)]
        #[qproperty(bool, loading, READ, NOTIFY)]
        type LibraryModel = super::LibraryModelRust;

        /// Setter of `view`.
        #[cxx_name = "setView"]
        fn set_view(self: Pin<&mut LibraryModel>, value: QString);
        /// Setter of `filter`.
        #[cxx_name = "setFilter"]
        fn set_filter(self: Pin<&mut LibraryModel>, value: QString);
        /// Setter of `sortKey`.
        #[cxx_name = "setSortKey"]
        fn set_sort_key(self: Pin<&mut LibraryModel>, value: QString);
        /// Setter of `descending`.
        #[cxx_name = "setDescending"]
        fn set_descending(self: Pin<&mut LibraryModel>, value: bool);
        /// Setter of `currentRow`.
        #[cxx_name = "setCurrentRow"]
        fn set_current_row(self: Pin<&mut LibraryModel>, value: i32);
        /// Setter of `layoutMode`.
        #[cxx_name = "setLayoutMode"]
        fn set_layout_mode(self: Pin<&mut LibraryModel>, value: QString);
        /// Setter of `gridZoom`.
        #[cxx_name = "setGridZoom"]
        fn set_grid_zoom(self: Pin<&mut LibraryModel>, value: f64);
        /// Setter of `tagTab`.
        #[cxx_name = "setTagTab"]
        fn set_tag_tab(self: Pin<&mut LibraryModel>, value: QString);
        /// Setter of `selectedTags`.
        #[cxx_name = "setSelectedTags"]
        fn set_selected_tags(self: Pin<&mut LibraryModel>, value: QStringList);

        /// Opens a folder (its id; "" is the root).
        #[qinvokable]
        #[cxx_name = "openFolder"]
        fn open_folder(self: Pin<&mut LibraryModel>, id: &QString);
        /// Goes up one folder.
        #[qinvokable]
        fn back(self: Pin<&mut LibraryModel>);
        /// Selects `row` (`mode`: replace, toggle or range).
        #[qinvokable]
        fn select(self: Pin<&mut LibraryModel>, row: i32, mode: &QString);
        /// Selects every row.
        #[qinvokable]
        #[cxx_name = "selectAll"]
        fn select_all(self: Pin<&mut LibraryModel>);
        /// Clears the selection.
        #[qinvokable]
        #[cxx_name = "clearSelection"]
        fn clear_selection(self: Pin<&mut LibraryModel>);
        /// Opens the folder or document of `row`.
        #[qinvokable]
        fn activate(self: Pin<&mut LibraryModel>, row: i32);
        /// The selected documents, summarised for the inspector.
        #[qinvokable]
        #[cxx_name = "selectionSummary"]
        fn selection_summary(self: &LibraryModel) -> QList_QVariant;
        /// Retries a failed download.
        #[qinvokable]
        fn retry(self: Pin<&mut LibraryModel>, doc_id: &QString);
        /// The details of one document (inspector).
        #[qinvokable]
        #[cxx_name = "detailsOf"]
        fn details_of(self: &LibraryModel, doc_id: &QString) -> QMap_QString_QVariant;
        /// One grid zoom step up.
        #[qinvokable]
        #[cxx_name = "zoomIn"]
        fn zoom_in(self: Pin<&mut LibraryModel>);
        /// One grid zoom step down.
        #[qinvokable]
        #[cxx_name = "zoomOut"]
        fn zoom_out(self: Pin<&mut LibraryModel>);
        /// The default grid zoom.
        #[qinvokable]
        #[cxx_name = "zoomReset"]
        fn zoom_reset(self: Pin<&mut LibraryModel>);
        /// A document was activated (WindowManager opens it).
        #[qsignal]
        #[cxx_name = "openDocument"]
        fn open_document(self: Pin<&mut LibraryModel>, doc_id: QString);
    }

    // QAbstractListModel overrides.
    extern "RustQt" {
        /// The number of rows.
        #[cxx_override]
        #[cxx_name = "rowCount"]
        fn row_count(self: &LibraryModel, parent: &QModelIndex) -> i32;
        /// The value of `role` at `index`.
        #[cxx_override]
        fn data(self: &LibraryModel, index: &QModelIndex, role: i32) -> QVariant;
        /// The role names QML sees.
        #[cxx_override]
        #[cxx_name = "roleNames"]
        fn role_names(self: &LibraryModel) -> QHash_i32_QByteArray;
    }

    // QAbstractListModel members the model calls (`unsafe` block: calling them is safe from Rust).
    unsafe extern "RustQt" {
        /// `QAbstractItemModel::beginResetModel`.
        #[inherit]
        #[cxx_name = "beginResetModel"]
        fn begin_reset_model(self: Pin<&mut LibraryModel>);
        /// `QAbstractItemModel::endResetModel`.
        #[inherit]
        #[cxx_name = "endResetModel"]
        fn end_reset_model(self: Pin<&mut LibraryModel>);
        /// `QAbstractItemModel::beginInsertRows`.
        #[inherit]
        #[cxx_name = "beginInsertRows"]
        fn begin_insert_rows(
            self: Pin<&mut LibraryModel>,
            parent: &QModelIndex,
            first: i32,
            last: i32,
        );
        /// `QAbstractItemModel::endInsertRows`.
        #[inherit]
        #[cxx_name = "endInsertRows"]
        fn end_insert_rows(self: Pin<&mut LibraryModel>);
        /// `QAbstractItemModel::beginRemoveRows`.
        #[inherit]
        #[cxx_name = "beginRemoveRows"]
        fn begin_remove_rows(
            self: Pin<&mut LibraryModel>,
            parent: &QModelIndex,
            first: i32,
            last: i32,
        );
        /// `QAbstractItemModel::endRemoveRows`.
        #[inherit]
        #[cxx_name = "endRemoveRows"]
        fn end_remove_rows(self: Pin<&mut LibraryModel>);
        /// `QAbstractItemModel::dataChanged`.
        #[inherit]
        #[cxx_name = "dataChanged"]
        fn data_changed(
            self: Pin<&mut LibraryModel>,
            top_left: &QModelIndex,
            bottom_right: &QModelIndex,
            roles: &QList_i32,
        );
        /// `QAbstractListModel::index`.
        #[inherit]
        fn index(self: &LibraryModel, row: i32, column: i32, parent: &QModelIndex) -> QModelIndex;
    }

    impl cxx_qt::Threading for LibraryModel {}
    // The one constructor takes the parent (BridgeInstances passes nullptr). Not
    // `impl cxx_qt::Initialize` (a default constructor): Qt 6.12 builds a default-constructible
    // QML singleton with `new T` and never calls the inherited `InstanceSingleton::create`.
    impl cxx_qt::Constructor<(*mut QObject,), BaseArguments = (*mut QObject,)> for LibraryModel {}
}

/// Rust state behind `LibraryModel` (Task E5 adds private fields).
#[derive(Default)]
pub struct LibraryModelRust {
    view: QString,
    folder_id: QString,
    breadcrumb: QStringList,
    breadcrumb_ids: QStringList,
    filter: QString,
    sort_key: QString,
    descending: bool,
    count_all: i32,
    count_notebooks: i32,
    count_pdf: i32,
    count_epub: i32,
    count_folders: i32,
    count: i32,
    selection_count: i32,
    current_row: i32,
    layout_mode: QString,
    grid_zoom: f64,
    empty_reason: QString,
    tag_tab: QString,
    selected_tags: QStringList,
    all_tags: QList<QVariant>,
    count_tag_pages: i32,
    count_tag_documents: i32,
    loading: bool,
}

impl qobject::LibraryModel {
    fn set_view(mut self: Pin<&mut Self>, value: QString) {
        if self.view != value {
            self.as_mut().rust_mut().view = value;
            self.view_changed();
        }
    }
    fn set_filter(mut self: Pin<&mut Self>, value: QString) {
        if self.filter != value {
            self.as_mut().rust_mut().filter = value;
            self.filter_changed();
        }
    }
    fn set_sort_key(mut self: Pin<&mut Self>, value: QString) {
        if self.sort_key != value {
            self.as_mut().rust_mut().sort_key = value;
            self.sort_key_changed();
        }
    }
    fn set_descending(mut self: Pin<&mut Self>, value: bool) {
        if self.descending != value {
            self.as_mut().rust_mut().descending = value;
            self.descending_changed();
        }
    }
    fn set_current_row(mut self: Pin<&mut Self>, value: i32) {
        if self.current_row != value {
            self.as_mut().rust_mut().current_row = value;
            self.current_row_changed();
        }
    }
    fn set_layout_mode(mut self: Pin<&mut Self>, value: QString) {
        if self.layout_mode != value {
            self.as_mut().rust_mut().layout_mode = value;
            self.layout_mode_changed();
        }
    }
    fn set_grid_zoom(mut self: Pin<&mut Self>, value: f64) {
        if self.grid_zoom != value {
            self.as_mut().rust_mut().grid_zoom = value;
            self.grid_zoom_changed();
        }
    }
    fn set_tag_tab(mut self: Pin<&mut Self>, value: QString) {
        if self.tag_tab != value {
            self.as_mut().rust_mut().tag_tab = value;
            self.tag_tab_changed();
        }
    }
    fn set_selected_tags(mut self: Pin<&mut Self>, value: QStringList) {
        if self.selected_tags != value {
            self.as_mut().rust_mut().selected_tags = value;
            self.selected_tags_changed();
        }
    }

    fn open_folder(self: Pin<&mut Self>, _id: &QString) {}
    fn back(self: Pin<&mut Self>) {}
    fn select(self: Pin<&mut Self>, _row: i32, _mode: &QString) {}
    fn select_all(self: Pin<&mut Self>) {}
    fn clear_selection(self: Pin<&mut Self>) {}
    fn activate(self: Pin<&mut Self>, _row: i32) {}
    fn selection_summary(&self) -> QList<QVariant> {
        QList::default()
    }
    fn retry(self: Pin<&mut Self>, _doc_id: &QString) {}
    fn details_of(&self, _doc_id: &QString) -> QMap<QMapPair_QString_QVariant> {
        QMap::default()
    }
    fn zoom_in(self: Pin<&mut Self>) {}
    fn zoom_out(self: Pin<&mut Self>) {}
    fn zoom_reset(self: Pin<&mut Self>) {}

    fn row_count(&self, _parent: &QModelIndex) -> i32 {
        0
    }
    fn data(&self, _index: &QModelIndex, _role: i32) -> QVariant {
        QVariant::default()
    }
    fn role_names(&self) -> QHash<QHashPair_i32_QByteArray> {
        QHash::default()
    }
}

impl cxx_qt::Constructor<(*mut QObject,)> for qobject::LibraryModel {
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

    fn new((): ()) -> LibraryModelRust {
        LibraryModelRust::default()
    }

    /// Runs once, right after construction (the owner task fills it).
    fn initialize(self: Pin<&mut Self>, (): ()) {}
}
