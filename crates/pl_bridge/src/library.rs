// SPDX-License-Identifier: AGPL-3.0-or-later
//! `LibraryModel` (contract C7 + CR-E1-6): the library list model, its view state, filters, tags,
//! selection and zoom (Task E5). A thin shell over `logic::library`: `compute` and `diff` run on the
//! interactive pool with the newest query, a result older than the newest request is dropped, and
//! the GUI thread applies only the row signals of the diff and O(selected) selection updates.
use core::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use cxx_qt::{CxxQtType, Threading};
use cxx_qt_lib::{
    QByteArray, QHash, QHashPair_i32_QByteArray, QList, QMap, QMapPair_QString_QVariant,
    QModelIndex, QString, QStringList, QVariant,
};
use pl_format::ids::DocId;

use crate::app_core;
use crate::logic::SettingsAccess;
use crate::logic::library::{
    Computed, Filter, GRID_ZOOM_DEFAULT, GRID_ZOOM_STEP, Query, Row, RowKey, RowKind, RowOp,
    RowSource, SelectMode, Selection, SortKey, SortMemory, TagTab, View, card_thumb_width, compute,
    default_sort, details, diff, file_type_of, grid_zoom_percent, layout_mode, parent_folder,
    row_source, selection_ranges, selection_summary_changed, sort_allowed, state_str,
};
use crate::logic::thumbs::thumb_url_rev;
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
        // Bumped whenever the selection's members, or the summary of a selected item (name, kind,
        // item count), change (CR-E6-2): the inspector re-reads `selectionSummary()` only then.
        #[qproperty(i32, selection_revision, cxx_name = "selectionRevision", READ, NOTIFY)]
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
        // The summed size of the documents and folders in scope, before the filter (CR-E6-1).
        #[qproperty(f64, total_bytes, cxx_name = "totalBytes", READ, NOTIFY)]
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

/// `Qt::UserRole`.
const USER_ROLE: i32 = 0x0100;
/// The roles, in order from `Qt::UserRole + 1` (contract C7 + CR-E1-6).
const ROLE_NAMES: [&str; 16] = [
    "docId",
    "name",
    "kind",
    "fileType",
    "pageCount",
    "modified",
    "sizeBytes",
    "tags",
    "pinned",
    "state",
    "isNew",
    "selected",
    "thumbSource",
    "itemCount",
    "pageId",
    "pageNumber",
];
/// The `selected` role.
const ROLE_SELECTED: i32 = USER_ROLE + 12;
/// The `thumbSource` role.
const ROLE_THUMB: i32 = USER_ROLE + 13;
/// The most tags `selectedTags` keeps (the tag filter is a short list picked in the UI).
const MAX_SELECTED_TAGS: usize = 64;

/// What workers send `LibraryModel`.
enum LibMsg {
    /// A catalogue snapshot was published: compute again.
    Recompute,
    /// The account's store appeared, went or changed: compute again.
    Store,
    /// A document's thumbnail revision went up (`crate::thumbs`).
    Thumbs,
    /// A computed query.
    Result(Box<Computation>),
}

/// One computed query, built on the interactive pool.
struct Computation {
    /// The request it answers.
    generation: u64,
    computed: Arc<Computed>,
    /// The row signals from the rows shown when it was requested.
    ops: Vec<RowOp>,
    keys: Arc<Vec<(RowKey, u64)>>,
    row_keys: Arc<Vec<RowKey>>,
    /// `all_tags` differs from the previous computation's.
    tags_changed: bool,
}

/// Row signals being applied: until they all are, a row comes from the old or the new rows
/// (`logic::library::row_source`).
struct Applying {
    old: Arc<Computed>,
    ops: Vec<RowOp>,
    /// Ops signalled so far.
    done: usize,
    /// Rows shown after them.
    count: usize,
}

fn qstring(s: &str) -> QString {
    QString::from(s)
}

fn qstring_list<'a>(items: impl Iterator<Item = &'a str>) -> QStringList {
    let mut list = QList::<QString>::default();
    for item in items {
        list.append(QString::from(item));
    }
    QStringList::from(&list)
}

fn to_i32(n: usize) -> i32 {
    i32::try_from(n).unwrap_or(i32::MAX)
}

fn ms_value(ms: Option<i64>) -> QVariant {
    QVariant::from(&ms.unwrap_or(0))
}

fn bytes_value(bytes: u64) -> f64 {
    bytes as f64
}

/// Rust state behind `LibraryModel`.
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
    selection_revision: i32,
    current_row: i32,
    layout_mode: QString,
    grid_zoom: f64,
    empty_reason: QString,
    tag_tab: QString,
    selected_tags: QStringList,
    all_tags: QList<QVariant>,
    count_tag_pages: i32,
    count_tag_documents: i32,
    total_bytes: f64,
    loading: bool,
    /// Results from the workers (`None` without a core).
    notifier: Option<GuiNotifier<LibMsg>>,
    /// The rows shown.
    computed: Arc<Computed>,
    /// `(key, version)` of each row shown, for the next diff.
    keys: Arc<Vec<(RowKey, u64)>>,
    /// The key of each row shown, for the selection.
    row_keys: Arc<Vec<RowKey>>,
    /// Row signals being applied (inside `drain_gui` only).
    applying: Option<Applying>,
    /// What the rows show.
    query: Query,
    selection: Selection,
    sorts: SortMemory,
    /// The generation of the newest request.
    requested: u64,
    /// The same, for workers: a computation older than it is skipped.
    latest: Arc<AtomicU64>,
    /// Dropped with the model, which ends its thumbnail-revision listener.
    alive: Arc<()>,
}

impl Default for LibraryModelRust {
    fn default() -> Self {
        let query = Query::default();
        LibraryModelRust {
            view: qstring(query.view.as_str()),
            folder_id: QString::default(),
            breadcrumb: QStringList::default(),
            breadcrumb_ids: QStringList::default(),
            filter: qstring(query.filter.as_str()),
            sort_key: qstring(query.sort.as_str()),
            descending: query.descending,
            count_all: 0,
            count_notebooks: 0,
            count_pdf: 0,
            count_epub: 0,
            count_folders: 0,
            count: 0,
            selection_count: 0,
            selection_revision: 0,
            current_row: -1,
            layout_mode: qstring("grid"),
            grid_zoom: 1.0,
            empty_reason: QString::default(),
            tag_tab: qstring(query.tag_tab.as_str()),
            selected_tags: QStringList::default(),
            all_tags: QList::default(),
            count_tag_pages: 0,
            count_tag_documents: 0,
            total_bytes: 0.0,
            loading: true,
            notifier: None,
            computed: Arc::new(Computed::default()),
            keys: Arc::new(Vec::new()),
            row_keys: Arc::new(Vec::new()),
            applying: None,
            query,
            selection: Selection::default(),
            sorts: SortMemory::default(),
            requested: 0,
            latest: Arc::new(AtomicU64::new(0)),
            alive: Arc::new(()),
        }
    }
}

impl qobject::LibraryModel {
    // --- Property setters: parse (an invalid value is ignored), store, persist, recompute ---

    fn set_view(mut self: Pin<&mut Self>, value: QString) {
        let Some(view) = View::parse(&String::from(&value)) else {
            return;
        };
        if view == self.query.view {
            return;
        }
        let (sort, descending) = match app_core::current() {
            Some(core) => self.as_mut().rust_mut().sorts.sort_of(view, &core.settings),
            None => default_sort(view),
        };
        {
            let mut rust = self.as_mut().rust_mut();
            rust.query.view = view;
            rust.query.folder = None;
            rust.query.sort = sort;
            rust.query.descending = descending;
        }
        let before = self.selection.keys();
        self.as_mut().rust_mut().selection.clear();
        self.as_mut().selection_changed_for(&before);
        self.as_mut().publish_query();
        self.as_mut().request();
    }

    fn set_filter(mut self: Pin<&mut Self>, value: QString) {
        let Some(filter) = Filter::parse(&String::from(&value)) else {
            return;
        };
        if filter == self.query.filter {
            return;
        }
        self.as_mut().rust_mut().query.filter = filter;
        self.as_mut().publish_query();
        self.as_mut().request();
    }

    fn set_sort_key(mut self: Pin<&mut Self>, value: QString) {
        let Some(key) = SortKey::parse(&String::from(&value)) else {
            return;
        };
        let view = self.query.view;
        if key == self.query.sort || !sort_allowed(view, key) {
            return;
        }
        let descending = self.query.descending;
        self.as_mut().rust_mut().query.sort = key;
        self.as_mut().remember_sort(view, key, descending);
        self.as_mut().publish_query();
        self.as_mut().request();
    }

    fn set_descending(mut self: Pin<&mut Self>, value: bool) {
        if value == self.query.descending {
            return;
        }
        let (view, key) = (self.query.view, self.query.sort);
        self.as_mut().rust_mut().query.descending = value;
        self.as_mut().remember_sort(view, key, value);
        self.as_mut().publish_query();
        self.as_mut().request();
    }

    fn set_current_row(mut self: Pin<&mut Self>, value: i32) {
        if value < -1 || value >= self.count || value == self.current_row {
            return;
        }
        self.as_mut().rust_mut().current_row = value;
        self.current_row_changed();
    }

    fn set_layout_mode(mut self: Pin<&mut Self>, value: QString) {
        let Some(mode) = layout_mode(&String::from(&value)) else {
            return;
        };
        let value = qstring(mode);
        if self.layout_mode == value {
            return;
        }
        self.as_mut().rust_mut().layout_mode = value;
        if let Some(core) = app_core::current() {
            core.settings.set_str("library.layout", mode);
        }
        self.layout_mode_changed();
    }

    fn set_grid_zoom(mut self: Pin<&mut Self>, value: f64) {
        self.as_mut().apply_zoom(grid_zoom_percent(value));
    }

    fn set_tag_tab(mut self: Pin<&mut Self>, value: QString) {
        let Some(tab) = TagTab::parse(&String::from(&value)) else {
            return;
        };
        if tab == self.query.tag_tab {
            return;
        }
        self.as_mut().rust_mut().query.tag_tab = tab;
        self.as_mut().publish_query();
        self.as_mut().request();
    }

    fn set_selected_tags(mut self: Pin<&mut Self>, value: QStringList) {
        let mut tags: Vec<String> = Vec::new();
        for tag in value.iter().take(MAX_SELECTED_TAGS) {
            let tag = String::from(tag);
            if !tags.contains(&tag) {
                tags.push(tag);
            }
        }
        if tags == self.query.tags {
            return;
        }
        self.as_mut().rust_mut().query.tags = tags;
        self.as_mut().publish_query();
        self.as_mut().request();
    }
}

// --- invokables, overrides and the GUI drain (second impl block) ---
impl qobject::LibraryModel {
    fn open_folder(mut self: Pin<&mut Self>, id: &QString) {
        let text = String::from(id);
        let folder = if text.is_empty() {
            None
        } else {
            match uuid::Uuid::parse_str(&text) {
                Ok(uuid) => Some(DocId(uuid)),
                Err(_) => return,
            }
        };
        self.as_mut().go_to_folder(folder);
    }

    fn back(mut self: Pin<&mut Self>) {
        if self.query.view != View::Files {
            return;
        }
        let Some(folder) = self.query.folder else {
            return;
        };
        let parent = app_core::current()
            .and_then(|core| core.sync.store())
            .and_then(|store| parent_folder(&store.snapshot(), &folder));
        self.as_mut().go_to_folder(parent);
    }

    fn select(mut self: Pin<&mut Self>, row: i32, mode: &QString) {
        let Some(mode) = SelectMode::parse(&String::from(mode)) else {
            return;
        };
        let Ok(row) = usize::try_from(row) else {
            return;
        };
        let rows = Arc::clone(&self.row_keys);
        if row >= rows.len() {
            return;
        }
        let before = self.selection.keys();
        self.as_mut().rust_mut().selection.apply(&rows, row, mode);
        self.as_mut().selection_changed_for(&before);
    }

    fn select_all(mut self: Pin<&mut Self>) {
        let rows = Arc::clone(&self.row_keys);
        let before = self.selection.keys();
        self.as_mut().rust_mut().selection.select_all(&rows);
        let count = rows.len();
        if count > 0 {
            self.as_mut().roles_changed(0, count - 1, ROLE_SELECTED);
        }
        self.as_mut().publish_selection_count();
        if before != self.selection.keys() {
            self.as_mut().bump_selection_revision();
        }
    }

    fn clear_selection(mut self: Pin<&mut Self>) {
        let before = self.selection.keys();
        self.as_mut().rust_mut().selection.clear();
        self.as_mut().selection_changed_for(&before);
    }

    fn activate(mut self: Pin<&mut Self>, row: i32) {
        let Some(row) = usize::try_from(row)
            .ok()
            .and_then(|r| self.computed.rows.get(r))
        else {
            return;
        };
        let (doc, kind) = (row.key.doc, row.kind);
        if kind == RowKind::Folder {
            self.as_mut().go_to_folder(Some(doc));
        } else {
            self.as_mut()
                .open_document(qstring(&doc.0.hyphenated().to_string()));
        }
    }

    fn selection_summary(&self) -> QList<QVariant> {
        let mut out = QList::<QVariant>::default();
        for key in self.selection.keys() {
            let Some(row) = self
                .computed
                .index
                .get(&key)
                .and_then(|&i| self.computed.rows.get(i))
            else {
                continue;
            };
            let mut item = QMap::<QMapPair_QString_QVariant>::default();
            item.insert(
                qstring("docId"),
                QVariant::from(&qstring(&key.doc.0.hyphenated().to_string())),
            );
            item.insert(qstring("name"), QVariant::from(&qstring(&row.name)));
            item.insert(qstring("kind"), QVariant::from(&qstring(row.kind.as_str())));
            // A folder's items (0 for a document), for the inspector's "n items".
            item.insert(
                qstring("itemCount"),
                QVariant::from(&to_i32(row.item_count as usize)),
            );
            let page = key
                .page
                .map(|p| p.0.hyphenated().to_string())
                .unwrap_or_default();
            item.insert(qstring("pageId"), QVariant::from(&qstring(&page)));
            out.append(QVariant::from(&item));
        }
        out
    }

    fn retry(self: Pin<&mut Self>, doc_id: &QString) {
        let Ok(uuid) = uuid::Uuid::parse_str(&String::from(doc_id)) else {
            return;
        };
        if let Some(handle) = app_core::current().and_then(|core| core.sync.handle()) {
            handle.retry(DocId(uuid));
        }
    }

    fn details_of(&self, doc_id: &QString) -> QMap<QMapPair_QString_QVariant> {
        let mut out = QMap::<QMapPair_QString_QVariant>::default();
        let Ok(uuid) = uuid::Uuid::parse_str(&String::from(doc_id)) else {
            return out;
        };
        let Some(details) = app_core::current()
            .and_then(|core| core.sync.store())
            .and_then(|store| details(&store.snapshot(), &DocId(uuid)))
        else {
            return out;
        };
        out.insert(qstring("name"), QVariant::from(&qstring(&details.name)));
        out.insert(
            qstring("kind"),
            QVariant::from(&qstring(details.kind.as_str())),
        );
        out.insert(
            qstring("fileType"),
            QVariant::from(&qstring(file_type_of(details.kind))),
        );
        out.insert(
            qstring("pageCount"),
            QVariant::from(&to_i32(details.page_count as usize)),
        );
        out.insert(
            qstring("sizeBytes"),
            QVariant::from(&bytes_value(details.size_bytes)),
        );
        out.insert(qstring("modified"), ms_value(details.modified_ms));
        out.insert(qstring("created"), ms_value(details.created_ms));
        out.insert(qstring("lastOpened"), ms_value(details.last_opened_ms));
        out.insert(
            qstring("tags"),
            QVariant::from(&qstring_list(details.tags.iter().map(String::as_str))),
        );
        out.insert(qstring("pinned"), QVariant::from(&details.pinned));
        out.insert(qstring("inTrash"), QVariant::from(&details.in_trash));
        out.insert(
            qstring("location"),
            QVariant::from(&qstring(&details.location.join(" / "))),
        );
        out
    }

    fn zoom_in(mut self: Pin<&mut Self>) {
        let percent = grid_zoom_percent(self.grid_zoom) + GRID_ZOOM_STEP;
        self.as_mut().apply_zoom(percent);
    }

    fn zoom_out(mut self: Pin<&mut Self>) {
        let percent = grid_zoom_percent(self.grid_zoom) - GRID_ZOOM_STEP;
        self.as_mut().apply_zoom(percent);
    }

    fn zoom_reset(self: Pin<&mut Self>) {
        self.apply_zoom(GRID_ZOOM_DEFAULT);
    }
}

// --- QAbstractListModel overrides ---
impl qobject::LibraryModel {
    fn row_count(&self, parent: &QModelIndex) -> i32 {
        if parent.is_valid() {
            return 0;
        }
        to_i32(self.shown_rows())
    }

    fn data(&self, index: &QModelIndex, role: i32) -> QVariant {
        if !index.is_valid() || index.column() != 0 {
            return QVariant::default();
        }
        let Some(row) = usize::try_from(index.row())
            .ok()
            .and_then(|r| self.row_at(r))
        else {
            return QVariant::default();
        };
        let doc = || qstring(&row.key.doc.0.hyphenated().to_string());
        match role.wrapping_sub(USER_ROLE) {
            1 => QVariant::from(&doc()),
            2 => QVariant::from(&qstring(&row.name)),
            3 => QVariant::from(&qstring(row.kind.as_str())),
            4 => QVariant::from(&qstring(file_type_of(row.kind))),
            5 => QVariant::from(&to_i32(row.page_count as usize)),
            6 => ms_value(row.modified_ms),
            7 => QVariant::from(&bytes_value(row.size_bytes)),
            8 => QVariant::from(&qstring_list(row.tags.iter().map(String::as_str))),
            9 => QVariant::from(&row.pinned),
            10 => QVariant::from(&qstring(state_str(&row.state))),
            11 => QVariant::from(&row.is_new),
            12 => QVariant::from(&self.selection.contains(&row.key)),
            13 => QVariant::from(&self.thumb_source(row)),
            14 => QVariant::from(&to_i32(row.item_count as usize)),
            15 => QVariant::from(&qstring(
                &row.key
                    .page
                    .map(|p| p.0.hyphenated().to_string())
                    .unwrap_or_default(),
            )),
            16 => QVariant::from(&0_i32),
            _ => QVariant::default(),
        }
    }

    fn role_names(&self) -> QHash<QHashPair_i32_QByteArray> {
        let mut roles = QHash::<QHashPair_i32_QByteArray>::default();
        for (offset, name) in (1..).zip(ROLE_NAMES) {
            roles.insert(USER_ROLE + offset, QByteArray::from(name));
        }
        roles
    }
}

// --- Private helpers: requests, the GUI drain, property publishing ---
impl qobject::LibraryModel {
    /// Rows the views see now (during row signals, the count after those already sent).
    fn shown_rows(&self) -> usize {
        match &self.applying {
            Some(applying) => applying.count,
            None => self.computed.rows.len(),
        }
    }

    /// The row shown at `row` (during row signals, from the old or the new rows).
    fn row_at(&self, row: usize) -> Option<&Row> {
        match &self.applying {
            None => self.computed.rows.get(row),
            Some(applying) => {
                if row >= applying.count {
                    return None;
                }
                match row_source(&applying.ops, applying.done, row) {
                    RowSource::Old(i) => applying.old.rows.get(i),
                    RowSource::New(i) => self.computed.rows.get(i),
                }
            }
        }
    }

    /// The thumbnail URL of a document row (`""` for a folder): its page or cover at the grid's
    /// bucket width, with the document's revision (`crate::thumbs`, Step 4 item 9).
    fn thumb_source(&self, row: &Row) -> QString {
        if row.kind == RowKind::Folder {
            return QString::default();
        }
        let width = card_thumb_width(self.grid_zoom);
        let revision = crate::thumbs::revision(&row.key.doc);
        qstring(&thumb_url_rev(
            &row.key.doc,
            row.key.page.as_ref(),
            width,
            revision,
        ))
    }

    /// Computes the query on the interactive pool; the result comes back through the notifier.
    fn request(mut self: Pin<&mut Self>) {
        let Some(sender) = self.notifier.as_ref().map(GuiNotifier::sender) else {
            return;
        };
        let Some(core) = app_core::current() else {
            return;
        };
        let generation = self.requested + 1;
        self.as_mut().rust_mut().requested = generation;
        self.latest.store(generation, Ordering::SeqCst);
        let latest = Arc::clone(&self.latest);
        let query = self.query.clone();
        let old_keys = Arc::clone(&self.keys);
        let old = Arc::clone(&self.computed);
        let store = core.sync.store();
        core.interactive.spawn(move || {
            // A newer request is already queued: its result replaces this one.
            if latest.load(Ordering::SeqCst) != generation {
                return;
            }
            let computed = store.map_or_else(Computed::default, |s| compute(&s.snapshot(), &query));
            let keys: Vec<(RowKey, u64)> =
                computed.rows.iter().map(|r| (r.key, r.version)).collect();
            let row_keys: Vec<RowKey> = keys.iter().map(|(k, _)| *k).collect();
            let ops = diff(&old_keys, &keys);
            let tags_changed = computed.all_tags != old.all_tags;
            sender.send(LibMsg::Result(Box::new(Computation {
                generation,
                computed: Arc::new(computed),
                ops,
                keys: Arc::new(keys),
                row_keys: Arc::new(row_keys),
                tags_changed,
            })));
        });
    }

    /// Applies what the workers sent since the last frame (GUI thread).
    fn drain_gui(mut self: Pin<&mut Self>) {
        let mut messages = Vec::new();
        match &self.notifier {
            Some(notifier) => notifier.drain_into(&mut messages),
            None => return,
        }
        let (mut recompute, mut thumbs, mut newest) = (false, false, None);
        for message in messages {
            match message {
                LibMsg::Recompute | LibMsg::Store => recompute = true,
                LibMsg::Thumbs => thumbs = true,
                // Only the newest request's result is applied; an older one is stale.
                LibMsg::Result(result) if result.generation == self.requested => {
                    newest = Some(result)
                }
                LibMsg::Result(_) => {}
            }
        }
        if let Some(result) = newest {
            self.as_mut().apply(*result);
        }
        if thumbs {
            self.as_mut().thumbs_changed();
        }
        if recompute {
            self.as_mut().request();
        }
    }

    /// Shows a computation: its row signals, then its properties.
    fn apply(mut self: Pin<&mut Self>, result: Computation) {
        let Computation {
            computed,
            ops,
            keys,
            row_keys,
            tags_changed,
            ..
        } = result;
        let parent = QModelIndex::default();
        // For selectionRevision: the rows the inspector showed before this result.
        let shown = Arc::clone(&self.computed);
        if ops.contains(&RowOp::Reset) {
            self.as_mut().begin_reset_model();
            {
                let mut rust = self.as_mut().rust_mut();
                rust.computed = computed;
                rust.keys = keys;
                rust.row_keys = row_keys;
            }
            self.as_mut().end_reset_model();
        } else {
            let old = {
                let mut rust = self.as_mut().rust_mut();
                rust.keys = keys;
                rust.row_keys = row_keys;
                std::mem::replace(&mut rust.computed, computed)
            };
            let count = old.rows.len();
            self.as_mut().rust_mut().applying = Some(Applying {
                old,
                ops: ops.clone(),
                done: 0,
                count,
            });
            for (i, op) in ops.iter().enumerate() {
                match *op {
                    RowOp::Remove { first, last } => {
                        self.as_mut()
                            .begin_remove_rows(&parent, to_i32(first), to_i32(last));
                        self.as_mut()
                            .step_applying(i + 1, |count| count.saturating_sub(last - first + 1));
                        self.as_mut().end_remove_rows();
                    }
                    RowOp::Insert { first, last } => {
                        self.as_mut()
                            .begin_insert_rows(&parent, to_i32(first), to_i32(last));
                        self.as_mut()
                            .step_applying(i + 1, |count| count + (last - first + 1));
                        self.as_mut().end_insert_rows();
                    }
                    RowOp::Change { .. } | RowOp::Reset => {}
                }
            }
            self.as_mut().rust_mut().applying = None;
            for op in &ops {
                if let RowOp::Change { first, last } = *op {
                    self.as_mut().rows_changed(first, last, &QList::default());
                }
            }
        }
        if !self.selection.is_empty() {
            let computed = Arc::clone(&self.computed);
            // Compared before a gone row leaves the selection, so a removal counts too.
            let changed = selection_summary_changed(&shown, &computed, &self.selection);
            self.as_mut()
                .rust_mut()
                .selection
                .retain_in(&computed.index);
            if changed {
                self.as_mut().bump_selection_revision();
            }
        }
        self.as_mut().publish_computed(tags_changed);
    }

    /// Records that the first `done` ops were signalled and sets the row count after them.
    fn step_applying(mut self: Pin<&mut Self>, done: usize, count: impl FnOnce(usize) -> usize) {
        if let Some(applying) = self.as_mut().rust_mut().applying.as_mut() {
            applying.done = done;
            applying.count = count(applying.count);
        }
    }

    /// `dataChanged` for rows `first..=last` and `roles` (empty: every role).
    fn rows_changed(mut self: Pin<&mut Self>, first: usize, last: usize, roles: &QList<i32>) {
        let parent = QModelIndex::default();
        let top = self.index(to_i32(first), 0, &parent);
        let bottom = self.index(to_i32(last), 0, &parent);
        self.as_mut().data_changed(&top, &bottom, roles);
    }

    /// `dataChanged` for rows `first..=last` and one role.
    fn roles_changed(self: Pin<&mut Self>, first: usize, last: usize, role: i32) {
        let mut roles = QList::<i32>::default();
        roles.append(role);
        self.rows_changed(first, last, &roles);
    }

    /// A thumbnail revision went up: every row's `thumbSource` is read again (views refresh only
    /// the delegates they show).
    fn thumbs_changed(self: Pin<&mut Self>) {
        let rows = self.computed.rows.len();
        if rows > 0 {
            self.roles_changed(0, rows - 1, ROLE_THUMB);
        }
    }
}

// --- Property publishing ---
impl qobject::LibraryModel {
    /// The query's properties, each emitted when it changed.
    fn publish_query(mut self: Pin<&mut Self>) {
        let q = self.query.clone();
        let view = qstring(q.view.as_str());
        if self.view != view {
            self.as_mut().rust_mut().view = view;
            self.as_mut().view_changed();
        }
        let folder = q
            .folder
            .map(|f| qstring(&f.0.hyphenated().to_string()))
            .unwrap_or_default();
        if self.folder_id != folder {
            self.as_mut().rust_mut().folder_id = folder;
            self.as_mut().folder_id_changed();
        }
        let filter = qstring(q.filter.as_str());
        if self.filter != filter {
            self.as_mut().rust_mut().filter = filter;
            self.as_mut().filter_changed();
        }
        let sort = qstring(q.sort.as_str());
        if self.sort_key != sort {
            self.as_mut().rust_mut().sort_key = sort;
            self.as_mut().sort_key_changed();
        }
        if self.descending != q.descending {
            self.as_mut().rust_mut().descending = q.descending;
            self.as_mut().descending_changed();
        }
        let tab = qstring(q.tag_tab.as_str());
        if self.tag_tab != tab {
            self.as_mut().rust_mut().tag_tab = tab;
            self.as_mut().tag_tab_changed();
        }
        let tags = qstring_list(q.tags.iter().map(String::as_str));
        if self.selected_tags != tags {
            self.as_mut().rust_mut().selected_tags = tags;
            self.as_mut().selected_tags_changed();
        }
    }

    /// The properties of the rows shown, each emitted when it changed; `loading` ends.
    fn publish_computed(mut self: Pin<&mut Self>, tags_changed: bool) {
        let c = Arc::clone(&self.computed);
        let n = |v: u32| to_i32(v as usize);
        if self.count_all != n(c.counts.all) {
            self.as_mut().rust_mut().count_all = n(c.counts.all);
            self.as_mut().count_all_changed();
        }
        if self.count_notebooks != n(c.counts.notebooks) {
            self.as_mut().rust_mut().count_notebooks = n(c.counts.notebooks);
            self.as_mut().count_notebooks_changed();
        }
        if self.count_pdf != n(c.counts.pdf) {
            self.as_mut().rust_mut().count_pdf = n(c.counts.pdf);
            self.as_mut().count_pdf_changed();
        }
        if self.count_epub != n(c.counts.epub) {
            self.as_mut().rust_mut().count_epub = n(c.counts.epub);
            self.as_mut().count_epub_changed();
        }
        if self.count_folders != n(c.counts.folders) {
            self.as_mut().rust_mut().count_folders = n(c.counts.folders);
            self.as_mut().count_folders_changed();
        }
        if self.count_tag_pages != n(c.counts.tag_pages) {
            self.as_mut().rust_mut().count_tag_pages = n(c.counts.tag_pages);
            self.as_mut().count_tag_pages_changed();
        }
        if self.count_tag_documents != n(c.counts.tag_documents) {
            self.as_mut().rust_mut().count_tag_documents = n(c.counts.tag_documents);
            self.as_mut().count_tag_documents_changed();
        }
        let total = bytes_value(c.total_bytes);
        if self.total_bytes.to_bits() != total.to_bits() {
            self.as_mut().rust_mut().total_bytes = total;
            self.as_mut().total_bytes_changed();
        }
        let count = to_i32(c.rows.len());
        if self.count != count {
            self.as_mut().rust_mut().count = count;
            self.as_mut().count_changed();
        }
        let current = self.current_row.min(count - 1);
        if self.current_row != current {
            self.as_mut().rust_mut().current_row = current;
            self.as_mut().current_row_changed();
        }
        let names = qstring_list(c.breadcrumb.iter().map(|(_, n)| n.as_str()));
        if self.breadcrumb != names {
            self.as_mut().rust_mut().breadcrumb = names;
            self.as_mut().breadcrumb_changed();
        }
        let ids: Vec<String> = c
            .breadcrumb
            .iter()
            .map(|(id, _)| id.0.hyphenated().to_string())
            .collect();
        let ids = qstring_list(ids.iter().map(String::as_str));
        if self.breadcrumb_ids != ids {
            self.as_mut().rust_mut().breadcrumb_ids = ids;
            self.as_mut().breadcrumb_ids_changed();
        }
        let empty = qstring(c.empty.as_str());
        if self.empty_reason != empty {
            self.as_mut().rust_mut().empty_reason = empty;
            self.as_mut().empty_reason_changed();
        }
        if tags_changed {
            let mut list = QList::<QVariant>::default();
            for (name, n) in &c.all_tags {
                let mut item = QMap::<QMapPair_QString_QVariant>::default();
                item.insert(qstring("name"), QVariant::from(&qstring(name)));
                item.insert(qstring("count"), QVariant::from(&to_i32(*n as usize)));
                list.append(QVariant::from(&item));
            }
            self.as_mut().rust_mut().all_tags = list;
            self.as_mut().all_tags_changed();
        }
        self.as_mut().publish_selection_count();
        if self.loading {
            self.as_mut().rust_mut().loading = false;
            self.as_mut().loading_changed();
        }
    }

    /// `selectionCount`, emitted when it changed.
    fn publish_selection_count(mut self: Pin<&mut Self>) {
        let n = to_i32(self.selection.len());
        if self.selection_count != n {
            self.as_mut().rust_mut().selection_count = n;
            self.as_mut().selection_count_changed();
        }
    }

    /// `selectionRevision` one up (CR-E6-2), with its signal.
    fn bump_selection_revision(mut self: Pin<&mut Self>) {
        let next = self.selection_revision.wrapping_add(1);
        self.as_mut().rust_mut().selection_revision = next;
        self.as_mut().selection_revision_changed();
    }

    /// After a selection change: `dataChanged` (role `selected`) for the rows selected before or
    /// now, then `selectionCount`, then `selectionRevision` when the members changed. O(selected).
    fn selection_changed_for(mut self: Pin<&mut Self>, before: &[RowKey]) {
        let after = self.selection.keys();
        let changed = before != after.as_slice();
        let mut keys = before.to_vec();
        keys.extend(after);
        let computed = Arc::clone(&self.computed);
        for (first, last) in selection_ranges(&keys, &computed.index) {
            self.as_mut().roles_changed(first, last, ROLE_SELECTED);
        }
        self.as_mut().publish_selection_count();
        if changed {
            self.as_mut().bump_selection_revision();
        }
    }

    /// Shows `folder` (`None`: the root) in the Files view.
    fn go_to_folder(mut self: Pin<&mut Self>, folder: Option<DocId>) {
        if self.query.view != View::Files {
            let (sort, descending) = match app_core::current() {
                Some(core) => self
                    .as_mut()
                    .rust_mut()
                    .sorts
                    .sort_of(View::Files, &core.settings),
                None => default_sort(View::Files),
            };
            let mut rust = self.as_mut().rust_mut();
            rust.query.view = View::Files;
            rust.query.sort = sort;
            rust.query.descending = descending;
        } else if self.query.folder == folder {
            return;
        }
        self.as_mut().rust_mut().query.folder = folder;
        let before = self.selection.keys();
        self.as_mut().rust_mut().selection.clear();
        self.as_mut().selection_changed_for(&before);
        self.as_mut().publish_query();
        self.as_mut().request();
    }

    /// Keeps and persists `view`'s sort.
    fn remember_sort(mut self: Pin<&mut Self>, view: View, key: SortKey, descending: bool) {
        if let Some(core) = app_core::current() {
            self.as_mut()
                .rust_mut()
                .sorts
                .remember(view, key, descending, &core.settings);
        }
    }

    /// Sets the grid zoom to `percent` (held to 50-200, steps of 10) and persists it; thumbnails
    /// are requested again when their width bucket changes.
    fn apply_zoom(mut self: Pin<&mut Self>, percent: i64) {
        let percent = grid_zoom_percent(percent as f64 / 100.0);
        let zoom = percent as f64 / 100.0;
        if (self.grid_zoom - zoom).abs() < f64::EPSILON {
            return;
        }
        let bucket_changed = card_thumb_width(self.grid_zoom) != card_thumb_width(zoom);
        self.as_mut().rust_mut().grid_zoom = zoom;
        if let Some(core) = app_core::current() {
            core.settings.set_i64("library.grid_zoom", percent);
        }
        self.as_mut().grid_zoom_changed();
        if bucket_changed {
            self.as_mut().thumbs_changed();
        }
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

    /// Restores the persisted layout, zoom and Files sort, then follows the account's store, its
    /// catalogue snapshots and the thumbnail revisions. Without a core the model stays empty.
    fn initialize(mut self: Pin<&mut Self>, (): ()) {
        let Some(core) = app_core::current() else {
            tracing::error!("LibraryModel: no core");
            self.as_mut().rust_mut().loading = false;
            return;
        };
        let layout = core
            .settings
            .get_str("library.layout")
            .and_then(|s| layout_mode(&s))
            .unwrap_or("grid");
        let percent = core
            .settings
            .get_i64("library.grid_zoom")
            .map_or(GRID_ZOOM_DEFAULT, |p| grid_zoom_percent(p as f64 / 100.0));
        let view = self.query.view;
        let (sort, descending) = self.as_mut().rust_mut().sorts.sort_of(view, &core.settings);
        {
            let mut rust = self.as_mut().rust_mut();
            rust.layout_mode = qstring(layout);
            rust.grid_zoom = percent as f64 / 100.0;
            rust.query.sort = sort;
            rust.query.descending = descending;
            rust.sort_key = qstring(sort.as_str());
            rust.descending = descending;
        }
        let thread = self.qt_thread();
        let notifier = GuiNotifier::new(Box::new(move || {
            thread.queue(|mut model| model.as_mut().drain_gui()).is_ok()
        }));
        let sender = notifier.sender();
        self.as_mut().rust_mut().notifier = Some(notifier);
        let on_store = sender.clone();
        core.sync
            .on_store(Box::new(move |_store| on_store.send(LibMsg::Store)));
        let on_tick = sender.clone();
        core.sync
            .on_catalogue(Box::new(move || on_tick.send(LibMsg::Recompute)));
        crate::thumbs::start(&core);
        let alive = Arc::downgrade(&self.alive);
        crate::thumbs::on_revision(Box::new(move || {
            if alive.strong_count() == 0 {
                return false;
            }
            sender.send(LibMsg::Thumbs);
            true
        }));
    }
}
