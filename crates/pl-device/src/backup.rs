// SPDX-License-Identifier: AGPL-3.0-or-later
//! Tablet backup (spec §11.4, DEV-03). The tablet hashes every file of the bundled set with a
//! fixed template; each file is then copied over SFTP read straight to disk, read back and
//! hashed locally. A backup is verified only when every file's local hash equals the hash of the
//! last manifest that listed it (the backup's own, or a retry pass's, below). A lost connection
//! or a cancel leaves the folder marked incomplete. Nothing here writes to the tablet, and
//! nothing here ever deletes a backup.
//!
//! The copy keeps up to [`COPY_IN_FLIGHT`] files on the way at once (G45): over Wi-Fi every SFTP
//! request waits a round trip, and copying one file after another spent most of a backup waiting
//! (about 2.5 small files a second on a reMarkable 2, CA84).
//!
//! A file the tablet changed while it was copied (its copy does not match, it grew, or it was gone
//! when its turn came) is not given up at once (G46). Up to [`RETRY_PASSES`] times, the tablet
//! hashes every file again with the same manifest template (the only hashing command Paperline
//! has: no command line ever carries a name), and that manifest is compared with every file: the
//! files still wrong, and any file whose copy verified but whose hash has changed since, are
//! copied again from the new hash and read back. Each pass's manifest is kept next to the first
//! one (`manifest-tablet-retry-<n>.txt`). When more than [`RETRY_FILES`] files are to be copied
//! again, none is: the tablet is busy, and the backup ends unverified. A file still wrong after
//! the last pass makes the backup unverified. The receipt counts the files that needed a second
//! copy and the dialog names the kinds of file that changed ([`FileKind`]), never a path beyond
//! the receipt's mismatch list.
//!
//! With the bundled roots a backup holds `/etc/shadow` (the tablet's root password hash) and the
//! tablet's SSH host private keys: every file is created 0600 and every folder 0700, and the
//! user's backup folder should stay private. Those owner-only modes need a POSIX filesystem: on
//! a FAT or exFAT drive the mount options decide who can read the copy.
//!
//! A name the destination's filesystem refuses (FAT and exFAT refuse `:`, `?` or `*`, every
//! filesystem an over-long name) stops the backup with an error that names the file and the
//! reason. Free space is checked twice: before anything is created, against the tablet's size
//! report (`du`, which counts allocated blocks), and before the first file is copied, against
//! the sizes of the listed files, because a sparse file is copied in full.

mod manifest;
mod set;

use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use tokio::io::AsyncWriteExt;
use tokio_util::sync::CancellationToken;

pub use set::BackupSet;

use crate::error::DeviceError;
use crate::ssh::templates::{BUNDLED_ROOTS, Template};
use crate::ssh::wire::SftpRead;
use crate::ssh::{SshSession, TabletInfo};
use manifest::{FileEntry, Problem, ReceiptFile};

/// The buffer of the verify phase: disk to the hasher.
const BUF: usize = 256 * 1024;
/// Caps on tablet output (phase D Global Constraints).
const SIZE_CAP: usize = 64 * 1024;
const LINKS_CAP: usize = 8 * 1024 * 1024;
const MANIFEST_CAP: u64 = 256 * 1024 * 1024;
/// Copy progress is reported at least this often (bytes), and after every file.
const PROGRESS_STEP: u64 = 4 * 1024 * 1024;
/// `lstat` requests the size pass keeps in flight on the one SFTP session (russh-sftp matches
/// replies to requests by id; D2's session sets no request limit of its own). It hides the
/// round trip to the tablet over Wi-Fi without flooding it.
const LSTAT_IN_FLIGHT: usize = 32;
/// Files the copy keeps on the way at once (G45), each `lstat`, open, read and close in turn on
/// the one SFTP session: a small file costs about four round trips, so sixteen at once copy small
/// files about sixteen times as fast over Wi-Fi. Their reads share [`READ_AHEAD`].
const COPY_IN_FLIGHT: usize = 16;
/// The bytes the open files may have on the way at once, by their `lstat` sizes: a file takes its
/// size (at least 1 KiB, at most all of it) before it is opened and gives it back when its copy
/// ends. russh-sftp asks for up to 16 reads of 256 KiB ahead for one open file, 4 MiB, and gives
/// each request 10 s for its answer, counted from when it is sent: the tablet answers in order,
/// so a request waits behind every byte asked for before it. 4 MiB is what one large file had on
/// the way before files were copied together, so no request waits behind more than it did then
/// (over a slow Wi-Fi link that wait is what can run out). It also bounds the reply data the copy
/// holds, plus a buffer of at most [`COPY_BUF`] per file; only a file that grows during its copy
/// can bring more, up to its own 4 MiB of read-ahead.
const READ_AHEAD: u64 = 4 * 1024 * 1024;
/// [`READ_AHEAD`] is counted in KiB.
const READ_AHEAD_KIB: u32 = (READ_AHEAD / 1024) as u32;
/// The most each file's copy buffer holds (network to disk); a smaller file gets a buffer of its
/// size plus one byte.
const COPY_BUF: usize = 64 * 1024;
/// Retry passes after the copy (G46): each has the tablet hash every file again and copies again
/// the files whose copy did not match. Three passes cure a file the tablet rewrote once or twice
/// while the backup ran (the search index after use, CA84) and give up on one it rewrites all the
/// time; each pass costs a full hashing on the tablet (about half a minute for 600 MiB on a
/// reMarkable 2).
pub const RETRY_PASSES: usize = 3;
/// The most files a backup copies again. A tablet left idle changes a few files during a backup
/// (the search index, a page being synced; the first real run had one); 64 covers several
/// documents changing at once. More than that means the tablet is in use, and copying them again
/// would chase files that keep moving while each pass hashes the whole tablet again: the backup
/// then ends unverified at once, with the advice to leave the tablet idle. The bound also caps
/// what a pass holds (one path per file) and how long it copies.
pub const RETRY_FILES: usize = 64;
/// Names inside a backup folder.
const INCOMPLETE: &str = "INCOMPLETE";
const RECEIPT: &str = "receipt.toml";
const MANIFEST_TABLET: &str = "manifest-tablet.txt";
/// A retry pass's manifest: `manifest-tablet-retry-<pass>.txt`.
const MANIFEST_RETRY: &str = "manifest-tablet-retry";
const MANIFEST_TSV: &str = "manifest.tsv";
const FILES: &str = "files";
const INCOMPLETE_TEXT: &str =
    "This backup did not finish and is not verified. Paperline never deletes it.\n";
/// The most backup folders [`list_backups`] returns, the newest. It is the device page's bound
/// (`pl_logic::logic::device::MAX_BACKUPS` is this constant), so the listing reads the folders the
/// page shows and none it would drop.
pub const LIST_MAX: usize = 256;
/// The most bytes of a receipt [`list_backups`] reads; a larger one is unreadable, as a malformed
/// one is. A verified receipt has no mismatches and stays under 1 KiB (its longest field is the
/// software version, at most 64 characters); 1 MiB also holds an unverified one with both
/// refused-line lists in full (2 × 1,000 labels) and thousands of mismatched paths. Past the cap
/// only the source of the size changes: the folder lists unverified, as it would anyway, sized
/// from its files.
const RECEIPT_CAP: u64 = 1024 * 1024;
/// The size walks of one listing, for the backups without a receipt (ones that did not finish).
/// One entry budget is shared by every walk of the listing, newest backup first, so a refresh
/// costs at most 2^20 `lstat` calls however many such backups there are. A large library is on the
/// order of 10^5 files (a page file and a thumbnail per page; an estimate, not a measurement), so
/// the budget sizes several of them in full. The tablet's own files sit at most about seven
/// folders below `files/` (a document's pages under `home/root/.local/share/remarkable/xochitl/<id>/`);
/// 64 levels per walk leave room for deeper trees a user keeps under `home/root`. A size the
/// budget or the depth cut short is a lower bound, marked approximate.
const WALK: Walk = Walk {
    entries_left: 1 << 20,
    depth: 64,
};

/// Where a backup goes and what it copies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupPlan {
    /// The folder that holds every backup (setting `tablet.backup_dir`).
    pub dest_root: PathBuf,
    /// What to copy; only `BackupSet::bundled()` is accepted.
    pub set: BackupSet,
}

/// The phases of a backup, in order. Hashing reaches half the estimate when the tablet has
/// hashed every file, and the estimate once it has reported each listed file's size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackupPhase {
    /// The tablet hashes every file of the set, then reports each listed file's size (the
    /// second space check).
    Hashing,
    /// The files are copied to the destination.
    Copying,
    /// The copies are read back and compared with the tablet's hashes.
    Verifying,
    /// A retry pass begins (only when files changed during the backup): the tablet hashes every
    /// file again. The retry passes share one figure, see [`BackupProgress`].
    Rechecking,
    /// A retry pass copies again the files that changed and reads them back.
    Recopying,
}

/// One progress report; `done_bytes ≤ total_bytes` always.
///
/// The retry passes ([`BackupPhase::Rechecking`] and [`BackupPhase::Recopying`]) share one
/// figure from the first pass to the end, so it runs to its total once: each of the
/// [`RETRY_PASSES`] passes has an equal share of the total, twice the bytes of the files the
/// first pass copies again (each is copied once and read back once). The figure stands at the
/// start of its pass's share while the tablet checks, fills the share as the pass copies and
/// reads back, and reaches the total when the retries end, after fewer passes too.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackupProgress {
    /// The current phase.
    pub phase: BackupPhase,
    /// Bytes done in this phase.
    pub done_bytes: u64,
    /// Bytes this phase covers (the tablet's size report while hashing and copying).
    pub total_bytes: u64,
    /// The retry pass, from 1 to [`RETRY_PASSES`]; 0 before the retry passes.
    pub pass: u32,
}

/// What a finished backup found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupReceipt {
    /// The backup folder.
    pub path: PathBuf,
    /// True only when every file's local SHA-256 equals the hash of the last manifest that listed
    /// it (the backup's own, or a retry pass's, each compared with every file) and nothing was
    /// refused.
    pub verified: bool,
    /// Regular files copied.
    pub files: u64,
    /// Bytes copied.
    pub bytes: u64,
    /// Paths that changed or could not be copied, and labels of refused or failed tablet output.
    pub mismatches: Vec<String>,
    /// Files that needed a second copy because they changed during the backup, whether or not a
    /// retry pass could copy them (a count only).
    pub recopied: u64,
    /// The kinds of the listed files that changed during the backup and are not verified copies,
    /// each once, in [`FileKind`] order; empty when none did.
    pub changed: Vec<FileKind>,
}

/// What kind of tablet file a path is, as the backup dialog names the files that changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FileKind {
    /// The tablet's documents: notebooks, PDFs and ebooks with their pages, thumbnails and
    /// metadata (the document folder, `home/root/.local/share/remarkable/xochitl`).
    Documents,
    /// The tablet software's search index in the document folder (`rm-search-index.db` and its
    /// journal files), which the tablet rewrites in the background after it was used (CA84).
    SearchIndex,
    /// The tablet's settings: the app's configuration (`home/root/.config`) and the system's
    /// (`etc`, `usr/local`).
    Settings,
    /// Everything else (caches, logs, crash reports, sign-in data).
    Other,
}

/// One backup folder as `list_backups` sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupSummary {
    /// The backup folder.
    pub path: PathBuf,
    /// Model slug from the folder name (`rm2`, `paper-pro`, …).
    pub model: String,
    /// Start time, RFC 3339 UTC.
    pub taken: String,
    /// Bytes in the backup.
    pub bytes: u64,
    /// True when `bytes` is a lower bound: the folder has no readable receipt and counting its
    /// files stopped short (the listing's walk budget was spent, a folder was deeper than the
    /// walk's depth cap, a link was met, which is never followed, or part of the tree could not
    /// be read).
    pub bytes_approximate: bool,
    /// True only for a finished backup whose receipt says verified.
    pub verified: bool,
}

/// The tablet's reported size of the set, in bytes (`du -sk` on the tablet).
pub async fn estimate(session: &SshSession, set: &BackupSet) -> Result<u64, DeviceError> {
    set.ensure_bundled()?;
    let report = session.run(Template::BackupSize, SIZE_CAP).await?;
    manifest::parse_size_report(&report, BUNDLED_ROOTS)
}

/// Backs the tablet up into a new folder under `plan.dest_root` (spec §11.4).
pub async fn backup(
    session: &SshSession,
    plan: &BackupPlan,
    progress: &(dyn Fn(BackupProgress) + Send + Sync),
    cancel: CancellationToken,
) -> Result<BackupReceipt, DeviceError> {
    plan.set.ensure_bundled()?;
    let info = guard(&cancel, session.info()).await?;
    let estimate = guard(&cancel, estimate(session, &plan.set)).await?;
    // Space is checked where the folder would go before anything is created (spec §11.4).
    let probe = plan.dest_root.clone();
    let have = blocking(move || free_bytes(nearest_existing(&probe))).await?;
    manifest::check_space(estimate, have)?;
    make_private_dir(&plan.dest_root, true).await?;
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let (stamp, taken) =
        manifest::stamps(now).ok_or_else(|| DeviceError::invalid("the clock is out of range"))?;
    let dir = create_backup_dir(&plan.dest_root, info.model.slug(), &stamp).await?;
    write_private(&dir.join(INCOMPLETE), INCOMPLETE_TEXT.as_bytes()).await?;
    tracing::info!(step = "backup", phase = "started", "tablet backup started");
    let job = Job {
        session,
        dir: &dir,
        progress,
        cancel: &cancel,
        estimate,
        hash_buf: std::sync::Mutex::new(None),
    };
    match job.run(&info, &taken).await {
        Ok(receipt) => {
            tokio::fs::remove_file(dir.join(INCOMPLETE)).await?;
            tokio::fs::File::open(&dir).await?.sync_all().await?;
            tracing::info!(
                step = "backup",
                files = receipt.files,
                verified = receipt.verified,
                mismatches = receipt.mismatches.len(),
                "tablet backup finished"
            );
            Ok(receipt)
        }
        Err(error) => {
            tracing::warn!(step = "backup", "tablet backup incomplete");
            Err(error)
        }
    }
}

/// What [`list_backup_folder`] found in the backup folder (G39: Settings shows the backups and
/// their total size, spec §11.4).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BackupListing {
    /// The newest backup folders, newest first: at most [`LIST_MAX`] (what [`list_backups`]
    /// returns).
    pub backups: Vec<BackupSummary>,
    /// The folder holds more than [`LIST_MAX`] backup folders: `backups` leaves the oldest out,
    /// so their sizes add up to less than the backups take.
    pub cut: bool,
    /// The folder, or part of it, could not be read: any error but `NotFound` (a folder that does
    /// not exist yet holds no backups), such as no permission, a file where the folder should be,
    /// or a read that failed part way. `backups` holds what was read before, if anything.
    pub unreadable: bool,
    /// The folder does not exist (`NotFound`, also when a folder above it is gone): `backups` is
    /// empty. The default folder is made by the first backup, so before it this is no backups;
    /// a folder the user chose existed when it was chosen, so this can also be a drive that is
    /// not connected (the caller knows which, G39 fix round 1).
    pub missing: bool,
}

/// The newest backup folders under `dest_root`, newest first: at most [`LIST_MAX`]. Other files
/// and folders are ignored. The folder is read once and only the newest `LIST_MAX` names are kept
/// while it is read; receipts are read, and sizes counted, for those alone.
pub fn list_backups(dest_root: &Path) -> Vec<BackupSummary> {
    list_backup_folder(dest_root).backups
}

/// [`list_backups`], and whether that list was cut at [`LIST_MAX`] or the folder could not be read
/// in full (the same single read of the folder).
pub fn list_backup_folder(dest_root: &Path) -> BackupListing {
    list_with(dest_root, WALK)
}

/// [`list_backup_folder`] with the walk budget `walk`, spent on the folders in the order they are
/// listed.
fn list_with(dest_root: &Path, mut walk: Walk) -> BackupListing {
    let newest = newest_backups(dest_root);
    BackupListing {
        backups: newest
            .kept
            .into_iter()
            .map(|found| summarize(found, &mut walk))
            .collect(),
        cut: newest.cut,
        unreadable: newest.unreadable,
        missing: newest.missing,
    }
}

/// A backup folder found by its name, before anything inside it is read. The derived order is
/// the listing's, oldest first: start time, then copy number (`-10` is newer than `-9`), then
/// path. The model is part of the name, so it never decides.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Found {
    taken: String,
    copy: u32,
    path: PathBuf,
    model: String,
}

/// The backup folders [`newest_backups`] kept, newest first, and what it left out or could not
/// read.
#[derive(Default)]
struct Newest {
    kept: Vec<Found>,
    /// More than [`LIST_MAX`] backup folders were found.
    cut: bool,
    /// The folder, or part of it, could not be read.
    unreadable: bool,
    /// The folder does not exist.
    missing: bool,
}

/// The newest [`LIST_MAX`] backup folders under `dest_root`, newest first. A folder older than
/// every kept one is dropped as it is read, so at most `LIST_MAX` are held however many there are.
/// A folder that does not exist holds none and is `missing`; any other error is `unreadable`, and
/// a read that fails part way keeps what it read before.
fn newest_backups(dest_root: &Path) -> Newest {
    let entries = match std::fs::read_dir(dest_root) {
        Ok(entries) => entries,
        Err(error) => {
            let missing = error.kind() == std::io::ErrorKind::NotFound;
            return Newest {
                unreadable: !missing,
                missing,
                ..Newest::default()
            };
        }
    };
    // The newest so far; the top of the heap is the oldest of them.
    let mut kept = BinaryHeap::<Reverse<Found>>::new();
    let (mut cut, mut unreadable) = (false, false);
    for entry in entries {
        // A failed read of the folder ends it (std's iterator stops after one anyway).
        let Ok(entry) = entry else {
            unreadable = true;
            break;
        };
        // `file_type` does not follow links: a link to a folder is not a backup. An entry removed
        // while the folder was read is simply gone.
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => {}
            Ok(_) => continue,
            Err(error) => {
                unreadable |= error.kind() != std::io::ErrorKind::NotFound;
                continue;
            }
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let Some((model, taken)) = manifest::parse_dir_name(name) else {
            continue;
        };
        let found = Found {
            taken,
            copy: manifest::copy_number(name),
            path: entry.path(),
            model,
        };
        if kept.len() < LIST_MAX {
            kept.push(Reverse(found));
            continue;
        }
        cut = true;
        if let Some(mut oldest) = kept.peek_mut()
            && found > oldest.0
        {
            *oldest = Reverse(found);
        }
    }
    Newest {
        // Ascending `Reverse` order is newest first.
        kept: kept
            .into_sorted_vec()
            .into_iter()
            .map(|Reverse(found)| found)
            .collect(),
        cut,
        unreadable,
        missing: false,
    }
}

/// One folder as the listing shows it: from its receipt when one can be read, else unverified
/// with the size of its files, walked within what is left of `walk`.
fn summarize(found: Found, walk: &mut Walk) -> BackupSummary {
    let Found {
        taken, path, model, ..
    } = found;
    let incomplete = std::fs::symlink_metadata(path.join(INCOMPLETE)).is_ok();
    let (bytes, bytes_approximate, verified) = match read_receipt(&path.join(RECEIPT)) {
        Some(receipt) => (receipt.bytes, false, receipt.verified && !incomplete),
        None => {
            let (bytes, approximate) = disk_bytes(&path.join(FILES), walk);
            (bytes, approximate, false)
        }
    };
    BackupSummary {
        path,
        model,
        taken,
        bytes,
        bytes_approximate,
        verified,
    }
}

/// A backup's receipt, or `None` when there is none to read: missing, a link (not followed), not
/// a regular file, over [`RECEIPT_CAP`] bytes, or not a receipt ([`open_regular`]). At most
/// `RECEIPT_CAP + 1` bytes are read, so a file that grows after it was measured stays bounded.
fn read_receipt(path: &Path) -> Option<ReceiptFile> {
    use std::io::Read as _;
    let (file, len) = open_regular(path, RECEIPT_CAP)?;
    let mut text = String::with_capacity(usize::try_from(len).ok()?);
    file.take(RECEIPT_CAP + 1).read_to_string(&mut text).ok()?;
    if text.len() as u64 > RECEIPT_CAP {
        return None;
    }
    manifest::parse_receipt(&text)
}

/// `path` opened for reading, with its size, when it is a regular file of at most `cap` bytes.
/// The open follows no link (`O_NOFOLLOW`), never waits (`O_NONBLOCK`: a FIFO without a writer
/// would block it) and never makes a terminal the controlling one (`O_NOCTTY`). Type and size are
/// read from the open descriptor, so nothing can be swapped between the check and the read; then
/// `O_NONBLOCK` is cleared, so a filesystem that honours it (FUSE) never answers a read EAGAIN.
fn open_regular(path: &Path, cap: u64) -> Option<(std::fs::File, u64)> {
    use std::os::fd::AsRawFd as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(path)
        .ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > cap {
        return None;
    }
    let fd = file.as_raw_fd();
    // SAFETY: `fd` is open for as long as `file` lives; F_GETFL only reads its status flags.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    // SAFETY: as above; F_SETFL changes only the status flags of this open file.
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags & !libc::O_NONBLOCK) } < 0 {
        return None;
    }
    Some((file, meta.len()))
}

/// One running backup: the session, the folder and the caller's progress and cancel hooks.
struct Job<'a> {
    session: &'a SshSession,
    dir: &'a Path,
    progress: &'a (dyn Fn(BackupProgress) + Send + Sync),
    cancel: &'a CancellationToken,
    estimate: u64,
    /// The verify buffer ([`BUF`]), made once before the copy and lent to each verify. One
    /// buffer for the whole backup keeps the read-back's memory flat; made at that one sequential
    /// point, its cost does not depend on what the concurrent copies left in the heap (a fresh
    /// zeroed buffer per verify cost the `backup_backup_changed` bench case up to about 130,000
    /// instructions more or less from run to run, as calloc did or did not have to clear reused
    /// memory).
    hash_buf: std::sync::Mutex<Option<Vec<u8>>>,
}

/// The progress of one phase, or of one step of the retry passes' shared figure, fed by the
/// files on the way at once: bytes as they move, reported every [`PROGRESS_STEP`] bytes and after
/// every file. Its figure starts at `floor` and stops at `ceil` within the phase's `total`. Every
/// future of a phase runs on the backup's one task, so the counters only need to be shareable,
/// not ordered.
struct Meter<'a> {
    progress: &'a (dyn Fn(BackupProgress) + Send + Sync),
    phase: BackupPhase,
    /// The retry pass (0 outside them).
    pass: u32,
    total: u64,
    floor: u64,
    ceil: u64,
    done: AtomicU64,
    reported: AtomicU64,
}

impl<'a> Meter<'a> {
    /// A phase's meter over `total` bytes, reporting to `progress`; reports the phase at 0.
    fn start(
        progress: &'a (dyn Fn(BackupProgress) + Send + Sync),
        phase: BackupPhase,
        total: u64,
    ) -> Meter<'a> {
        Meter::span(progress, phase, 0, total, 0, total)
    }

    /// A step of retry pass `pass` within a figure over `total`: it starts at `floor` (reported at
    /// once) and never goes past `ceil`.
    fn span(
        progress: &'a (dyn Fn(BackupProgress) + Send + Sync),
        phase: BackupPhase,
        pass: u32,
        total: u64,
        floor: u64,
        ceil: u64,
    ) -> Meter<'a> {
        let meter = Meter {
            progress,
            phase,
            pass,
            total,
            floor,
            ceil,
            done: AtomicU64::new(0),
            reported: AtomicU64::new(0),
        };
        meter.report(0);
        meter
    }

    /// `bytes` more done; reported once [`PROGRESS_STEP`] bytes have gathered.
    fn add(&self, bytes: u64) {
        let done = self.done.fetch_add(bytes, Ordering::Relaxed) + bytes;
        if done.saturating_sub(self.reported.load(Ordering::Relaxed)) >= PROGRESS_STEP {
            self.report(done);
        }
    }

    /// `bytes` more done, not reported yet (a file whose end is reported next).
    fn count(&self, bytes: u64) {
        self.done.fetch_add(bytes, Ordering::Relaxed);
    }

    /// A file is finished: reports where the phase stands.
    fn file_done(&self) {
        self.report(self.done.load(Ordering::Relaxed));
    }

    /// The step is over: reports its end (`ceil`; the total for a whole phase).
    fn finish(&self) {
        self.emit(self.ceil);
    }

    /// Reports `done` bytes of this step, from `floor` and at most `ceil`.
    fn report(&self, done: u64) {
        self.reported.store(done, Ordering::Relaxed);
        self.emit(self.floor.saturating_add(done).min(self.ceil));
    }

    fn emit(&self, figure: u64) {
        (self.progress)(BackupProgress {
            phase: self.phase,
            done_bytes: figure.min(self.total),
            total_bytes: self.total,
            pass: self.pass,
        });
    }
}

/// How one file's copy ended.
struct Copied {
    /// Permission bits `lstat` saw.
    mode: u32,
    /// Bytes written to the copy.
    size: u64,
    /// Why the copy is not the whole file, if it is not.
    problem: Option<Problem>,
}

/// Where one retry pass sits in the passes' one progress figure (`BackupProgress`).
#[derive(Debug, Clone, Copy)]
struct Shares {
    /// The pass, from 1.
    pass: u32,
    /// The figure's total.
    total: u64,
    /// The pass's share: from `floor` to `ceil`.
    floor: u64,
    ceil: u64,
}

impl Copied {
    /// Nothing was copied, for `problem`.
    fn none(mode: u32, problem: Problem) -> Copied {
        Copied {
            mode,
            size: 0,
            problem: Some(problem),
        }
    }
}

impl Job<'_> {
    async fn run(&self, info: &TabletInfo, taken: &str) -> Result<BackupReceipt, DeviceError> {
        // Labels of refused or failed tablet output, and paths the tablet listed wrongly; the
        // files' own problems stay with their entries until the receipt is written.
        let mut notes = Vec::new();
        let (mut entries, links) = self.hash_on_tablet(&mut notes).await?;
        // The second space check, before anything is copied: the sizes of the listed files.
        let listed = self.listed_bytes(&entries).await?;
        let dir = self.dir.to_path_buf();
        let have = blocking(move || free_bytes(&dir)).await?;
        manifest::check_space(listed, have)?;
        let files_dir = self.dir.join(FILES);
        make_private_dir(&files_dir, false).await?;
        self.lend_back(vec![0u8; BUF]);
        let all: Vec<usize> = (0..entries.len()).collect();
        let copying = Meter::start(self.progress, BackupPhase::Copying, self.estimate);
        self.copy_files(&files_dir, &mut entries, &all, &copying, false)
            .await?;
        copying.finish();
        let copied_bytes = entries
            .iter()
            .filter(|entry| entry.copied)
            .map(|entry| entry.size)
            .sum();
        let verifying = Meter::start(self.progress, BackupPhase::Verifying, copied_bytes);
        self.verify(&files_dir, &mut entries, &all, &verifying)
            .await?;
        verifying.finish();
        let entries = self.retry(&files_dir, entries).await?;
        let recopied = entries.iter().filter(|entry| entry.needed_again).count() as u64;
        let links = self.write_manifest(&entries, &links, &mut notes).await?;
        let files = entries.iter().filter(|entry| entry.copied).count() as u64;
        let bytes = entries
            .iter()
            .filter(|entry| entry.copied)
            .map(|entry| entry.size)
            .sum();
        let mut changed: Vec<FileKind> = entries
            .iter()
            .filter(|entry| entry.problem.is_some_and(Problem::changed_on_tablet))
            .map(|entry| manifest::kind_of(&entry.path))
            .collect();
        changed.sort_unstable();
        changed.dedup();
        let mut mismatches = notes;
        mismatches.extend(
            entries
                .iter()
                .filter(|entry| entry.problem.is_some())
                .map(|entry| entry.path.clone()),
        );
        if files == 0 {
            mismatches.push("the tablet listed no files".to_owned());
        }
        mismatches.sort();
        mismatches.dedup();
        let verified = mismatches.is_empty();
        let receipt = ReceiptFile {
            format: 1,
            model: info.model.slug().to_owned(),
            software: info.software.clone(),
            taken: taken.to_owned(),
            roots: BUNDLED_ROOTS
                .iter()
                .map(|root| (*root).to_owned())
                .collect(),
            files,
            links,
            bytes,
            verified,
            recopied,
            mismatches,
        };
        write_private(
            &self.dir.join(RECEIPT),
            manifest::receipt_text(&receipt)?.as_bytes(),
        )
        .await?;
        Ok(BackupReceipt {
            path: self.dir.to_path_buf(),
            verified,
            files,
            bytes,
            mismatches: receipt.mismatches,
            recopied,
            changed,
        })
    }

    /// Phase Hashing, first half: the tablet hashes every file of the set; the list streams to
    /// disk and is parsed from a memory map, so a large library costs no heap. Progress reaches
    /// half the estimate; `listed_bytes` takes it the rest of the way.
    async fn hash_on_tablet(
        &self,
        mismatches: &mut Vec<String>,
    ) -> Result<(Vec<FileEntry>, Vec<String>), DeviceError> {
        self.report(BackupPhase::Hashing, 0, self.estimate);
        let path = self.dir.join(MANIFEST_TABLET);
        let mut file = create_private(&path).await?;
        let listed = guard(
            self.cancel,
            self.session
                .run_to_file(Template::BackupManifest, &mut file, MANIFEST_CAP),
        )
        .await;
        match listed {
            Ok(_) => {}
            Err(DeviceError::Remote { exit, .. }) => {
                mismatches.push(format!(
                    "the tablet could not hash every file (exit {exit})"
                ));
            }
            Err(error) => return Err(error),
        }
        file.sync_all().await?;
        drop(file);
        let links_raw = match guard(
            self.cancel,
            self.session.run(Template::BackupLinks, LINKS_CAP),
        )
        .await
        {
            Ok(raw) => raw,
            Err(DeviceError::Remote { exit, .. }) => {
                mismatches.push(format!(
                    "the tablet could not list every link (exit {exit})"
                ));
                Vec::new()
            }
            Err(error) => return Err(error),
        };
        let (entries, refused) = blocking(move || {
            let mut refused = Vec::new();
            let entries = parse_manifest_file(&path, &mut refused)?;
            Ok((entries, refused))
        })
        .await?;
        mismatches.extend(refused);
        let links = manifest::parse_link_list(&links_raw, BUNDLED_ROOTS, mismatches);
        self.report(BackupPhase::Hashing, self.estimate / 2, self.estimate);
        Ok((entries, links))
    }

    /// Copies the entries at `indices` over SFTP read, straight to `files/<path>` (0600), up to
    /// [`COPY_IN_FLIGHT`] at once within the [`READ_AHEAD`] budget (G45). Each
    /// entry ends with its mode, the bytes copied, `copied` when the whole file is on disk, and
    /// the problem when it is not (`again`: a retry pass writes the earlier copy over). A local
    /// error other than a name clash stops the backup, as does a cancel or a lost connection.
    async fn copy_files(
        &self,
        files_dir: &Path,
        entries: &mut [FileEntry],
        indices: &[usize],
        meter: &Meter<'_>,
        again: bool,
    ) -> Result<(), DeviceError> {
        use futures_util::StreamExt as _;
        let sftp = guard(self.cancel, self.session.sftp()).await?;
        let budget = tokio::sync::Semaphore::new(READ_AHEAD_KIB as usize);
        let mut ended = Vec::with_capacity(indices.len());
        {
            let listed: &[FileEntry] = entries;
            // By index, so the closure takes no borrowed argument (a closure over `&FileEntry`
            // makes the backup future fail the `Send` check: rustc's higher-ranked lifetime
            // limitation). Results are kept by index and applied once no copy borrows the list.
            let copies = futures_util::stream::iter(indices.iter().copied())
                .map(|index| {
                    let rel = listed.get(index).map(|entry| entry.path.clone());
                    let budget = &budget;
                    async move {
                        let rel = rel.ok_or_else(|| DeviceError::invalid("no such listed file"))?;
                        let copied = self
                            .copy_one(sftp, files_dir, &rel, again, budget, meter)
                            .await?;
                        Ok::<_, DeviceError>((index, copied))
                    }
                })
                .buffer_unordered(COPY_IN_FLIGHT);
            let mut copies = std::pin::pin!(copies);
            while let Some(next) = guard(self.cancel, async { Ok(copies.next().await) }).await? {
                ended.push(next?);
                meter.file_done();
            }
        }
        for (index, copied) in ended {
            let Some(entry) = entries.get_mut(index) else {
                continue;
            };
            entry.mode = copied.mode;
            entry.size = copied.size;
            entry.copied = copied.problem.is_none();
            entry.problem = copied.problem;
            entry.local = None;
        }
        Ok(())
    }

    /// One file's copy: `lstat` (only a regular file is opened, so a FIFO or a device never is),
    /// its share of [`READ_AHEAD`] (`budget`, in KiB), open, then at most `size + 1` bytes read to
    /// disk and synced; the share is given back once the file is closed.
    async fn copy_one(
        &self,
        sftp: &SftpRead,
        files_dir: &Path,
        rel: &str,
        again: bool,
        budget: &tokio::sync::Semaphore,
        meter: &Meter<'_>,
    ) -> Result<Copied, DeviceError> {
        let remote = format!("/{rel}");
        let Some(stat) = guard(self.cancel, sftp.lstat(&remote)).await? else {
            return Ok(Copied::none(0, Problem::Unreadable));
        };
        if !stat.regular {
            return Ok(Copied::none(stat.mode, Problem::Unreadable));
        }
        // The share is given back only after the remote file is closed: it is declared before
        // `source`, so every early return drops `source` first, and the end drops both
        // explicitly in that order. Dropping a russh-sftp file sends its close at once.
        let share = guard(self.cancel, async {
            budget
                .acquire_many(read_ahead_kib(stat.size))
                .await
                .map_err(|_| DeviceError::invalid("the copy stopped"))
        })
        .await?;
        let Some(mut source) = guard(self.cancel, sftp.open(&remote)).await? else {
            return Ok(Copied::none(stat.mode, Problem::Unreadable));
        };
        let mut target = match create_local(files_dir, rel, again).await {
            Ok(file) => file,
            Err(error) if is_path_conflict(&error) => {
                return Ok(Copied::none(stat.mode, Problem::Clash));
            }
            Err(error) => return Err(not_created(rel, &error)),
        };
        // One byte past the size shows that the file grew.
        let room = usize::try_from(stat.size.saturating_add(1)).unwrap_or(COPY_BUF);
        let mut buf = vec![0u8; room.min(COPY_BUF)];
        let mut written = 0u64;
        let mut grew = false;
        loop {
            // At most `size + 1` bytes in all: one byte past the size `lstat` reported shows
            // that the file grew, and a file swapped for an endless one cannot fill the disk.
            let room = stat.size.saturating_add(1).saturating_sub(written);
            let want = usize::try_from(room).map_or(buf.len(), |room| room.min(buf.len()));
            let window = buf
                .get_mut(..want)
                .ok_or_else(|| DeviceError::invalid("read past the buffer"))?;
            let read = guard(self.cancel, source.read(window)).await?;
            if read == 0 {
                break;
            }
            let chunk = buf
                .get(..read)
                .ok_or_else(|| DeviceError::invalid("read past the buffer"))?;
            target.write_all(chunk).await?;
            written += read as u64;
            meter.add(read as u64);
            if written > stat.size {
                // The file grew after `lstat`: what is on disk is not the hashed file.
                grew = true;
                break;
            }
        }
        // Close the remote file (its read-ahead ends with it), then give the share back.
        drop(source);
        drop(share);
        target.flush().await?;
        target.sync_data().await?;
        Ok(Copied {
            mode: stat.mode,
            size: written,
            problem: grew.then_some(Problem::Grew),
        })
    }

    /// Phase Hashing, second half: the bytes the listed regular files hold on the tablet now
    /// (`lstat` sizes; a file that is gone or not regular counts nothing). Unlike `du`, which
    /// counts allocated blocks, this is what SFTP writes locally: a sparse file is copied in
    /// full. Up to `LSTAT_IN_FLIGHT` requests are in flight, so a large library does not wait
    /// one round trip per file, and progress climbs from half the estimate to the estimate as
    /// the sizes come back (at least every 1 % of the files).
    async fn listed_bytes(&self, entries: &[FileEntry]) -> Result<u64, DeviceError> {
        use futures_util::StreamExt as _;
        let sftp = guard(self.cancel, self.session.sftp()).await?;
        let half = self.estimate / 2;
        let rest = self.estimate - half;
        let count = entries.len() as u64;
        let step = (count / 100).max(1);
        // By index, so the closure takes no borrowed argument (a closure over `&FileEntry` makes
        // the backup future fail the `Send` check: rustc's higher-ranked lifetime limitation).
        let sizes = in_flight(0..entries.len(), LSTAT_IN_FLIGHT, |index| {
            let remote = entries.get(index).map(|entry| format!("/{}", entry.path));
            async move {
                match remote {
                    Some(remote) => sftp.lstat(&remote).await,
                    None => Ok(None),
                }
            }
        });
        let mut sizes = std::pin::pin!(sizes);
        let mut total = 0u64;
        let mut done = 0u64;
        while let Some(stat) = guard(self.cancel, async { Ok(sizes.next().await) }).await? {
            if let Some(stat) = stat?
                && stat.regular
            {
                total = total.saturating_add(stat.size);
            }
            done += 1;
            if done.is_multiple_of(step) || done == count {
                let part = u128::from(rest) * u128::from(done) / u128::from(count);
                let part = u64::try_from(part).unwrap_or(rest);
                self.report(BackupPhase::Hashing, half + part, self.estimate);
            }
        }
        if count == 0 {
            self.report(BackupPhase::Hashing, self.estimate, self.estimate);
        }
        Ok(total)
    }

    /// The retry passes (G46). They run when files are wrong after the copy (their copy does not
    /// match, they grew, or they were gone), at most [`RETRY_PASSES`] times and while files are
    /// still wrong. Each pass has the tablet hash every file again and compares that manifest with
    /// every file ([`manifest::join_listing`]): a file still wrong takes its new hash; a file
    /// whose copy verified but whose hash has changed since is wrong again; both are copied again
    /// and read back. A file still wrong that the manifest no longer lists is given up. So every
    /// file ends compared with the last manifest that listed it. More than [`RETRY_FILES`] files
    /// to copy, after the copy or in a pass, end the retries and those files stay wrong; a tablet
    /// that refuses the manifest ends them too. Every file that needed a second copy, copied or
    /// not, is marked `needed_again`. The entries go in and come back: each pass's comparison runs
    /// on the blocking pool, like every manifest parse.
    async fn retry(
        &self,
        files_dir: &Path,
        mut entries: Vec<FileEntry>,
    ) -> Result<Vec<FileEntry>, DeviceError> {
        let mut left: Vec<usize> = Vec::new();
        for (index, entry) in entries.iter_mut().enumerate() {
            if entry.problem.is_some_and(Problem::retryable) {
                entry.needed_again = true;
                left.push(index);
            }
        }
        if left.len() > RETRY_FILES {
            tracing::info!(
                step = "backup",
                files = left.len(),
                "too many files changed during the copy to copy them again"
            );
            return Ok(entries);
        }
        if left.is_empty() {
            return Ok(entries);
        }
        // One figure for all passes (`BackupProgress`): each pass's share is twice the bytes of
        // the files the first pass copies again, as their last copies hold them.
        let bytes: u64 = left
            .iter()
            .filter_map(|index| entries.get(*index))
            .map(|entry| entry.size)
            .fold(0, u64::saturating_add);
        let share = bytes.saturating_mul(2).max(1);
        let total = share.saturating_mul(RETRY_PASSES as u64);
        let mut last = 1;
        for pass in 1..=RETRY_PASSES {
            if left.is_empty() {
                break;
            }
            last = u32::try_from(pass).unwrap_or(u32::MAX);
            let floor = share.saturating_mul(pass as u64 - 1);
            let shares = Shares {
                pass: last,
                total,
                floor,
                ceil: floor.saturating_add(share),
            };
            let (back, next) = self.retry_pass(files_dir, entries, shares).await?;
            entries = back;
            let Some(next) = next else {
                break;
            };
            left = next;
            tracing::info!(
                step = "backup",
                pass,
                needed_again = entries.iter().filter(|entry| entry.needed_again).count(),
                left = left.len(),
                "files copied again"
            );
        }
        // The retries are over, after fewer passes too: the figure ends whole.
        Meter::span(
            self.progress,
            BackupPhase::Recopying,
            last,
            total,
            total,
            total,
        );
        Ok(entries)
    }

    /// One retry pass: the manifest again, kept as `manifest-tablet-retry-<pass>.txt`, compared
    /// with every entry ([`manifest::join_listing`]), then the files it marks copied again and
    /// read back. `shares` places the pass in the passes' one figure. Returns the entries and the
    /// files still wrong after it, or `None` when the retries end: the tablet refused the
    /// manifest, or more than [`RETRY_FILES`] files are to be copied. A failing exit status of the
    /// manifest is not an error here: the backup's own manifest decided what the backup holds,
    /// and a file the tablet could not hash now has no line and is treated as not listed.
    async fn retry_pass(
        &self,
        files_dir: &Path,
        entries: Vec<FileEntry>,
        shares: Shares,
    ) -> Result<(Vec<FileEntry>, Option<Vec<usize>>), DeviceError> {
        let Shares {
            pass,
            total,
            floor,
            ceil,
        } = shares;
        // While the tablet checks, the figure stands at the start of the pass's share.
        let _checking = Meter::span(
            self.progress,
            BackupPhase::Rechecking,
            pass,
            total,
            floor,
            floor,
        );
        let path = self.dir.join(format!("{MANIFEST_RETRY}-{pass}.txt"));
        let mut file = create_private(&path).await?;
        let listed = guard(
            self.cancel,
            self.session
                .run_to_file(Template::BackupManifest, &mut file, MANIFEST_CAP),
        )
        .await;
        match listed {
            Ok(_) | Err(DeviceError::Remote { .. }) => {}
            Err(DeviceError::Refused { template }) => {
                tracing::warn!(step = "backup", pass, template, "retry pass refused");
                return Ok((entries, None));
            }
            Err(error) => return Err(error),
        }
        file.sync_all().await?;
        drop(file);
        let (mut entries, again) = blocking(move || {
            let mut entries = entries;
            let listing = listing_from_file(&path)?;
            let again = manifest::join_listing(&mut entries, &listing);
            Ok((entries, again))
        })
        .await?;
        if again.len() > RETRY_FILES {
            tracing::info!(
                step = "backup",
                pass,
                files = again.len(),
                "too many files changed to copy them again"
            );
            return Ok((entries, None));
        }
        let meter = Meter::span(
            self.progress,
            BackupPhase::Recopying,
            pass,
            total,
            floor,
            ceil,
        );
        self.copy_files(files_dir, &mut entries, &again, &meter, true)
            .await?;
        self.verify(files_dir, &mut entries, &again, &meter).await?;
        meter.finish();
        let still: Vec<usize> = again
            .into_iter()
            .filter(|index| {
                entries
                    .get(*index)
                    .is_some_and(|entry| entry.problem.is_some_and(Problem::retryable))
            })
            .collect();
        Ok((entries, Some(still)))
    }

    /// Writes `manifest.tsv`: the header, one row per listed file, then one row per symlink with
    /// its target. Each target is read over SFTP and written out at once, so no target is held
    /// in memory however long the tablet's link list is. A link that is gone is a mismatch; a
    /// link is never created locally. Returns the number of link rows.
    async fn write_manifest(
        &self,
        entries: &[FileEntry],
        links: &[String],
        mismatches: &mut Vec<String>,
    ) -> Result<u64, DeviceError> {
        let mut out =
            tokio::io::BufWriter::new(create_private(&self.dir.join(MANIFEST_TSV)).await?);
        out.write_all(manifest::TSV_HEADER.as_bytes()).await?;
        for entry in entries {
            out.write_all(manifest::file_row(entry).as_bytes()).await?;
        }
        let sftp = guard(self.cancel, self.session.sftp()).await?;
        let mut rows = 0u64;
        for path in links {
            match guard(self.cancel, sftp.read_link(&format!("/{path}"))).await? {
                Some(target) => {
                    out.write_all(manifest::link_row(path, &target).as_bytes())
                        .await?;
                    rows += 1;
                }
                None => mismatches.push(path.clone()),
            }
        }
        out.flush().await?;
        out.into_inner().sync_all().await?;
        Ok(rows)
    }

    /// Reads back the copies of the entries at `indices` that were copied whole and hashes them
    /// on one blocking-pool job (`hash_copies`), which sends each file's result back so progress
    /// is reported per file; a hash that differs from the tablet's is `Changed`.
    async fn verify(
        &self,
        files_dir: &Path,
        entries: &mut [FileEntry],
        indices: &[usize],
        meter: &Meter<'_>,
    ) -> Result<(), DeviceError> {
        let copied: Vec<usize> = indices
            .iter()
            .copied()
            .filter(|index| entries.get(*index).is_some_and(|entry| entry.copied))
            .collect();
        let paths: Vec<PathBuf> = copied
            .iter()
            .filter_map(|index| entries.get(*index))
            .map(|entry| files_dir.join(&entry.path))
            .collect();
        let (sender, mut results) = tokio::sync::mpsc::unbounded_channel();
        let stop = self.cancel.clone();
        let buf = self
            .hash_buf
            .lock()
            .ok()
            .and_then(|mut slot| slot.take())
            .unwrap_or_else(|| vec![0u8; BUF]);
        let job = tokio::task::spawn_blocking(move || hash_copies(paths, buf, &stop, &sender));
        for index in copied {
            let next = guard(self.cancel, async {
                results
                    .recv()
                    .await
                    .ok_or_else(|| DeviceError::invalid("the hashing task stopped"))
            })
            .await?;
            let local = next?;
            let Some(entry) = entries.get_mut(index) else {
                continue;
            };
            if local != entry.tablet {
                entry.problem = Some(Problem::Changed);
            }
            entry.local = Some(local);
            meter.count(entry.size);
            meter.file_done();
        }
        let buf = job
            .await
            .map_err(|_| DeviceError::invalid("the hashing task stopped"))?;
        self.lend_back(buf);
        Ok(())
    }

    /// Keeps `buf` as the verify buffer for the next verify.
    fn lend_back(&self, buf: Vec<u8>) {
        if let Ok(mut slot) = self.hash_buf.lock() {
            *slot = Some(buf);
        }
    }

    fn report(&self, phase: BackupPhase, done: u64, total: u64) {
        (self.progress)(BackupProgress {
            phase,
            done_bytes: done.min(total),
            total_bytes: total,
            pass: 0,
        });
    }
}

/// The share of [`READ_AHEAD`] a file of `size` bytes takes, in KiB: its size rounded up, at
/// least 1 KiB, at most all of it.
fn read_ahead_kib(size: u64) -> u32 {
    u32::try_from(size.div_ceil(1024))
        .unwrap_or(READ_AHEAD_KIB)
        .clamp(1, READ_AHEAD_KIB)
}

/// Awaits `work` unless the user cancels first; a cancel is `Interrupted`, like a lost connection.
async fn guard<T>(
    cancel: &CancellationToken,
    work: impl std::future::Future<Output = Result<T, DeviceError>>,
) -> Result<T, DeviceError> {
    tokio::select! {
        biased;
        () = cancel.cancelled() => Err(DeviceError::Interrupted),
        result = work => result,
    }
}

/// A retry pass's manifest at `path` as sorted `(path, hash)` pairs ([`manifest::parse_listing`]),
/// read through a read-only memory map like the first manifest.
fn listing_from_file(path: &Path) -> Result<Vec<(String, [u8; 32])>, DeviceError> {
    let file = std::fs::File::open(path)?;
    if file.metadata()?.len() == 0 {
        return Ok(Vec::new());
    }
    // SAFETY: as in `parse_manifest_file`: the file is private to this backup and nothing writes
    // to it any more.
    let map = unsafe { memmap2::Mmap::map(&file) }?;
    Ok(manifest::parse_listing(&map, BUNDLED_ROOTS))
}

/// Parses the streamed tablet manifest through a read-only memory map.
fn parse_manifest_file(
    path: &Path,
    mismatches: &mut Vec<String>,
) -> Result<Vec<FileEntry>, DeviceError> {
    let file = std::fs::File::open(path)?;
    if file.metadata()?.len() == 0 {
        return Ok(Vec::new());
    }
    // SAFETY: the file is private to this backup (0600 inside the 0700 folder created above) and
    // nothing writes to it any more, so the mapping cannot change while it is read.
    let map = unsafe { memmap2::Mmap::map(&file) }?;
    Ok(manifest::parse_manifest(&map, BUNDLED_ROOTS, mismatches))
}

/// `<dest_root>/<slug>-<stamp>`, or with `-2` … `-99` appended when that name exists.
async fn create_backup_dir(
    dest_root: &Path,
    slug: &str,
    stamp: &str,
) -> Result<PathBuf, DeviceError> {
    for n in 1..=99u32 {
        let name = if n == 1 {
            format!("{slug}-{stamp}")
        } else {
            format!("{slug}-{stamp}-{n}")
        };
        let path = dest_root.join(name);
        match make_private_dir(&path, false).await {
            Ok(()) => return Ok(path),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.into()),
        }
    }
    Err(DeviceError::Io(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "too many backups in one second",
    )))
}

/// Creates a folder with mode 0700 (and its parents when `recursive`).
async fn make_private_dir(path: &Path, recursive: bool) -> std::io::Result<()> {
    let mut builder = tokio::fs::DirBuilder::new();
    builder.recursive(recursive).mode(0o700);
    builder.create(path).await
}

/// Creates a new file with mode 0600; fails if it exists.
async fn create_private(path: &Path) -> std::io::Result<tokio::fs::File> {
    tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .await
}

/// Writes a new private file and syncs it.
async fn write_private(path: &Path, bytes: &[u8]) -> Result<(), DeviceError> {
    let mut file = create_private(path).await?;
    file.write_all(bytes).await?;
    file.flush().await?;
    file.sync_all().await?;
    Ok(())
}

/// `files/<rel>`: parent folders 0700, the file 0600. `rel` was accepted by `checked_path`. The
/// first copy creates a new file (a file already there is a name clash); a retry pass (`again`)
/// writes the earlier copy over, or creates it when there was none.
async fn create_local(
    files_dir: &Path,
    rel: &str,
    again: bool,
) -> std::io::Result<tokio::fs::File> {
    let path = files_dir.join(rel);
    if let Some(parent) = path.parent() {
        make_private_dir(parent, true).await?;
    }
    if again {
        rewrite_private(&path).await
    } else {
        create_private(&path).await
    }
}

/// Opens `path` to be written from its start: emptied when it exists, created 0600 when it does
/// not. A link at `path` is not followed (Paperline never makes one in a backup); a folder
/// there is a name clash.
async fn rewrite_private(path: &Path) -> std::io::Result<tokio::fs::File> {
    tokio::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
        .await
}

/// `work` applied to every item with at most `limit` futures running at once; the results come
/// in item order.
fn in_flight<I, F, Fut>(
    items: I,
    limit: usize,
    work: F,
) -> impl futures_util::Stream<Item = Fut::Output>
where
    I: IntoIterator,
    F: FnMut(I::Item) -> Fut,
    Fut: std::future::Future,
{
    use futures_util::StreamExt as _;
    futures_util::stream::iter(items).map(work).buffered(limit)
}

/// Runs blocking file-system work (a `statvfs` probe, the manifest parse) on the blocking pool,
/// like every other local file operation of a backup, so the async executor never waits on the
/// disk.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, DeviceError> + Send + 'static,
) -> Result<T, DeviceError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|_| DeviceError::invalid("a blocking file task stopped"))?
}

/// The error that stops a backup when `files/<rel>` cannot be created for a reason other than a
/// name clash (a FAT folder refuses `:`, every filesystem an over-long name). Its text, for the
/// backup dialog, names the relative path and the system's reason; its `Debug` (`NotCreated`)
/// keeps the reason and hides the path, and `DeviceError`'s own text is the error kind alone,
/// so no log shows the path.
fn not_created(rel: &str, error: &std::io::Error) -> DeviceError {
    let reason = match error.raw_os_error() {
        Some(code) => std::io::Error::from_raw_os_error(code),
        None => std::io::Error::new(error.kind(), error.to_string()),
    };
    DeviceError::Io(std::io::Error::new(
        error.kind(),
        NotCreated {
            rel: rel.to_owned(),
            reason,
        },
    ))
}

/// Why a file of the backup could not be created: the tablet-relative path and the system's
/// reason. `Display` is the dialog text with both; `Debug`, which `?err` logging prints, keeps
/// only the reason (spec §13.3: file names are never logged).
struct NotCreated {
    rel: String,
    reason: std::io::Error,
}

impl std::fmt::Display for NotCreated {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "the backup folder cannot hold \"{}\": {}",
            self.rel, self.reason
        )
    }
}

impl std::fmt::Debug for NotCreated {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NotCreated")
            .field("rel", &"<tablet path>")
            .field("reason", &self.reason)
            .finish()
    }
}

impl std::error::Error for NotCreated {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.reason)
    }
}

/// A local name clash caused by the tablet's listing (a file where a folder is needed, or the
/// reverse): recorded as a mismatch. Every other local error stops the backup.
fn is_path_conflict(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::AlreadyExists
            | std::io::ErrorKind::NotADirectory
            | std::io::ErrorKind::IsADirectory
    )
}

/// The verify phase's one blocking-pool job: hashes every copied file in order with the backup's
/// one buffer, sends each result back, and returns the buffer. It runs once per backup, plus once
/// per retry pass (G46) when files changed, which lets the `backup_backup` bench case, where none
/// does, count it (`worker: "*::backup::hash_copies"`; bench-gate checks "exactly once" with
/// `cargo xtask worker-calls`); `#[inline(never)]` keeps its symbol. It stops at a cancel or when
/// the receiving side has gone (an error ended the verify phase).
#[inline(never)]
fn hash_copies(
    paths: Vec<PathBuf>,
    mut buf: Vec<u8>,
    cancel: &CancellationToken,
    results: &tokio::sync::mpsc::UnboundedSender<std::io::Result<[u8; 32]>>,
) -> Vec<u8> {
    for path in paths {
        if cancel.is_cancelled() || results.send(hash_file(&path, &mut buf)).is_err() {
            break;
        }
    }
    buf
}

fn hash_file(path: &Path, buf: &mut [u8]) -> std::io::Result<[u8; 32]> {
    use sha2::Digest as _;
    use std::io::Read as _;
    let mut file = std::fs::File::open(path)?;
    let mut hasher = sha2::Sha256::new();
    loop {
        let read = file.read(buf)?;
        if read == 0 {
            break;
        }
        hasher.update(buf.get(..read).unwrap_or_default());
    }
    Ok(hasher.finalize().into())
}

/// The size walks of one listing: an entry budget every walk spends from, and a depth cap per walk.
#[derive(Debug, Clone, Copy)]
struct Walk {
    /// Folder entries the listing's walks may still examine.
    entries_left: usize,
    /// Folder levels a walk opens below the folder it sizes.
    depth: usize,
}

/// Bytes of the regular files under `dir`, links not followed (a backup without a receipt), and
/// whether that is a lower bound: the walk spent `walk`'s entry budget, met a folder deeper than
/// `walk.depth` levels below `dir`, met a link (`dir` itself included: Paperline records the
/// tablet's links in `manifest.tsv` and never makes one under `files/`, so what a link points at
/// is not the backup's), or could not read part of the tree. Only a missing `dir` is an exact 0
/// (the backup never copied a file); an entry removed while the walk runs is a real absence, not
/// an error. One open folder per level is held (at most `walk.depth + 1`, each a
/// descriptor and its read buffer), so the walk's memory and descriptors grow with the depth,
/// never with the number of entries.
fn disk_bytes(dir: &Path, walk: &mut Walk) -> (u64, bool) {
    let absent = |error: &std::io::Error| error.kind() == std::io::ErrorKind::NotFound;
    // `read_dir` would follow a link at `dir`: only a real folder is walked.
    match std::fs::symlink_metadata(dir) {
        Ok(meta) if meta.is_dir() => {}
        Err(error) if absent(&error) => return (0, false),
        // A link, another kind of file, or an error: the size is not known.
        _ => return (0, true),
    }
    let top = match std::fs::read_dir(dir) {
        Ok(top) => top,
        Err(error) => return (0, !absent(&error)),
    };
    let mut total = 0u64;
    let mut approximate = false;
    let mut open = vec![top];
    while let Some(level) = open.last_mut() {
        let Some(next) = level.next() else {
            open.pop();
            continue;
        };
        // A folder that fails part-way ends there (`ReadDir` stops after an error).
        let Ok(entry) = next else {
            approximate = true;
            continue;
        };
        let Some(left) = walk.entries_left.checked_sub(1) else {
            approximate = true;
            break;
        };
        walk.entries_left = left;
        // `DirEntry::metadata` does not follow links.
        let meta = match entry.metadata() {
            Ok(meta) => meta,
            Err(error) => {
                approximate |= !absent(&error);
                continue;
            }
        };
        if meta.is_dir() {
            // The folder is `open.len()` levels below `dir`.
            if open.len() > walk.depth {
                approximate = true;
            } else {
                match std::fs::read_dir(entry.path()) {
                    Ok(sub) => open.push(sub),
                    Err(error) => approximate |= !absent(&error),
                }
            }
        } else if meta.is_file() {
            total = total.saturating_add(meta.len());
        } else if meta.file_type().is_symlink() {
            // Not followed, and not made by Paperline: whatever it stands for is not counted.
            approximate = true;
        }
    }
    (total, approximate)
}

/// `path` when it exists, else its nearest existing ancestor: the place a folder created at
/// `path` takes its space from.
fn nearest_existing(path: &Path) -> &Path {
    path.ancestors()
        .find(|ancestor| std::fs::metadata(ancestor).is_ok())
        .unwrap_or(Path::new("."))
}

/// Bytes an unprivileged user may still write at `path` (`statvfs`: `f_bavail × f_frsize`).
// The field types differ between targets (u32 or u64), hence the casts and the allow.
#[allow(clippy::unnecessary_cast)]
fn free_bytes(path: &Path) -> Result<u64, DeviceError> {
    use std::os::unix::ffi::OsStrExt as _;
    let c_path = std::ffi::CString::new(path.as_os_str().as_bytes())
        .map_err(|_| DeviceError::invalid("the destination path contains a NUL byte"))?;
    let mut stats = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: `c_path` is a valid NUL-terminated string and `stats` points to writable memory of
    // the right size; statvfs fills the whole struct on success and nothing on failure.
    let rc = unsafe { libc::statvfs(c_path.as_ptr(), stats.as_mut_ptr()) };
    if rc != 0 {
        return Err(DeviceError::Io(std::io::Error::last_os_error()));
    }
    // SAFETY: statvfs returned 0, so it initialised the struct.
    let stats = unsafe { stats.assume_init() };
    Ok((stats.f_bavail as u64).saturating_mul(stats.f_frsize as u64))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn receipt(bytes: u64, verified: bool) -> String {
        manifest::receipt_text(&ReceiptFile {
            format: 1,
            model: "rm2".to_owned(),
            software: String::new(),
            taken: String::new(),
            roots: Vec::new(),
            files: 1,
            links: 0,
            bytes,
            verified,
            recopied: 0,
            mismatches: Vec::new(),
        })
        .unwrap()
    }

    #[test]
    fn free_space_is_reported_for_a_real_folder() {
        let dir = tempfile::tempdir().unwrap();
        assert!(free_bytes(dir.path()).unwrap() > 0);
        assert!(free_bytes(&dir.path().join("missing")).is_err());
    }

    /// A destination that does not exist yet is measured at its nearest existing ancestor, so
    /// the space check runs before anything is created.
    #[test]
    fn free_space_is_measured_where_a_missing_folder_would_go() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(nearest_existing(dir.path()), dir.path());
        assert_eq!(nearest_existing(&dir.path().join("a/b/c")), dir.path());
        assert_eq!(
            nearest_existing(Path::new("no-such-folder-d4/x")),
            Path::new(".")
        );
    }

    #[test]
    fn list_backups_reads_only_backup_folders() {
        let dest = tempfile::tempdir().unwrap();
        let root = dest.path();
        let verified = root.join("rm2-20231114-221320");
        std::fs::create_dir_all(verified.join(FILES)).unwrap();
        std::fs::write(verified.join(RECEIPT), receipt(42, true)).unwrap();
        let interrupted = root.join("paper-pro-20231114-221321");
        std::fs::create_dir_all(interrupted.join("files/home/root")).unwrap();
        std::fs::write(interrupted.join("files/home/root/a"), [0u8; 10]).unwrap();
        std::fs::write(interrupted.join(INCOMPLETE), INCOMPLETE_TEXT).unwrap();
        let contradictory = root.join("rm1-20231114-221322");
        std::fs::create_dir_all(&contradictory).unwrap();
        std::fs::write(contradictory.join(RECEIPT), receipt(7, true)).unwrap();
        std::fs::write(contradictory.join(INCOMPLETE), INCOMPLETE_TEXT).unwrap();
        std::fs::create_dir(root.join("photos")).unwrap();
        std::fs::write(root.join("rm2-20231114-221323"), "a file, not a folder").unwrap();
        std::os::unix::fs::symlink(&verified, root.join("rm2-20231114-221324")).unwrap();

        let listed: Vec<(String, String, u64, bool)> = list_backups(root)
            .into_iter()
            .map(|s| (s.model, s.taken, s.bytes, s.verified))
            .collect();
        assert_eq!(
            listed,
            vec![
                (
                    "rm1".to_owned(),
                    "2023-11-14T22:13:22Z".to_owned(),
                    7,
                    false
                ),
                (
                    "paper-pro".to_owned(),
                    "2023-11-14T22:13:21Z".to_owned(),
                    10,
                    false
                ),
                (
                    "rm2".to_owned(),
                    "2023-11-14T22:13:20Z".to_owned(),
                    42,
                    true
                ),
            ]
        );
        assert!(list_backups(&root.join("missing")).is_empty());
    }

    /// Up to 99 backups can share one second (`-2` … `-99`): the highest copy number is the
    /// newest, also past `-9` (a plain name order would put `-10` below `-9`).
    #[test]
    fn backups_taken_in_the_same_second_are_listed_newest_first() {
        let dest = tempfile::tempdir().unwrap();
        let names = [
            "rm2-20231114-221320",
            "rm2-20231114-221320-2",
            "rm2-20231114-221320-9",
            "rm2-20231114-221320-10",
            "rm2-20231114-221319-99",
        ];
        for name in names {
            std::fs::create_dir(dest.path().join(name)).unwrap();
        }
        let listed: Vec<String> = list_backups(dest.path())
            .iter()
            .map(|s| s.path.file_name().unwrap().to_str().unwrap().to_owned())
            .collect();
        assert_eq!(
            listed,
            [
                "rm2-20231114-221320-10",
                "rm2-20231114-221320-9",
                "rm2-20231114-221320-2",
                "rm2-20231114-221320",
                "rm2-20231114-221319-99",
            ]
        );
    }

    /// The folder name of a backup started `secs` after 2023-11-14 22:13:20 UTC, copy `copy`.
    fn backup_name(secs: i64, copy: u32) -> String {
        let (stamp, _) = manifest::stamps(1_700_000_000 + secs).unwrap();
        match copy {
            1 => format!("rm2-{stamp}"),
            n => format!("rm2-{stamp}-{n}"),
        }
    }

    fn listed_names(root: &Path) -> Vec<String> {
        list_backups(root)
            .iter()
            .map(|s| s.path.file_name().unwrap().to_str().unwrap().to_owned())
            .collect()
    }

    /// At most `LIST_MAX` folders are listed, and they are the newest: exactly `LIST_MAX` all
    /// list (the bound drops nothing it does not have to), one older more is not listed, and one
    /// newer more pushes the oldest listed one out. Other entries never take a place.
    #[test]
    fn the_listing_keeps_only_the_newest_list_max_folders() {
        let dest = tempfile::tempdir().unwrap();
        let root = dest.path();
        for secs in 0..LIST_MAX as i64 {
            std::fs::create_dir(root.join(backup_name(secs, 1))).unwrap();
        }
        for n in 0..8 {
            std::fs::create_dir(root.join(format!("photos-{n}"))).unwrap();
            std::fs::write(root.join(backup_name(1_000 + n, 1)), "a file, not a folder").unwrap();
        }
        let newest_first = |from: i64, to: i64| -> Vec<String> {
            (from..to).rev().map(|secs| backup_name(secs, 1)).collect()
        };
        assert_eq!(listed_names(root), newest_first(0, LIST_MAX as i64));

        std::fs::create_dir(root.join(backup_name(-1, 1))).unwrap();
        assert_eq!(listed_names(root), newest_first(0, LIST_MAX as i64));

        std::fs::create_dir(root.join(backup_name(LIST_MAX as i64, 1))).unwrap();
        assert_eq!(listed_names(root), newest_first(1, LIST_MAX as i64 + 1));
    }

    /// G39: the listing says when it was cut at `LIST_MAX`, so a total of the sizes it lists can
    /// say "at least". Exactly `LIST_MAX` backup folders are not cut, whatever else the folder
    /// holds; one more, older or newer, is.
    #[test]
    fn a_listing_cut_at_list_max_says_so() {
        let dest = tempfile::tempdir().unwrap();
        let root = dest.path();
        for secs in 0..LIST_MAX as i64 {
            std::fs::create_dir(root.join(backup_name(secs, 1))).unwrap();
        }
        for n in 0..8 {
            std::fs::create_dir(root.join(format!("photos-{n}"))).unwrap();
            std::fs::write(root.join(backup_name(1_000 + n, 1)), "a file, not a folder").unwrap();
        }
        let all = list_backup_folder(root);
        assert_eq!(
            (all.backups.len(), all.cut, all.unreadable),
            (LIST_MAX, false, false)
        );

        std::fs::create_dir(root.join(backup_name(-1, 1))).unwrap();
        let older = list_backup_folder(root);
        assert_eq!((older.backups.len(), older.cut), (LIST_MAX, true));
        assert_eq!(
            older.backups, all.backups,
            "the older one is the one left out"
        );

        let other = tempfile::tempdir().unwrap();
        for secs in 0..=LIST_MAX as i64 {
            std::fs::create_dir(other.path().join(backup_name(secs, 1))).unwrap();
        }
        let newer = list_backup_folder(other.path());
        assert_eq!((newer.backups.len(), newer.cut), (LIST_MAX, true));
    }

    /// G39: a backup folder that does not exist holds no backups and says it is missing, also when
    /// a folder above it is gone (an unplugged drive takes its mount point with it); the caller
    /// decides whether that is "No backups yet." or an error (fix round 1). One that cannot be
    /// read says so, with nothing listed (Settings shows an error, not "No backups yet.").
    #[test]
    fn a_folder_that_cannot_be_read_is_unreadable_and_a_missing_one_says_so() {
        let dest = tempfile::tempdir().unwrap();
        let root = dest.path();
        let missing = list_backup_folder(&root.join("missing"));
        assert_eq!(
            missing,
            BackupListing {
                missing: true,
                ..BackupListing::default()
            }
        );
        let unplugged = list_backup_folder(&root.join("unplugged-drive").join("backups"));
        assert!(unplugged.missing && !unplugged.unreadable && unplugged.backups.is_empty());

        // A file where the folder should be (ENOTDIR also as root, so CI checks it too).
        let file = root.join("not-a-folder");
        std::fs::write(&file, "a file").unwrap();
        let listing = list_backup_folder(&file);
        assert!(listing.unreadable && !listing.missing);
        assert!(!listing.cut && listing.backups.is_empty());

        // A folder this user may not read (root may, and then there is nothing to check).
        use std::os::unix::fs::PermissionsExt as _;
        let closed = root.join("closed");
        std::fs::create_dir_all(closed.join(backup_name(0, 1))).unwrap();
        std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o000)).unwrap();
        let refused = std::fs::read_dir(&closed).is_err();
        let listing = list_backup_folder(&closed);
        std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o700)).unwrap();
        if refused {
            assert!(listing.unreadable && listing.backups.is_empty());
        }
        let open = list_backup_folder(&closed);
        assert!(!open.unreadable && !open.missing && open.backups.len() == 1);
    }

    /// When the bound cuts through the copies of one second, the highest copy numbers stay, also
    /// past `-9` (a plain name order would keep `-9` over `-10`).
    #[test]
    fn the_bound_keeps_the_highest_copy_numbers_of_the_second_it_cuts() {
        let dest = tempfile::tempdir().unwrap();
        let root = dest.path();
        let newer = LIST_MAX as i64 - 2;
        for secs in 1..=newer {
            std::fs::create_dir(root.join(backup_name(secs, 1))).unwrap();
        }
        for copy in 1..=10 {
            std::fs::create_dir(root.join(backup_name(0, copy))).unwrap();
        }
        std::fs::create_dir(root.join(backup_name(-1, 1))).unwrap();
        let listed = listed_names(root);
        assert_eq!(listed.len(), LIST_MAX);
        assert_eq!(listed.first(), Some(&backup_name(newer, 1)));
        assert_eq!(
            listed.get(LIST_MAX - 2..),
            Some([backup_name(0, 10), backup_name(0, 9)].as_slice())
        );
    }

    /// A receipt of exactly `RECEIPT_CAP` bytes is read; one byte more and it is unreadable, so
    /// the folder lists unverified with the size of its files (exact: the walk is far from its
    /// caps).
    #[test]
    fn a_receipt_up_to_the_cap_is_read_and_a_larger_one_is_not() {
        let dest = tempfile::tempdir().unwrap();
        let root = dest.path();
        let padded = |len: u64| {
            let mut text = receipt(42, true);
            let pad = usize::try_from(len).unwrap() - text.len() - 2;
            text.push('#');
            text.push_str(&"x".repeat(pad));
            text.push('\n');
            assert_eq!(text.len() as u64, len);
            text
        };
        for (secs, len) in [(0, RECEIPT_CAP), (1, RECEIPT_CAP + 1)] {
            let folder = root.join(backup_name(secs, 1));
            std::fs::create_dir_all(folder.join("files/home/root")).unwrap();
            std::fs::write(folder.join("files/home/root/a"), [0u8; 10]).unwrap();
            std::fs::write(folder.join(RECEIPT), padded(len)).unwrap();
        }
        let listed: Vec<(u64, bool, bool)> = list_backups(root)
            .into_iter()
            .map(|s| (s.bytes, s.bytes_approximate, s.verified))
            .collect();
        assert_eq!(listed, [(10, false, false), (42, false, true)]);
    }

    /// Only a regular file is read as a receipt: a link to a valid receipt is not followed, and a
    /// FIFO is neither waited on nor read. The same receipt as a regular file lists as verified.
    #[test]
    fn a_receipt_that_is_not_a_regular_file_is_not_read() {
        use std::os::unix::ffi::OsStringExt as _;
        let dest = tempfile::tempdir().unwrap();
        let root = dest.path().join("backups");
        let elsewhere = dest.path().join("receipt.toml");
        std::fs::write(&elsewhere, receipt(42, true)).unwrap();
        let regular = root.join(backup_name(2, 1));
        let link = root.join(backup_name(1, 1));
        let fifo = root.join(backup_name(0, 1));
        for folder in [&regular, &link, &fifo] {
            std::fs::create_dir_all(folder.join(FILES)).unwrap();
            std::fs::write(folder.join("files/a"), [0u8; 10]).unwrap();
        }
        std::fs::copy(&elsewhere, regular.join(RECEIPT)).unwrap();
        std::os::unix::fs::symlink(&elsewhere, link.join(RECEIPT)).unwrap();
        let c_fifo =
            std::ffi::CString::new(fifo.join(RECEIPT).into_os_string().into_vec()).unwrap();
        // SAFETY: `c_fifo` is a valid NUL-terminated path.
        assert_eq!(unsafe { libc::mkfifo(c_fifo.as_ptr(), 0o600) }, 0);

        // A listing that waited on the FIFO would never return: wait for it with a deadline.
        let (done, listed) = std::sync::mpsc::channel();
        std::thread::spawn(move || done.send(list_backups(&root)));
        let listed: Vec<(u64, bool)> = listed
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("the listing waited on a FIFO receipt")
            .into_iter()
            .map(|s| (s.bytes, s.verified))
            .collect();
        assert_eq!(listed, [(42, true), (10, false), (10, false)]);
    }

    fn walk(entries_left: usize, depth: usize) -> Walk {
        Walk {
            entries_left,
            depth,
        }
    }

    /// A walk examines entries only while the budget lasts: exactly the budget is an exact size
    /// (and spends it all), one entry more makes it a lower bound.
    #[test]
    fn the_size_walk_stops_when_its_budget_is_spent() {
        let dir = tempfile::tempdir().unwrap();
        let files = dir.path();
        std::fs::write(files.join("a"), [0u8; 3]).unwrap();
        std::fs::create_dir(files.join("sub")).unwrap();
        std::fs::write(files.join("sub/b"), [0u8; 5]).unwrap();
        std::fs::write(files.join("sub/c"), [0u8; 7]).unwrap();
        let mut budget = walk(4, 8);
        assert_eq!(disk_bytes(files, &mut budget), (15, false));
        assert_eq!(budget.entries_left, 0);
        std::fs::write(files.join("d"), [0u8; 11]).unwrap();
        let (bytes, approximate) = disk_bytes(files, &mut walk(4, 8));
        assert!(approximate);
        assert!(bytes < 26, "{bytes}");
        assert_eq!(disk_bytes(files, &mut walk(5, 8)), (26, false));
    }

    /// The size walk opens no folder deeper than `walk.depth` below the walked one: a file at
    /// that depth counts, a folder below it makes the size a lower bound.
    #[test]
    fn the_size_walk_stops_at_its_depth_cap() {
        let dir = tempfile::tempdir().unwrap();
        let files = dir.path();
        std::fs::create_dir_all(files.join("x/y")).unwrap();
        std::fs::write(files.join("x/y/f"), [0u8; 3]).unwrap();
        assert_eq!(disk_bytes(files, &mut walk(100, 2)), (3, false));
        std::fs::create_dir(files.join("x/y/z")).unwrap();
        std::fs::write(files.join("x/y/z/g"), [0u8; 5]).unwrap();
        assert_eq!(disk_bytes(files, &mut walk(100, 2)), (3, true));
        assert_eq!(disk_bytes(files, &mut walk(100, 3)), (8, false));
    }

    /// One budget serves the whole listing, newest backup first: when the newer backup spends
    /// it, the older one is a lower bound (here nothing of it is counted). With room for both,
    /// both are exact.
    #[test]
    fn one_walk_budget_is_shared_by_the_whole_listing() {
        let dest = tempfile::tempdir().unwrap();
        let root = dest.path();
        for (secs, size) in [(1, 3), (0, 5)] {
            let files = root.join(backup_name(secs, 1)).join(FILES);
            std::fs::create_dir_all(&files).unwrap();
            for name in ["a", "b"] {
                std::fs::write(files.join(name), vec![0u8; size]).unwrap();
            }
        }
        let sizes = |budget: usize| -> Vec<(u64, bool)> {
            list_with(root, walk(budget, 8))
                .backups
                .into_iter()
                .map(|s| (s.bytes, s.bytes_approximate))
                .collect()
        };
        assert_eq!(sizes(2), [(6, false), (0, true)]);
        assert_eq!(sizes(3).first(), Some(&(6, false)));
        assert!(sizes(3).get(1).is_some_and(|older| older.1 && older.0 < 10));
        assert_eq!(sizes(4), [(6, false), (10, false)]);
    }

    /// Makes `levels` nested folders, each named `name`, under `top` through descriptors
    /// (`mkdirat`), so the chain's path may pass PATH_MAX (4,096 bytes), which a path-based call
    /// refuses; writes a 5-byte file `f` in the deepest one.
    fn chain_by_descriptor(top: &Path, name: &str, levels: usize) {
        use std::io::Write as _;
        use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd};
        let name = std::ffi::CString::new(name).unwrap();
        let mut dir = OwnedFd::from(std::fs::File::open(top).unwrap());
        for _ in 0..levels {
            // SAFETY: `dir` is an open folder and `name` a NUL-terminated name.
            let made = unsafe { libc::mkdirat(dir.as_raw_fd(), name.as_ptr(), 0o700) };
            assert_eq!(made, 0);
            let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC;
            // SAFETY: as above.
            let fd = unsafe { libc::openat(dir.as_raw_fd(), name.as_ptr(), flags) };
            assert!(fd >= 0);
            // SAFETY: `fd` is a descriptor just opened, owned by nothing else.
            dir = unsafe { OwnedFd::from_raw_fd(fd) };
        }
        let flags = libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_CLOEXEC;
        // SAFETY: as above; `c"f"` is a NUL-terminated name.
        let fd = unsafe { libc::openat(dir.as_raw_fd(), c"f".as_ptr(), flags, 0o600) };
        assert!(fd >= 0);
        // SAFETY: `fd` is a descriptor just opened, owned by nothing else.
        let mut file = std::fs::File::from(unsafe { OwnedFd::from_raw_fd(fd) });
        file.write_all(&[0u8; 5]).unwrap();
    }

    /// A folder the walk cannot open makes the size a lower bound. Here its path is longer than
    /// PATH_MAX (a refusal even root gets, unlike a mode-0 folder); the same tree with short
    /// names is counted in full.
    #[test]
    fn a_folder_the_walk_cannot_read_makes_the_size_approximate() {
        let dir = tempfile::tempdir().unwrap();
        let files = dir.path();
        std::fs::write(files.join("top"), [0u8; 3]).unwrap();
        // 24 levels of 200-byte names: over 4,800 bytes, far below the depth cap.
        std::fs::create_dir(files.join("long")).unwrap();
        chain_by_descriptor(&files.join("long"), &"n".repeat(200), 24);
        assert_eq!(disk_bytes(files, &mut walk(1 << 20, 64)), (3, true));

        let short = tempfile::tempdir().unwrap();
        std::fs::write(short.path().join("top"), [0u8; 3]).unwrap();
        chain_by_descriptor(short.path(), "n", 24);
        assert_eq!(disk_bytes(short.path(), &mut walk(1 << 20, 64)), (8, false));
    }

    /// A backup that never made its `files/` folder holds nothing: an exact 0. A `files` the
    /// walk cannot read as a folder (here a plain file) is an unknown size: 0, approximate.
    #[test]
    fn only_a_missing_files_folder_is_an_exact_zero() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing");
        assert_eq!(disk_bytes(&missing, &mut walk(100, 8)), (0, false));
        let plain = dir.path().join("plain");
        std::fs::write(&plain, [0u8; 7]).unwrap();
        assert_eq!(disk_bytes(&plain, &mut walk(100, 8)), (0, true));
        let empty = dir.path().join("empty");
        std::fs::create_dir(&empty).unwrap();
        assert_eq!(disk_bytes(&empty, &mut walk(0, 8)), (0, false));
    }

    /// The walk follows no link: a backup whose `files` is a link to a tree outside it lists
    /// `(0, approximate)`, never that tree's size as exact; a link met inside `files/` is not
    /// followed either and also makes the size a lower bound (Paperline records tablet links in
    /// `manifest.tsv` and never makes one under `files/`). A plain `files/` folder stays exact.
    #[test]
    fn the_size_walk_follows_no_link() {
        let dest = tempfile::tempdir().unwrap();
        let outside = dest.path().join("outside");
        std::fs::create_dir_all(outside.join("deep")).unwrap();
        for name in ["a", "b", "deep/c"] {
            std::fs::write(outside.join(name), vec![0u8; 1_000]).unwrap();
        }
        let root = dest.path().join("backups");
        let linked = root.join(backup_name(2, 1));
        std::fs::create_dir_all(&linked).unwrap();
        std::os::unix::fs::symlink(&outside, linked.join(FILES)).unwrap();
        let inner = root.join(backup_name(1, 1)).join(FILES);
        std::fs::create_dir_all(&inner).unwrap();
        std::fs::write(inner.join("real"), [0u8; 5]).unwrap();
        std::os::unix::fs::symlink(&outside, inner.join("link")).unwrap();
        let plain = root.join(backup_name(0, 1)).join(FILES);
        std::fs::create_dir_all(&plain).unwrap();
        std::fs::write(plain.join("real"), [0u8; 10]).unwrap();

        let listed: Vec<(u64, bool)> = list_backups(&root)
            .into_iter()
            .map(|s| (s.bytes, s.bytes_approximate))
            .collect();
        assert_eq!(listed, [(0, true), (5, true), (10, false)]);
        // The outside tree itself, walked directly, is counted in full: the link is the cause.
        assert_eq!(disk_bytes(&outside, &mut walk(100, 8)), (3_000, false));
    }

    /// A receipt is read through a descriptor without `O_NONBLOCK` (a filesystem that honours it
    /// could answer a read with EAGAIN): the flag only keeps the open from waiting on a FIFO.
    /// The size check still applies.
    #[test]
    fn a_receipt_is_read_without_o_nonblock() {
        use std::os::fd::AsRawFd as _;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(RECEIPT);
        std::fs::write(&path, receipt(42, true)).unwrap();
        let (file, len) = open_regular(&path, RECEIPT_CAP).unwrap();
        assert_eq!(len, receipt(42, true).len() as u64);
        // SAFETY: `file` owns an open descriptor; F_GETFL only reads its status flags.
        let flags = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETFL) };
        assert!(flags >= 0);
        assert_eq!(flags & libc::O_NONBLOCK, 0, "flags {flags:#o}");
        assert!(open_regular(&path, len - 1).is_none());
    }

    /// The listing sizes a backup without a receipt with `WALK`: a file `WALK.depth` folders
    /// below `files/` counts, one folder deeper it does not and the size is marked approximate.
    #[test]
    fn a_backup_without_a_receipt_is_sized_with_the_walk_caps() {
        let dest = tempfile::tempdir().unwrap();
        let root = dest.path();
        for (secs, depth) in [(1, WALK.depth), (0, WALK.depth + 1)] {
            let mut deepest = root.join(backup_name(secs, 1)).join(FILES);
            for _ in 0..depth {
                deepest.push("d");
            }
            std::fs::create_dir_all(&deepest).unwrap();
            std::fs::write(deepest.join("f"), [0u8; 5]).unwrap();
        }
        let listed: Vec<(u64, bool, bool)> = list_backups(root)
            .into_iter()
            .map(|s| (s.bytes, s.bytes_approximate, s.verified))
            .collect();
        assert_eq!(listed, [(5, false, false), (0, true, false)]);
    }

    /// The size pass's helper: never more than the limit at once, the limit reached when there
    /// is enough work (the requests really overlap), and the results in item order.
    #[tokio::test]
    async fn at_most_the_limit_runs_at_once_and_results_keep_their_order() {
        use futures_util::StreamExt as _;
        use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
        let items: Vec<u32> = (0..200).collect();
        let running = AtomicUsize::new(0);
        let peak = AtomicUsize::new(0);
        let results: Vec<u32> = in_flight(items.iter().copied(), LSTAT_IN_FLIGHT, |item| {
            let (running, peak) = (&running, &peak);
            async move {
                let now = running.fetch_add(1, SeqCst) + 1;
                peak.fetch_max(now, SeqCst);
                tokio::task::yield_now().await;
                tokio::task::yield_now().await;
                running.fetch_sub(1, SeqCst);
                item * 2
            }
        })
        .collect()
        .await;
        assert_eq!(
            results,
            items.iter().map(|item| item * 2).collect::<Vec<_>>()
        );
        assert_eq!(peak.load(SeqCst), LSTAT_IN_FLIGHT);
    }

    #[tokio::test]
    async fn backup_folders_take_the_next_free_number_up_to_99() {
        use std::os::unix::fs::PermissionsExt as _;
        let dest = tempfile::tempdir().unwrap();
        let (slug, stamp) = ("rm2", "20231114-221320");
        let first = create_backup_dir(dest.path(), slug, stamp).await.unwrap();
        assert_eq!(first, dest.path().join("rm2-20231114-221320"));
        assert_eq!(
            std::fs::metadata(&first).unwrap().permissions().mode() & 0o777,
            0o700
        );
        // A file where the next name would go is skipped, never reused or removed.
        std::fs::write(dest.path().join("rm2-20231114-221320-2"), b"in the way").unwrap();
        let third = create_backup_dir(dest.path(), slug, stamp).await.unwrap();
        assert_eq!(third, dest.path().join("rm2-20231114-221320-3"));
        for n in 4..=99 {
            std::fs::create_dir(dest.path().join(format!("rm2-20231114-221320-{n}"))).unwrap();
        }
        match create_backup_dir(dest.path(), slug, stamp).await {
            Err(DeviceError::Io(e)) => assert_eq!(e.kind(), std::io::ErrorKind::AlreadyExists),
            other => panic!("expected AlreadyExists, got {other:?}"),
        }
        assert!(dest.path().join("rm2-20231114-221320-2").is_file());
    }

    #[tokio::test]
    async fn name_clashes_are_conflicts_and_other_refusals_name_the_file() {
        let files = tempfile::tempdir().unwrap();
        drop(
            create_local(files.path(), "etc/hosts", false)
                .await
                .unwrap(),
        );
        for clash in ["etc/hosts", "etc/hosts/x", "etc/hosts/x/y"] {
            let error = create_local(files.path(), clash, false)
                .await
                .err()
                .unwrap();
            assert!(is_path_conflict(&error), "{clash}: {error}");
        }
        for clash in ["etc/hosts/x", "etc"] {
            let error = create_local(files.path(), clash, true).await.err().unwrap();
            assert!(is_path_conflict(&error), "again, {clash}: {error}");
        }
        // A 300-byte name passes every Linux filesystem's 255-byte limit.
        let long = format!("etc/{}", "n".repeat(300));
        let error = create_local(files.path(), &long, false)
            .await
            .err()
            .unwrap();
        assert!(!is_path_conflict(&error), "{error}");
        match not_created(&long, &error) {
            DeviceError::Io(named) => {
                assert_eq!(named.kind(), error.kind());
                assert!(
                    named.to_string().contains(&format!("\"{long}\"")),
                    "{named}"
                );
                assert!(named.to_string().ends_with(&error.to_string()), "{named}");
            }
            other => panic!("expected an I/O error, got {other:?}"),
        }
        assert!(
            !not_created(&long, &error).to_string().contains("etc/"),
            "Display names no path"
        );
        // Debug (what `?err` logs) keeps the reason but never the tablet name (spec §13.3).
        let debug = format!("{:?}", not_created(&long, &error));
        assert!(
            !debug.contains("etc/") && !debug.contains("nnnn"),
            "{debug}"
        );
        assert!(debug.contains("InvalidFilename"), "{debug}");
        assert!(debug.contains(&format!("{:?}", error.kind())), "{debug}");
    }

    /// A step of the retry passes' one figure starts at its floor, never passes its ceiling, and
    /// carries its pass; a step that only stands (the tablet checking) reports its floor.
    #[test]
    fn a_meter_step_stays_within_its_share_of_the_total() {
        let seen = std::sync::Mutex::new(Vec::new());
        let record = |p: BackupProgress| {
            seen.lock()
                .unwrap()
                .push((p.phase, p.done_bytes, p.total_bytes, p.pass))
        };
        let total = 30 * PROGRESS_STEP;
        let (floor, ceil) = (10 * PROGRESS_STEP, 20 * PROGRESS_STEP);
        let checking = Meter::span(&record, BackupPhase::Rechecking, 2, total, floor, floor);
        checking.file_done();
        let copying = Meter::span(&record, BackupPhase::Recopying, 2, total, floor, ceil);
        copying.add(PROGRESS_STEP);
        copying.count(50 * PROGRESS_STEP);
        copying.file_done();
        copying.finish();
        let (check, copy) = (BackupPhase::Rechecking, BackupPhase::Recopying);
        assert_eq!(
            *seen.lock().unwrap(),
            [
                (check, floor, total, 2),
                (check, floor, total, 2),
                (copy, floor, total, 2),
                (copy, floor + PROGRESS_STEP, total, 2),
                (copy, ceil, total, 2),
                (copy, ceil, total, 2),
            ]
        );
    }

    /// A file's share of the read-ahead budget is its size in KiB, rounded up, from 1 KiB to the
    /// whole budget.
    #[test]
    fn a_file_takes_its_size_of_the_read_ahead_budget() {
        assert_eq!(READ_AHEAD_KIB, 4096);
        for (size, kib) in [
            (0, 1),
            (1, 1),
            (1024, 1),
            (1025, 2),
            (300 * 1024, 300),
            (READ_AHEAD, READ_AHEAD_KIB),
            (READ_AHEAD + 1, READ_AHEAD_KIB),
            (u64::MAX, READ_AHEAD_KIB),
        ] {
            assert_eq!(read_ahead_kib(size), kib, "{size}");
        }
    }

    /// A meter reports its start, each step of `PROGRESS_STEP` bytes, each finished file and its
    /// end, and never a figure past its total.
    #[test]
    fn a_meter_reports_steps_files_and_its_end_within_its_total() {
        let seen = std::sync::Mutex::new(Vec::new());
        let record = |p: BackupProgress| {
            seen.lock()
                .unwrap()
                .push((p.phase, p.done_bytes, p.total_bytes))
        };
        let total = 3 * PROGRESS_STEP;
        let meter = Meter::start(&record, BackupPhase::Recopying, total);
        meter.add(PROGRESS_STEP - 1);
        meter.add(1);
        meter.add(10);
        meter.file_done();
        meter.count(5 * PROGRESS_STEP);
        meter.add(1);
        meter.file_done();
        meter.finish();
        let phase = BackupPhase::Recopying;
        assert_eq!(
            *seen.lock().unwrap(),
            [
                (phase, 0, total),
                (phase, PROGRESS_STEP, total),
                (phase, PROGRESS_STEP + 10, total),
                (phase, total, total),
                (phase, total, total),
                (phase, total, total),
            ]
        );
    }

    /// A retry pass writes a copy again in place: the new content only, still 0600; a copy that
    /// was never made is created 0600; a link at the copy's path is never followed, and a folder
    /// there is a name clash.
    #[tokio::test]
    async fn a_copy_is_written_again_in_place_and_privately() {
        use std::os::unix::fs::PermissionsExt as _;
        let files = tempfile::tempdir().unwrap();
        let mode = |rel: &str| {
            std::fs::metadata(files.path().join(rel))
                .unwrap()
                .permissions()
                .mode()
                & 0o777
        };
        let mut first = create_local(files.path(), "etc/hosts", false)
            .await
            .unwrap();
        first.write_all(b"a much longer first copy").await.unwrap();
        first.flush().await.unwrap();
        drop(first);
        let mut again = create_local(files.path(), "etc/hosts", true).await.unwrap();
        again.write_all(b"new").await.unwrap();
        again.flush().await.unwrap();
        drop(again);
        assert_eq!(
            std::fs::read(files.path().join("etc/hosts")).unwrap(),
            b"new"
        );
        assert_eq!(mode("etc/hosts"), 0o600);
        drop(create_local(files.path(), "etc/new", true).await.unwrap());
        assert_eq!(mode("etc/new"), 0o600);
        let outside = files.path().join("outside");
        std::fs::write(&outside, b"keep").unwrap();
        std::os::unix::fs::symlink(&outside, files.path().join("etc/link")).unwrap();
        assert!(create_local(files.path(), "etc/link", true).await.is_err());
        assert_eq!(std::fs::read(&outside).unwrap(), b"keep");
        std::fs::create_dir(files.path().join("etc/folder")).unwrap();
        let error = create_local(files.path(), "etc/folder", true)
            .await
            .err()
            .unwrap();
        assert!(is_path_conflict(&error), "{error}");
    }

    fn ignore(_: BackupProgress) {}
    const IGNORE: &(dyn Fn(BackupProgress) + Send + Sync) = &ignore;

    /// Compiles only if `backup`'s and `estimate`'s futures are `Send`: the bridge (E9) runs
    /// them on a multi-threaded runtime. If this stops compiling, report it to the controller;
    /// never delete it.
    fn backup_future<'a>(
        session: &'a SshSession,
        plan: &'a BackupPlan,
    ) -> impl std::future::Future<Output = Result<BackupReceipt, DeviceError>> + Send + 'a {
        backup(session, plan, IGNORE, CancellationToken::new())
    }

    fn estimate_future<'a>(
        session: &'a SshSession,
        set: &'a BackupSet,
    ) -> impl std::future::Future<Output = Result<u64, DeviceError>> + Send + 'a {
        estimate(session, set)
    }

    #[test]
    fn the_backup_futures_are_send() {
        // The checks are the signatures above; naming them here keeps them compiled.
        let _backup = backup_future;
        let _estimate = estimate_future;
    }
}
