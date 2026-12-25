// SPDX-License-Identifier: AGPL-3.0-or-later
//! The thumbnail cache directory on disk: whether it is Paperline's, its sweep when a
//! [`super::Thumbnailer`] starts, and the disk budget with its eviction. Task C9 (pre-review fixes
//! and fix round 1).
//!
//! **Ownership.** A directory is Paperline's thumbnail cache only when it carries Paperline's own
//! `CACHEDIR.TAG`, and Paperline writes that tag only into a directory it creates or finds empty
//! ([`claim`]). A directory that has other contents and no tag (a home directory, a blob store, a
//! cache root given by mistake) is never tagged, written to, swept or evicted: its files are never
//! touched. The tag is synced to disk, and its directory after it, before the directory is used. A
//! damaged tag (empty, or Paperline's cut short past the standard signature line) is written again
//! only when the directory holds nothing but Paperline's own layout, so a foreign directory is
//! never adopted and an interrupted first write does not disable the cache; a bare standard tag is
//! another program's. A tag that cannot be read (too many open files, I/O, permissions) is
//! unknown: that pass or write leaves the directory alone and the next one tries again. Symbolic
//! links are never followed, and directories are never deleted.
//!
//! **Budget.** Thumbnail names are SHA-256 hex, so the 256 two-hex shards share them evenly. Each
//! shard holds at most `budget / 256` bytes: a thumbnail larger than that share is never written
//! (it stays in memory), and when a write takes a shard over its share, a pass deletes that
//! shard's least recently used thumbnails (oldest modification time first, never the file just
//! written) down to 90 % of the share, or down to the file just written alone. So the directory
//! holds at most the budget whatever the sizes of its files; the only excess is files that cannot
//! be deleted and writes made while a pass runs. A pass reads one shard, never the whole directory. A
//! shard's bytes are counted exactly by a pass that read all of it; a pass stopped by the entry cap
//! leaves the count unknown (never a partial figure) and deletes the oldest half of what it saw,
//! so repeated writes bring even an overfull shard under its share. A pass that cannot get a shard
//! under its share (files that cannot be deleted) is retried only after a tenth of the share has
//! been written to it again.
//!
//! Every pass runs on a short-lived background thread, never on the thread that asked for a
//! thumbnail, and visits at most [`MAX_SCAN_ENTRIES`] entries. Failures are logged with counts and
//! I/O kinds only, never paths, and never fail a thumbnail request.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )
)]

use std::ffi::OsStr;
use std::fs::{self, DirBuilder, File};
use std::io::{self, ErrorKind, Read};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime};

/// The tag's file name (Cache Directory Tagging Specification): backup tools skip a directory that
/// holds it.
pub(crate) const TAG_NAME: &str = "CACHEDIR.TAG";

/// The tag's contents: the specification's signature line, then comments naming Paperline.
pub(crate) const TAG: &[u8] = b"Signature: 8a477f597d28d172789f06886806bc55\n\
# This file is a cache directory tag created by Paperline for its page thumbnails.\n\
# For information about cache directory tags see https://bford.info/cachedir/\n";

/// Shards: two hex digits.
pub(crate) const SHARDS: usize = 256;

/// An eviction pass deletes the oldest thumbnails until the shard holds at most this share of its
/// budget (controller decision: 90 %).
const LOW_WATER_PERCENT: u64 = 90;

/// Most directory entries one pass visits.
pub(crate) const MAX_SCAN_ENTRIES: usize = 100_000;

/// A `.part` file older than this was left by a write that never finished (a crash).
pub(crate) const STALE_PART: Duration = Duration::from_secs(60 * 60);

/// A disk hit records the access in the file's modification time only when that time is more than
/// this off, so eviction is roughly least-recently-used without a write per read.
pub(crate) const TOUCH_AFTER: Duration = Duration::from_secs(24 * 60 * 60);

/// What a directory entry inside a shard is, by its name alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// `<64 hex>.png`, the hash starting with the shard's two hex digits.
    Thumb,
    /// `<64 hex>.png.<pid>.<n>.part`: a write in progress, or left by a crash.
    Part,
    /// Anything else.
    Foreign,
}

fn is_lower_hex(s: &str) -> bool {
    s.bytes()
        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn is_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

/// The shard name `name` as text, if it is two lowercase hex digits.
fn shard_name(name: &OsStr) -> Option<&str> {
    name.to_str().filter(|s| s.len() == 2 && is_lower_hex(s))
}

/// The shard of the thumbnail file `path` (`<dir>/<xx>/<xx…>.png`), from its name.
pub(crate) fn shard_of(path: &Path) -> Option<usize> {
    let name = path.file_name()?.to_str()?;
    usize::from_str_radix(name.get(..2)?, 16).ok()
}

/// `<pid>.<n>.part` after `prefix`.
fn is_part_of(name: &str, prefix: &str) -> bool {
    name.strip_prefix(prefix)
        .and_then(|r| r.strip_suffix(".part"))
        .and_then(|r| r.split_once('.'))
        .is_some_and(|(pid, n)| is_digits(pid) && is_digits(n))
}

/// What the entry `name` inside shard `shard` is.
pub(crate) fn classify(name: &OsStr, shard: &str) -> Kind {
    let Some(name) = name.to_str() else {
        return Kind::Foreign;
    };
    let Some((hash, rest)) = name.split_at_checked(64) else {
        return Kind::Foreign;
    };
    if !is_lower_hex(hash) || !hash.starts_with(shard) {
        return Kind::Foreign;
    }
    if rest == ".png" {
        Kind::Thumb
    } else if is_part_of(rest, ".png.") {
        Kind::Part
    } else {
        Kind::Foreign
    }
}

/// How long ago `mtime` was; a time in the future is no time ago.
fn age(now: SystemTime, mtime: SystemTime) -> Duration {
    now.duration_since(mtime).unwrap_or(Duration::ZERO)
}

/// What a directory is, as a thumbnail cache.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Owner {
    /// It does not exist.
    Missing,
    /// It has no `CACHEDIR.TAG`.
    Untagged,
    /// Its `CACHEDIR.TAG` is Paperline's.
    Paperline,
    /// Its `CACHEDIR.TAG` is another program's.
    Other,
    /// Its `CACHEDIR.TAG` is empty, or a strict beginning of Paperline's that goes past the
    /// standard signature line (so it is Paperline's, cut short). A bare standard tag is
    /// [`Owner::Other`]; a tag that cannot be opened or read is an error (unknown, not damaged).
    Damaged,
}

/// Who owns `dir`, by its tag. An error (the tag cannot be opened or read: too many open files,
/// I/O, permissions) means unknown: no pass runs on it, and a write tries again.
pub(crate) fn owner(dir: &Path) -> io::Result<Owner> {
    let file = match File::open(dir.join(TAG_NAME)) {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::NotFound => {
            return match fs::symlink_metadata(dir) {
                Ok(_) => Ok(Owner::Untagged),
                Err(e) if e.kind() == ErrorKind::NotFound => Ok(Owner::Missing),
                Err(e) => Err(e),
            };
        }
        Err(e) => return Err(e),
    };
    let mut bytes = Vec::new();
    file.take(TAG.len() as u64 + 1).read_to_end(&mut bytes)?;
    Ok(if bytes == TAG {
        Owner::Paperline
    } else if bytes.is_empty() || (bytes.len() > SIGNATURE_LINE && TAG.starts_with(&bytes)) {
        Owner::Damaged
    } else {
        Owner::Other
    })
}

/// The standard tag's first line with its newline: a tag no longer than this that begins
/// Paperline's could be any program's.
const SIGNATURE_LINE: usize = b"Signature: 8a477f597d28d172789f06886806bc55\n".len();

/// Whether `dir` holds nothing but Paperline's own layout: its tag (and leftovers of a tag write),
/// and two-hex shard directories holding only thumbnails and their `.part` files. A directory
/// with more than `cap` entries is not taken to be (it was not read whole).
fn only_our_layout(dir: &Path, cap: usize) -> io::Result<bool> {
    let mut left = cap;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        left = match left.checked_sub(1) {
            Some(l) => l,
            None => return Ok(false),
        };
        let name = entry.file_name();
        let file_type = entry.file_type()?;
        let tag_file = name == TAG_NAME
            || name
                .to_str()
                .is_some_and(|n| is_part_of(n, "CACHEDIR.TAG."));
        if tag_file && !file_type.is_dir() {
            continue;
        }
        let Some(shard) = shard_name(&name).filter(|_| file_type.is_dir()) else {
            return Ok(false);
        };
        for inner in fs::read_dir(entry.path())? {
            let inner = inner?;
            left = match left.checked_sub(1) {
                Some(l) => l,
                None => return Ok(false),
            };
            if !inner.file_type()?.is_file() || classify(&inner.file_name(), shard) == Kind::Foreign
            {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

/// Writes Paperline's tag into `dir` through a synced `.part`, then syncs `dir`. With `replace`
/// the tag takes the place of a damaged one; without, an existing name is kept (a hard link never
/// replaces it), so a tag written meanwhile stays.
fn write_tag(dir: &Path, replace: bool) -> io::Result<()> {
    let tag = dir.join(TAG_NAME);
    let tmp = super::part_path(&tag);
    let placed = (|| {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        std::io::Write::write_all(&mut file, TAG)?;
        file.sync_all()?;
        drop(file);
        if replace {
            fs::rename(&tmp, &tag)
        } else {
            match fs::hard_link(&tmp, &tag) {
                Err(e) if e.kind() == ErrorKind::AlreadyExists => Ok(()),
                other => other,
            }
        }
    })();
    let _ = fs::remove_file(&tmp);
    placed?;
    File::open(dir)?.sync_all()
}

/// Whether `dir` holds nothing but leftovers of an interrupted tag write.
fn is_empty(dir: &Path) -> io::Result<bool> {
    for entry in fs::read_dir(dir)? {
        let name = entry?.file_name();
        if !name
            .to_str()
            .is_some_and(|n| is_part_of(n, "CACHEDIR.TAG."))
        {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Makes `dir` Paperline's thumbnail cache if it may: true when it carries Paperline's tag, or did
/// not exist (created, mode 0700) or was empty, or holds only Paperline's layout under a damaged
/// tag, and now carries the tag (synced); false for a directory with other contents and no tag,
/// another program's tag, or a damaged tag beside anything else, which is left exactly as it was.
pub(crate) fn claim(dir: &Path) -> io::Result<bool> {
    match owner(dir)? {
        Owner::Paperline => return Ok(true),
        Owner::Other => return Ok(false),
        Owner::Damaged if !only_our_layout(dir, MAX_SCAN_ENTRIES)? => return Ok(false),
        Owner::Damaged => write_tag(dir, true)?,
        Owner::Untagged if !is_empty(dir)? => return Ok(false),
        Owner::Untagged => write_tag(dir, false)?,
        Owner::Missing => {
            DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
            write_tag(dir, false)?;
        }
    }
    Ok(owner(dir)? == Owner::Paperline)
}

/// Records a disk hit in `file`'s modification time when that time is more than [`TOUCH_AFTER`]
/// from `now` (in either direction: a time far in the future is corrected too). Failures are
/// logged at debug level.
pub(crate) fn touch_if_stale(file: &File, now: SystemTime) {
    let Ok(mtime) = file.metadata().and_then(|m| m.modified()) else {
        return;
    };
    let off = match now.duration_since(mtime) {
        Ok(age) => age,
        Err(ahead) => ahead.duration(),
    };
    if off > TOUCH_AFTER
        && let Err(e) = file.set_modified(now)
    {
        tracing::debug!(io = ?e.kind(), "thumbnail access not recorded");
    }
}

/// One thumbnail file a pass saw.
#[derive(Debug, Clone)]
pub(crate) struct Entry {
    pub(crate) path: PathBuf,
    pub(crate) len: u64,
    pub(crate) mtime: SystemTime,
}

/// What a pass saw and did.
#[derive(Debug, Default)]
pub(crate) struct Scan {
    /// Thumbnail files kept, as seen.
    pub(crate) thumbs: Vec<Entry>,
    /// Bytes of the thumbnails and `.part` files seen and kept.
    pub(crate) total: u64,
    /// The pass stopped at its entry cap: `total` is not the whole shard.
    pub(crate) capped: bool,
    /// Stale `.part` files deleted.
    pub(crate) parts_removed: u64,
    /// Files that are not thumbnails by name, deleted.
    pub(crate) foreign_removed: u64,
    /// Thumbnails deleted to meet the budget.
    pub(crate) evicted: u64,
    /// Directories that are not shards, left alone.
    pub(crate) dirs_left: u64,
    /// Entries that could not be read or deleted.
    pub(crate) failures: u64,
}

impl Scan {
    /// Deletes `path` (a file or a symbolic link), counting it as foreign or as a stale part.
    fn remove(&mut self, path: &Path, foreign: bool) {
        match fs::remove_file(path) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(_) => {
                self.failures += 1;
                return;
            }
        }
        if foreign {
            self.foreign_removed += 1;
        } else {
            self.parts_removed += 1;
        }
    }

    /// Reads shard `shard` (the directory `dir`), deleting stale `.part` files and foreign files,
    /// visiting at most `*left` entries (decremented).
    fn read_shard(&mut self, dir: &Path, shard: &str, now: SystemTime, left: &mut usize) {
        let Ok(entries) = fs::read_dir(dir) else {
            self.failures += 1;
            return;
        };
        for entry in entries {
            if *left == 0 {
                self.capped = true;
                return;
            }
            *left -= 1;
            let Ok(entry) = entry else {
                self.failures += 1;
                continue;
            };
            let Ok(file_type) = entry.file_type() else {
                self.failures += 1;
                continue;
            };
            if file_type.is_dir() {
                self.dirs_left += 1;
                continue;
            }
            let kind = if file_type.is_file() {
                classify(&entry.file_name(), shard)
            } else {
                Kind::Foreign
            };
            if kind == Kind::Foreign {
                self.remove(&entry.path(), true);
                continue;
            }
            let Ok(meta) = entry.metadata() else {
                self.failures += 1;
                continue;
            };
            let mtime = meta.modified().unwrap_or(now);
            if kind == Kind::Part && age(now, mtime) > STALE_PART {
                self.remove(&entry.path(), false);
                continue;
            }
            self.total = self.total.saturating_add(meta.len());
            if kind == Kind::Thumb {
                self.thumbs.push(Entry {
                    path: entry.path(),
                    len: meta.len(),
                    mtime,
                });
            }
        }
    }

    /// Brings the shard under `share` bytes. Read whole: if over `share`, deletes the least
    /// recently used thumbnails until at most [`LOW_WATER_PERCENT`] of it is left. Stopped by the
    /// cap: deletes the older half of the thumbnails seen (the shard holds more than the cap, so
    /// each such pass makes room). Never `keep`; a thumbnail whose modification time changed since
    /// it was seen (a hit, a rewrite) is skipped.
    fn evict(&mut self, share: u64, keep: Option<&Path>) {
        let target =
            u64::try_from(u128::from(share) * u128::from(LOW_WATER_PERCENT) / 100).unwrap_or(share);
        if !self.capped && self.total <= share {
            return;
        }
        let mut thumbs = std::mem::take(&mut self.thumbs);
        thumbs.sort_by_key(|e| e.mtime);
        let mut to_delete = if self.capped { thumbs.len() / 2 } else { 0 };
        let mut kept = Vec::with_capacity(thumbs.len());
        for entry in thumbs {
            let done = if self.capped {
                to_delete == 0
            } else {
                self.total <= target
            };
            if done || keep == Some(entry.path.as_path()) {
                kept.push(entry);
                continue;
            }
            match fs::symlink_metadata(&entry.path) {
                Ok(meta) if meta.modified().ok() == Some(entry.mtime) => {}
                Ok(_) => {
                    kept.push(entry);
                    continue;
                }
                Err(e) if e.kind() == ErrorKind::NotFound => {
                    self.total = self.total.saturating_sub(entry.len);
                    continue;
                }
                Err(_) => {
                    self.failures += 1;
                    kept.push(entry);
                    continue;
                }
            }
            match fs::remove_file(&entry.path) {
                Ok(()) => {
                    self.total = self.total.saturating_sub(entry.len);
                    self.evicted += 1;
                    to_delete = to_delete.saturating_sub(1);
                }
                Err(e) if e.kind() == ErrorKind::NotFound => {
                    self.total = self.total.saturating_sub(entry.len);
                    to_delete = to_delete.saturating_sub(1);
                }
                Err(_) => {
                    self.failures += 1;
                    kept.push(entry);
                }
            }
        }
        self.thumbs = kept;
    }
}

/// One shard's share of `budget` (at least one byte).
pub(crate) fn share(budget: u64) -> u64 {
    (budget / SHARDS as u64).max(1)
}

/// One pass over shard `shard` of the Paperline-owned directory `dir`: sweeps it, counts it and
/// brings it under its share of `budget`, never deleting `keep`. `None` when `dir` is not
/// Paperline's (nothing read or deleted).
pub(crate) fn shard_pass(
    dir: &Path,
    shard: usize,
    keep: Option<&Path>,
    budget: u64,
    now: SystemTime,
    cap: usize,
) -> io::Result<Option<Scan>> {
    if owner(dir)? != Owner::Paperline {
        return Ok(None);
    }
    let name = format!("{shard:02x}");
    let mut scan = Scan::default();
    let mut left = cap;
    match fs::symlink_metadata(dir.join(&name)) {
        Ok(meta) if meta.is_dir() => scan.read_shard(&dir.join(&name), &name, now, &mut left),
        Ok(_) => scan.failures += 1,
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    scan.evict(share(budget), keep);
    Ok(Some(scan))
}

/// What the startup pass counted.
#[derive(Debug, Default)]
pub(crate) struct Startup {
    /// Shards read whole, with their bytes after eviction.
    pub(crate) counted: Vec<(usize, u64)>,
    /// Everything the pass did, summed over the root and the shards it read.
    pub(crate) sums: Scan,
}

/// The pass when a thumbnailer starts: deletes files in `dir`'s root that are not the tag, then
/// reads shards (sweeping each and bringing it under its share of `budget`) until `cap` entries
/// were visited. `None` when `dir` is missing or not Paperline's (nothing read or deleted).
pub(crate) fn startup_pass(
    dir: &Path,
    budget: u64,
    now: SystemTime,
    cap: usize,
) -> io::Result<Option<Startup>> {
    if owner(dir)? != Owner::Paperline {
        return Ok(None);
    }
    let mut out = Startup::default();
    let mut left = cap;
    for entry in fs::read_dir(dir)? {
        if left == 0 {
            out.sums.capped = true;
            break;
        }
        left -= 1;
        let Ok(entry) = entry else {
            out.sums.failures += 1;
            continue;
        };
        let Ok(file_type) = entry.file_type() else {
            out.sums.failures += 1;
            continue;
        };
        let name = entry.file_name();
        if name == TAG_NAME && file_type.is_file() {
            continue;
        }
        if !file_type.is_dir() {
            out.sums.remove(&entry.path(), true);
            continue;
        }
        let Some(shard) = shard_name(&name).and_then(|s| usize::from_str_radix(s, 16).ok()) else {
            out.sums.dirs_left += 1;
            continue;
        };
        let mut scan = Scan::default();
        scan.read_shard(&entry.path(), &format!("{shard:02x}"), now, &mut left);
        scan.evict(share(budget), None);
        if !scan.capped {
            out.counted.push((shard, scan.total));
        }
        let s = &mut out.sums;
        s.total = s.total.saturating_add(scan.total);
        s.capped |= scan.capped;
        s.parts_removed += scan.parts_removed;
        s.foreign_removed += scan.foreign_removed;
        s.evicted += scan.evicted;
        s.dirs_left += scan.dirs_left;
        s.failures += scan.failures;
        if scan.capped {
            break;
        }
    }
    Ok(Some(out))
}

/// The bookkeeping between passes, per shard.
#[derive(Debug)]
struct State {
    /// Bytes on disk as a whole-shard pass counted them, plus every write since; `None` until a
    /// pass has read the shard whole (never a partial figure).
    usage: Vec<Option<u64>>,
    /// Bytes ever written to each shard (a running total).
    written: Vec<u64>,
    /// After a pass that could not get the shard under its share: `written` must reach this
    /// before the next pass of that shard.
    retry_at: Vec<u64>,
    /// The shard needs a pass.
    pending: Vec<bool>,
    /// The file written last in each shard (its pass never deletes it).
    last: Vec<Option<PathBuf>>,
    /// The startup pass has not run yet.
    startup: bool,
    /// A pass thread is running.
    busy: bool,
    /// Shard passes recorded (tests count them).
    passes: u64,
}

/// One cache directory's disk budget, shared by its thumbnailer and its pass threads.
pub(crate) struct Disk {
    dir: PathBuf,
    budget: u64,
    cap: usize,
    state: Mutex<State>,
    /// The last pass thread started (tests wait for it).
    worker: Mutex<Option<JoinHandle<()>>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Marks the pass thread gone if it panics, so later writes can start another.
struct OnPanic<'a>(&'a Disk);

impl Drop for OnPanic<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            lock(&self.0.state).busy = false;
        }
    }
}

impl Disk {
    /// The disk side of a cache in `dir` with `budget` bytes, passes visiting at most `cap`
    /// entries; its startup pass starts on a thread of its own.
    pub(crate) fn start(dir: PathBuf, budget: u64, cap: usize) -> Arc<Disk> {
        let disk = Arc::new(Disk {
            dir,
            budget,
            cap,
            state: Mutex::new(State {
                usage: vec![None; SHARDS],
                written: vec![0; SHARDS],
                retry_at: vec![0; SHARDS],
                pending: vec![false; SHARDS],
                last: vec![None; SHARDS],
                startup: true,
                busy: true,
                passes: 0,
            }),
            worker: Mutex::new(None),
        });
        disk.spawn();
        disk
    }

    /// Starts the pass thread (the caller has set `busy`).
    fn spawn(self: &Arc<Self>) {
        let disk = Arc::clone(self);
        let spawned = std::thread::Builder::new()
            .name("pl-thumbs-disk".into())
            .spawn(move || disk.run());
        match spawned {
            Ok(handle) => *lock(&self.worker) = Some(handle),
            Err(e) => {
                lock(&self.state).busy = false;
                tracing::warn!(io = ?e.kind(), "thumbnail cache maintenance did not start");
            }
        }
    }

    /// The pass thread: the startup pass if due, then every pending shard, then it ends.
    fn run(&self) {
        let _guard = OnPanic(self);
        let startup = std::mem::take(&mut lock(&self.state).startup);
        if startup {
            self.startup();
        }
        loop {
            let job = {
                let mut state = lock(&self.state);
                match state.pending.iter().position(|p| *p) {
                    Some(shard) => {
                        if let Some(p) = state.pending.get_mut(shard) {
                            *p = false;
                        }
                        let mark = state.written.get(shard).copied().unwrap_or(0);
                        let keep = state.last.get(shard).cloned().flatten();
                        Some((shard, mark, keep))
                    }
                    None => {
                        state.busy = false;
                        None
                    }
                }
            };
            let Some((shard, mark, keep)) = job else {
                return;
            };
            let pass = shard_pass(
                &self.dir,
                shard,
                keep.as_deref(),
                self.budget,
                SystemTime::now(),
                self.cap,
            );
            self.record(shard, mark, pass);
        }
    }

    /// Runs the startup pass and records the shards it counted.
    fn startup(&self) {
        let marks = lock(&self.state).written.clone();
        // Per shard: the bytes found on disk, or `None` when the pass could not tell.
        let found: Vec<Option<u64>> = match owner(&self.dir) {
            // Nothing of Paperline's is there, and nothing of it will be written into a directory
            // with other contents: nothing to count.
            Ok(Owner::Missing | Owner::Untagged) => vec![Some(0); SHARDS],
            // A damaged tag may hold Paperline's files that a write will adopt by repairing it;
            // another program's tag, or a tag that cannot be read, tells nothing: unknown, so the
            // first write to each shard counts it.
            Ok(Owner::Damaged | Owner::Other) => vec![None; SHARDS],
            Err(e) => {
                tracing::debug!(io = ?e.kind(), "thumbnail cache tag not read");
                vec![None; SHARDS]
            }
            Ok(Owner::Paperline) => {
                match startup_pass(&self.dir, self.budget, SystemTime::now(), self.cap) {
                    Ok(Some(out)) => {
                        log_scan("thumbnail cache startup pass", &out.sums);
                        // Read whole, a shard the pass did not meet holds nothing.
                        let unmet = if out.sums.capped { None } else { Some(0) };
                        let mut found = vec![unmet; SHARDS];
                        for (shard, bytes) in out.counted {
                            if let Some(f) = found.get_mut(shard) {
                                *f = Some(bytes);
                            }
                        }
                        found
                    }
                    // The tag changed since it was read: count each shard on its first write.
                    Ok(None) => vec![None; SHARDS],
                    Err(e) => {
                        tracing::debug!(io = ?e.kind(), "thumbnail cache startup pass failed");
                        vec![None; SHARDS]
                    }
                }
            }
        };
        let share = share(self.budget);
        let mut guard = lock(&self.state);
        let state = &mut *guard;
        for (shard, bytes) in found.into_iter().enumerate() {
            let written = state.written.get(shard).copied().unwrap_or(0);
            let since = written.saturating_sub(marks.get(shard).copied().unwrap_or(0));
            let usage = bytes.map(|b| b.saturating_add(since));
            if let Some(u) = state.usage.get_mut(shard) {
                *u = usage;
            }
            // A write during the pass asked for a pass of a shard the pass has now counted.
            if let Some(p) = state.pending.get_mut(shard) {
                *p = *p && usage.is_none_or(|u| u > share);
            }
        }
    }

    /// Records a shard pass: its count (whole shard) or none (stopped by the cap), and a back-off
    /// when it could not get the shard under its share.
    fn record(&self, shard: usize, mark: u64, pass: io::Result<Option<Scan>>) {
        let share = share(self.budget);
        let mut state = lock(&self.state);
        state.passes += 1;
        let written = state.written.get(shard).copied().unwrap_or(0);
        let since = written.saturating_sub(mark);
        let (usage, stuck) = match pass {
            Ok(Some(scan)) => {
                log_scan("thumbnail cache pass", &scan);
                if scan.capped {
                    (None, scan.evicted == 0)
                } else {
                    let usage = scan.total.saturating_add(since);
                    (Some(usage), scan.total > share)
                }
            }
            Ok(None) => (None, true),
            Err(e) => {
                tracing::debug!(io = ?e.kind(), "thumbnail cache pass failed");
                (None, true)
            }
        };
        if let Some(u) = state.usage.get_mut(shard) {
            *u = usage;
        }
        if let Some(r) = state.retry_at.get_mut(shard) {
            *r = if stuck {
                written.saturating_add(share / 10)
            } else {
                0
            };
        }
    }

    /// A thumbnail of `bytes` bytes was written at `path`: counts it against its shard, and starts
    /// a pass for the shard when its count is unknown or over its share (unless backing off).
    pub(crate) fn wrote(self: &Arc<Self>, bytes: u64, path: &Path) {
        let Some(shard) = shard_of(path).filter(|s| *s < SHARDS) else {
            return;
        };
        let share = share(self.budget);
        let start = {
            let mut guard = lock(&self.state);
            let state = &mut *guard;
            let (Some(written), Some(usage), Some(retry_at), Some(pending), Some(last)) = (
                state.written.get_mut(shard),
                state.usage.get_mut(shard),
                state.retry_at.get(shard),
                state.pending.get_mut(shard),
                state.last.get_mut(shard),
            ) else {
                return;
            };
            *written = written.saturating_add(bytes);
            if let Some(u) = usage.as_mut() {
                *u = u.saturating_add(bytes);
            }
            *last = Some(path.to_owned());
            if *written >= *retry_at && usage.is_none_or(|u| u > share) {
                *pending = true;
            }
            let start = *pending && !state.busy;
            if start {
                state.busy = true;
            }
            start
        };
        if start {
            self.spawn();
        }
    }

    /// One shard's share of the budget: the largest thumbnail file written.
    pub(crate) fn share(&self) -> u64 {
        share(self.budget)
    }

    /// Waits until no pass thread is running.
    #[cfg(test)]
    pub(crate) fn wait_idle(&self) {
        loop {
            let handle = lock(&self.worker).take();
            match handle {
                Some(handle) => {
                    let _ = handle.join();
                }
                None if !lock(&self.state).busy => return,
                None => std::thread::yield_now(),
            }
        }
    }

    /// The bytes counted for `shard`.
    #[cfg(test)]
    pub(crate) fn usage(&self, shard: usize) -> Option<u64> {
        lock(&self.state).usage.get(shard).copied().flatten()
    }
}

/// Logs what a pass did, counts only.
fn log_scan(what: &'static str, scan: &Scan) {
    tracing::debug!(
        bytes = scan.total,
        thumbnails = scan.thumbs.len(),
        evicted = scan.evicted,
        parts_removed = scan.parts_removed,
        foreign_removed = scan.foreign_removed,
        dirs_left = scan.dirs_left,
        failures = scan.failures,
        capped = scan.capped,
        "{what}"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    const H: &str = "ab00000000000000000000000000000000000000000000000000000000000000";

    fn hex(i: u32) -> String {
        format!("ab{i:062x}")
    }

    /// Files (not directories) under `dir`, recursively.
    fn files(dir: &Path) -> usize {
        fs::read_dir(dir)
            .unwrap()
            .flatten()
            .map(|e| {
                if e.path().is_dir() {
                    files(&e.path())
                } else {
                    1
                }
            })
            .sum()
    }

    fn set_age(path: &Path, age: Duration) {
        File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(SystemTime::now() - age)
            .unwrap();
    }

    /// A claimed (tagged) cache dir with `n` thumbnails of `len` bytes in shard `ab`, the i-th
    /// modified `n - i` hours ago (so thumbnail 0 is the oldest).
    fn cache(n: u32, len: usize) -> (tempfile::TempDir, Vec<PathBuf>) {
        let dir = tempfile::tempdir().unwrap();
        assert!(claim(dir.path()).unwrap());
        fs::create_dir(dir.path().join("ab")).unwrap();
        let paths = (0..n)
            .map(|i| {
                let p = dir.path().join("ab").join(format!("{}.png", hex(i)));
                fs::write(&p, vec![7; len]).unwrap();
                set_age(&p, Duration::from_secs(3600 * u64::from(n - i)));
                p
            })
            .collect();
        (dir, paths)
    }

    fn pass(dir: &Path, keep: Option<&Path>, share: u64, cap: usize) -> Scan {
        shard_pass(
            dir,
            0xab,
            keep,
            share * SHARDS as u64,
            SystemTime::now(),
            cap,
        )
        .unwrap()
        .unwrap()
    }

    #[test]
    fn names_are_classified_by_shape_alone() {
        let c = |name: &str| classify(OsStr::new(name), "ab");
        assert_eq!(c(&format!("{H}.png")), Kind::Thumb);
        assert_eq!(c(&format!("{H}.png.123.0.part")), Kind::Part);
        for foreign in [
            format!("{H}.PNG"),
            format!("{H}.png.part"),
            format!("{H}.png.1.x.part"),
            format!("{H}.png.1.2.part.bak"),
            format!("{}.png", H.to_uppercase()),
            format!("cd{}.png", &H[2..]),
            format!("{}.png", &H[1..]),
            "notes.txt".to_owned(),
            "é".repeat(40),
        ] {
            assert_eq!(c(&foreign), Kind::Foreign, "{foreign}");
        }
        use std::os::unix::ffi::OsStrExt;
        assert_eq!(
            classify(OsStr::from_bytes(b"\xffab.png"), "ab"),
            Kind::Foreign
        );
        assert_eq!(shard_name(OsStr::new("ab")), Some("ab"));
        for not_shard in ["AB", "abc", "a", "zz", ".."] {
            assert_eq!(shard_name(OsStr::new(not_shard)), None, "{not_shard}");
        }
        assert_eq!(shard_of(Path::new("/c/ab/abcd.png")), Some(0xab));
        assert_eq!(shard_of(Path::new("/c/x")), None);
    }

    #[test]
    fn only_a_new_or_empty_directory_is_claimed() {
        let root = tempfile::tempdir().unwrap();
        let missing = root.path().join("a").join("thumbs");
        assert!(claim(&missing).unwrap(), "created");
        assert_eq!(
            fs::metadata(&missing).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(fs::read(missing.join(TAG_NAME)).unwrap(), TAG);
        assert!(claim(&missing).unwrap(), "already Paperline's");

        let empty = root.path().join("empty");
        fs::create_dir(&empty).unwrap();
        fs::write(empty.join("CACHEDIR.TAG.12.3.part"), b"half").unwrap();
        assert!(claim(&empty).unwrap(), "empty but for a broken tag write");

        let full = root.path().join("full");
        fs::create_dir(&full).unwrap();
        fs::write(full.join(".bashrc"), b"x").unwrap();
        assert!(!claim(&full).unwrap(), "other contents: not Paperline's");
        assert_eq!(files(&full), 1, "left exactly as it was");

        let other = root.path().join("other");
        fs::create_dir(&other).unwrap();
        fs::write(
            other.join(TAG_NAME),
            b"Signature: 8a477f597d28d172789f06886806bc55\n# another program\n",
        )
        .unwrap();
        assert!(!claim(&other).unwrap(), "another program's tag");
        assert_eq!(owner(&other).unwrap(), Owner::Other);
    }

    #[test]
    fn the_startup_sweep_removes_stale_parts_and_foreign_files_and_keeps_the_rest() {
        let (dir, thumbs) = cache(2, 10);
        let root = dir.path();
        let shard = root.join("ab");
        let stale = shard.join(format!("{H}.png.1.2.part"));
        let fresh = shard.join(format!("{H}.png.1.3.part"));
        fs::write(&stale, b"half").unwrap();
        set_age(&stale, STALE_PART + Duration::from_secs(60));
        fs::write(&fresh, b"half").unwrap();
        let foreign_in_shard = shard.join("notes.txt");
        let foreign_in_root = root.join("stray.png");
        fs::write(&foreign_in_shard, b"x").unwrap();
        fs::write(&foreign_in_root, b"x").unwrap();
        let outside = tempfile::tempdir().unwrap();
        let target = outside.path().join("kept.txt");
        fs::write(&target, b"outside").unwrap();
        let link = root.join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let link_dir = root.join("cd");
        std::os::unix::fs::symlink(outside.path(), &link_dir).unwrap();
        let other = root.join("other");
        fs::create_dir(&other).unwrap();
        fs::write(other.join("inside.txt"), b"x").unwrap();

        let out = startup_pass(root, u64::MAX, SystemTime::now(), MAX_SCAN_ENTRIES)
            .unwrap()
            .unwrap();
        let s = &out.sums;
        assert_eq!(s.parts_removed, 1);
        assert_eq!(s.foreign_removed, 4, "{s:?}");
        assert_eq!(s.dirs_left, 1);
        assert_eq!(out.counted, vec![(0xab, 2 * 10 + 4)]);
        assert!(!stale.exists() && fresh.exists());
        assert!(!foreign_in_shard.exists() && !foreign_in_root.exists());
        assert!(fs::symlink_metadata(&link).is_err() && fs::symlink_metadata(&link_dir).is_err());
        assert!(target.exists(), "a link is removed, never followed");
        assert!(
            other.join("inside.txt").exists(),
            "other directories are left alone"
        );
        assert!(thumbs.iter().all(|p| p.exists()));
        assert_eq!(fs::read(root.join(TAG_NAME)).unwrap(), TAG);
    }

    #[test]
    fn a_directory_that_is_not_paperlines_is_never_read_or_changed() {
        let (dir, _) = cache(1, 10);
        let stray = dir.path().join("stray.txt");
        fs::write(&stray, b"x").unwrap();
        fs::write(dir.path().join("ab").join("blob"), b"x").unwrap();
        fs::remove_file(dir.path().join(TAG_NAME)).unwrap();
        let now = SystemTime::now();
        for tag in [
            None,
            Some(&b"Signature: 8a477f597d28d172789f06886806bc55\n# another\n"[..]),
        ] {
            if let Some(tag) = tag {
                fs::write(dir.path().join(TAG_NAME), tag).unwrap();
            }
            assert!(
                startup_pass(dir.path(), 0, now, MAX_SCAN_ENTRIES)
                    .unwrap()
                    .is_none()
            );
            assert!(
                shard_pass(dir.path(), 0xab, None, 0, now, MAX_SCAN_ENTRIES)
                    .unwrap()
                    .is_none()
            );
        }
        assert!(stray.exists());
        assert_eq!(files(dir.path()), 4);
        let missing = dir.path().join("missing");
        assert!(
            startup_pass(&missing, 0, now, MAX_SCAN_ENTRIES)
                .unwrap()
                .is_none()
        );
        assert!(!missing.exists());
    }

    #[test]
    fn a_shard_over_its_share_goes_to_90_percent_oldest_first_never_the_kept_file() {
        // Ten thumbnails of 100 B, 1,000 B in all, over a share of 900 B: down to at most 810 B.
        let (dir, paths) = cache(10, 100);
        let keep = paths[0].clone(); // the oldest
        let scan = pass(dir.path(), Some(&keep), 900, MAX_SCAN_ENTRIES);
        assert_eq!((scan.total, scan.evicted, scan.capped), (800, 2, false));
        assert!(keep.exists(), "the file just written survives");
        assert!(
            !paths[1].exists() && !paths[2].exists(),
            "the oldest others go"
        );
        assert!(paths[3..].iter().all(|p| p.exists()));
        let scan = pass(dir.path(), None, 900, MAX_SCAN_ENTRIES);
        assert_eq!((scan.total, scan.evicted), (800, 0), "under its share");
        assert_eq!(share(900 * SHARDS as u64), 900);
        assert_eq!(share(0), 1);
    }

    #[test]
    fn a_thumbnail_read_since_the_scan_is_not_evicted() {
        let (dir, paths) = cache(3, 100);
        let mut scan = pass(dir.path(), None, u64::MAX / 512, MAX_SCAN_ENTRIES);
        set_age(&paths[0], Duration::ZERO);
        scan.evict(150, None);
        assert!(paths[0].exists(), "touched after the scan");
        assert!(!paths[1].exists() && !paths[2].exists());
        assert_eq!(scan.total, 100);
    }

    #[test]
    fn a_pass_stopped_by_the_cap_deletes_the_older_half_of_what_it_saw() {
        let (dir, paths) = cache(10, 1);
        let scan = pass(dir.path(), None, u64::MAX / 512, 6);
        assert!(scan.capped);
        assert_eq!(
            scan.evicted, 3,
            "half of the six seen, though far under the share"
        );
        assert_eq!(paths.iter().filter(|p| p.exists()).count(), 7);
        let out = startup_pass(dir.path(), u64::MAX, SystemTime::now(), 4)
            .unwrap()
            .unwrap();
        assert!(out.sums.capped);
        assert!(
            out.counted.is_empty(),
            "a shard read in part is not counted"
        );
    }

    #[test]
    fn repeated_writes_bring_a_shard_with_more_tiny_files_than_the_cap_under_its_share() {
        // 300 files of 10 B (3,000 B) in one shard, a share of 1,000 B, passes of 20 entries.
        let (dir, _) = cache(300, 10);
        let share = 1000;
        let disk = Disk::start(dir.path().to_owned(), share * SHARDS as u64, 20);
        disk.wait_idle();
        let bytes = |dir: &Path| -> u64 {
            fs::read_dir(dir.join("ab"))
                .unwrap()
                .flatten()
                .map(|e| e.metadata().unwrap().len())
                .sum()
        };
        let mut writes = 0;
        let mut last = PathBuf::new();
        while bytes(dir.path()) > share && writes < 100 {
            last = dir
                .path()
                .join("ab")
                .join(format!("{}.png", hex(1000 + writes)));
            fs::write(&last, [1; 10]).unwrap();
            disk.wrote(10, &last);
            disk.wait_idle();
            writes += 1;
        }
        assert!(
            bytes(dir.path()) <= share,
            "{} B after {writes} writes",
            bytes(dir.path())
        );
        assert!(writes > 1, "it took several bounded passes");
        assert!(last.exists(), "never the file just written");
        let now = bytes(dir.path());
        assert!(
            disk.usage(0xab).is_none_or(|u| u == now),
            "a shard read in part is never given a partial figure"
        );
    }

    #[test]
    fn a_shard_that_cannot_get_under_its_share_backs_off() {
        let (dir, paths) = cache(4, 100);
        let shard = dir.path().join("ab");
        fs::set_permissions(&shard, fs::Permissions::from_mode(0o500)).unwrap();
        if fs::write(shard.join("probe"), b"x").is_ok() {
            let _ = fs::remove_file(shard.join("probe"));
            fs::set_permissions(&shard, fs::Permissions::from_mode(0o700)).unwrap();
            use std::io::Write;
            let _ = writeln!(
                io::stderr(),
                "SKIPPED thumbs::disk::tests::a_shard_that_cannot_get_under_its_share_backs_off: running as root, directory permissions do not apply"
            );
            return;
        }
        let share = 200;
        let disk = Disk::start(
            dir.path().to_owned(),
            share * SHARDS as u64,
            MAX_SCAN_ENTRIES,
        );
        disk.wait_idle();
        assert_eq!(disk.usage(0xab), Some(400), "counted, could not evict");
        let at = paths[3].clone();
        let passes = |disk: &Disk| lock(&disk.state).passes;
        disk.wrote(1, &at);
        disk.wait_idle();
        assert_eq!(passes(&disk), 1);
        assert_eq!(
            lock(&disk.state).retry_at[0xab],
            1 + share / 10,
            "a stuck pass backs off a tenth of the share"
        );
        for _ in 0..5 {
            disk.wrote(1, &at);
            disk.wait_idle();
        }
        assert_eq!(passes(&disk), 1, "no pass while backing off");
        disk.wrote(20, &at);
        disk.wait_idle();
        assert_eq!(
            passes(&disk),
            2,
            "a tenth of the share later, it tries again"
        );
        fs::set_permissions(&shard, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(paths.iter().all(|p| p.exists()));
        let scan = pass(dir.path(), Some(&at), share, MAX_SCAN_ENTRIES);
        assert_eq!(scan.evicted, 3, "deletable again: down to the kept file");
    }

    #[test]
    fn the_tag_is_owner_only_and_never_replaced() {
        let dir = tempfile::tempdir().unwrap();
        assert!(claim(dir.path()).unwrap());
        let tag = dir.path().join(TAG_NAME);
        assert_eq!(fs::read(&tag).unwrap(), TAG);
        assert!(TAG.starts_with(b"Signature: 8a477f597d28d172789f06886806bc55\n"));
        assert_eq!(
            fs::metadata(&tag).unwrap().permissions().mode() & 0o777,
            0o600
        );
        fs::write(&tag, b"someone else's").unwrap();
        assert!(!claim(dir.path()).unwrap());
        assert_eq!(fs::read(&tag).unwrap(), b"someone else's");
        assert_eq!(files(dir.path()), 1, "no .part left");
    }

    #[test]
    fn an_access_is_recorded_at_most_once_a_day() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("t");
        fs::write(&p, b"x").unwrap();
        let mtime = |p: &Path| fs::metadata(p).unwrap().modified().unwrap();
        let now = SystemTime::now();
        set_age(&p, TOUCH_AFTER - Duration::from_secs(3600));
        let before = mtime(&p);
        touch_if_stale(&File::open(&p).unwrap(), now);
        assert_eq!(mtime(&p), before, "23 h: not touched");
        set_age(&p, TOUCH_AFTER + Duration::from_secs(3600));
        touch_if_stale(&File::open(&p).unwrap(), now);
        assert_eq!(mtime(&p), now, "25 h: touched, through a read-only handle");
        File::options()
            .write(true)
            .open(&p)
            .unwrap()
            .set_modified(now + TOUCH_AFTER + Duration::from_secs(3600))
            .unwrap();
        touch_if_stale(&File::open(&p).unwrap(), now);
        assert_eq!(mtime(&p), now, "a time a day in the future is corrected");
    }

    #[test]
    fn a_file_that_cannot_be_deleted_is_counted_not_fatal() {
        let (dir, paths) = cache(4, 100);
        let shard = dir.path().join("ab");
        fs::set_permissions(&shard, fs::Permissions::from_mode(0o500)).unwrap();
        let probe = shard.join("probe");
        if fs::write(&probe, b"x").is_ok() {
            let _ = fs::remove_file(&probe);
            fs::set_permissions(&shard, fs::Permissions::from_mode(0o700)).unwrap();
            use std::io::Write;
            let _ = writeln!(
                io::stderr(),
                "SKIPPED thumbs::disk::tests::a_file_that_cannot_be_deleted_is_counted_not_fatal: running as root, directory permissions do not apply"
            );
            return;
        }
        let scan = pass(dir.path(), Some(&paths[3]), 200, MAX_SCAN_ENTRIES);
        fs::set_permissions(&shard, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!((scan.evicted, scan.failures, scan.total), (0, 3, 400));
        assert!(paths.iter().all(|p| p.exists()));
    }

    #[test]
    fn after_a_whole_startup_pass_writes_under_the_share_start_no_pass() {
        let dir = tempfile::tempdir().unwrap();
        let thumbs = dir.path().join("thumbs");
        let disk = Disk::start(thumbs.clone(), 1 << 20, MAX_SCAN_ENTRIES);
        disk.wait_idle();
        assert_eq!(
            disk.usage(0x12),
            Some(0),
            "a missing directory holds nothing"
        );
        assert!(claim(&thumbs).unwrap());
        fs::create_dir(thumbs.join("12")).unwrap();
        let p = thumbs.join("12").join(format!("12{}.png", "0".repeat(62)));
        fs::write(&p, [0; 10]).unwrap();
        disk.wrote(10, &p);
        disk.wait_idle();
        assert_eq!(lock(&disk.state).passes, 0, "counted already: no pass");
        assert_eq!(disk.usage(0x12), Some(10));

        // A startup pass stopped by its cap knows only the shards it read whole.
        let (big, _) = cache(30, 10);
        let disk = Disk::start(big.path().to_owned(), u64::MAX, 5);
        disk.wait_idle();
        assert_eq!(disk.usage(0xab), None);
        assert_eq!(disk.usage(0x12), None, "unread: unknown, not zero");
    }

    #[test]
    fn a_damaged_tag_in_a_directory_of_paperlines_own_layout_is_written_again() {
        let (dir, thumbs) = cache(3, 10);
        let tag = dir.path().join(TAG_NAME);
        let part = dir.path().join("ab").join(format!("{H}.png.1.2.part"));
        fs::write(&part, b"half").unwrap();
        for damaged in [&b""[..], &TAG[..SIGNATURE_LINE + 1], &TAG[..TAG.len() - 1]] {
            fs::write(&tag, damaged).unwrap();
            assert_eq!(owner(dir.path()).unwrap(), Owner::Damaged, "{damaged:?}");
            assert!(
                startup_pass(dir.path(), 0, SystemTime::now(), MAX_SCAN_ENTRIES)
                    .unwrap()
                    .is_none(),
                "no pass until it is repaired"
            );
            assert!(claim(dir.path()).unwrap(), "{damaged:?}: repaired");
            assert_eq!(fs::read(&tag).unwrap(), TAG);
        }
        assert!(
            thumbs.iter().all(|p| p.exists()) && part.exists(),
            "nothing else touched"
        );
        assert_eq!(files(dir.path()), 5, "no .part of the tag left");
    }

    #[test]
    fn a_standard_tag_or_a_short_prefix_is_another_programs_and_never_adopted() {
        let root = tempfile::tempdir().unwrap();
        let signature = &TAG[..SIGNATURE_LINE - 1];
        assert_eq!(signature, b"Signature: 8a477f597d28d172789f06886806bc55");
        for (i, theirs) in [signature, &TAG[..SIGNATURE_LINE], &TAG[..20]]
            .into_iter()
            .enumerate()
        {
            // An empty directory, and one of Paperline's own layout.
            let empty = root.path().join(format!("empty{i}"));
            fs::create_dir(&empty).unwrap();
            let (ours, _) = cache(2, 10);
            for dir in [empty.as_path(), ours.path()] {
                fs::write(dir.join(TAG_NAME), theirs).unwrap();
                assert_eq!(owner(dir).unwrap(), Owner::Other, "{theirs:?}");
                assert!(!claim(dir).unwrap(), "{theirs:?}: never adopted");
                assert_eq!(fs::read(dir.join(TAG_NAME)).unwrap(), theirs);
            }
        }
    }

    #[test]
    fn a_tag_that_cannot_be_read_is_unknown_not_damaged() {
        let (dir, thumbs) = cache(2, 10);
        let tag = dir.path().join(TAG_NAME);
        // A read error whoever runs the test: a directory where the tag should be.
        fs::remove_file(&tag).unwrap();
        fs::create_dir(&tag).unwrap();
        assert!(owner(dir.path()).is_err(), "unknown");
        assert!(claim(dir.path()).is_err(), "a write tries again later");
        assert!(startup_pass(dir.path(), 0, SystemTime::now(), MAX_SCAN_ENTRIES).is_err());
        assert!(
            shard_pass(
                dir.path(),
                0xab,
                None,
                0,
                SystemTime::now(),
                MAX_SCAN_ENTRIES
            )
            .is_err()
        );
        let disk = Disk::start(dir.path().to_owned(), 0, MAX_SCAN_ENTRIES);
        disk.wait_idle();
        assert_eq!(disk.usage(0xab), None, "nothing counted");
        assert!(thumbs.iter().all(|p| p.exists()), "nothing deleted");
        fs::remove_dir(&tag).unwrap();
        fs::write(&tag, TAG).unwrap();
        assert!(claim(dir.path()).unwrap(), "readable again: Paperline's");

        // Permissions: an unreadable tag is an error too, not a damaged tag to write over.
        fs::set_permissions(&tag, fs::Permissions::from_mode(0o000)).unwrap();
        if File::open(&tag).is_ok() {
            fs::set_permissions(&tag, fs::Permissions::from_mode(0o600)).unwrap();
            use std::io::Write;
            let _ = writeln!(
                io::stderr(),
                "SKIPPED thumbs::disk::tests::a_tag_that_cannot_be_read_is_unknown_not_damaged (permission part): running as root, file permissions do not apply"
            );
            return;
        }
        assert!(claim(dir.path()).is_err());
        fs::set_permissions(&tag, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(fs::read(&tag).unwrap(), TAG, "left as it was");
        assert!(claim(dir.path()).unwrap());
    }

    #[test]
    fn after_a_repair_the_files_already_there_are_counted() {
        // 1,000 B in shard ab under a damaged tag, a share of 500 B.
        let (dir, _) = cache(10, 100);
        fs::write(dir.path().join(TAG_NAME), b"").unwrap();
        let share = 500;
        let disk = Disk::start(
            dir.path().to_owned(),
            share * SHARDS as u64,
            MAX_SCAN_ENTRIES,
        );
        disk.wait_idle();
        assert_eq!(disk.usage(0xab), None, "a damaged tag: unknown, not empty");
        assert_eq!(disk.usage(0x12), None);
        assert!(claim(dir.path()).unwrap(), "repaired by the first write");
        let new = dir.path().join("ab").join(format!("{}.png", hex(999)));
        fs::write(&new, [1; 100]).unwrap();
        disk.wrote(100, &new);
        disk.wait_idle();
        let bytes: u64 = fs::read_dir(dir.path().join("ab"))
            .unwrap()
            .flatten()
            .map(|e| e.metadata().unwrap().len())
            .sum();
        assert!(bytes <= share, "{bytes} B in a shard of {share} B");
        assert!(new.exists());
        assert_eq!(disk.usage(0xab), Some(bytes));
    }

    #[test]
    fn a_damaged_tag_beside_anything_else_leaves_the_directory_alone() {
        let root = tempfile::tempdir().unwrap();
        for (i, other) in ["notes.txt", "ab/blob", "cd/inner/x"]
            .into_iter()
            .enumerate()
        {
            let dir = root.path().join(format!("d{i}"));
            fs::create_dir(&dir).unwrap();
            fs::create_dir_all(dir.join("ab")).unwrap();
            fs::write(dir.join("ab").join(format!("{H}.png")), b"x").unwrap();
            let path = dir.join(other);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, b"theirs").unwrap();
            fs::write(dir.join(TAG_NAME), b"").unwrap();
            assert!(!claim(&dir).unwrap(), "{other}: not Paperline's");
            assert_eq!(fs::read(dir.join(TAG_NAME)).unwrap(), b"", "{other}");
            assert_eq!(fs::read(&path).unwrap(), b"theirs");
        }
        // More entries than the cap: not read whole, so not taken.
        let (big, _) = cache(5, 1);
        fs::write(big.path().join(TAG_NAME), b"").unwrap();
        assert!(!only_our_layout(big.path(), 4).unwrap());
        assert!(only_our_layout(big.path(), MAX_SCAN_ENTRIES).unwrap());
    }
}
