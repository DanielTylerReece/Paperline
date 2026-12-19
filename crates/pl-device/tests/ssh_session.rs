// SPDX-License-Identifier: AGPL-3.0-or-later
//! `SshSession` against the in-process fixture. Every test ends by checking that the fixture
//! saw no write attempt.

mod support;

use pl_device::error::DeviceError;
use pl_device::ssh::{SshConfig, SshSession};
use pl_testkit::ssh::{SshFixture, tablet_tree};
use support::{LogBuf, PASSWORD, cfg, secret};

async fn rig() -> (tempfile::TempDir, SshFixture) {
    let tree = tempfile::tempdir().unwrap();
    tablet_tree(tree.path(), 2, 11).unwrap();
    let fixture = SshFixture::start(tree.path(), PASSWORD).await;
    (tree, fixture)
}

#[tokio::test]
async fn peek_returns_the_fingerprint_without_authenticating() {
    let (_tree, fixture) = rig().await;
    let fingerprint = SshSession::peek_host_key(&cfg(&fixture, None))
        .await
        .unwrap();
    assert!(fingerprint.starts_with("SHA256:"));
    assert_eq!(fingerprint, fixture.fingerprint());
    assert_eq!(fixture.auth_attempts(), 0);
    assert_eq!(fixture.write_attempts(), 0);
}

#[tokio::test]
async fn connect_refuses_an_unknown_host_key_before_sending_the_password() {
    let (_tree, fixture) = rig().await;
    let err = SshSession::connect(&cfg(&fixture, None), &secret(PASSWORD))
        .await
        .err()
        .unwrap();
    match err {
        DeviceError::HostKeyUnknown { fingerprint } => {
            assert_eq!(fingerprint, fixture.fingerprint())
        }
        other => panic!("expected HostKeyUnknown, got {other}"),
    }
    assert_eq!(
        fixture.auth_attempts(),
        0,
        "no password may reach an unconfirmed host"
    );
    assert_eq!(fixture.write_attempts(), 0);
}

#[tokio::test]
async fn connect_refuses_a_changed_host_key_before_sending_the_password() {
    let (_tree, fixture) = rig().await;
    let stored = "SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA".to_owned();
    let err = SshSession::connect(&cfg(&fixture, Some(stored.clone())), &secret(PASSWORD))
        .await
        .err()
        .unwrap();
    match err {
        DeviceError::HostKeyChanged { expected, found } => {
            assert_eq!(expected, stored);
            assert_eq!(found, fixture.fingerprint());
        }
        other => panic!("expected HostKeyChanged, got {other}"),
    }
    assert_eq!(fixture.auth_attempts(), 0);
    assert_eq!(fixture.write_attempts(), 0);
}

/// Research note R6: the tablet's host key regenerates on every software update. A changed key is refused on
/// every attempt, with both fingerprints, until the caller passes the new fingerprint: the one
/// the user confirmed. Nothing is learned or accepted silently.
#[tokio::test]
async fn a_changed_key_is_refused_until_the_new_one_is_confirmed() {
    let tree = tempfile::tempdir().unwrap();
    tablet_tree(tree.path(), 1, 13).unwrap();
    let before = SshFixture::start(tree.path(), PASSWORD).await;
    let old = before.fingerprint();
    let session = SshSession::connect(&cfg(&before, Some(old.clone())), &secret(PASSWORD))
        .await
        .unwrap();
    session.close().await;
    drop(before);

    // The "updated" tablet: the same files, a freshly generated host key.
    let after = SshFixture::start(tree.path(), PASSWORD).await;
    let new = after.fingerprint();
    assert_ne!(old, new);
    for _ in 0..2 {
        match SshSession::connect(&cfg(&after, Some(old.clone())), &secret(PASSWORD))
            .await
            .err()
            .unwrap()
        {
            DeviceError::HostKeyChanged { expected, found } => {
                assert_eq!(expected, old);
                assert_eq!(found, new);
            }
            other => panic!("expected HostKeyChanged, got {other}"),
        }
    }
    assert_eq!(
        after.auth_attempts(),
        0,
        "no password may reach a changed key"
    );

    // The user confirmed `new`: the caller pins it, and only then does the password go out.
    let session = SshSession::connect(&cfg(&after, Some(new.clone())), &secret(PASSWORD))
        .await
        .unwrap();
    session.close().await;
    assert_eq!(after.auth_attempts(), 1);
    assert_eq!(after.write_attempts(), 0);
}

#[tokio::test]
async fn a_wrong_password_fails_once_without_a_retry_loop() {
    let (_tree, fixture) = rig().await;
    let err = SshSession::connect(
        &cfg(&fixture, Some(fixture.fingerprint())),
        &secret("wrong"),
    )
    .await
    .err()
    .unwrap();
    assert!(matches!(err, DeviceError::AuthFailed), "got {err}");
    assert_eq!(fixture.auth_attempts(), 1);
    assert_eq!(fixture.write_attempts(), 0);
}

#[tokio::test]
async fn a_closed_port_is_unreachable() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let config = SshConfig {
        host: "127.0.0.1".to_owned(),
        port,
        known_fingerprint: None,
    };
    assert!(matches!(
        SshSession::peek_host_key(&config).await,
        Err(DeviceError::Unreachable)
    ));
    assert!(matches!(
        SshSession::connect(&config, &secret(PASSWORD)).await,
        Err(DeviceError::Unreachable)
    ));
}

#[tokio::test]
async fn info_reads_the_device_files_once_per_session() {
    let (_tree, fixture) = rig().await;
    let session = SshSession::connect(
        &cfg(&fixture, Some(fixture.fingerprint())),
        &secret(PASSWORD),
    )
    .await
    .unwrap();
    let first = session.info().await.unwrap();
    let second = session.info().await.unwrap();
    assert_eq!(first, second, "cached, including the timestamp");
    assert!(first.read_ms > 0);
    let model_reads = fixture
        .exec_log()
        .iter()
        .filter(|c| c.as_str() == "cat /sys/devices/soc0/machine")
        .count();
    assert_eq!(model_reads, 1);
    session.close().await;
    assert_eq!(fixture.write_attempts(), 0);
}

#[tokio::test]
async fn logs_carry_template_names_and_exit_codes_and_nothing_from_the_tablet() {
    let buf = LogBuf::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(buf.clone())
        .with_ansi(false)
        .with_max_level(tracing::Level::TRACE)
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let (_tree, fixture) = rig().await;
    let session = SshSession::connect(
        &cfg(&fixture, Some(fixture.fingerprint())),
        &secret(PASSWORD),
    )
    .await
    .unwrap();
    session.info().await.unwrap();
    session.close().await;

    let log = String::from_utf8(buf.0.lock().unwrap().clone()).unwrap();
    assert!(log.contains("model"), "the template name is logged: {log}");
    assert!(log.contains("exit=0"), "the exit code is logged: {log}");
    for canary in [
        PASSWORD,
        "reMarkable 2.0",
        "20261101120000",
        "/sys/devices/soc0/machine",
        fixture.fingerprint().as_str(),
        "127.0.0.1",
    ] {
        assert!(!log.contains(canary), "log leaks {canary:?}: {log}");
    }
    assert_eq!(fixture.write_attempts(), 0);
}
