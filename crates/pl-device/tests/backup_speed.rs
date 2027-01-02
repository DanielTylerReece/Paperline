// SPDX-License-Identifier: AGPL-3.0-or-later
//! Copy speed of a backup over an artificial round trip (Task G45). The fixture delays every
//! byte by 15 ms each way (`SshFixture::start_with_latency`), a 30 ms round trip as over Wi-Fi,
//! and each case times the copy phase alone: from the first `Copying` report to the first
//! `Verifying` report. Measurements, not checks (the figures depend on the machine), so they are
//! ignored by default. Run them in release, one at a time:
//!
//! `cargo nextest run -p pl-device --release --run-ignored only --no-capture --test-threads 1 --test backup_speed`
//!
//! Each prints one line: files per second for 1,000 small files, MiB per second for one large
//! file.

mod support;

use std::sync::Mutex;
use std::time::{Duration, Instant};

use pl_device::backup::{BackupPhase, BackupPlan, BackupProgress, BackupSet, backup};
use pl_device::ssh::SshSession;
use pl_testkit::ssh::{SshFixture, tablet_tree};
use support::{PASSWORD, cfg, secret};
use tokio_util::sync::CancellationToken;

/// Half the round trip.
const ONE_WAY: Duration = Duration::from_millis(15);
/// Where the measured files go: the tablet's document folder.
const STORE: &str = "home/root/.local/share/remarkable/xochitl/speed";

/// Backs up `tree` through a fixture with `ONE_WAY` latency; returns the copy phase's duration
/// and the receipt's file count and bytes.
async fn timed_copy(tree: &std::path::Path) -> (Duration, u64, u64) {
    let fixture = SshFixture::start_with_latency(tree, PASSWORD, ONE_WAY).await;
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
    let marks: Mutex<(Option<Instant>, Option<Instant>)> = Mutex::new((None, None));
    let on_progress = |p: BackupProgress| {
        let mut marks = marks.lock().unwrap();
        match p.phase {
            BackupPhase::Copying if marks.0.is_none() => marks.0 = Some(Instant::now()),
            BackupPhase::Verifying if marks.1.is_none() => marks.1 = Some(Instant::now()),
            _ => {}
        }
    };
    let receipt = backup(&session, &plan, &on_progress, CancellationToken::new())
        .await
        .unwrap();
    assert!(receipt.verified, "{:?}", receipt.mismatches);
    assert_eq!(fixture.write_attempts(), 0);
    let (start, end) = marks.into_inner().unwrap();
    (end.unwrap() - start.unwrap(), receipt.files, receipt.bytes)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "measurement: copy speed of small files over a 30 ms round trip; see the file comment"]
async fn small_files_per_second_over_a_30_ms_round_trip() {
    let tree = tempfile::tempdir().unwrap();
    tablet_tree(tree.path(), 0, 3).unwrap();
    std::fs::create_dir_all(tree.path().join(STORE)).unwrap();
    // 1,000 files of 4 KiB each (most of a tablet's files are small: page files, thumbnails,
    // metadata), each different.
    for n in 0..1_000u32 {
        let bytes: Vec<u8> = (0..4096u32)
            .map(|i| (i ^ n.wrapping_mul(2654435761)) as u8)
            .collect();
        std::fs::write(tree.path().join(format!("{STORE}/f{n:04}.rm")), bytes).unwrap();
    }
    let (took, files, bytes) = timed_copy(tree.path()).await;
    println!(
        "small files: {files} files ({bytes} bytes) copied in {:.2} s = {:.1} files/s",
        took.as_secs_f64(),
        files as f64 / took.as_secs_f64()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "measurement: copy speed of one large file over a 30 ms round trip; see the file comment"]
async fn large_file_mib_per_second_over_a_30_ms_round_trip() {
    const LARGE: usize = 64 << 20;
    let tree = tempfile::tempdir().unwrap();
    tablet_tree(tree.path(), 0, 3).unwrap();
    std::fs::create_dir_all(tree.path().join(STORE)).unwrap();
    let bytes: Vec<u8> = (0..LARGE).map(|i| (i * 31 % 251) as u8).collect();
    std::fs::write(tree.path().join(format!("{STORE}/large.pdf")), bytes).unwrap();
    let (took, files, bytes) = timed_copy(tree.path()).await;
    println!(
        "large file: {files} files ({bytes} bytes) copied in {:.2} s = {:.1} MiB/s",
        took.as_secs_f64(),
        bytes as f64 / f64::from(1 << 20) / took.as_secs_f64()
    );
}
