// SPDX-License-Identifier: AGPL-3.0-or-later
//! Row codes, row encoding and loading, parent resolution and author UUIDs of the catalogue.
//!
//! Codes: `parent_kind` 0 root, 1 trash, 2 folder (`parent_id` set); `kind` 0 document,
//! 1 collection, 2 template; `file_type` 0 notebook, 1 pdf, 2 epub, 3 unknown; `state`
//! 0 metadata only, 1 downloading (`state_done`/`state_total`), 2 ready, 3 download failed,
//! 4 quarantined, 5 newer format, 6 incomplete, 7 archived.

use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use pl_format::ids::{DocId, DocName, Hash, PageId};
use pl_format::json::{DocKind, FileType, Parent};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params, params_from_iter};
use uuid::Uuid;

use super::{DocRetry, DocRow, DocState, DocUpsert, FileRow, RootRow};
use crate::error::StoreError;
use crate::sqlite;

/// Namespace of Paperline author UUIDs (spec §7.2 W5, R3 §3.3): the v5 UUID of the URL
/// `https://github.com/DanielTylerReece/Paperline#author-namespace` in the URL namespace (a test
/// pins the derivation). Never change it: authors derived from it are written into files.
pub(super) const AUTHOR_NAMESPACE: Uuid =
    Uuid::from_u128(0x77a9_a504_3864_523c_9a74_5946_cc6b_c93d);
/// How long a connection waits on a lock.
pub(super) const BUSY: Duration = Duration::from_secs(5);
/// Root history rows kept.
const ROOT_HISTORY_KEEP: i64 = 1000;

const UPSERT_DOC: &str = "INSERT INTO documents (id, index_hash, size_bytes, state, state_done, state_total, \
     retry_after_ms, retry_delay_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) \
     ON CONFLICT (id) DO UPDATE SET index_hash = excluded.index_hash, size_bytes = excluded.size_bytes, \
     state = excluded.state, state_done = excluded.state_done, state_total = excluded.state_total, \
     retry_after_ms = excluded.retry_after_ms, retry_delay_ms = excluded.retry_delay_ms";
const UPDATE_METADATA: &str = "UPDATE documents SET name = ?2, parent_kind = ?3, parent_id = ?4, kind = ?5, \
     pinned = ?6, deleted = ?7, created_ms = ?8, modified_ms = ?9, server_opened_ms = ?10, \
     server_opened_page = ?11, server_new = ?12 WHERE id = ?1";
const SELECT_DOCS: &str = "SELECT d.id, d.index_hash, d.name, d.parent_kind, d.parent_id, d.kind, d.file_type, \
     d.pinned, d.deleted, d.page_count, d.size_bytes, d.created_ms, d.modified_ms, d.server_opened_ms, \
     d.state, d.state_done, d.state_total, d.server_new, l.opened_ms, d.retry_after_ms, d.retry_delay_ms \
     FROM documents d LEFT JOIN local_open l ON l.doc_id = d.id";

/// One document as the writer keeps it: the row as stored plus what publishing derives from.
#[derive(Clone)]
pub(super) struct Entry {
    /// The row; `parent`, `last_opened_ms` and `is_new` are filled in when publishing.
    pub(super) row: DocRow,
    /// The parent as stored (before orphan and cycle resolution).
    pub(super) parent: Parent,
    /// `lastOpened` from the server's `.metadata`.
    pub(super) server_opened_ms: Option<i64>,
    /// The newest local open (LIB-16).
    pub(super) local_opened_ms: Option<i64>,
    /// The tablet's `new` flag from the latest `.metadata` (#16).
    pub(super) server_new: bool,
}

/// A usize count as a SQLite integer.
pub(super) fn count(n: usize) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

/// Milliseconds since the Unix epoch, now.
pub(super) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// A fresh random install id and the author UUID derived from it.
pub(super) fn new_author() -> (Uuid, Uuid) {
    let install = Uuid::new_v4();
    (install, Uuid::new_v5(&AUTHOR_NAMESPACE, install.as_bytes()))
}

fn uuid_of(bytes: &[u8]) -> Result<Uuid, StoreError> {
    Uuid::from_slice(bytes).map_err(|_| StoreError::Corrupt("stored id is not 16 bytes"))
}

fn hash_of(bytes: &[u8]) -> Result<Hash, StoreError> {
    <[u8; 32]>::try_from(bytes)
        .map(Hash)
        .map_err(|_| StoreError::Corrupt("stored hash is not 32 bytes"))
}

fn parent_code(parent: Parent) -> (i64, Option<[u8; 16]>) {
    match parent {
        Parent::Root => (0, None),
        Parent::Trash => (1, None),
        Parent::Folder(doc) => (2, Some(*doc.0.as_bytes())),
    }
}

fn parent_from(code: i64, id: Option<Vec<u8>>) -> Result<Parent, StoreError> {
    match (code, id) {
        (0, _) => Ok(Parent::Root),
        (1, _) => Ok(Parent::Trash),
        (2, Some(bytes)) => Ok(Parent::Folder(DocId(uuid_of(&bytes)?))),
        _ => Err(StoreError::Corrupt("bad parent code")),
    }
}

fn kind_code(kind: DocKind) -> i64 {
    match kind {
        DocKind::Document => 0,
        DocKind::Collection => 1,
        DocKind::Template => 2,
    }
}

fn kind_from(code: i64) -> Result<DocKind, StoreError> {
    match code {
        0 => Ok(DocKind::Document),
        1 => Ok(DocKind::Collection),
        2 => Ok(DocKind::Template),
        _ => Err(StoreError::Corrupt("bad kind code")),
    }
}

fn file_type_code(file_type: FileType) -> i64 {
    match file_type {
        FileType::Notebook => 0,
        FileType::Pdf => 1,
        FileType::Epub => 2,
        FileType::Unknown => 3,
    }
}

fn file_type_from(code: i64) -> Result<FileType, StoreError> {
    match code {
        0 => Ok(FileType::Notebook),
        1 => Ok(FileType::Pdf),
        2 => Ok(FileType::Epub),
        3 => Ok(FileType::Unknown),
        _ => Err(StoreError::Corrupt("bad file type code")),
    }
}

/// `(state, state_done, state_total)`.
pub(super) fn state_code(state: DocState) -> (i64, i64, i64) {
    match state {
        DocState::MetadataOnly => (0, 0, 0),
        DocState::Downloading { done, total } => (1, i64::from(done), i64::from(total)),
        DocState::Ready => (2, 0, 0),
        DocState::DownloadFailed => (3, 0, 0),
        DocState::Quarantined => (4, 0, 0),
        DocState::NewerFormat => (5, 0, 0),
        DocState::Incomplete => (6, 0, 0),
        DocState::Archived => (7, 0, 0),
    }
}

fn state_from(code: i64, done: i64, total: i64) -> Result<DocState, StoreError> {
    Ok(match code {
        0 => DocState::MetadataOnly,
        1 => DocState::Downloading {
            done: u32::try_from(done).map_err(|_| StoreError::Corrupt("bad download progress"))?,
            total: u32::try_from(total)
                .map_err(|_| StoreError::Corrupt("bad download progress"))?,
        },
        2 => DocState::Ready,
        3 => DocState::DownloadFailed,
        4 => DocState::Quarantined,
        5 => DocState::NewerFormat,
        6 => DocState::Incomplete,
        7 => DocState::Archived,
        _ => return Err(StoreError::Corrupt("bad document state code")),
    })
}

/// Writes one upsert inside the caller's transaction.
pub(super) fn write_upsert(tx: &Connection, up: &DocUpsert) -> Result<(), StoreError> {
    let id = up.id.0.as_bytes();
    let size = i64::try_from(
        up.files
            .iter()
            .fold(0u64, |sum, f| sum.saturating_add(f.size)),
    )
    .unwrap_or(i64::MAX);
    let (state, done, total) = state_code(up.state);
    // A retry belongs to a DownloadFailed state, the rule `set_doc_state` keeps: with any other
    // state neither column is stored.
    let retry = up.retry.filter(|_| up.state == DocState::DownloadFailed);
    let (retry_after_ms, retry_delay_ms) = (retry.map(|r| r.after_ms), retry.map(|r| r.delay_ms));
    tx.prepare_cached(UPSERT_DOC)?.execute(params![
        id,
        up.index_hash.0,
        size,
        state,
        done,
        total,
        retry_after_ms,
        retry_delay_ms
    ])?;
    if let Some(meta) = &up.metadata {
        let (parent_kind, parent_id) = parent_code(meta.parent);
        tx.prepare_cached(UPDATE_METADATA)?.execute(params![
            id,
            meta.name.as_str(),
            parent_kind,
            parent_id,
            kind_code(meta.kind),
            meta.pinned,
            meta.deleted,
            meta.created_ms,
            meta.modified_ms,
            meta.last_opened_ms,
            meta.last_opened_page,
            meta.is_new,
        ])?;
    }
    if let Some(content) = &up.content {
        let pages = &content.pages;
        tx.prepare_cached("UPDATE documents SET file_type = ?2, page_count = ?3 WHERE id = ?1")?
            .execute(params![
                id,
                file_type_code(content.file_type),
                count(pages.len())
            ])?;
        tx.prepare_cached("DELETE FROM pages WHERE doc_id = ?1")?
            .execute([id])?;
        tx.prepare_cached("DELETE FROM doc_tags WHERE doc_id = ?1")?
            .execute([id])?;
        tx.prepare_cached("DELETE FROM page_tags WHERE doc_id = ?1")?
            .execute([id])?;
        let mut insert = tx.prepare_cached(
            "INSERT INTO pages (doc_id, ord, page_id, idx, template, redir) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )?;
        for (ord, page) in pages.iter().enumerate() {
            insert.execute(params![
                id,
                count(ord),
                page.id.0.as_bytes(),
                page.idx,
                page.template,
                page.redir
            ])?;
        }
        let mut insert = tx.prepare_cached(
            "INSERT INTO doc_tags (doc_id, ord, name, timestamp_ms) VALUES (?1, ?2, ?3, ?4)",
        )?;
        for (ord, tag) in content.tags.iter().enumerate() {
            insert.execute(params![id, count(ord), tag.name, tag.timestamp_ms])?;
        }
        let mut insert = tx.prepare_cached(
            "INSERT INTO page_tags (doc_id, ord, page_id, name, timestamp_ms) VALUES (?1, ?2, ?3, ?4, ?5)",
        )?;
        for (ord, (page, tag)) in content.page_tags.iter().enumerate() {
            insert.execute(params![
                id,
                count(ord),
                page.0.as_bytes(),
                tag.name,
                tag.timestamp_ms
            ])?;
        }
    }
    tx.prepare_cached("DELETE FROM files WHERE doc_id = ?1")?
        .execute([id])?;
    let mut insert = tx.prepare_cached(
        "INSERT INTO files (doc_id, name, hash, size) VALUES (?1, ?2, ?3, ?4) \
         ON CONFLICT (doc_id, name) DO UPDATE SET hash = excluded.hash, size = excluded.size",
    )?;
    for file in &up.files {
        insert.execute(params![
            id,
            file.name,
            file.hash.0,
            i64::try_from(file.size).unwrap_or(i64::MAX)
        ])?;
    }
    Ok(())
}

/// Writes the root row inside the caller's transaction and appends to the history when the root
/// differs from the one stored.
pub(super) fn write_root(
    tx: &Connection,
    root: &RootRow,
    changed: usize,
    removed: usize,
) -> Result<(), StoreError> {
    let previous = self::root(tx)?;
    let hash = root.hash.map(|h| h.0);
    tx.prepare_cached(
        "INSERT INTO root (id, hash, generation, index_schema, fetched_ms) VALUES (1, ?1, ?2, ?3, ?4) \
         ON CONFLICT (id) DO UPDATE SET hash = excluded.hash, generation = excluded.generation, \
         index_schema = excluded.index_schema, fetched_ms = excluded.fetched_ms",
    )?
    .execute(params![hash, root.generation, root.schema, root.fetched_ms])?;
    if previous.is_none_or(|p| p.hash != root.hash || p.generation != root.generation) {
        tx.prepare_cached(
            "INSERT INTO root_history (hash, generation, index_schema, fetched_ms, docs_changed, docs_removed) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )?
        .execute(params![hash, root.generation, root.schema, root.fetched_ms, count(changed), count(removed)])?;
        tx.prepare_cached(
            "DELETE FROM root_history WHERE seq <= (SELECT max(seq) FROM root_history) - ?1",
        )?
        .execute([ROOT_HISTORY_KEEP])?;
    }
    Ok(())
}

/// The stored root, if any.
pub(super) fn root(conn: &Connection) -> Result<Option<RootRow>, StoreError> {
    let stored = conn
        .prepare_cached("SELECT hash, generation, index_schema, fetched_ms FROM root WHERE id = 1")?
        .query_row([], |r| {
            Ok((
                r.get::<_, Option<Vec<u8>>>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?,
            ))
        })
        .optional()?;
    let Some((hash, generation, schema, fetched_ms)) = stored else {
        return Ok(None);
    };
    Ok(Some(RootRow {
        hash: hash.map(|h| hash_of(&h)).transpose()?,
        generation,
        schema: u8::try_from(schema).map_err(|_| StoreError::Corrupt("bad index schema"))?,
        fetched_ms,
    }))
}

/// The files of one document, in name order (`cached` is left false: the caller fills it).
pub(super) fn files_of(conn: &Connection, doc: DocId) -> Result<Vec<FileRow>, StoreError> {
    let mut stmt =
        conn.prepare_cached("SELECT name, hash, size FROM files WHERE doc_id = ?1 ORDER BY name")?;
    let mut rows = stmt.query([doc.0.as_bytes()])?;
    let mut out = Vec::new();
    while let Some(r) = rows.next()? {
        out.push(FileRow {
            name: r.get(0)?,
            hash: hash_of(&r.get::<_, Vec<u8>>(1)?)?,
            size: u64::try_from(r.get::<_, i64>(2)?)
                .map_err(|_| StoreError::Corrupt("bad file size"))?,
            cached: false,
        });
    }
    Ok(out)
}

fn entry_from(r: &rusqlite::Row<'_>) -> Result<Entry, StoreError> {
    let parent = parent_from(r.get(3)?, r.get(4)?)?;
    let row = DocRow {
        id: DocId(uuid_of(&r.get::<_, Vec<u8>>(0)?)?),
        index_hash: hash_of(&r.get::<_, Vec<u8>>(1)?)?,
        name: DocName::new(r.get::<_, String>(2)?),
        parent,
        kind: kind_from(r.get(5)?)?,
        file_type: file_type_from(r.get(6)?)?,
        pinned: r.get(7)?,
        deleted: r.get(8)?,
        page_count: u32::try_from(r.get::<_, i64>(9)?)
            .map_err(|_| StoreError::Corrupt("bad page count"))?,
        size_bytes: u64::try_from(r.get::<_, i64>(10)?)
            .map_err(|_| StoreError::Corrupt("bad document size"))?,
        created_ms: r.get(11)?,
        modified_ms: r.get(12)?,
        last_opened_ms: None,
        tags: Vec::new(),
        page_tags: Vec::new(),
        state: state_from(r.get(14)?, r.get(15)?, r.get(16)?)?,
        is_new: false,
        retry: match (r.get::<_, Option<i64>>(19)?, r.get::<_, Option<i64>>(20)?) {
            (Some(after_ms), Some(delay_ms)) => Some(DocRetry { after_ms, delay_ms }),
            _ => None,
        },
    };
    Ok(Entry {
        row,
        parent,
        server_opened_ms: r.get(13)?,
        local_opened_ms: r.get(18)?,
        server_new: r.get(17)?,
    })
}

/// Loads every document (`only == None`, sorted by id) or one document, with its tags.
pub(super) fn load_entries(
    conn: &Connection,
    only: Option<DocId>,
) -> Result<Vec<Entry>, StoreError> {
    let key: Vec<Vec<u8>> = only.iter().map(|d| d.0.as_bytes().to_vec()).collect();
    let (docs_sql, tags_sql, page_tags_sql) = if only.is_some() {
        (
            format!("{SELECT_DOCS} WHERE d.id = ?1"),
            "SELECT doc_id, name FROM doc_tags WHERE doc_id = ?1 ORDER BY doc_id, ord",
            "SELECT doc_id, page_id, name FROM page_tags WHERE doc_id = ?1 ORDER BY doc_id, ord",
        )
    } else {
        (
            format!("{SELECT_DOCS} ORDER BY d.id"),
            "SELECT doc_id, name FROM doc_tags ORDER BY doc_id, ord",
            "SELECT doc_id, page_id, name FROM page_tags ORDER BY doc_id, ord",
        )
    };
    let mut entries = Vec::new();
    {
        let mut stmt = conn.prepare_cached(&docs_sql)?;
        let mut rows = stmt.query(params_from_iter(key.iter()))?;
        while let Some(r) = rows.next()? {
            entries.push(entry_from(r)?);
        }
    }
    {
        let mut stmt = conn.prepare_cached(tags_sql)?;
        let mut rows = stmt.query(params_from_iter(key.iter()))?;
        while let Some(r) = rows.next()? {
            let doc = DocId(uuid_of(&r.get::<_, Vec<u8>>(0)?)?);
            let name: String = r.get(1)?;
            if let Some(e) = entries
                .binary_search_by(|e| e.row.id.cmp(&doc))
                .ok()
                .and_then(|i| entries.get_mut(i))
            {
                e.row.tags.push(name);
            }
        }
    }
    {
        let mut stmt = conn.prepare_cached(page_tags_sql)?;
        let mut rows = stmt.query(params_from_iter(key.iter()))?;
        while let Some(r) = rows.next()? {
            let doc = DocId(uuid_of(&r.get::<_, Vec<u8>>(0)?)?);
            let page = PageId(uuid_of(&r.get::<_, Vec<u8>>(1)?)?);
            let name: String = r.get(2)?;
            if let Some(e) = entries
                .binary_search_by(|e| e.row.id.cmp(&doc))
                .ok()
                .and_then(|i| entries.get_mut(i))
            {
                e.row.page_tags.push((page, name));
            }
        }
    }
    Ok(entries)
}

/// A reader connection: read-write open (WAL needs the `-shm`), `query_only` on.
pub(super) fn open_reader(path: &Path) -> Result<Connection, StoreError> {
    let conn = sqlite::open(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_URI,
    )?;
    conn.busy_timeout(BUSY)?;
    conn.pragma_update(None, "query_only", true)?;
    Ok(conn)
}

/// The index of the live folder `id` in `entries` (sorted by id), if it exists and is a folder.
fn folder_index(entries: &[Entry], id: DocId) -> Option<usize> {
    entries
        .binary_search_by(|e| e.row.id.cmp(&id))
        .ok()
        .filter(|&i| {
            entries
                .get(i)
                .is_some_and(|e| e.row.kind == DocKind::Collection)
        })
}

/// The parent each entry is shown under: the stored parent, except that a parent which is not an
/// existing folder, and the parent of every member of a parent cycle, become `Root` (R3 §3.5,
/// S13). Linear: each entry is walked once (the parent graph has out-degree one).
pub(super) fn resolve_parents(entries: &[Entry]) -> Vec<Parent> {
    let next: Vec<Option<usize>> = entries
        .iter()
        .map(|e| match e.parent {
            Parent::Folder(f) => folder_index(entries, f),
            Parent::Root | Parent::Trash => None,
        })
        .collect();
    // 0 = not visited, 1 = on the current walk, 2 = finished.
    let mut mark = vec![0u8; entries.len()];
    let mut in_cycle = vec![false; entries.len()];
    let mut walk: Vec<usize> = Vec::new();
    for start in 0..entries.len() {
        let mut cur = Some(start);
        while let Some(i) = cur {
            match mark.get(i).copied() {
                Some(0) => {
                    if let Some(m) = mark.get_mut(i) {
                        *m = 1;
                    }
                    walk.push(i);
                    cur = next.get(i).copied().flatten();
                }
                Some(1) => {
                    if let Some(pos) = walk.iter().position(|&w| w == i) {
                        for &member in walk.get(pos..).unwrap_or(&[]) {
                            if let Some(c) = in_cycle.get_mut(member) {
                                *c = true;
                            }
                        }
                    }
                    break;
                }
                _ => break,
            }
        }
        for &w in &walk {
            if let Some(m) = mark.get_mut(w) {
                *m = 2;
            }
        }
        walk.clear();
    }
    entries
        .iter()
        .enumerate()
        .map(|(i, e)| match e.parent {
            Parent::Folder(_) if next.get(i).copied().flatten().is_none() => Parent::Root,
            Parent::Folder(_) if in_cycle.get(i).copied().unwrap_or(false) => Parent::Root,
            other => other,
        })
        .collect()
}
