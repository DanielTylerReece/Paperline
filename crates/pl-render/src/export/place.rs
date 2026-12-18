// SPDX-License-Identifier: AGPL-3.0-or-later
//! Where an export's files go (E15 review C1): each is written beside its destination as a new
//! `.part` file and gets its name once it is complete. A file that exists is never replaced, also
//! not one that appears while the export draws, unless the caller has the user's yes for that very
//! file ([`FileIdentity`], not just its name): a taken name moves the output to the next free one,
//! `notes (2).pdf`, and a page set moves there as a whole, `notes (2)-001.png`, `notes (2)-002.png`.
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

use std::collections::{BTreeMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fs::{File, Metadata, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::SystemTime;

use crate::error::RenderError;

/// One very file on disk, whatever its name: what the user's yes to "replace it?" is about. Taken
/// when the save dialog answers, and compared just before the export replaces anything (E15
/// re-review R1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileIdentity {
    device: u64,
    inode: u64,
    /// When the file was made: a file system may give the inode of a deleted file to the next new
    /// one. Where none is recorded the time of its last change stands in (seconds, nanoseconds), so
    /// a file changed since then counts as another one: the safe side.
    made: Result<SystemTime, (i64, i64)>,
}

impl FileIdentity {
    /// The file at `path`, if there is one a save dialog asks about before it is replaced: a regular
    /// file, or a symbolic link to one (then the link itself, which is what gets replaced; its
    /// target stays). `None` for anything else, also for a link that leads nowhere: a dialog follows
    /// it, finds no file and asks nothing.
    pub fn of(path: &Path) -> Option<FileIdentity> {
        if !std::fs::metadata(path).ok()?.is_file() {
            return None;
        }
        let entry = std::fs::symlink_metadata(path).ok()?;
        Some(FileIdentity {
            device: entry.dev(),
            inode: entry.ino(),
            made: entry
                .created()
                .map_err(|_| (entry.ctime(), entry.ctime_nsec())),
        })
    }
}

/// What the file system says of a file, to tell one this export made from another one that took its
/// name.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Stat {
    device: u64,
    inode: u64,
    /// When it was made, where that is recorded.
    born: Option<SystemTime>,
    len: u64,
    modified: Option<SystemTime>,
}

impl Stat {
    fn of(file: &Metadata) -> Stat {
        Stat {
            device: file.dev(),
            inode: file.ino(),
            born: file.created().ok(),
            len: file.len(),
            modified: file.modified().ok(),
        }
    }
}

/// Whether `found`, at a name of ours, is the file we made (`made`: as its open file said last;
/// `whole`: it is written and closed).
///
/// The inode number and the birth time name a file. But some file systems make inode numbers up and
/// may give a closed file a new one (FAT, exFAT, some FUSE and network disks). An open file keeps
/// its number, so until the file is whole another number is another file. Afterwards a file with
/// another number is still ours when it was made at the same moment (where that is recorded), and
/// its length and the time of its last change are what we left: nobody else's file has all of that
/// by accident. A file whose number stays but whose birth time differs got the number of ours after
/// it was deleted. Where no birth time is recorded (sshfs, some other FUSE and network disks), a
/// closed file must match in length and change time even when its number is ours, because the disk
/// may have given that number to a new file after ours was deleted. An open file on such a disk,
/// deleted by somebody else while we still write it, cannot be told apart this way (its length and
/// times are still changing): that case stays open.
fn is_ours(made: &Stat, whole: bool, found: &Stat) -> bool {
    let same_number = made.inode == found.inode;
    let as_left = made.len == found.len && made.modified == found.modified;
    made.device == found.device
        && made.born == found.born
        && if whole && made.born.is_none() {
            as_left
        } else {
            same_number || (whole && as_left)
        }
}

/// An unfinished output file.
struct Made {
    /// Its name now.
    at: PathBuf,
    /// Its folder, held open: the way to the file when the folder is renamed or moved meanwhile.
    /// `None` when the folder cannot be opened for reading: then only the name leads there.
    folder: Option<Arc<File>>,
    stat: Stat,
    whole: bool,
}

impl Made {
    /// Whether the file at `at` is this one.
    fn is_at(&self, at: &Path) -> bool {
        std::fs::symlink_metadata(at).is_ok_and(|m| is_ours(&self.stat, self.whole, &Stat::of(&m)))
    }

    /// Removes the file, through its open folder or else by its name; never a file of somebody else
    /// that has the name now.
    fn remove(&self) {
        let through = self
            .folder
            .as_ref()
            .zip(self.at.file_name())
            .map(|(dir, name)| {
                // The kernel's own path to an open folder, whatever the folder is called now. (`unlinkat`
                // would do without /proc, and needs a dependency and unsafe code.)
                let mut path = PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd()));
                path.push(name);
                path
            });
        for at in through.iter().chain([&self.at]) {
            if self.is_at(at) && std::fs::remove_file(at).is_ok() {
                return;
            }
        }
    }
}

/// The output files this process is writing: each a `.part` or, in a page set that is being named,
/// already under its name. A file leaves the list when its output is complete. So when the app quits
/// while an export draws, [`abandon`] knows every unfinished file (E15 re-review R2). The list holds
/// files, not names: one that somebody else put at a name of ours is never removed, nor named as an
/// export (E15 round 3 review I1).
struct Live {
    /// The app quits: nothing is created or named any more.
    closed: bool,
    /// The last number given.
    last: u64,
    files: BTreeMap<u64, Made>,
}

static LIVE: Mutex<Live> = Mutex::new(Live {
    closed: false,
    last: 0,
    files: BTreeMap::new(),
});

/// The list, locked. Every step that creates, names or removes an output file holds the lock, so
/// `abandon` never meets one halfway. No [`Part`] may be dropped meanwhile: its `Drop` locks too.
fn live() -> MutexGuard<'static, Live> {
    LIVE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// See `crate::export::abandon`.
pub(crate) fn abandon() {
    let mut live = live();
    live.closed = true;
    for file in std::mem::take(&mut live.files).into_values() {
        file.remove();
    }
}

/// See `crate::export::resume`.
pub(crate) fn resume() {
    live().closed = false;
}

/// A file this export created, by its number in the list of [`Live`] files. Dropping it removes the
/// file (an error, a cancel, a panic) unless its output was completed.
pub(crate) struct Part(u64);

impl Drop for Part {
    fn drop(&mut self) {
        let mut live = live();
        if let Some(file) = live.files.remove(&self.0) {
            file.remove();
        }
    }
}

/// The error for a destination that names no file.
fn no_file_name() -> RenderError {
    RenderError::MuPdf("the export destination has no file name".into())
}

impl Part {
    /// A new, empty file beside `dest`: `<name>.part`, or `<name>.2.part`, `<name>.3.part`, …
    /// while that exists (a browser names an unfinished download the same way: it is never opened
    /// or replaced). `Cancelled` after [`abandon`].
    pub(crate) fn create(dest: &Path) -> Result<(Part, Output), RenderError> {
        let name = dest.file_name().ok_or_else(no_file_name)?;
        let mut live = live();
        if live.closed {
            return Err(RenderError::Cancelled);
        }
        let mut n = 1_u64;
        loop {
            let mut part = name.to_owned();
            if n > 1 {
                part.push(format!(".{n}"));
            }
            part.push(".part");
            let at = dest.with_file_name(part);
            match OpenOptions::new().write(true).create_new(true).open(&at) {
                Ok(file) => {
                    let stat = match file.metadata() {
                        Ok(metadata) => Stat::of(&metadata),
                        Err(e) => {
                            // Made a moment ago: nobody else's.
                            let _ = std::fs::remove_file(&at);
                            return Err(RenderError::Output(e));
                        }
                    };
                    let folder = live.folder_of(&at);
                    live.last += 1;
                    let id = live.last;
                    let made = Made {
                        at,
                        folder,
                        stat,
                        whole: false,
                    };
                    live.files.insert(id, made);
                    return Ok((Part(id), Output { file, error: None }));
                }
                Err(e) if e.kind() == ErrorKind::AlreadyExists => n += 1,
                Err(e) => return Err(RenderError::Output(e)),
            }
        }
    }

    /// The file is written: asks the disk whether it has all of it, and closes it. A full or lost
    /// network disk may say so only now, and an error of the closing itself is never seen (E15
    /// round 3 review I2). Every format goes through here: only a [`Whole`] gets its name.
    pub(crate) fn complete(self, output: Output) -> Result<Whole, RenderError> {
        let Output { file, error } = output;
        let confirmed = match error {
            Some(e) => Err(e),
            None => sync(&file).and_then(|()| file.metadata()),
        };
        let stat = Stat::of(&confirmed.map_err(RenderError::Output)?);
        drop(file);
        let mut live = live();
        let made = live.files.get_mut(&self.0).ok_or(RenderError::Cancelled)?;
        made.stat = stat;
        made.whole = true;
        drop(live);
        Ok(Whole(self))
    }
}

/// An output file while it is written. It keeps the disk's first error: MuPDF's writers hand on only
/// a text.
pub(crate) struct Output {
    file: File,
    error: Option<io::Error>,
}

impl Output {
    /// `written`, or the disk's own error if there was one.
    pub(crate) fn checked<T>(&mut self, written: Result<T, RenderError>) -> Result<T, RenderError> {
        match self.error.take() {
            Some(e) => Err(RenderError::Output(e)),
            None => written,
        }
    }
}

impl Write for Output {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        #[cfg(test)]
        let written = tests::fault(tests::Step::Write).and_then(|()| self.file.write(bytes));
        #[cfg(not(test))]
        let written = self.file.write(bytes);
        written.map_err(|e| {
            let (kind, errno) = (e.kind(), e.raw_os_error());
            if kind != ErrorKind::Interrupted && self.error.is_none() {
                self.error = Some(e);
            }
            errno.map_or_else(|| kind.into(), io::Error::from_raw_os_error)
        })
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

/// A [`Part`] the disk has as a whole, closed: only such a file gets its name.
pub(crate) struct Whole(Part);

impl Whole {
    /// Names the file `dest` and keeps it; its path. A file that has the name is replaced
    /// only when it is `agreed`, the one the user said yes to; beside any other (one that came
    /// since, one swapped for another) the export takes the next free name. `Cancelled` after
    /// [`abandon`].
    pub(crate) fn finish(
        self,
        dest: &Path,
        agreed: Option<FileIdentity>,
    ) -> Result<PathBuf, RenderError> {
        let mut live = live();
        let from = live.at(self.0.0)?;
        // Looked at immediately before the rename: what is left is the instant between the two.
        let path = if agreed.is_some() && FileIdentity::of(dest) == agreed {
            std::fs::rename(from, dest).map_err(RenderError::Output)?;
            dest.to_path_buf()
        } else {
            live.place(self.0.0, dest)?
        };
        // Complete, under the same lock as its name: `abandon` never removes it, nor what it
        // replaced with it.
        live.files.remove(&self.0.0);
        Ok(path)
    }
}

impl Live {
    /// Where file `id` is now, looked at immediately before it is named; `Cancelled` when
    /// [`abandon`] removed it, an error when it is gone or another file has its name.
    fn at(&self, id: u64) -> Result<&Path, RenderError> {
        let made = self.files.get(&id).ok_or(RenderError::Cancelled)?;
        std::fs::symlink_metadata(&made.at).map_err(RenderError::Output)?;
        if !made.is_at(&made.at) {
            let theirs = io::Error::other("another program replaced an output file");
            return Err(RenderError::Output(theirs));
        }
        Ok(&made.at)
    }

    /// File `id` is at `to` now.
    fn moved(&mut self, id: u64, to: &Path) {
        if let Some(made) = self.files.get_mut(&id) {
            made.at = to.to_path_buf();
        }
    }

    /// The open folder of a new file at `at`: the one of the file made last when that is the same,
    /// so a set of many pages holds one open folder and not one per page.
    fn folder_of(&self, at: &Path) -> Option<Arc<File>> {
        let dir = folder(at);
        match self.files.last_key_value() {
            Some((_, last)) if folder(&last.at) == dir => last.folder.clone(),
            _ => File::open(dir).ok().map(Arc::new),
        }
    }

    /// Gives file `id` the name `dest`, or the next free one (`<stem> (2).<extension>`, …); its path.
    fn place(&mut self, id: u64, dest: &Path) -> Result<PathBuf, RenderError> {
        let stem = dest.file_stem().ok_or_else(no_file_name)?;
        let (base, mut n) = numbered(stem);
        loop {
            let mut name = with_number(&base, n);
            if let Some(extension) = dest.extension() {
                name.push(".");
                name.push(extension);
            }
            let path = dest.with_file_name(name);
            if self.rename_new(id, &path)? {
                return Ok(path);
            }
            n += 1;
        }
    }

    /// Gives file `id` the name `to`; `false` when something has that name: decided by the file
    /// system in one step, so a name taken a moment ago is seen.
    fn rename_new(&mut self, id: u64, to: &Path) -> Result<bool, RenderError> {
        let from = self.at(id)?.to_path_buf();
        match std::fs::hard_link(&from, to) {
            Ok(()) => {
                // Two names for one file: the old one goes.
                self.moved(id, to);
                if self.files.get(&id).is_some_and(|made| made.is_at(&from)) {
                    let _ = std::fs::remove_file(from);
                }
                Ok(true)
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => Ok(false),
            // No hard links here (FAT, exFAT, some network and FUSE file systems).
            Err(_) => self.rename_over_placeholder(id, to),
        }
    }

    /// [`Live::rename_new`] without hard links: `to` is created as a new empty file, which fails
    /// when it exists, and the file is renamed over that placeholder of its own.
    fn rename_over_placeholder(&mut self, id: u64, to: &Path) -> Result<bool, RenderError> {
        let from = self.at(id)?;
        let placeholder = match OpenOptions::new().write(true).create_new(true).open(to) {
            Ok(file) => Made {
                at: to.to_path_buf(),
                folder: None,
                stat: Stat::of(&file.metadata().map_err(RenderError::Output)?),
                whole: true,
            },
            Err(e) if e.kind() == ErrorKind::AlreadyExists => return Ok(false),
            Err(e) => return Err(RenderError::Output(e)),
        };
        if let Err(e) = std::fs::rename(from, to) {
            placeholder.remove();
            return Err(RenderError::Output(e));
        }
        self.moved(id, to);
        Ok(true)
    }
}

/// `file.sync_all()`.
fn sync(file: &File) -> io::Result<()> {
    #[cfg(test)]
    tests::fault(tests::Step::Sync)?;
    file.sync_all()
}

/// The folder of the file `at`.
fn folder(at: &Path) -> &Path {
    match at.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    }
}

/// `stem` without a trailing ` (<n>)` (n from 2, as this module writes it), and its number; a stem
/// without one is number 1. So the name after `notes (2)` is `notes (3)`.
fn numbered(stem: &OsStr) -> (OsString, u64) {
    let split = || {
        let (base, rest) = stem.to_str()?.strip_suffix(')')?.rsplit_once(" (")?;
        let n: u32 = rest.parse().ok()?;
        (n >= 2 && rest == n.to_string() && !base.is_empty())
            .then(|| (OsString::from(base), u64::from(n)))
    };
    split().unwrap_or_else(|| (stem.to_owned(), 1))
}

/// `base`, or `base (n)` from 2 on.
fn with_number(base: &OsStr, n: u64) -> OsString {
    let mut name = base.to_owned();
    if n > 1 {
        name.push(format!(" ({n})"));
    }
    name
}

/// Names the page files `parts` (in page order) `<stem>-<NNN>.<extension>` in `dest`'s folder,
/// `NNN` the 1-based page number with at least `digits` digits, and keeps them; their paths. When
/// any `<stem>-<digits>.<extension>` exists the whole set takes the next free `<stem> (2)`, `(3)`,
/// …: never a mix with the pages of another export. On an error every part is removed, and after
/// [`abandon`] the set is `Cancelled` as a whole.
pub(crate) fn place_pages(
    parts: Vec<Whole>,
    dest: &Path,
    extension: &str,
    digits: usize,
) -> Result<Vec<PathBuf>, RenderError> {
    let stem = dest
        .file_stem()
        .filter(|s| !s.is_empty())
        .ok_or_else(no_file_name)?;
    let (base, first) = numbered(stem);
    let taken = taken_sets(dest, &base, extension);
    place_pages_past(parts, dest, extension, digits, (base, first), taken)
}

/// [`place_pages`] for the sets `base`, `base (2)`, … from number `n` on, of which `taken` exist
/// as far as is known: one that turns out to be taken (a file that came since) is skipped too.
fn place_pages_past(
    parts: Vec<Whole>,
    dest: &Path,
    extension: &str,
    digits: usize,
    (base, mut n): (OsString, u64),
    taken: HashSet<u64>,
) -> Result<Vec<PathBuf>, RenderError> {
    'sets: loop {
        while taken.contains(&n) {
            n += 1;
        }
        for (i, part) in parts.iter().enumerate() {
            let mut name = with_number(&base, n);
            name.push(format!("-{:0digits$}.{extension}", i + 1));
            // Locked for one page at a time: a set can be long, and quitting waits for the lock.
            if !live().rename_new(part.0.0, &dest.with_file_name(name))? {
                // The pages named so far move on with the rest.
                n += 1;
                continue 'sets;
            }
        }
        // The whole set is complete at once, or (the app quits) none of it.
        let mut live = live();
        let paths = parts
            .iter()
            .map(|part| live.at(part.0.0).map(Path::to_path_buf))
            .collect::<Result<Vec<_>, _>>()?;
        for part in &parts {
            live.files.remove(&part.0.0);
        }
        return Ok(paths);
    }
}

/// The numbers of the sets `base`, `base (2)`, … that have a page file (`…-<digits>.<extension>`)
/// in `dest`'s folder. A folder that cannot be listed has none: the names themselves are still
/// never replaced.
///
/// Names are compared letter for letter, also on a disk that ignores case (FAT, exFAT, some network
/// disks). There a set `notes-001.png`, … may land beside pages named `Notes-004.png`: accepted
/// (controller ruling, E15 re-review R8). Nothing is replaced: the disk itself says a name is taken,
/// whatever its case, and the set moves on.
fn taken_sets(dest: &Path, base: &OsStr, extension: &str) -> HashSet<u64> {
    let Ok(entries) = std::fs::read_dir(folder(dest)) else {
        return HashSet::new();
    };
    entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name();
            let (stem, page) = name
                .to_str()?
                .strip_suffix(extension)?
                .strip_suffix('.')?
                .rsplit_once('-')?;
            if page.is_empty() || !page.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let (of, n) = numbered(OsStr::new(stem));
            (of == base).then_some(n)
        })
        .collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::cell::Cell;

    /// Where [`FAULT`] strikes.
    #[derive(Clone, Copy, PartialEq)]
    pub(crate) enum Step {
        Write,
        Sync,
    }

    thread_local! {
        /// A disk that fails: the step, how often it still works, and the error it then reports (an
        /// `errno`). An export runs on its caller's thread, so a test has its own disk.
        pub(crate) static FAULT: Cell<Option<(Step, u32, i32)>> = const { Cell::new(None) };
    }

    pub(super) fn fault(step: Step) -> io::Result<()> {
        match FAULT.get() {
            Some((at, 0, errno)) if at == step => Err(io::Error::from_raw_os_error(errno)),
            Some((at, works, errno)) if at == step => {
                FAULT.set(Some((at, works - 1, errno)));
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn part(dest: &Path, bytes: &[u8]) -> Whole {
        let (part, mut file) = Part::create(dest).unwrap();
        file.write_all(bytes).unwrap();
        part.complete(file).unwrap()
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_trailing_number_is_counted_on() {
        for (stem, base, n) in [
            ("notes", "notes", 1),
            ("notes (2)", "notes", 2),
            ("notes (41)", "notes", 41),
            ("notes (2) (3)", "notes (2)", 3),
            // Not written by this module: a name like any other.
            ("notes (1)", "notes (1)", 1),
            ("notes (02)", "notes (02)", 1),
            ("notes(2)", "notes(2)", 1),
            ("notes (x)", "notes (x)", 1),
            ("notes (99999999999)", "notes (99999999999)", 1),
            (" (2)", " (2)", 1),
            ("", "", 1),
        ] {
            let got = numbered(OsStr::new(stem));
            assert_eq!(got, (OsString::from(base), n), "{stem:?}");
            assert_eq!(with_number(&got.0, got.1), OsString::from(stem));
        }
    }

    #[test]
    fn a_destination_without_a_file_name_is_refused() {
        assert!(Part::create(Path::new("/")).is_err());
        assert!(place_pages(Vec::new(), Path::new("/"), "png", 3).is_err());
    }

    #[test]
    fn a_dropped_part_is_removed_and_a_placed_one_stays() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("a.pdf");
        drop(part(&dest, b"one"));
        assert!(names(dir.path()).is_empty());
        assert_eq!(part(&dest, b"one").finish(&dest, None).unwrap(), dest);
        let second = part(&dest, b"two").finish(&dest, None).unwrap();
        assert_eq!(second, dir.path().join("a (2).pdf"));
        let agreed = FileIdentity::of(&dest);
        assert_eq!(part(&dest, b"three").finish(&dest, agreed).unwrap(), dest);
        assert_eq!(std::fs::read(&dest).unwrap(), b"three");
        assert_eq!(std::fs::read(&second).unwrap(), b"two");
        assert_eq!(names(dir.path()), ["a (2).pdf", "a.pdf"]);
        // A name without an extension.
        let bare = dir.path().join("README");
        std::fs::write(&bare, b"mine").unwrap();
        assert_eq!(
            part(&bare, b"x").finish(&bare, None).unwrap(),
            dir.path().join("README (2)")
        );
    }

    #[test]
    fn a_yes_is_for_one_very_file() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("a.pdf");
        assert_eq!(FileIdentity::of(&dest), None, "nothing there");
        assert_eq!(FileIdentity::of(dir.path()), None, "a folder");
        std::fs::write(&dest, b"one").unwrap();
        let agreed = FileIdentity::of(&dest).unwrap();
        // Its bytes may change and its name too: it stays the same file.
        std::fs::write(&dest, b"one, changed").unwrap();
        if agreed.made.is_ok() {
            assert_eq!(FileIdentity::of(&dest), Some(agreed));
        }
        let agreed = FileIdentity::of(&dest).unwrap();
        // Another file with the same inode: a file system gives a freed one away again.
        for made in [
            Ok(SystemTime::UNIX_EPOCH),
            Err((0, 0)),
            agreed
                .made
                .map(|t| t + std::time::Duration::from_nanos(100))
                .map_err(|(s, ns)| (s, ns + 1)),
        ] {
            let reused = FileIdentity { made, ..agreed };
            assert_ne!(reused, agreed);
            let got = part(&dest, b"x").finish(&dest, Some(reused)).unwrap();
            assert_ne!(got, dest);
            assert_eq!(std::fs::read(&dest).unwrap(), b"one, changed");
        }
        // The file went away: its name is free, nothing is replaced.
        std::fs::remove_file(&dest).unwrap();
        assert_eq!(part(&dest, b"y").finish(&dest, Some(agreed)).unwrap(), dest);
        // The one just written is not the one agreed to, whatever its inode.
        let second = part(&dest, b"z").finish(&dest, Some(agreed)).unwrap();
        assert_ne!(second, dest);
        assert_eq!(std::fs::read(&dest).unwrap(), b"y");
    }

    #[test]
    fn a_file_of_ours_is_told_from_one_that_took_its_name() {
        // E15 round 3 review I1, the decision on its own: what we made, and what is at its name now.
        let at = |seconds| SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(seconds);
        let ours = Stat {
            device: 1,
            inode: 10,
            born: Some(at(100)),
            len: 500,
            modified: Some(at(200)),
        };
        let unborn = Stat { born: None, ..ours };
        for (what, made, whole, found, want) in [
            ("itself, open", ours, false, ours, true),
            ("itself, closed", ours, true, ours, true),
            (
                "itself, while it grows",
                ours,
                false,
                Stat {
                    len: 900,
                    modified: Some(at(300)),
                    ..ours
                },
                true,
            ),
            (
                "a new inode number after it was closed (FAT)",
                ours,
                true,
                Stat { inode: 77, ..ours },
                true,
            ),
            (
                "the same where no birth time is recorded (some FUSE disks)",
                unborn,
                true,
                Stat {
                    inode: 77,
                    ..unborn
                },
                true,
            ),
            (
                "another number while ours is open: an open file keeps its number",
                ours,
                false,
                Stat { inode: 77, ..ours },
                false,
            ),
            (
                "another file, made at another time",
                ours,
                true,
                Stat {
                    inode: 77,
                    born: Some(at(101)),
                    ..ours
                },
                false,
            ),
            (
                "another file with our old inode number",
                ours,
                true,
                Stat {
                    born: Some(at(101)),
                    ..ours
                },
                false,
            ),
            (
                "another length",
                ours,
                true,
                Stat {
                    inode: 77,
                    len: 501,
                    ..ours
                },
                false,
            ),
            (
                "another change time, no birth time",
                unborn,
                true,
                Stat {
                    inode: 77,
                    modified: Some(at(201)),
                    ..unborn
                },
                false,
            ),
            (
                "the same number, no birth time, closed, another length",
                unborn,
                true,
                Stat { len: 501, ..unborn },
                false,
            ),
            (
                "the same number, no birth time, closed, another change time",
                unborn,
                true,
                Stat {
                    modified: Some(at(201)),
                    ..unborn
                },
                false,
            ),
            (
                "the same number, no birth time, closed, as we left it",
                unborn,
                true,
                unborn,
                true,
            ),
            (
                "the same number, no birth time, still open",
                unborn,
                false,
                Stat { len: 501, ..unborn },
                true,
            ),
            (
                "the same number on another disk",
                ours,
                true,
                Stat { device: 2, ..ours },
                false,
            ),
        ] {
            assert_eq!(is_ours(&made, whole, &found), want, "{what}");
        }
    }

    #[test]
    fn a_dangling_link_is_a_taken_name() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("a.pdf");
        std::os::unix::fs::symlink(dir.path().join("nowhere"), &dest).unwrap();
        assert_eq!(
            part(&dest, b"x").finish(&dest, None).unwrap(),
            dir.path().join("a (2).pdf")
        );
        assert!(!dir.path().join("nowhere").exists());
    }

    #[test]
    fn a_file_system_without_hard_links_never_replaces_a_file_either() {
        let dir = tempfile::tempdir().unwrap();
        let (mine, free) = (dir.path().join("mine.pdf"), dir.path().join("free.pdf"));
        std::fs::write(&mine, b"mine").unwrap();
        let p = part(&mine, b"new");
        assert!(!live().rename_over_placeholder(p.0.0, &mine).unwrap());
        assert_eq!(std::fs::read(&mine).unwrap(), b"mine");
        assert!(live().rename_over_placeholder(p.0.0, &free).unwrap());
        assert_eq!(std::fs::read(&free).unwrap(), b"new");
        assert_eq!(names(dir.path()), ["free.pdf", "mine.pdf"]);
        // Named, and not complete yet (a page of a set): it goes with the rest.
        drop(p);
        assert_eq!(names(dir.path()), ["mine.pdf"]);
        // A file that is gone takes no name, and leaves no placeholder.
        let gone = part(&mine, b"lost");
        std::fs::remove_file(dir.path().join("mine.pdf.part")).unwrap();
        let failed = live().rename_over_placeholder(gone.0.0, &dir.path().join("x.pdf"));
        assert!(failed.is_err());
        assert_eq!(names(dir.path()), ["mine.pdf"]);
    }

    #[test]
    fn a_page_name_taken_after_the_folder_was_listed_moves_the_whole_set() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("notes.png");
        std::fs::write(dir.path().join("notes-002.png"), b"came since").unwrap();
        std::fs::write(dir.path().join("notes (2)-003.png"), b"came since").unwrap();
        let parts = (1..=3)
            .map(|i| part(&dir.path().join(format!("p{i}")), &[i]))
            .collect();
        // As listed a moment ago: no set yet.
        let set = (OsString::from("notes"), 1);
        let paths = place_pages_past(parts, &dest, "png", 3, set, HashSet::new()).unwrap();
        let want: Vec<PathBuf> = (1..=3)
            .map(|i| dir.path().join(format!("notes (3)-00{i}.png")))
            .collect();
        assert_eq!(paths, want);
        for (i, path) in (1..=3_u8).zip(&paths) {
            assert_eq!(std::fs::read(path).unwrap(), [i], "page order");
        }
        assert_eq!(
            names(dir.path()),
            [
                "notes (2)-003.png",
                "notes (3)-001.png",
                "notes (3)-002.png",
                "notes (3)-003.png",
                "notes-002.png"
            ]
        );
    }
}
