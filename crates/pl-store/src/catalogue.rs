// SPDX-License-Identifier: AGPL-3.0-or-later
//! The SQLite catalogue (spec §5.3, §5.5, §5.6, §6.2 step 7): documents, files, pages, tags, the
//! root and its history, and local-only state. One writer thread applies every change, 2-4
//! reader connections answer queries, and each change publishes an immutable snapshot through
//! `arc-swap`. Every method but `snapshot` and `subscribe` blocks: call it off the GUI thread.

mod rows;
mod writer;

use std::ffi::OsString;
use std::fmt;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use arc_swap::ArcSwap;
use crossbeam_channel::{Receiver, Sender};
use pl_format::ids::{DocId, DocName, Hash, PageId};
use pl_format::json::{Content, DocKind, FileType, Metadata, PageEntry, Parent, Tag};
use rusqlite::Connection;

use crate::blobs::BlobCache;
use crate::error::StoreError;
use crate::fsutil::private_dir;
use crate::paths::AccountPaths;

/// Schema version this build writes (`PRAGMA user_version`); ACC-09 refuses anything newer.
const SCHEMA_VERSION: u32 = 1;

/// The library at one moment: immutable, shared through `Arc`, replaced as a whole.
#[derive(Default)]
pub struct CatalogueSnapshot {
    /// Generation of the root last applied (0 before the first sync).
    pub generation: i64,
    /// Hash of that root (`None`: empty account or never synced).
    pub root_hash: Option<Hash>,
    /// Every document, folder and template, sorted by id.
    pub docs: Vec<DocRow>,
    /// When the last generation was applied.
    pub last_full_sync_ms: Option<i64>,
}

/// One document as the library shows it (derivation table in Task A12). Every published snapshot
/// clones every row, so its cost grows with the number of documents, their names and tags and
/// their **tagged** pages (`page_tags`), never with the pages themselves: a document of 2,000+
/// pages costs one `page_count`.
#[derive(Clone)]
pub struct DocRow {
    /// Document id.
    pub id: DocId,
    /// Hash of the document's index blob.
    pub index_hash: Hash,
    /// Visible name (UI only; never logged).
    pub name: DocName,
    /// Parent after orphan and cycle resolution.
    pub parent: Parent,
    /// Document, folder or template.
    pub kind: DocKind,
    /// Notebook, PDF, EPUB or unknown.
    pub file_type: FileType,
    /// Favourite.
    pub pinned: bool,
    /// Legacy sync-v1 deleted flag (hidden but kept, spec §6.2 step 7).
    pub deleted: bool,
    /// Live pages.
    pub page_count: u32,
    /// Sum of the sizes in the document index.
    pub size_bytes: u64,
    /// `createdTime`.
    pub created_ms: Option<i64>,
    /// `lastModified`.
    pub modified_ms: Option<i64>,
    /// Newest of the server's `lastOpened` and the local record (LIB-16).
    pub last_opened_ms: Option<i64>,
    /// Document tag names.
    pub tags: Vec<String>,
    /// Page tags, one entry per tagged page and tag (cloned into every snapshot).
    pub page_tags: Vec<(PageId, String)>,
    /// Download and integrity state (badges, LIB-12).
    pub state: DocState,
    /// The tablet's own `new` flag, until the document is opened here (#16; local only, LIB-16).
    pub is_new: bool,
    /// When the mirror fetches this `DownloadFailed` document again (`None`: not automatically; see `DocRetry`).
    pub retry: Option<DocRetry>,
}

/// The mirror's automatic retry of a document that failed to download (B4: 60 s, doubling, at most 1 h; the
/// badge stays `DownloadFailed` until a retry succeeds).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DocRetry {
    /// Not before this time (ms since the epoch).
    pub after_ms: i64,
    /// The delay that set `after_ms`; the next failure doubles it.
    pub delay_ms: i64,
}

/// A document's local state; each maps to a LIB-12 badge (table in Task A12).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocState {
    /// Index, metadata and content are cached; the payload is not.
    MetadataOnly,
    /// Payload files are downloading (transient: reset on open).
    Downloading {
        /// Files fetched.
        done: u32,
        /// Files to fetch.
        total: u32,
    },
    /// Every file is cached.
    Ready,
    /// A blob failed verification twice (§13.1).
    DownloadFailed,
    /// A file failed to parse and was quarantined (§13.1).
    Quarantined,
    /// Written by newer tablet software (§13.1, VIEW-12).
    NewerFormat,
    /// The root references a blob the server does not have (§13.1, S4).
    Incomplete,
    /// Archived on the official cloud.
    Archived,
}

/// One file of a document's index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileRow {
    /// Entry name from the index (`<uuid>.<ext>` or `<uuid>/<uuid>.rm`).
    pub name: String,
    /// Blob hash.
    pub hash: Hash,
    /// Size from the index.
    pub size: u64,
    /// True when the blob is in the local cache (computed by `files_of`; ignored on write).
    pub cached: bool,
}

/// The root pointer as applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RootRow {
    /// Root index hash (`None` for an empty account).
    pub hash: Option<Hash>,
    /// Server generation.
    pub generation: i64,
    /// Index schema (3 or 4).
    pub schema: u8,
    /// When the root was fetched.
    pub fetched_ms: i64,
}

/// Everything one root generation changes, applied in one transaction.
pub struct GenerationChange {
    /// The new root.
    pub root: RootRow,
    /// New or changed documents.
    pub upserts: Vec<DocUpsert>,
    /// Documents whose root line disappeared.
    pub removed: Vec<DocId>,
}

/// One new or changed document.
pub struct DocUpsert {
    /// Document id.
    pub id: DocId,
    /// Its index blob hash.
    pub index_hash: Hash,
    /// Every file of its index.
    pub files: Vec<FileRow>,
    /// What the catalogue keeps of the `.metadata`, or `None` to keep the stored metadata.
    pub metadata: Option<MetadataRows>,
    /// What the catalogue keeps of the `.content`, or `None` to keep the stored pages and tags.
    pub content: Option<ContentRows>,
    /// The state the mirror assigns.
    pub state: DocState,
    /// The retry the mirror schedules with a `DownloadFailed` state (stored only with that state);
    /// `None` clears the stored one (a success).
    pub retry: Option<DocRetry>,
}

/// What the catalogue keeps of a `.metadata` (derivation table in Task A12). The mirror extracts it right
/// after parsing (on the CPU pool) and drops the parsed `Metadata` at once. No `Debug`: it holds a name.
#[derive(Clone)]
pub struct MetadataRows {
    /// `visibleName`.
    pub name: DocName,
    /// `parent` as stored (resolved when publishing).
    pub parent: Parent,
    /// `type`.
    pub kind: DocKind,
    /// `pinned`.
    pub pinned: bool,
    /// The legacy sync-v1 `deleted` flag.
    pub deleted: bool,
    /// The tablet's own `new` flag (#16).
    pub is_new: bool,
    /// `createdTime`.
    pub created_ms: Option<i64>,
    /// `lastModified`.
    pub modified_ms: Option<i64>,
    /// `lastOpened` on the server.
    pub last_opened_ms: Option<i64>,
    /// `lastOpenedPage` on the server.
    pub last_opened_page: Option<u32>,
}

impl From<&Metadata> for MetadataRows {
    fn from(meta: &Metadata) -> MetadataRows {
        MetadataRows {
            name: meta.visible_name(),
            parent: meta.parent(),
            kind: meta.kind(),
            pinned: meta.pinned(),
            deleted: meta.deleted(),
            is_new: meta.is_new(),
            created_ms: meta.created_ms(),
            modified_ms: meta.last_modified_ms(),
            last_opened_ms: meta.last_opened_ms(),
            last_opened_page: meta.last_opened_page(),
        }
    }
}

/// What the catalogue keeps of a `.content`: the live pages in reading order and the tags. Extracted
/// like [`MetadataRows`] (a parsed `Content` retains about 11× its size, A6 note). No `Debug`: tags are
/// user content.
#[derive(Clone)]
pub struct ContentRows {
    /// `fileType`.
    pub file_type: FileType,
    /// Live pages in reading order (`Content::pages`); `DocRow.page_count` is its length.
    pub pages: Vec<PageEntry>,
    /// Document tags in file order.
    pub tags: Vec<Tag>,
    /// Page tags in file order.
    pub page_tags: Vec<(PageId, Tag)>,
}

impl From<&Content> for ContentRows {
    fn from(content: &Content) -> ContentRows {
        ContentRows {
            file_type: content.file_type(),
            pages: content.pages(),
            tags: content.tags(),
            page_tags: content.page_tags(),
        }
    }
}

struct Inner {
    tx: Sender<writer::Cmd>,
    snapshot: Arc<ArcSwap<CatalogueSnapshot>>,
    subscribers: Arc<Mutex<Vec<Sender<()>>>>,
    readers: Vec<Mutex<Connection>>,
    next_reader: AtomicUsize,
    blobs: BlobCache,
    rebuilt: bool,
    thread: Mutex<Option<JoinHandle<()>>>,
    /// Last, so it is released after every connection has closed; `None` once `wipe` took it.
    open: Option<OpenGuard>,
}

/// The catalogue of one account: cheap to clone, shareable between threads.
#[derive(Clone)]
pub struct StoreHandle {
    inner: Arc<Inner>,
}

/// How often a claim retries a lock file that another claim removed under it.
const LOCK_ATTEMPTS: usize = 8;

/// This process's claim on one catalogue (spec §5.5: one writer per catalogue): an exclusive
/// `flock` on `<catalogue>.lock` beside the catalogue's real file. A `flock` belongs to an open
/// file description, so it conflicts with a second claim in this process as well as in another
/// process, through any path that reaches the same lock file (a symlinked directory or catalogue,
/// a bind mount), and it never touches the `fcntl` locks SQLite keeps on the database. A second
/// `open` would otherwise start a second writer with its own model, and probing the file could
/// drop the first one's SQLite locks (closing any descriptor of a file releases the process's
/// POSIX locks on it). Released when it drops, after the lock file is removed if this claim
/// created it.
struct OpenGuard {
    /// Held, never read: closing it releases the lock.
    _lock: File,
    path: PathBuf,
    created: bool,
}

fn busy() -> StoreError {
    StoreError::Io(io::Error::new(
        io::ErrorKind::ResourceBusy,
        "catalogue already open, in this process or another: clone the StoreHandle",
    ))
}

/// Where the catalogue really is (symlinks, `.` and `..` resolved), so every path to it names one
/// lock file. A catalogue that does not exist yet resolves through its directory.
fn real_path(catalogue: &Path) -> Result<PathBuf, StoreError> {
    match fs::canonicalize(catalogue) {
        Ok(real) => Ok(real),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            match (catalogue.parent(), catalogue.file_name()) {
                (Some(dir), Some(name)) if !dir.as_os_str().is_empty() => {
                    Ok(fs::canonicalize(dir)?.join(name))
                }
                _ => Ok(catalogue.to_path_buf()),
            }
        }
        Err(e) => Err(e.into()),
    }
}

/// True while `path` still names the file `file` has open.
fn names(path: &Path, file: &File) -> Result<bool, StoreError> {
    let held = file.metadata()?;
    match fs::metadata(path) {
        Ok(named) => Ok(named.dev() == held.dev() && named.ino() == held.ino()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

impl OpenGuard {
    /// Claims `catalogue` (its directory must exist), or `Io(ResourceBusy)` while another claim
    /// holds it.
    fn claim(catalogue: &Path) -> Result<OpenGuard, StoreError> {
        let path = suffixed(&real_path(catalogue)?, ".lock");
        for _ in 0..LOCK_ATTEMPTS {
            let new = OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&path);
            let (lock, created) = match new {
                Ok(file) => (file, true),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    match OpenOptions::new().read(true).write(true).open(&path) {
                        Ok(file) => (file, false),
                        Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                        Err(e) => return Err(e.into()),
                    }
                }
                Err(e) => return Err(e.into()),
            };
            match lock.try_lock() {
                Ok(()) => {}
                Err(TryLockError::WouldBlock) => return Err(busy()),
                Err(TryLockError::Error(e)) => return Err(e.into()),
            }
            // The lock counts only while its name still leads to it: a claim that was ending may
            // have removed the file after this one opened it.
            if names(&path, &lock)? {
                return Ok(OpenGuard {
                    _lock: lock,
                    path,
                    created,
                });
            }
        }
        Err(busy())
    }
}

impl Drop for OpenGuard {
    fn drop(&mut self) {
        if self.created {
            let _ = fs::remove_file(&self.path);
        }
        // `_lock` closes after this, which releases the lock once its name is gone.
    }
}

/// `path` with `suffix` appended to its file name (`catalogue.sqlite` + `-wal`).
fn suffixed(path: &Path, suffix: &str) -> PathBuf {
    let mut name = OsString::from(path.as_os_str());
    name.push(suffix);
    PathBuf::from(name)
}

fn reader_count() -> usize {
    std::thread::available_parallelism()
        .map_or(2, |n| n.get() / 2)
        .clamp(2, 4)
}

fn stopped() -> StoreError {
    StoreError::Io(io::Error::new(
        io::ErrorKind::BrokenPipe,
        "catalogue writer stopped",
    ))
}

fn remove_file_if_present(path: &Path) -> Result<(), StoreError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}

fn remove_tree_if_present(path: &Path) -> Result<(), StoreError> {
    match fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// Deletes an account's catalogue (with its journal files and the copies moved aside), blob cache and thumbnails,
/// under `claim`: the lock file goes last, while it is still held, so no `open` can start meanwhile.
fn delete_account(paths: &AccountPaths, claim: Option<OpenGuard>) -> Result<(), StoreError> {
    for suffix in [
        "",
        "-wal",
        "-shm",
        "-journal",
        ".corrupt",
        ".corrupt-wal",
        ".corrupt-shm",
    ] {
        remove_file_if_present(&suffixed(&paths.catalogue, suffix))?;
    }
    remove_tree_if_present(&paths.blobs)?;
    remove_tree_if_present(&paths.thumbs)?;
    if let Some(cache_account) = paths.blobs.parent() {
        remove_dir_if_empty(cache_account)?;
    }
    if let Some(claim) = &claim {
        remove_file_if_present(&claim.path)?;
    }
    remove_dir_if_empty(&paths.data_dir)?;
    drop(claim);
    Ok(())
}

fn remove_dir_if_empty(path: &Path) -> Result<(), StoreError> {
    match fs::remove_dir(path) {
        Ok(()) => Ok(()),
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::DirectoryNotEmpty
            ) =>
        {
            Ok(())
        }
        Err(e) => Err(e.into()),
    }
}

impl StoreHandle {
    /// Opens (creating if needed) the catalogue of one account. See Task A12 for every rule. A
    /// catalogue already open, in this process or another, is `Io(ResourceBusy)`: share the
    /// handle by cloning it.
    pub fn open(paths: &AccountPaths) -> Result<StoreHandle, StoreError> {
        private_dir(&paths.data_dir)?;
        let open = OpenGuard::claim(&paths.catalogue)?;
        let (conn, model, rebuilt) = writer::open_writer(&paths.catalogue)?;
        // After ACC-09's refusal: a newer Paperline's cache is neither created nor cleaned.
        let blobs = BlobCache::open(&paths.blobs)?;
        let snapshot = Arc::new(ArcSwap::from_pointee(model.snapshot()));
        let readers = (0..reader_count())
            .map(|_| rows::open_reader(&paths.catalogue).map(Mutex::new))
            .collect::<Result<Vec<_>, _>>()?;
        let subscribers = Arc::new(Mutex::new(Vec::new()));
        let (tx, rx) = crossbeam_channel::bounded(writer::QUEUE);
        let thread = writer::spawn(
            conn,
            model,
            rx,
            Arc::clone(&snapshot),
            Arc::clone(&subscribers),
        )?;
        Ok(StoreHandle {
            inner: Arc::new(Inner {
                tx,
                snapshot,
                subscribers,
                readers,
                next_reader: AtomicUsize::new(0),
                blobs,
                rebuilt,
                thread: Mutex::new(Some(thread)),
                open: Some(open),
            }),
        })
    }

    /// The current snapshot: an `arc-swap` load, O(1), never blocks.
    pub fn snapshot(&self) -> Arc<CatalogueSnapshot> {
        self.inner.snapshot.load_full()
    }

    /// Applies one root generation in one transaction and publishes the new snapshot before it
    /// returns. On error nothing changed.
    pub fn apply_generation(&self, change: GenerationChange) -> Result<(), StoreError> {
        self.call(|reply| writer::Cmd::Apply(change, reply))
    }

    /// Sets one document's state; unknown documents and unchanged states are no-ops.
    pub fn set_doc_state(&self, doc: DocId, state: DocState) -> Result<(), StoreError> {
        self.call(|reply| writer::Cmd::SetState(doc, state, reply))
    }

    /// Records that the document was opened here (LIB-16: local only, never sent).
    pub fn record_local_open(&self, doc: DocId, page: u32, at_ms: i64) -> Result<(), StoreError> {
        self.call(|reply| writer::Cmd::LocalOpen(doc, page, at_ms, reply))
    }

    /// The document's files in name order, `cached` read from the blob cache now.
    pub fn files_of(&self, doc: DocId) -> Result<Vec<FileRow>, StoreError> {
        let mut files = self.read(|conn| rows::files_of(conn, doc))?;
        for file in &mut files {
            file.cached = self.inner.blobs.contains(&file.hash);
        }
        Ok(files)
    }

    /// The root last applied.
    pub fn root(&self) -> Result<Option<RootRow>, StoreError> {
        self.read(rows::root)
    }

    /// This installation's author UUID (spec §7.2 W5), created on the first call.
    pub fn install_author(&self) -> Result<uuid::Uuid, StoreError> {
        self.call(writer::Cmd::InstallAuthor)
    }

    /// A tick per published snapshot (bounded 1: latest wins).
    pub fn subscribe(&self) -> Receiver<()> {
        let (tx, rx) = crossbeam_channel::bounded(1);
        if let Ok(mut subs) = self.inner.subscribers.lock() {
            subs.push(tx);
        }
        rx
    }

    /// Deletes this account's catalogue, blob cache and thumbnails (ACC-05). Refused while another
    /// clone of this handle exists. The catalogue stays claimed (its lock file is removed last,
    /// while held) until the files are gone, so no `open` of it can start meanwhile.
    pub fn wipe(self, paths: &AccountPaths) -> Result<(), StoreError> {
        let mut inner = Arc::try_unwrap(self.inner).map_err(|_| {
            StoreError::Io(io::Error::new(
                io::ErrorKind::ResourceBusy,
                "catalogue still open elsewhere",
            ))
        })?;
        let claim = inner.open.take();
        drop(inner);
        delete_account(paths, claim)
    }

    /// True when `open` found the catalogue corrupt and recreated it (spec §13.1).
    pub fn was_rebuilt(&self) -> bool {
        self.inner.rebuilt
    }

    fn call<T>(&self, make: impl FnOnce(writer::Reply<T>) -> writer::Cmd) -> Result<T, StoreError> {
        let (reply, answer) = crossbeam_channel::bounded(1);
        self.inner.tx.send(make(reply)).map_err(|_| stopped())?;
        answer.recv().map_err(|_| stopped())?
    }

    fn read<T>(
        &self,
        f: impl FnOnce(&Connection) -> Result<T, StoreError>,
    ) -> Result<T, StoreError> {
        let readers = &self.inner.readers;
        let n = readers.len();
        let start = self.inner.next_reader.fetch_add(1, Ordering::Relaxed);
        for k in 0..n {
            let Some(slot) = start
                .wrapping_add(k)
                .checked_rem(n)
                .and_then(|i| readers.get(i))
            else {
                continue;
            };
            if let Ok(conn) = slot.try_lock() {
                return f(&conn);
            }
        }
        let slot = start
            .checked_rem(n)
            .and_then(|i| readers.get(i))
            .ok_or(StoreError::Corrupt("no reader connection"))?;
        let conn = slot
            .lock()
            .map_err(|_| StoreError::Corrupt("reader connection poisoned"))?;
        f(&conn)
    }
}

/// The claim [`StoreHandle::open`] takes on a catalogue, taken without opening it (B6 fix round 2): unpair with
/// "delete" (ACC-05) removes an account whatever its catalogue holds, a newer Paperline's catalogue (which `open`
/// refuses, ACC-09) among them. Released when dropped.
pub struct CatalogueClaim {
    guard: OpenGuard,
}

impl CatalogueClaim {
    /// Claims the catalogue of `paths` as `open` does (creating its directory, 0700): `Io(ResourceBusy)` while a
    /// handle holds it, in this process or another. Reads nothing in it: no schema check, no migration, no repair.
    pub fn take(paths: &AccountPaths) -> Result<CatalogueClaim, StoreError> {
        private_dir(&paths.data_dir)?;
        let guard = OpenGuard::claim(&paths.catalogue)?;
        Ok(CatalogueClaim { guard })
    }

    /// Deletes the account's catalogue, blob cache and thumbnails as [`StoreHandle::wipe`] does, whatever the
    /// catalogue holds (any schema, a corrupt file); the claim is released last, after the files are gone.
    pub fn wipe(self, paths: &AccountPaths) -> Result<(), StoreError> {
        delete_account(paths, Some(self.guard))
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        let (reply, done) = crossbeam_channel::bounded(1);
        if self.tx.send(writer::Cmd::Shutdown(reply)).is_ok() {
            let _ = done.recv();
        }
        if let Ok(mut thread) = self.thread.lock()
            && let Some(handle) = thread.take()
        {
            let _ = handle.join();
        }
    }
}

impl fmt::Debug for StoreHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoreHandle")
            .field("rebuilt", &self.inner.rebuilt)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
impl StoreHandle {
    fn exec(&self, sql: &str) -> Result<(), StoreError> {
        self.call(|reply| writer::Cmd::Exec(sql.to_owned(), reply))
    }

    fn pragma(&self, name: &'static str) -> Result<i64, StoreError> {
        self.call(|reply| writer::Cmd::PragmaI64(name, reply))
    }
}

#[cfg(test)]
mod tests;
