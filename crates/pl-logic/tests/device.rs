// SPDX-License-Identifier: AGPL-3.0-or-later
//! DeviceCore against pl_testkit's in-process SSH server and a fake LAN (Task E9). No real tablet,
//! no connection beyond loopback: the fake LAN's interface is 127.0.0.5/24, so a host it reports
//! (127.0.0.1, the fixture) is dialled on loopback.
use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

use pl_device::discover::{DiscoveryConfig, FakeNetwork, Iface};
use pl_logic::logic::device::{DeviceCore, DeviceEnv, DeviceView, message_text};
use pl_logic::logic::{MemorySettings, SavedFn, SettingsAccess, SettingsWrite};
use pl_secrets::memory::MemoryStore;
use pl_secrets::secret::{Secret, SecretKey, SecretKind};
use pl_secrets::store::{BoxFuture, SecretError, SecretStore};
use pl_store::settings::Settings;
use pl_testkit::ssh::{Churn, SshFixture, tablet_tree};

const PASSWORD: &str = "fixture-password";
const OLD_KEY: &str = "SHA256:previous-key-from-before-an-update";

/// A memory keyring that can be made to fail (a locked keyring whose unlock prompt was dismissed),
/// to answer slowly, or to hold a read until the test releases it; it counts reads.
#[derive(Default)]
struct TestKeyring {
    inner: MemoryStore,
    fail_get: AtomicBool,
    fail_delete: AtomicBool,
    /// Keys whose password the keyring cannot delete (an error of that item; the keyring is open).
    broken: Mutex<Vec<String>>,
    delete_delay_ms: AtomicU64,
    /// Reads asked for (counted when they start).
    gets: AtomicUsize,
    /// Deletes asked for (counted when they start).
    deletes: AtomicUsize,
    /// Deletes answered (counted once the answer is decided, so a test that changes the keyring's
    /// mood after seeing it never changes an answer still being made).
    answered_deletes: AtomicUsize,
    /// Reads wait for `release` while this is set.
    hold_get: AtomicBool,
    release: tokio::sync::Notify,
}

impl TestKeyring {
    async fn pause(ms: &AtomicU64) {
        let ms = ms.load(Ordering::SeqCst);
        if ms > 0 {
            tokio::time::sleep(Duration::from_millis(ms)).await;
        }
    }
}

impl SecretStore for TestKeyring {
    fn get<'a>(&'a self, key: &'a SecretKey) -> BoxFuture<'a, Result<Option<Secret>, SecretError>> {
        Box::pin(async move {
            self.gets.fetch_add(1, Ordering::SeqCst);
            if self.hold_get.load(Ordering::SeqCst) {
                self.release.notified().await;
            }
            if self.fail_get.load(Ordering::SeqCst) {
                return Err(SecretError::Locked);
            }
            self.inner.get(key).await
        })
    }
    fn set<'a>(
        &'a self,
        key: &'a SecretKey,
        value: Secret,
    ) -> BoxFuture<'a, Result<(), SecretError>> {
        self.inner.set(key, value)
    }
    fn delete<'a>(&'a self, key: &'a SecretKey) -> BoxFuture<'a, Result<(), SecretError>> {
        Box::pin(async move {
            self.deletes.fetch_add(1, Ordering::SeqCst);
            TestKeyring::pause(&self.delete_delay_ms).await;
            let answer = if self.fail_delete.load(Ordering::SeqCst) {
                Err(SecretError::Locked)
            } else if self.broken.lock().unwrap().contains(&key.scope) {
                Err(SecretError::Dbus("org.example.Broken".to_owned()))
            } else {
                self.inner.delete(key).await
            };
            self.answered_deletes.fetch_add(1, Ordering::SeqCst);
            answer
        })
    }
    fn backend_name(&self) -> &str {
        self.inner.backend_name()
    }
    /// The system keyring it stands for keeps what it stores (the memory store it uses does not).
    fn persistent(&self) -> bool {
        true
    }
}

const MARKER_KEY: &str = "tablet.password_withdrawn";

/// Settings in memory beside the "file" a restart would read. Every write is saved at once, except
/// as a test asks: it can lose writes unrun (the settings refused them), fail saves (a full disk)
/// or leave a writer without an answer (a disk that hangs).
#[derive(Default)]
struct TestSettings {
    memory: MemorySettings,
    file: Mutex<Settings>,
    /// Writes that ask whether they were saved, still to lose unrun.
    lose: AtomicUsize,
    fail_saves: AtomicBool,
    /// Such writes still to leave unanswered (and unsaved).
    unanswered: AtomicUsize,
    /// The answers withheld: dropping one would be an answer.
    withheld: Mutex<Vec<SavedFn>>,
    /// Such writes asked for.
    asked: AtomicUsize,
    /// Run once, by the next read of `tablet.backup_dir`, after it read the value and before it
    /// returns it (G39 fix round 1: a settings change that lands just after a list request read
    /// the backup folder).
    on_backup_dir_read: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl TestSettings {
    /// Takes one from `count`, if any is left.
    fn one_of(count: &AtomicUsize) -> bool {
        count
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
            .is_ok()
    }

    /// Saves the settings, unless saves fail; whether they were saved.
    fn save(&self) -> bool {
        let ok = !self.fail_saves.load(Ordering::SeqCst);
        if ok {
            self.memory
                .read(&mut |s| *self.file.lock().unwrap() = s.clone());
        }
        ok
    }

    /// What a restart would find at `key`.
    fn saved(&self, key: &str) -> String {
        self.file.lock().unwrap().get_str(key).unwrap_or_default()
    }

    /// The settings a restart would start with.
    fn reread(&self) -> TestSettings {
        let file = self.file.lock().unwrap().clone();
        let again = TestSettings::default();
        again.memory.write(Box::new({
            let file = file.clone();
            move |s| *s = file
        }));
        *again.file.lock().unwrap() = file;
        again
    }
}

impl SettingsAccess for TestSettings {
    fn get_str(&self, key: &str) -> Option<String> {
        let value = self.memory.get_str(key);
        if key == "tablet.backup_dir" {
            let hook = self.on_backup_dir_read.lock().unwrap().take();
            if let Some(hook) = hook {
                hook();
            }
        }
        value
    }
    fn get_bool(&self, key: &str) -> Option<bool> {
        self.memory.get_bool(key)
    }
    fn get_i64(&self, key: &str) -> Option<i64> {
        self.memory.get_i64(key)
    }
    fn set_str(&self, key: &str, value: &str) {
        self.memory.set_str(key, value);
        self.save();
    }
    fn set_bool(&self, key: &str, value: bool) {
        self.memory.set_bool(key, value);
        self.save();
    }
    fn set_i64(&self, key: &str, value: i64) {
        self.memory.set_i64(key, value);
        self.save();
    }
    fn shortcut(&self, action: &str) -> Option<String> {
        self.memory.shortcut(action)
    }
    fn set_shortcut(&self, action: &str, keys: Option<&str>) {
        self.memory.set_shortcut(action, keys);
        self.save();
    }
    fn read(&self, f: &mut dyn FnMut(&Settings)) {
        self.memory.read(f);
    }
    fn write(&self, f: SettingsWrite) {
        self.memory.write(f);
        self.save();
    }
    fn write_key(&self, _key: &str, f: SettingsWrite, saved: Option<SavedFn>) -> bool {
        let Some(saved) = saved else {
            self.write(f);
            return true;
        };
        self.asked.fetch_add(1, Ordering::SeqCst);
        if TestSettings::one_of(&self.lose) {
            return false;
        }
        self.memory.write(f);
        if TestSettings::one_of(&self.unanswered) {
            self.withheld.lock().unwrap().push(saved);
            return true;
        }
        saved(self.save());
        true
    }
}

struct Rig {
    rt: tokio::runtime::Runtime,
    fixture: SshFixture,
    /// A second server with its own host key (the `Port::SwapAfterFirst` and `Port::Switch` rigs).
    second: Option<SshFixture>,
    /// `Port::Switch`: set, new connections reach the second server.
    switch: Arc<AtomicBool>,
    settings: Arc<TestSettings>,
    secrets: Arc<TestKeyring>,
    core: Arc<DeviceCore>,
    changes: Arc<AtomicUsize>,
    hook: Arc<Hook>,
    port: u16,
    tree: tempfile::TempDir,
    dest: tempfile::TempDir,
}

/// What `on_change` runs besides counting: a test's action on the core, called with no lock held
/// (the moment a view change is announced).
#[derive(Default)]
struct Hook {
    core: OnceLock<Weak<DeviceCore>>,
    action: Mutex<Option<HookAction>>,
}

/// A test's action on the core at a view change.
type HookAction = Arc<dyn Fn(&Arc<DeviceCore>) + Send + Sync>;

impl Hook {
    fn run(&self) {
        let Some(core) = self.core.get().and_then(Weak::upgrade) else {
            return;
        };
        let action = self.action.lock().unwrap().clone();
        if let Some(action) = action {
            action(&core);
        }
    }
}

/// What a test sets up before the core starts.
type Prepare = Box<dyn FnOnce(&TestSettings, &TestKeyring, &SshFixture, &tokio::runtime::Runtime)>;

/// Where the core dials.
enum Port {
    /// The fixture.
    Fixture,
    /// A fixed port (nothing listening there, for an unreachable tablet).
    Fixed(u16),
    /// A loopback forwarder: the first connection goes to the fixture, every later one to a
    /// second fixture with another host key (a key that changes between a peek and a sign-in).
    SwapAfterFirst,
    /// A loopback forwarder to the fixture, or to a second fixture with another host key while
    /// `Rig::switch` is set (two tablets, or a tablet update and its rollback).
    Switch,
}

fn rig(network: Option<FakeNetwork>) -> Rig {
    build(network, Port::Fixture, Box::new(|_, _, _, _| {}))
}

/// A rig whose core starts after `prepare` ran.
fn build(network: Option<FakeNetwork>, port: Port, prepare: Prepare) -> Rig {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let tree = tempfile::tempdir().unwrap();
    tablet_tree(tree.path(), 3, 1).unwrap();
    let fixture = rt.block_on(SshFixture::start(tree.path(), PASSWORD));
    let dest = tempfile::tempdir().unwrap();
    let settings = Arc::new(TestSettings::default());
    let secrets = Arc::new(TestKeyring::default());
    prepare(&settings, &secrets, &fixture, &rt);
    let switch = Arc::new(AtomicBool::new(false));
    let (ssh_port, second) = match port {
        Port::Fixture => (fixture.addr().port(), None),
        Port::Fixed(port) => (port, None),
        Port::SwapAfterFirst => {
            let second = rt.block_on(SshFixture::start(tree.path(), PASSWORD));
            let port = rt.block_on(swap_after_first(fixture.addr(), second.addr()));
            (port, Some(second))
        }
        Port::Switch => {
            let second = rt.block_on(SshFixture::start(tree.path(), PASSWORD));
            let port = rt.block_on(switchable(
                fixture.addr(),
                second.addr(),
                Arc::clone(&switch),
            ));
            (port, Some(second))
        }
    };
    let changes = Arc::new(AtomicUsize::new(0));
    let hook = Arc::new(Hook::default());
    let core = start_core(
        &rt,
        &settings,
        secrets.clone(),
        network,
        ssh_port,
        dest.path(),
        &changes,
        &hook,
    );
    Rig {
        rt,
        fixture,
        second,
        switch,
        settings,
        secrets,
        core,
        changes,
        hook,
        port: ssh_port,
        tree,
        dest,
    }
}

/// A core over these settings and this keyring.
#[allow(clippy::too_many_arguments)]
fn start_core(
    rt: &tokio::runtime::Runtime,
    settings: &Arc<TestSettings>,
    secrets: Arc<dyn SecretStore>,
    network: Option<FakeNetwork>,
    ssh_port: u16,
    dest: &std::path::Path,
    changes: &Arc<AtomicUsize>,
    hook: &Arc<Hook>,
) -> Arc<DeviceCore> {
    let counter = Arc::clone(changes);
    let on_change_hook = Arc::clone(hook);
    let env = DeviceEnv {
        settings: settings.clone(),
        secrets,
        rt: rt.handle().clone(),
        on_change: Box::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
            on_change_hook.run();
        }),
        network: network.map(|n| Arc::new(n) as Arc<dyn pl_device::discover::Network>),
        ssh_port,
        default_backup_dir: dest.to_owned(),
        discovery: DiscoveryConfig::default(),
    };
    let core = DeviceCore::new(env);
    let _ = hook.core.set(Arc::downgrade(&core));
    core
}

/// A restart: a new core over the same settings, keyring, port and backup folder.
fn restart(r: &Rig) -> Arc<DeviceCore> {
    restart_with(r, &r.settings)
}

/// A restart that reads the settings file: what was never saved is gone.
fn restart_from_file(r: &Rig) -> (Arc<DeviceCore>, Arc<TestSettings>) {
    let settings = Arc::new(r.settings.reread());
    (restart_with(r, &settings), settings)
}

fn restart_with(r: &Rig, settings: &Arc<TestSettings>) -> Arc<DeviceCore> {
    restart_with_keyring(r, settings, r.secrets.clone())
}

/// A restart over `settings` with the keyring `secrets` (a session without the system keyring
/// keeps secrets in memory).
fn restart_with_keyring(
    r: &Rig,
    settings: &Arc<TestSettings>,
    secrets: Arc<dyn SecretStore>,
) -> Arc<DeviceCore> {
    start_core(
        &r.rt,
        settings,
        secrets,
        None,
        r.port,
        r.dest.path(),
        &Arc::new(AtomicUsize::new(0)),
        &Arc::new(Hook::default()),
    )
}

/// Waits (polling, at most 20 s) until `f` holds.
fn wait_until(what: &str, f: impl Fn() -> bool) {
    let start = Instant::now();
    while !f() {
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "timed out waiting for {what}"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A loopback port whose first connection is forwarded to `first` and every later one to `then`.
async fn swap_after_first(first: std::net::SocketAddr, then: std::net::SocketAddr) -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let mut connections = 0u32;
        while let Ok((mut inbound, _)) = listener.accept().await {
            let target = if connections == 0 { first } else { then };
            connections += 1;
            tokio::spawn(async move {
                if let Ok(mut outbound) = tokio::net::TcpStream::connect(target).await {
                    let _ = tokio::io::copy_bidirectional(&mut inbound, &mut outbound).await;
                }
            });
        }
    });
    port
}

/// A loopback port that forwards each new connection to `first`, or to `then` while `to_then` is
/// set.
async fn switchable(
    first: std::net::SocketAddr,
    then: std::net::SocketAddr,
    to_then: Arc<AtomicBool>,
) -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut inbound, _)) = listener.accept().await {
            let target = if to_then.load(Ordering::SeqCst) {
                then
            } else {
                first
            };
            tokio::spawn(async move {
                if let Ok(mut outbound) = tokio::net::TcpStream::connect(target).await {
                    let _ = tokio::io::copy_bidirectional(&mut inbound, &mut outbound).await;
                }
            });
        }
    });
    port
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

/// After `set_password` and then `check` on a fresh rig, with a password the tablet accepts: the
/// password's check and the one `check` queued behind it each sign in once, so waits until both
/// signed in, then until the view shows what `f` accepts. The first check's outcome does not mean
/// the second is done: until it is, a sign-in, a read or an ignored backup can still land (while
/// it runs, ssh is `waiting`). The second shows `waiting` and clears the message before it signs
/// in, so what `f` sees from then on is its outcome (G77). A third sign-in fails at once, with the
/// count, rather than as a timeout (G80).
fn wait_both_checks(r: &Rig, what: &str, f: impl Fn(&DeviceView) -> bool) -> DeviceView {
    wait_until("both checks signed in", || {
        let attempts = r.fixture.auth_attempts();
        assert!(attempts <= 2, "signed in {attempts} times, not twice");
        attempts == 2
    });
    wait(&r.core, what, f)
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
    r.rt.block_on(r.secrets.inner.get(&key(fingerprint)))
        .unwrap()
        .map(|s| s.expose().to_vec())
}

fn password(text: &str) -> Secret {
    Secret::new(text.as_bytes().to_vec())
}

/// Accepts the key the view shows (as the bridge passes its shown property).
fn accept_shown(r: &Rig) {
    let shown = r.core.view().host_key_fingerprint;
    r.core.accept_host_key(&shown);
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

/// A fake LAN whose one interface is 127.0.0.5/24 (not flagged loopback, so it is scanned): every
/// host it reports is a loopback address.
fn lan() -> FakeNetwork {
    FakeNetwork::new().with_iface(Iface {
        name: "wlan0".into(),
        addr: Ipv4Addr::new(127, 0, 0, 5),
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
    accept_shown(&r);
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
    accept_shown(&r);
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
        Port::Fixture,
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
    accept_shown(&r);
    wait(&r.core, "reachable", |v| v.ssh == "reachable");
    assert_eq!(stored_password(&r, OLD_KEY), None);
    assert_eq!(
        stored_password(&r, &r.fixture.fingerprint()).as_deref(),
        Some(PASSWORD.as_bytes())
    );
    assert_eq!(r.fixture.auth_attempts(), 1);
    assert!(
        markers(&r).is_empty(),
        "the password moved to the new key clears its marker"
    );
}

#[test]
fn accepting_works_only_while_a_key_waits_for_confirmation() {
    let r = reachable();
    accept_shown(&r);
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
    let r = build(None, Port::Fixed(closed), Box::new(|_, _, _, _| {}));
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
        Port::Fixture,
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
    wait_both_checks(&r, "reachable", |v| v.ssh == "reachable");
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

/// The name of a backup folder started `n` seconds after 2023-11-14 22:00:00 UTC (`n` < 3,600).
fn backup_folder(n: usize) -> String {
    format!("rm2-20231114-22{:02}{:02}", n / 60, n % 60)
}

/// G39: the list follows the backup folder the settings name. A change lists the new folder (the
/// bridge calls `backup_dir_changed` after every settings change); a settings change that leaves
/// the folder as it was reads nothing again; a setting the core cannot use means the default.
#[test]
fn a_new_backup_folder_is_listed_when_the_setting_changes() {
    let r = rig(None);
    std::fs::create_dir(r.dest.path().join(backup_folder(0))).unwrap();
    r.core.refresh_backups();
    wait(&r.core, "the default folder listed", |v| {
        v.backups.len() == 1
    });
    let chosen = tempfile::tempdir().unwrap();
    for n in [1, 2] {
        std::fs::create_dir(chosen.path().join(backup_folder(n))).unwrap();
    }
    r.settings
        .set_str("tablet.backup_dir", chosen.path().to_str().unwrap());
    r.core.backup_dir_changed();
    let v = wait(&r.core, "the chosen folder listed", |v| {
        v.backups.len() == 2
    });
    assert!(v.backups.iter().all(|b| b.path.starts_with(chosen.path())));
    // Another setting changed: the folder is the same, so it is not read again.
    std::fs::create_dir(chosen.path().join(backup_folder(3))).unwrap();
    r.settings.set_str("tablet.address", "192.0.2.40");
    r.core.backup_dir_changed();
    stays(&r.core, Duration::from_millis(300), |v| {
        v.backups.len() == 2
    });
    r.settings.set_str("tablet.backup_dir", "relative/folder");
    r.core.backup_dir_changed();
    let v = wait(&r.core, "the default folder again", |v| {
        v.backups.len() == 1
    });
    assert!(v.backups[0].path.starts_with(r.dest.path()));
}

/// G39: a backup folder that cannot be read says so (Settings then shows an error, not "No
/// backups yet."), apart from the tablet's own message; a later read that works clears it.
#[test]
fn a_backup_folder_that_cannot_be_read_says_so() {
    let r = rig(None);
    let scratch = tempfile::tempdir().unwrap();
    let folder = scratch.path().join("backups");
    // A file where the folder should be: unreadable also as root (CI).
    std::fs::write(&folder, b"not a folder").unwrap();
    r.settings
        .set_str("tablet.backup_dir", folder.to_str().unwrap());
    r.core.backup_dir_changed();
    let v = wait(&r.core, "backupsUnreadable", |v| {
        v.backups_message == "backupsUnreadable"
    });
    assert!(v.backups.is_empty() && !v.backups_cut);
    assert_eq!(v.message, "", "the tablet's message is not the list's");
    assert_eq!(
        message_text("backupsUnreadable", ""),
        "Paperline could not read the backup folder, so backups may be missing from this list."
    );
    std::fs::remove_file(&folder).unwrap();
    std::fs::create_dir_all(folder.join(backup_folder(0))).unwrap();
    r.core.refresh_backups();
    let v = wait(&r.core, "the folder listed", |v| v.backups.len() == 1);
    assert_eq!(v.backups_message, "");
}

/// G39 fix round 1: a backup folder chosen in the settings that is not there says it cannot be
/// read. It existed when it was chosen, so it is on a drive that is not connected or was removed,
/// and its backups may well exist: the list is not "No backups yet.". Once it is back, it is
/// listed.
#[test]
fn a_chosen_backup_folder_that_is_not_there_cannot_be_read() {
    let r = rig(None);
    let scratch = tempfile::tempdir().unwrap();
    // An unplugged drive takes its mount point with it: the folder above the chosen one is gone.
    let chosen = scratch.path().join("unplugged-drive").join("backups");
    r.settings
        .set_str("tablet.backup_dir", chosen.to_str().unwrap());
    r.core.backup_dir_changed();
    let v = wait(&r.core, "backupsUnreadable", |v| {
        v.backups_message == "backupsUnreadable"
    });
    assert!(v.backups.is_empty() && !v.backups_cut);
    assert_eq!(v.message, "", "the tablet's message is not the list's");
    std::fs::create_dir_all(chosen.join(backup_folder(0))).unwrap();
    r.core.refresh_backups();
    let v = wait(&r.core, "the folder listed once it is back", |v| {
        v.backups.len() == 1
    });
    assert_eq!(v.backups_message, "");
}

/// G39 fix round 1: the default backup folder is made by the first backup, so while it is not
/// there the list has no backups ("No backups yet."), not an error.
#[test]
fn a_default_backup_folder_not_made_yet_has_no_backups() {
    let r = rig(None);
    let first = r.dest.path().join(backup_folder(0));
    std::fs::create_dir(&first).unwrap();
    r.core.refresh_backups();
    wait(&r.core, "the default folder listed", |v| {
        v.backups.len() == 1
    });
    std::fs::remove_dir(&first).unwrap();
    std::fs::remove_dir(r.dest.path()).unwrap();
    r.core.refresh_backups();
    let v = wait(&r.core, "the missing default folder listed", |v| {
        v.backups.is_empty()
    });
    assert_eq!((v.backups_message, v.backups_cut), ("", false), "{v:?}");
    // The rig's temporary folder removes it again.
    std::fs::create_dir(r.dest.path()).unwrap();
}

/// G39 fix round 1 (review Minor 1): a list request reads the backup folder and takes its epoch
/// together, so a backup folder change that lands just after another request read the folder can
/// never leave the list showing the old folder while the settings name the new one. The change and
/// its `backup_dir_changed` run on another thread (as the settings' own thread calls it) right
/// after the refresh read the old folder, and the refresh waits up to a second for them: they
/// finish at once when the folder is read outside the request's lock, and wait for the refresh
/// when it is read inside.
#[test]
fn a_backup_folder_change_during_a_refresh_lists_the_new_folder() {
    let r = rig(None);
    let (old, new) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    std::fs::create_dir(old.path().join(backup_folder(0))).unwrap();
    for n in [1, 2] {
        std::fs::create_dir(new.path().join(backup_folder(n))).unwrap();
    }
    r.settings
        .set_str("tablet.backup_dir", old.path().to_str().unwrap());
    r.core.backup_dir_changed();
    wait(&r.core, "the old folder listed", |v| v.backups.len() == 1);
    let settings = Arc::clone(&r.settings);
    let core = Arc::downgrade(&r.core);
    let new_dir = new.path().to_str().unwrap().to_owned();
    *r.settings.on_backup_dir_read.lock().unwrap() = Some(Box::new(move || {
        let (done, finished) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            settings.set_str("tablet.backup_dir", &new_dir);
            if let Some(core) = core.upgrade() {
                core.backup_dir_changed();
            }
            let _ = done.send(());
        });
        let _ = finished.recv_timeout(Duration::from_secs(1));
    }));
    r.core.refresh_backups();
    let v = wait(&r.core, "the new folder listed", |v| v.backups.len() == 2);
    assert!(v.backups.iter().all(|b| b.path.starts_with(new.path())));
    stays(&r.core, Duration::from_millis(500), |v| {
        v.backups.len() == 2
    });
    assert!(r.settings.on_backup_dir_read.lock().unwrap().is_none());
}

/// G39: a backup folder that holds more backups than the list keeps says the list was cut, so the
/// total can say "at least"; once it holds no more than the list, it is not cut.
#[test]
fn a_backup_list_cut_at_its_bound_says_so() {
    use pl_logic::logic::device::MAX_BACKUPS;
    let r = rig(None);
    for n in 0..=MAX_BACKUPS {
        std::fs::create_dir(r.dest.path().join(backup_folder(n))).unwrap();
    }
    r.core.refresh_backups();
    let v = wait(&r.core, "the cut list", |v| v.backups.len() == MAX_BACKUPS);
    assert!(v.backups_cut, "{v:?}");
    assert_eq!(v.backups_message, "");
    std::fs::remove_dir(r.dest.path().join(backup_folder(0))).unwrap();
    r.core.refresh_backups();
    wait(&r.core, "the whole list", |v| {
        v.backups.len() == MAX_BACKUPS && !v.backups_cut
    });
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

/// The tablet's search index changes after every hashing, as a tablet in use rewrites it: the
/// backup hashes it again and copies it again up to three times, then fails with `mismatch` and
/// says the search index changed. The unverified copy is kept and listed. The next backup clears
/// what this one named as soon as it starts.
#[test]
fn a_search_index_that_keeps_changing_fails_and_says_so() {
    const INDEX: &str = "home/root/.local/share/remarkable/xochitl/rm-search-index.db";
    let r = reachable();
    std::fs::write(r.tree.path().join(INDEX), b"synthetic index\n").unwrap();
    r.fixture.churn(INDEX, &[Churn::Rewrite], true);
    // Every view shown while it runs: the retry passes show the tablet checking again, then the
    // copy, with their pass.
    let shown: Arc<Mutex<Vec<(&'static str, u32)>>> = Arc::new(Mutex::new(Vec::new()));
    {
        let shown = Arc::clone(&shown);
        *r.hook.action.lock().unwrap() = Some(Arc::new(move |core: &Arc<DeviceCore>| {
            let v = core.view();
            shown.lock().unwrap().push((v.backup_phase, v.backup_pass));
        }));
    }
    r.core.backup();
    let v = wait(&r.core, "backup end", backup_ended);
    assert_eq!((v.backup_state, v.message), ("failed", "mismatch"));
    assert_eq!(v.backup_changed, ["changedSearchIndex"]);
    assert_eq!(v.backup_pass, 0, "no pass once the backup has ended");
    let shown = shown.lock().unwrap().clone();
    for pass in 1..=3 {
        assert!(shown.contains(&("rechecking", pass)), "{shown:?}");
        assert!(shown.contains(&("recopying", pass)), "{shown:?}");
    }
    assert!(
        shown
            .iter()
            .all(|(phase, pass)| *pass == 0 || matches!(*phase, "rechecking" | "recopying")),
        "a pass only during the retry passes: {shown:?}"
    );
    *r.hook.action.lock().unwrap() = None;
    assert_eq!(
        message_text("changedSearchIndex", ""),
        "The tablet's search index changed during the backup. The tablet updates it in the background after it is used."
    );
    assert!(!v.backup_path.is_empty(), "the unverified copy is kept");
    let v = wait(&r.core, "backups listed", |v| !v.backups.is_empty());
    assert!(!v.backups[0].verified);
    r.core.backup();
    assert!(
        r.core.view().backup_changed.is_empty() && r.core.view().backup_pass == 0,
        "a new backup starts with nothing named and no pass"
    );
    let v = wait(&r.core, "second backup end", |v| {
        backup_ended(v) && v.backups_finished == 2
    });
    assert_eq!(v.backup_changed, ["changedSearchIndex"]);
    assert_eq!(r.fixture.write_attempts(), 0);
}

/// A document that changes once after the tablet hashed it is hashed and copied again, and the
/// backup verifies; nothing is named as changed.
#[test]
fn a_document_that_changes_once_is_copied_again_and_the_backup_verifies() {
    const PAGE: &str = "home/root/.local/share/remarkable/xochitl/synthetic.content";
    let r = reachable();
    std::fs::write(r.tree.path().join(PAGE), b"{}\n").unwrap();
    r.fixture.churn(PAGE, &[Churn::Rewrite], false);
    r.core.backup();
    let v = wait(&r.core, "backup end", backup_ended);
    assert_eq!((v.backup_state, v.message), ("verified", ""), "{v:?}");
    assert!(v.backup_changed.is_empty());
    assert_eq!(r.fixture.write_attempts(), 0);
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
    let v = wait_both_checks(&r, "refused", |v| v.message == "refused");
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
    assert_eq!(
        v.backups_finished, 1,
        "the end is counted (one backupFinished)"
    );
    // The same fast failure again is counted again, though no property changes.
    r.core.backup();
    let v = wait(&r.core, "the second end", |v| v.backups_finished == 2);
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
    let v = wait_both_checks(&r, "notATablet", |v| v.message == "notATablet");
    assert_eq!(v.ssh, "reachable");
    assert!(!v.model.is_empty(), "the model is still shown: {v:?}");
    assert_eq!(v.model, "Synthetic Board 1.0");
    assert_eq!(
        r.settings.get_str("tablet.model"),
        None,
        "an unconfirmed device is not cached as the tablet"
    );
    // Spec §11.3 step 2: no backup (and no estimate, no new sign-in) of an unconfirmed device.
    let attempts = r.fixture.auth_attempts();
    let commands = r.fixture.exec_log().len();
    r.core.backup();
    let v = wait(&r.core, "backup end", backup_ended);
    assert_eq!((v.backup_state, v.message), ("failed", "notATablet"));
    assert_eq!(v.backups_finished, 1);
    assert_eq!(r.fixture.auth_attempts(), attempts, "no sign-in for it");
    assert_eq!(r.fixture.exec_log().len(), commands, "no estimate");
    assert!(std::fs::read_dir(r.dest.path()).unwrap().next().is_none());
}

#[test]
fn discovery_with_one_tablet_chooses_it_and_with_none_says_so() {
    let net = lan().with_host(
        Ipv4Addr::new(127, 0, 0, 1),
        "SSH-2.0-dropbear_2099.1",
        Duration::from_millis(5),
    );
    let r = rig(Some(net));
    r.core.discover();
    let v = wait(&r.core, "found", |v| {
        v.state != "discovering" && v.state != "idle"
    });
    assert_eq!(v.state, "found");
    let v = wait(&r.core, "the chosen address", |v| v.address == "127.0.0.1");
    assert_eq!(v.found_by, "lanScan");
    assert_eq!(v.candidates.len(), 1);
    assert_eq!(v.candidates[0].banner, "SSH-2.0-dropbear_2099.1");
    assert_eq!(
        r.settings.get_str("tablet.address").as_deref(),
        Some("127.0.0.1")
    );
    // The check that follows reaches the fixture on loopback and asks for its key.
    let v = wait(&r.core, "hostKeyUnknown", |v| v.ssh == "hostKeyUnknown");
    assert_eq!(v.host_key_fingerprint, r.fixture.fingerprint());
    assert_eq!(r.fixture.auth_attempts(), 0);
    let empty = rig(Some(lan()));
    empty.core.discover();
    let v = wait(&empty.core, "notFound", |v| v.state == "notFound");
    assert_eq!(v.message, "notFound");
}

#[test]
fn several_tablets_wait_for_the_user_to_choose_one() {
    let net = lan()
        .with_host(
            Ipv4Addr::new(127, 0, 0, 2),
            "SSH-2.0-dropbear_2099.1",
            Duration::from_millis(5),
        )
        .with_host(
            Ipv4Addr::new(127, 0, 0, 1),
            "SSH-2.0-dropbear_2099.2",
            Duration::from_millis(5),
        );
    let r = rig(Some(net));
    r.core.discover();
    let v = wait(&r.core, "multiple", |v| v.state == "multiple");
    let addresses: Vec<&str> = v.candidates.iter().map(|c| c.address.as_str()).collect();
    assert_eq!(addresses, ["127.0.0.1", "127.0.0.2"]);
    assert!(v.candidates.iter().all(|c| c.found_by == "lanScan"));
    assert_eq!(v.address, "", "nothing chosen yet");
    r.core.choose("root@127.0.0.1");
    stays(&r.core, Duration::from_millis(200), |v| {
        v.address.is_empty()
    });
    r.core.choose("127.0.0.1");
    let v = wait(&r.core, "chosen", |v| v.address == "127.0.0.1");
    assert_eq!((v.state, v.found_by), ("found", "lanScan"));
    assert_eq!(
        r.settings.get_str("tablet.address").as_deref(),
        Some("127.0.0.1")
    );
    wait(&r.core, "hostKeyUnknown", |v| v.ssh == "hostKeyUnknown");
}

#[test]
fn cancelling_discovery_returns_to_idle() {
    let net = lan()
        .with_host(
            Ipv4Addr::new(127, 0, 0, 1),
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
fn an_accept_of_a_key_the_user_was_not_shown_trusts_nothing() {
    let r = rig(None);
    r.settings.set_str("tablet.address", "127.0.0.1");
    r.core.check();
    let v = wait(&r.core, "hostKeyUnknown", |v| v.ssh == "hostKeyUnknown");
    // The window still showed an older key when the user pressed Accept (a re-check saw this one
    // in the same frame): nothing is trusted, and the waiting key is shown again.
    r.core
        .accept_host_key("SHA256:the-key-the-window-showed-before-the-re-check");
    let v2 = stays(&r.core, Duration::from_millis(300), |v| {
        v.ssh == "hostKeyUnknown"
    });
    assert_eq!(v2.host_key_fingerprint, v.host_key_fingerprint);
    assert_eq!(r.settings.get_str("tablet.host_key_fp"), None);
    assert_eq!(r.fixture.auth_attempts(), 0);
    // Accepting the key that is shown now works.
    r.core.set_password(password(PASSWORD));
    accept_shown(&r);
    wait(&r.core, "reachable", |v| v.ssh == "reachable");
}

#[test]
fn a_key_that_changes_after_the_peek_is_never_signed_in_to() {
    let r = build(
        None,
        Port::SwapAfterFirst,
        Box::new(|settings, secrets, fixture, rt| {
            settings.set_str("tablet.address", "127.0.0.1");
            settings.set_str("tablet.host_key_fp", &fixture.fingerprint());
            rt.block_on(secrets.set(&key(&fixture.fingerprint()), password(PASSWORD)))
                .unwrap();
        }),
    );
    let second = r.second.as_ref().unwrap();
    // The peek (first connection) sees the confirmed key; the sign-in (second) meets another.
    r.core.check();
    let v = wait(&r.core, "hostKeyChanged", |v| v.ssh == "hostKeyChanged");
    assert_eq!(v.message, "hostKeyChanged");
    assert_eq!(v.previous_host_key_fingerprint, r.fixture.fingerprint());
    assert_eq!(v.host_key_fingerprint, second.fingerprint());
    assert_eq!(r.fixture.auth_attempts(), 0);
    assert_eq!(
        second.auth_attempts(),
        0,
        "no password before the key is confirmed"
    );
    assert_eq!(
        r.settings.get_str("tablet.host_key_fp").as_deref(),
        Some(r.fixture.fingerprint().as_str()),
        "nothing trusted"
    );
}

#[test]
fn a_password_the_keyring_did_not_delete_is_kept_and_never_sent() {
    let r = reachable();
    let fingerprint = r.fixture.fingerprint();
    let attempts = r.fixture.auth_attempts();
    r.secrets.fail_delete.store(true, Ordering::SeqCst);
    r.core.remove_password();
    let v = wait(&r.core, "keyringNotChanged", |v| {
        v.message == "keyringNotChanged"
    });
    assert!(v.has_password, "still in the keyring");
    assert!(stored_password(&r, &fingerprint).is_some());
    // A check does not sign in with it.
    r.core.check();
    let v = wait(&r.core, "the check", |v| {
        v.ssh == "notChecked" && v.message == "keyringNotChanged"
    });
    assert!(v.has_password);
    assert_eq!(
        r.fixture.auth_attempts(),
        attempts,
        "the password was not sent"
    );
    // Once the keyring answers, the next check deletes it and asks for a password.
    r.secrets.fail_delete.store(false, Ordering::SeqCst);
    r.core.check();
    let v = wait(&r.core, "passwordNeeded", |v| v.message == "passwordNeeded");
    assert_eq!(v.ssh, "authNeeded");
    assert!(!v.has_password);
    assert_eq!(stored_password(&r, &fingerprint), None);
    assert_eq!(r.fixture.auth_attempts(), attempts);
}

#[test]
fn a_forget_the_keyring_refused_keeps_the_key() {
    let r = reachable();
    let fingerprint = r.fixture.fingerprint();
    r.secrets.fail_delete.store(true, Ordering::SeqCst);
    r.core.forget_host_key();
    let v = wait(&r.core, "keyringNotChanged", |v| {
        v.message == "keyringNotChanged"
    });
    assert!(v.has_password);
    assert_eq!(v.host_key_fingerprint, fingerprint, "the key is kept");
    assert_eq!(
        r.settings.get_str("tablet.host_key_fp").as_deref(),
        Some(fingerprint.as_str())
    );
    let attempts = r.fixture.auth_attempts();
    r.core.check();
    wait(&r.core, "the check", |v| {
        v.ssh == "notChecked" && v.message == "keyringNotChanged"
    });
    assert_eq!(
        r.fixture.auth_attempts(),
        attempts,
        "the password was not sent"
    );
    r.secrets.fail_delete.store(false, Ordering::SeqCst);
    r.core.forget_host_key();
    let v = wait(&r.core, "forgotten", |v| v.host_key_fingerprint.is_empty());
    assert!(!v.has_password);
    assert_eq!(stored_password(&r, &fingerprint), None);
}

#[test]
fn a_locked_keyring_is_not_taken_for_a_missing_password() {
    let r = build(
        None,
        Port::Fixture,
        Box::new(|settings, secrets, fixture, rt| {
            settings.set_str("tablet.address", "127.0.0.1");
            settings.set_str("tablet.host_key_fp", &fixture.fingerprint());
            rt.block_on(secrets.set(&key(&fixture.fingerprint()), password(PASSWORD)))
                .unwrap();
        }),
    );
    wait(&r.core, "the stored password", |v| v.has_password);
    r.secrets.fail_get.store(true, Ordering::SeqCst);
    r.core.check();
    let v = wait(&r.core, "keyringLocked", |v| v.message == "keyringLocked");
    assert_eq!(v.ssh, "notChecked");
    assert!(v.has_password, "unknown, so not cleared");
    assert_eq!(r.fixture.auth_attempts(), 0);
    r.secrets.fail_get.store(false, Ordering::SeqCst);
    r.core.check();
    wait(&r.core, "reachable", |v| v.ssh == "reachable");
}

#[test]
fn a_backup_cancelled_before_it_starts_sends_nothing() {
    let r = reachable();
    let attempts = r.fixture.auth_attempts();
    // A slow keyring delete holds the lane; the backup waits behind it.
    r.secrets.delete_delay_ms.store(600, Ordering::SeqCst);
    r.core.remove_password();
    r.core.backup();
    assert_eq!(
        r.core.view().backup_state,
        "estimating",
        "shown at once, before the lane reaches it"
    );
    r.core.cancel_backup();
    let v = wait(&r.core, "backup end", backup_ended);
    assert_eq!((v.backup_state, v.message), ("incomplete", "incomplete"));
    assert_eq!(v.backups_finished, 1);
    assert_eq!(r.fixture.auth_attempts(), attempts);
    assert!(std::fs::read_dir(r.dest.path()).unwrap().next().is_none());
}

#[test]
fn a_backup_cancelled_during_its_sign_in_sends_no_password() {
    let r = reachable();
    let attempts = r.fixture.auth_attempts();
    let reads = r.secrets.gets.load(Ordering::SeqCst);
    // The keyring holds the backup's password read until the test releases it.
    r.secrets.hold_get.store(true, Ordering::SeqCst);
    r.core.backup();
    // The lane is inside the backup's sign-in (it asked the keyring for the password).
    wait_until("the sign-in's keyring read", || {
        r.secrets.gets.load(Ordering::SeqCst) == reads + 1
    });
    r.core.cancel_backup();
    r.secrets.release.notify_one();
    let v = wait(&r.core, "backup end", backup_ended);
    assert_eq!((v.backup_state, v.message), ("incomplete", "incomplete"));
    // Which path ran: the keyring was read once (not the pre-start path, which reads nothing) and
    // no password reached the tablet (not the path after connect).
    assert_eq!(r.secrets.gets.load(Ordering::SeqCst), reads + 1);
    assert_eq!(
        r.fixture.auth_attempts(),
        attempts,
        "the password was not sent"
    );
    assert!(std::fs::read_dir(r.dest.path()).unwrap().next().is_none());
}

/// G78: a backup's end is shown only once a new backup can start, so a Backup pressed the moment
/// the end is announced (here a sink that starts the next backup on the end event) starts and
/// runs; it is never silently ignored.
#[test]
fn a_backup_pressed_when_the_end_is_announced_starts_and_runs() {
    let r = reachable();
    let attempts = r.fixture.auth_attempts();
    // The backup's model read is refused: it ends `failed` at once.
    r.fixture.refuse_commands();
    let seen: Arc<Mutex<Option<(&'static str, u64)>>> = Arc::new(Mutex::new(None));
    let fired = Arc::new(AtomicBool::new(false));
    {
        let seen = Arc::clone(&seen);
        let fired = Arc::clone(&fired);
        *r.hook.action.lock().unwrap() = Some(Arc::new(move |core: &Arc<DeviceCore>| {
            if core.view().backups_finished == 1 && !fired.swap(true, Ordering::SeqCst) {
                core.backup();
                let v = core.view();
                *seen.lock().unwrap() = Some((v.backup_state, v.backups_finished));
            }
        }));
    }
    r.core.backup();
    wait_until("the first end announced", || seen.lock().unwrap().is_some());
    assert_eq!(
        *seen.lock().unwrap(),
        Some(("estimating", 1)),
        "the Backup pressed at the end started at once"
    );
    let v = wait(&r.core, "the second end", |v| v.backups_finished == 2);
    assert_eq!((v.backup_state, v.message), ("failed", "refused"));
    assert_eq!(
        r.fixture.auth_attempts(),
        attempts + 2,
        "both backups signed in: the second one ran"
    );
    stays(&r.core, Duration::from_millis(200), |v| {
        v.backups_finished == 2 && v.backup_state == "failed"
    });
    assert_eq!(r.fixture.write_attempts(), 0);
}

#[test]
fn a_device_that_turns_out_not_to_be_a_tablet_at_backup_time_is_refused() {
    let r = reachable();
    // Confirmed as a reMarkable 2 at check time; the device answers differently at backup time.
    std::fs::write(
        r.tree.path().join("sys/devices/soc0/machine"),
        b"Synthetic Board 1.0\n",
    )
    .unwrap();
    let attempts = r.fixture.auth_attempts();
    r.core.backup();
    let v = wait(&r.core, "backup end", backup_ended);
    assert_eq!((v.backup_state, v.message), ("failed", "notATablet"));
    assert_eq!(v.model, "Synthetic Board 1.0");
    assert_eq!(
        r.fixture.auth_attempts(),
        attempts + 1,
        "the backup signed in once"
    );
    assert!(
        !r.fixture.exec_log().iter().any(|c| c.contains("du -sk")),
        "no estimate"
    );
    assert!(std::fs::read_dir(r.dest.path()).unwrap().next().is_none());
    // A later backup is refused without signing in again.
    r.core.backup();
    wait(&r.core, "the second end", |v| v.backups_finished == 2);
    assert_eq!(r.fixture.auth_attempts(), attempts + 1);
}

#[test]
fn a_withdrawal_survives_a_restart_until_the_keyring_deletes_the_password() {
    let r = reachable();
    let fingerprint = r.fixture.fingerprint();
    r.secrets.fail_delete.store(true, Ordering::SeqCst);
    r.core.remove_password();
    wait(&r.core, "keyringNotChanged", |v| {
        v.message == "keyringNotChanged"
    });
    let marker = r
        .settings
        .get_str("tablet.password_withdrawn")
        .unwrap_or_default();
    assert_eq!(
        marker,
        format!("127.0.0.1 {fingerprint}"),
        "host and key, no secret"
    );
    assert!(!marker.contains(PASSWORD));
    // A restart: a new core over the same settings and keyring.
    let attempts = r.fixture.auth_attempts();
    let reads = r.secrets.gets.load(Ordering::SeqCst);
    let deletes = r.secrets.deletes.load(Ordering::SeqCst);
    let core = restart(&r);
    let v = core.view();
    assert!(v.has_password, "still in the keyring");
    assert_eq!(v.message, "keyringNotChanged");
    core.check();
    // The check tries the delete again (the marker came from the settings), then stops.
    wait_until("the retried delete", || {
        r.secrets.deletes.load(Ordering::SeqCst) == deletes + 1
    });
    let v = wait(&core, "the check's end", |v| v.ssh == "notChecked");
    assert_eq!(v.message, "keyringNotChanged");
    assert!(v.has_password);
    assert_eq!(
        r.fixture.auth_attempts(),
        attempts,
        "no sign-in with the old password"
    );
    assert_eq!(
        r.secrets.gets.load(Ordering::SeqCst),
        reads,
        "the withdrawn password is never read"
    );
    // Once the keyring answers, the next check deletes it and clears the marker.
    r.secrets.fail_delete.store(false, Ordering::SeqCst);
    core.check();
    let v = wait(&core, "passwordNeeded", |v| v.message == "passwordNeeded");
    assert!(!v.has_password);
    assert_eq!(stored_password(&r, &fingerprint), None);
    assert_eq!(
        r.settings.get_str("tablet.password_withdrawn").as_deref(),
        Some("")
    );
    assert_eq!(r.fixture.auth_attempts(), attempts);
}

#[test]
fn a_new_password_clears_a_withdrawal() {
    let r = reachable();
    r.secrets.fail_delete.store(true, Ordering::SeqCst);
    r.core.remove_password();
    wait(&r.core, "keyringNotChanged", |v| {
        v.message == "keyringNotChanged"
    });
    let core = restart(&r);
    assert_eq!(core.view().message, "keyringNotChanged");
    let attempts = r.fixture.auth_attempts();
    core.set_password(password(PASSWORD));
    wait(&core, "reachable", |v| v.ssh == "reachable");
    assert_eq!(r.fixture.auth_attempts(), attempts + 1);
    assert_eq!(
        r.settings.get_str("tablet.password_withdrawn").as_deref(),
        Some(""),
        "the new password replaced the withdrawn one"
    );
}

/// A rig whose confirmed key (`confirmed`, else the fixture's) has the right password in the
/// keyring and whose settings hold `markers` (`tablet.password_withdrawn`).
fn with_markers(confirmed: Option<&'static str>, markers: String) -> Rig {
    build(
        None,
        Port::Fixture,
        Box::new(move |settings, secrets, fixture, rt| {
            let fingerprint = confirmed.map_or_else(|| fixture.fingerprint(), str::to_owned);
            settings.set_str("tablet.address", "127.0.0.1");
            settings.set_str("tablet.host_key_fp", &fingerprint);
            settings.set_str("tablet.password_withdrawn", &markers);
            rt.block_on(secrets.set(&key(&fingerprint), password(PASSWORD)))
                .unwrap();
        }),
    )
}

/// [`with_markers`] for the fixture's key and a keyring that refuses every delete from the start;
/// returns once the start's own retry has failed.
fn with_refused_markers(markers: String) -> Rig {
    let r = build(
        None,
        Port::Fixture,
        Box::new(move |settings, secrets, fixture, rt| {
            secrets.fail_delete.store(true, Ordering::SeqCst);
            settings.set_str("tablet.address", "127.0.0.1");
            settings.set_str("tablet.host_key_fp", &fixture.fingerprint());
            settings.set_str(MARKER_KEY, &markers);
            rt.block_on(secrets.set(&key(&fixture.fingerprint()), password(PASSWORD)))
                .unwrap();
        }),
    );
    wait_until("the start's retry", || {
        r.secrets.answered_deletes.load(Ordering::SeqCst) == 1
    });
    r
}

/// `n` synthetic markers, oldest first: `192.0.2.<k> SHA256:seed<k>`.
fn seeded(n: usize) -> Vec<String> {
    (0..n)
        .map(|k| format!("192.0.2.{k} SHA256:seed{k}"))
        .collect()
}

fn markers(r: &Rig) -> Vec<String> {
    r.settings
        .get_str("tablet.password_withdrawn")
        .unwrap_or_default()
        .split(';')
        .filter(|m| !m.is_empty())
        .map(str::to_owned)
        .collect()
}

#[test]
fn a_replaced_key_has_its_withdrawn_password_deleted() {
    let r = with_markers(Some(OLD_KEY), format!("127.0.0.1 {OLD_KEY}"));
    assert_eq!(r.core.view().message, "keyringNotChanged");
    // The keyring refuses until the key is accepted, so the delete is the accept's own.
    r.secrets.fail_delete.store(true, Ordering::SeqCst);
    r.core.check();
    wait(&r.core, "hostKeyChanged", |v| v.ssh == "hostKeyChanged");
    wait_until("the check's retry", || {
        r.secrets.answered_deletes.load(Ordering::SeqCst) == 1
    });
    r.secrets.fail_delete.store(false, Ordering::SeqCst);
    accept_shown(&r);
    let v = wait(&r.core, "passwordNeeded", |v| v.message == "passwordNeeded");
    assert_eq!(v.ssh, "authNeeded");
    assert!(markers(&r).is_empty(), "the marker went with the delete");
    assert_eq!(stored_password(&r, OLD_KEY), None, "the password is gone");
    assert_eq!(
        stored_password(&r, &r.fixture.fingerprint()),
        None,
        "never moved to the new key"
    );
    assert_eq!(r.fixture.auth_attempts(), 0);
}

#[test]
fn a_replaced_key_keeps_its_withdrawal_when_the_delete_fails() {
    let r = with_markers(Some(OLD_KEY), format!("127.0.0.1 {OLD_KEY}"));
    r.secrets.fail_delete.store(true, Ordering::SeqCst);
    let reads = r.secrets.gets.load(Ordering::SeqCst);
    r.core.check();
    wait(&r.core, "hostKeyChanged", |v| v.ssh == "hostKeyChanged");
    accept_shown(&r);
    let v = wait(&r.core, "the accept", |v| {
        v.ssh == "notChecked" && v.host_key_fingerprint == r.fixture.fingerprint()
    });
    assert_eq!(
        v.message, "oldPasswordKept",
        "the removal has not happened: shown, with what helps now (Remove acts on the new key)"
    );
    let new_key = format!("127.0.0.1 {}", r.fixture.fingerprint());
    assert_eq!(
        markers(&r),
        [format!("127.0.0.1 {OLD_KEY}"), new_key.clone()],
        "the marker stays, and the new key starts withdrawn: nothing was moved to it"
    );
    assert!(stored_password(&r, OLD_KEY).is_some());
    assert_eq!(
        r.settings.get_str("tablet.host_key_fp").as_deref(),
        Some(r.fixture.fingerprint().as_str()),
        "the new key is trusted"
    );
    assert_eq!(
        r.secrets.gets.load(Ordering::SeqCst),
        reads,
        "the withdrawn password is never read"
    );
    // A later check goes on with the new key: what the keyring may hold for it is deleted first,
    // which the keyring still refuses. The old password stays untouched and unused.
    r.core.check();
    let v = wait(&r.core, "the check", |v| {
        v.ssh == "notChecked" && v.message == "keyringNotChanged"
    });
    assert!(!v.has_password);
    assert_eq!(markers(&r), [format!("127.0.0.1 {OLD_KEY}"), new_key]);
    assert_eq!(r.fixture.auth_attempts(), 0);
    assert_eq!(r.secrets.gets.load(Ordering::SeqCst), reads);
    // Once the keyring deletes again, both go, and the new key's password is asked for.
    r.secrets.fail_delete.store(false, Ordering::SeqCst);
    r.core.check();
    let v = wait(&r.core, "passwordNeeded", |v| v.message == "passwordNeeded");
    assert_eq!(v.ssh, "authNeeded");
    wait_until("the markers", || markers(&r).is_empty());
    assert_eq!(stored_password(&r, OLD_KEY), None);
    assert_eq!(r.fixture.auth_attempts(), 0);
}

#[test]
fn a_marker_goes_only_with_its_delete() {
    // Eight markers waiting (the soft bound); the oldest one's password is still in the keyring,
    // which refuses every delete while the core starts.
    let seeds = seeded(8);
    let r = with_refused_markers(seeds.join(";"));
    r.rt.block_on(
        r.secrets
            .set(&key("SHA256:seed0"), password("seed-password")),
    )
    .unwrap();
    let fingerprint = r.fixture.fingerprint();
    // Then it is open, and cannot delete only the current key's password (an error of that item:
    // a locked keyring would not be asked for the older delete at once, G29 Minor 4).
    r.secrets.broken.lock().unwrap().push(fingerprint.clone());
    r.secrets.fail_delete.store(false, Ordering::SeqCst);
    r.core.remove_password();
    wait(&r.core, "keyringNotChanged", |v| {
        v.message == "keyringNotChanged"
    });
    let mut expected: Vec<String> = seeds[1..].to_vec();
    expected.push(format!("127.0.0.1 {fingerprint}"));
    // The refusal's message and the oldest marker's removal are separate updates: wait for the second
    // too, not only the message (under load the removal can land after the message).
    wait_until("the oldest marker's removal", || markers(&r) == expected);
    assert_eq!(
        markers(&r),
        expected,
        "the oldest went once its delete succeeded"
    );
    assert_eq!(stored_password(&r, "SHA256:seed0"), None);
}

#[test]
fn markers_stay_while_the_keyring_refuses_every_delete() {
    let seeds = seeded(8);
    let r = with_refused_markers(seeds.join(";"));
    r.core.remove_password();
    wait(&r.core, "keyringNotChanged", |v| {
        v.message == "keyringNotChanged"
    });
    let mut expected = seeds.clone();
    expected.push(format!("127.0.0.1 {}", r.fixture.fingerprint()));
    assert_eq!(
        markers(&r),
        expected,
        "no marker dropped past the soft bound"
    );
}

#[test]
fn past_the_hard_bound_a_removal_is_refused_visibly() {
    let seeds = seeded(64);
    let r = with_refused_markers(seeds.join(";"));
    r.core.remove_password();
    let v = wait(&r.core, "withdrawalsFull", |v| {
        v.message == "withdrawalsFull"
    });
    assert!(
        v.has_password,
        "the password is still there, and the user is told"
    );
    assert_eq!(markers(&r), seeds, "no marker dropped, none added");
    assert_eq!(
        pl_logic::logic::device::message_text("withdrawalsFull", ""),
        "Paperline could not remove the password: the system keyring refused, and too many earlier removals are still waiting. Unlock the keyring and try again."
    );
    // The removal did not happen: the password works as before.
    r.core.check();
    wait(&r.core, "reachable", |v| v.ssh == "reachable");
}

// ---- G29 item 1: the marker is confirmed saved, or the user is told.

/// Asks for the removal while the keyring refuses; returns the marker a restart must find.
fn refuse_removal(r: &Rig) -> String {
    r.secrets.fail_delete.store(true, Ordering::SeqCst);
    r.core.remove_password();
    wait(&r.core, "keyringNotChanged", |v| {
        v.message == "keyringNotChanged"
    });
    format!("127.0.0.1 {}", r.fixture.fingerprint())
}

#[test]
fn a_lost_marker_write_is_sent_again_until_it_is_saved() {
    let r = reachable();
    r.settings.lose.store(3, Ordering::SeqCst);
    let marker = refuse_removal(&r);
    wait_until("the marker in the file", || {
        r.settings.saved(MARKER_KEY) == marker
    });
    assert_eq!(
        r.settings.asked.load(Ordering::SeqCst),
        4,
        "3 lost, 1 saved"
    );
    assert_eq!(r.core.view().message, "keyringNotChanged", "nothing to add");
    // After a restart from the file the password is still withdrawn.
    let attempts = r.fixture.auth_attempts();
    let (core, _) = restart_from_file(&r);
    assert_eq!(core.view().message, "keyringNotChanged");
    core.check();
    stays(&core, Duration::from_millis(500), |v| v.ssh != "reachable");
    assert_eq!(r.fixture.auth_attempts(), attempts);
}

#[test]
fn a_marker_write_nobody_answers_is_sent_again() {
    let r = reachable();
    r.settings.unanswered.store(1, Ordering::SeqCst);
    let marker = refuse_removal(&r);
    assert_eq!(r.settings.saved(MARKER_KEY), "", "not saved yet");
    wait_until("the marker in the file", || {
        r.settings.saved(MARKER_KEY) == marker
    });
    assert_eq!(r.settings.asked.load(Ordering::SeqCst), 2);
}

#[test]
fn a_marker_that_cannot_be_saved_is_shown_and_keeps_the_password_unused() {
    let r = reachable();
    let attempts = r.fixture.auth_attempts();
    r.settings.fail_saves.store(true, Ordering::SeqCst);
    let marker = refuse_removal(&r);
    let v = wait(&r.core, "withdrawalNotSaved", |v| {
        v.message == "withdrawalNotSaved"
    });
    assert!(v.has_password, "the keyring still holds it");
    assert_eq!(
        r.settings.asked.load(Ordering::SeqCst),
        5,
        "sent once and again four times before the message"
    );
    assert_eq!(r.settings.saved(MARKER_KEY), "");
    // In this session the password stays unused, whatever the file says.
    let reads = r.secrets.gets.load(Ordering::SeqCst);
    r.core.check();
    let v = wait(&r.core, "the check's end", |v| v.ssh == "notChecked");
    assert!(v.has_password);
    wait(&r.core, "the message again", |v| {
        v.message == "withdrawalNotSaved"
    });
    assert_eq!(r.fixture.auth_attempts(), attempts);
    assert_eq!(r.secrets.gets.load(Ordering::SeqCst), reads);
    // Sent on and on: once the disk has room again, the marker is saved and the message says what
    // is still true.
    r.settings.fail_saves.store(false, Ordering::SeqCst);
    wait(&r.core, "keyringNotChanged", |v| {
        v.message == "keyringNotChanged"
    });
    assert_eq!(r.settings.saved(MARKER_KEY), marker);
}

#[test]
fn an_unsaved_marker_is_no_longer_reported_once_the_password_is_gone() {
    let r = reachable();
    r.settings.fail_saves.store(true, Ordering::SeqCst);
    refuse_removal(&r);
    wait(&r.core, "withdrawalNotSaved", |v| {
        v.message == "withdrawalNotSaved"
    });
    // What the message asks for: unlock the keyring, check again. The saves still fail.
    r.secrets.fail_delete.store(false, Ordering::SeqCst);
    r.core.check();
    let v = wait(&r.core, "passwordNeeded", |v| v.message == "passwordNeeded");
    assert!(!v.has_password);
    assert_eq!(stored_password(&r, &r.fixture.fingerprint()), None);
}

/// A marker cleared while nobody said whether that was saved may be out of the file: the next
/// withdrawal of the same password must not pass for saved.
#[test]
fn a_marker_the_file_may_have_lost_does_not_pass_for_saved() {
    let r = reachable();
    let marker = refuse_removal(&r);
    assert_eq!(r.settings.saved(MARKER_KEY), marker);
    r.settings.unanswered.store(1, Ordering::SeqCst);
    r.secrets.fail_delete.store(false, Ordering::SeqCst);
    r.core.remove_password();
    wait(&r.core, "the removal", |v| !v.has_password);
    // The save of another setting stores the cleared markers, and the lane does not hear of it.
    r.settings.set_bool("sync.at_startup", false);
    assert_eq!(r.settings.saved(MARKER_KEY), "");
    r.settings.fail_saves.store(true, Ordering::SeqCst);
    r.core.set_password(password(PASSWORD));
    wait(&r.core, "the new password", |v| {
        v.ssh == "reachable" && v.has_password
    });
    refuse_removal(&r);
    wait(&r.core, "withdrawalNotSaved", |v| {
        v.message == "withdrawalNotSaved"
    });
}

#[test]
fn a_removal_is_recorded_before_the_keyring_answers() {
    let r = reachable();
    // The keyring asks the user to unlock it; meanwhile the app is quit.
    r.secrets.delete_delay_ms.store(1_500, Ordering::SeqCst);
    r.core.remove_password();
    wait_until("the delete", || {
        r.secrets.deletes.load(Ordering::SeqCst) == 1
    });
    let marker = format!("127.0.0.1 {}", r.fixture.fingerprint());
    assert_eq!(r.settings.saved(MARKER_KEY), marker, "while it waits");
    let (core, _) = restart_from_file(&r);
    let v = core.view();
    assert!(v.has_password);
    assert_eq!(v.message, "keyringNotChanged");
    // Once the delete succeeded nothing is left to remember.
    wait(&r.core, "the removal", |v| !v.has_password);
    wait_until("the cleared marker", || {
        r.settings.saved(MARKER_KEY).is_empty()
    });
    assert_eq!(r.core.view().message, "");
}

#[test]
fn a_successful_removal_takes_the_refusal_off_the_screen() {
    let r = reachable();
    refuse_removal(&r);
    r.secrets.fail_delete.store(false, Ordering::SeqCst);
    r.core.remove_password();
    let v = wait(&r.core, "the removal", |v| !v.has_password);
    assert_eq!(stored_password(&r, &r.fixture.fingerprint()), None);
    let v = if v.message.is_empty() {
        v
    } else {
        wait(&r.core, "no message", |v| v.message.is_empty())
    };
    assert!(!v.has_password);
    assert!(markers(&r).is_empty());
}

// ---- G29 item 2: pending deletes are tried again whenever the keyring works.

/// A rig whose tablet key was replaced while the keyring refused to delete the withdrawn password
/// of the old one: the marker of `OLD_KEY` waits and the fixture's key is confirmed.
fn old_key_waits() -> Rig {
    let r = with_markers(Some(OLD_KEY), format!("127.0.0.1 {OLD_KEY}"));
    r.secrets.fail_delete.store(true, Ordering::SeqCst);
    r.core.check();
    wait(&r.core, "hostKeyChanged", |v| v.ssh == "hostKeyChanged");
    accept_shown(&r);
    wait(&r.core, "oldPasswordKept", |v| {
        v.message == "oldPasswordKept"
    });
    assert_eq!(
        markers(&r),
        [
            format!("127.0.0.1 {OLD_KEY}"),
            format!("127.0.0.1 {}", r.fixture.fingerprint())
        ],
        "the new key starts withdrawn: nothing was moved to it"
    );
    r
}

#[test]
fn an_old_keys_password_goes_with_the_next_keyring_operation_that_works() {
    let r = old_key_waits();
    r.secrets.fail_delete.store(false, Ordering::SeqCst);
    // The user gives the password for the new key: the keyring takes it, so it works again.
    r.core.set_password(password(PASSWORD));
    wait(&r.core, "reachable", |v| v.ssh == "reachable");
    wait_until("the old marker", || markers(&r).is_empty());
    assert_eq!(stored_password(&r, OLD_KEY), None);
    assert_eq!(
        stored_password(&r, &r.fixture.fingerprint()).as_deref(),
        Some(PASSWORD.as_bytes()),
        "the new key's password is untouched"
    );
}

#[test]
fn a_check_retries_an_old_keys_delete_and_settles_the_message() {
    let r = old_key_waits();
    let v = r.core.view();
    assert_eq!(
        pl_logic::logic::device::message_text(v.message, ""),
        "Paperline could not delete the password stored for the tablet's previous SSH key: the system keyring refused. Paperline does not use that password. Unlock the keyring, then check the tablet again."
    );
    // The check it asks for helps, even when the tablet itself is away.
    r.secrets.fail_delete.store(false, Ordering::SeqCst);
    r.settings.set_str("tablet.address", "127.0.0.2");
    r.core.address_changed();
    r.core.check();
    wait(&r.core, "the check", |v| v.message == "unreachable");
    wait_until("the old marker", || markers(&r).is_empty());
    assert_eq!(stored_password(&r, OLD_KEY), None);
}

#[test]
fn a_start_with_a_working_keyring_deletes_what_still_waits() {
    let r = old_key_waits();
    // The user gives the new key's password: the keyring stores it, and still refuses deletes.
    r.core.set_password(password(PASSWORD));
    wait(&r.core, "reachable", |v| v.ssh == "reachable");
    assert_eq!(markers(&r), [format!("127.0.0.1 {OLD_KEY}")]);
    r.secrets.fail_delete.store(false, Ordering::SeqCst);
    let attempts = r.fixture.auth_attempts();
    let (core, settings) = restart_from_file(&r);
    wait(&core, "the stored password", |v| v.has_password);
    wait_until("the old marker", || settings.saved(MARKER_KEY).is_empty());
    assert_eq!(stored_password(&r, OLD_KEY), None);
    assert_eq!(core.view().message, "");
    assert_eq!(
        r.fixture.auth_attempts(),
        attempts,
        "nothing reaches the tablet"
    );
}

#[test]
fn the_oldest_deletes_come_first_and_a_round_is_bounded() {
    let seeds = seeded(12);
    let r = with_refused_markers(seeds.join(";"));
    let deletes = r.secrets.deletes.load(Ordering::SeqCst);
    r.core.check();
    wait(&r.core, "reachable", |v| v.ssh == "reachable");
    wait_until("the check's retry", || {
        r.secrets.deletes.load(Ordering::SeqCst) > deletes
    });
    stays(&r.core, Duration::from_millis(200), |v| {
        v.ssh == "reachable"
    });
    assert_eq!(
        r.secrets.deletes.load(Ordering::SeqCst),
        deletes + 1,
        "a locked keyring is asked once per command, not once per marker"
    );
    assert_eq!(markers(&r), seeds);
    r.secrets.fail_delete.store(false, Ordering::SeqCst);
    r.core.check();
    wait_until("the first round", || markers(&r).len() < 12);
    assert_eq!(markers(&r), seeds[8..], "the eight oldest");
    r.core.check();
    wait_until("the second round", || markers(&r).is_empty());
}

#[test]
fn one_password_that_cannot_be_deleted_does_not_hold_up_the_others() {
    let seeds = seeded(3);
    let r = with_refused_markers(seeds.join(";"));
    let fingerprint = r.fixture.fingerprint();
    r.secrets
        .broken
        .lock()
        .unwrap()
        .extend(["SHA256:seed0".to_owned(), fingerprint.clone()]);
    r.secrets.fail_delete.store(false, Ordering::SeqCst);
    // The removal itself fails for this password only; the next check tries the others too.
    r.core.remove_password();
    wait(&r.core, "keyringNotChanged", |v| {
        v.message == "keyringNotChanged"
    });
    r.core.check();
    let own = format!("127.0.0.1 {fingerprint}");
    wait_until("the retry", || {
        markers(&r) == [seeds[0].clone(), own.clone()]
    });
    let v = r.core.view();
    assert_eq!((v.ssh, v.message), ("notChecked", "keyringNotChanged"));
    assert_eq!(r.fixture.auth_attempts(), 0);
}

#[test]
fn a_retry_never_deletes_a_password_given_since() {
    // The tablet goes back to a key whose password was withdrawn earlier, and the current key's
    // password moves there: it replaces the withdrawn one, so its marker goes.
    let r = build(
        None,
        Port::Fixture,
        Box::new(|settings, secrets, fixture, rt| {
            settings.set_str("tablet.address", "127.0.0.1");
            settings.set_str("tablet.host_key_fp", OLD_KEY);
            settings.set_str(MARKER_KEY, &format!("127.0.0.1 {}", fixture.fingerprint()));
            secrets.fail_delete.store(true, Ordering::SeqCst);
            rt.block_on(secrets.set(&key(&fixture.fingerprint()), password("withdrawn")))
                .unwrap();
            rt.block_on(secrets.set(&key(OLD_KEY), password(PASSWORD)))
                .unwrap();
        }),
    );
    wait(&r.core, "the stored password", |v| v.has_password);
    r.core.check();
    wait(&r.core, "hostKeyChanged", |v| v.ssh == "hostKeyChanged");
    r.secrets.fail_delete.store(false, Ordering::SeqCst);
    accept_shown(&r);
    let v = wait(&r.core, "the check's end", |v| {
        v.ssh == "reachable" || v.ssh == "authNeeded"
    });
    assert_eq!(v.ssh, "reachable", "{v:?}");
    wait_until("the marker", || markers(&r).is_empty());
    assert_eq!(
        stored_password(&r, &r.fixture.fingerprint()).as_deref(),
        Some(PASSWORD.as_bytes())
    );
}

#[test]
fn a_moved_passwords_old_copy_is_withdrawn_when_its_delete_fails() {
    let r = build(
        None,
        Port::Fixture,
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
    r.secrets.fail_delete.store(true, Ordering::SeqCst);
    accept_shown(&r);
    let v = wait(&r.core, "reachable", |v| v.ssh == "reachable");
    assert_eq!(v.message, "", "the move itself worked");
    // Removing the password later leaves no readable copy under the old key.
    assert_eq!(markers(&r), [format!("127.0.0.1 {OLD_KEY}")]);
    assert!(stored_password(&r, OLD_KEY).is_some());
    r.secrets.fail_delete.store(false, Ordering::SeqCst);
    r.core.remove_password();
    wait(&r.core, "the removal", |v| !v.has_password);
    wait_until("the old copy", || stored_password(&r, OLD_KEY).is_none());
}

#[test]
fn a_full_command_queue_says_so() {
    let r = reachable();
    // A slow keyring delete holds the lane while more commands than it queues arrive.
    r.secrets.delete_delay_ms.store(1500, Ordering::SeqCst);
    r.core.remove_password();
    std::thread::sleep(Duration::from_millis(100));
    for _ in 0..pl_logic::logic::device::LANE_DEPTH + 4 {
        r.core.remove_password();
    }
    assert_eq!(
        r.core.view().message,
        "busy",
        "a command that was not run says so"
    );
    r.secrets.delete_delay_ms.store(0, Ordering::SeqCst);
    // The lane recovers: a check after the queue drained runs (the queued removes take
    // microseconds once the slow one is done).
    wait(&r.core, "the slow delete", |v| !v.has_password);
    std::thread::sleep(Duration::from_millis(500));
    r.core.check();
    let v = wait(&r.core, "the check", |v| v.ssh == "authNeeded");
    assert_eq!(v.message, "passwordNeeded");
}

// ---- G29 fix round 1 (m1-task-G29-review.md: C1, I1, I2, Minors 1, 3, 4, 5).

/// C1: a session whose keyring keeps nothing after it (no Secret Service: memory) cannot delete
/// from the system keyring, so it never clears a marker, and it never stands in the way of a
/// password given for the session.
#[test]
fn a_session_without_the_system_keyring_keeps_a_removal_for_the_next() {
    // Session 1: the system keyring refuses the delete; the removal is saved.
    let r = reachable();
    let fingerprint = r.fixture.fingerprint();
    let marker = refuse_removal(&r);
    assert_eq!(r.settings.saved(MARKER_KEY), marker);
    // Session 2: no Secret Service; the app keeps secrets in memory for this session.
    let second = Arc::new(r.settings.reread());
    let core = restart_with_keyring(&r, &second, Arc::new(MemoryStore::new()));
    core.check();
    let v = wait(&core, "the check's end", |v| {
        matches!(v.ssh, "authNeeded" | "reachable")
    });
    assert_eq!(v.message, "passwordNeeded");
    assert!(!v.has_password);
    assert_eq!(second.saved(MARKER_KEY), marker, "the removal still waits");
    // A password given for this session is used, every time, then removed.
    core.set_password(password(PASSWORD));
    wait(&core, "reachable", |v| v.ssh == "reachable");
    core.check();
    wait(&core, "reachable again", |v| {
        v.ssh == "reachable" && r.fixture.auth_attempts() == 3
    });
    core.remove_password();
    wait(&core, "the removal", |v| !v.has_password);
    assert_eq!(second.saved(MARKER_KEY), marker, "the removal still waits");
    let attempts = r.fixture.auth_attempts();
    // Session 3: the system keyring is back and still holds the removed password.
    let third = Arc::new(second.reread());
    let core = restart_with(&r, &third);
    let v = core.view();
    assert_eq!(
        (v.has_password, v.message),
        (true, "keyringNotChanged"),
        "shown as a removal that has not happened, not as a stored password"
    );
    core.check();
    let v = wait(&core, "the check", |v| {
        v.ssh == "notChecked" && v.message == "keyringNotChanged"
    });
    assert!(v.has_password);
    assert_eq!(r.fixture.auth_attempts(), attempts, "never used");
    r.secrets.fail_delete.store(false, Ordering::SeqCst);
    core.check();
    let v = wait(&core, "passwordNeeded", |v| v.message == "passwordNeeded");
    assert!(!v.has_password);
    assert_eq!(stored_password(&r, &fingerprint), None);
    assert_eq!(r.fixture.auth_attempts(), attempts, "never used");
    wait_until("the cleared marker", || third.saved(MARKER_KEY).is_empty());
}

/// I1: settings that were lost (damaged, deleted or reset: the bridge tests the files) take the
/// markers with them; a key confirmed again never uses what the keyring still holds for it.
#[test]
fn a_key_confirmed_after_the_settings_were_lost_never_uses_a_leftover() {
    let r = build(
        None,
        Port::Fixture,
        Box::new(|settings, secrets, fixture, rt| {
            // Only the address was entered again; the keyring still holds the removed password.
            settings.set_str("tablet.address", "127.0.0.1");
            rt.block_on(secrets.set(&key(&fixture.fingerprint()), password(PASSWORD)))
                .unwrap();
        }),
    );
    r.core.check();
    wait(&r.core, "hostKeyUnknown", |v| v.ssh == "hostKeyUnknown");
    accept_shown(&r);
    let v = wait(&r.core, "the check's end", |v| {
        matches!(v.ssh, "authNeeded" | "reachable")
    });
    assert_eq!(v.message, "passwordNeeded", "{v:?}");
    assert_eq!(r.fixture.auth_attempts(), 0, "the leftover was never sent");
    assert_eq!(stored_password(&r, &r.fixture.fingerprint()), None);
    assert!(markers(&r).is_empty());
}

/// I1: a key change whose move failed (a locked keyring) leaves the old key's password marked, so
/// a Remove on the new key and the old key's return never make it usable again.
#[test]
fn a_failed_move_never_leaves_the_old_keys_password_usable() {
    let r = build(
        None,
        Port::Switch,
        Box::new(|settings, secrets, fixture, rt| {
            settings.set_str("tablet.address", "127.0.0.1");
            settings.set_str("tablet.host_key_fp", &fixture.fingerprint());
            rt.block_on(secrets.set(&key(&fixture.fingerprint()), password(PASSWORD)))
                .unwrap();
        }),
    );
    let first = r.fixture.fingerprint();
    let second = r.second.as_ref().unwrap().fingerprint();
    let attempts = || r.fixture.auth_attempts() + r.second.as_ref().unwrap().auth_attempts();
    wait(&r.core, "the stored password", |v| v.has_password);
    r.core.check();
    wait(&r.core, "reachable", |v| v.ssh == "reachable");
    assert_eq!(attempts(), 1);
    // The tablet shows another key while the keyring is locked: nothing can be moved.
    r.switch.store(true, Ordering::SeqCst);
    r.secrets.fail_get.store(true, Ordering::SeqCst);
    r.secrets.fail_delete.store(true, Ordering::SeqCst);
    r.core.check();
    wait(&r.core, "hostKeyChanged", |v| v.ssh == "hostKeyChanged");
    accept_shown(&r);
    wait(&r.core, "the accept's check", |v| {
        v.ssh == "notChecked"
            && v.host_key_fingerprint == second
            && matches!(v.message, "keyringNotChanged" | "keyringLocked")
    });
    // The user removes the password: Remove acts on the new key; the keyring still refuses.
    let answered = r.secrets.answered_deletes.load(Ordering::SeqCst);
    r.core.remove_password();
    wait_until("the removal's delete", || {
        r.secrets.answered_deletes.load(Ordering::SeqCst) > answered
    });
    wait(&r.core, "keyringNotChanged", |v| {
        v.message == "keyringNotChanged"
    });
    // The first key comes back (a second tablet, or an update rolled back); reads work again.
    r.switch.store(false, Ordering::SeqCst);
    r.secrets.fail_get.store(false, Ordering::SeqCst);
    r.core.check();
    wait(&r.core, "hostKeyChanged", |v| {
        v.ssh == "hostKeyChanged" && v.host_key_fingerprint == first
    });
    accept_shown(&r);
    wait(&r.core, "the accept", |v| {
        v.ssh == "notChecked" && v.host_key_fingerprint == first
    });
    r.core.check();
    let v = wait(&r.core, "the check's end", |v| {
        v.ssh == "reachable" || (v.ssh == "notChecked" && v.message == "keyringNotChanged")
    });
    assert_eq!(v.ssh, "notChecked", "{v:?}");
    assert_eq!(attempts(), 1, "the old key's password was never sent again");
    assert!(stored_password(&r, &first).is_some());
    // Once the keyring deletes again, it goes, and the password is asked for.
    r.secrets.fail_delete.store(false, Ordering::SeqCst);
    r.core.check();
    let v = wait(&r.core, "passwordNeeded", |v| v.message == "passwordNeeded");
    assert!(!v.has_password);
    assert_eq!(stored_password(&r, &first), None);
    assert_eq!(attempts(), 1);
}

/// The lane waits (an unlock prompt for another key's delete) while the user asks for `ask`; the
/// app is quit before the keyring answers. Returns the core of the next start.
fn quit_while_the_lane_waits(r: &Rig, ask: impl FnOnce(&Arc<DeviceCore>)) -> Arc<DeviceCore> {
    r.settings.set_str(MARKER_KEY, "192.0.2.9 SHA256:seed9");
    r.secrets.delete_delay_ms.store(3_000, Ordering::SeqCst);
    let deletes = r.secrets.deletes.load(Ordering::SeqCst);
    r.core.check();
    wait_until("the retried delete", || {
        r.secrets.deletes.load(Ordering::SeqCst) == deletes + 1
    });
    ask(&r.core);
    let (core, _) = restart_from_file(r);
    r.secrets.delete_delay_ms.store(0, Ordering::SeqCst);
    core
}

/// I2: a Remove is recorded when the user asks, not when the lane reaches it.
#[test]
fn a_removal_asked_while_the_lane_waits_survives_a_quit() {
    let r = reachable();
    let core = quit_while_the_lane_waits(&r, |core| core.remove_password());
    let attempts = r.fixture.auth_attempts();
    let v = core.view();
    assert_eq!((v.has_password, v.message), (true, "keyringNotChanged"));
    core.check();
    let v = wait(&core, "passwordNeeded", |v| v.message == "passwordNeeded");
    assert!(!v.has_password);
    assert_eq!(r.fixture.auth_attempts(), attempts, "never used");
    assert_eq!(stored_password(&r, &r.fixture.fingerprint()), None);
}

/// I2: so is a Forget, as far as the password goes (the key itself is forgotten when the lane
/// reaches the command).
#[test]
fn a_forget_asked_while_the_lane_waits_survives_a_quit() {
    let r = reachable();
    let core = quit_while_the_lane_waits(&r, |core| core.forget_host_key());
    let attempts = r.fixture.auth_attempts();
    let v = core.view();
    assert_eq!((v.has_password, v.message), (true, "keyringNotChanged"));
    core.check();
    wait(&core, "passwordNeeded", |v| v.message == "passwordNeeded");
    assert_eq!(r.fixture.auth_attempts(), attempts, "never used");
}

/// I2: a password stored by a command queued before the Remove does not take the recorded
/// removal back: quitting before the lane reaches the Remove keeps it.
#[test]
fn a_password_stored_before_a_removal_does_not_cancel_it() {
    let r = reachable();
    let reads = r.secrets.gets.load(Ordering::SeqCst);
    r.secrets.hold_get.store(true, Ordering::SeqCst);
    r.core.check();
    wait_until("the check's read", || {
        r.secrets.gets.load(Ordering::SeqCst) == reads + 1
    });
    // Both wait behind the check: a new password, then the removal.
    r.core.set_password(password(PASSWORD));
    r.core.remove_password();
    r.secrets.release.notify_one();
    // The new password was stored, and the check after it waits for the keyring again.
    wait_until("the next read", || {
        r.secrets.gets.load(Ordering::SeqCst) == reads + 2
    });
    let (core, _) = restart_from_file(&r);
    let v = core.view();
    assert_eq!((v.has_password, v.message), (true, "keyringNotChanged"));
    r.secrets.hold_get.store(false, Ordering::SeqCst);
    r.secrets.release.notify_one();
    wait(&r.core, "the removal", |v| !v.has_password);
}

/// Minor 1: `withdrawalNotSaved` stays while it is true, whatever else a check or a discovery
/// says (only a key waiting for confirmation goes first).
#[test]
fn an_unsaved_removal_stays_shown_over_other_messages() {
    let r = build(
        Some(lan()),
        Port::Fixture,
        Box::new(|settings, secrets, fixture, rt| {
            settings.set_str("tablet.address", "127.0.0.1");
            settings.set_str("tablet.host_key_fp", &fixture.fingerprint());
            rt.block_on(secrets.set(&key(&fixture.fingerprint()), password(PASSWORD)))
                .unwrap();
        }),
    );
    wait(&r.core, "the stored password", |v| v.has_password);
    r.settings.fail_saves.store(true, Ordering::SeqCst);
    refuse_removal(&r);
    wait(&r.core, "withdrawalNotSaved", |v| {
        v.message == "withdrawalNotSaved"
    });
    // The tablet is asleep.
    r.settings.set_str("tablet.address", "127.0.0.2");
    r.core.address_changed();
    let answered = r.secrets.answered_deletes.load(Ordering::SeqCst);
    r.core.check();
    wait_until("the check's retry", || {
        r.secrets.answered_deletes.load(Ordering::SeqCst) > answered
    });
    wait(&r.core, "withdrawalNotSaved", |v| {
        v.message == "withdrawalNotSaved"
    });
    stays(&r.core, Duration::from_millis(300), |v| {
        v.message == "withdrawalNotSaved"
    });
    // A discovery clears the message as it starts, and finds nothing.
    r.core.discover();
    assert_eq!(r.core.view().message, "withdrawalNotSaved");
    wait(&r.core, "the discovery's end", |v| v.state == "notFound");
    let v = wait(&r.core, "withdrawalNotSaved", |v| {
        v.message == "withdrawalNotSaved"
    });
    assert!(v.has_password);
}

/// Minor 1: a Backup clears the message as it starts; an unsaved removal of an earlier key's
/// password comes back at once, and after the backup's end.
#[test]
fn a_backup_keeps_an_unsaved_removal_shown() {
    let r = build(
        None,
        Port::Fixture,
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
    // The password moves to the new key; the old copy cannot be deleted, nor its marker saved.
    r.secrets.fail_delete.store(true, Ordering::SeqCst);
    r.settings.fail_saves.store(true, Ordering::SeqCst);
    accept_shown(&r);
    wait(&r.core, "reachable", |v| v.ssh == "reachable");
    wait(&r.core, "withdrawalNotSaved", |v| {
        v.message == "withdrawalNotSaved"
    });
    r.core.backup();
    assert_eq!(r.core.view().message, "withdrawalNotSaved");
    let v = wait(&r.core, "backup end", backup_ended);
    assert_eq!(v.backup_state, "verified");
    let v = wait(&r.core, "withdrawalNotSaved", |v| {
        v.message == "withdrawalNotSaved"
    });
    assert_eq!(v.backup_state, "verified");
}

/// Minor 1: a removed password the keyring still holds is never shown as stored without the
/// message that says so (here after a check of a sleeping tablet).
#[test]
fn a_removed_password_is_never_shown_as_stored_without_its_message() {
    let r = reachable();
    refuse_removal(&r);
    r.settings.set_str("tablet.address", "127.0.0.2");
    r.core.address_changed();
    let answered = r.secrets.answered_deletes.load(Ordering::SeqCst);
    r.core.check();
    wait_until("the check's retry", || {
        r.secrets.answered_deletes.load(Ordering::SeqCst) > answered
    });
    let v = wait(&r.core, "keyringNotChanged", |v| {
        v.message == "keyringNotChanged"
    });
    assert!(v.has_password);
    stays(&r.core, Duration::from_millis(300), |v| {
        v.message == "keyringNotChanged"
    });
}

/// Minor 3: the start tries no pending delete unless the keyring gave a password back: a locked
/// keyring answers a search without a match too, and a delete would show its unlock prompt with
/// nobody having asked for anything.
#[test]
fn the_start_asks_the_keyring_for_no_delete_without_a_password_read() {
    let r = build(
        None,
        Port::Fixture,
        Box::new(|settings, secrets, fixture, rt| {
            settings.set_str("tablet.address", "127.0.0.1");
            settings.set_str("tablet.host_key_fp", &fixture.fingerprint());
            settings.set_str(MARKER_KEY, &format!("127.0.0.1 {OLD_KEY}"));
            rt.block_on(secrets.set(&key(OLD_KEY), password(PASSWORD)))
                .unwrap();
        }),
    );
    wait_until("the start's read", || {
        r.secrets.gets.load(Ordering::SeqCst) == 1
    });
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(r.secrets.deletes.load(Ordering::SeqCst), 0);
    // The user's first command may ask.
    r.core.check();
    wait_until("the old marker", || markers(&r).is_empty());
}

/// Minor 4: a keyring that has just refused a delete as locked is not asked for an older one at
/// once (each ask may be another unlock prompt).
#[test]
fn a_locked_keyring_is_not_asked_again_for_an_older_delete() {
    let r = with_refused_markers(seeded(8).join(";"));
    let deletes = r.secrets.deletes.load(Ordering::SeqCst);
    r.core.remove_password();
    wait(&r.core, "keyringNotChanged", |v| {
        v.message == "keyringNotChanged"
    });
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(r.secrets.deletes.load(Ordering::SeqCst), deletes + 1);
}

/// Minor 5: a removal that cannot be recorded (too many waiting) is said before the keyring
/// answers: quitting during its unlock prompt would lose it.
#[test]
fn a_removal_that_cannot_be_recorded_says_so_before_the_keyring_answers() {
    let r = with_refused_markers(seeded(64).join(";"));
    r.secrets.delete_delay_ms.store(1_500, Ordering::SeqCst);
    let deletes = r.secrets.deletes.load(Ordering::SeqCst);
    r.core.remove_password();
    wait_until("the delete", || {
        r.secrets.deletes.load(Ordering::SeqCst) == deletes + 1
    });
    assert_eq!(r.core.view().message, "withdrawalsFull");
    let v = wait(&r.core, "the refusal", |v| {
        r.secrets.answered_deletes.load(Ordering::SeqCst) > deletes
            && v.message == "withdrawalsFull"
    });
    assert!(v.has_password);
}

// ---- G29 fix round 2 (re-review R1-1, R1-2).

/// R1-1: at the bound, a session keyring (memory) cannot record a removal for the system keyring,
/// whose copy no marker would name: the removal is refused, as the screen says, and the password is
/// still shown as stored in every session that can use it.
#[test]
fn a_removal_a_memory_session_cannot_record_is_refused() {
    let seeds = seeded(64);
    let r = with_refused_markers(seeds.join(";"));
    let fingerprint = r.fixture.fingerprint();
    // Session 2: no Secret Service. The user gives the password for this session, then removes it.
    let second = Arc::new(r.settings.reread());
    let core = restart_with_keyring(&r, &second, Arc::new(MemoryStore::new()));
    core.set_password(password(PASSWORD));
    wait(&core, "reachable", |v| v.ssh == "reachable");
    core.remove_password();
    wait(&core, "withdrawalsFull", |v| v.message == "withdrawalsFull");
    let v = stays(&core, Duration::from_millis(500), |v| {
        v.message == "withdrawalsFull" && v.has_password
    });
    assert_eq!(v.ssh, "reachable");
    assert_eq!(
        second.saved(MARKER_KEY),
        seeds.join(";"),
        "no marker added, none dropped"
    );
    // Session 3: the system keyring again. Its copy was never said to be removed: it is shown as
    // stored before anything uses it, and while it is used.
    let third = Arc::new(second.reread());
    let core = restart_with(&r, &third);
    let v = wait(&core, "the stored password", |v| v.has_password);
    assert_eq!(v.message, "");
    let attempts = r.fixture.auth_attempts();
    core.check();
    let v = wait(&core, "reachable", |v| v.ssh == "reachable");
    assert!(v.has_password);
    assert_eq!(r.fixture.auth_attempts(), attempts + 1);
    assert!(stored_password(&r, &fingerprint).is_some());
}

/// R1-2: a Discover that finds nothing keeps a refused removal said (the card shows the not-found
/// text from the discovery's state, beside it).
#[test]
fn a_discovery_that_finds_nothing_keeps_the_removal_shown() {
    let r = build(
        Some(lan()),
        Port::Fixture,
        Box::new(|settings, secrets, fixture, rt| {
            settings.set_str("tablet.address", "127.0.0.1");
            settings.set_str("tablet.host_key_fp", &fixture.fingerprint());
            rt.block_on(secrets.set(&key(&fixture.fingerprint()), password(PASSWORD)))
                .unwrap();
        }),
    );
    wait(&r.core, "the stored password", |v| v.has_password);
    refuse_removal(&r);
    r.core.discover();
    wait(&r.core, "the discovery's end", |v| v.state == "notFound");
    let v = wait(&r.core, "keyringNotChanged", |v| {
        v.message == "keyringNotChanged"
    });
    assert_eq!(v.state, "notFound");
    assert!(v.has_password);
    stays(&r.core, Duration::from_millis(300), |v| {
        v.message == "keyringNotChanged" && v.state == "notFound"
    });
}

/// Captures every tracing event and span, with its target and fields, for the whole test process
/// (nextest runs each test in a process of its own).
mod capture {
    use std::collections::HashMap;
    use std::fmt::Write as _;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU64, Ordering};

    use tracing::field::{Field, Visit};
    use tracing::span::{Attributes, Id, Record};
    use tracing::{Event, Metadata, Subscriber};

    pub static LINES: Mutex<Vec<String>> = Mutex::new(Vec::new());
    /// Each span's target, so a value recorded later is filed under it.
    static SPANS: Mutex<Option<HashMap<u64, &'static str>>> = Mutex::new(None);
    static NEXT: AtomicU64 = AtomicU64::new(1);

    struct Fields(String);

    impl Visit for Fields {
        fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
            let _ = write!(self.0, " {}={:?}", field.name(), value);
        }
    }

    pub struct Capture;

    impl Subscriber for Capture {
        fn enabled(&self, _: &Metadata<'_>) -> bool {
            true
        }
        fn new_span(&self, span: &Attributes<'_>) -> Id {
            let meta = span.metadata();
            let id = NEXT.fetch_add(1, Ordering::SeqCst);
            SPANS
                .lock()
                .unwrap()
                .get_or_insert_with(HashMap::new)
                .insert(id, meta.target());
            let mut fields = Fields(format!("{} span {}", meta.target(), meta.name()));
            span.record(&mut fields);
            LINES.lock().unwrap().push(fields.0);
            Id::from_u64(id)
        }
        fn record(&self, span: &Id, values: &Record<'_>) {
            let target = SPANS
                .lock()
                .unwrap()
                .as_ref()
                .and_then(|spans| spans.get(&span.into_u64()).copied())
                .unwrap_or("unknown");
            let mut fields = Fields(format!("{target} record"));
            values.record(&mut fields);
            LINES.lock().unwrap().push(fields.0);
        }
        fn record_follows_from(&self, _: &Id, _: &Id) {}
        fn event(&self, event: &Event<'_>) {
            let meta = event.metadata();
            let mut fields = Fields(format!("{} {}", meta.target(), meta.level()));
            event.record(&mut fields);
            LINES.lock().unwrap().push(fields.0);
        }
        fn enter(&self, _: &Id) {}
        fn exit(&self, _: &Id) {}
    }
}

#[test]
fn logs_carry_no_address_fingerprint_password_banner_or_path() {
    tracing::subscriber::set_global_default(capture::Capture).unwrap();
    // A value recorded on a span after it was created is captured too (under the span's target).
    let probe = tracing::info_span!(target: "pl_logic::capture_probe", "probe", value = tracing::field::Empty);
    probe.record("value", "recorded-later");
    let net = lan().with_host(
        Ipv4Addr::new(127, 0, 0, 1),
        "SSH-2.0-dropbear_2099.1",
        Duration::from_millis(5),
    );
    let r = rig(Some(net));
    let fingerprint = r.fixture.fingerprint();
    r.core.discover();
    wait(&r.core, "hostKeyUnknown", |v| v.ssh == "hostKeyUnknown");
    r.core
        .set_password(password("wrong-password-for-the-log-test"));
    accept_shown(&r);
    wait(&r.core, "authFailed", |v| v.message == "authFailed");
    r.core.set_password(password(PASSWORD));
    wait(&r.core, "reachable", |v| v.ssh == "reachable");
    r.core.backup();
    let v = wait(&r.core, "backup end", backup_ended);
    assert_eq!(v.backup_state, "verified");
    r.secrets.fail_delete.store(true, Ordering::SeqCst);
    r.core.remove_password();
    wait(&r.core, "keyringNotChanged", |v| {
        v.message == "keyringNotChanged"
    });
    r.secrets.fail_get.store(true, Ordering::SeqCst);
    r.secrets.fail_delete.store(false, Ordering::SeqCst);
    r.core.check();
    wait(&r.core, "keyringLocked", |v| v.message == "keyringLocked");
    // Paperline's own targets (the app keeps the SSH crates' logs off, CA12).
    let lines: Vec<String> = capture::LINES
        .lock()
        .unwrap()
        .iter()
        .filter(|l| {
            l.starts_with("pl_logic") || l.starts_with("pl_device") || l.starts_with("pl_secrets")
        })
        .cloned()
        .collect();
    assert!(
        lines.iter().any(|l| l.contains("tablet check")),
        "the capture works"
    );
    assert!(lines.iter().any(|l| l.contains("tablet backup ended")));
    assert!(
        lines.iter().any(
            |l| l.starts_with("pl_logic::capture_probe record") && l.contains("recorded-later")
        ),
        "span record lines are captured, under their span's target"
    );
    let base64 = fingerprint.trim_start_matches("SHA256:");
    let dest = r.dest.path().to_string_lossy().into_owned();
    for private in [
        "127.0.0.1",
        base64,
        PASSWORD,
        "wrong-password-for-the-log-test",
        "dropbear",
        dest.as_str(),
    ] {
        let leaked: Vec<&String> = lines.iter().filter(|l| l.contains(private)).collect();
        assert!(
            leaked.is_empty(),
            "{private:?} reached the logs: {leaked:?}"
        );
    }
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
