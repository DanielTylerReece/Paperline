// SPDX-License-Identifier: AGPL-3.0-or-later
//! DeviceCore against pl_testkit's in-process SSH server and a fake LAN (Task E9). No real tablet.
//! Nothing connects beyond loopback, except the check that follows a fake-LAN discovery: it dials
//! the documentation address the fake LAN reported (RFC 5737), which never answers.
use std::net::Ipv4Addr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use pl_device::discover::{DiscoveryConfig, FakeNetwork, Iface};
use pl_logic::logic::device::{DeviceCore, DeviceEnv, DeviceView};
use pl_logic::logic::{MemorySettings, SettingsAccess};
use pl_secrets::memory::MemoryStore;
use pl_secrets::secret::{Secret, SecretKey, SecretKind};
use pl_secrets::store::SecretStore;
use pl_testkit::ssh::{SshFixture, tablet_tree};

const PASSWORD: &str = "fixture-password";
const OLD_KEY: &str = "SHA256:previous-key-from-before-an-update";

struct Rig {
    rt: tokio::runtime::Runtime,
    fixture: SshFixture,
    settings: Arc<MemorySettings>,
    secrets: Arc<MemoryStore>,
    core: Arc<DeviceCore>,
    changes: Arc<AtomicUsize>,
    tree: tempfile::TempDir,
    dest: tempfile::TempDir,
}

/// What a test sets up before the core starts.
type Prepare =
    Box<dyn FnOnce(&MemorySettings, &MemoryStore, &SshFixture, &tokio::runtime::Runtime)>;

fn rig(network: Option<FakeNetwork>) -> Rig {
    build(network, None, Box::new(|_, _, _, _| {}))
}

/// A rig whose core starts after `prepare` ran; `port` replaces the fixture's port.
fn build(network: Option<FakeNetwork>, port: Option<u16>, prepare: Prepare) -> Rig {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let tree = tempfile::tempdir().unwrap();
    tablet_tree(tree.path(), 3, 1).unwrap();
    let fixture = rt.block_on(SshFixture::start(tree.path(), PASSWORD));
    let dest = tempfile::tempdir().unwrap();
    let settings = Arc::new(MemorySettings::new());
    let secrets = Arc::new(MemoryStore::new());
    prepare(&settings, &secrets, &fixture, &rt);
    let changes = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&changes);
    let env = DeviceEnv {
        settings: settings.clone(),
        secrets: secrets.clone(),
        rt: rt.handle().clone(),
        on_change: Box::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        }),
        network: network.map(|n| Arc::new(n) as Arc<dyn pl_device::discover::Network>),
        ssh_port: port.unwrap_or(fixture.addr().port()),
        default_backup_dir: dest.path().to_owned(),
        discovery: DiscoveryConfig::default(),
    };
    let core = DeviceCore::new(env);
    Rig {
        rt,
        fixture,
        settings,
        secrets,
        core,
        changes,
        tree,
        dest,
    }
}

fn wait(core: &DeviceCore, what: &str, f: impl Fn(&DeviceView) -> bool) -> DeviceView {
    let start = Instant::now();
    loop {
        let v = core.view();
        if f(&v) {
            return v;
        }
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "timed out waiting for {what}: {v:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// `core` keeps showing what `f` accepts for `how_long`.
fn stays(core: &DeviceCore, how_long: Duration, f: impl Fn(&DeviceView) -> bool) -> DeviceView {
    let start = Instant::now();
    loop {
        let v = core.view();
        assert!(f(&v), "changed: {v:?}");
        if start.elapsed() >= how_long {
            return v;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn key(fingerprint: &str) -> SecretKey {
    SecretKey {
        kind: SecretKind::SshPassword,
        scope: fingerprint.to_owned(),
    }
}

fn stored_password(r: &Rig, fingerprint: &str) -> Option<Vec<u8>> {
    r.rt.block_on(r.secrets.get(&key(fingerprint)))
        .unwrap()
        .map(|s| s.expose().to_vec())
}

fn password(text: &str) -> Secret {
    Secret::new(text.as_bytes().to_vec())
}

/// A rig with the address and the fixture's key stored and the right password given, checked once.
fn reachable() -> Rig {
    let r = rig(None);
    r.settings.set_str("tablet.address", "127.0.0.1");
    r.settings
        .set_str("tablet.host_key_fp", &r.fixture.fingerprint());
    r.core.set_password(password(PASSWORD));
    wait(&r.core, "reachable", |v| v.ssh == "reachable");
    r
}

fn backup_ended(v: &DeviceView) -> bool {
    matches!(v.backup_state, "verified" | "failed" | "incomplete")
}

fn lan() -> FakeNetwork {
    FakeNetwork::new().with_iface(Iface {
        name: "wlan0".into(),
        addr: Ipv4Addr::new(192, 0, 2, 5),
        prefix: 24,
        loopback: false,
        tunnel: false,
    })
}

#[test]
fn a_new_tablet_asks_for_its_host_key_before_any_password_is_sent() {
    let r = rig(None);
    r.settings.set_str("tablet.address", "127.0.0.1");
    r.core.check();
    let v = wait(&r.core, "hostKeyUnknown", |v| v.ssh == "hostKeyUnknown");
    assert_eq!(v.host_key_fingerprint, r.fixture.fingerprint());
    assert_eq!(v.message, "confirmHostKey");
    assert_eq!(v.address, "127.0.0.1");
    assert_eq!(
        r.fixture.auth_attempts(),
        0,
        "no password before the key is confirmed"
    );
    assert!(r.changes.load(Ordering::SeqCst) > 0, "on_change was called");
}

#[test]
fn accepting_the_key_and_a_password_reaches_the_tablet_and_reads_its_info() {
    let r = rig(None);
    r.settings.set_str("tablet.address", "127.0.0.1");
    r.core.check();
    wait(&r.core, "hostKeyUnknown", |v| v.ssh == "hostKeyUnknown");
    r.core.set_password(password(PASSWORD));
    let v = wait(&r.core, "the pending password", |v| v.has_password);
    assert_eq!(
        v.ssh, "hostKeyUnknown",
        "kept in memory until a key is accepted"
    );
    r.core.accept_host_key();
    let v = wait(&r.core, "reachable", |v| v.ssh == "reachable");
    assert!(v.has_password);
    assert!(
        !v.model.is_empty() || !v.software.is_empty(),
        "D3 info read: {v:?}"
    );
    assert_eq!(v.model, "reMarkable 2");
    assert_eq!(v.software, "3.29.1.0");
    assert!(v.info_read_ms.is_some_and(|ms| ms > 0));
    assert_eq!(v.message, "");
    assert_eq!(v.host_key_fingerprint, r.fixture.fingerprint());
    assert_eq!(
        r.settings.get_str("tablet.host_key_fp").as_deref(),
        Some(r.fixture.fingerprint().as_str())
    );
    assert_eq!(
        stored_password(&r, &r.fixture.fingerprint()).as_deref(),
        Some(PASSWORD.as_bytes()),
        "the password typed while the key was unknown is stored under the accepted key"
    );
    assert_eq!(
        r.settings.get_str("tablet.model").as_deref(),
        Some("rm2"),
        "the info is cached (save_cached)"
    );
    assert_eq!(r.fixture.write_attempts(), 0);
}

#[test]
fn a_changed_host_key_is_refused_until_the_user_confirms_the_new_one() {
    let r = rig(None);
    r.settings.set_str("tablet.address", "127.0.0.1");
    r.settings.set_str("tablet.host_key_fp", OLD_KEY);
    r.core.check();
    let v = wait(&r.core, "hostKeyChanged", |v| v.ssh == "hostKeyChanged");
    assert_eq!(v.previous_host_key_fingerprint, OLD_KEY);
    assert_eq!(v.host_key_fingerprint, r.fixture.fingerprint());
    assert_eq!(r.fixture.auth_attempts(), 0);
    assert!(
        pl_logic::logic::device::message_text(v.message, &v.host_key_fingerprint).starts_with(
            "The tablet's SSH key changed. This happens after a tablet software update. Confirm the new key: SHA256:"
        )
    );
    r.core.set_password(password(PASSWORD));
    r.core.accept_host_key();
    let v = wait(&r.core, "reachable", |v| v.ssh == "reachable");
    assert_eq!(v.previous_host_key_fingerprint, "");
    assert_eq!(
        stored_password(&r, OLD_KEY),
        None,
        "the old key's password moved"
    );
    assert_eq!(
        stored_password(&r, &r.fixture.fingerprint()).as_deref(),
        Some(PASSWORD.as_bytes())
    );
}

#[test]
fn a_new_key_takes_over_the_stored_password() {
    let r = build(
        None,
        None,
        Box::new(|settings, secrets, _, rt| {
            settings.set_str("tablet.address", "127.0.0.1");
            settings.set_str("tablet.host_key_fp", OLD_KEY);
            rt.block_on(secrets.set(&key(OLD_KEY), password(PASSWORD)))
                .unwrap();
        }),
    );
    wait(&r.core, "the stored password", |v| v.has_password);
    r.core.check();
    wait(&r.core, "hostKeyChanged", |v| v.ssh == "hostKeyChanged");
    r.core.accept_host_key();
    wait(&r.core, "reachable", |v| v.ssh == "reachable");
    assert_eq!(stored_password(&r, OLD_KEY), None);
    assert_eq!(
        stored_password(&r, &r.fixture.fingerprint()).as_deref(),
        Some(PASSWORD.as_bytes())
    );
    assert_eq!(r.fixture.auth_attempts(), 1);
}

#[test]
fn accepting_works_only_while_a_key_waits_for_confirmation() {
    let r = reachable();
    r.core.accept_host_key();
    r.core.check();
    let v = wait(&r.core, "reachable again", |v| {
        v.ssh == "reachable" && r.fixture.auth_attempts() == 2
    });
    assert_eq!(v.host_key_fingerprint, r.fixture.fingerprint());
    assert_eq!(
        r.settings.get_str("tablet.host_key_fp").as_deref(),
        Some(r.fixture.fingerprint().as_str())
    );
}

#[test]
fn a_wrong_password_asks_again_without_retrying() {
    let r = rig(None);
    r.settings.set_str("tablet.address", "127.0.0.1");
    r.settings
        .set_str("tablet.host_key_fp", &r.fixture.fingerprint());
    r.core.set_password(password("wrong"));
    r.core.check();
    let v = wait(&r.core, "authNeeded", |v| {
        v.ssh == "authNeeded" && v.message == "authFailed"
    });
    assert_eq!(v.message, "authFailed");
    assert_eq!(r.fixture.auth_attempts(), 1, "no retry loop (spec §13.1)");
    // Checking again with the same refused password does not send it again.
    r.core.check();
    let v = wait(&r.core, "the second check", |v| v.ssh == "authNeeded");
    assert_eq!(v.message, "authFailed");
    assert_eq!(r.fixture.auth_attempts(), 1);
    // A new password is tried once.
    r.core.set_password(password(PASSWORD));
    wait(&r.core, "reachable", |v| v.ssh == "reachable");
    assert_eq!(r.fixture.auth_attempts(), 2);
}

#[test]
fn removing_the_password_asks_for_it_again() {
    let r = reachable();
    let attempts = r.fixture.auth_attempts();
    r.core.remove_password();
    wait(&r.core, "no password", |v| !v.has_password);
    assert_eq!(stored_password(&r, &r.fixture.fingerprint()), None);
    r.core.check();
    let v = wait(&r.core, "authNeeded", |v| v.ssh == "authNeeded");
    assert_eq!(v.message, "passwordNeeded");
    assert_eq!(r.fixture.auth_attempts(), attempts, "nothing was sent");
}

#[test]
fn forgetting_the_host_key_deletes_its_password() {
    let r = reachable();
    let fingerprint = r.fixture.fingerprint();
    r.core.forget_host_key();
    let v = wait(&r.core, "forgotten", |v| {
        v.ssh == "notChecked" && v.host_key_fingerprint.is_empty()
    });
    assert!(!v.has_password);
    assert_eq!(
        r.settings.get_str("tablet.host_key_fp").as_deref(),
        Some("")
    );
    assert_eq!(stored_password(&r, &fingerprint), None);
    r.core.check();
    let v = wait(&r.core, "hostKeyUnknown", |v| v.ssh == "hostKeyUnknown");
    assert_eq!(v.message, "confirmHostKey");
}

#[test]
fn no_address_asks_for_one() {
    let r = rig(None);
    r.core.check();
    let v = wait(&r.core, "noAddress", |v| v.message == "noAddress");
    assert_eq!(v.ssh, "notChecked");
    r.settings.set_str("tablet.address", "192.0.2.40:22");
    r.core.check();
    let v = stays(&r.core, Duration::from_millis(200), |v| {
        v.message == "noAddress"
    });
    assert_eq!(v.address, "", "an address with a port is not used");
}

#[test]
fn an_unreachable_tablet_says_so() {
    // A loopback port that nothing listens on (bound, then closed): the connection is refused.
    let closed = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let r = build(None, Some(closed), Box::new(|_, _, _, _| {}));
    r.settings.set_str("tablet.address", "127.0.0.1");
    r.core.check();
    let v = wait(&r.core, "unreachable", |v| v.message == "unreachable");
    assert_eq!(v.ssh, "notChecked");
    assert_eq!(
        pl_logic::logic::device::message_text("unreachable", ""),
        "The tablet did not answer on port 22."
    );
}

#[test]
fn an_entered_address_counts_as_manual() {
    let r = reachable();
    r.settings.set_str("tablet.address", "localhost");
    r.core.address_changed();
    let v = wait(&r.core, "the entered address", |v| v.address == "localhost");
    assert_eq!(v.found_by, "manual");
    assert_eq!(v.ssh, "notChecked", "SSH back to not checked");
    assert_eq!(v.state, "idle");
    // A call without a change changes nothing.
    r.core.address_changed();
    stays(&r.core, Duration::from_millis(200), |v| {
        v.address == "localhost" && v.found_by == "manual"
    });
}

#[test]
fn the_start_shows_the_cached_tablet_and_the_stored_password() {
    let r = build(
        None,
        None,
        Box::new(|settings, secrets, fixture, rt| {
            settings.set_str("tablet.address", "127.0.0.1");
            settings.set_str("tablet.host_key_fp", &fixture.fingerprint());
            settings.write(Box::new(|s| {
                pl_device::ssh::info::save_cached(
                    s,
                    &pl_device::ssh::TabletInfo {
                        model: pl_device::ssh::TabletModel::PaperPro,
                        software: "3.20.0.1".to_owned(),
                        read_ms: 1_700_000_000_000,
                    },
                );
            }));
            rt.block_on(secrets.set(&key(&fixture.fingerprint()), password(PASSWORD)))
                .unwrap();
        }),
    );
    let v = r.core.view();
    assert_eq!(
        (v.state, v.ssh, v.backup_state),
        ("idle", "notChecked", "idle")
    );
    assert_eq!(v.address, "127.0.0.1");
    assert_eq!(v.model, "reMarkable Paper Pro");
    assert_eq!(v.software, "3.20.0.1");
    assert_eq!(v.info_read_ms, Some(1_700_000_000_000));
    assert_eq!(v.host_key_fingerprint, r.fixture.fingerprint());
    wait(&r.core, "the stored password", |v| v.has_password);
    assert_eq!(r.fixture.auth_attempts(), 0, "no network at start");
    assert!(r.fixture.exec_log().is_empty());
}

#[test]
fn a_backup_is_verified_and_listed() {
    let r = rig(None);
    r.settings.set_str("tablet.address", "127.0.0.1");
    r.settings
        .set_str("tablet.host_key_fp", &r.fixture.fingerprint());
    r.core.set_password(password(PASSWORD));
    r.core.check();
    wait(&r.core, "reachable", |v| v.ssh == "reachable");
    r.core.backup();
    let v = wait(&r.core, "backup end", backup_ended);
    assert_eq!(v.backup_state, "verified", "{v:?}");
    assert!(v.backup_done > 0 && v.backup_done == v.backup_total);
    assert_eq!(v.message, "");
    assert!(
        std::path::Path::new(&v.backup_path).starts_with(r.dest.path()),
        "{v:?}"
    );
    let v = wait(&r.core, "backups listed", |v| !v.backups.is_empty());
    assert!(v.backups[0].verified);
    assert_eq!(v.backups[0].model, "rm2");
    assert_eq!(r.fixture.write_attempts(), 0);
}

#[test]
fn the_backup_folder_setting_is_used() {
    let r = reachable();
    let chosen = tempfile::tempdir().unwrap();
    r.settings
        .set_str("tablet.backup_dir", chosen.path().to_str().unwrap());
    r.core.backup();
    let v = wait(&r.core, "backup end", backup_ended);
    assert_eq!(v.backup_state, "verified", "{v:?}");
    assert!(std::path::Path::new(&v.backup_path).starts_with(chosen.path()));
    assert!(
        std::fs::read_dir(r.dest.path()).unwrap().next().is_none(),
        "nothing in the default folder"
    );
    wait(&r.core, "backups listed", |v| v.backups.len() == 1);
}

#[test]
fn a_backup_needs_a_checked_tablet() {
    let r = rig(None);
    r.settings.set_str("tablet.address", "127.0.0.1");
    r.settings
        .set_str("tablet.host_key_fp", &r.fixture.fingerprint());
    r.core.backup();
    stays(&r.core, Duration::from_millis(300), |v| {
        v.backup_state == "idle"
    });
    assert_eq!(r.fixture.auth_attempts(), 0);
    assert!(std::fs::read_dir(r.dest.path()).unwrap().next().is_none());
}

#[test]
fn a_dropped_connection_marks_the_backup_incomplete() {
    let r = reachable();
    // The tablet stops in the middle of the manifest, so the backup is still running when the
    // connection drops (a loopback copy of the synthetic tree would otherwise finish first).
    r.fixture.stall_manifest(100);
    r.core.backup();
    // Hashing is reported once the backup folder exists, just before the manifest is read.
    wait(&r.core, "hashing", |v| {
        v.backup_state == "running" && v.backup_phase == "hashing"
    });
    r.fixture.drop_connections();
    let v = wait(&r.core, "backup end", backup_ended);
    assert_eq!(v.backup_state, "incomplete");
    assert_eq!(v.message, "incomplete");
    let v = wait(&r.core, "backups listed", |v| !v.backups.is_empty());
    assert!(
        !v.backups[0].verified,
        "an incomplete backup is never verified"
    );
}

#[test]
fn a_cancelled_backup_is_incomplete() {
    let r = reachable();
    r.fixture.stall_manifest(100);
    r.core.backup();
    wait(&r.core, "hashing", |v| {
        v.backup_state == "running" && v.backup_phase == "hashing"
    });
    r.core.cancel_backup();
    let v = wait(&r.core, "backup end", backup_ended);
    assert_eq!((v.backup_state, v.message), ("incomplete", "incomplete"));
    let v = wait(&r.core, "backups listed", |v| !v.backups.is_empty());
    assert!(!v.backups[0].verified);
    assert_eq!(r.fixture.write_attempts(), 0);
}

#[test]
fn a_backup_whose_files_could_not_all_be_hashed_fails_with_mismatch() {
    let r = reachable();
    r.fixture.tamper_manifest(b"", 1);
    r.core.backup();
    let v = wait(&r.core, "backup end", backup_ended);
    assert_eq!((v.backup_state, v.message), ("failed", "mismatch"));
    assert!(
        !v.backup_path.is_empty(),
        "the unverified copy is kept and shown"
    );
}

#[test]
fn a_refused_read_is_reported_and_creates_nothing() {
    let r = rig(None);
    r.settings.set_str("tablet.address", "127.0.0.1");
    r.settings
        .set_str("tablet.host_key_fp", &r.fixture.fingerprint());
    // Before the password: setting it runs a check, whose read must already be refused.
    r.fixture.refuse_commands();
    r.core.set_password(password(PASSWORD));
    r.core.check();
    let v = wait(&r.core, "refused", |v| v.message == "refused");
    assert_eq!(
        v.ssh, "reachable",
        "the sign-in worked; only the read was refused"
    );
    assert_eq!(
        pl_logic::logic::device::message_text("refused", ""),
        "The tablet refused a read; Paperline made no change."
    );
    assert_eq!(r.settings.get_str("tablet.model"), None, "nothing cached");
    r.core.backup();
    let v = wait(&r.core, "backup end", backup_ended);
    assert_eq!((v.backup_state, v.message), ("failed", "refused"));
    assert_eq!(r.fixture.write_attempts(), 0);
    assert!(
        std::fs::read_dir(r.dest.path()).unwrap().next().is_none(),
        "a refused backup creates nothing"
    );
}

#[test]
fn an_unknown_model_is_not_confirmed_as_a_tablet() {
    let r = rig(None);
    std::fs::write(
        r.tree.path().join("sys/devices/soc0/machine"),
        b"Synthetic Board 1.0\n",
    )
    .unwrap();
    r.settings.set_str("tablet.address", "127.0.0.1");
    r.settings
        .set_str("tablet.host_key_fp", &r.fixture.fingerprint());
    r.core.set_password(password(PASSWORD));
    r.core.check();
    let v = wait(&r.core, "notATablet", |v| v.message == "notATablet");
    assert_eq!(v.ssh, "reachable");
    assert!(!v.model.is_empty(), "the model is still shown: {v:?}");
    assert_eq!(v.model, "Synthetic Board 1.0");
    assert_eq!(
        r.settings.get_str("tablet.model"),
        None,
        "an unconfirmed device is not cached as the tablet"
    );
}

#[test]
fn discovery_with_one_tablet_chooses_it_and_with_none_says_so() {
    let net = lan().with_host(
        Ipv4Addr::new(192, 0, 2, 40),
        "SSH-2.0-dropbear_2099.1",
        Duration::from_millis(5),
    );
    let r = rig(Some(net));
    r.core.discover();
    let v = wait(&r.core, "found", |v| {
        v.state != "discovering" && v.state != "idle"
    });
    assert_eq!(v.state, "found");
    let v = wait(&r.core, "the chosen address", |v| v.address == "192.0.2.40");
    assert_eq!(v.found_by, "lanScan");
    assert_eq!(v.candidates.len(), 1);
    assert_eq!(v.candidates[0].banner, "SSH-2.0-dropbear_2099.1");
    assert_eq!(
        r.settings.get_str("tablet.address").as_deref(),
        Some("192.0.2.40")
    );
    let empty = rig(Some(lan()));
    empty.core.discover();
    let v = wait(&empty.core, "notFound", |v| v.state == "notFound");
    assert_eq!(v.message, "notFound");
    drop(r.rt);
}

#[test]
fn several_tablets_wait_for_the_user_to_choose_one() {
    let net = lan()
        .with_host(
            Ipv4Addr::new(192, 0, 2, 41),
            "SSH-2.0-dropbear_2099.1",
            Duration::from_millis(5),
        )
        .with_host(
            Ipv4Addr::new(192, 0, 2, 40),
            "SSH-2.0-dropbear_2099.2",
            Duration::from_millis(5),
        );
    let r = rig(Some(net));
    r.core.discover();
    let v = wait(&r.core, "multiple", |v| v.state == "multiple");
    let addresses: Vec<&str> = v.candidates.iter().map(|c| c.address.as_str()).collect();
    assert_eq!(addresses, ["192.0.2.40", "192.0.2.41"]);
    assert!(v.candidates.iter().all(|c| c.found_by == "lanScan"));
    assert_eq!(v.address, "", "nothing chosen yet");
    r.core.choose("root@192.0.2.41");
    stays(&r.core, Duration::from_millis(200), |v| {
        v.address.is_empty()
    });
    r.core.choose("192.0.2.41");
    let v = wait(&r.core, "chosen", |v| v.address == "192.0.2.41");
    assert_eq!((v.state, v.found_by), ("found", "lanScan"));
    assert_eq!(
        r.settings.get_str("tablet.address").as_deref(),
        Some("192.0.2.41")
    );
    drop(r.rt);
}

#[test]
fn cancelling_discovery_returns_to_idle() {
    let net = lan()
        .with_host(
            Ipv4Addr::new(192, 0, 2, 40),
            "SSH-2.0-dropbear_2099.1",
            Duration::from_millis(400),
        )
        .with_silent_delay(Duration::from_secs(5));
    let r = rig(Some(net));
    r.core.discover();
    wait(&r.core, "discovering", |v| v.state == "discovering");
    r.core.cancel_discover();
    let v = wait(&r.core, "idle", |v| v.state == "idle");
    assert!(v.candidates.is_empty());
    stays(&r.core, Duration::from_millis(700), |v| {
        v.state == "idle" && v.address.is_empty()
    });
}

#[test]
fn addresses_are_validated() {
    use pl_logic::logic::device::valid_address;
    assert!(valid_address("192.0.2.40"));
    assert!(valid_address("2001:db8::1"));
    assert!(valid_address("remarkable.local"));
    assert!(!valid_address("root@192.0.2.40"));
    assert!(!valid_address("192.0.2.40:22"));
    assert!(!valid_address("a b"));
    assert!(!valid_address(""));
}
