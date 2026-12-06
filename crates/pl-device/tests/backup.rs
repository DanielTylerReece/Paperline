// SPDX-License-Identifier: AGPL-3.0-or-later
//! Tablet backup against the in-process fixture: a verified backup, a file that changes during
//! the copy, a lost connection, a cancel, a hostile manifest, a tablet that cannot hash every
//! file, a foreign backup set, retention and log content. Every test ends by checking that the
//! fixture saw no write attempt.

mod support;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use pl_device::backup::{
    BackupPhase, BackupPlan, BackupProgress, BackupSet, backup, estimate, list_backups,
};
use pl_device::error::DeviceError;
use pl_device::ssh::SshSession;
use pl_testkit::ssh::{SshFixture, tablet_tree};
use support::{LogBuf, PASSWORD, cfg, secret};
use tokio_util::sync::CancellationToken;

const DOCS: u32 = 2;
/// Regular files `tablet_tree` puts inside the bundled roots (its doc comment: 9 + 3 × docs).
const FILES: usize = 9 + 3 * DOCS as usize;
const ROOTS: [&str; 3] = ["home/root", "etc", "usr/local"];
const CHANGED: &str = "home/root/.config/remarkable/xochitl.conf";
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
    let expected: u64 = ROOTS
        .iter()
        .map(|root| {
            let bytes: u64 = files
                .iter()
                .filter(|(path, _)| path.starts_with(&format!("{root}/")))
                .map(|(_, bytes)| bytes.len() as u64)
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

    // Progress: Hashing, then Copying, then Verifying, ending at 100 %.
    let events = events.into_inner().unwrap();
    let rank = |p: &BackupProgress| match p.phase {
        BackupPhase::Hashing => 0,
        BackupPhase::Copying => 1,
        BackupPhase::Verifying => 2,
    };
    assert!(
        events.windows(2).all(|w| rank(&w[0]) <= rank(&w[1])),
        "{events:?}"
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

#[tokio::test]
async fn a_file_changed_during_the_copy_is_a_mismatch_and_not_verified() {
    let rig = rig().await;
    let changed = AtomicBool::new(false);
    let target = rig.tree.path().join(CHANGED);
    let on_progress = |p: BackupProgress| {
        if p.phase == BackupPhase::Copying && !changed.swap(true, Ordering::SeqCst) {
            std::fs::write(&target, b"[General]\nChangedDuringCopy=true\n").unwrap();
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
    assert_eq!(receipt.mismatches, vec![CHANGED.to_owned()]);
    assert_eq!(
        receipt.files, FILES as u64,
        "the changed file is still copied"
    );
    let dir = only_backup(rig.dest.path());
    assert!(
        !dir.join("INCOMPLETE").exists(),
        "finished, only not verified"
    );
    assert!(
        std::fs::read_to_string(dir.join("receipt.toml"))
            .unwrap()
            .contains("verified = false")
    );
    let listed = list_backups(rig.dest.path());
    assert_eq!((listed.len(), listed[0].verified), (1, false));
    assert_eq!(rig.fixture.write_attempts(), 0);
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
        format!("{hash}  home/root/back\\slash\n"),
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
    // A sparse 8 TiB file: the tablet's size report counts it, no test disk has 1.2 times that
    // free, and nothing ever reads it (the refusal comes before the tablet hashes anything).
    let huge = std::fs::File::create(rig.tree.path().join("home/root/huge.img")).unwrap();
    huge.set_len(8 << 40).unwrap();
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

#[tokio::test]
async fn a_file_that_grows_during_its_copy_is_cut_one_byte_past_its_size() {
    const BIG: &str = "home/root/big.bin";
    const SIZE: usize = 5 << 20;
    let rig = rig().await;
    std::fs::write(rig.tree.path().join(BIG), vec![7u8; SIZE]).unwrap();
    // The files before it in path order hold well under 4 MiB, so the first periodic report
    // (every 4 MiB) comes while this one is half copied: it grows by 1 MiB at that moment.
    let grown = AtomicBool::new(false);
    let target = rig.tree.path().join(BIG);
    let on_progress = |p: BackupProgress| {
        if p.phase == BackupPhase::Copying
            && p.done_bytes >= 4 << 20
            && !grown.swap(true, Ordering::SeqCst)
        {
            use std::io::Write as _;
            let mut file = std::fs::OpenOptions::new()
                .append(true)
                .open(&target)
                .unwrap();
            file.write_all(&vec![8u8; 1 << 20]).unwrap();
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
    assert!(grown.load(Ordering::SeqCst), "the file was grown mid-copy");
    assert!(!receipt.verified);
    assert_eq!(receipt.mismatches, vec![BIG.to_owned()]);
    assert_eq!(
        receipt.files, FILES as u64,
        "every other file is copied; the grown one is not counted"
    );
    let copy = only_backup(rig.dest.path()).join("files").join(BIG);
    assert_eq!(
        std::fs::metadata(&copy).unwrap().len(),
        SIZE as u64 + 1,
        "cut one byte past its size"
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
