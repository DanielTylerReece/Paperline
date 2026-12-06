// SPDX-License-Identifier: AGPL-3.0-or-later
//! Tablet backup (spec §11.4, DEV-03). The tablet hashes every file of the bundled set with a
//! fixed template; each file is then copied over SFTP read straight to disk, read back and
//! hashed locally. A backup is verified only when every hash matches. A lost connection or a
//! cancel leaves the folder marked incomplete. Nothing here writes to the tablet, and nothing
//! here ever deletes a backup.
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

use std::path::{Path, PathBuf};

use tokio::io::AsyncWriteExt;
use tokio_util::sync::CancellationToken;

pub use set::BackupSet;

use crate::error::DeviceError;
use crate::ssh::templates::{BUNDLED_ROOTS, Template};
use crate::ssh::{SshSession, TabletInfo};
use manifest::{FileEntry, ReceiptFile};

/// One buffer moves every byte: network to disk, then disk to the hasher.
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
/// Names inside a backup folder.
const INCOMPLETE: &str = "INCOMPLETE";
const RECEIPT: &str = "receipt.toml";
const MANIFEST_TABLET: &str = "manifest-tablet.txt";
const MANIFEST_TSV: &str = "manifest.tsv";
const FILES: &str = "files";
const INCOMPLETE_TEXT: &str =
    "This backup did not finish and is not verified. Paperline never deletes it.\n";

/// Where a backup goes and what it copies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupPlan {
    /// The folder that holds every backup (setting `tablet.backup_dir`).
    pub dest_root: PathBuf,
    /// What to copy; only `BackupSet::bundled()` is accepted.
    pub set: BackupSet,
}

/// The three phases of a backup, in order. Hashing reaches half the estimate when the tablet has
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
}

/// One progress report; `done_bytes ≤ total_bytes` always.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackupProgress {
    /// The current phase.
    pub phase: BackupPhase,
    /// Bytes done in this phase.
    pub done_bytes: u64,
    /// Bytes this phase covers (the tablet's size report while hashing and copying).
    pub total_bytes: u64,
}

/// What a finished backup found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupReceipt {
    /// The backup folder.
    pub path: PathBuf,
    /// True only when every file's local SHA-256 equals the tablet's and nothing was refused.
    pub verified: bool,
    /// Regular files copied.
    pub files: u64,
    /// Bytes copied.
    pub bytes: u64,
    /// Paths that changed or could not be copied, and labels of refused or failed tablet output.
    pub mismatches: Vec<String>,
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

/// Every backup folder under `dest_root`, newest first. Other files and folders are ignored.
pub fn list_backups(dest_root: &Path) -> Vec<BackupSummary> {
    let Ok(entries) = std::fs::read_dir(dest_root) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        // `file_type` does not follow links: a link to a folder is not a backup.
        if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let Some((model, taken)) = entry
            .file_name()
            .to_str()
            .and_then(manifest::parse_dir_name)
        else {
            continue;
        };
        let path = entry.path();
        let incomplete = std::fs::symlink_metadata(path.join(INCOMPLETE)).is_ok();
        let receipt = std::fs::read_to_string(path.join(RECEIPT))
            .ok()
            .and_then(|text| manifest::parse_receipt(&text));
        let (bytes, verified) = match receipt {
            Some(receipt) => (receipt.bytes, receipt.verified && !incomplete),
            None => (disk_bytes(&path.join(FILES)), false),
        };
        let copy = path
            .file_name()
            .and_then(|name| name.to_str())
            .map_or(1, manifest::copy_number);
        out.push((
            copy,
            BackupSummary {
                path,
                model,
                taken,
                bytes,
                verified,
            },
        ));
    }
    // Newest first: by start time, then by copy number (`-10` is newer than `-9`), then by name.
    out.sort_by(|(a_copy, a), (b_copy, b)| {
        (&b.taken, b_copy, &b.path).cmp(&(&a.taken, a_copy, &a.path))
    });
    out.into_iter().map(|(_, summary)| summary).collect()
}

/// One running backup: the session, the folder and the caller's progress and cancel hooks.
struct Job<'a> {
    session: &'a SshSession,
    dir: &'a Path,
    progress: &'a (dyn Fn(BackupProgress) + Send + Sync),
    cancel: &'a CancellationToken,
    estimate: u64,
}

impl Job<'_> {
    async fn run(&self, info: &TabletInfo, taken: &str) -> Result<BackupReceipt, DeviceError> {
        let mut mismatches = Vec::new();
        let (mut entries, links) = self.hash_on_tablet(&mut mismatches).await?;
        // The second space check, before anything is copied: the sizes of the listed files.
        let listed = self.listed_bytes(&entries).await?;
        let dir = self.dir.to_path_buf();
        let have = blocking(move || free_bytes(&dir)).await?;
        manifest::check_space(listed, have)?;
        let files_dir = self.dir.join(FILES);
        make_private_dir(&files_dir, false).await?;
        let mut buf = vec![0u8; BUF];
        self.copy_files(&files_dir, &mut entries, &mut buf, &mut mismatches)
            .await?;
        let bytes = self
            .verify(&files_dir, &mut entries, buf, &mut mismatches)
            .await?;
        let links = self
            .write_manifest(&entries, &links, &mut mismatches)
            .await?;
        let files = entries.iter().filter(|entry| entry.copied).count() as u64;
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

    /// Phase Copying: every listed file over SFTP read, straight to `files/<path>` (0600).
    async fn copy_files(
        &self,
        files_dir: &Path,
        entries: &mut [FileEntry],
        buf: &mut [u8],
        mismatches: &mut Vec<String>,
    ) -> Result<(), DeviceError> {
        let sftp = guard(self.cancel, self.session.sftp()).await?;
        let mut done = 0u64;
        let mut reported = 0u64;
        self.report(BackupPhase::Copying, 0, self.estimate);
        for entry in entries.iter_mut() {
            let remote = format!("/{}", entry.path);
            let Some(stat) = guard(self.cancel, sftp.lstat(&remote)).await? else {
                mismatches.push(entry.path.clone());
                continue;
            };
            if !stat.regular {
                mismatches.push(entry.path.clone());
                continue;
            }
            let Some(mut source) = guard(self.cancel, sftp.open(&remote)).await? else {
                mismatches.push(entry.path.clone());
                continue;
            };
            let mut target = match create_local(files_dir, &entry.path).await {
                Ok(file) => file,
                Err(error) if is_path_conflict(&error) => {
                    mismatches.push(entry.path.clone());
                    continue;
                }
                Err(error) => return Err(not_created(&entry.path, &error)),
            };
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
                done += read as u64;
                if done - reported >= PROGRESS_STEP {
                    self.report(BackupPhase::Copying, done, self.estimate);
                    reported = done;
                }
                if written > stat.size {
                    // The file grew after `lstat`: what is on disk is not the hashed file.
                    grew = true;
                    break;
                }
            }
            target.flush().await?;
            target.sync_data().await?;
            entry.mode = stat.mode;
            entry.size = written;
            if grew {
                mismatches.push(entry.path.clone());
            } else {
                entry.copied = true;
            }
            self.report(BackupPhase::Copying, done, self.estimate);
            reported = done;
        }
        Ok(())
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

    /// Phase Verifying: every copy is read back from disk and hashed on one blocking-pool job
    /// (`hash_copies`), which sends each file's result back so progress is reported per file; a
    /// hash that differs from the tablet's is a mismatch. Returns the bytes copied.
    async fn verify(
        &self,
        files_dir: &Path,
        entries: &mut [FileEntry],
        buf: Vec<u8>,
        mismatches: &mut Vec<String>,
    ) -> Result<u64, DeviceError> {
        let total: u64 = entries
            .iter()
            .filter(|entry| entry.copied)
            .map(|entry| entry.size)
            .sum();
        let mut done = 0u64;
        self.report(BackupPhase::Verifying, 0, total);
        let copied: Vec<usize> = entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.copied)
            .map(|(index, _)| index)
            .collect();
        let paths: Vec<PathBuf> = copied
            .iter()
            .filter_map(|index| entries.get(*index))
            .map(|entry| files_dir.join(&entry.path))
            .collect();
        let (sender, mut results) = tokio::sync::mpsc::unbounded_channel();
        let stop = self.cancel.clone();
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
                mismatches.push(entry.path.clone());
            }
            entry.local = Some(local);
            done += entry.size;
            self.report(BackupPhase::Verifying, done, total);
        }
        job.await
            .map_err(|_| DeviceError::invalid("the hashing task stopped"))?;
        Ok(total)
    }

    fn report(&self, phase: BackupPhase, done: u64, total: u64) {
        (self.progress)(BackupProgress {
            phase,
            done_bytes: done.min(total),
            total_bytes: total,
        });
    }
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

/// `files/<rel>`: parent folders 0700, the file 0600. `rel` was accepted by `checked_path`.
async fn create_local(files_dir: &Path, rel: &str) -> std::io::Result<tokio::fs::File> {
    let path = files_dir.join(rel);
    if let Some(parent) = path.parent() {
        make_private_dir(parent, true).await?;
    }
    create_private(&path).await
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

/// Phase Verifying's one blocking-pool job: hashes every copied file in order with one reused
/// buffer and sends each result back. It runs exactly once per backup, which lets the
/// `backup_backup` bench case count it (`worker: "*::backup::hash_copies"`; bench-gate checks
/// "exactly once" with `cargo xtask worker-calls`); `#[inline(never)]` keeps its symbol. It stops
/// at a cancel or when the receiving side has gone (an error ended the verify phase).
#[inline(never)]
fn hash_copies(
    paths: Vec<PathBuf>,
    mut buf: Vec<u8>,
    cancel: &CancellationToken,
    results: &tokio::sync::mpsc::UnboundedSender<std::io::Result<[u8; 32]>>,
) {
    for path in paths {
        if cancel.is_cancelled() || results.send(hash_file(&path, &mut buf)).is_err() {
            return;
        }
    }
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

/// Bytes of the regular files under `dir`, links not followed (a backup without a receipt).
fn disk_bytes(dir: &Path) -> u64 {
    let mut total = 0u64;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(next) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&next) else {
            continue;
        };
        for entry in entries.flatten() {
            // `DirEntry::metadata` does not follow links.
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.is_dir() {
                stack.push(entry.path());
            } else if meta.is_file() {
                total = total.saturating_add(meta.len());
            }
        }
    }
    total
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
        drop(create_local(files.path(), "etc/hosts").await.unwrap());
        for clash in ["etc/hosts", "etc/hosts/x", "etc/hosts/x/y"] {
            let error = create_local(files.path(), clash).await.err().unwrap();
            assert!(is_path_conflict(&error), "{clash}: {error}");
        }
        // A 300-byte name passes every Linux filesystem's 255-byte limit.
        let long = format!("etc/{}", "n".repeat(300));
        let error = create_local(files.path(), &long).await.err().unwrap();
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
