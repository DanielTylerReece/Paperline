// SPDX-License-Identifier: AGPL-3.0-or-later
//! The catalogue's single writer (spec §5.5): opening with downgrade detection, integrity check
//! and rebuild (ACC-09, §13.1), migrations, the writer thread and its commands, one transaction
//! per root generation (§6.2 step 7), and snapshot publishing.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use arc_swap::ArcSwap;
use crossbeam_channel::{Receiver, Sender, TrySendError};
use pl_format::ids::DocId;
use rusqlite::config::DbConfig;
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use uuid::Uuid;

use super::rows::{self, Entry};
use super::{
    CatalogueSnapshot, DocState, GenerationChange, RootRow, SCHEMA_VERSION, remove_file_if_present,
    suffixed,
};
use crate::error::StoreError;
use crate::fsutil::sync_dir;

/// Migration `i` takes the schema from version `i` to `i + 1`.
pub(super) const MIGRATIONS: &[&str] = &[include_str!("schema.sql")];
/// The tables of schema version `i + 1` (a test checks them against what the migrations create).
const TABLES: &[&[&str]] = &[&[
    "root",
    "root_history",
    "sync_state",
    "install",
    "documents",
    "files",
    "pages",
    "doc_tags",
    "page_tags",
    "local_open",
]];

/// The tables a catalogue of schema `version` has; `None` outside 1..=`SCHEMA_VERSION`.
pub(super) fn tables(version: u32) -> Option<&'static [&'static str]> {
    let i = usize::try_from(version).ok()?.checked_sub(1)?;
    TABLES.get(i).copied()
}
/// Capacity of the command channel.
pub(super) const QUEUE: usize = 64;
/// Commands handled before one publish.
const BATCH: usize = 256;
/// Above this many touched documents a commit reloads every row.
const RELOAD_ALL_ABOVE: usize = 64;

/// Where a command's answer goes.
pub(super) type Reply<T> = Sender<Result<T, StoreError>>;

/// What the writer thread can be asked to do.
pub(super) enum Cmd {
    Apply(GenerationChange, Reply<()>),
    SetState(DocId, DocState, Reply<()>),
    LocalOpen(DocId, u32, i64, Reply<()>),
    InstallAuthor(Reply<Uuid>),
    Shutdown(Reply<()>),
    #[cfg(test)]
    Exec(String, Reply<()>),
    #[cfg(test)]
    PragmaI64(&'static str, Reply<i64>),
}

/// The writer's in-memory copy of the catalogue, from which snapshots are built.
pub(super) struct Model {
    entries: Vec<Entry>,
    root: Option<RootRow>,
    last_full_sync_ms: Option<i64>,
}

impl Model {
    /// Reads everything once (on open).
    pub(super) fn load(conn: &Connection) -> Result<Model, StoreError> {
        let last_full_sync_ms = conn
            .query_row(
                "SELECT last_full_sync_ms FROM sync_state WHERE id = 1",
                [],
                |r| r.get::<_, Option<i64>>(0),
            )
            .optional()?
            .flatten();
        Ok(Model {
            entries: rows::load_entries(conn, None)?,
            root: rows::root(conn)?,
            last_full_sync_ms,
        })
    }

    /// A snapshot: rows with resolved parents, `last_opened_ms` and `is_new` filled in.
    pub(super) fn snapshot(&self) -> CatalogueSnapshot {
        let parents = rows::resolve_parents(&self.entries);
        let docs = self
            .entries
            .iter()
            .zip(parents)
            .map(|(e, parent)| {
                let mut row = e.row.clone();
                row.parent = parent;
                row.last_opened_ms = e.server_opened_ms.max(e.local_opened_ms);
                row.is_new = e.server_new && e.local_opened_ms.is_none();
                row
            })
            .collect();
        CatalogueSnapshot {
            generation: self.root.map_or(0, |r| r.generation),
            root_hash: self.root.and_then(|r| r.hash),
            docs,
            last_full_sync_ms: self.last_full_sync_ms,
        }
    }

    fn position(&self, doc: DocId) -> Result<usize, usize> {
        self.entries.binary_search_by(|e| e.row.id.cmp(&doc))
    }

    /// Removes `removed`, then inserts or replaces each fresh entry, keeping id order.
    fn patch(&mut self, fresh: Vec<Entry>, removed: &[DocId]) {
        for doc in removed {
            if let Ok(i) = self.position(*doc) {
                self.entries.remove(i);
            }
        }
        for entry in fresh {
            match self.position(entry.row.id) {
                Ok(i) => {
                    if let Some(slot) = self.entries.get_mut(i) {
                        *slot = entry;
                    }
                }
                Err(i) => self.entries.insert(i, entry),
            }
        }
    }
}

enum Health {
    Usable,
    Newer(u32),
    Corrupt,
}

fn is_corruption(e: &rusqlite::Error) -> bool {
    matches!(
        e.sqlite_error_code(),
        Some(rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase)
    )
}

/// True when loading the rows failed because a stored value does not decode (a bad code, a value
/// of the wrong type or out of range): damage that `integrity_check` cannot see.
fn is_bad_row(e: &StoreError) -> bool {
    match e {
        StoreError::Corrupt(_) => true,
        StoreError::Sqlite(e) => {
            is_corruption(e)
                || matches!(
                    e,
                    rusqlite::Error::InvalidColumnType(..)
                        | rusqlite::Error::FromSqlConversionFailure(..)
                        | rusqlite::Error::IntegralValueOutOfRange(..)
                )
        }
        _ => false,
    }
}

/// The schema version in the file's own header (`user_version`: bytes 60..64, big-endian), read
/// without SQLite. `None` when the header cannot settle it: the file is missing, shorter than a
/// header or not an SQLite file, or a `-wal` or `-journal` beside it may hold a later header.
fn header_version(path: &Path) -> Result<Option<i32>, StoreError> {
    for suffix in ["-wal", "-journal"] {
        match fs::symlink_metadata(suffixed(path, suffix)) {
            Ok(_) => return Ok(None),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let mut header = [0u8; 100];
    match file.read_exact(&mut header) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e.into()),
    }
    if !header.starts_with(b"SQLite format 3\0") {
        return Ok(None);
    }
    Ok(header
        .get(60..64)
        .and_then(|b| <[u8; 4]>::try_from(b).ok())
        .map(i32::from_be_bytes))
}

/// True when the file's own tables (SQLite's internal `sqlite_*` ones left out) are exactly
/// `expected`. Names are compared as they are read, so a file with many or long names costs no
/// allocation.
fn tables_match(conn: &Connection, expected: &[&str]) -> Result<bool, rusqlite::Error> {
    let mut want = expected.to_vec();
    want.sort_unstable();
    let mut want = want.into_iter();
    let mut stmt = conn.prepare(
        "SELECT name FROM sqlite_schema WHERE type = 'table' AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\' \
         ORDER BY name",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        match (row.get_ref(0)?.as_str().ok(), want.next()) {
            (Some(found), Some(wanted)) if found == wanted => {}
            _ => return Ok(false),
        }
    }
    Ok(want.next().is_none())
}

/// Looks at the file without writing to it: version first, then (for a known version) its tables
/// and the integrity check. Checkpoint-on-close is off, so a WAL that a newer Paperline left
/// behind is never applied to the main file here (ACC-09). Paperline writes only versions
/// 1..=`SCHEMA_VERSION`, so a negative version is a foreign file, and so is a known version
/// whose tables are not that version's.
fn inspect(path: &Path) -> Result<Health, StoreError> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.busy_timeout(rows::BUSY)?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)?;
    let version = match conn.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0)) {
        Ok(v) => v,
        Err(e) if is_corruption(&e) => return Ok(Health::Corrupt),
        Err(e) => return Err(e.into()),
    };
    let Ok(version) = u32::try_from(version) else {
        return Ok(Health::Corrupt);
    };
    if version > SCHEMA_VERSION {
        return Ok(Health::Newer(version));
    }
    if version == 0 {
        return match conn.query_row("SELECT count(*) FROM sqlite_schema", [], |r| {
            r.get::<_, i64>(0)
        }) {
            Ok(0) => Ok(Health::Usable),
            Ok(_) => Ok(Health::Corrupt),
            Err(e) if is_corruption(&e) => Ok(Health::Corrupt),
            Err(e) => Err(e.into()),
        };
    }
    match tables(version).map(|expected| tables_match(&conn, expected)) {
        Some(Ok(true)) => {}
        None | Some(Ok(false)) => return Ok(Health::Corrupt),
        Some(Err(e)) if is_corruption(&e) => return Ok(Health::Corrupt),
        Some(Err(e)) => return Err(e.into()),
    }
    let lines: Result<Vec<String>, rusqlite::Error> = conn
        .prepare("PRAGMA integrity_check")
        .and_then(|mut stmt| stmt.query_map([], |r| r.get::<_, String>(0))?.collect());
    match lines {
        Ok(lines) if lines.len() == 1 && lines.first().map(String::as_str) == Some("ok") => {
            Ok(Health::Usable)
        }
        Ok(_) => Ok(Health::Corrupt),
        Err(e) if is_corruption(&e) => Ok(Health::Corrupt),
        Err(e) => Err(e.into()),
    }
}

/// Creates the file empty with mode 0600 if it is missing (making the new name durable; when that
/// fails the file is taken away again, so the next open creates and syncs it once more), checks
/// that an existing one opens for writing, and tightens it to 0600. Nothing else in this process
/// has the file open (`OpenGuard`), so closing this descriptor drops no SQLite lock.
fn private_file(path: &Path) -> Result<(), StoreError> {
    match OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
    {
        Ok(_) => {
            if let Err(e) = sync_parent(path) {
                let _ = fs::remove_file(path);
                return Err(e);
            }
        }
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            drop(OpenOptions::new().write(true).open(path)?)
        }
        Err(e) => return Err(e.into()),
    }
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    Ok(())
}

/// fsyncs the directory holding `path`, so a new or renamed name in it survives a crash.
fn sync_parent(path: &Path) -> Result<(), StoreError> {
    fail::fail_point!("catalogue::sync_dir", |_| Err(StoreError::Io(
        io::Error::other("injected directory sync failure")
    )));
    match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => sync_dir(dir),
        _ => Ok(()),
    }
}

/// Renames `from` to `to`; when `from` does not exist, removes a `to` left by an earlier call.
fn rename_or_clear(from: &Path, to: &Path) -> Result<(), StoreError> {
    match fs::rename(from, to) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => remove_file_if_present(to),
        Err(e) => Err(e.into()),
    }
}

/// Moves a corrupt catalogue aside (one copy kept: the newest). The `-wal` goes first and the
/// `-shm` is dropped before the main file moves, so an interrupted move never leaves this file's
/// WAL beside a new catalogue: the corrupt file stays in place without it, and the next open
/// inspects that file again (SQLite would also delete a WAL it found next to an empty database
/// file, which a new catalogue is; a test pins that). When this file has no `-wal`, a
/// `.corrupt-wal` from an earlier rebuild is removed, so `.corrupt` never opens with another
/// file's WAL. After an interrupted move that `.corrupt-wal` is this file's own, so only the
/// diagnostic copy loses it.
fn move_aside(path: &Path) -> Result<(), StoreError> {
    rename_or_clear(&suffixed(path, "-wal"), &suffixed(path, ".corrupt-wal"))?;
    remove_file_if_present(&suffixed(path, "-shm"))?;
    remove_file_if_present(&suffixed(path, ".corrupt-shm"))?;
    fail::fail_point!("catalogue::move_aside", |_| Err(StoreError::Io(
        io::Error::other("injected failure between moving the WAL and the catalogue")
    )));
    rename_or_clear(path, &suffixed(path, ".corrupt"))?;
    tracing::warn!("catalogue is corrupt; moved aside and recreated");
    Ok(())
}

/// Moves a corrupt catalogue aside and creates an empty one in its place (spec §13.1).
fn replace(path: &Path) -> Result<(), StoreError> {
    move_aside(path)?;
    private_file(path)
}

fn migrate(conn: &mut Connection) -> Result<(), StoreError> {
    let current =
        u32::try_from(conn.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))?)
            .map_err(|_| StoreError::Corrupt("negative schema version"))?;
    for version in current..SCHEMA_VERSION {
        let sql = usize::try_from(version)
            .ok()
            .and_then(|v| MIGRATIONS.get(v))
            .ok_or(StoreError::Corrupt("missing migration"))?;
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", version.saturating_add(1))?;
        tx.commit()?;
    }
    Ok(())
}

/// The writer connection of a file `inspect` accepted: WAL and the pragmas, migrations, and
/// `Downloading` (transient) reset to `MetadataOnly`.
fn open_connection(path: &Path) -> Result<Connection, StoreError> {
    let mut conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_URI,
    )?;
    conn.busy_timeout(rows::BUSY)?;
    let journal: String =
        conn.pragma_update_and_check(None, "journal_mode", "WAL", |r| r.get(0))?;
    if !journal.eq_ignore_ascii_case("wal") {
        tracing::warn!(journal = %journal, "catalogue: WAL is not available on this filesystem");
    }
    conn.pragma_update(None, "synchronous", 1)?;
    conn.pragma_update(None, "foreign_keys", true)?;
    migrate(&mut conn)?;
    conn.execute(
        "UPDATE documents SET state = 0, state_done = 0, state_total = 0 WHERE state = 1",
        [],
    )?;
    for suffix in ["-wal", "-shm"] {
        let journal_file = suffixed(path, suffix);
        if journal_file.exists() {
            fs::set_permissions(&journal_file, fs::Permissions::from_mode(0o600))?;
        }
    }
    Ok(conn)
}

/// Opens the writer connection and loads the model through it; the `bool` is true when a corrupt
/// file was replaced: one that `inspect` rejects, or one whose rows do not decode.
pub(super) fn open_writer(path: &Path) -> Result<(Connection, Model, bool), StoreError> {
    // ACC-09 before anything touches the file: a header that is newer, with nothing beside it
    // that could hold a later one, is refused without SQLite, which would create a `-wal` and a
    // `-shm` in that account.
    if let Some(found) = header_version(path)?
        .and_then(|v| u32::try_from(v).ok())
        .filter(|v| *v > SCHEMA_VERSION)
    {
        return Err(StoreError::NewerSchema {
            found,
            supported: SCHEMA_VERSION,
        });
    }
    private_file(path)?;
    let rebuilt = match inspect(path)? {
        Health::Usable => false,
        Health::Newer(found) => {
            return Err(StoreError::NewerSchema {
                found,
                supported: SCHEMA_VERSION,
            });
        }
        Health::Corrupt => {
            replace(path)?;
            true
        }
    };
    let conn = open_connection(path)?;
    match Model::load(&conn) {
        Ok(model) => Ok((conn, model, rebuilt)),
        Err(e) if !rebuilt && is_bad_row(&e) => {
            drop(conn);
            replace(path)?;
            let conn = open_connection(path)?;
            let model = Model::load(&conn)?;
            Ok((conn, model, true))
        }
        Err(e) => Err(e),
    }
}

/// Starts the writer thread.
pub(super) fn spawn(
    conn: Connection,
    model: Model,
    rx: Receiver<Cmd>,
    snapshot: Arc<ArcSwap<CatalogueSnapshot>>,
    subscribers: Arc<Mutex<Vec<Sender<()>>>>,
) -> Result<JoinHandle<()>, StoreError> {
    std::thread::Builder::new()
        .name("pl-store-writer".to_owned())
        .spawn(move || run(conn, model, &rx, &snapshot, &subscribers))
        .map_err(StoreError::Io)
}

type Replies = Vec<Box<dyn FnOnce() + Send>>;

fn answer<T: Send + 'static>(
    replies: &mut Replies,
    reply: Reply<T>,
    result: Result<T, StoreError>,
) {
    replies.push(Box::new(move || {
        let _ = reply.send(result);
    }));
}

/// The writer's loop: waits for a command and hands it, with whatever queued behind it, to
/// [`job_batch`]. A `Shutdown` that arrives on its own (the last handle dropped while the writer
/// is idle) is answered here, so it is no job: closing the connection is not counted where
/// benchmarks collect the writer's jobs.
fn run(
    mut conn: Connection,
    mut model: Model,
    rx: &Receiver<Cmd>,
    snapshot: &ArcSwap<CatalogueSnapshot>,
    subscribers: &Mutex<Vec<Sender<()>>>,
) {
    while let Ok(first) = rx.recv() {
        let shutdown = match first {
            Cmd::Shutdown(reply) => Some(reply),
            cmd => job_batch(&mut conn, &mut model, cmd, rx, snapshot, subscribers),
        };
        if let Some(reply) = shutdown {
            drop(conn);
            let _ = reply.send(Ok(()));
            return;
        }
    }
}

/// One job of the writer: `first` and the commands queued behind it (up to `BATCH` in all), one
/// publish when anything changed, then the replies. Returns the reply of a `Shutdown` that came
/// in the batch (the commands before it are done; none after it is read). Never inlined: the
/// benchmarks collect the writer's work by this function's name (`worker:` in
/// `pl_bench::benches!`), and its idle wait in `run` stays out.
#[inline(never)]
fn job_batch(
    conn: &mut Connection,
    model: &mut Model,
    first: Cmd,
    rx: &Receiver<Cmd>,
    snapshot: &ArcSwap<CatalogueSnapshot>,
    subscribers: &Mutex<Vec<Sender<()>>>,
) -> Option<Reply<()>> {
    let mut replies: Replies = Vec::new();
    let mut changed = false;
    let mut shutdown = None;
    let mut next = Some(first);
    let mut handled = 0usize;
    while let Some(cmd) = next.take() {
        if let Cmd::Shutdown(reply) = cmd {
            shutdown = Some(reply);
            break;
        }
        changed |= handle(conn, model, cmd, &mut replies);
        handled = handled.saturating_add(1);
        if handled < BATCH {
            next = rx.try_recv().ok();
        }
    }
    if changed {
        publish(model, snapshot, subscribers);
    }
    for reply in replies {
        reply();
    }
    shutdown
}

/// Handles one command; true when the model changed and a snapshot is due.
fn handle(conn: &mut Connection, model: &mut Model, cmd: Cmd, replies: &mut Replies) -> bool {
    match cmd {
        Cmd::Apply(change, reply) => {
            let result = apply(conn, model, change);
            let changed = result.is_ok();
            answer(replies, reply, result);
            changed
        }
        Cmd::SetState(doc, state, reply) => {
            let result = set_state(conn, model, doc, state);
            let changed = matches!(result, Ok(true));
            answer(replies, reply, result.map(|_| ()));
            changed
        }
        Cmd::LocalOpen(doc, page, at_ms, reply) => {
            let result = local_open(conn, model, doc, page, at_ms);
            let changed = matches!(result, Ok(true));
            answer(replies, reply, result.map(|_| ()));
            changed
        }
        Cmd::InstallAuthor(reply) => {
            answer(replies, reply, install_author(conn));
            false
        }
        Cmd::Shutdown(reply) => {
            answer(replies, reply, Ok(()));
            false
        }
        #[cfg(test)]
        Cmd::Exec(sql, reply) => {
            answer(
                replies,
                reply,
                conn.execute_batch(&sql).map_err(StoreError::from),
            );
            false
        }
        #[cfg(test)]
        Cmd::PragmaI64(name, reply) => {
            answer(
                replies,
                reply,
                conn.pragma_query_value(None, name, |r| r.get::<_, i64>(0))
                    .map_err(StoreError::from),
            );
            false
        }
    }
}

/// Rows reloaded after a commit.
enum Reload {
    All(Vec<Entry>),
    Some(Vec<Entry>),
}

/// One root generation in one transaction (spec §6.2 step 7). The model changes only after the
/// commit succeeded.
fn apply(
    conn: &mut Connection,
    model: &mut Model,
    change: GenerationChange,
) -> Result<(), StoreError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    for up in &change.upserts {
        rows::write_upsert(&tx, up)?;
    }
    for doc in &change.removed {
        tx.prepare_cached("DELETE FROM documents WHERE id = ?1")?
            .execute([doc.0.as_bytes()])?;
    }
    rows::write_root(
        &tx,
        &change.root,
        change.upserts.len(),
        change.removed.len(),
    )?;
    tx.prepare_cached(
        "INSERT INTO sync_state (id, last_full_sync_ms) VALUES (1, ?1) \
         ON CONFLICT (id) DO UPDATE SET last_full_sync_ms = excluded.last_full_sync_ms",
    )?
    .execute(params![change.root.fetched_ms])?;
    let touched = change.upserts.len().saturating_add(change.removed.len());
    let reload = if touched > RELOAD_ALL_ABOVE {
        Reload::All(rows::load_entries(&tx, None)?)
    } else {
        let mut fresh = Vec::with_capacity(change.upserts.len());
        for up in &change.upserts {
            fresh.extend(rows::load_entries(&tx, Some(up.id))?);
        }
        Reload::Some(fresh)
    };
    fail::fail_point!("catalogue::before_commit", |_| Err(StoreError::Io(
        io::Error::new(io::ErrorKind::StorageFull, "injected before commit")
    )));
    tx.commit()?;
    match reload {
        Reload::All(entries) => model.entries = entries,
        Reload::Some(fresh) => model.patch(fresh, &change.removed),
    }
    model.root = Some(change.root);
    model.last_full_sync_ms = Some(change.root.fetched_ms);
    Ok(())
}

/// True when the state changed.
fn set_state(
    conn: &Connection,
    model: &mut Model,
    doc: DocId,
    state: DocState,
) -> Result<bool, StoreError> {
    let Ok(i) = model.position(doc) else {
        return Ok(false);
    };
    if model.entries.get(i).is_some_and(|e| e.row.state == state) {
        return Ok(false);
    }
    let (code, done, total) = rows::state_code(state);
    // Any state but DownloadFailed (code 3) clears the retry; set_doc_state never schedules one.
    conn.prepare_cached(
        "UPDATE documents SET state = ?2, state_done = ?3, state_total = ?4, \
         retry_after_ms = CASE WHEN ?2 = 3 THEN retry_after_ms END, retry_delay_ms = CASE WHEN ?2 = 3 THEN retry_delay_ms END \
         WHERE id = ?1",
    )?
    .execute(params![doc.0.as_bytes(), code, done, total])?;
    if let Some(e) = model.entries.get_mut(i) {
        e.row.state = state;
        if state != DocState::DownloadFailed {
            e.row.retry = None;
        }
    }
    Ok(true)
}

/// True when the newest local open changed.
fn local_open(
    conn: &Connection,
    model: &mut Model,
    doc: DocId,
    page: u32,
    at_ms: i64,
) -> Result<bool, StoreError> {
    let Ok(i) = model.position(doc) else {
        return Ok(false);
    };
    conn.prepare_cached(
        "INSERT INTO local_open (doc_id, page, opened_ms) VALUES (?1, ?2, ?3) \
         ON CONFLICT (doc_id) DO UPDATE SET page = excluded.page, opened_ms = excluded.opened_ms \
         WHERE excluded.opened_ms >= local_open.opened_ms",
    )?
    .execute(params![doc.0.as_bytes(), page, at_ms])?;
    let Some(e) = model.entries.get_mut(i) else {
        return Ok(false);
    };
    let newest = e.local_opened_ms.max(Some(at_ms));
    let changed = newest != e.local_opened_ms;
    e.local_opened_ms = newest;
    Ok(changed)
}

fn install_author(conn: &mut Connection) -> Result<Uuid, StoreError> {
    let tx = conn.transaction()?;
    let stored: Option<Vec<u8>> = tx
        .query_row("SELECT author FROM install WHERE id = 1", [], |r| r.get(0))
        .optional()?;
    if let Some(bytes) = stored {
        return Uuid::from_slice(&bytes)
            .map_err(|_| StoreError::Corrupt("install author is not 16 bytes"));
    }
    let (install, author) = rows::new_author();
    tx.execute(
        "INSERT INTO install (id, install_id, author, created_ms) VALUES (1, ?1, ?2, ?3)",
        params![install.as_bytes(), author.as_bytes(), rows::now_ms()],
    )?;
    tx.commit()?;
    Ok(author)
}

/// Stores a new snapshot and ticks every subscriber (a full channel already holds a tick).
fn publish(
    model: &Model,
    snapshot: &ArcSwap<CatalogueSnapshot>,
    subscribers: &Mutex<Vec<Sender<()>>>,
) {
    snapshot.store(Arc::new(model.snapshot()));
    if let Ok(mut subs) = subscribers.lock() {
        subs.retain(|tx| !matches!(tx.try_send(()), Err(TrySendError::Disconnected(()))));
    }
}
