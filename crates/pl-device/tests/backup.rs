// SPDX-License-Identifier: AGPL-3.0-or-later
//! Tablet backup against the in-process fixture: a verified backup, files that change during the
//! copy (once, all the time, gone between passes, too many) and the retry passes, lost
//! connections and cancels in every phase, a hostile manifest, a tablet that cannot hash or list
//! every file, backslash names in both sha256sum flavours, local name conflicts and refusals, the
//! two space checks, a foreign backup set, retention and log content. Every test ends by checking
//! that the fixture saw no write attempt.

mod support;

use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use pl_device::backup::{
    BackupPhase, BackupPlan, BackupProgress, BackupSet, FileKind, RETRY_FILES, RETRY_PASSES,
    backup, estimate, list_backups,
};
use pl_device::error::DeviceError;
use pl_device::ssh::SshSession;
use pl_testkit::ssh::{Churn, MANIFEST_TAIL, SshFixture, tablet_tree};
use sha2::Digest as _;
use support::{LogBuf, PASSWORD, cfg, secret};
use tokio_util::sync::CancellationToken;

const DOCS: u32 = 2;
/// Regular files `tablet_tree` puts inside the bundled roots (its doc comment: 9 + 3 × docs).
const FILES: usize = 9 + 3 * DOCS as usize;
const ROOTS: [&str; 3] = ["home/root", "etc", "usr/local"];
const CHANGED: &str = "home/root/.config/remarkable/xochitl.conf";
/// The tablet software's search index (CA84); `tablet_tree` has none, the tests that need one
/// write it.
const INDEX: &str = "home/root/.local/share/remarkable/xochitl/rm-search-index.db";
const LINK: &str = "etc/systemd/system/multi-user.target.wants/rmfakecloud-proxy.service";

struct Rig {
    tree: tempfile::TempDir,
    dest: tempfile::TempDir,
    fixture: SshFixture,
    session: SshSession,
}

async fn rig() -> Rig {
    let tree = tempfile::tempdir().unwrap();
    tablet_tree(tree.path(), DOCS, 21).unwrap();
    let fixture = SshFixture::start(tree.path(), PASSWORD).await;
    let session = SshSession::connect(
        &cfg(&fixture, Some(fixture.fingerprint())),
        &secret(PASSWORD),
    )
    .await
    .unwrap();
    Rig {
        tree,
        dest: tempfile::tempdir().unwrap(),
        fixture,
        session,
    }
}

impl Rig {
    fn plan(&self) -> BackupPlan {
        BackupPlan {
            dest_root: self.dest.path().to_path_buf(),
            set: BackupSet::bundled(),
        }
    }

    async fn slug(&self) -> &'static str {
        self.session.info().await.unwrap().model.slug()
    }
}

fn ignore(_: BackupProgress) {}

/// (relative path, bytes) of every regular file under the bundled roots of `tree`, sorted.
fn tree_files(tree: &Path) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    let mut stack: Vec<String> = ROOTS.iter().map(|root| (*root).to_owned()).collect();
    while let Some(rel) = stack.pop() {
        let path = tree.join(&rel);
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.is_dir() {
            for entry in std::fs::read_dir(&path).unwrap() {
                stack.push(format!(
                    "{rel}/{}",
                    entry.unwrap().file_name().to_str().unwrap()
                ));
            }
        } else if meta.is_file() {
            out.push((rel, std::fs::read(&path).unwrap()));
        }
    }
    out.sort();
    out
}

/// How many backup manifests (the backup's own hashing and each retry pass) `fixture` ran.
fn manifests(fixture: &SshFixture) -> usize {
    fixture
        .exec_log()
        .iter()
        .filter(|command| command.ends_with(MANIFEST_TAIL))
        .count()
}

/// The `manifest.tsv` row of `rel`, split at its tabs.
fn tsv_row(dir: &Path, rel: &str) -> Vec<String> {
    let tsv = std::fs::read_to_string(dir.join("manifest.tsv")).unwrap();
    tsv.lines()
        .find(|line| line.starts_with("f\t") && line.ends_with(&format!("\t{rel}")))
        .unwrap_or_else(|| panic!("no row for {rel}: {tsv}"))
        .split('\t')
        .map(str::to_owned)
        .collect()
}

/// The SHA-256 of `bytes` in hex, as `manifest.tsv` writes it.
fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(sha2::Sha256::digest(bytes))
}

/// The only backup folder in `dest`.
fn only_backup(dest: &Path) -> PathBuf {
    let dirs: Vec<PathBuf> = std::fs::read_dir(dest)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(dirs.len(), 1, "{dirs:?}");
    dirs.into_iter().next().unwrap()
}

/// Every path under `dir`, relative to it (links not followed).
fn everything_under(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(next) = stack.pop() {
        for entry in std::fs::read_dir(&next).unwrap() {
            let path = entry.unwrap().path();
            if std::fs::symlink_metadata(&path).unwrap().is_dir() {
                stack.push(path.clone());
            }
            out.push(path.strip_prefix(dir).unwrap().to_path_buf());
        }
    }
    out
}

#[tokio::test]
async fn estimate_sums_the_tablet_size_report_and_refuses_a_foreign_set() {
    let rig = rig().await;
    let files = tree_files(rig.tree.path());
    // The fixture's du counts allocated blocks, as BusyBox does, rounded up to KiB per root.
    let expected: u64 = ROOTS
        .iter()
        .map(|root| {
            let bytes: u64 = files
                .iter()
                .filter(|(path, _)| path.starts_with(&format!("{root}/")))
                .map(|(path, _)| {
                    std::fs::metadata(rig.tree.path().join(path))
                        .unwrap()
                        .blocks()
                        * 512
                })
                .sum();
            bytes.div_ceil(1024) * 1024
        })
        .sum();
    assert_eq!(
        estimate(&rig.session, &BackupSet::bundled()).await.unwrap(),
        expected
    );
    let foreign = BackupSet {
        roots: vec!["etc".to_owned()],
    };
    match estimate(&rig.session, &foreign).await {
        Err(DeviceError::Io(e)) => assert_eq!(e.kind(), std::io::ErrorKind::InvalidInput),
        other => panic!("expected InvalidInput, got {other:?}"),
    }
    assert_eq!(rig.fixture.write_attempts(), 0);
}

#[tokio::test]
async fn a_full_backup_is_verified_and_matches_the_tablet() {
    let rig = rig().await;
    let events = Mutex::new(Vec::new());
    let record = |p: BackupProgress| events.lock().unwrap().push(p);
    let receipt = backup(&rig.session, &rig.plan(), &record, CancellationToken::new())
        .await
        .unwrap();
    let files = tree_files(rig.tree.path());
    assert_eq!(
        files.len(),
        FILES,
        "fixture shape (tablet_tree doc comment)"
    );
    assert!(receipt.verified, "{:?}", receipt.mismatches);
    assert!(receipt.mismatches.is_empty());
    assert_eq!(receipt.files, FILES as u64);
    assert_eq!(
        receipt.bytes,
        files.iter().map(|(_, b)| b.len() as u64).sum::<u64>()
    );

    // <slug>-<YYYYMMDD-HHMMSS>, 0700, inside dest.
    let dir = only_backup(rig.dest.path());
    assert_eq!(receipt.path, dir);
    let name = dir.file_name().unwrap().to_str().unwrap().to_owned();
    let stamp = name
        .strip_prefix(&format!("{}-", rig.slug().await))
        .unwrap();
    assert!(stamp.len() == 15 && stamp.as_bytes()[8] == b'-', "{name}");
    assert_eq!(
        stamp.bytes().filter(u8::is_ascii_digit).count(),
        14,
        "{name}"
    );
    assert_eq!(
        std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
        0o700
    );

    // Every file byte for byte and 0600; nothing from outside the roots; the link not created.
    for (rel, bytes) in &files {
        let copy = dir.join("files").join(rel);
        assert_eq!(&std::fs::read(&copy).unwrap(), bytes, "{rel}");
        assert_eq!(
            std::fs::metadata(&copy).unwrap().permissions().mode() & 0o777,
            0o600,
            "{rel}"
        );
    }
    assert!(!dir.join("files/sys").exists() && !dir.join("files/opt").exists());
    assert!(std::fs::symlink_metadata(dir.join("files").join(LINK)).is_err());

    // manifest.tsv: one row per file with equal tablet and local hashes, one link row.
    let tsv = std::fs::read_to_string(dir.join("manifest.tsv")).unwrap();
    let rows: Vec<Vec<&str>> = tsv
        .lines()
        .filter(|line| !line.starts_with('#'))
        .map(|line| line.split('\t').collect())
        .collect();
    let file_rows: Vec<&Vec<&str>> = rows.iter().filter(|r| r[0] == "f").collect();
    assert_eq!(file_rows.len(), FILES);
    assert!(
        file_rows
            .iter()
            .all(|r| r[1] == "0644" && r[3].len() == 64 && r[3] == r[4]),
        "{tsv}"
    );
    let links: Vec<(&str, &str)> = rows
        .iter()
        .filter(|r| r[0] == "l")
        .map(|r| (r[5], r[6]))
        .collect();
    assert_eq!(links, vec![(LINK, "../rmfakecloud-proxy.service")]);

    // Receipt, marker and the tablet's own manifest.
    assert!(!dir.join("INCOMPLETE").exists());
    let receipt_text = std::fs::read_to_string(dir.join("receipt.toml")).unwrap();
    assert!(receipt_text.contains("verified = true"), "{receipt_text}");
    assert_eq!(
        std::fs::read_to_string(dir.join("manifest-tablet.txt"))
            .unwrap()
            .lines()
            .count(),
        FILES
    );

    // Nothing changed: no retry pass, nothing copied again.
    assert_eq!((receipt.recopied, receipt.changed.as_slice()), (0, &[][..]));
    assert!(receipt_text.contains("recopied = 0"), "{receipt_text}");
    assert!(!dir.join("manifest-tablet-retry-1.txt").exists());
    assert_eq!(manifests(&rig.fixture), 1);

    // Progress: Hashing, then Copying, then Verifying, ending at 100 %; each phase only moves
    // forward, though many files are copied at once.
    let events = events.into_inner().unwrap();
    let rank = |p: &BackupProgress| match p.phase {
        BackupPhase::Hashing => 0,
        BackupPhase::Copying => 1,
        BackupPhase::Verifying => 2,
        BackupPhase::Rechecking | BackupPhase::Recopying => 3,
    };
    assert!(events.iter().all(|p| p.pass == 0), "no retry pass");
    assert!(
        events.windows(2).all(|w| rank(&w[0]) <= rank(&w[1])),
        "{events:?}"
    );
    assert!(
        events
            .windows(2)
            .all(|w| w[0].phase != w[1].phase || w[0].done_bytes <= w[1].done_bytes),
        "{events:?}"
    );
    assert!(
        events
            .iter()
            .all(|p| !matches!(p.phase, BackupPhase::Rechecking | BackupPhase::Recopying))
    );
    assert_eq!(events.first().map(|p| p.phase), Some(BackupPhase::Hashing));
    let last = events.last().unwrap();
    assert_eq!(
        (last.phase, last.done_bytes, last.total_bytes),
        (BackupPhase::Verifying, receipt.bytes, receipt.bytes)
    );
    assert!(events.iter().all(|p| p.done_bytes <= p.total_bytes));
    assert_eq!(rig.fixture.write_attempts(), 0);
}

/// The tablet rewrites a file once, right after it hashed it, so its copy does not match. One
/// retry pass hashes everything again, copies that file again from the new hash, and the backup
/// verifies; the receipt counts one file copied again.
#[tokio::test]
async fn a_file_that_changes_once_is_copied_again_and_the_backup_verifies() {
    let rig = rig().await;
    rig.fixture.churn(CHANGED, &[Churn::Rewrite], false);
    let events = Mutex::new(Vec::new());
    let record = |p: BackupProgress| events.lock().unwrap().push(p);
    let receipt = backup(&rig.session, &rig.plan(), &record, CancellationToken::new())
        .await
        .unwrap();
    assert!(receipt.verified, "{:?}", receipt.mismatches);
    assert!(receipt.mismatches.is_empty() && receipt.changed.is_empty());
    assert_eq!((receipt.recopied, receipt.files), (1, FILES as u64));
    let dir = only_backup(rig.dest.path());
    let now = std::fs::read(rig.tree.path().join(CHANGED)).unwrap();
    assert_eq!(
        std::fs::read(dir.join("files").join(CHANGED)).unwrap(),
        now,
        "the copy is the file as the tablet last hashed it"
    );
    let row = tsv_row(&dir, CHANGED);
    assert_eq!(
        (row[3].as_str(), row[4].as_str()),
        (sha256_hex(&now).as_str(), sha256_hex(&now).as_str())
    );
    let receipt_text = std::fs::read_to_string(dir.join("receipt.toml")).unwrap();
    assert!(
        receipt_text.contains("verified = true") && receipt_text.contains("recopied = 1"),
        "{receipt_text}"
    );
    assert!(!dir.join("INCOMPLETE").exists());
    assert!(dir.join("manifest-tablet-retry-1.txt").is_file());
    assert!(!dir.join("manifest-tablet-retry-2.txt").exists());
    assert_eq!(
        manifests(&rig.fixture),
        2,
        "the backup's and one retry pass"
    );
    // After the copies were verified: pass 1 starts with the tablet checking again, then copies
    // again; one meter, never past its total, ending whole. Before the retry pass, pass is 0.
    let events = events.into_inner().unwrap();
    let first = events
        .iter()
        .position(|p| p.phase == BackupPhase::Rechecking)
        .expect("a retry pass");
    assert!(
        events[..first]
            .iter()
            .any(|p| p.phase == BackupPhase::Verifying)
    );
    assert!(events[..first].iter().all(|p| p.pass == 0));
    let retry = &events[first..];
    assert!(retry.iter().all(|p| p.pass == 1), "{retry:?}");
    assert!(retry.iter().any(|p| p.phase == BackupPhase::Recopying));
    assert_retry_progress(retry);
    assert_eq!(rig.fixture.write_attempts(), 0);
}

/// The retry passes' progress (G46 fix round 1): one meter from the first pass to the end, so the
/// bar runs to 100 % once. Each pass starts with the tablet checking again (`Rechecking`), during
/// which the figure stands still, then copies again (`Recopying`); passes count up from 1; the
/// figure only moves forward, never passes its total (the same in every report) and ends there.
fn assert_retry_progress(retry: &[BackupProgress]) {
    let first = retry.first().expect("retry reports");
    assert_eq!((first.phase, first.pass), (BackupPhase::Rechecking, 1));
    let total = first.total_bytes;
    assert!(total > 0);
    assert!(retry.iter().all(|p| p.total_bytes == total), "{retry:?}");
    assert!(
        retry
            .iter()
            .all(|p| matches!(p.phase, BackupPhase::Rechecking | BackupPhase::Recopying)),
        "{retry:?}"
    );
    assert!(
        retry
            .windows(2)
            .all(|w| w[0].done_bytes <= w[1].done_bytes && w[0].pass <= w[1].pass),
        "{retry:?}"
    );
    for w in retry.windows(2) {
        if w[1].pass > w[0].pass {
            assert_eq!(
                w[1].phase,
                BackupPhase::Rechecking,
                "a pass starts checking"
            );
        }
        if w[0].phase == BackupPhase::Rechecking && w[1].phase == BackupPhase::Rechecking {
            assert_eq!(w[0].done_bytes, w[1].done_bytes);
        }
    }
    let last = retry.last().unwrap();
    assert_eq!(last.done_bytes, total, "the meter ends whole");
}

/// The tablet rewrites its search index after every hashing, as a tablet in use does: the copy
/// never matches. After `RETRY_PASSES` passes the backup ends unverified, names the search index
/// as what changed and counts it once as copied again; the copy kept is the last one, and its
/// manifest row shows the tablet's last hash. The logs carry counts, never the file's name.
#[tokio::test]
async fn a_file_that_keeps_changing_fails_after_the_last_pass_and_its_kind_is_named() {
    let buf = LogBuf::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(buf.clone())
        .with_ansi(false)
        .with_max_level(tracing::Level::TRACE)
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);
    let rig = rig().await;
    std::fs::write(rig.tree.path().join(INDEX), b"synthetic index\n").unwrap();
    rig.fixture.churn(INDEX, &[Churn::Rewrite], true);
    let events = Mutex::new(Vec::new());
    let record = |p: BackupProgress| events.lock().unwrap().push(p);
    let receipt = backup(&rig.session, &rig.plan(), &record, CancellationToken::new())
        .await
        .unwrap();
    // One meter across the three passes, each starting with the tablet checking again.
    let events = events.into_inner().unwrap();
    let first = events
        .iter()
        .position(|p| p.phase == BackupPhase::Rechecking)
        .expect("retry passes");
    assert_retry_progress(&events[first..]);
    let passes: Vec<u32> = events[first..]
        .iter()
        .filter(|p| p.phase == BackupPhase::Rechecking)
        .map(|p| p.pass)
        .collect::<std::collections::BTreeSet<u32>>()
        .into_iter()
        .collect();
    assert_eq!(passes, (1..=RETRY_PASSES as u32).collect::<Vec<u32>>());
    assert!(!receipt.verified);
    assert_eq!(receipt.mismatches, vec![INDEX.to_owned()]);
    assert_eq!(receipt.changed, vec![FileKind::SearchIndex]);
    assert_eq!(receipt.recopied, 1, "a count of files, not of copies");
    assert_eq!(
        receipt.files,
        FILES as u64 + 1,
        "each copy was whole, only not as hashed"
    );
    assert_eq!(manifests(&rig.fixture), 1 + RETRY_PASSES);
    let dir = only_backup(rig.dest.path());
    assert!(
        dir.join(format!("manifest-tablet-retry-{RETRY_PASSES}.txt"))
            .is_file()
    );
    assert!(
        !dir.join(format!("manifest-tablet-retry-{}.txt", RETRY_PASSES + 1))
            .exists()
    );
    let now = std::fs::read(rig.tree.path().join(INDEX)).unwrap();
    assert_eq!(std::fs::read(dir.join("files").join(INDEX)).unwrap(), now);
    let row = tsv_row(&dir, INDEX);
    assert_eq!(
        row[4],
        sha256_hex(&now),
        "the local hash is the last copy's"
    );
    assert_ne!(
        row[3], row[4],
        "the tablet's last hash was of the content before"
    );
    let receipt_text = std::fs::read_to_string(dir.join("receipt.toml")).unwrap();
    assert!(receipt_text.contains("recopied = 1"), "{receipt_text}");
    let log = String::from_utf8(buf.0.lock().unwrap().clone()).unwrap();
    assert!(log.contains("files copied again"), "{log}");
    for canary in ["rm-search-index", "xochitl", "home/root"] {
        assert!(!log.contains(canary), "log leaks {canary:?}: {log}");
    }
    assert_eq!(rig.fixture.write_attempts(), 0);
}

/// A file the tablet rewrites after it hashed it and deletes after the first retry pass hashed
/// it: the retry pass finds it gone when it copies it again, and the next pass's manifest no
/// longer lists it. The backup ends unverified and names its kind; it is not copied a third time.
#[tokio::test]
async fn a_file_that_disappears_between_passes_is_named_and_not_copied() {
    let rig = rig().await;
    rig.fixture
        .churn(CHANGED, &[Churn::Rewrite, Churn::Remove], false);
    let receipt = backup(&rig.session, &rig.plan(), &ignore, CancellationToken::new())
        .await
        .unwrap();
    assert!(
        !rig.tree.path().join(CHANGED).exists(),
        "the tablet deleted it"
    );
    assert!(!receipt.verified);
    assert_eq!(receipt.mismatches, vec![CHANGED.to_owned()]);
    assert_eq!(receipt.changed, vec![FileKind::Settings]);
    assert_eq!(receipt.recopied, 1);
    assert_eq!(receipt.files, FILES as u64 - 1, "no whole copy of it");
    assert_eq!(
        manifests(&rig.fixture),
        3,
        "the backup's and two retry passes"
    );
    let row = tsv_row(&only_backup(rig.dest.path()), CHANGED);
    assert_eq!(row[4], "-", "no copy of it was read back");
    assert_eq!(rig.fixture.write_attempts(), 0);
}

/// Up to `RETRY_FILES` changed files are copied again; one more and none is: the tablet is in
/// use, and the backup ends unverified at once, without a retry pass.
#[tokio::test]
async fn more_changed_files_than_a_backup_copies_again_end_it_at_once() {
    for (count, retried) in [(RETRY_FILES, true), (RETRY_FILES + 1, false)] {
        let rig = rig().await;
        let folder = rig.tree.path().join("home/root/busy");
        std::fs::create_dir_all(&folder).unwrap();
        let names: Vec<String> = (0..count)
            .map(|n| format!("home/root/busy/f{n:03}"))
            .collect();
        for name in &names {
            std::fs::write(rig.tree.path().join(name), name.as_bytes()).unwrap();
            rig.fixture.churn(name, &[Churn::Rewrite], false);
        }
        let receipt = backup(&rig.session, &rig.plan(), &ignore, CancellationToken::new())
            .await
            .unwrap();
        if retried {
            assert!(receipt.verified, "{count}: {:?}", receipt.mismatches);
            assert_eq!(receipt.recopied, count as u64);
            assert_eq!(manifests(&rig.fixture), 2);
        } else {
            assert!(!receipt.verified);
            assert_eq!(
                receipt.recopied, count as u64,
                "every file that needed a second copy, counted before the bound"
            );
            assert_eq!(receipt.mismatches, names);
            assert_eq!(receipt.changed, vec![FileKind::Other]);
            assert_eq!(manifests(&rig.fixture), 1, "no retry pass");
            assert!(
                !only_backup(rig.dest.path())
                    .join("manifest-tablet-retry-1.txt")
                    .exists()
            );
        }
        assert_eq!(rig.fixture.write_attempts(), 0);
    }
}

/// The settings file the I1 tests watch: verified in the first copy, then changed on the tablet.
const VERIFIED_FIRST: &str = "etc/hosts";

/// A file whose first copy verified, and that changes on the tablet after its copy: a later retry
/// manifest (each is compared with every file) shows its new hash, so that pass copies it again
/// and the backup verifies with the file as that manifest listed it. Another file, which changes
/// twice, keeps the retry passes going.
#[tokio::test]
async fn a_file_verified_earlier_that_changes_later_is_copied_again() {
    let rig = rig().await;
    rig.fixture
        .churn(CHANGED, &[Churn::Rewrite, Churn::Rewrite], false);
    // Unchanged after the backup's manifest (its first copy verifies), rewritten after the
    // first retry manifest, so the second one lists its new content.
    rig.fixture
        .churn(VERIFIED_FIRST, &[Churn::Keep, Churn::Rewrite], false);
    let before = std::fs::read(rig.tree.path().join(VERIFIED_FIRST)).unwrap();
    let receipt = backup(&rig.session, &rig.plan(), &ignore, CancellationToken::new())
        .await
        .unwrap();
    assert!(receipt.verified, "{:?}", receipt.mismatches);
    assert_eq!(receipt.recopied, 2, "both files needed a second copy");
    assert_eq!(
        manifests(&rig.fixture),
        3,
        "the backup's and two retry passes"
    );
    let now = std::fs::read(rig.tree.path().join(VERIFIED_FIRST)).unwrap();
    assert_ne!(now, before, "the tablet changed it");
    let dir = only_backup(rig.dest.path());
    assert_eq!(
        std::fs::read(dir.join("files").join(VERIFIED_FIRST)).unwrap(),
        now,
        "copied again as the last manifest listed it"
    );
    let row = tsv_row(&dir, VERIFIED_FIRST);
    assert_eq!(
        (row[3].as_str(), row[4].as_str()),
        (sha256_hex(&now).as_str(), sha256_hex(&now).as_str())
    );
    assert_eq!(rig.fixture.write_attempts(), 0);
}

/// A file whose first copy verified, and that the tablet then rewrites after every retry
/// manifest, while the search index keeps the passes going: the second pass's manifest shows it
/// changed, its copies never match the manifest before them, and with no pass left the backup
/// ends unverified and names it. Its manifest row holds the last manifest's hash and the last
/// copy's.
#[tokio::test]
async fn a_file_verified_earlier_that_keeps_changing_makes_the_backup_unverified() {
    let rig = rig().await;
    std::fs::write(rig.tree.path().join(INDEX), b"synthetic index\n").unwrap();
    rig.fixture.churn(INDEX, &[Churn::Rewrite], true);
    rig.fixture
        .churn(VERIFIED_FIRST, &[Churn::Keep, Churn::Rewrite], true);
    let receipt = backup(&rig.session, &rig.plan(), &ignore, CancellationToken::new())
        .await
        .unwrap();
    assert!(!receipt.verified);
    assert_eq!(
        receipt.mismatches,
        vec![VERIFIED_FIRST.to_owned(), INDEX.to_owned()]
    );
    assert_eq!(
        receipt.changed,
        vec![FileKind::SearchIndex, FileKind::Settings]
    );
    assert_eq!(receipt.recopied, 2);
    assert_eq!(manifests(&rig.fixture), 1 + RETRY_PASSES);
    let dir = only_backup(rig.dest.path());
    let now = std::fs::read(rig.tree.path().join(VERIFIED_FIRST)).unwrap();
    assert_eq!(
        std::fs::read(dir.join("files").join(VERIFIED_FIRST)).unwrap(),
        now
    );
    let row = tsv_row(&dir, VERIFIED_FIRST);
    assert_eq!(
        row[4],
        sha256_hex(&now),
        "the local hash is the last copy's"
    );
    assert_ne!(
        row[3], row[4],
        "the last manifest listed the content before"
    );
    assert_eq!(rig.fixture.write_attempts(), 0);
}

/// A tablet that refuses the retry pass's manifest ends the retries, not the backup: the copy is
/// done, so the backup still finishes, unverified, with its receipt and the changed file named.
#[tokio::test]
async fn a_refused_retry_pass_still_finishes_the_backup_unverified() {
    let rig = rig().await;
    rig.fixture.churn(CHANGED, &[Churn::Rewrite], false);
    let refused = AtomicBool::new(false);
    // The first report of the retry pass comes before its manifest runs.
    let on_progress = |p: BackupProgress| {
        if p.phase == BackupPhase::Rechecking && !refused.swap(true, Ordering::SeqCst) {
            rig.fixture.refuse_commands();
        }
    };
    let receipt = backup(
        &rig.session,
        &rig.plan(),
        &on_progress,
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert!(refused.load(Ordering::SeqCst), "the trigger never fired");
    assert!(!receipt.verified);
    assert_eq!(receipt.mismatches, vec![CHANGED.to_owned()]);
    assert_eq!(receipt.changed, vec![FileKind::Settings]);
    assert_eq!(
        receipt.recopied, 1,
        "it needed a second copy, though none was made"
    );
    let dir = only_backup(rig.dest.path());
    assert!(!dir.join("INCOMPLETE").exists() && dir.join("receipt.toml").is_file());
    assert_eq!(rig.fixture.write_attempts(), 0);
}

/// A cancel or a lost connection while the tablet checks its files again for a retry pass ends
/// the backup incomplete, like one in any other phase: no receipt, no `manifest.tsv` (written
/// after the retry passes).
#[tokio::test]
async fn a_cut_while_the_tablet_checks_again_leaves_the_backup_incomplete() {
    for cut in [Cut::Cancel, Cut::Connection] {
        let rig = rig().await;
        rig.fixture.churn(CHANGED, &[Churn::Rewrite], false);
        let dir = interrupted(&rig, cut, &|p: &BackupProgress| {
            p.phase == BackupPhase::Rechecking
        })
        .await;
        assert!(
            dir.join("files").join(CHANGED).is_file(),
            "the first copy is kept"
        );
        assert!(!dir.join("manifest.tsv").exists());
    }
}

/// A cancel or a lost connection in the middle of a retry pass's own SFTP copy (a 16 MiB file
/// copied again, cut at its first progress report past the pass's start) ends the backup
/// incomplete: no receipt, no `manifest.tsv`, the retry manifest kept.
#[tokio::test]
async fn a_cut_while_a_retry_pass_copies_leaves_the_backup_incomplete() {
    const BIG: &str = "home/root/big.bin";
    const SIZE: usize = 16 << 20;
    for cut in [Cut::Cancel, Cut::Connection] {
        let rig = rig().await;
        std::fs::write(rig.tree.path().join(BIG), vec![7u8; SIZE]).unwrap();
        rig.fixture.churn(BIG, &[Churn::Rewrite], false);
        // The pass's first Recopying report is its start; the next one comes from the copy,
        // every 4 MiB, so while the 16 MiB file is still being read.
        let start = std::sync::atomic::AtomicU64::new(u64::MAX);
        let cut_at = std::sync::atomic::AtomicU64::new(0);
        let when = |p: &BackupProgress| {
            if p.phase != BackupPhase::Recopying {
                return false;
            }
            let first = start.load(Ordering::SeqCst);
            if first == u64::MAX {
                start.store(p.done_bytes, Ordering::SeqCst);
                return false;
            }
            cut_at.store(p.done_bytes - first, Ordering::SeqCst);
            p.done_bytes > first
        };
        let dir = interrupted(&rig, cut, &when).await;
        let into_copy = cut_at.load(Ordering::SeqCst);
        assert!(
            into_copy > 0 && into_copy < SIZE as u64,
            "cut {into_copy} bytes into the copy"
        );
        assert!(dir.join("manifest-tablet-retry-1.txt").is_file());
        assert!(!dir.join("manifest.tsv").exists());
    }
}

/// A retry manifest that exits non-zero (the tablet could not hash some file) still gives the
/// hashes it lists: the file that changed is copied again from its line and the backup verifies.
/// The backup's own manifest exited 0, so it holds every file.
#[tokio::test]
async fn a_retry_manifest_that_exits_non_zero_still_gives_the_hashes_it_lists() {
    let rig = rig().await;
    rig.fixture.churn(CHANGED, &[Churn::Rewrite], false);
    let failing = AtomicBool::new(false);
    let on_progress = |p: BackupProgress| {
        if p.phase == BackupPhase::Rechecking && !failing.swap(true, Ordering::SeqCst) {
            rig.fixture.tamper_manifest(b"", 1);
        }
    };
    let receipt = backup(
        &rig.session,
        &rig.plan(),
        &on_progress,
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert!(failing.load(Ordering::SeqCst), "the trigger never fired");
    assert!(receipt.verified, "{:?}", receipt.mismatches);
    assert_eq!((receipt.recopied, receipt.files), (1, FILES as u64));
    assert_eq!(manifests(&rig.fixture), 2);
    let now = std::fs::read(rig.tree.path().join(CHANGED)).unwrap();
    let dir = only_backup(rig.dest.path());
    assert_eq!(std::fs::read(dir.join("files").join(CHANGED)).unwrap(), now);
    assert_eq!(rig.fixture.write_attempts(), 0);
}

/// The scenario of the bench case `backup_backup_changed` (benches/cases.rs), run as a test so it
/// cannot silently stop measuring a retry: the same rig and the same file rewritten after the
/// backup's manifest give exactly one retry pass, one file needing a second copy, and a verified
/// backup.
#[test]
fn the_bench_scenario_runs_one_retry_pass_and_verifies() {
    let rig = pl_testkit::ssh::BenchRig::start();
    rig.churn(
        "home/root/.config/remarkable/xochitl.conf",
        &[Churn::Rewrite],
        false,
    );
    let session = rig
        .block_on(SshSession::connect(
            &pl_device::ssh::SshConfig {
                host: rig.host(),
                port: rig.port(),
                known_fingerprint: Some(rig.fingerprint()),
            },
            &secret(pl_testkit::ssh::BenchRig::PASSWORD),
        ))
        .unwrap();
    let plan = BackupPlan {
        dest_root: rig.dest().to_path_buf(),
        set: BackupSet::bundled(),
    };
    let receipt = rig
        .block_on(backup(&session, &plan, &ignore, CancellationToken::new()))
        .unwrap();
    assert!(receipt.recopied == 1 && receipt.verified, "{receipt:?}");
    let dir = only_backup(rig.dest());
    assert!(dir.join("manifest-tablet-retry-1.txt").is_file());
    assert!(!dir.join("manifest-tablet-retry-2.txt").exists());
    assert_eq!(rig.write_attempts(), 0);
}

#[tokio::test]
async fn a_lost_connection_leaves_the_backup_incomplete_and_unverified() {
    let rig = rig().await;
    let dropped = AtomicBool::new(false);
    let on_progress = |p: BackupProgress| {
        if p.phase == BackupPhase::Copying && !dropped.swap(true, Ordering::SeqCst) {
            rig.fixture.drop_connections();
        }
    };
    let err = backup(
        &rig.session,
        &rig.plan(),
        &on_progress,
        CancellationToken::new(),
    )
    .await
    .err()
    .unwrap();
    assert!(matches!(err, DeviceError::Interrupted), "got {err}");
    let dir = only_backup(rig.dest.path());
    assert!(dir.join("INCOMPLETE").exists());
    assert!(!dir.join("receipt.toml").exists());
    let listed = list_backups(rig.dest.path());
    assert_eq!((listed.len(), listed[0].verified), (1, false));
    assert_eq!(rig.fixture.write_attempts(), 0);
}

#[tokio::test]
async fn cancel_stops_the_backup_and_leaves_it_incomplete() {
    let rig = rig().await;
    let cancel = CancellationToken::new();
    let trigger = cancel.clone();
    let on_progress = |p: BackupProgress| {
        if p.phase == BackupPhase::Copying {
            trigger.cancel();
        }
    };
    let err = backup(&rig.session, &rig.plan(), &on_progress, cancel)
        .await
        .err()
        .unwrap();
    assert!(matches!(err, DeviceError::Interrupted), "got {err}");
    let dir = only_backup(rig.dest.path());
    assert!(dir.join("INCOMPLETE").exists());
    assert!(!dir.join("receipt.toml").exists());
    assert_eq!(rig.fixture.write_attempts(), 0);
}

#[tokio::test]
async fn hostile_manifest_paths_are_refused_and_nothing_lands_outside_the_backup() {
    let rig = rig().await;
    let hash = "0".repeat(64);
    let hostile = [
        format!("{hash}  ../../escape-a\n"),
        format!("{hash}  /etc/passwd\n"),
        format!("{hash}  home/root/../../escape-b\n"),
        format!("{hash}  opt/outside.txt\n"),
        format!("{hash}  home/root/./dot\n"),
        format!("\\{hash}  home/root/new\\nline\n"),
        format!("{hash}  home/root/bell\u{7}\n"),
        "not a manifest line\n".to_owned(),
    ];
    rig.fixture.tamper_manifest(hostile.concat().as_bytes(), 0);
    let receipt = backup(&rig.session, &rig.plan(), &ignore, CancellationToken::new())
        .await
        .unwrap();
    assert!(!receipt.verified);
    let refused = receipt
        .mismatches
        .iter()
        .filter(|m| m.starts_with("manifest line ") && m.ends_with(": refused"))
        .count();
    assert_eq!(refused, hostile.len(), "{:?}", receipt.mismatches);
    assert_eq!(
        receipt.mismatches.len(),
        hostile.len(),
        "nothing else went wrong"
    );
    assert_eq!(
        receipt.files, FILES as u64,
        "the genuine files are still backed up"
    );
    let dir = only_backup(rig.dest.path());
    let name = dir.file_name().unwrap().to_owned();
    for escaped in ["escape-a", "escape-b"] {
        assert!(!rig.dest.path().join(escaped).exists(), "{escaped}");
        assert!(!dir.join(escaped).exists(), "{escaped}");
    }
    assert!(!dir.join("files/opt").exists());
    for path in everything_under(rig.dest.path()) {
        assert!(
            path.starts_with(&name),
            "{path:?} is outside the backup folder"
        );
    }
    assert_eq!(rig.fixture.write_attempts(), 0);
}

#[tokio::test]
async fn a_tablet_that_cannot_hash_every_file_gives_an_unverified_backup() {
    let rig = rig().await;
    rig.fixture.tamper_manifest(b"", 1);
    let receipt = backup(&rig.session, &rig.plan(), &ignore, CancellationToken::new())
        .await
        .unwrap();
    assert!(!receipt.verified);
    assert_eq!(
        receipt.mismatches,
        vec!["the tablet could not hash every file (exit 1)".to_owned()]
    );
    assert_eq!(receipt.files, FILES as u64);
    assert_eq!(rig.fixture.write_attempts(), 0);
}

#[tokio::test]
async fn a_foreign_backup_set_is_refused_before_anything_runs() {
    let rig = rig().await;
    let plan = BackupPlan {
        dest_root: rig.dest.path().join("new"),
        set: BackupSet {
            roots: vec!["home/root".to_owned()],
        },
    };
    match backup(&rig.session, &plan, &ignore, CancellationToken::new()).await {
        Err(DeviceError::Io(e)) => assert_eq!(e.kind(), std::io::ErrorKind::InvalidInput),
        other => panic!("expected InvalidInput, got {other:?}"),
    }
    assert!(rig.fixture.exec_log().is_empty(), "no command ran");
    assert!(!plan.dest_root.exists(), "nothing was created");
    assert_eq!(rig.fixture.write_attempts(), 0);
}

#[tokio::test]
async fn backups_are_kept_and_listed_newest_first() {
    let rig = rig().await;
    std::fs::create_dir(rig.dest.path().join("photos")).unwrap();
    std::fs::write(rig.dest.path().join("notes.txt"), "unrelated").unwrap();
    let first = backup(&rig.session, &rig.plan(), &ignore, CancellationToken::new())
        .await
        .unwrap();
    let second = backup(&rig.session, &rig.plan(), &ignore, CancellationToken::new())
        .await
        .unwrap();
    assert_ne!(first.path, second.path, "a folder is never reused");
    assert!(
        first.path.join("receipt.toml").exists(),
        "the first backup is never removed"
    );
    let slug = rig.slug().await;
    let listed = list_backups(rig.dest.path());
    let paths: Vec<PathBuf> = listed.iter().map(|s| s.path.clone()).collect();
    assert_eq!(paths, vec![second.path.clone(), first.path.clone()]);
    assert!(
        listed
            .iter()
            .all(|s| s.verified && s.model == slug && s.bytes == first.bytes),
        "{listed:?}"
    );
    assert!(
        listed
            .iter()
            .all(|s| s.taken.len() == 20 && s.taken.ends_with('Z')),
        "{listed:?}"
    );
    assert!(rig.dest.path().join("photos").is_dir() && rig.dest.path().join("notes.txt").is_file());
    assert_eq!(rig.fixture.write_attempts(), 0);
}

#[tokio::test]
async fn backup_logs_name_no_tablet_file_and_no_secret() {
    let buf = LogBuf::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(buf.clone())
        .with_ansi(false)
        .with_max_level(tracing::Level::TRACE)
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let rig = rig().await;
    let receipt = backup(&rig.session, &rig.plan(), &ignore, CancellationToken::new())
        .await
        .unwrap();
    assert!(receipt.verified);
    let log = String::from_utf8(buf.0.lock().unwrap().clone()).unwrap();
    assert!(
        log.contains("backup-manifest") && log.contains("exit=0"),
        "{log}"
    );
    for canary in [
        PASSWORD,
        "xochitl",
        "rmfakecloud",
        "home/root",
        "ca-certificates",
        "3.29.1.0",
        "127.0.0.1",
        rig.fixture.fingerprint().as_str(),
    ] {
        assert!(!log.contains(canary), "log leaks {canary:?}: {log}");
    }
    assert_eq!(rig.fixture.write_attempts(), 0);
}

#[tokio::test]
async fn a_backup_that_does_not_fit_is_refused_before_anything_is_created() {
    let rig = rig().await;
    // The tablet reports about 8.4 TiB more under home/root: no test disk has 1.2 times that
    // free.
    rig.fixture.tamper_size(b"9000000000\thome/root\n", 0);
    let plan = BackupPlan {
        dest_root: rig.dest.path().join("new/deeper"),
        set: BackupSet::bundled(),
    };
    match backup(&rig.session, &plan, &ignore, CancellationToken::new()).await {
        Err(DeviceError::NoSpace { need, have }) => {
            assert!(need >= 8 << 40 && have < need, "need {need}, have {have}")
        }
        other => panic!("expected NoSpace, got {other:?}"),
    }
    assert!(!rig.dest.path().join("new").exists(), "nothing was created");
    assert!(
        rig.fixture
            .exec_log()
            .iter()
            .all(|command| !command.contains("sha256sum")),
        "nothing was hashed: {:?}",
        rig.fixture.exec_log()
    );
    assert_eq!(rig.fixture.write_attempts(), 0);
}

/// A file that grows by 1 MiB in the middle of each of its copies (the first and every retry
/// pass's): each copy stops one byte past the size `lstat` reported, it is never counted as
/// copied, and after the last pass the backup ends unverified.
#[tokio::test]
async fn a_file_that_keeps_growing_is_cut_one_byte_past_its_size_each_time() {
    const BIG: &str = "home/root/big.bin";
    const SIZE: u64 = 16 << 20;
    const GROWTH: u64 = 1 << 20;
    let rig = rig().await;
    std::fs::write(rig.tree.path().join(BIG), vec![7u8; SIZE as usize]).unwrap();
    // A copy starts at the Copying phase's 0, or at a retry pass's start (its Rechecking reports,
    // where the one meter of the passes stands). The first report 4 MiB past that start comes
    // while the big file is copied (the others hold well under 4 MiB), with far more than
    // russh-sftp's read-ahead (16 reads of 256 KiB) still to come, so no read has met the old end
    // yet: it grows then.
    let armed = AtomicBool::new(false);
    let start = std::sync::atomic::AtomicU64::new(0);
    let growths = std::sync::atomic::AtomicU64::new(0);
    let target = rig.tree.path().join(BIG);
    let on_progress = |p: BackupProgress| {
        let copy_starts = (p.phase == BackupPhase::Copying && p.done_bytes == 0)
            || p.phase == BackupPhase::Rechecking;
        if copy_starts {
            start.store(p.done_bytes, Ordering::SeqCst);
            armed.store(true, Ordering::SeqCst);
        } else if matches!(p.phase, BackupPhase::Copying | BackupPhase::Recopying)
            && p.done_bytes >= start.load(Ordering::SeqCst) + (4 << 20)
            && armed.swap(false, Ordering::SeqCst)
        {
            use std::io::Write as _;
            let mut file = std::fs::OpenOptions::new()
                .append(true)
                .open(&target)
                .unwrap();
            file.write_all(&vec![8u8; GROWTH as usize]).unwrap();
            growths.fetch_add(1, Ordering::SeqCst);
        }
    };
    let receipt = backup(
        &rig.session,
        &rig.plan(),
        &on_progress,
        CancellationToken::new(),
    )
    .await
    .unwrap();
    let growths = growths.load(Ordering::SeqCst);
    assert_eq!(growths, 1 + RETRY_PASSES as u64, "grown in every copy");
    assert!(!receipt.verified);
    assert_eq!(receipt.mismatches, vec![BIG.to_owned()]);
    assert_eq!(receipt.changed, vec![FileKind::Other]);
    assert_eq!(receipt.recopied, 1);
    assert_eq!(
        receipt.files, FILES as u64,
        "every other file is copied; the grown one is not counted"
    );
    let copy = only_backup(rig.dest.path()).join("files").join(BIG);
    assert_eq!(
        std::fs::metadata(&copy).unwrap().len(),
        SIZE + (growths - 1) * GROWTH + 1,
        "the last copy is cut one byte past the size it started with"
    );
    assert_eq!(rig.fixture.write_attempts(), 0);
}

#[tokio::test]
async fn a_link_gone_before_it_is_read_is_a_mismatch_and_not_recorded() {
    let rig = rig().await;
    let removed = AtomicBool::new(false);
    let link = rig.tree.path().join(LINK);
    // The tablet listed the link while hashing; it is gone by the time its target is read.
    let on_progress = |p: BackupProgress| {
        if p.phase == BackupPhase::Copying && !removed.swap(true, Ordering::SeqCst) {
            std::fs::remove_file(&link).unwrap();
        }
    };
    let receipt = backup(
        &rig.session,
        &rig.plan(),
        &on_progress,
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert!(!receipt.verified);
    assert_eq!(receipt.mismatches, vec![LINK.to_owned()]);
    assert_eq!(receipt.files, FILES as u64);
    let dir = only_backup(rig.dest.path());
    let tsv = std::fs::read_to_string(dir.join("manifest.tsv")).unwrap();
    assert!(!tsv.lines().any(|line| line.starts_with("l\t")), "{tsv}");
    let receipt_text = std::fs::read_to_string(dir.join("receipt.toml")).unwrap();
    assert!(receipt_text.contains("links = 0"), "{receipt_text}");
    assert_eq!(rig.fixture.write_attempts(), 0);
}

/// How a test interrupts a backup.
#[derive(Clone, Copy)]
enum Cut {
    Cancel,
    Connection,
}

/// Runs a backup that `cut` interrupts at the first progress report `when` accepts. Checks that
/// it ends `Interrupted`, keeps `INCOMPLETE`, writes no receipt and lists as unverified, and
/// returns the backup folder.
async fn interrupted(
    rig: &Rig,
    cut: Cut,
    when: &(dyn Fn(&BackupProgress) -> bool + Send + Sync),
) -> PathBuf {
    let cancel = CancellationToken::new();
    let fired = AtomicBool::new(false);
    let on_progress = |p: BackupProgress| {
        if when(&p) && !fired.swap(true, Ordering::SeqCst) {
            match cut {
                Cut::Cancel => cancel.cancel(),
                Cut::Connection => rig.fixture.drop_connections(),
            }
        }
    };
    let err = backup(&rig.session, &rig.plan(), &on_progress, cancel.clone())
        .await
        .err()
        .unwrap();
    assert!(fired.load(Ordering::SeqCst), "the trigger never fired");
    assert!(matches!(err, DeviceError::Interrupted), "got {err}");
    let dir = only_backup(rig.dest.path());
    assert!(dir.join("INCOMPLETE").exists());
    assert!(!dir.join("receipt.toml").exists());
    let listed = list_backups(rig.dest.path());
    assert_eq!((listed.len(), listed[0].verified), (1, false));
    assert_eq!(rig.fixture.write_attempts(), 0);
    dir
}

/// The first report of the backup, sent before the tablet starts hashing.
fn hashing(p: &BackupProgress) -> bool {
    p.phase == BackupPhase::Hashing
}

fn mid_verify(p: &BackupProgress) -> bool {
    p.phase == BackupPhase::Verifying && p.done_bytes > 0 && p.done_bytes < p.total_bytes
}

/// The last report of the verify phase; the symlink targets are read right after it.
fn verified_all(p: &BackupProgress) -> bool {
    p.phase == BackupPhase::Verifying && p.total_bytes > 0 && p.done_bytes == p.total_bytes
}

#[tokio::test]
async fn a_cancel_before_the_tablet_hashes_leaves_the_backup_incomplete() {
    let rig = rig().await;
    let dir = interrupted(&rig, Cut::Cancel, &hashing).await;
    assert!(!dir.join("files").exists(), "nothing was copied");
}

#[tokio::test]
async fn a_connection_lost_before_the_tablet_hashes_leaves_the_backup_incomplete() {
    let rig = rig().await;
    let dir = interrupted(&rig, Cut::Connection, &hashing).await;
    assert!(!dir.join("files").exists(), "nothing was copied");
}

#[tokio::test]
async fn a_cancel_while_the_copies_are_verified_leaves_the_backup_incomplete() {
    let rig = rig().await;
    let dir = interrupted(&rig, Cut::Cancel, &mid_verify).await;
    assert!(dir.join("files").is_dir(), "the copy phase had finished");
    assert!(
        !dir.join("manifest.tsv").exists(),
        "the manifest is written after verifying"
    );
}

/// Verifying reads only local copies, so a connection lost then shows when the link targets are
/// read from the tablet.
#[tokio::test]
async fn a_connection_lost_while_verifying_shows_when_the_links_are_read() {
    let rig = rig().await;
    let dir = interrupted(&rig, Cut::Connection, &mid_verify).await;
    assert!(
        dir.join("manifest.tsv").exists(),
        "the link reading had started"
    );
}

#[tokio::test]
async fn a_cancel_before_the_links_are_read_leaves_the_backup_incomplete() {
    let rig = rig().await;
    let dir = interrupted(&rig, Cut::Cancel, &verified_all).await;
    assert!(
        dir.join("manifest.tsv").exists(),
        "the link reading had started"
    );
}

#[tokio::test]
async fn a_lost_connection_before_the_links_are_read_leaves_the_backup_incomplete() {
    let rig = rig().await;
    let dir = interrupted(&rig, Cut::Connection, &verified_all).await;
    assert!(
        dir.join("manifest.tsv").exists(),
        "the link reading had started"
    );
}

#[tokio::test]
async fn a_tablet_that_cannot_list_every_link_gives_an_unverified_backup() {
    let rig = rig().await;
    rig.fixture.tamper_links(b"", 1);
    let receipt = backup(&rig.session, &rig.plan(), &ignore, CancellationToken::new())
        .await
        .unwrap();
    assert!(!receipt.verified);
    assert_eq!(
        receipt.mismatches,
        vec!["the tablet could not list every link (exit 1)".to_owned()]
    );
    assert_eq!(receipt.files, FILES as u64, "every file is still copied");
    let dir = only_backup(rig.dest.path());
    let receipt_text = std::fs::read_to_string(dir.join("receipt.toml")).unwrap();
    assert!(receipt_text.contains("links = 0"), "{receipt_text}");
    assert_eq!(rig.fixture.write_attempts(), 0);
}

/// A tablet path that cannot be created locally because the tablet changed under the copy (a
/// file became a folder) is a mismatch for that path; the backup goes on.
#[tokio::test]
async fn a_local_name_conflict_is_a_mismatch_and_the_backup_goes_on() {
    let rig = rig().await;
    let hash = "0".repeat(64);
    // etc/hosts is the first file in path order; once it is copied, the tablet turns it into a
    // folder holding x, which the (tampered) manifest also lists.
    rig.fixture
        .tamper_manifest(format!("{hash}  etc/hosts/x\n").as_bytes(), 0);
    let swapped = AtomicBool::new(false);
    let hosts = rig.tree.path().join("etc/hosts");
    let size = std::fs::metadata(&hosts).unwrap().len();
    let dest = rig.dest.path();
    // Many files are copied at once: the swap waits until the local copy of etc/hosts is whole.
    let local_hosts_copied = || {
        std::fs::read_dir(dest)
            .ok()
            .and_then(|mut dirs| dirs.next())
            .and_then(Result::ok)
            .and_then(|dir| std::fs::metadata(dir.path().join("files/etc/hosts")).ok())
            .is_some_and(|meta| meta.is_file() && meta.len() == size)
    };
    let on_progress = |p: BackupProgress| {
        if p.phase == BackupPhase::Copying
            && local_hosts_copied()
            && !swapped.swap(true, Ordering::SeqCst)
        {
            std::fs::remove_file(&hosts).unwrap();
            std::fs::create_dir(&hosts).unwrap();
            std::fs::write(hosts.join("x"), b"now a folder\n").unwrap();
        }
    };
    let receipt = backup(
        &rig.session,
        &rig.plan(),
        &on_progress,
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert!(swapped.load(Ordering::SeqCst));
    assert!(!receipt.verified);
    assert_eq!(receipt.mismatches, vec!["etc/hosts/x".to_owned()]);
    assert_eq!(
        receipt.files, FILES as u64,
        "etc/hosts itself was copied before the swap"
    );
    assert!(
        only_backup(rig.dest.path())
            .join("files/etc/hosts")
            .is_file()
    );
    assert_eq!(rig.fixture.write_attempts(), 0);
}

/// A name the destination's filesystem refuses stops the backup, and the error says which name
/// and why. Here the full local path passes the system's 4096-byte limit, while the tablet's own
/// path does not.
#[tokio::test]
async fn a_name_the_destination_refuses_stops_the_backup_and_says_which() {
    let rig = rig().await;
    let long = format!("home/root/{}", vec!["a".repeat(200); 14].join("/"));
    let file = rig.tree.path().join(&long);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, b"deep\n").unwrap();
    let deep_dest = rig.dest.path().join(vec!["b".repeat(200); 9].join("/"));
    let plan = BackupPlan {
        dest_root: deep_dest.clone(),
        set: BackupSet::bundled(),
    };
    let err = backup(&rig.session, &plan, &ignore, CancellationToken::new())
        .await
        .err()
        .unwrap();
    match &err {
        DeviceError::Io(e) => {
            assert_eq!(e.kind(), std::io::ErrorKind::InvalidFilename, "{e}");
            let text = e.to_string();
            assert!(text.contains(&format!("\"{long}\"")), "{text}");
            assert!(text.to_lowercase().contains("name too long"), "{text}");
        }
        other => panic!("expected an I/O error, got {other:?}"),
    }
    assert!(
        !err.to_string().contains("home/root"),
        "the error's own text names no path"
    );
    let debug = format!("{err:?}");
    assert!(
        !debug.contains("home/root") && !debug.contains("aaaa"),
        "Debug names no path: {debug}"
    );
    assert!(
        debug.contains("InvalidFilename"),
        "Debug keeps the reason: {debug}"
    );
    let dir = only_backup(&deep_dest);
    assert!(dir.join("INCOMPLETE").exists());
    assert!(!dir.join("receipt.toml").exists());
    assert_eq!(rig.fixture.write_attempts(), 0);
}

/// BusyBox `du` counts allocated blocks, so a sparse file adds almost nothing to the estimate,
/// yet SFTP copies every byte of it. The second check, against the sizes the tablet reports for
/// the listed files, stops the backup before any file is copied. (The sparse file appears after
/// the tablet hashed, so the fixture never reads its 8 TiB; the manifest lists it.)
#[tokio::test]
async fn files_larger_than_the_free_space_stop_the_backup_before_any_copy() {
    let rig = rig().await;
    let hash = "0".repeat(64);
    rig.fixture
        .tamper_manifest(format!("{hash}  home/root/huge.img\n").as_bytes(), 0);
    let made = AtomicBool::new(false);
    let huge = rig.tree.path().join("home/root/huge.img");
    // Safety net: should the check ever be missing, the copy stops at 64 MiB instead of filling
    // the test machine's disk (the test then fails: Interrupted, not NoSpace).
    let stop = CancellationToken::new();
    let dest = rig.dest.path();
    let on_progress = |p: BackupProgress| {
        if p.phase == BackupPhase::Copying {
            // Progress is capped at the (tiny) estimate, so the net looks at the copy itself.
            let copied = std::fs::read_dir(dest)
                .ok()
                .and_then(|mut dirs| dirs.next())
                .and_then(Result::ok)
                .and_then(|dir| std::fs::metadata(dir.path().join("files/home/root/huge.img")).ok())
                .map_or(0, |meta| meta.len());
            if copied > 64 << 20 {
                stop.cancel();
            }
        }
        // The first Hashing report past 0: the manifest is in, the size pass has not started.
        let hashed = p.phase == BackupPhase::Hashing && p.done_bytes > 0;
        if hashed && !made.swap(true, Ordering::SeqCst) {
            let file = std::fs::File::create(&huge).unwrap();
            file.set_len(8 << 40).unwrap();
            assert!(file.metadata().unwrap().blocks() < 64, "the file is sparse");
        }
    };
    match backup(&rig.session, &rig.plan(), &on_progress, stop.clone()).await {
        Err(DeviceError::NoSpace { need, have }) => {
            assert!(need >= 8 << 40 && have < need, "need {need}, have {have}")
        }
        other => panic!("expected NoSpace, got {other:?}"),
    }
    assert!(made.load(Ordering::SeqCst));
    let dir = only_backup(rig.dest.path());
    assert!(!dir.join("files").exists(), "nothing was copied");
    assert!(dir.join("INCOMPLETE").exists());
    assert!(!dir.join("receipt.toml").exists());
    assert_eq!(rig.fixture.write_attempts(), 0);
}

/// A unit file and a link with a systemd-escaped name (`\x2d`) under the roots, backed up from
/// the manifest as BusyBox (raw) or GNU coreutils (escaped) prints it.
async fn backslash_names_are_backed_up(gnu: bool) {
    const UNIT: &str = "etc/systemd/system/dev-x\\x2dy.service";
    const UNIT_LINK: &str = "etc/systemd/system/multi-user.target.wants/dev-x\\x2dy.service";
    let rig = rig().await;
    std::fs::write(
        rig.tree.path().join(UNIT),
        b"[Unit]\nDescription=synthetic\n",
    )
    .unwrap();
    std::os::unix::fs::symlink("../dev-x\\x2dy.service", rig.tree.path().join(UNIT_LINK)).unwrap();
    if gnu {
        rig.fixture.escape_names_like_gnu();
    }
    let receipt = backup(&rig.session, &rig.plan(), &ignore, CancellationToken::new())
        .await
        .unwrap();
    assert!(receipt.verified, "{:?}", receipt.mismatches);
    assert_eq!(receipt.files, FILES as u64 + 1);
    let dir = only_backup(rig.dest.path());
    assert_eq!(
        std::fs::read(dir.join("files").join(UNIT)).unwrap(),
        std::fs::read(rig.tree.path().join(UNIT)).unwrap()
    );
    let tsv = std::fs::read_to_string(dir.join("manifest.tsv")).unwrap();
    assert!(tsv.contains(&format!("\t{UNIT}\n")), "{tsv}");
    assert!(
        tsv.contains(&format!("\t{UNIT_LINK}\t../dev-x\\x2dy.service\n")),
        "{tsv}"
    );
    assert_eq!(rig.fixture.write_attempts(), 0);
}

#[tokio::test]
async fn backslash_names_are_backed_up_from_busybox_output() {
    backslash_names_are_backed_up(false).await;
}

#[tokio::test]
async fn backslash_names_are_backed_up_from_gnu_output() {
    backslash_names_are_backed_up(true).await;
}

/// The tablet stops in the middle of the manifest (`stall_manifest`): part of the output has
/// arrived, then nothing. `cut` then interrupts the running command. The backup ends
/// `Interrupted` and keeps what the tablet sent, marked incomplete.
async fn cut_mid_manifest(cut: Cut) {
    const PART: usize = 100;
    let rig = rig().await;
    rig.fixture.stall_manifest(PART);
    let cancel = CancellationToken::new();
    let dest = rig.dest.path();
    let partial = || {
        std::fs::read_dir(dest)
            .ok()
            .and_then(|mut dirs| dirs.next())
            .and_then(Result::ok)
            .and_then(|dir| std::fs::metadata(dir.path().join("manifest-tablet.txt")).ok())
            .map_or(0, |meta| meta.len())
    };
    let watch = async {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while partial() < PART as u64 {
            assert!(
                std::time::Instant::now() < deadline,
                "the partial manifest never arrived"
            );
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        match cut {
            Cut::Cancel => cancel.cancel(),
            Cut::Connection => rig.fixture.drop_connections(),
        }
    };
    let plan = rig.plan();
    let (result, ()) = tokio::join!(backup(&rig.session, &plan, &ignore, cancel.clone()), watch);
    let err = result.err().unwrap();
    assert!(matches!(err, DeviceError::Interrupted), "got {err}");
    let dir = only_backup(dest);
    assert!(dir.join("INCOMPLETE").exists());
    assert!(!dir.join("receipt.toml").exists());
    assert!(!dir.join("files").exists(), "nothing was copied");
    assert_eq!(
        std::fs::metadata(dir.join("manifest-tablet.txt"))
            .unwrap()
            .len(),
        PART as u64,
        "the manifest is kept as far as it came"
    );
    assert!(!list_backups(dest)[0].verified);
    assert_eq!(rig.fixture.write_attempts(), 0);
}

#[tokio::test]
async fn a_cancel_in_the_middle_of_the_manifest_leaves_the_backup_incomplete() {
    cut_mid_manifest(Cut::Cancel).await;
}

#[tokio::test]
async fn a_connection_lost_in_the_middle_of_the_manifest_leaves_the_backup_incomplete() {
    cut_mid_manifest(Cut::Connection).await;
}

/// After the tablet hashed, Paperline asks it for the size of every listed file (the second
/// space check). Progress keeps moving through that pass: Hashing reaches half the estimate when
/// the manifest is in, then climbs to the estimate as the sizes come back.
#[tokio::test]
async fn progress_moves_while_the_file_sizes_are_read() {
    let rig = rig().await;
    for n in 0..300 {
        std::fs::write(rig.tree.path().join(format!("home/root/n{n:03}.txt")), b"x").unwrap();
    }
    let events = Mutex::new(Vec::new());
    let record = |p: BackupProgress| events.lock().unwrap().push(p);
    let receipt = backup(&rig.session, &rig.plan(), &record, CancellationToken::new())
        .await
        .unwrap();
    assert!(receipt.verified, "{:?}", receipt.mismatches);
    let hashing: Vec<(u64, u64)> = events
        .into_inner()
        .unwrap()
        .into_iter()
        .filter(|p| p.phase == BackupPhase::Hashing)
        .map(|p| (p.done_bytes, p.total_bytes))
        .collect();
    let total = hashing[0].1;
    assert!(hashing.windows(2).all(|w| w[0].0 <= w[1].0), "{hashing:?}");
    assert_eq!(hashing.last(), Some(&(total, total)));
    let during = hashing
        .iter()
        .filter(|(done, _)| *done > total / 2 && *done < total)
        .count();
    assert!(
        during >= 10,
        "progress stood still during the size pass: {hashing:?}"
    );
    assert_eq!(rig.fixture.write_attempts(), 0);
}

/// A file far larger than one SSH data message (32 KiB) and than the copy buffer (256 KiB): its
/// SFTP read replies are reassembled from many messages, and the copy takes many buffers. It is
/// copied byte for byte and verified.
#[tokio::test]
async fn a_file_of_many_ssh_messages_is_copied_and_verified() {
    const BIG: &str = "home/root/.local/share/remarkable/xochitl/big.pdf";
    const SIZE: usize = 3 << 20;
    let rig = rig().await;
    let bytes: Vec<u8> = (0..SIZE).map(|i| (i * 31 % 251) as u8).collect();
    std::fs::write(rig.tree.path().join(BIG), &bytes).unwrap();
    let receipt = backup(&rig.session, &rig.plan(), &ignore, CancellationToken::new())
        .await
        .unwrap();
    assert!(receipt.verified, "{:?}", receipt.mismatches);
    assert_eq!(receipt.files, FILES as u64 + 1);
    let copy = only_backup(rig.dest.path()).join("files").join(BIG);
    assert_eq!(std::fs::read(copy).unwrap(), bytes);
    assert_eq!(rig.fixture.write_attempts(), 0);
}

/// Many small files are copied several at once, never more than the copy's bound (16), and the
/// files open at once never hold more than the read-ahead budget (4 MiB) between them, over a
/// fixture with a round trip of 10 ms, where waiting for one file at a time would show. Six
/// 1.5 MiB files would be open together without the budget; each still shares it with small ones.
/// Every file verifies.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn files_are_copied_several_at_once_within_their_bounds() {
    const COPY_IN_FLIGHT: u32 = 16;
    const READ_AHEAD: u64 = 4 << 20;
    const LARGE: usize = 3 << 19;
    let tree = tempfile::tempdir().unwrap();
    tablet_tree(tree.path(), DOCS, 21).unwrap();
    let folder = tree.path().join("home/root/many");
    std::fs::create_dir_all(&folder).unwrap();
    // The large files first in path order, so they are asked for together.
    for n in 0..6u32 {
        std::fs::write(folder.join(format!("a{n}")), vec![n as u8; LARGE]).unwrap();
    }
    for n in 0..120u32 {
        std::fs::write(folder.join(format!("s{n:03}")), n.to_le_bytes().repeat(256)).unwrap();
    }
    let fixture =
        SshFixture::start_with_latency(tree.path(), PASSWORD, std::time::Duration::from_millis(5))
            .await;
    let session = SshSession::connect(
        &cfg(&fixture, Some(fixture.fingerprint())),
        &secret(PASSWORD),
    )
    .await
    .unwrap();
    let dest = tempfile::tempdir().unwrap();
    let plan = BackupPlan {
        dest_root: dest.path().to_path_buf(),
        set: BackupSet::bundled(),
    };
    let receipt = backup(&session, &plan, &ignore, CancellationToken::new())
        .await
        .unwrap();
    assert!(receipt.verified, "{:?}", receipt.mismatches);
    assert_eq!(receipt.files, FILES as u64 + 126);
    let (peak, bytes) = (fixture.peak_open_files(), fixture.peak_open_bytes());
    assert!(
        (2..=COPY_IN_FLIGHT).contains(&peak),
        "{peak} files open at once"
    );
    assert!(
        bytes >= 2 * LARGE as u64 && bytes <= READ_AHEAD,
        "{bytes} bytes open at once"
    );
    assert_eq!(fixture.write_attempts(), 0);
}

/// A tablet that refuses a command makes `estimate` fail with a refusal naming the template, not
/// with invalid data the user cannot act on.
#[tokio::test]
async fn estimate_reports_a_refused_command_by_template() {
    let rig = rig().await;
    rig.fixture.refuse_commands();
    let err = estimate(&rig.session, &BackupSet::bundled())
        .await
        .err()
        .unwrap();
    assert!(
        matches!(
            err,
            DeviceError::Refused {
                template: "backup-size"
            }
        ),
        "got {err}"
    );
    assert_eq!(rig.fixture.write_attempts(), 0);
}

/// A refusal before anything is created (the model read, or the size report once the model is
/// known) stops the backup with that refusal and leaves the destination empty.
#[tokio::test]
async fn a_refusal_before_the_backup_starts_creates_nothing() {
    for model_known in [false, true] {
        let rig = rig().await;
        if model_known {
            rig.session.info().await.unwrap();
        }
        rig.fixture.refuse_commands();
        let err = backup(&rig.session, &rig.plan(), &ignore, CancellationToken::new())
            .await
            .err()
            .unwrap();
        let expected = if model_known { "backup-size" } else { "model" };
        assert!(
            matches!(err, DeviceError::Refused { template } if template == expected),
            "model known {model_known}: got {err}"
        );
        assert_eq!(
            std::fs::read_dir(rig.dest.path()).unwrap().count(),
            0,
            "nothing is created"
        );
        assert_eq!(rig.fixture.write_attempts(), 0);
    }
}

/// A refusal once the backup folder exists stops the backup with the refusal; the folder keeps
/// `INCOMPLETE`, has no receipt and lists as unverified.
#[tokio::test]
async fn a_refusal_while_hashing_stops_the_backup_and_names_the_template() {
    let rig = rig().await;
    let fired = AtomicBool::new(false);
    let on_progress = |p: BackupProgress| {
        if p.phase == BackupPhase::Hashing && !fired.swap(true, Ordering::SeqCst) {
            rig.fixture.refuse_commands();
        }
    };
    let err = backup(
        &rig.session,
        &rig.plan(),
        &on_progress,
        CancellationToken::new(),
    )
    .await
    .err()
    .unwrap();
    assert!(fired.load(Ordering::SeqCst), "the trigger never fired");
    assert!(
        matches!(
            err,
            DeviceError::Refused {
                template: "backup-manifest"
            }
        ),
        "got {err}"
    );
    let dir = only_backup(rig.dest.path());
    assert!(dir.join("INCOMPLETE").exists());
    assert!(!dir.join("receipt.toml").exists());
    let listed = list_backups(rig.dest.path());
    assert_eq!((listed.len(), listed[0].verified), (1, false));
    assert_eq!(rig.fixture.write_attempts(), 0);
}
