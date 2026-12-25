// SPDX-License-Identifier: AGPL-3.0-or-later
//! Tablet information over the in-process fixture: every model string, both version sources,
//! missing and hostile device files, failures, and log content. Every test ends by checking that
//! the fixture saw no write attempt.

mod support;

use pl_device::error::DeviceError;
use pl_device::ssh::{SshSession, TabletInfo, TabletModel};
use pl_testkit::ssh::{SshFixture, tablet_tree};
use support::{LogBuf, PASSWORD, cfg, secret};

const READ_MODEL: &str = "cat /sys/devices/soc0/machine";
const READ_OS_RELEASE: &str = "cat /etc/os-release";
const READ_VERSION: &str = "cat /etc/version";

async fn rig() -> (tempfile::TempDir, SshFixture) {
    let tree = tempfile::tempdir().unwrap();
    tablet_tree(tree.path(), 1, 17).unwrap();
    let fixture = SshFixture::start(tree.path(), PASSWORD).await;
    (tree, fixture)
}

async fn connect(fixture: &SshFixture) -> SshSession {
    SshSession::connect(
        &cfg(fixture, Some(fixture.fingerprint())),
        &secret(PASSWORD),
    )
    .await
    .unwrap()
}

/// A fresh session (the per-session cache would hide file changes), its info, closed again.
async fn read_info(fixture: &SshFixture) -> TabletInfo {
    let session = connect(fixture).await;
    let info = session.info().await.unwrap();
    session.close().await;
    info
}

#[tokio::test]
async fn an_rm2_reports_its_model_and_release_version() {
    let (_tree, fixture) = rig().await;
    let info = read_info(&fixture).await;
    assert_eq!(info.model, TabletModel::Rm2);
    assert_eq!(info.software, "3.29.1.0");
    assert!(info.read_ms > 1_700_000_000_000);
    let log = fixture.exec_log();
    assert!(log.iter().any(|c| c == READ_OS_RELEASE));
    assert!(
        !log.iter().any(|c| c == READ_VERSION),
        "the build stamp is only a fallback"
    );
    assert_eq!(fixture.write_attempts(), 0);
}

#[tokio::test]
async fn each_model_string_maps_to_its_model() {
    let (tree, fixture) = rig().await;
    for (machine, model) in [
        ("reMarkable 1.0\n", TabletModel::Rm1),
        ("reMarkable Prototype 1\n", TabletModel::Rm1),
        ("reMarkable 2.0\n", TabletModel::Rm2),
        ("reMarkable Ferrari\n", TabletModel::PaperPro),
        ("reMarkable Chiappa\n", TabletModel::PaperProMove),
        (
            "reMarkable 9.0\n",
            TabletModel::Unknown("reMarkable 9.0".to_owned()),
        ),
    ] {
        std::fs::write(tree.path().join("sys/devices/soc0/machine"), machine).unwrap();
        assert_eq!(read_info(&fixture).await.model, model, "{machine:?}");
    }
    assert_eq!(fixture.write_attempts(), 0);
}

#[tokio::test]
async fn without_a_release_version_the_build_stamp_is_used() {
    let (tree, fixture) = rig().await;
    std::fs::remove_file(tree.path().join("etc/os-release")).unwrap();
    assert_eq!(read_info(&fixture).await.software, "20261101120000");
    std::fs::write(
        tree.path().join("etc/os-release"),
        "ID=codex\nVERSION_ID=3\n",
    )
    .unwrap();
    assert_eq!(
        read_info(&fixture).await.software,
        "20261101120000",
        "os-release without IMG_VERSION"
    );
    assert_eq!(fixture.write_attempts(), 0);
}

#[tokio::test]
async fn missing_device_files_are_unknown_not_errors() {
    let (tree, fixture) = rig().await;
    for file in ["sys/devices/soc0/machine", "etc/os-release", "etc/version"] {
        std::fs::remove_file(tree.path().join(file)).unwrap();
    }
    let info = read_info(&fixture).await;
    assert_eq!(info.model, TabletModel::Unknown(String::new()));
    assert_eq!(info.software, "");
    assert_eq!(
        fixture.exec_log(),
        [READ_MODEL, READ_OS_RELEASE, READ_VERSION],
        "each file is read once, in this order; nothing is retried"
    );
    assert_eq!(fixture.write_attempts(), 0);
}

#[tokio::test]
async fn hostile_device_files_are_cleaned_and_capped() {
    let (tree, fixture) = rig().await;
    let machine = tree.path().join("sys/devices/soc0/machine");
    std::fs::write(&machine, b"reMarkable \x1b[2J\x07 2.0\0\n").unwrap();
    assert_eq!(
        read_info(&fixture).await.model,
        TabletModel::Unknown("reMarkable 2J 2.0".to_owned())
    );
    // Markup and quotes never survive: only letters, digits, space and `._()+-` are kept.
    std::fs::write(&machine, "<b>reMarkable</b> & \"9\" 'x' `y`\n").unwrap();
    assert_eq!(
        read_info(&fixture).await.model,
        TabletModel::Unknown("breMarkableb  9 x y".to_owned())
    );
    std::fs::write(&machine, vec![b'A'; 300]).unwrap();
    assert_eq!(
        read_info(&fixture).await.model,
        TabletModel::Unknown(String::new()),
        "over the 256-byte cap"
    );
    let release = tree.path().join("etc/os-release");
    std::fs::write(&release, format!("IMG_VERSION=\"{}\"\n", "9".repeat(100))).unwrap();
    assert_eq!(read_info(&fixture).await.software, "9".repeat(64));
    std::fs::write(
        &release,
        format!("IMG_VERSION=\"3\"\n{}\n", "#".repeat(20 * 1024)),
    )
    .unwrap();
    assert_eq!(
        read_info(&fixture).await.software,
        "20261101120000",
        "over the 16 KiB cap: fallback"
    );
    std::fs::write(&release, "ID=codex\n").unwrap();
    std::fs::write(
        tree.path().join("etc/version"),
        format!("2026\x1b[31m{}\n", "1".repeat(300)),
    )
    .unwrap();
    assert_eq!(
        read_info(&fixture).await.software,
        "",
        "build stamp over the 256-byte cap"
    );
    std::fs::write(tree.path().join("etc/version"), "\x1b[31m2026\x07 11\r\n").unwrap();
    assert_eq!(read_info(&fixture).await.software, "31m2026 11");
    std::fs::write(&release, "IMG_VERSION=\"<img src=x onerror=y>3.29&amp;\"\n").unwrap();
    assert_eq!(
        read_info(&fixture).await.software,
        "img srcx onerrory3.29amp"
    );
    assert_eq!(fixture.write_attempts(), 0);
}

/// A lost connection is an error, not an unknown model: only a missing or oversized device file
/// counts as "not known".
#[tokio::test]
async fn a_lost_connection_is_interrupted_not_unknown() {
    let (_tree, fixture) = rig().await;
    let session = connect(&fixture).await;
    fixture.drop_connections();
    let err = session.info().await.err().unwrap();
    assert!(matches!(err, DeviceError::Interrupted), "got {err}");
    assert_eq!(fixture.write_attempts(), 0);
}

/// A tablet that refuses to run a command is an error naming the template, not an unknown
/// value: no later command would run either. Nothing more is asked once one is refused, and the
/// error text carries nothing from the tablet.
#[tokio::test]
async fn a_refused_command_is_an_error_not_unknown() {
    let (_tree, fixture) = rig().await;
    let session = connect(&fixture).await;
    fixture.refuse_commands();
    let err = session.info().await.err().unwrap();
    assert!(
        matches!(err, DeviceError::Refused { template: "model" }),
        "got {err}"
    );
    assert_eq!(err.to_string(), "the tablet refused the command model");
    assert_eq!(fixture.exec_log(), [READ_MODEL]);
    session.close().await;
    assert_eq!(fixture.write_attempts(), 0);
}

#[tokio::test]
async fn reading_info_logs_template_names_only() {
    let buf = LogBuf::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(buf.clone())
        .with_ansi(false)
        .with_max_level(tracing::Level::TRACE)
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let (tree, fixture) = rig().await;
    read_info(&fixture).await;
    // The fallback path too: an unknown model, no os-release, the build stamp.
    std::fs::write(
        tree.path().join("sys/devices/soc0/machine"),
        "reMarkable 9.0\n",
    )
    .unwrap();
    std::fs::remove_file(tree.path().join("etc/os-release")).unwrap();
    read_info(&fixture).await;

    let log = String::from_utf8(buf.0.lock().unwrap().clone()).unwrap();
    assert!(
        log.contains("os-release") && log.contains("exit=0") && log.contains("exit=1"),
        "{log}"
    );
    for canary in [
        "3.29.1.0",
        "IMG_VERSION",
        "reMarkable 2.0",
        "reMarkable 9.0",
        "20261101120000",
        "codex",
        "/etc/os-release",
        "/etc/version",
        "/sys/devices",
    ] {
        assert!(!log.contains(canary), "log leaks {canary:?}: {log}");
    }
    assert_eq!(fixture.write_attempts(), 0);
}
