// SPDX-License-Identifier: AGPL-3.0-or-later
//! Library rows, filters, sorting, selection and snapshot diffs behind `LibraryModel` (Task E5;
//! spec §3.1, §3.2, §4.3, §5.5 "QML models diff consecutive snapshots into minimal row signals").
//! `compute` and `diff` run off the GUI thread; `Selection` is O(selected).
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};

use pl_format::ids::{DocId, PageId};
use pl_format::json::{DocKind, FileType, Parent};
use pl_store::catalogue::{CatalogueSnapshot, DocRow, DocState};

use crate::logic::SettingsAccess;

/// The library's views (spec §4.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    /// The folder tree.
    Files,
    /// Pinned documents and folders.
    Favorites,
    /// Documents and pages by tag.
    Tags,
    /// The trash.
    Trash,
}

impl View {
    /// The view of a QML string (`files|favorites|tags|trash`).
    pub fn parse(s: &str) -> Option<View> {
        match s {
            "files" => Some(View::Files),
            "favorites" => Some(View::Favorites),
            "tags" => Some(View::Tags),
            "trash" => Some(View::Trash),
            _ => None,
        }
    }
    /// The QML string of this view.
    pub fn as_str(self) -> &'static str {
        match self {
            View::Files => "files",
            View::Favorites => "favorites",
            View::Tags => "tags",
            View::Trash => "trash",
        }
    }
}

/// The kind filter of a view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Filter {
    /// Folders and documents.
    All,
    /// Notebooks.
    Notebooks,
    /// PDFs.
    Pdf,
    /// EPUBs.
    Epub,
    /// Folders.
    Folders,
}

impl Filter {
    /// The filter of a QML string (`all|notebooks|pdf|epub|folders`).
    pub fn parse(s: &str) -> Option<Filter> {
        match s {
            "all" => Some(Filter::All),
            "notebooks" => Some(Filter::Notebooks),
            "pdf" => Some(Filter::Pdf),
            "epub" => Some(Filter::Epub),
            "folders" => Some(Filter::Folders),
            _ => None,
        }
    }
    /// The QML string of this filter.
    pub fn as_str(self) -> &'static str {
        match self {
            Filter::All => "all",
            Filter::Notebooks => "notebooks",
            Filter::Pdf => "pdf",
            Filter::Epub => "epub",
            Filter::Folders => "folders",
        }
    }
}

/// What rows are ordered by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortKey {
    /// The name, case-insensitively.
    Name,
    /// `lastModified`.
    Modified,
    /// The last time the document was opened (LIB-16).
    Opened,
    /// `createdTime`.
    Created,
    /// The document's size.
    Size,
    /// The page count.
    Pages,
    /// When it was trashed (Trash only; OD-E5-1: `modified_ms` stands in).
    Removed,
}

impl SortKey {
    /// The sort key of a QML string (`name|modified|opened|created|size|pages|removed`).
    pub fn parse(s: &str) -> Option<SortKey> {
        match s {
            "name" => Some(SortKey::Name),
            "modified" => Some(SortKey::Modified),
            "opened" => Some(SortKey::Opened),
            "created" => Some(SortKey::Created),
            "size" => Some(SortKey::Size),
            "pages" => Some(SortKey::Pages),
            "removed" => Some(SortKey::Removed),
            _ => None,
        }
    }
    /// The QML string of this sort key.
    pub fn as_str(self) -> &'static str {
        match self {
            SortKey::Name => "name",
            SortKey::Modified => "modified",
            SortKey::Opened => "opened",
            SortKey::Created => "created",
            SortKey::Size => "size",
            SortKey::Pages => "pages",
            SortKey::Removed => "removed",
        }
    }
}

/// The tab of the Tags view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TagTab {
    /// Documents, then pages.
    All,
    /// Tagged pages.
    Pages,
    /// Tagged documents.
    Documents,
}

impl TagTab {
    /// The tab of a QML string (`all|pages|documents`).
    pub fn parse(s: &str) -> Option<TagTab> {
        match s {
            "all" => Some(TagTab::All),
            "pages" => Some(TagTab::Pages),
            "documents" => Some(TagTab::Documents),
            _ => None,
        }
    }
    /// The QML string of this tab.
    pub fn as_str(self) -> &'static str {
        match self {
            TagTab::All => "all",
            TagTab::Pages => "pages",
            TagTab::Documents => "documents",
        }
    }
}

/// What a row shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowKind {
    /// A folder (collection).
    Folder,
    /// A notebook (or a document of unknown type).
    Notebook,
    /// A PDF.
    Pdf,
    /// An EPUB.
    Epub,
}

impl RowKind {
    /// The row kind of a QML string (`folder|notebook|pdf|epub`).
    pub fn parse(s: &str) -> Option<RowKind> {
        match s {
            "folder" => Some(RowKind::Folder),
            "notebook" => Some(RowKind::Notebook),
            "pdf" => Some(RowKind::Pdf),
            "epub" => Some(RowKind::Epub),
            _ => None,
        }
    }
    /// The QML string of this row kind.
    pub fn as_str(self) -> &'static str {
        match self {
            RowKind::Folder => "folder",
            RowKind::Notebook => "notebook",
            RowKind::Pdf => "pdf",
            RowKind::Epub => "epub",
        }
    }
}

/// Why a view shows no rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmptyReason {
    /// The view has rows.
    None,
    /// The synced account has no document at all (ACC-03).
    NoDocuments,
    /// The open folder is empty.
    EmptyFolder,
    /// The view has rows, but none passes the filter.
    NoFilterMatches,
    /// The trash is empty.
    EmptyTrash,
    /// Nothing is pinned.
    NoFavorites,
    /// Nothing carries the selected tags.
    NoTags,
}

impl EmptyReason {
    /// The reason of a QML string (`""` is none).
    pub fn parse(s: &str) -> Option<EmptyReason> {
        match s {
            "" => Some(EmptyReason::None),
            "noDocuments" => Some(EmptyReason::NoDocuments),
            "emptyFolder" => Some(EmptyReason::EmptyFolder),
            "noFilterMatches" => Some(EmptyReason::NoFilterMatches),
            "emptyTrash" => Some(EmptyReason::EmptyTrash),
            "noFavorites" => Some(EmptyReason::NoFavorites),
            "noTags" => Some(EmptyReason::NoTags),
            _ => None,
        }
    }
    /// The QML string of this reason.
    pub fn as_str(self) -> &'static str {
        match self {
            EmptyReason::None => "",
            EmptyReason::NoDocuments => "noDocuments",
            EmptyReason::EmptyFolder => "emptyFolder",
            EmptyReason::NoFilterMatches => "noFilterMatches",
            EmptyReason::EmptyTrash => "emptyTrash",
            EmptyReason::NoFavorites => "noFavorites",
            EmptyReason::NoTags => "noTags",
        }
    }
}

/// How a click changes the selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectMode {
    /// Only this row.
    Replace,
    /// Flip this row.
    Toggle,
    /// From the anchor to this row.
    Range,
}

impl SelectMode {
    /// The mode of a QML string (`replace|toggle|range`).
    pub fn parse(s: &str) -> Option<SelectMode> {
        match s {
            "replace" => Some(SelectMode::Replace),
            "toggle" => Some(SelectMode::Toggle),
            "range" => Some(SelectMode::Range),
            _ => None,
        }
    }
    /// The QML string of this mode.
    pub fn as_str(self) -> &'static str {
        match self {
            SelectMode::Replace => "replace",
            SelectMode::Toggle => "toggle",
            SelectMode::Range => "range",
        }
    }
}

/// What the library shows.
#[derive(Debug, Clone, PartialEq)]
pub struct Query {
    /// The view.
    pub view: View,
    /// The open folder of the Files view (`None`: the root).
    pub folder: Option<DocId>,
    /// The kind filter.
    pub filter: Filter,
    /// The sort key.
    pub sort: SortKey,
    /// Descending order.
    pub descending: bool,
    /// The tab of the Tags view.
    pub tag_tab: TagTab,
    /// The selected tags (Tags view): a row must carry every one.
    pub tags: Vec<String>,
}

impl Default for Query {
    fn default() -> Self {
        Query {
            view: View::Files,
            folder: None,
            filter: Filter::All,
            sort: SortKey::Modified,
            descending: true,
            tag_tab: TagTab::All,
            tags: Vec::new(),
        }
    }
}

/// A row's identity: a document or folder, or one page of a document (Tags view).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RowKey {
    /// The document or folder.
    pub doc: DocId,
    /// The tagged page (page rows of the Tags view only).
    pub page: Option<PageId>,
}

/// One row. No `Debug`: it holds names.
#[derive(Clone)]
pub struct Row {
    /// Identity.
    pub key: RowKey,
    /// A hash of every displayed field: equal versions show the same.
    pub version: u64,
    /// The visible name.
    pub name: String,
    /// What it shows.
    pub kind: RowKind,
    /// Live pages.
    pub page_count: u32,
    /// `lastModified`.
    pub modified_ms: Option<i64>,
    /// Size in bytes.
    pub size_bytes: u64,
    /// Document tags, or the page's tags on a page row.
    pub tags: Vec<String>,
    /// Favourite.
    pub pinned: bool,
    /// Download and integrity state.
    pub state: DocState,
    /// The tablet's "new" flag.
    pub is_new: bool,
    /// Visible children of a folder (0 for documents).
    pub item_count: u32,
}

/// Counts for the filter chips and the Tags tabs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Counts {
    /// Folders and documents in scope.
    pub all: u32,
    /// Notebooks in scope.
    pub notebooks: u32,
    /// PDFs in scope.
    pub pdf: u32,
    /// EPUBs in scope.
    pub epub: u32,
    /// Folders in scope.
    pub folders: u32,
    /// Tagged pages matching the selected tags (Tags view).
    pub tag_pages: u32,
    /// Tagged documents matching the selected tags (Tags view).
    pub tag_documents: u32,
}

/// The rows of one query and everything shown around them.
pub struct Computed {
    /// The rows, in display order.
    pub rows: Vec<Row>,
    /// The row of each key.
    pub index: HashMap<RowKey, usize>,
    /// The counts.
    pub counts: Counts,
    /// The open folder's path from the top level down (Files view).
    pub breadcrumb: Vec<(DocId, String)>,
    /// Every tag in use outside the trash, with its number of documents and pages, by name.
    pub all_tags: Vec<(String, u32)>,
    /// Why there are no rows.
    pub empty: EmptyReason,
    /// The summed `size_bytes` of the documents and folders in scope, before the filter (CR-E6-1;
    /// each document once, page rows not counted again).
    pub total_bytes: u64,
}

impl Default for Computed {
    fn default() -> Self {
        Computed {
            rows: Vec::new(),
            index: HashMap::new(),
            counts: Counts::default(),
            breadcrumb: Vec::new(),
            all_tags: Vec::new(),
            empty: EmptyReason::None,
            total_bytes: 0,
        }
    }
}

/// The rows `q` selects from `snapshot`, sorted, counted and explained (rules table of Task E5).
/// Runs on the interactive pool: O(documents + tags), plus the sort.
pub fn compute(snapshot: &CatalogueSnapshot, q: &Query) -> Computed {
    let by_id: HashMap<DocId, &DocRow> = snapshot
        .docs
        .iter()
        .filter(|d| visible(d))
        .map(|d| (d.id, d))
        .collect();
    let mut children: HashMap<DocId, u32> = HashMap::new();
    for d in by_id.values() {
        if let Parent::Folder(parent) = d.parent {
            let n = children.entry(parent).or_default();
            *n = n.saturating_add(1);
        }
    }
    let in_scope = |d: &DocRow| match q.view {
        View::Files => match (q.folder, d.parent) {
            (None, Parent::Root) => true,
            (Some(folder), Parent::Folder(parent)) => folder == parent,
            _ => false,
        },
        View::Favorites => d.pinned && d.parent != Parent::Trash,
        View::Trash => d.parent == Parent::Trash,
        View::Tags => d.parent != Parent::Trash,
    };
    // In id order, so nothing depends on the hash map's order (the sort is total anyway).
    let scope: Vec<&DocRow> = snapshot
        .docs
        .iter()
        .filter(|d| visible(d) && in_scope(d))
        .collect();
    let mut counts = Counts::default();
    let mut rows: Vec<Row> = Vec::new();
    if q.view == View::Tags {
        // The tag counts follow the tag selection, whatever the tab (the tabs show both).
        for d in &scope {
            if !d.tags.is_empty() && carries_all(&d.tags, &q.tags) {
                counts.tag_documents += 1;
                if q.tag_tab != TagTab::Pages {
                    rows.push(make_row(d, None, d.tags.clone(), &children));
                }
            }
        }
        for d in &scope {
            for (page, tags) in page_tag_groups(&d.page_tags) {
                if carries_all(&tags, &q.tags) {
                    counts.tag_pages += 1;
                    if q.tag_tab != TagTab::Documents {
                        rows.push(make_row(d, Some(page), tags, &children));
                    }
                }
            }
        }
    } else {
        rows.extend(
            scope
                .iter()
                .map(|d| make_row(d, None, d.tags.clone(), &children)),
        );
    }
    let kind_of = |r: &Row| by_id.get(&r.key.doc).and_then(|d| filter_kind(d));
    for r in rows.iter().filter(|r| r.key.page.is_none()) {
        counts.all += 1;
        match kind_of(r) {
            Some(RowKind::Folder) => counts.folders += 1,
            Some(RowKind::Notebook) => counts.notebooks += 1,
            Some(RowKind::Pdf) => counts.pdf += 1,
            Some(RowKind::Epub) => counts.epub += 1,
            None => {}
        }
    }
    // Each document in scope once: only the Tags view can show a document twice (its own row and
    // its pages' rows), so only there is it de-duplicated.
    let total_bytes = if q.view == View::Tags {
        let mut sized: HashSet<DocId> = HashSet::new();
        rows.iter()
            .filter(|r| sized.insert(r.key.doc))
            .fold(0u64, |total, r| total.saturating_add(r.size_bytes))
    } else {
        rows.iter()
            .fold(0u64, |total, r| total.saturating_add(r.size_bytes))
    };
    let unfiltered = rows.len();
    rows.retain(|r| passes(q.filter, kind_of(r)));
    sort_rows(&mut rows, q, &by_id);
    let index = rows.iter().enumerate().map(|(i, r)| (r.key, i)).collect();
    let empty = empty_reason(
        q,
        !by_id.is_empty(),
        snapshot.last_full_sync_ms.is_some(),
        unfiltered,
        rows.len(),
    );
    Computed {
        total_bytes,
        breadcrumb: breadcrumb(q, &by_id),
        all_tags: all_tags(snapshot),
        rows,
        index,
        counts,
        empty,
    }
}

/// A row the library ever shows: not a Methods template, not a legacy deleted document.
fn visible(d: &DocRow) -> bool {
    !d.deleted && d.kind != DocKind::Template
}

/// What a document shows as: a folder, or the kind of its file (unknown files show as notebooks).
fn row_kind(d: &DocRow) -> RowKind {
    match (d.kind, d.file_type) {
        (DocKind::Collection, _) => RowKind::Folder,
        (_, FileType::Pdf) => RowKind::Pdf,
        (_, FileType::Epub) => RowKind::Epub,
        _ => RowKind::Notebook,
    }
}

/// What a document counts and filters as: its row kind, except that a document of unknown type
/// is `None` (it shows as a notebook, but only under the All filter).
fn filter_kind(d: &DocRow) -> Option<RowKind> {
    match (d.kind, d.file_type) {
        (DocKind::Collection, _) => Some(RowKind::Folder),
        (_, FileType::Notebook) => Some(RowKind::Notebook),
        (_, FileType::Pdf) => Some(RowKind::Pdf),
        (_, FileType::Epub) => Some(RowKind::Epub),
        (_, FileType::Unknown) => None,
    }
}

/// Whether a row of `kind` passes `filter`.
fn passes(filter: Filter, kind: Option<RowKind>) -> bool {
    match filter {
        Filter::All => true,
        Filter::Notebooks => kind == Some(RowKind::Notebook),
        Filter::Pdf => kind == Some(RowKind::Pdf),
        Filter::Epub => kind == Some(RowKind::Epub),
        Filter::Folders => kind == Some(RowKind::Folder),
    }
}

/// Whether `tags` holds every tag of `wanted`.
fn carries_all(tags: &[String], wanted: &[String]) -> bool {
    wanted.iter().all(|w| tags.contains(w))
}

/// A document's page tags grouped by page, in first-seen order, each page's tags once. O(tags).
fn page_tag_groups(page_tags: &[(PageId, String)]) -> Vec<(PageId, Vec<String>)> {
    let mut slot: HashMap<PageId, usize> = HashMap::new();
    let mut seen: HashSet<(PageId, &str)> = HashSet::new();
    let mut out: Vec<(PageId, Vec<String>)> = Vec::new();
    for (page, tag) in page_tags {
        if !seen.insert((*page, tag.as_str())) {
            continue;
        }
        let i = *slot.entry(*page).or_insert_with(|| {
            out.push((*page, Vec::new()));
            out.len() - 1
        });
        if let Some((_, tags)) = out.get_mut(i) {
            tags.push(tag.clone());
        }
    }
    out
}

/// The state as three numbers for the row version (`Downloading` keeps its progress).
fn state_code(state: &DocState) -> (u8, u32, u32) {
    match *state {
        DocState::MetadataOnly => (0, 0, 0),
        DocState::Downloading { done, total } => (1, done, total),
        DocState::Ready => (2, 0, 0),
        DocState::DownloadFailed => (3, 0, 0),
        DocState::Quarantined => (4, 0, 0),
        DocState::NewerFormat => (5, 0, 0),
        DocState::Incomplete => (6, 0, 0),
        DocState::Archived => (7, 0, 0),
    }
}

/// A hash of every field a row displays.
fn version_of(row: &Row) -> u64 {
    let mut h = DefaultHasher::new();
    row.name.hash(&mut h);
    row.kind.as_str().hash(&mut h);
    row.page_count.hash(&mut h);
    row.modified_ms.hash(&mut h);
    row.size_bytes.hash(&mut h);
    row.tags.hash(&mut h);
    row.pinned.hash(&mut h);
    state_code(&row.state).hash(&mut h);
    row.is_new.hash(&mut h);
    row.item_count.hash(&mut h);
    h.finish()
}

/// The row of `d` (or of its page `page`, with that page's `tags`).
fn make_row(
    d: &DocRow,
    page: Option<PageId>,
    tags: Vec<String>,
    children: &HashMap<DocId, u32>,
) -> Row {
    let kind = row_kind(d);
    let item_count = if kind == RowKind::Folder {
        children.get(&d.id).copied().unwrap_or(0)
    } else {
        0
    };
    let mut row = Row {
        key: RowKey { doc: d.id, page },
        version: 0,
        name: d.name.as_str().to_owned(),
        kind,
        page_count: d.page_count,
        modified_ms: d.modified_ms,
        size_bytes: d.size_bytes,
        tags,
        pinned: d.pinned,
        state: d.state,
        is_new: d.is_new,
        item_count,
    };
    row.version = version_of(&row);
    row
}

/// What one row sorts by, computed once per row.
struct SortKeys {
    folder: bool,
    page_row: bool,
    number: Option<i64>,
    name: String,
}

/// Orders `rows`: folders first, document rows before page rows, then the sort key (a missing
/// value last in either direction; the direction applies to present values only), then the
/// lower-cased name, then the id and page.
fn sort_rows(rows: &mut Vec<Row>, q: &Query, by_id: &HashMap<DocId, &DocRow>) {
    let keys: Vec<SortKeys> = rows
        .iter()
        .map(|r| {
            let d = by_id.get(&r.key.doc);
            let number = match q.sort {
                SortKey::Name => None,
                SortKey::Modified | SortKey::Removed => r.modified_ms,
                SortKey::Opened => d.and_then(|d| d.last_opened_ms),
                SortKey::Created => d.and_then(|d| d.created_ms),
                SortKey::Size => Some(i64::try_from(r.size_bytes).unwrap_or(i64::MAX)),
                SortKey::Pages => Some(i64::from(r.page_count)),
            };
            SortKeys {
                folder: r.kind == RowKind::Folder,
                page_row: r.key.page.is_some(),
                number,
                name: r.name.to_lowercase(),
            }
        })
        .collect();
    let directed = |o: Ordering| if q.descending { o.reverse() } else { o };
    let mut order: Vec<usize> = (0..rows.len()).collect();
    order.sort_unstable_by(|&a, &b| {
        let (ka, kb) = (&keys[a], &keys[b]);
        let primary = if q.sort == SortKey::Name {
            directed(ka.name.cmp(&kb.name))
        } else {
            match (ka.number, kb.number) {
                (Some(x), Some(y)) => directed(x.cmp(&y)),
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (None, None) => Ordering::Equal,
            }
        };
        kb.folder
            .cmp(&ka.folder)
            .then(ka.page_row.cmp(&kb.page_row))
            .then(primary)
            .then_with(|| ka.name.cmp(&kb.name))
            .then_with(|| rows[a].key.doc.cmp(&rows[b].key.doc))
            .then_with(|| rows[a].key.page.cmp(&rows[b].key.page))
    });
    let mut taken: Vec<Option<Row>> = rows.drain(..).map(Some).collect();
    rows.extend(
        order
            .iter()
            .filter_map(|&i| taken.get_mut(i).and_then(Option::take)),
    );
}

/// The deepest breadcrumb walked (a deeper or cyclic parent chain stops there).
const MAX_BREADCRUMB: usize = 64;

/// The open folder's path, from the top-level folder down to it (Files view only); a missing or
/// repeated parent ends the walk.
fn breadcrumb(q: &Query, by_id: &HashMap<DocId, &DocRow>) -> Vec<(DocId, String)> {
    if q.view != View::Files {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut next = q.folder;
    while let Some(id) = next {
        if out.len() >= MAX_BREADCRUMB || !seen.insert(id) {
            break;
        }
        let Some(d) = by_id.get(&id) else { break };
        out.push((id, d.name.as_str().to_owned()));
        next = match d.parent {
            Parent::Folder(parent) => Some(parent),
            Parent::Root | Parent::Trash => None,
        };
    }
    out.reverse();
    out
}

/// Every tag on a shown document outside the trash: per tag, the documents that carry it plus
/// the pages that carry it, by name.
fn all_tags(snapshot: &CatalogueSnapshot) -> Vec<(String, u32)> {
    let mut tally: BTreeMap<&str, u32> = BTreeMap::new();
    let mut seen_doc: HashSet<&str> = HashSet::new();
    let mut seen_page: HashSet<(PageId, &str)> = HashSet::new();
    for d in snapshot
        .docs
        .iter()
        .filter(|d| visible(d) && d.parent != Parent::Trash)
    {
        seen_doc.clear();
        seen_page.clear();
        for tag in &d.tags {
            if seen_doc.insert(tag) {
                let n = tally.entry(tag).or_default();
                *n = n.saturating_add(1);
            }
        }
        for (page, tag) in &d.page_tags {
            if seen_page.insert((*page, tag)) {
                let n = tally.entry(tag).or_default();
                *n = n.saturating_add(1);
            }
        }
    }
    tally.into_iter().map(|(t, n)| (t.to_owned(), n)).collect()
}

/// Why `shown` rows are none (rules table of Task E5).
fn empty_reason(
    q: &Query,
    any_visible: bool,
    synced: bool,
    unfiltered: usize,
    shown: usize,
) -> EmptyReason {
    if shown > 0 {
        EmptyReason::None
    } else if !any_visible && synced {
        EmptyReason::NoDocuments
    } else if unfiltered > 0 {
        EmptyReason::NoFilterMatches
    } else {
        match q.view {
            View::Files => EmptyReason::EmptyFolder,
            View::Favorites => EmptyReason::NoFavorites,
            View::Tags => EmptyReason::NoTags,
            View::Trash => EmptyReason::EmptyTrash,
        }
    }
}

/// One model change: apply the list in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowOp {
    /// Rows `first..=last` of the current list go.
    Remove {
        /// First row.
        first: usize,
        /// Last row (inclusive).
        last: usize,
    },
    /// Rows `first..=last` of the new list arrive.
    Insert {
        /// First row.
        first: usize,
        /// Last row (inclusive).
        last: usize,
    },
    /// Rows `first..=last` of the new list show different data.
    Change {
        /// First row.
        first: usize,
        /// Last row (inclusive).
        last: usize,
    },
    /// Everything changed: reset the model.
    Reset,
}

/// Above this many changed rows (and above half the rows), a diff is a `Reset`.
const RESET_MIN_CHANGES: usize = 8;

/// The row signals that turn `old` into `new` (keys and versions): removals (descending ranges of
/// `old`), insertions (ascending ranges of `new`), then changes (ascending ranges of `new`). A
/// single `Reset` when the rows both lists hold are not in the same order (a sort change, a move),
/// when more than half the rows change (and more than 8), or when a list repeats a key. An empty
/// `old` is one insertion, an empty `new` one removal. O(rows).
pub fn diff(old: &[(RowKey, u64)], new: &[(RowKey, u64)]) -> Vec<RowOp> {
    match (old.is_empty(), new.is_empty()) {
        (true, true) => return Vec::new(),
        (true, false) => {
            return vec![RowOp::Insert {
                first: 0,
                last: new.len() - 1,
            }];
        }
        (false, true) => {
            return vec![RowOp::Remove {
                first: 0,
                last: old.len() - 1,
            }];
        }
        (false, false) => {}
    }
    let in_new: HashMap<RowKey, u64> = new.iter().copied().collect();
    let in_old: HashMap<RowKey, u64> = old.iter().copied().collect();
    if in_new.len() != new.len() || in_old.len() != old.len() {
        return vec![RowOp::Reset];
    }
    let old_common = old
        .iter()
        .filter(|(k, _)| in_new.contains_key(k))
        .map(|(k, _)| *k);
    let new_common = new
        .iter()
        .filter(|(k, _)| in_old.contains_key(k))
        .map(|(k, _)| *k);
    if !old_common.eq(new_common) {
        return vec![RowOp::Reset];
    }
    let common = old.iter().filter(|(k, _)| in_new.contains_key(k)).count();
    let removed = old.len() - common;
    let inserted = new.len() - common;
    let changed = new
        .iter()
        .filter(|(k, v)| in_old.get(k).is_some_and(|ov| ov != v))
        .count();
    let total = removed + inserted + changed;
    if total > RESET_MIN_CHANGES && total > new.len().max(old.len()) / 2 {
        return vec![RowOp::Reset];
    }
    let mut ops = Vec::new();
    ranges(
        old.iter()
            .enumerate()
            .filter(|(_, (k, _))| !in_new.contains_key(k))
            .map(|(i, _)| i),
        |first, last| ops.push(RowOp::Remove { first, last }),
        true,
    );
    ranges(
        new.iter()
            .enumerate()
            .filter(|(_, (k, _))| !in_old.contains_key(k))
            .map(|(i, _)| i),
        |first, last| ops.push(RowOp::Insert { first, last }),
        false,
    );
    ranges(
        new.iter()
            .enumerate()
            .filter(|(_, (k, v))| in_old.get(k).is_some_and(|ov| ov != v))
            .map(|(i, _)| i),
        |first, last| ops.push(RowOp::Change { first, last }),
        false,
    );
    ops
}

/// Groups ascending indices into inclusive runs and emits them (descending when `reverse`).
fn ranges(indices: impl Iterator<Item = usize>, mut emit: impl FnMut(usize, usize), reverse: bool) {
    let mut runs: Vec<(usize, usize)> = Vec::new();
    for i in indices {
        match runs.last_mut() {
            Some((_, last)) if *last + 1 == i => *last = i,
            _ => runs.push((i, i)),
        }
    }
    if reverse {
        runs.reverse();
    }
    for (first, last) in runs {
        emit(first, last);
    }
}

/// The selected rows, by key, in the order they were selected. Every method is O(selected) (or
/// O(rows selected) for a range or select-all).
#[derive(Default)]
pub struct Selection {
    order: Vec<RowKey>,
    /// Ordered, so pruning costs the same in every run (no per-process hash seed).
    set: BTreeSet<RowKey>,
    anchor: Option<usize>,
}

impl Selection {
    /// Selects `row` of `rows` as `mode` says: `Replace` selects only it, `Toggle` flips it (both
    /// make it the anchor), `Range` selects the rows from the anchor to it, in either direction,
    /// and keeps the anchor (no anchor: `Replace`). A row outside `rows` is ignored.
    pub fn apply(&mut self, rows: &[RowKey], row: usize, mode: SelectMode) {
        let Some(key) = rows.get(row).copied() else {
            return;
        };
        match mode {
            SelectMode::Replace => {
                self.forget();
                self.insert(key);
                self.anchor = Some(row);
            }
            SelectMode::Toggle => {
                if self.set.remove(&key) {
                    self.order.retain(|k| *k != key);
                } else {
                    self.insert(key);
                }
                self.anchor = Some(row);
            }
            SelectMode::Range => match self.anchor.filter(|a| *a < rows.len()) {
                None => self.apply(rows, row, SelectMode::Replace),
                Some(anchor) => {
                    self.forget();
                    let (first, last) = (anchor.min(row), anchor.max(row));
                    for key in rows.get(first..=last).unwrap_or_default() {
                        self.insert(*key);
                    }
                }
            },
        }
    }

    /// Selects every row (the anchor stays).
    pub fn select_all(&mut self, rows: &[RowKey]) {
        self.forget();
        for key in rows {
            self.insert(*key);
        }
    }

    /// Selects nothing and drops the anchor.
    pub fn clear(&mut self) {
        self.forget();
        self.anchor = None;
    }

    /// Drops the keys `index` does not hold (rows that went away).
    pub fn retain_in(&mut self, index: &HashMap<RowKey, usize>) {
        // One look-up per selected key: a key that went is dropped from both lists at once.
        let set = &mut self.set;
        self.order.retain(|k| {
            let keep = index.contains_key(k);
            if !keep {
                set.remove(k);
            }
            keep
        });
    }

    /// Whether `key` is selected.
    pub fn contains(&self, key: &RowKey) -> bool {
        self.set.contains(key)
    }

    /// How many rows are selected.
    pub fn len(&self) -> usize {
        self.order.len()
    }

    /// Whether nothing is selected.
    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }

    /// The selected keys, in the order they were selected.
    pub fn keys(&self) -> Vec<RowKey> {
        self.order.clone()
    }

    /// Selects `key` (once).
    fn insert(&mut self, key: RowKey) {
        if self.set.insert(key) {
            self.order.push(key);
        }
    }

    /// Unselects everything, keeping the anchor.
    fn forget(&mut self) {
        self.order.clear();
        self.set.clear();
    }
}

/// The QML string of a document state (LIB-12 badges):
/// `metadataOnly|downloading|ready|downloadFailed|quarantined|newerFormat|incomplete|archived`.
pub fn state_str(state: &DocState) -> &'static str {
    match state {
        DocState::MetadataOnly => "metadataOnly",
        DocState::Downloading { .. } => "downloading",
        DocState::Ready => "ready",
        DocState::DownloadFailed => "downloadFailed",
        DocState::Quarantined => "quarantined",
        DocState::NewerFormat => "newerFormat",
        DocState::Incomplete => "incomplete",
        DocState::Archived => "archived",
    }
}

/// A view's sort when the user has not chosen one: Trash by removal, newest first; the others by
/// modification, newest first.
pub fn default_sort(view: View) -> (SortKey, bool) {
    match view {
        View::Trash => (SortKey::Removed, true),
        View::Files | View::Favorites | View::Tags => (SortKey::Modified, true),
    }
}

/// Where a displayed row comes from while row signals are applied one by one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowSource {
    /// Row `n` of the list before the change.
    Old(usize),
    /// Row `n` of the list after the change.
    New(usize),
}

/// The row a model shows at `row` once the first `applied` ops of `ops` (as [`diff`] orders them:
/// removals, then insertions, then changes) have been signalled, so `rowCount` and `data` agree
/// with every `begin…`/`end…` pair already sent: during the removals a row is still the old list's
/// (old minus the ranges removed so far); from the first insertion on it is the new list's (the
/// common rows are in their final order, and the insertions not yet signalled are skipped).
/// O(ops).
pub fn row_source(ops: &[RowOp], applied: usize, row: usize) -> RowSource {
    let done = ops.get(..applied).unwrap_or(ops);
    let removals_left = ops
        .iter()
        .skip(done.len())
        .any(|op| matches!(op, RowOp::Remove { .. }));
    if removals_left {
        // Removals arrive highest first: walk the applied ones lowest first.
        let mut old = row;
        for op in done.iter().rev() {
            if let RowOp::Remove { first, last } = *op
                && first <= old
            {
                old += last - first + 1;
            }
        }
        RowSource::Old(old)
    } else {
        // Insertions arrive lowest first: the pending ones are skipped, lowest first.
        let mut new = row;
        for op in ops.iter().skip(done.len()) {
            if let RowOp::Insert { first, last } = *op {
                if first <= new {
                    new += last - first + 1;
                } else {
                    break;
                }
            }
        }
        RowSource::New(new)
    }
}

/// The rows of `keys` (those `index` holds), as ascending inclusive ranges, for the minimal
/// `dataChanged` signals of a selection change. O(k log k) in the number of keys.
pub fn selection_ranges(keys: &[RowKey], index: &HashMap<RowKey, usize>) -> Vec<(usize, usize)> {
    let mut rows: Vec<usize> = keys.iter().filter_map(|k| index.get(k).copied()).collect();
    rows.sort_unstable();
    rows.dedup();
    let mut out = Vec::new();
    ranges(
        rows.into_iter(),
        |first, last| out.push((first, last)),
        false,
    );
    out
}

/// Whether what the inspector shows of `selection` differs between two computations (CR-E6-2,
/// `LibraryModel.selectionRevision`): a selected row went away or came back, or its name, kind,
/// item count, page count or tags changed. A row that only moved, or changed only what the
/// inspector does not show (thumbnail, state, size, pin, dates), does not count. Reads the
/// selection in place (no copy of its keys). O(selected).
pub fn selection_summary_changed(old: &Computed, new: &Computed, selection: &Selection) -> bool {
    fn row<'a>(c: &'a Computed, key: &RowKey) -> Option<&'a Row> {
        c.index.get(key).and_then(|&i| c.rows.get(i))
    }
    selection
        .order
        .iter()
        .any(|key| match (row(old, key), row(new, key)) {
            (Some(a), Some(b)) => {
                a.name != b.name
                    || a.kind != b.kind
                    || a.item_count != b.item_count
                    || a.page_count != b.page_count
                    || a.tags != b.tags
            }
            (None, None) => false,
            (Some(_), None) | (None, Some(_)) => true,
        })
}

/// Whether `key` may sort `view` (`removed` only sorts the Trash).
pub fn sort_allowed(view: View, key: SortKey) -> bool {
    key != SortKey::Removed || view == View::Trash
}

/// The settings key of a view's sort (`library.view.<view>.sort`).
fn sort_setting(view: View) -> String {
    format!("library.view.{}.sort", view.as_str())
}

/// The settings key of a view's direction (`library.view.<view>.descending`).
fn descending_setting(view: View) -> String {
    format!("library.view.{}.descending", view.as_str())
}

/// Each view's sort (LIB-10): read from the settings once per view, then kept here, so a view
/// switched to right after its sort was written shows that sort even before the settings actor
/// has applied the write.
#[derive(Default)]
pub struct SortMemory {
    views: [Option<(SortKey, bool)>; 4],
}

/// The slot of `view` in [`SortMemory`].
fn view_slot(view: View) -> usize {
    match view {
        View::Files => 0,
        View::Favorites => 1,
        View::Tags => 2,
        View::Trash => 3,
    }
}

impl SortMemory {
    /// `view`'s sort: the one set here, else the persisted one (an unknown key, or one the view
    /// may not use, is its default), else [`default_sort`].
    pub fn sort_of(&mut self, view: View, settings: &dyn SettingsAccess) -> (SortKey, bool) {
        let slot = view_slot(view);
        if let Some(Some(sort)) = self.views.get(slot) {
            return *sort;
        }
        let (default_key, default_descending) = default_sort(view);
        let key = settings
            .get_str(&sort_setting(view))
            .and_then(|s| SortKey::parse(&s))
            .filter(|k| sort_allowed(view, *k))
            .unwrap_or(default_key);
        let descending = settings
            .get_bool(&descending_setting(view))
            .unwrap_or(default_descending);
        if let Some(entry) = self.views.get_mut(slot) {
            *entry = Some((key, descending));
        }
        (key, descending)
    }

    /// Sets and persists `view`'s sort (`library.view.<view>.sort` and `.descending`); a key the
    /// view may not use is ignored.
    pub fn remember(
        &mut self,
        view: View,
        key: SortKey,
        descending: bool,
        settings: &dyn SettingsAccess,
    ) {
        if !sort_allowed(view, key) {
            return;
        }
        if let Some(entry) = self.views.get_mut(view_slot(view)) {
            *entry = Some((key, descending));
        }
        settings.set_str(&sort_setting(view), key.as_str());
        settings.set_bool(&descending_setting(view), descending);
    }
}

/// The smallest grid zoom, in percent (CA16).
pub const GRID_ZOOM_MIN: i64 = 50;
/// The largest grid zoom, in percent.
pub const GRID_ZOOM_MAX: i64 = 200;
/// One zoom step, in percent.
pub const GRID_ZOOM_STEP: i64 = 10;
/// The default grid zoom (Ctrl+0), in percent.
pub const GRID_ZOOM_DEFAULT: i64 = 100;

/// A grid zoom factor as the percent the library stores (`library.grid_zoom`): rounded to a step
/// of 10 and held to 50-200; anything that is not a finite number is 100.
pub fn grid_zoom_percent(zoom: f64) -> i64 {
    if !zoom.is_finite() {
        return GRID_ZOOM_DEFAULT;
    }
    let step = GRID_ZOOM_STEP as f64;
    let percent = (zoom * 100.0 / step).round() * step;
    percent.clamp(GRID_ZOOM_MIN as f64, GRID_ZOOM_MAX as f64) as i64
}

/// The width a grid card's thumbnail is requested at: 240 px at 100 %, by the zoom, as a
/// [`crate::logic::thumbs::width_bucket`].
pub fn card_thumb_width(zoom: f64) -> u32 {
    let percent = grid_zoom_percent(zoom);
    let px = u32::try_from(240 * percent / 100).unwrap_or(u32::MAX);
    crate::logic::thumbs::width_bucket(px)
}

/// The QML `fileType` of a row: `notebook`, `pdf` or `epub`, and `""` for a folder.
pub fn file_type_of(kind: RowKind) -> &'static str {
    match kind {
        RowKind::Folder => "",
        other => other.as_str(),
    }
}

/// A layout mode of QML (`grid` or `list`, persisted as `library.layout`); `None` for anything else.
pub fn layout_mode(s: &str) -> Option<&'static str> {
    match s {
        "grid" => Some("grid"),
        "list" => Some("list"),
        _ => None,
    }
}

/// The row of `doc` in `snapshot` (whose documents are sorted by id). O(log documents).
fn find_doc<'s>(snapshot: &'s CatalogueSnapshot, doc: &DocId) -> Option<&'s DocRow> {
    let i = snapshot.docs.binary_search_by(|d| d.id.cmp(doc)).ok()?;
    snapshot.docs.get(i)
}

/// The folder `back` goes to from `folder`: its parent folder, or `None` for the root (also when
/// the folder is unknown or its parent is not a shown folder). O(log documents).
pub fn parent_folder(snapshot: &CatalogueSnapshot, folder: &DocId) -> Option<DocId> {
    match find_doc(snapshot, folder)?.parent {
        Parent::Folder(parent) => find_doc(snapshot, &parent)
            .filter(|p| visible(p) && p.kind == DocKind::Collection)
            .map(|p| p.id),
        Parent::Root | Parent::Trash => None,
    }
}

/// What the inspector shows of one document (`LibraryModel.detailsOf`). No `Debug`: it holds names.
#[derive(Clone)]
pub struct Details {
    /// The visible name.
    pub name: String,
    /// What it shows as.
    pub kind: RowKind,
    /// Live pages.
    pub page_count: u32,
    /// Size in bytes.
    pub size_bytes: u64,
    /// `lastModified`.
    pub modified_ms: Option<i64>,
    /// `createdTime`.
    pub created_ms: Option<i64>,
    /// The last time it was opened (LIB-16).
    pub last_opened_ms: Option<i64>,
    /// Document tags.
    pub tags: Vec<String>,
    /// Favourite.
    pub pinned: bool,
    /// The folders it is in, from the top level down (empty at the root and in the trash).
    pub location: Vec<String>,
    /// It is in the trash.
    pub in_trash: bool,
}

/// The details of `doc`, read from `snapshot`; `None` when it is not there. O(64 log documents).
pub fn details(snapshot: &CatalogueSnapshot, doc: &DocId) -> Option<Details> {
    let d = find_doc(snapshot, doc)?;
    let mut location = Vec::new();
    let mut seen = HashSet::new();
    let mut next = match d.parent {
        Parent::Folder(p) => Some(p),
        Parent::Root | Parent::Trash => None,
    };
    while let Some(id) = next {
        if location.len() >= MAX_BREADCRUMB || !seen.insert(id) {
            break;
        }
        let Some(folder) = find_doc(snapshot, &id) else {
            break;
        };
        location.push(folder.name.as_str().to_owned());
        next = match folder.parent {
            Parent::Folder(p) => Some(p),
            Parent::Root | Parent::Trash => None,
        };
    }
    location.reverse();
    Some(Details {
        name: d.name.as_str().to_owned(),
        kind: row_kind(d),
        page_count: d.page_count,
        size_bytes: d.size_bytes,
        modified_ms: d.modified_ms,
        created_ms: d.created_ms,
        last_opened_ms: d.last_opened_ms,
        tags: d.tags.clone(),
        pinned: d.pinned,
        location,
        in_trash: d.parent == Parent::Trash,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pl_format::ids::{DocId, DocName, Hash, PageId};
    use pl_format::json::{DocKind, FileType, Parent};
    use pl_store::catalogue::{CatalogueSnapshot, DocRow, DocState};

    fn id(n: u128) -> DocId {
        DocId(uuid::Uuid::from_u128(n))
    }

    fn doc(
        n: u128,
        name: &str,
        parent: Parent,
        kind: DocKind,
        ft: FileType,
        modified: i64,
    ) -> DocRow {
        DocRow {
            id: id(n),
            index_hash: Hash::of(&n.to_le_bytes()),
            name: DocName::new(name.to_owned()),
            parent,
            kind,
            file_type: ft,
            pinned: false,
            deleted: false,
            page_count: 1,
            size_bytes: 10,
            created_ms: Some(modified),
            modified_ms: Some(modified),
            last_opened_ms: None,
            tags: vec![],
            page_tags: vec![],
            state: DocState::Ready,
            is_new: false,
            retry: None,
        }
    }

    fn snapshot(docs: Vec<DocRow>) -> CatalogueSnapshot {
        CatalogueSnapshot {
            generation: 1,
            root_hash: None,
            docs,
            last_full_sync_ms: Some(1),
        }
    }

    fn library() -> CatalogueSnapshot {
        let mut docs = vec![
            doc(
                1,
                "Projects",
                Parent::Root,
                DocKind::Collection,
                FileType::Unknown,
                50,
            ),
            doc(
                2,
                "beta notes",
                Parent::Root,
                DocKind::Document,
                FileType::Notebook,
                300,
            ),
            doc(
                3,
                "Alpha paper",
                Parent::Root,
                DocKind::Document,
                FileType::Pdf,
                100,
            ),
            doc(
                4,
                "Book",
                Parent::Folder(id(1)),
                DocKind::Document,
                FileType::Epub,
                200,
            ),
            doc(
                5,
                "Old",
                Parent::Trash,
                DocKind::Document,
                FileType::Notebook,
                400,
            ),
            doc(
                6,
                "Gone",
                Parent::Root,
                DocKind::Document,
                FileType::Notebook,
                500,
            ),
            doc(
                7,
                "Lined",
                Parent::Root,
                DocKind::Template,
                FileType::Unknown,
                600,
            ),
        ];
        docs[2].pinned = true;
        docs[5].deleted = true;
        docs[1].tags = vec!["work".into(), "ideas".into()];
        docs[3].tags = vec!["work".into()];
        docs[1].page_tags = vec![(PageId(uuid::Uuid::from_u128(99)), "work".into())];
        snapshot(docs)
    }

    fn names(c: &Computed) -> Vec<&str> {
        c.rows.iter().map(|r| r.name.as_str()).collect()
    }

    #[test]
    fn files_view_puts_folders_first_and_hides_templates_trash_and_deleted() {
        let c = compute(&library(), &Query::default());
        assert_eq!(
            names(&c),
            vec!["Projects", "beta notes", "Alpha paper"],
            "modified descending after folders"
        );
        assert_eq!(
            c.counts,
            Counts {
                all: 3,
                notebooks: 1,
                pdf: 1,
                epub: 0,
                folders: 1,
                tag_pages: 0,
                tag_documents: 0
            }
        );
        assert_eq!(c.rows[0].item_count, 1);
        assert_eq!(c.empty, EmptyReason::None);
    }

    #[test]
    fn name_sort_is_case_insensitive_in_both_directions() {
        let mut q = Query {
            sort: SortKey::Name,
            descending: false,
            ..Query::default()
        };
        assert_eq!(
            names(&compute(&library(), &q)),
            vec!["Projects", "Alpha paper", "beta notes"]
        );
        q.descending = true;
        assert_eq!(
            names(&compute(&library(), &q)),
            vec!["Projects", "beta notes", "Alpha paper"],
            "folders stay first"
        );
    }

    #[test]
    fn a_folder_has_a_breadcrumb_and_filters_count_live() {
        let q = Query {
            folder: Some(id(1)),
            ..Query::default()
        };
        let c = compute(&library(), &q);
        assert_eq!(names(&c), vec!["Book"]);
        assert_eq!(
            c.breadcrumb
                .iter()
                .map(|(_, n)| n.as_str())
                .collect::<Vec<_>>(),
            vec!["Projects"]
        );
        let q = Query {
            filter: Filter::Pdf,
            ..Query::default()
        };
        let c = compute(&library(), &q);
        assert_eq!(names(&c), vec!["Alpha paper"]);
        assert_eq!(c.counts.all, 3, "counts ignore the filter");
        let q = Query {
            filter: Filter::Epub,
            ..Query::default()
        };
        assert_eq!(compute(&library(), &q).empty, EmptyReason::NoFilterMatches);
    }

    #[test]
    fn favorites_trash_and_tags_views() {
        assert_eq!(
            names(&compute(
                &library(),
                &Query {
                    view: View::Favorites,
                    ..Query::default()
                }
            )),
            vec!["Alpha paper"]
        );
        assert_eq!(
            names(&compute(
                &library(),
                &Query {
                    view: View::Trash,
                    ..Query::default()
                }
            )),
            vec!["Old"]
        );
        let tags = compute(
            &library(),
            &Query {
                view: View::Tags,
                tag_tab: TagTab::Documents,
                tags: vec!["work".into(), "ideas".into()],
                ..Query::default()
            },
        );
        assert_eq!(
            names(&tags),
            vec!["beta notes"],
            "every selected tag must match"
        );
        let pages = compute(
            &library(),
            &Query {
                view: View::Tags,
                tag_tab: TagTab::Pages,
                tags: vec!["work".into()],
                ..Query::default()
            },
        );
        assert_eq!(pages.rows.len(), 1);
        assert_eq!(
            pages.rows[0].key.page,
            Some(PageId(uuid::Uuid::from_u128(99)))
        );
        assert_eq!(pages.counts.tag_pages, 1);
        let all = compute(
            &library(),
            &Query {
                view: View::Tags,
                ..Query::default()
            },
        );
        assert_eq!(
            all.all_tags,
            vec![("ideas".to_owned(), 1), ("work".to_owned(), 3)],
            "documents and pages, sorted by name"
        );
    }

    #[test]
    fn empty_reasons() {
        assert_eq!(
            compute(&snapshot(vec![]), &Query::default()).empty,
            EmptyReason::NoDocuments
        );
        let mut s = snapshot(vec![]);
        s.last_full_sync_ms = None;
        assert_eq!(
            compute(&s, &Query::default()).empty,
            EmptyReason::EmptyFolder,
            "not synced yet is not ACC-03"
        );
        assert_eq!(
            compute(
                &library(),
                &Query {
                    view: View::Trash,
                    ..Query::default()
                }
            )
            .empty,
            EmptyReason::None
        );
    }

    #[test]
    fn a_cyclic_parent_chain_ends_the_breadcrumb() {
        let mut docs = vec![
            doc(
                10,
                "A",
                Parent::Folder(id(11)),
                DocKind::Collection,
                FileType::Unknown,
                1,
            ),
            doc(
                11,
                "B",
                Parent::Folder(id(10)),
                DocKind::Collection,
                FileType::Unknown,
                1,
            ),
        ];
        docs[0].kind = DocKind::Collection;
        let c = compute(
            &snapshot(docs),
            &Query {
                folder: Some(id(10)),
                ..Query::default()
            },
        );
        assert!(c.breadcrumb.len() <= 2);
    }

    fn keys(v: &[(u128, u64)]) -> Vec<(RowKey, u64)> {
        v.iter()
            .map(|(n, ver)| {
                (
                    RowKey {
                        doc: id(*n),
                        page: None,
                    },
                    *ver,
                )
            })
            .collect()
    }

    #[test]
    fn diff_gives_minimal_ranges() {
        assert_eq!(
            diff(&keys(&[]), &keys(&[(1, 0), (2, 0)])),
            vec![RowOp::Insert { first: 0, last: 1 }]
        );
        assert_eq!(
            diff(&keys(&[(1, 0), (2, 0)]), &keys(&[])),
            vec![RowOp::Remove { first: 0, last: 1 }]
        );
        assert_eq!(
            diff(&keys(&[(1, 0), (2, 0), (3, 0)]), &keys(&[(1, 0), (3, 0)])),
            vec![RowOp::Remove { first: 1, last: 1 }]
        );
        assert_eq!(
            diff(&keys(&[(1, 0), (3, 0)]), &keys(&[(1, 0), (2, 0), (3, 0)])),
            vec![RowOp::Insert { first: 1, last: 1 }]
        );
        assert_eq!(
            diff(
                &keys(&[(1, 0), (2, 0), (3, 0)]),
                &keys(&[(1, 0), (2, 9), (3, 9)])
            ),
            vec![RowOp::Change { first: 1, last: 2 }]
        );
        assert_eq!(
            diff(&keys(&[(1, 0), (2, 0)]), &keys(&[(2, 0), (1, 0)])),
            vec![RowOp::Reset],
            "a move resets"
        );
        let old: Vec<(u128, u64)> = (0..10).map(|i| (i, 0)).collect();
        let new: Vec<(u128, u64)> = (0..10).map(|i| (i + 100, 0)).collect();
        assert_eq!(
            diff(&keys(&old), &keys(&new)),
            vec![RowOp::Reset],
            "more than half changed"
        );
        assert_eq!(
            diff(
                &keys(&[(1, 0), (2, 0), (3, 0), (4, 0), (5, 0)]),
                &keys(&[(1, 0), (3, 0), (5, 0), (6, 0)])
            ),
            vec![
                RowOp::Remove { first: 3, last: 3 },
                RowOp::Remove { first: 1, last: 1 },
                RowOp::Insert { first: 3, last: 3 }
            ]
        );
    }

    #[test]
    fn selection_modes() {
        let rows: Vec<RowKey> = (0..5)
            .map(|i| RowKey {
                doc: id(i),
                page: None,
            })
            .collect();
        let mut s = Selection::default();
        s.apply(&rows, 1, SelectMode::Replace);
        s.apply(&rows, 3, SelectMode::Range);
        assert_eq!(s.len(), 3);
        s.apply(&rows, 2, SelectMode::Toggle);
        assert_eq!(s.keys(), vec![rows[1], rows[3]]);
        s.select_all(&rows);
        assert_eq!(s.len(), 5);
        let index: HashMap<RowKey, usize> =
            rows[..2].iter().enumerate().map(|(i, k)| (*k, i)).collect();
        s.retain_in(&index);
        assert_eq!(s.len(), 2);
        s.clear();
        assert!(s.is_empty());
    }

    #[test]
    fn a_thousand_documents_compute_off_thread_in_a_few_milliseconds() {
        let docs: Vec<DocRow> = (0..1000)
            .map(|i| {
                doc(
                    i + 1,
                    &format!("Document {i:04}"),
                    Parent::Root,
                    DocKind::Document,
                    FileType::Notebook,
                    i as i64,
                )
            })
            .collect();
        let s = snapshot(docs);
        let started = std::time::Instant::now();
        let c = compute(&s, &Query::default());
        assert_eq!(c.rows.len(), 1000);
        assert!(
            started.elapsed() < std::time::Duration::from_millis(250),
            "debug build; the release budget is in the bench"
        );
    }

    #[test]
    fn rows_come_from_the_old_list_during_removals_and_from_the_new_one_after() {
        // [1, 2, 3, 4, 5] -> [1, 3, 5, 6]: remove old rows 3 then 1, insert new row 3.
        let ops = diff(
            &keys(&[(1, 0), (2, 0), (3, 0), (4, 0), (5, 0)]),
            &keys(&[(1, 0), (3, 0), (5, 0), (6, 0)]),
        );
        let shown = |applied: usize, len: usize| {
            (0..len)
                .map(|r| row_source(&ops, applied, r))
                .collect::<Vec<_>>()
        };
        use RowSource::{New, Old};
        assert_eq!(shown(0, 5), vec![Old(0), Old(1), Old(2), Old(3), Old(4)]);
        assert_eq!(
            shown(1, 4),
            vec![Old(0), Old(1), Old(2), Old(4)],
            "old row 3 gone"
        );
        assert_eq!(
            shown(2, 3),
            vec![New(0), New(1), New(2)],
            "the common rows, in their new places"
        );
        assert_eq!(
            shown(3, 4),
            vec![New(0), New(1), New(2), New(3)],
            "the new list"
        );
        // Insertions only: [1, 3] -> [0, 1, 2, 3, 4].
        let ops = diff(
            &keys(&[(1, 0), (3, 0)]),
            &keys(&[(0, 0), (1, 0), (2, 0), (3, 0), (4, 0)]),
        );
        assert_eq!(ops.len(), 3);
        let shown = |applied: usize, len: usize| {
            (0..len)
                .map(|r| row_source(&ops, applied, r))
                .collect::<Vec<_>>()
        };
        assert_eq!(shown(0, 2), vec![New(1), New(3)]);
        assert_eq!(shown(1, 3), vec![New(0), New(1), New(3)]);
        assert_eq!(shown(2, 4), vec![New(0), New(1), New(2), New(3)]);
        assert_eq!(shown(3, 5), vec![New(0), New(1), New(2), New(3), New(4)]);
    }

    #[test]
    fn selection_changes_signal_contiguous_ranges() {
        let rows: Vec<RowKey> = (0..10)
            .map(|i| RowKey {
                doc: id(i),
                page: None,
            })
            .collect();
        let index: HashMap<RowKey, usize> = rows.iter().enumerate().map(|(i, k)| (*k, i)).collect();
        let picked = [
            rows[7],
            rows[2],
            rows[3],
            rows[3],
            rows[9],
            RowKey {
                doc: id(99),
                page: None,
            },
            rows[8],
        ];
        assert_eq!(
            selection_ranges(&picked, &index),
            vec![(2, 3), (7, 9)],
            "sorted, merged, unknown keys left out"
        );
        assert!(selection_ranges(&[], &index).is_empty());
    }

    #[test]
    fn each_view_keeps_its_sort_and_only_the_trash_sorts_by_removal() {
        use crate::logic::{MemorySettings, SettingsAccess};
        assert!(sort_allowed(View::Trash, SortKey::Removed));
        assert!(!sort_allowed(View::Files, SortKey::Removed));
        assert!(sort_allowed(View::Favorites, SortKey::Name));
        let settings = MemorySettings::new();
        settings.set_str("library.view.tags.sort", "removed");
        settings.set_str("library.view.favorites.sort", "nonsense");
        settings.set_str("library.view.trash.sort", "size");
        settings.set_bool("library.view.trash.descending", false);
        let mut sorts = SortMemory::default();
        assert_eq!(
            sorts.sort_of(View::Files, &settings),
            (SortKey::Modified, true),
            "nothing stored"
        );
        assert_eq!(
            sorts.sort_of(View::Tags, &settings),
            (SortKey::Modified, true),
            "removed is the trash's"
        );
        assert_eq!(
            sorts.sort_of(View::Favorites, &settings),
            (SortKey::Modified, true),
            "an unknown key"
        );
        assert_eq!(
            sorts.sort_of(View::Trash, &settings),
            (SortKey::Size, false)
        );
        sorts.remember(View::Files, SortKey::Name, false, &settings);
        assert_eq!(
            settings.get_str("library.view.files.sort").as_deref(),
            Some("name")
        );
        assert_eq!(
            settings.get_bool("library.view.files.descending"),
            Some(false)
        );
        // A write the settings actor has not applied yet: the memory still answers.
        let slow = MemorySettings::new();
        sorts.remember(View::Favorites, SortKey::Pages, true, &slow);
        assert_eq!(
            sorts.sort_of(View::Favorites, &settings),
            (SortKey::Pages, true)
        );
        sorts.remember(View::Files, SortKey::Removed, true, &settings);
        assert_eq!(
            sorts.sort_of(View::Files, &settings),
            (SortKey::Name, false),
            "refused for Files"
        );
    }

    #[test]
    fn grid_zoom_steps_by_ten_percent_between_half_and_double() {
        for (zoom, percent) in [
            (1.0, 100),
            (1.1, 110),
            (1.04, 100),
            (1.06, 110),
            (0.1, 50),
            (7.5, 200),
            (-3.0, 50),
            (f64::NAN, 100),
            (f64::INFINITY, 100),
        ] {
            assert_eq!(grid_zoom_percent(zoom), percent, "{zoom}");
        }
        assert_eq!(
            (
                GRID_ZOOM_MIN,
                GRID_ZOOM_MAX,
                GRID_ZOOM_STEP,
                GRID_ZOOM_DEFAULT
            ),
            (50, 200, 10, 100)
        );
        assert_eq!(card_thumb_width(1.0), 256, "240 px at 100 %");
        assert_eq!(card_thumb_width(0.5), 128);
        assert_eq!(card_thumb_width(1.1), 512, "264 px");
        assert_eq!(card_thumb_width(2.0), 512);
    }

    #[test]
    fn file_types_and_layout_modes() {
        assert_eq!(file_type_of(RowKind::Folder), "");
        assert_eq!(file_type_of(RowKind::Notebook), "notebook");
        assert_eq!(file_type_of(RowKind::Pdf), "pdf");
        assert_eq!(file_type_of(RowKind::Epub), "epub");
        assert_eq!(layout_mode("grid"), Some("grid"));
        assert_eq!(layout_mode("list"), Some("list"));
        assert_eq!(layout_mode("table"), None);
    }

    #[test]
    fn back_goes_to_the_parent_folder_and_details_name_the_location() {
        let mut docs = vec![
            doc(
                1,
                "Projects",
                Parent::Root,
                DocKind::Collection,
                FileType::Unknown,
                1,
            ),
            doc(
                2,
                "2026",
                Parent::Folder(id(1)),
                DocKind::Collection,
                FileType::Unknown,
                1,
            ),
            doc(
                3,
                "Plan",
                Parent::Folder(id(2)),
                DocKind::Document,
                FileType::Pdf,
                9,
            ),
            doc(
                4,
                "Old",
                Parent::Trash,
                DocKind::Document,
                FileType::Notebook,
                1,
            ),
            doc(
                5,
                "Orphan",
                Parent::Folder(id(77)),
                DocKind::Collection,
                FileType::Unknown,
                1,
            ),
        ];
        docs[2].tags = vec!["work".into()];
        docs[2].pinned = true;
        docs[2].page_count = 12;
        let s = snapshot(docs);
        assert_eq!(parent_folder(&s, &id(2)), Some(id(1)));
        assert_eq!(parent_folder(&s, &id(1)), None, "the root");
        assert_eq!(
            parent_folder(&s, &id(5)),
            None,
            "a parent that is not there"
        );
        assert_eq!(parent_folder(&s, &id(42)), None, "an unknown folder");
        let d = details(&s, &id(3)).unwrap();
        assert_eq!(
            (d.name.as_str(), d.kind, d.page_count, d.pinned, d.in_trash),
            ("Plan", RowKind::Pdf, 12, true, false)
        );
        assert_eq!(d.location, vec!["Projects".to_owned(), "2026".to_owned()]);
        assert_eq!(d.tags, vec!["work".to_owned()]);
        assert_eq!(
            (d.modified_ms, d.created_ms, d.last_opened_ms),
            (Some(9), Some(9), None)
        );
        let trashed = details(&s, &id(4)).unwrap();
        assert!(trashed.in_trash && trashed.location.is_empty());
        assert!(details(&s, &id(42)).is_none());
    }

    #[test]
    fn an_unknown_file_type_shows_as_a_notebook_but_only_under_all() {
        let docs = vec![
            doc(
                1,
                "Legacy",
                Parent::Root,
                DocKind::Document,
                FileType::Unknown,
                2,
            ),
            doc(
                2,
                "Notes",
                Parent::Root,
                DocKind::Document,
                FileType::Notebook,
                1,
            ),
        ];
        let all = compute(&snapshot(docs.clone()), &Query::default());
        assert_eq!(names(&all), vec!["Legacy", "Notes"]);
        assert_eq!(all.rows[0].kind, RowKind::Notebook);
        assert_eq!((all.counts.all, all.counts.notebooks), (2, 1));
        let notebooks = compute(
            &snapshot(docs),
            &Query {
                filter: Filter::Notebooks,
                ..Query::default()
            },
        );
        assert_eq!(names(&notebooks), vec!["Notes"]);
    }

    #[test]
    fn tag_counts_follow_the_selection_whatever_the_tab() {
        let pages = compute(
            &library(),
            &Query {
                view: View::Tags,
                tag_tab: TagTab::Pages,
                tags: vec!["work".into()],
                ..Query::default()
            },
        );
        let documents = compute(
            &library(),
            &Query {
                view: View::Tags,
                tag_tab: TagTab::Documents,
                tags: vec!["work".into()],
                ..Query::default()
            },
        );
        let all = compute(
            &library(),
            &Query {
                view: View::Tags,
                tags: vec!["work".into()],
                ..Query::default()
            },
        );
        for c in [&pages, &documents, &all] {
            assert_eq!((c.counts.tag_documents, c.counts.tag_pages), (2, 1));
        }
        assert_eq!(
            names(&all),
            vec!["beta notes", "Book", "beta notes"],
            "documents first, then pages"
        );
        assert_eq!(
            all.rows[2].key.page,
            Some(PageId(uuid::Uuid::from_u128(99)))
        );
    }

    #[test]
    fn a_page_tagged_twice_is_one_row_and_many_page_tags_stay_linear() {
        let mut docs = vec![doc(
            1,
            "Tagged",
            Parent::Root,
            DocKind::Document,
            FileType::Notebook,
            1,
        )];
        let page = |n: u128| PageId(uuid::Uuid::from_u128(n));
        docs[0].page_tags = vec![
            (page(1), "a".into()),
            (page(1), "a".into()),
            (page(1), "b".into()),
            (page(2), "a".into()),
        ];
        let c = compute(
            &snapshot(docs.clone()),
            &Query {
                view: View::Tags,
                tag_tab: TagTab::Pages,
                tags: vec!["a".into()],
                ..Query::default()
            },
        );
        assert_eq!(c.rows.len(), 2);
        assert_eq!(
            c.rows
                .iter()
                .find(|r| r.key.page == Some(page(1)))
                .unwrap()
                .tags,
            vec!["a".to_owned(), "b".to_owned()]
        );
        assert_eq!(
            compute(
                &snapshot(docs.clone()),
                &Query {
                    view: View::Tags,
                    ..Query::default()
                }
            )
            .all_tags,
            vec![("a".to_owned(), 2), ("b".to_owned(), 1)]
        );
        // 50,000 entries on one page: grouping is linear, not quadratic.
        docs[0].page_tags = (0..50_000)
            .map(|i| (page(7), format!("t{}", i % 50)))
            .collect();
        let started = std::time::Instant::now();
        let c = compute(
            &snapshot(docs),
            &Query {
                view: View::Tags,
                tag_tab: TagTab::Pages,
                ..Query::default()
            },
        );
        assert_eq!((c.rows.len(), c.rows[0].tags.len()), (1, 50));
        assert!(
            started.elapsed() < std::time::Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn diff_resets_when_a_list_repeats_a_key() {
        assert_eq!(
            diff(&keys(&[(1, 0), (1, 0)]), &keys(&[(1, 0)])),
            vec![RowOp::Reset]
        );
        assert_eq!(
            diff(&keys(&[(1, 0)]), &keys(&[(1, 0), (1, 1)])),
            vec![RowOp::Reset]
        );
        assert!(diff(&keys(&[]), &keys(&[])).is_empty());
    }

    #[test]
    fn the_total_size_covers_the_scope_before_the_filter() {
        assert_eq!(
            compute(&library(), &Query::default()).total_bytes,
            30,
            "Projects, beta notes, Alpha paper"
        );
        assert_eq!(
            compute(
                &library(),
                &Query {
                    filter: Filter::Pdf,
                    ..Query::default()
                }
            )
            .total_bytes,
            30,
            "the filter does not change it"
        );
        assert_eq!(
            compute(
                &library(),
                &Query {
                    folder: Some(id(1)),
                    ..Query::default()
                }
            )
            .total_bytes,
            10
        );
        let tagged = compute(
            &library(),
            &Query {
                view: View::Tags,
                tags: vec!["work".into()],
                ..Query::default()
            },
        );
        assert_eq!(
            tagged.total_bytes, 20,
            "beta notes and Book once each, their page rows not again"
        );
        let mut docs = vec![
            doc(1, "Huge", Parent::Root, DocKind::Document, FileType::Pdf, 1),
            doc(
                2,
                "Huger",
                Parent::Root,
                DocKind::Document,
                FileType::Pdf,
                2,
            ),
        ];
        docs[0].size_bytes = u64::MAX;
        assert_eq!(
            compute(&snapshot(docs), &Query::default()).total_bytes,
            u64::MAX,
            "saturates"
        );
        assert_eq!(Computed::default().total_bytes, 0);
    }
    #[test]
    fn a_selection_summary_changes_with_what_the_inspector_shows() {
        let q = Query::default();
        let key = |n: u128| RowKey {
            doc: id(n),
            page: None,
        };
        let selection = |keys: &[RowKey]| {
            let mut s = Selection::default();
            s.select_all(keys);
            s
        };
        let selected = selection(&[key(2), key(1)]);
        let old = compute(&library(), &q);
        let changed = |edit: &dyn Fn(&mut CatalogueSnapshot), sel: &Selection| {
            let mut lib = library();
            edit(&mut lib);
            selection_summary_changed(&old, &compute(&lib, &q), sel)
        };
        assert!(!changed(&|_| {}, &selected), "the same library");
        assert!(
            !changed(
                &|lib| {
                    lib.docs[1].state = DocState::Downloading { done: 1, total: 2 };
                    lib.docs[1].size_bytes = 99;
                    lib.docs[1].pinned = true;
                    lib.docs[1].modified_ms = Some(1);
                },
                &selected
            ),
            "state, size, pin and a new position are not in the summary"
        );
        assert!(
            changed(&|lib| lib.docs[1].tags = vec![], &selected),
            "a selected item's tags (the inspector's tag coverage)"
        );
        assert!(
            changed(&|lib| lib.docs[1].page_count = 7, &selected),
            "a selected item's page count (the inspector's pages)"
        );
        assert!(
            changed(&|lib| lib.docs[1].name = DocName::new("renamed"), &selected),
            "a rename"
        );
        assert!(
            changed(&|lib| lib.docs[1].file_type = FileType::Pdf, &selected),
            "a new kind"
        );
        assert!(
            changed(
                &|lib| lib.docs[2].parent = Parent::Folder(id(1)),
                &selection(&[key(1)])
            ),
            "a selected folder's item count"
        );
        assert!(
            changed(&|lib| lib.docs[1].deleted = true, &selected),
            "a selected row that went away"
        );
        assert!(
            !changed(&|lib| lib.docs[1].deleted = true, &selection(&[key(1)])),
            "an unselected row that went away"
        );
        assert!(
            !changed(&|lib| lib.docs[3].tags = vec![], &selected),
            "an unselected item's tags"
        );
        assert!(
            !changed(
                &|lib| lib.docs[1].name = DocName::new("renamed"),
                &Selection::default()
            ),
            "nothing selected"
        );
        let gone = {
            let mut lib = library();
            lib.docs[1].deleted = true;
            compute(&lib, &q)
        };
        assert!(
            selection_summary_changed(&gone, &old, &selected),
            "a selected row that came back"
        );
    }
}
