// SPDX-License-Identifier: AGPL-3.0-or-later
//! The thumbnail cache directory on disk: its `CACHEDIR.TAG`, the sweep when a [`super::Thumbnailer`]
//! starts, and the disk budget with its eviction. Task C9 (pre-review fixes).
//!
//! Every pass runs on a short-lived background thread of its own, never on the thread that asked
//! for a thumbnail, and visits at most [`MAX_SCAN_ENTRIES`] directory entries. A pass deletes
//! nothing unless the directory carries Paperline's own `CACHEDIR.TAG` (written with the first
//! thumbnail), so a cache directory given by mistake (the account's cache root, a blob store) never
//! loses a file. Symbolic links are never followed, and directories are never deleted. Failures are
//! logged with counts and I/O kinds only, never paths, and never fail a thumbnail request.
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
use std::fs::{self, File};
use std::io::{self, ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime};

/// The tag's file name (Cache Directory Tagging Specification): backup tools skip a directory that
/// holds it, and Paperline deletes files only in a directory whose tag is exactly [`TAG`].
pub(crate) const TAG_NAME: &str = "CACHEDIR.TAG";

/// The tag's contents: the specification's signature line, then comments naming Paperline.
pub(crate) const TAG: &[u8] = b"Signature: 8a477f597d28d172789f06886806bc55\n\
# This file is a cache directory tag created by Paperline for its page thumbnails.\n\
# For information about cache directory tags see https://bford.info/cachedir/\n";

/// An eviction pass deletes the oldest thumbnails until the directory holds at most this share of
/// its budget (controller decision: 90 %).
const LOW_WATER_PERCENT: u64 = 90;

/// Most directory entries one pass visits (the root's and its shards' entries together): enough
/// for the budget's worth of thumbnails of 3 KiB or more. Past it the pass works with what it saw
/// (logged at debug level).
pub(crate) const MAX_SCAN_ENTRIES: usize = 100_000;

/// A `.part` file older than this was left by a write that never finished (a crash): the startup
/// sweep deletes it.
pub(crate) const STALE_PART: Duration = Duration::from_secs(60 * 60);

/// A disk hit records the access in the file's modification time only when that time is older than
/// this, so eviction is roughly least-recently-used without a write per read.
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
        return Kind::Thumb;
    }
    let part = rest
        .strip_prefix(".png.")
        .and_then(|r| r.strip_suffix(".part"))
        .and_then(|r| r.split_once('.'))
        .is_some_and(|(pid, n)| is_digits(pid) && is_digits(n));
    if part { Kind::Part } else { Kind::Foreign }
}

/// How long ago `mtime` was; a time in the future is no time ago.
fn age(now: SystemTime, mtime: SystemTime) -> Duration {
    now.duration_since(mtime).unwrap_or(Duration::ZERO)
}

/// Whether `dir` holds Paperline's tag, exactly. A missing directory is `Ok(None)`.
fn tagged(dir: &Path) -> io::Result<Option<bool>> {
    let file = match File::open(dir.join(TAG_NAME)) {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::NotFound => {
            return match fs::symlink_metadata(dir) {
                Ok(_) => Ok(Some(false)),
                Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
                Err(e) => Err(e),
            };
        }
        Err(e) => return Err(e),
    };
    let mut bytes = Vec::new();
    file.take(TAG.len() as u64 + 1).read_to_end(&mut bytes)?;
    Ok(Some(bytes == TAG))
}

/// Writes Paperline's tag into `dir` (mode 0600, as a `.part` renamed into place) unless a file of
/// that name exists.
pub(crate) fn ensure_tag(dir: &Path) -> io::Result<()> {
    let tag = dir.join(TAG_NAME);
    match fs::symlink_metadata(&tag) {
        Ok(_) => Ok(()),
        Err(e) if e.kind() == ErrorKind::NotFound => {
            let tmp = super::part_path(&tag);
            let written = super::write_new(&tmp, TAG).and_then(|()| fs::rename(&tmp, &tag));
            if written.is_err() {
                let _ = fs::remove_file(&tmp);
            }
            written
        }
        Err(e) => Err(e),
    }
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
    /// Thumbnail files, as seen.
    pub(crate) thumbs: Vec<Entry>,
    /// Bytes of the thumbnails and `.part` files on disk (less what the pass deleted).
    pub(crate) total: u64,
    /// The pass stopped at [`MAX_SCAN_ENTRIES`].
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
    /// Deletes `path` (a file or a symbolic link), counting it in `removed` or as a failure.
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

    /// Visits one shard's entries; false when the entry cap was reached.
    fn shard(
        &mut self,
        dir: &Path,
        shard: &str,
        sweep: bool,
        now: SystemTime,
        left: &mut usize,
    ) -> bool {
        let Ok(entries) = fs::read_dir(dir) else {
            self.failures += 1;
            return true;
        };
        for entry in entries {
            if *left == 0 {
                self.capped = true;
                return false;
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
                if sweep {
                    self.remove(&entry.path(), true);
                }
                continue;
            }
            let Ok(meta) = entry.metadata() else {
                self.failures += 1;
                continue;
            };
            let mtime = meta.modified().unwrap_or(now);
            if kind == Kind::Part && sweep && age(now, mtime) > STALE_PART {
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
        true
    }

    /// Deletes the least recently used thumbnails (oldest modification time first) until the
    /// total is at most [`LOW_WATER_PERCENT`] of `budget`, if it is over `budget`; never `keep`.
    /// A thumbnail whose modification time changed since the scan (a hit, a rewrite) is skipped.
    fn evict(&mut self, budget: u64, keep: Option<&Path>) {
        if self.total <= budget {
            return;
        }
        let target = u64::try_from(u128::from(budget) * u128::from(LOW_WATER_PERCENT) / 100)
            .unwrap_or(budget);
        let mut thumbs = std::mem::take(&mut self.thumbs);
        thumbs.sort_by_key(|e| e.mtime);
        let mut kept = Vec::with_capacity(thumbs.len());
        for entry in thumbs {
            if self.total <= target || keep == Some(entry.path.as_path()) {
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
                }
                Err(e) if e.kind() == ErrorKind::NotFound => {
                    self.total = self.total.saturating_sub(entry.len);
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

/// One maintenance pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Pass {
    /// When a thumbnailer starts: sweep stale `.part` files and foreign files, count, evict if over.
    Startup,
    /// A write took the directory over budget: count and evict, never the file just written.
    Evict(PathBuf),
}

/// What a pass found.
#[derive(Debug)]
pub(crate) enum Outcome {
    /// The directory does not exist yet.
    Missing,
    /// The directory has no `CACHEDIR.TAG`, or one that is not Paperline's: nothing was deleted.
    NotOurs,
    /// The pass ran.
    Done(Scan),
}

/// Runs `pass` over `dir` at time `now`, visiting at most `cap` entries.
pub(crate) fn maintain(
    dir: &Path,
    budget: u64,
    pass: &Pass,
    now: SystemTime,
    cap: usize,
) -> io::Result<Outcome> {
    match tagged(dir)? {
        None => return Ok(Outcome::Missing),
        Some(false) => return Ok(Outcome::NotOurs),
        Some(true) => {}
    }
    let sweep = *pass == Pass::Startup;
    let mut scan = Scan::default();
    let mut left = cap;
    for entry in fs::read_dir(dir)? {
        if left == 0 {
            scan.capped = true;
            break;
        }
        left -= 1;
        let Ok(entry) = entry else {
            scan.failures += 1;
            continue;
        };
        let Ok(file_type) = entry.file_type() else {
            scan.failures += 1;
            continue;
        };
        let name = entry.file_name();
        if name == TAG_NAME && file_type.is_file() {
            continue;
        }
        if file_type.is_dir() {
            match shard_name(&name) {
                Some(shard) => {
                    if !scan.shard(&entry.path(), shard, sweep, now, &mut left) {
                        break;
                    }
                }
                None => scan.dirs_left += 1,
            }
        } else if sweep {
            scan.remove(&entry.path(), true);
        }
    }
    let keep = match pass {
        Pass::Evict(path) => Some(path.as_path()),
        Pass::Startup => None,
    };
    scan.evict(budget, keep);
    Ok(Outcome::Done(scan))
}

/// The bookkeeping between passes.
#[derive(Debug, Default)]
struct State {
    /// Bytes on disk as the last pass counted them, plus every write since: never less than the
    /// truth while this process is the only writer, so a pass runs no later than it should.
    usage: u64,
    /// A pass is running.
    busy: bool,
    /// Bytes written since the running pass started (added to its count when it ends).
    during: u64,
}

/// One cache directory's disk budget, shared by its thumbnailer and its pass threads.
pub(crate) struct Disk {
    dir: PathBuf,
    budget: u64,
    state: Mutex<State>,
    /// The last pass thread started (tests wait for it).
    worker: Mutex<Option<JoinHandle<()>>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Marks the directory idle when a pass ends, even if it panicked.
struct Idle<'a>(&'a Disk);

impl Drop for Idle<'_> {
    fn drop(&mut self) {
        lock(&self.0.state).busy = false;
    }
}

impl Disk {
    /// The disk side of a cache in `dir` with `budget` bytes. Touches nothing.
    pub(crate) fn new(dir: PathBuf, budget: u64) -> Arc<Disk> {
        Arc::new(Disk {
            dir,
            budget,
            state: Mutex::new(State::default()),
            worker: Mutex::new(None),
        })
    }

    /// Starts `pass` on a thread of its own, unless a pass is running.
    pub(crate) fn start(self: &Arc<Self>, pass: Pass) {
        {
            let mut state = lock(&self.state);
            if state.busy {
                return;
            }
            state.busy = true;
            state.during = 0;
        }
        let disk = Arc::clone(self);
        let spawned = std::thread::Builder::new()
            .name("pl-thumbs-disk".into())
            .spawn(move || disk.run(&pass));
        match spawned {
            Ok(handle) => *lock(&self.worker) = Some(handle),
            Err(e) => {
                lock(&self.state).busy = false;
                tracing::warn!(io = ?e.kind(), "thumbnail cache maintenance did not start");
            }
        }
    }

    /// Runs `pass` and records what it counted.
    fn run(&self, pass: &Pass) {
        let _idle = Idle(self);
        let outcome = maintain(
            &self.dir,
            self.budget,
            pass,
            SystemTime::now(),
            MAX_SCAN_ENTRIES,
        );
        let mut state = lock(&self.state);
        let counted = match outcome {
            Ok(Outcome::Done(scan)) => {
                tracing::debug!(
                    bytes = scan.total,
                    thumbnails = scan.thumbs.len(),
                    evicted = scan.evicted,
                    parts_removed = scan.parts_removed,
                    foreign_removed = scan.foreign_removed,
                    dirs_left = scan.dirs_left,
                    failures = scan.failures,
                    capped = scan.capped,
                    "thumbnail cache pass"
                );
                scan.total
            }
            Ok(Outcome::Missing) => 0,
            Ok(Outcome::NotOurs) => {
                tracing::debug!("thumbnail cache directory has no Paperline tag; nothing deleted");
                0
            }
            Err(e) => {
                tracing::debug!(io = ?e.kind(), "thumbnail cache pass failed");
                0
            }
        };
        state.usage = counted.saturating_add(state.during);
    }

    /// A thumbnail of `bytes` bytes was written at `path`: counts it, and starts an eviction pass
    /// when the count passes the budget (the pass never deletes `path`).
    pub(crate) fn wrote(self: &Arc<Self>, bytes: u64, path: &Path) {
        let over = {
            let mut state = lock(&self.state);
            state.usage = state.usage.saturating_add(bytes);
            if state.busy {
                state.during = state.during.saturating_add(bytes);
            }
            !state.busy && state.usage > self.budget
        };
        if over {
            self.start(Pass::Evict(path.to_owned()));
        }
    }

    /// Waits until no pass is running.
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

    /// The bytes counted on disk.
    #[cfg(test)]
    pub(crate) fn usage(&self) -> u64 {
        lock(&self.state).usage
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    const H: &str = "ab00000000000000000000000000000000000000000000000000000000000000";

    fn hex(i: u32) -> String {
        format!("ab{i:062x}")
    }

    /// A tagged cache dir with `n` thumbnails of `len` bytes in shard `ab`, the i-th modified
    /// `n - i` hours ago (so thumbnail 0 is the oldest).
    fn cache(n: u32, len: usize) -> (tempfile::TempDir, Vec<PathBuf>) {
        let dir = tempfile::tempdir().unwrap();
        ensure_tag(dir.path()).unwrap();
        fs::create_dir(dir.path().join("ab")).unwrap();
        let now = SystemTime::now();
        let paths = (0..n)
            .map(|i| {
                let p = dir.path().join("ab").join(format!("{}.png", hex(i)));
                fs::write(&p, vec![7; len]).unwrap();
                let f = File::options().write(true).open(&p).unwrap();
                f.set_modified(now - Duration::from_secs(3600 * u64::from(n - i)))
                    .unwrap();
                p
            })
            .collect();
        (dir, paths)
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

    fn done(o: io::Result<Outcome>) -> Scan {
        match o.unwrap() {
            Outcome::Done(scan) => scan,
            other => panic!("{other:?}"),
        }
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

        let scan = done(maintain(
            root,
            u64::MAX,
            &Pass::Startup,
            SystemTime::now(),
            MAX_SCAN_ENTRIES,
        ));
        assert_eq!(scan.parts_removed, 1);
        assert_eq!(scan.foreign_removed, 4, "{scan:?}");
        assert_eq!(scan.dirs_left, 1);
        assert_eq!((scan.thumbs.len(), scan.total), (2, 2 * 10 + 4));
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
    fn without_paperlines_tag_nothing_is_deleted() {
        let (dir, _) = cache(1, 10);
        let stray = dir.path().join("stray.txt");
        fs::write(&stray, b"x").unwrap();
        fs::remove_file(dir.path().join(TAG_NAME)).unwrap();
        let now = SystemTime::now();
        assert!(matches!(
            maintain(dir.path(), 0, &Pass::Startup, now, MAX_SCAN_ENTRIES).unwrap(),
            Outcome::NotOurs
        ));
        fs::write(
            dir.path().join(TAG_NAME),
            b"Signature: 8a477f597d28d172789f06886806bc55\n# another program\n",
        )
        .unwrap();
        assert!(matches!(
            maintain(dir.path(), 0, &Pass::Startup, now, MAX_SCAN_ENTRIES).unwrap(),
            Outcome::NotOurs
        ));
        assert!(stray.exists());
        assert_eq!(files(dir.path()), 3);
        assert!(matches!(
            maintain(
                &dir.path().join("missing"),
                0,
                &Pass::Startup,
                now,
                MAX_SCAN_ENTRIES
            )
            .unwrap(),
            Outcome::Missing
        ));
        assert!(!dir.path().join("missing").exists());
    }

    #[test]
    fn eviction_goes_under_90_percent_oldest_first_and_never_the_kept_file() {
        // Ten thumbnails of 100 B, 1,000 B in all, over a budget of 900 B: down to at most 810 B.
        let (dir, paths) = cache(10, 100);
        let keep = paths[0].clone(); // the oldest
        let scan = done(maintain(
            dir.path(),
            900,
            &Pass::Evict(keep.clone()),
            SystemTime::now(),
            MAX_SCAN_ENTRIES,
        ));
        assert_eq!(scan.total, 800, "{scan:?}");
        assert_eq!(scan.evicted, 2);
        assert!(keep.exists(), "the file just written survives");
        assert!(
            !paths[1].exists() && !paths[2].exists(),
            "the oldest others go"
        );
        assert!(paths[3..].iter().all(|p| p.exists()));

        // Under budget, nothing is deleted.
        let scan = done(maintain(
            dir.path(),
            900,
            &Pass::Startup,
            SystemTime::now(),
            MAX_SCAN_ENTRIES,
        ));
        assert_eq!((scan.total, scan.evicted), (800, 0));
    }

    #[test]
    fn a_thumbnail_read_since_the_scan_is_not_evicted() {
        let (dir, paths) = cache(3, 100);
        let mut scan = done(maintain(
            dir.path(),
            u64::MAX,
            &Pass::Startup,
            SystemTime::now(),
            MAX_SCAN_ENTRIES,
        ));
        set_age(&paths[0], Duration::ZERO);
        scan.evict(150, None);
        assert!(paths[0].exists(), "touched after the scan");
        assert!(!paths[1].exists() && !paths[2].exists());
        assert_eq!(scan.total, 100);
    }

    #[test]
    fn a_pass_visits_at_most_the_cap() {
        let (dir, _) = cache(10, 1);
        let scan = done(maintain(
            dir.path(),
            u64::MAX,
            &Pass::Startup,
            SystemTime::now(),
            6,
        ));
        assert!(scan.capped);
        assert!(scan.thumbs.len() <= 5, "the tag and the shard count too");
    }

    #[test]
    fn the_tag_is_written_once_owner_only_and_never_replaced() {
        let dir = tempfile::tempdir().unwrap();
        ensure_tag(dir.path()).unwrap();
        let tag = dir.path().join(TAG_NAME);
        assert_eq!(fs::read(&tag).unwrap(), TAG);
        assert!(TAG.starts_with(b"Signature: 8a477f597d28d172789f06886806bc55"));
        assert_eq!(
            fs::metadata(&tag).unwrap().permissions().mode() & 0o777,
            0o600
        );
        fs::write(&tag, b"someone else's").unwrap();
        ensure_tag(dir.path()).unwrap();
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
            // Running as root: permissions do not apply. Written to the process's stderr directly,
            // which the test harness does not capture, so the vacuous pass shows in the output.
            use std::io::Write;
            let _ = writeln!(
                io::stderr(),
                "SKIPPED thumbs::disk::tests::a_file_that_cannot_be_deleted_is_counted_not_fatal: running as root, directory permissions do not apply"
            );
            return;
        }
        let scan = done(maintain(
            dir.path(),
            200,
            &Pass::Evict(paths[3].clone()),
            SystemTime::now(),
            MAX_SCAN_ENTRIES,
        ));
        fs::set_permissions(&shard, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!((scan.evicted, scan.failures, scan.total), (0, 3, 400));
        assert!(paths.iter().all(|p| p.exists()));
    }
}
