// SPDX-License-Identifier: AGPL-3.0-or-later
//! Content-addressed blob cache (spec §5.6), in two namespaces that never mix: file blobs at
//! `blobs/ab/cdef…`, named by the SHA-256 of their bytes, and index blobs at
//! `blobs/index/ab/cdef…`, named by their SHA-256 or, for a schema-3 index, by the hash of their
//! child hashes (R2 §3.4). The two kinds of name collide: an empty index and a 0-byte file are
//! both `e3b0c442…`, and a one-entry index is named like the 32-byte file that holds its child
//! hash. So a file is served only from the file namespace and an index only from the index
//! namespace. Blobs are written to a temp file, fsynced, and given their name with a hard link,
//! which never replaces an existing name; reads go through `mmap`. Directories are 0700 and files
//! 0600. Every function blocks on file I/O: call it off the GUI thread (spec §5.5).

use std::fmt;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, BufWriter, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use bytes::Bytes;
use pl_format::ids::{FormatError, Hash};
use pl_format::index::Index;
use sha2::{Digest, Sha256};

use crate::error::StoreError;
use crate::fsutil::{private_dir, sync_dir};

/// Largest file blob the cache stores (index Global Constraints: blob ≤ 2 GiB).
const MAX_BLOB_BYTES: u64 = 2 << 30;
/// Largest index blob the cache stores (index Global Constraints: index ≤ 64 MiB).
const MAX_INDEX_BYTES: u64 = 64 << 20;
/// Largest structural report kept next to a quarantined blob.
const MAX_REPORT_BYTES: usize = 64 * 1024;
/// Most bytes the quarantine directory keeps (blobs and reports), so a hostile server cannot fill the disk with
/// quarantined copies (spec §13.1; plan-edit round 2).
const MAX_QUARANTINE_BYTES: u64 = 256 << 20;
/// Most quarantined blobs it keeps.
const MAX_QUARANTINE_ENTRIES: usize = 1000;
/// Temp files live inside the cache root, so a hard link never crosses a filesystem.
const TMP_DIR: &str = "tmp";
/// The index namespace, inside the cache root. Its name is not two characters long, so the walk
/// of the file namespace never takes it for a prefix directory (nor `tmp`).
const INDEX_DIR: &str = "index";
/// A temp file older than this was left by a crashed process.
const STALE_TMP: Duration = Duration::from_secs(600);
/// Write buffer of a streamed blob.
const STREAM_BUFFER: usize = 256 * 1024;
/// Buffer for copying and comparing files.
const CHUNK: usize = 64 * 1024;
/// Why an install was refused.
const DIFFERENT: &str = "a different blob is already cached under this name";
/// Why a writer refuses more work: a write failed, so the file holds an unknown prefix.
const WRITER_DONE: &str = "a blob writer is unusable after a failed write";
/// Names [`temp_in`] tries before giving up (a name can be taken by another process that had the
/// same pid, in another PID namespace such as a Flatpak sandbox or a container).
const TEMP_ATTEMPTS: u64 = 8;

/// Makes temp names unique inside one process.
static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// The two namespaces of the cache.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    /// Named by the SHA-256 of the bytes.
    File,
    /// A sync index, named by its SHA-256 or by its hash of hashes.
    Index,
}

impl Kind {
    /// Size limit of one blob of this kind.
    fn limit(self) -> u64 {
        match self {
            Kind::File => MAX_BLOB_BYTES,
            Kind::Index => MAX_INDEX_BYTES,
        }
    }

    /// File-name stem of a quarantined blob of this kind: `<hex>` for a file and `<hex>.index`
    /// for an index, so both blobs of a colliding name keep their own copy.
    fn quarantine_stem(self, hash: &Hash) -> String {
        match self {
            Kind::File => hash.to_hex(),
            Kind::Index => format!("{}.index", hash.to_hex()),
        }
    }
}

/// The blob cache of one account, rooted at `AccountPaths::blobs`.
#[derive(Debug)]
pub struct BlobCache {
    root: PathBuf,
}

/// A file blob being written in chunks (a streamed payload). [`BlobWriter::commit`] checks the
/// SHA-256 against the name. Dropping a writer removes its temp file.
pub struct BlobWriter {
    tmp: PathBuf,
    dest: PathBuf,
    expected: Hash,
    out: Option<BufWriter<File>>,
    hasher: Sha256,
    written: u64,
    limit: u64,
}

/// An index blob checked with `Index::parse_verified` (it parses, and its name is its SHA-256 or its hash of
/// hashes): the bytes and their parse, so [`BlobCache::install_index`] stores it without parsing it again. Only
/// [`CheckedIndex::check`] builds one, so the bytes installed are always the bytes that were checked. No `Debug`:
/// the index carries file names.
pub struct CheckedIndex {
    name: Hash,
    bytes: Bytes,
    index: Index,
}

impl CheckedIndex {
    /// Checks `bytes` as the index blob `name`, by the rule of [`BlobCache::put_index`]: over 64 MiB is `TooLarge`,
    /// before any parsing; bytes that do not parse, or that `name` does not name, are `HashMismatch`.
    pub fn check(name: &Hash, bytes: Bytes) -> Result<CheckedIndex, StoreError> {
        if !u64::try_from(bytes.len()).is_ok_and(|n| n <= MAX_INDEX_BYTES) {
            return Err(StoreError::Format(FormatError::TooLarge));
        }
        let index = Index::parse_verified(&bytes, name).map_err(|_| StoreError::HashMismatch)?;
        Ok(CheckedIndex {
            name: *name,
            bytes,
            index,
        })
    }

    /// The parsed index; the bytes are dropped.
    pub fn into_index(self) -> Index {
        self.index
    }
}

// B2 commits a writer on a blocking task (CR-B9: `BlobWriter: Send`); fail the build if a field
// ever makes it `!Send`.
const _: () = {
    const fn assert_send<T: Send>() {}
    assert_send::<BlobWriter>();
};

/// One cached blob, as the eviction walk sees it.
struct Entry {
    hash: Hash,
    kind: Kind,
    size: u64,
    used: SystemTime,
    path: PathBuf,
}

/// Removes a file; a file that is already gone is not an error.
fn remove_if_present(path: &Path) -> Result<(), StoreError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// Keeps `dir` within `max_bytes` and `max_entries` quarantined blobs by removing the oldest entries (a
/// `<stem>.blob` with its `<stem>.report.txt`, aged by the blob's modification time, which the copy into the
/// quarantine sets, then by name) until both hold; never `keep`, the entry just written, so one entry larger than
/// `max_bytes` stays, alone. Only names of the quarantine's own shape are counted or removed, so this can never
/// touch a live cache blob (those live in the cache's own directories, never in the quarantine directory) or a
/// file someone else put there. An entry removed meanwhile by another process is skipped.
fn prune_quarantine(
    dir: &Path,
    keep: &str,
    max_bytes: u64,
    max_entries: usize,
) -> Result<(), StoreError> {
    struct Quarantined {
        stem: String,
        modified: SystemTime,
        bytes: u64,
    }
    let mut entries = Vec::new();
    for item in fs::read_dir(dir)? {
        let item = item?;
        let name = item.file_name();
        let Some(stem) = name
            .to_str()
            .and_then(|n| n.strip_suffix(".blob"))
            .filter(|s| is_quarantine_stem(s))
        else {
            continue;
        };
        let meta = match item.metadata() {
            Ok(meta) => meta,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        };
        if !meta.is_file() {
            continue;
        }
        let report = fs::metadata(dir.join(format!("{stem}.report.txt"))).map_or(0, |m| m.len());
        entries.push(Quarantined {
            stem: stem.to_owned(),
            modified: meta.modified()?,
            bytes: meta.len().saturating_add(report),
        });
    }
    let mut total = entries
        .iter()
        .fold(0u64, |sum, e| sum.saturating_add(e.bytes));
    let mut count = entries.len();
    entries.sort_by(|a, b| {
        a.modified
            .cmp(&b.modified)
            .then_with(|| a.stem.cmp(&b.stem))
    });
    for entry in entries {
        if total <= max_bytes && count <= max_entries {
            break;
        }
        if entry.stem == keep {
            continue;
        }
        remove_if_present(&dir.join(format!("{}.blob", entry.stem)))?;
        remove_if_present(&dir.join(format!("{}.report.txt", entry.stem)))?;
        total = total.saturating_sub(entry.bytes);
        count = count.saturating_sub(1);
    }
    sync_dir(dir)
}

/// `<64 hex>` or `<64 hex>.index`: the stems `Kind::quarantine_stem` writes (lowercase, as `Hash::to_hex`).
fn is_quarantine_stem(stem: &str) -> bool {
    let hex = stem.strip_suffix(".index").unwrap_or(stem);
    hex.len() == 64
        && hex
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Every write goes through here. The failpoint `blobs::write` stands in for `ENOSPC` in tests.
fn write_chunk(out: &mut impl Write, chunk: &[u8]) -> Result<(), StoreError> {
    fail::fail_point!("blobs::write", |_| Err(StoreError::Io(io::Error::new(
        io::ErrorKind::StorageFull,
        "injected ENOSPC"
    ))));
    out.write_all(chunk)?;
    Ok(())
}

/// fsyncs the parent of a prefix directory that was just created, so the new directory entry
/// survives a crash. The failpoint `blobs::sync_parent` shows a test exactly when this runs.
fn sync_parent(dir: &Path) -> Result<(), StoreError> {
    fail::fail_point!("blobs::sync_parent", |_| Err(StoreError::Io(
        io::Error::other("injected fsync failure")
    )));
    sync_dir(dir)
}

/// A new 0600 temp file `<stem>.<pid>.<seq>.part` in `dir`.
fn temp_in(dir: &Path, stem: &str) -> Result<(PathBuf, File), StoreError> {
    temp_in_with(dir, stem, &TMP_SEQ)
}

/// [`temp_in`] with its sequence counter passed in, so a test can predict the names. A name that
/// is taken (`create_new` never reuses one) moves on to the next sequence number, up to
/// [`TEMP_ATTEMPTS`] names.
fn temp_in_with(dir: &Path, stem: &str, seq: &AtomicU64) -> Result<(PathBuf, File), StoreError> {
    let pid = std::process::id();
    let mut attempt = 1;
    loop {
        let n = seq.fetch_add(1, Ordering::Relaxed);
        let path = dir.join(format!("{stem}.{pid}.{n}.part"));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
        {
            Ok(file) => return Ok((path, file)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists && attempt < TEMP_ATTEMPTS => {
                attempt += 1;
            }
            Err(e) => return Err(e.into()),
        }
    }
}

/// What a cached name holds, compared with the bytes about to be installed under it.
enum Existing {
    /// The same bytes.
    Same,
    /// Other bytes, or not a regular file.
    Different,
    /// Nothing any more: evicted after it was seen.
    Gone,
}

/// Compares the file at `path` with the `len` bytes that `other` yields. Reads in fixed chunks:
/// neither length sizes an allocation. The failpoint `blobs::compare` lets a test evict `path`
/// just before it is opened.
fn compare_existing(path: &Path, len: u64, other: impl Read) -> Result<Existing, StoreError> {
    fail::fail_point!("blobs::compare");
    let file = match File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Existing::Gone),
        Err(e) => return Err(e.into()),
    };
    Ok(if same_content(file, len, other)? {
        Existing::Same
    } else {
        Existing::Different
    })
}

/// True when the regular file `file` holds exactly the `len` bytes that `other` yields.
fn same_content(mut file: File, len: u64, mut other: impl Read) -> Result<bool, StoreError> {
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() != len {
        return Ok(false);
    }
    let mut ours = vec![0u8; CHUNK];
    let mut theirs = vec![0u8; CHUNK];
    let mut left = len;
    while left > 0 {
        let n = usize::try_from(left).map_or(CHUNK, |left| left.min(CHUNK));
        let (Some(a), Some(b)) = (ours.get_mut(..n), theirs.get_mut(..n)) else {
            return Ok(false);
        };
        file.read_exact(a)?;
        other.read_exact(b)?;
        if a != b {
            return Ok(false);
        }
        left = left.saturating_sub(n as u64);
    }
    Ok(true)
}

/// Gives the synced temp file `tmp` the name `dest` with a hard link, which never replaces an
/// existing name, then fsyncs the prefix directory, and its parent first when the prefix is new.
/// A `dest` that already holds the same bytes is success; other bytes are `Corrupt`, and the
/// cached file stays as it is. A `dest` evicted between the link and the compare is linked once
/// more. The caller removes `tmp`.
fn install(tmp: &Path, dest: &Path) -> Result<(), StoreError> {
    let prefix = dest
        .parent()
        .ok_or(StoreError::Corrupt("blob path has no parent"))?;
    match DirBuilder::new().mode(0o700).create(prefix) {
        Ok(()) => {
            let parent = prefix
                .parent()
                .ok_or(StoreError::Corrupt("blob path has no parent"))?;
            if let Err(error) = sync_parent(parent) {
                // Taken away again, so the next install creates it and syncs the parent once more.
                let _ = fs::remove_dir(prefix);
                return Err(error);
            }
        }
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e.into()),
    }
    for _ in 0..2 {
        match fs::hard_link(tmp, dest) {
            Ok(()) => return sync_dir(prefix),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                let len = fs::metadata(tmp)?.len();
                match compare_existing(dest, len, File::open(tmp)?)? {
                    Existing::Same => return Ok(()),
                    Existing::Different => return Err(StoreError::Corrupt(DIFFERENT)),
                    Existing::Gone => {}
                }
            }
            Err(e) => return Err(e.into()),
        }
    }
    Err(StoreError::Io(io::Error::other(
        "a cached blob was evicted twice while its name was installed",
    )))
}

/// [`private_dir`], then fsyncs the parent of every directory it created, top down, so the new
/// entries survive a crash (as [`install`] does for a prefix directory). When a parent sync
/// fails, the directories it created are removed again, so the next call syncs once more.
fn durable_private_dir(dir: &Path) -> Result<(), StoreError> {
    let mut created = Vec::new();
    let mut next = Some(dir);
    while let Some(d) = next.filter(|d| !d.as_os_str().is_empty()) {
        match fs::symlink_metadata(d) {
            Ok(_) => break,
            Err(e) if e.kind() == io::ErrorKind::NotFound => created.push(d),
            Err(e) => return Err(e.into()),
        }
        next = d.parent();
    }
    private_dir(dir)?;
    for d in created.iter().rev() {
        let parent = d
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        if let Err(error) = sync_parent(parent) {
            for d in &created {
                let _ = fs::remove_dir(d);
            }
            return Err(error);
        }
    }
    Ok(())
}

/// Total size of the regular files directly in `dir` (0 when it does not exist).
fn files_bytes(dir: &Path) -> Result<u64, StoreError> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e.into()),
    };
    let mut total = 0u64;
    for entry in entries {
        match entry?.metadata() {
            Ok(meta) if meta.is_file() => total = total.saturating_add(meta.len()),
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(total)
}

/// Gives the synced file `tmp` the name `dest` unless `dest` exists: the first quarantined copy
/// and report of a blob are kept (spec §13.1, never overwrite).
fn link_new(tmp: &Path, dest: &Path) -> Result<(), StoreError> {
    match fs::hard_link(tmp, dest) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// Copies `src` into `out` through [`write_chunk`].
fn copy_chunks(src: &mut File, out: &mut File) -> Result<(), StoreError> {
    let mut buf = vec![0u8; CHUNK];
    loop {
        let n = match src.read(&mut buf) {
            Ok(0) => return Ok(()),
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.into()),
        };
        write_chunk(
            out,
            buf.get(..n)
                .ok_or(StoreError::Corrupt("read past its buffer"))?,
        )?;
    }
}

/// `report` cut to at most 64 KiB on a UTF-8 character boundary.
fn capped(report: &str) -> &str {
    let mut cut = report.len().min(MAX_REPORT_BYTES);
    while !report.is_char_boundary(cut) {
        cut = cut.saturating_sub(1);
    }
    report.get(..cut).unwrap_or("")
}

/// Removes `*.part` files in `dir` whose mtime is older than `age`.
fn remove_stale_temps(dir: &Path, age: Duration) -> Result<(), StoreError> {
    let now = SystemTime::now();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.extension().is_none_or(|ext| ext != "part") {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        let stale = meta
            .modified()
            .ok()
            .and_then(|m| now.duration_since(m).ok())
            .is_some_and(|d| d > age);
        if stale {
            remove_if_present(&path)?;
        }
    }
    Ok(())
}

impl BlobCache {
    /// Opens the cache rooted at `dir`, creating it (and missing parents), `tmp/` and `index/`
    /// (0700) if needed, each made durable in its parent, and removes temp files that a crashed
    /// process left behind.
    pub fn open(dir: &Path) -> Result<BlobCache, StoreError> {
        durable_private_dir(dir)?;
        let tmp = dir.join(TMP_DIR);
        durable_private_dir(&tmp)?;
        durable_private_dir(&dir.join(INDEX_DIR))?;
        remove_stale_temps(&tmp, STALE_TMP)?;
        Ok(BlobCache {
            root: dir.to_path_buf(),
        })
    }

    /// Where the file blob named `hash` lives: `<root>/<first two hex characters>/<other 62>`.
    pub fn path_of(&self, hash: &Hash) -> PathBuf {
        self.path_in(Kind::File, hash)
    }

    /// True when the file blob is cached (a stat; index blobs never count).
    pub fn contains(&self, hash: &Hash) -> bool {
        self.path_of(hash).is_file()
    }

    /// The cached file blob mapped read-only, or `None` when it is not cached. A cached file
    /// over 2 GiB is `TooLarge` and is not mapped.
    pub fn get(&self, hash: &Hash) -> Result<Option<memmap2::Mmap>, StoreError> {
        self.map_in(Kind::File, hash)
    }

    /// The cached index blob mapped read-only, or `None` when it is not cached. Never a file
    /// blob, whatever its name. A cached index over 64 MiB is `TooLarge` and is not mapped.
    pub fn get_index(&self, name: &Hash) -> Result<Option<memmap2::Mmap>, StoreError> {
        self.map_in(Kind::Index, name)
    }

    /// Stores the file blob `bytes` after checking that their SHA-256 is `hash`; anything else is
    /// `HashMismatch` (a hash-of-hashes index name in particular, which belongs in
    /// [`BlobCache::put_index`]). A cached blob of that name with the same bytes is kept as it
    /// is; other bytes (a cached copy damaged on disk) are `Corrupt`. Over 2 GiB: `TooLarge`.
    pub fn put_verified(&self, hash: &Hash, bytes: &[u8]) -> Result<(), StoreError> {
        self.put_with_limit(hash, bytes, MAX_BLOB_BYTES)
    }

    fn put_with_limit(&self, hash: &Hash, bytes: &[u8], limit: u64) -> Result<(), StoreError> {
        if !u64::try_from(bytes.len()).is_ok_and(|n| n <= limit) {
            return Err(StoreError::Format(FormatError::TooLarge));
        }
        if Hash::of(bytes) != *hash {
            return Err(StoreError::HashMismatch);
        }
        self.put_in(Kind::File, hash, bytes, limit)
    }

    /// Stores an index blob after checking it with `Index::parse_verified`: it must parse, and
    /// `name` must be its SHA-256 or its hash of hashes. Anything else is `HashMismatch`. A
    /// cached index of that name with the same bytes is kept as it is; other bytes (a second text
    /// with the same child hashes) are `Corrupt`. Over 64 MiB: `TooLarge`, before any parsing.
    pub fn put_index(&self, name: &Hash, bytes: &[u8]) -> Result<(), StoreError> {
        if !u64::try_from(bytes.len()).is_ok_and(|n| n <= MAX_INDEX_BYTES) {
            return Err(StoreError::Format(FormatError::TooLarge));
        }
        if Index::parse_verified(bytes, name).is_err() {
            return Err(StoreError::HashMismatch);
        }
        self.put_in(Kind::Index, name, bytes, MAX_INDEX_BYTES)
    }

    /// Stores an index blob that [`CheckedIndex::check`] accepted, as [`BlobCache::put_index`] does but without
    /// parsing it again: the caller parses under whatever bounds its parses, releases that bound, then pays for the
    /// write and fsync here. The same `Corrupt` rule applies (another text already cached under this name).
    pub fn install_index(&self, checked: &CheckedIndex) -> Result<(), StoreError> {
        self.put_in(Kind::Index, &checked.name, &checked.bytes, MAX_INDEX_BYTES)
    }

    /// Starts a streamed write of the file blob named `hash`.
    pub fn put_stream(&self, hash: &Hash) -> Result<BlobWriter, StoreError> {
        let (tmp, file) = temp_in(&self.root.join(TMP_DIR), &hash.to_hex())?;
        Ok(BlobWriter {
            tmp,
            dest: self.path_of(hash),
            expected: *hash,
            out: Some(BufWriter::with_capacity(STREAM_BUFFER, file)),
            hasher: Sha256::new(),
            written: 0,
            limit: MAX_BLOB_BYTES,
        })
    }

    /// Moves a cached file blob and a structural report into `quarantine_dir` as
    /// `<hex>.blob` and `<hex>.report.txt` (spec §13.1: quarantine, never overwrite; CR-B9: the
    /// blob leaves the cache, so it is fetched again instead of served). An existing copy or
    /// report is kept: the first ones win. A blob that is not cached is `Io(NotFound)`. The
    /// quarantine directory keeps at most 256 MiB and 1,000 entries: older entries are removed
    /// first, never the one just written.
    pub fn quarantine(
        &self,
        hash: &Hash,
        report: &str,
        quarantine_dir: &Path,
    ) -> Result<(), StoreError> {
        self.quarantine_in(Kind::File, hash, report, quarantine_dir)
    }

    /// [`BlobCache::quarantine`] for an index blob, as `<hex>.index.blob` and
    /// `<hex>.index.report.txt`.
    pub fn quarantine_index(
        &self,
        name: &Hash,
        report: &str,
        quarantine_dir: &Path,
    ) -> Result<(), StoreError> {
        self.quarantine_in(Kind::Index, name, report, quarantine_dir)
    }

    /// Removes least-recently-used blobs of either namespace for which `keep` is false until the
    /// cache holds at most `max_bytes`; returns the bytes freed (0 when the cache already fits).
    /// `keep` protects a name in both namespaces. Temp files count towards the total but are
    /// never removed here: one may belong to a stream in flight (`open` sweeps stale ones).
    pub fn evict_to(
        &self,
        max_bytes: u64,
        keep: &dyn Fn(&Hash) -> bool,
    ) -> Result<u64, StoreError> {
        let mut entries = self.entries()?;
        let mut total = entries
            .iter()
            .fold(files_bytes(&self.root.join(TMP_DIR))?, |sum, e| {
                sum.saturating_add(e.size)
            });
        if total <= max_bytes {
            return Ok(0);
        }
        entries.sort_by(|a, b| {
            a.used
                .cmp(&b.used)
                .then(a.hash.cmp(&b.hash))
                .then(a.kind.cmp(&b.kind))
        });
        let mut freed = 0u64;
        for entry in entries {
            if total <= max_bytes {
                break;
            }
            if keep(&entry.hash) {
                continue;
            }
            remove_if_present(&entry.path)?;
            total = total.saturating_sub(entry.size);
            freed = freed.saturating_add(entry.size);
        }
        Ok(freed)
    }

    /// Total size in bytes of the cached blobs of both namespaces and of the temp files (streams
    /// in flight, leftovers not swept yet). Foreign files are not counted.
    pub fn size_bytes(&self) -> Result<u64, StoreError> {
        Ok(self
            .entries()?
            .iter()
            .fold(files_bytes(&self.root.join(TMP_DIR))?, |sum, e| {
                sum.saturating_add(e.size)
            }))
    }

    /// The directory holding the prefix directories of `kind`.
    fn ns_root(&self, kind: Kind) -> PathBuf {
        match kind {
            Kind::File => self.root.clone(),
            Kind::Index => self.root.join(INDEX_DIR),
        }
    }

    fn path_in(&self, kind: Kind, hash: &Hash) -> PathBuf {
        let hex = hash.to_hex();
        let (prefix, rest) = hex.split_at_checked(2).unwrap_or(("", hex.as_str()));
        self.ns_root(kind).join(prefix).join(rest)
    }

    fn map_in(&self, kind: Kind, hash: &Hash) -> Result<Option<memmap2::Mmap>, StoreError> {
        let file = match File::open(self.path_in(kind, hash)) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let meta = file.metadata()?;
        if !meta.is_file() {
            return Err(StoreError::Corrupt("a cached blob is not a regular file"));
        }
        // Installs enforce the limit, but this length is whatever the file holds now; callers may
        // copy the map, so it is bounded before anything is mapped.
        if meta.len() > kind.limit() {
            return Err(StoreError::Format(FormatError::TooLarge));
        }
        // SAFETY: blob files are written once (temp file, fsync, hard link) and never opened for
        // writing again; the cache only ever unlinks them (`evict_to`, quarantine), which keeps
        // existing maps valid. Truncation by another program is outside the cache's contract
        // (spec §5.6: the cache is rebuildable and Paperline-owned).
        let map = unsafe { memmap2::Mmap::map(&file) }?;
        Ok(Some(map))
    }

    fn put_in(&self, kind: Kind, hash: &Hash, bytes: &[u8], limit: u64) -> Result<(), StoreError> {
        let len =
            u64::try_from(bytes.len()).map_err(|_| StoreError::Format(FormatError::TooLarge))?;
        if len > limit {
            return Err(StoreError::Format(FormatError::TooLarge));
        }
        let dest = self.path_in(kind, hash);
        match fs::symlink_metadata(&dest) {
            Ok(_) => match compare_existing(&dest, len, bytes)? {
                Existing::Same => return Ok(()),
                Existing::Different => return Err(StoreError::Corrupt(DIFFERENT)),
                // Evicted since the check: absent, so it is written below.
                Existing::Gone => {}
            },
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        let (tmp, mut file) = temp_in(&self.root.join(TMP_DIR), &hash.to_hex())?;
        let result = write_chunk(&mut file, bytes)
            .and_then(|()| file.sync_all().map_err(StoreError::from))
            .and_then(|()| install(&tmp, &dest));
        drop(file);
        // Installed or not, the temp name goes; a leftover is swept by a later `open`.
        let _ = fs::remove_file(&tmp);
        result
    }

    fn quarantine_in(
        &self,
        kind: Kind,
        hash: &Hash,
        report: &str,
        quarantine_dir: &Path,
    ) -> Result<(), StoreError> {
        let cached = self.path_in(kind, hash);
        let mut src = File::open(&cached)?;
        durable_private_dir(quarantine_dir)?;
        remove_stale_temps(quarantine_dir, STALE_TMP)?;
        let stem = kind.quarantine_stem(hash);
        let blob_dest = quarantine_dir.join(format!("{stem}.blob"));
        if !blob_dest.exists() {
            let (tmp, mut out) = temp_in(quarantine_dir, &stem)?;
            let copied = copy_chunks(&mut src, &mut out)
                .and_then(|()| out.sync_all().map_err(StoreError::from))
                .and_then(|()| link_new(&tmp, &blob_dest));
            drop(out);
            let _ = fs::remove_file(&tmp);
            copied?;
        }
        drop(src);
        let report_dest = quarantine_dir.join(format!("{stem}.report.txt"));
        if !report_dest.exists() {
            let (tmp, mut out) = temp_in(quarantine_dir, &stem)?;
            let written = write_chunk(&mut out, capped(report).as_bytes())
                .and_then(|()| out.sync_all().map_err(StoreError::from))
                .and_then(|()| link_new(&tmp, &report_dest));
            drop(out);
            let _ = fs::remove_file(&tmp);
            written?;
        }
        sync_dir(quarantine_dir)?;
        // The copy and the report are durable; only now does the blob leave the cache.
        remove_if_present(&cached)?;
        if let Some(prefix) = cached.parent() {
            sync_dir(prefix)?;
        }
        // The move is done and durable: a bound that cannot be enforced this time is logged, not returned, so the
        // caller never treats a finished quarantine as a failed one (the next quarantine prunes again).
        if let Err(error) = prune_quarantine(
            quarantine_dir,
            &stem,
            MAX_QUARANTINE_BYTES,
            MAX_QUARANTINE_ENTRIES,
        ) {
            tracing::warn!(?error, "quarantine directory not pruned");
        }
        Ok(())
    }

    /// Every cached blob of both namespaces.
    fn entries(&self) -> Result<Vec<Entry>, StoreError> {
        let mut out = Vec::new();
        for kind in [Kind::File, Kind::Index] {
            self.entries_in(kind, &mut out)?;
        }
        Ok(out)
    }

    /// The blobs of one namespace: two-character prefix directories holding 62-character names
    /// that together are a lowercase hash. `tmp/`, `index/` and foreign names are skipped.
    fn entries_in(&self, kind: Kind, out: &mut Vec<Entry>) -> Result<(), StoreError> {
        let dirs = match fs::read_dir(self.ns_root(kind)) {
            Ok(dirs) => dirs,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e.into()),
        };
        for dir in dirs {
            let dir = dir?;
            let Some(prefix) = dir.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if prefix.len() != 2 || !dir.file_type()?.is_dir() {
                continue;
            }
            let files = match fs::read_dir(dir.path()) {
                Ok(files) => files,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e.into()),
            };
            for file in files {
                let file = file?;
                let Some(rest) = file.file_name().to_str().map(str::to_owned) else {
                    continue;
                };
                let Ok(hash) = Hash::from_hex(&format!("{prefix}{rest}")) else {
                    continue;
                };
                let meta = match file.metadata() {
                    Ok(meta) => meta,
                    Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                    Err(e) => return Err(e.into()),
                };
                if !meta.is_file() {
                    continue;
                }
                let used = meta
                    .accessed()
                    .or_else(|_| meta.modified())
                    .unwrap_or(SystemTime::UNIX_EPOCH);
                out.push(Entry {
                    hash,
                    kind,
                    size: meta.len(),
                    used,
                    path: file.path(),
                });
            }
        }
        Ok(())
    }
}

impl BlobWriter {
    /// Appends `chunk`. More than 2 GiB in total is `TooLarge`. A write that fails leaves an
    /// unknown part of the chunk in the file, while the hash covers only whole chunks, so after
    /// any write error the writer accepts nothing more and its commit fails.
    pub fn write(&mut self, chunk: &[u8]) -> Result<(), StoreError> {
        let len =
            u64::try_from(chunk.len()).map_err(|_| StoreError::Format(FormatError::TooLarge))?;
        let total = self
            .written
            .checked_add(len)
            .filter(|t| *t <= self.limit)
            .ok_or(StoreError::Format(FormatError::TooLarge))?;
        let out = self.out.as_mut().ok_or(StoreError::Corrupt(WRITER_DONE))?;
        if let Err(error) = write_chunk(out, chunk) {
            self.out = None;
            return Err(error);
        }
        self.hasher.update(chunk);
        self.written = total;
        Ok(())
    }

    /// Flushes and fsyncs the blob, checks its SHA-256 against the name and installs it. A
    /// SHA-256 that differs is `HashMismatch`, and nothing is installed. A blob of that name
    /// already cached with the same bytes is kept, and the commit succeeds.
    pub fn commit(mut self) -> Result<(), StoreError> {
        let out = self.out.take().ok_or(StoreError::Corrupt(WRITER_DONE))?;
        let file = out
            .into_inner()
            .map_err(|e| StoreError::Io(e.into_error()))?;
        file.sync_all()?;
        drop(file);
        let digest = std::mem::take(&mut self.hasher).finalize();
        if digest.as_slice() != self.expected.0.as_slice() {
            return Err(StoreError::HashMismatch);
        }
        install(&self.tmp, &self.dest)
    }
}

impl Drop for BlobWriter {
    fn drop(&mut self) {
        // The temp name goes in every case: a committed blob lives on under its own name.
        let _ = fs::remove_file(&self.tmp);
    }
}

impl fmt::Debug for BlobWriter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BlobWriter")
            .field("written", &self.written)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pl_format::index::Schema;
    use std::fs::FileTimes;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::time::UNIX_EPOCH;

    fn cache() -> (tempfile::TempDir, BlobCache) {
        let dir = tempfile::tempdir().unwrap();
        let cache = BlobCache::open(&dir.path().join("blobs")).unwrap();
        (dir, cache)
    }

    fn mode(path: &Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    fn ino(path: &Path) -> u64 {
        fs::metadata(path).unwrap().ino()
    }

    fn tmp_entries(cache: &BlobCache) -> usize {
        fs::read_dir(cache.root.join(TMP_DIR)).unwrap().count()
    }

    /// Sets both atime and mtime to `secs` after the epoch.
    fn touch(path: &Path, secs: u64) {
        let t = UNIX_EPOCH + Duration::from_secs(secs);
        File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_times(FileTimes::new().set_accessed(t).set_modified(t))
            .unwrap();
    }

    /// A schema-3 document index listing `children` as (hash, file name, size).
    fn v3_text(children: &[(Hash, &str, u64)]) -> Vec<u8> {
        let mut text = String::from("3\n");
        for (hash, name, size) in children {
            text.push_str(&format!("{}:0:{name}:0:{size}\n", hash.to_hex()));
        }
        text.into_bytes()
    }

    /// The hash-of-hashes name of a schema-3 index (R2 §3.4).
    fn hoh(index: &[u8]) -> Hash {
        Index::parse(index).unwrap().name(Schema::V3)
    }

    /// A file blob and an index blob cached under the same `name`, in both orders: each reader
    /// gets only its own kind, and before its kind is stored it gets nothing.
    fn assert_kinds_stay_apart(name: Hash, file: &[u8], index: &[u8]) {
        for index_first in [true, false] {
            let (_dir, cache) = cache();
            if index_first {
                cache.put_index(&name, index).unwrap();
                assert!(!cache.contains(&name), "an index is not a file");
                assert!(
                    cache.get(&name).unwrap().is_none(),
                    "an index is not a file"
                );
                cache.put_verified(&name, file).unwrap();
            } else {
                cache.put_verified(&name, file).unwrap();
                assert!(
                    cache.get_index(&name).unwrap().is_none(),
                    "a file is not an index"
                );
                cache.put_index(&name, index).unwrap();
            }
            assert_eq!(
                &cache.get(&name).unwrap().unwrap()[..],
                file,
                "index first: {index_first}"
            );
            assert_eq!(
                &cache.get_index(&name).unwrap().unwrap()[..],
                index,
                "index first: {index_first}"
            );
            assert!(cache.contains(&name));
            let total = u64::try_from(file.len() + index.len()).unwrap();
            assert_eq!(
                cache.size_bytes().unwrap(),
                total,
                "index first: {index_first}"
            );
        }
    }

    #[test]
    fn put_verified_then_get_returns_the_bytes() {
        let (_dir, cache) = cache();
        let bytes = br#"{"visibleName":"x"}"#.to_vec();
        let hash = Hash::of(&bytes);
        assert!(!cache.contains(&hash));
        cache.put_verified(&hash, &bytes).unwrap();
        assert!(cache.contains(&hash));
        assert_eq!(&cache.get(&hash).unwrap().unwrap()[..], &bytes[..]);
    }

    #[test]
    fn blobs_live_under_two_hex_characters_then_the_other_62() {
        let (dir, cache) = cache();
        let hash = Hash::of(b"{}");
        let hex = hash.to_hex();
        let root = dir.path().join("blobs");
        assert_eq!(cache.path_of(&hash), root.join(&hex[..2]).join(&hex[2..]));
        assert_eq!(
            cache.path_in(Kind::Index, &hash),
            root.join(INDEX_DIR).join(&hex[..2]).join(&hex[2..])
        );
    }

    #[test]
    fn directories_are_0700_and_files_0600() {
        let (dir, cache) = cache();
        let hash = Hash::of(b"payload");
        cache.put_verified(&hash, b"payload").unwrap();
        cache.put_index(&Hash::EMPTY_SHA256, b"3\n").unwrap();
        let file = cache.path_of(&hash);
        let index = cache.path_in(Kind::Index, &Hash::EMPTY_SHA256);
        let root = dir.path().join("blobs");
        for d in [
            root.clone(),
            root.join(TMP_DIR),
            root.join(INDEX_DIR),
            file.parent().unwrap().to_path_buf(),
            index.parent().unwrap().to_path_buf(),
        ] {
            assert_eq!(mode(&d), 0o700, "{}", d.display());
        }
        assert_eq!(mode(&file), 0o600);
        assert_eq!(mode(&index), 0o600);
    }

    #[test]
    fn open_tightens_an_existing_directory_to_0700() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("blobs");
        fs::create_dir(&root).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
        BlobCache::open(&root).unwrap();
        assert_eq!(mode(&root), 0o700);
    }

    #[test]
    fn putting_the_same_blob_twice_keeps_the_first_file() {
        let (_dir, cache) = cache();
        let hash = Hash::of(b"same");
        cache.put_verified(&hash, b"same").unwrap();
        let first = ino(&cache.path_of(&hash));
        cache.put_verified(&hash, b"same").unwrap();
        assert_eq!(ino(&cache.path_of(&hash)), first);
        assert_eq!(tmp_entries(&cache), 0);
    }

    #[test]
    fn a_put_leaves_no_temp_file() {
        let (_dir, cache) = cache();
        cache.put_verified(&Hash::of(b"abc"), b"abc").unwrap();
        cache.put_index(&Hash::EMPTY_SHA256, b"3\n").unwrap();
        assert_eq!(tmp_entries(&cache), 0);
    }

    #[test]
    fn a_missing_blob_is_none() {
        let (_dir, cache) = cache();
        assert!(cache.get(&Hash::of(b"absent")).unwrap().is_none());
        assert!(cache.get_index(&Hash::of(b"absent")).unwrap().is_none());
        assert!(!cache.contains(&Hash::of(b"absent")));
    }

    #[test]
    fn an_empty_blob_maps_to_an_empty_slice() {
        let (_dir, cache) = cache();
        cache.put_verified(&Hash::EMPTY_SHA256, b"").unwrap();
        assert_eq!(cache.get(&Hash::EMPTY_SHA256).unwrap().unwrap().len(), 0);
    }

    // --- item 1: the index namespace (A5 review: names of the two kinds collide) ---

    #[test]
    fn the_empty_index_and_a_zero_byte_file_are_both_e3b0_and_each_is_served_from_its_own_namespace()
     {
        // R2 §3.4: the hash of hashes of no children is the SHA-256 of nothing.
        assert_eq!(hoh(b"3\n"), Hash::EMPTY_SHA256);
        assert_eq!(Hash::of(b""), Hash::EMPTY_SHA256);
        assert_kinds_stay_apart(Hash::EMPTY_SHA256, b"", b"3\n");
    }

    #[test]
    fn a_one_entry_index_and_the_32_byte_file_holding_its_child_hash_stay_apart() {
        let child = Hash::of(b"page");
        let index = v3_text(&[(child, "doc.content", 4)]);
        let name = hoh(&index);
        assert_eq!(
            name,
            Hash::of(&child.0),
            "a one-entry index is named like a 32-byte file"
        );
        assert_kinds_stay_apart(name, &child.0, &index);
    }

    #[test]
    fn put_index_accepts_exactly_the_names_parse_verified_accepts() {
        let (_dir, cache) = cache();
        // Named by the hash of hashes (schema 3, rmfakecloud's root), or by its SHA-256.
        let v3 = v3_text(&[(Hash::of(b"x"), "a.content", 1)]);
        cache.put_index(&hoh(&v3), &v3).unwrap();
        cache.put_index(&Hash::of(&v3), &v3).unwrap();
        assert_eq!(&cache.get_index(&hoh(&v3)).unwrap().unwrap()[..], &v3[..]);
        assert_eq!(
            &cache.get_index(&Hash::of(&v3)).unwrap().unwrap()[..],
            &v3[..]
        );
        // Bytes that do not parse as an index are refused, even under their own SHA-256.
        let newer = b"5\nwritten by a newer schema".to_vec();
        assert!(matches!(
            cache.put_index(&Hash::of(&newer), &newer),
            Err(StoreError::HashMismatch)
        ));
        assert!(cache.get_index(&Hash::of(&newer)).unwrap().is_none());
        let wrong = Hash::of(b"another name");
        assert!(matches!(
            cache.put_index(&wrong, &v3),
            Err(StoreError::HashMismatch)
        ));
        assert!(matches!(
            cache.put_index(&wrong, b"not an index"),
            Err(StoreError::HashMismatch)
        ));
        assert!(cache.get_index(&wrong).unwrap().is_none());
        assert_eq!(tmp_entries(&cache), 0);
    }

    #[test]
    fn a_checked_index_accepts_what_put_index_accepts_and_installs_without_parsing_again() {
        let (_dir, cache) = cache();
        let v3 = v3_text(&[(Hash::of(b"x"), "a.content", 1)]);
        for name in [hoh(&v3), Hash::of(&v3)] {
            let checked = CheckedIndex::check(&name, Bytes::from(v3.clone())).unwrap();
            cache.install_index(&checked).unwrap();
            assert_eq!(&cache.get_index(&name).unwrap().unwrap()[..], &v3[..]);
            assert_eq!(checked.into_index().lines().len(), 1);
        }
        for (name, bytes) in [
            (Hash::of(b"another name"), v3.clone()),
            (
                Hash::of(b"5\nwritten by a newer schema"),
                b"5\nwritten by a newer schema".to_vec(),
            ),
        ] {
            assert!(matches!(
                CheckedIndex::check(&name, Bytes::from(bytes)),
                Err(StoreError::HashMismatch)
            ));
        }
        let big = vec![0u8; usize::try_from(MAX_INDEX_BYTES).unwrap() + 1];
        assert!(matches!(
            CheckedIndex::check(&Hash([1u8; 32]), Bytes::from(big)),
            Err(StoreError::Format(FormatError::TooLarge))
        ));
        // Another text under the same name is Corrupt, as with put_index.
        let other = v3_text(&[(Hash::of(b"x"), "a.content", 2)]);
        assert_eq!(hoh(&other), hoh(&v3), "the same child hashes");
        let checked = CheckedIndex::check(&hoh(&other), Bytes::from(other)).unwrap();
        assert!(matches!(
            cache.install_index(&checked),
            Err(StoreError::Corrupt(_))
        ));
        assert_eq!(tmp_entries(&cache), 0);
    }

    #[test]
    fn an_index_over_64_mib_is_too_large() {
        let (_dir, cache) = cache();
        let big = vec![0u8; usize::try_from(MAX_INDEX_BYTES).unwrap() + 1];
        assert!(matches!(
            cache.put_index(&Hash([1u8; 32]), &big),
            Err(StoreError::Format(FormatError::TooLarge))
        ));
        assert_eq!(tmp_entries(&cache), 0);
    }

    // --- item 3a: an install never replaces an existing name ---

    #[test]
    fn install_never_replaces_an_existing_name_and_accepts_the_same_bytes() {
        let (_dir, cache) = cache();
        let hash = Hash::of(b"kept");
        cache.put_verified(&hash, b"kept").unwrap();
        let dest = cache.path_of(&hash);
        let first = ino(&dest);
        // A writer that lost a race with different bytes: only possible for a hash-of-hashes
        // name, or when the cached copy was damaged.
        let (other, mut file) = temp_in(&cache.root.join(TMP_DIR), "race").unwrap();
        file.write_all(b"other").unwrap();
        drop(file);
        assert!(matches!(
            install(&other, &dest),
            Err(StoreError::Corrupt(_))
        ));
        assert_eq!(fs::read(&dest).unwrap(), b"kept");
        assert_eq!(ino(&dest), first);
        let (same, mut file) = temp_in(&cache.root.join(TMP_DIR), "race").unwrap();
        file.write_all(b"kept").unwrap();
        drop(file);
        install(&same, &dest).unwrap();
        assert_eq!(ino(&dest), first, "the first file stays");
    }

    #[test]
    fn a_different_index_under_a_cached_name_is_refused_and_the_first_is_kept() {
        let (_dir, cache) = cache();
        let child = Hash::of(b"x");
        let first = v3_text(&[(child, "a.content", 1)]);
        let second = v3_text(&[(child, "b.content", 1)]);
        let name = hoh(&first);
        assert_eq!(
            hoh(&second),
            name,
            "the hash of hashes covers child hashes only"
        );
        cache.put_index(&name, &first).unwrap();
        let kept = ino(&cache.path_in(Kind::Index, &name));
        assert!(matches!(
            cache.put_index(&name, &second),
            Err(StoreError::Corrupt(_))
        ));
        cache.put_index(&name, &first).unwrap();
        assert_eq!(&cache.get_index(&name).unwrap().unwrap()[..], &first[..]);
        assert_eq!(ino(&cache.path_in(Kind::Index, &name)), kept);
        assert_eq!(tmp_entries(&cache), 0);
    }

    #[test]
    fn different_bytes_under_a_cached_file_name_are_refused() {
        let (_dir, cache) = cache();
        let hash = Hash::of(b"right");
        cache.put_verified(&hash, b"right").unwrap();
        // Damaged on disk after the install (the cache itself never writes a blob twice).
        fs::write(cache.path_of(&hash), b"wrong").unwrap();
        let damaged = ino(&cache.path_of(&hash));
        assert!(matches!(
            cache.put_verified(&hash, b"right"),
            Err(StoreError::Corrupt(_))
        ));
        assert_eq!(
            fs::read(cache.path_of(&hash)).unwrap(),
            b"wrong",
            "never replaced: verify_library quarantines it"
        );
        assert_eq!(ino(&cache.path_of(&hash)), damaged);
        assert_eq!(tmp_entries(&cache), 0);
    }

    #[test]
    fn put_verified_refuses_bytes_that_do_not_match_the_name() {
        let (_dir, cache) = cache();
        let claimed = Hash::of(b"what the index says");
        assert!(matches!(
            cache.put_verified(&claimed, b"what the server sent"),
            Err(StoreError::HashMismatch)
        ));
        assert!(!cache.contains(&claimed));
        // A schema-3 index named by its hash of hashes is not a file blob: the empty index `3\n`
        // is named e3b0c442…, which is not its SHA-256, so it never enters the file namespace.
        assert!(matches!(
            cache.put_verified(&Hash::EMPTY_SHA256, b"3\n"),
            Err(StoreError::HashMismatch)
        ));
        assert!(!cache.contains(&Hash::EMPTY_SHA256));
        assert_eq!(tmp_entries(&cache), 0);
    }

    // --- temp names survive a reused pid ---

    #[test]
    fn temp_in_skips_names_that_are_already_taken() {
        let (_dir, cache) = cache();
        let tmp = cache.root.join(TMP_DIR);
        let pid = std::process::id();
        for i in 0..3 {
            fs::write(
                tmp.join(format!("x.{pid}.{i}.part")),
                b"another process, same pid",
            )
            .unwrap();
        }
        let seq = AtomicU64::new(0);
        let (path, _file) = temp_in_with(&tmp, "x", &seq).unwrap();
        assert_eq!(path, tmp.join(format!("x.{pid}.3.part")));
    }

    #[test]
    fn temp_in_gives_up_when_every_attempt_is_taken() {
        let (_dir, cache) = cache();
        let tmp = cache.root.join(TMP_DIR);
        let pid = std::process::id();
        for i in 0..TEMP_ATTEMPTS {
            fs::write(tmp.join(format!("x.{pid}.{i}.part")), b"taken").unwrap();
        }
        let seq = AtomicU64::new(0);
        let err = temp_in_with(&tmp, "x", &seq).unwrap_err();
        assert!(matches!(err, StoreError::Io(e) if e.kind() == io::ErrorKind::AlreadyExists));
    }

    // --- streams (item 3e: commit returns no byte count, CR-B9) ---

    #[test]
    fn a_streamed_blob_is_verified_on_commit() {
        let (_dir, cache) = cache();
        let bytes: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
        let hash = Hash::of(&bytes);
        let mut writer = cache.put_stream(&hash).unwrap();
        for chunk in bytes.chunks(65_536) {
            writer.write(chunk).unwrap();
        }
        let () = writer.commit().unwrap();
        assert_eq!(&cache.get(&hash).unwrap().unwrap()[..], &bytes[..]);
        assert_eq!(tmp_entries(&cache), 0);
    }

    #[test]
    fn a_streamed_blob_that_is_already_cached_keeps_the_first_file() {
        let (_dir, cache) = cache();
        let hash = Hash::of(b"twice");
        cache.put_verified(&hash, b"twice").unwrap();
        let first = ino(&cache.path_of(&hash));
        let mut writer = cache.put_stream(&hash).unwrap();
        writer.write(b"twice").unwrap();
        writer.commit().unwrap();
        assert_eq!(ino(&cache.path_of(&hash)), first);
        assert_eq!(tmp_entries(&cache), 0);
    }

    #[test]
    fn a_streamed_blob_with_the_wrong_name_is_refused_and_leaves_nothing() {
        let (_dir, cache) = cache();
        let claimed = Hash::of(b"what the index says");
        let mut writer = cache.put_stream(&claimed).unwrap();
        writer.write(b"what the server sent").unwrap();
        assert!(matches!(writer.commit(), Err(StoreError::HashMismatch)));
        assert!(!cache.contains(&claimed));
        assert_eq!(tmp_entries(&cache), 0);
    }

    #[test]
    fn dropping_an_unfinished_stream_removes_its_temp_file() {
        let (_dir, cache) = cache();
        let mut writer = cache.put_stream(&Hash::of(b"x")).unwrap();
        writer.write(b"partial").unwrap();
        assert_eq!(tmp_entries(&cache), 1);
        drop(writer);
        assert_eq!(tmp_entries(&cache), 0);
    }

    #[test]
    fn a_stream_over_the_limit_is_too_large() {
        let (_dir, cache) = cache();
        let mut writer = cache.put_stream(&Hash::of(b"0123456789")).unwrap();
        writer.limit = 8;
        writer.write(b"01234").unwrap();
        assert!(matches!(
            writer.write(b"56789"),
            Err(StoreError::Format(FormatError::TooLarge))
        ));
    }

    #[test]
    fn a_put_over_the_limit_is_too_large() {
        let (_dir, cache) = cache();
        let hash = Hash::of(b"12345");
        assert!(matches!(
            cache.put_with_limit(&hash, b"12345", 4),
            Err(StoreError::Format(FormatError::TooLarge))
        ));
        assert!(!cache.contains(&hash));
    }

    // --- item 3c: reads are bounded ---

    #[test]
    fn get_refuses_a_cached_file_over_the_size_limit_without_mapping_it() {
        let (_dir, cache) = cache();
        let hash = Hash::of(b"grown");
        cache.put_verified(&hash, b"grown").unwrap();
        // Grown by something outside the cache. Sparse, so no disk space is used.
        let grow = |path: PathBuf, len: u64| {
            File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_len(len)
                .unwrap()
        };
        grow(cache.path_of(&hash), MAX_BLOB_BYTES + 1);
        assert!(matches!(
            cache.get(&hash),
            Err(StoreError::Format(FormatError::TooLarge))
        ));
        cache.put_index(&Hash::EMPTY_SHA256, b"3\n").unwrap();
        grow(
            cache.path_in(Kind::Index, &Hash::EMPTY_SHA256),
            MAX_INDEX_BYTES + 1,
        );
        assert!(matches!(
            cache.get_index(&Hash::EMPTY_SHA256),
            Err(StoreError::Format(FormatError::TooLarge))
        ));
    }

    #[test]
    fn open_removes_stale_temp_files_only() {
        let (dir, cache) = cache();
        let tmp = cache.root.join(TMP_DIR);
        fs::write(tmp.join("old.1.1.part"), b"x").unwrap();
        touch(&tmp.join("old.1.1.part"), 1_000);
        fs::write(tmp.join("fresh.1.2.part"), b"y").unwrap();
        drop(cache);
        let cache = BlobCache::open(&dir.path().join("blobs")).unwrap();
        assert!(!tmp.join("old.1.1.part").exists());
        assert!(tmp.join("fresh.1.2.part").exists());
        assert_eq!(tmp_entries(&cache), 1);
    }

    // --- item 2: quarantine moves the blob (CR-B9) ---

    #[test]
    fn quarantine_moves_the_blob_out_and_never_overwrites_a_quarantined_copy() {
        let (dir, cache) = cache();
        let bytes = b"not a valid .rm file".to_vec();
        let hash = Hash::of(&bytes);
        cache.put_verified(&hash, &bytes).unwrap();
        let q = dir.path().join("quarantine");
        cache
            .quarantine(&hash, "block 3: bad tag at byte 17", &q)
            .unwrap();
        assert!(!cache.contains(&hash), "the cached copy left the cache");
        // Fetched again, it fails again: the first copy and the first report stay.
        cache.put_verified(&hash, &bytes).unwrap();
        cache
            .quarantine(&hash, "a second, different report", &q)
            .unwrap();
        assert!(!cache.contains(&hash));
        let hex = hash.to_hex();
        assert_eq!(fs::read(q.join(format!("{hex}.blob"))).unwrap(), bytes);
        assert_eq!(
            fs::read_to_string(q.join(format!("{hex}.report.txt"))).unwrap(),
            "block 3: bad tag at byte 17"
        );
        assert_eq!(mode(&q), 0o700);
        assert_eq!(mode(&q.join(format!("{hex}.blob"))), 0o600);
        assert_eq!(mode(&q.join(format!("{hex}.report.txt"))), 0o600);
        assert_eq!(
            fs::read_dir(&q).unwrap().count(),
            2,
            "no temp file left in quarantine"
        );
    }

    #[test]
    fn quarantine_index_moves_an_index_and_names_it_apart_from_a_file_of_the_same_name() {
        let (dir, cache) = cache();
        let name = Hash::EMPTY_SHA256;
        cache.put_verified(&name, b"").unwrap();
        cache.put_index(&name, b"3\n").unwrap();
        let q = dir.path().join("q");
        cache
            .quarantine_index(&name, "root index does not parse", &q)
            .unwrap();
        assert!(cache.get_index(&name).unwrap().is_none());
        assert!(cache.contains(&name), "the file of the same name stays");
        cache
            .quarantine(&name, ".metadata does not parse", &q)
            .unwrap();
        assert!(!cache.contains(&name));
        let hex = name.to_hex();
        assert_eq!(
            fs::read(q.join(format!("{hex}.index.blob"))).unwrap(),
            b"3\n"
        );
        assert_eq!(
            fs::read_to_string(q.join(format!("{hex}.index.report.txt"))).unwrap(),
            "root index does not parse"
        );
        assert_eq!(fs::read(q.join(format!("{hex}.blob"))).unwrap(), b"");
        assert_eq!(
            fs::read_to_string(q.join(format!("{hex}.report.txt"))).unwrap(),
            ".metadata does not parse"
        );
        assert_eq!(fs::read_dir(&q).unwrap().count(), 4);
        let err = cache.quarantine_index(&name, "r", &q).unwrap_err();
        assert!(matches!(err, StoreError::Io(e) if e.kind() == io::ErrorKind::NotFound));
    }

    #[test]
    fn quarantine_of_a_blob_that_is_not_cached_is_not_found() {
        let (dir, cache) = cache();
        let err = cache
            .quarantine(&Hash::of(b"absent"), "r", &dir.path().join("q"))
            .unwrap_err();
        assert!(matches!(err, StoreError::Io(e) if e.kind() == io::ErrorKind::NotFound));
    }

    #[test]
    fn a_quarantine_report_is_capped_at_64_kib_on_a_char_boundary() {
        let (dir, cache) = cache();
        let hash = Hash::of(b"r");
        cache.put_verified(&hash, b"r").unwrap();
        let q = dir.path().join("q");
        // One ASCII byte first: byte 65,536 then falls inside a two-byte character, so the cut
        // has to step back one byte.
        let report = format!("x{}", "é".repeat(40_000));
        cache.quarantine(&hash, &report, &q).unwrap();
        let kept = fs::read(q.join(format!("{}.report.txt", hash.to_hex()))).unwrap();
        assert_eq!(kept.len(), 65_535);
        assert!(String::from_utf8(kept).is_ok());
    }

    #[test]
    fn quarantine_sweeps_stale_temp_files_from_its_directory() {
        let (dir, cache) = cache();
        let hash = Hash::of(b"q");
        cache.put_verified(&hash, b"q").unwrap();
        let q = dir.path().join("q");
        fs::create_dir(&q).unwrap();
        fs::write(q.join("old.1.1.part"), b"x").unwrap();
        touch(&q.join("old.1.1.part"), 1_000);
        fs::write(q.join("fresh.1.2.part"), b"y").unwrap();
        cache.quarantine(&hash, "r", &q).unwrap();
        assert!(
            !q.join("old.1.1.part").exists(),
            "left by a crashed process"
        );
        assert!(
            q.join("fresh.1.2.part").exists(),
            "may be another quarantine in progress"
        );
    }

    // --- eviction and size ---

    #[test]
    fn evict_to_drops_least_recently_used_unprotected_blobs_first() {
        let (_dir, cache) = cache();
        let hashes: Vec<Hash> = (0..4u8)
            .map(|i| {
                let bytes = vec![i; 1000];
                let hash = Hash::of(&bytes);
                cache.put_verified(&hash, &bytes).unwrap();
                touch(&cache.path_of(&hash), 100 * (u64::from(i) + 1));
                hash
            })
            .collect();
        let protected = hashes[0];
        let freed = cache.evict_to(2000, &|h: &Hash| *h == protected).unwrap();
        assert_eq!(freed, 2000);
        assert!(cache.contains(&hashes[0]), "protected, although oldest");
        assert!(!cache.contains(&hashes[1]));
        assert!(!cache.contains(&hashes[2]));
        assert!(cache.contains(&hashes[3]), "most recently used");
        assert_eq!(cache.size_bytes().unwrap(), 2000);
    }

    #[test]
    fn evict_to_and_size_bytes_cover_both_namespaces() {
        let (_dir, cache) = cache();
        let index = v3_text(&[(Hash::of(b"x"), "a.content", 1)]);
        let name = hoh(&index);
        let index_len = u64::try_from(index.len()).unwrap();
        cache.put_index(&name, &index).unwrap();
        let file = vec![1u8; 1000];
        let fh = Hash::of(&file);
        cache.put_verified(&fh, &file).unwrap();
        touch(&cache.path_in(Kind::Index, &name), 100);
        touch(&cache.path_of(&fh), 200);
        assert_eq!(cache.size_bytes().unwrap(), index_len + 1000);
        assert_eq!(
            cache.evict_to(1000, &|_: &Hash| false).unwrap(),
            index_len,
            "the older index goes first"
        );
        assert!(cache.get_index(&name).unwrap().is_none());
        assert!(cache.contains(&fh));
        cache.put_index(&name, &index).unwrap();
        touch(&cache.path_in(Kind::Index, &name), 100);
        assert_eq!(
            cache.evict_to(1000, &|h: &Hash| *h == name).unwrap(),
            1000,
            "keep protects an index name"
        );
        assert!(cache.get_index(&name).unwrap().is_some());
        assert!(!cache.contains(&fh));
    }

    #[test]
    fn evict_to_under_budget_removes_nothing() {
        let (_dir, cache) = cache();
        let hash = Hash::of(b"small");
        cache.put_verified(&hash, b"small").unwrap();
        assert_eq!(cache.evict_to(1 << 20, &|_: &Hash| false).unwrap(), 0);
        assert!(cache.contains(&hash));
    }

    #[test]
    fn evict_to_counts_temp_files_but_never_removes_them() {
        let (_dir, cache) = cache();
        let file = vec![3u8; 1000];
        let hash = Hash::of(&file);
        cache.put_verified(&hash, &file).unwrap();
        let part = cache.root.join(TMP_DIR).join("x.1.1.part");
        fs::write(&part, vec![0u8; 500]).unwrap();
        assert_eq!(cache.size_bytes().unwrap(), 1500);
        assert_eq!(cache.evict_to(1200, &|_: &Hash| false).unwrap(), 1000);
        assert!(!cache.contains(&hash));
        assert!(
            part.exists(),
            "a temp file may belong to a stream in flight"
        );
    }

    #[test]
    fn size_bytes_counts_blobs_and_temp_files_and_ignores_foreign_files() {
        let (_dir, cache) = cache();
        cache.put_verified(&Hash::of(b"abc"), b"abc").unwrap();
        cache.put_verified(&Hash::of(b"defgh"), b"defgh").unwrap();
        cache.put_index(&Hash::EMPTY_SHA256, b"3\n").unwrap();
        // Temp files take disk space too: streams in flight and leftovers not swept yet.
        fs::write(cache.root.join(TMP_DIR).join("x.1.1.part"), vec![0u8; 100]).unwrap();
        fs::write(cache.root.join("README"), vec![0u8; 100]).unwrap();
        fs::write(cache.root.join(INDEX_DIR).join("README"), vec![0u8; 100]).unwrap();
        fs::create_dir(cache.root.join("zz")).unwrap();
        fs::write(cache.root.join("zz").join("not-a-hash"), vec![0u8; 100]).unwrap();
        assert_eq!(cache.size_bytes().unwrap(), 110);
    }

    /// A synthetic quarantined entry `<stem>.blob` of `len` bytes (a sparse file: no disk is used) with its
    /// report, quarantined `secs` after the epoch.
    fn quarantined(q: &Path, stem: &str, len: u64, secs: u64) {
        let blob = q.join(format!("{stem}.blob"));
        File::create(&blob).unwrap().set_len(len).unwrap();
        fs::write(q.join(format!("{stem}.report.txt")), b"r").unwrap();
        touch(&blob, secs);
    }

    fn blobs_in(q: &Path) -> usize {
        fs::read_dir(q)
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .ends_with(".blob")
            })
            .count()
    }

    #[test]
    fn the_quarantine_keeps_at_most_1000_entries_and_256_mib_dropping_the_oldest() {
        let (dir, cache) = cache();
        cache
            .put_verified(&Hash::of(b"bystander"), b"bystander")
            .unwrap();
        // Past the entry limit: 1,000 one-byte entries, then one more through the real path.
        let by_count = dir.path().join("q-count");
        fs::create_dir_all(&by_count).unwrap();
        let tiny: Vec<String> = (0..1000u32)
            .map(|i| Hash::of(&i.to_le_bytes()).to_hex())
            .collect();
        for (secs, stem) in (1_000_000u64..).zip(&tiny) {
            quarantined(&by_count, stem, 1, secs);
        }
        cache.put_verified(&Hash::of(b"first"), b"first").unwrap();
        cache
            .quarantine(&Hash::of(b"first"), "r", &by_count)
            .unwrap();
        assert_eq!(blobs_in(&by_count), 1000);
        let oldest = &tiny[0];
        assert!(
            !by_count.join(format!("{oldest}.blob")).exists()
                && !by_count.join(format!("{oldest}.report.txt")).exists(),
            "the oldest goes, with its report"
        );
        assert!(
            tiny[1..]
                .iter()
                .all(|s| by_count.join(format!("{s}.blob")).exists())
        );
        assert!(
            by_count
                .join(format!("{}.blob", Hash::of(b"first").to_hex()))
                .exists(),
            "the new entry stays"
        );
        // Past the size limit: three 100 MiB entries, then one more.
        let by_size = dir.path().join("q-size");
        fs::create_dir_all(&by_size).unwrap();
        let big: Vec<String> = [&b"big 1"[..], b"big 2", b"big 3"]
            .iter()
            .map(|b| Hash::of(b).to_hex())
            .collect();
        for (secs, stem) in (1_000_000u64..).zip(&big) {
            quarantined(&by_size, stem, 100 << 20, secs);
        }
        cache.put_verified(&Hash::of(b"second"), b"second").unwrap();
        cache
            .quarantine(&Hash::of(b"second"), "r", &by_size)
            .unwrap();
        assert!(
            !by_size.join(format!("{}.blob", big[0])).exists(),
            "300 MiB is over 256 MiB: the oldest goes"
        );
        assert!(
            big[1..]
                .iter()
                .all(|s| by_size.join(format!("{s}.blob")).exists()),
            "200 MiB fits"
        );
        assert!(
            cache.contains(&Hash::of(b"bystander")),
            "eviction never touches the live cache"
        );
    }

    #[test]
    fn the_quarantine_bound_counts_index_copies_and_leaves_foreign_names_alone() {
        let (dir, cache) = cache();
        let q = dir.path().join("q-own");
        fs::create_dir_all(&q).unwrap();
        let stems: Vec<String> = (0..1000u32)
            .map(|i| format!("{}.index", Hash::of(&i.to_le_bytes()).to_hex()))
            .collect();
        for (secs, stem) in (1_000_000u64..).zip(&stems) {
            quarantined(&q, stem, 1, secs);
        }
        let upper = format!("{}.blob", "A".repeat(64));
        fs::write(q.join("notes.blob"), b"foreign").unwrap();
        fs::write(q.join(&upper), b"not a stem the cache writes").unwrap();
        touch(&q.join("notes.blob"), 1);
        touch(&q.join(&upper), 1);
        cache.put_index(&Hash::EMPTY_SHA256, b"3\n").unwrap();
        cache
            .quarantine_index(&Hash::EMPTY_SHA256, "r", &q)
            .unwrap();
        assert!(
            !q.join(format!("{}.blob", stems[0])).exists(),
            "an index copy is an entry like any other: 1,001 entries, the oldest goes"
        );
        assert!(
            stems[1..]
                .iter()
                .all(|s| q.join(format!("{s}.blob")).exists())
        );
        assert!(
            q.join("notes.blob").exists() && q.join(&upper).exists(),
            "names the quarantine does not write are neither counted nor removed, even when older"
        );
    }

    #[test]
    fn an_entry_larger_than_the_bound_stays_alone() {
        let dir = tempfile::tempdir().unwrap();
        let (older, newer) = (Hash::of(b"older").to_hex(), Hash::of(b"newer").to_hex());
        quarantined(dir.path(), &older, 5, 1_000_000);
        quarantined(dir.path(), &newer, 20, 1_000_001);
        prune_quarantine(dir.path(), &newer, 10, 1000).unwrap();
        assert!(!dir.path().join(format!("{older}.blob")).exists());
        assert!(
            dir.path().join(format!("{newer}.blob")).exists(),
            "the entry just written is never removed, even over the byte bound"
        );
    }

    #[test]
    fn a_prune_that_fails_after_the_move_leaves_the_quarantine_done() {
        let (dir, cache) = cache();
        let q = dir.path().join("q-prune");
        fs::create_dir_all(&q).unwrap();
        let tiny: Vec<String> = (0..1000u32)
            .map(|i| Hash::of(&i.to_le_bytes()).to_hex())
            .collect();
        for (secs, stem) in (1_000_000u64..).zip(&tiny) {
            quarantined(&q, stem, 1, secs);
        }
        // The oldest entry's report is a directory, so pruning it fails (remove_file on a directory).
        let report = q.join(format!("{}.report.txt", tiny[0]));
        fs::remove_file(&report).unwrap();
        fs::create_dir(&report).unwrap();
        let hash = Hash::of(b"moved");
        cache.put_verified(&hash, b"moved").unwrap();
        cache.quarantine(&hash, "r", &q).expect(
            "the move is durable, so the quarantine succeeded; the prune failure is only logged",
        );
        assert!(!cache.contains(&hash), "the blob left the cache");
        assert!(q.join(format!("{}.blob", hash.to_hex())).exists());
    }
}
