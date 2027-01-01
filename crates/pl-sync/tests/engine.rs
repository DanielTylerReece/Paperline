// SPDX-License-Identifier: AGPL-3.0-or-later
//! SyncEngine black-box tests (Task B6). Each test owns a 2-worker runtime (as the bridge does),
//! a wiremock cloud and a temp data dir; the test thread plays the GUI thread. Engines are started
//! with `SyncEngine::start_without_proxy`, so a developer's proxy variables change nothing; one test
//! checks that `SyncEngine::start` itself honours them.

mod support;

use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossbeam_channel::Receiver;
use pl_format::ids::{DocId, PageId};
use pl_format::index::Schema;
use pl_secrets::memory::MemoryStore;
use pl_secrets::secret::{SecretKey, SecretKind};
use pl_secrets::store::SecretStore;
use pl_store::catalogue::{DocState, StoreHandle};
use pl_store::paths::{AccountKey, Paths};
use pl_sync::engine::{
    EngineConfig, PairError, SyncEngine, SyncEvent, SyncHandle, SyncNotice, SyncStatusSnapshot,
};
use pl_sync::http::HttpConfig;
use pl_sync::mirror::MirrorOutcome;
use pl_sync::notify::PollSchedule;
use pl_sync::server::ServerKind;
use pl_testkit::fault::{Fault, FaultProxy};
use support::{
    ACCOUNT, CODE, DEVICE_TOKEN, Logs, MockCloud, OTHER_ACCOUNT, TestKeyring, library,
    other_library, touched,
};

const DEVICE: uuid::Uuid = uuid::uuid!("22222222-0000-4000-8000-000000000001");
const OTHER_DEVICE: &str = "33333333-0000-4000-8000-000000000003";
const MANUAL: PollSchedule = PollSchedule {
    interval: None,
    at_startup: false,
};
const AT_STARTUP: PollSchedule = PollSchedule {
    interval: None,
    at_startup: true,
};

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
}

fn http_config() -> HttpConfig {
    HttpConfig {
        user_agent: "Paperline/0.0.0 (Linux)".to_owned(),
        extra_ca_pem: None,
        timeout: Duration::from_secs(3),
    }
}

fn config(
    server: ServerKind,
    dir: &Path,
    secrets: Arc<dyn SecretStore>,
    schedule: PollSchedule,
) -> EngineConfig {
    EngineConfig {
        server,
        http: http_config(),
        paths: Paths::for_tests(dir),
        secrets,
        device_id: DEVICE,
        schedule,
        cpu: Some(Arc::new(
            rayon::ThreadPoolBuilder::new()
                .num_threads(2)
                .build()
                .unwrap(),
        )),
    }
}

/// Every engine in these tests ignores the proxy environment (controller decision 2026-12-04).
fn start(rt: &tokio::runtime::Handle, cfg: EngineConfig) -> SyncHandle {
    SyncEngine::start_without_proxy(rt, cfg)
}

/// The first event matching `want` within `limit`; panics listing what arrived instead.
fn wait(
    events: &Receiver<SyncEvent>,
    limit: Duration,
    want: impl Fn(&SyncEvent) -> bool,
) -> SyncEvent {
    let deadline = Instant::now() + limit;
    let mut seen = Vec::new();
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        match events.recv_timeout(left) {
            Ok(event) if want(&event) => return event,
            Ok(event) => seen.push(event),
            Err(_) => break,
        }
    }
    panic!("no matching event within {limit:?}; saw {seen:?}");
}

fn quiet(events: &Receiver<SyncEvent>, limit: Duration, unwanted: impl Fn(&SyncEvent) -> bool) {
    let deadline = Instant::now() + limit;
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        if let Ok(event) = events.recv_timeout(left) {
            assert!(!unwanted(&event), "unexpected {event:?}");
        }
    }
}

/// Whether the restrictive modes a test just set apply to this process. They do not for root (CI's `test` job runs in a
/// container as root), and a test that relies on a permission denial would then fail or pass vacuously. `probe` tries
/// the operation the modes are there to deny. If it succeeds anyway, `undo` puts the modes back, `SKIPPED <test>:
/// running as root, file permissions do not apply` goes to the process's stderr directly (the pattern of
/// `pl-store/src/catalogue/tests.rs`), and the caller returns.
fn permissions_apply(
    test: &str,
    probe: impl FnOnce() -> std::io::Result<()>,
    undo: impl FnOnce(),
) -> bool {
    if probe().is_err() {
        return true;
    }
    undo();
    use std::io::Write as _;
    let _ = writeln!(
        std::io::stderr(),
        "SKIPPED {test}: running as root, file permissions do not apply"
    );
    false
}

/// Creating (and removing) a file in `dir`: what a read-only directory denies (unlinks included).
fn create_in(dir: &Path) -> std::io::Result<()> {
    let probe = dir.join(".permission-probe");
    std::fs::write(&probe, b"")?;
    std::fs::remove_file(probe)
}

/// Waits (polling every 20 ms) until `done` holds; panics with `what` after `limit`.
fn wait_until(limit: Duration, what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + limit;
    while !done() {
        assert!(Instant::now() < deadline, "{what} within {limit:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

struct Rig {
    rt: tokio::runtime::Runtime,
    cloud: MockCloud,
    dir: tempfile::TempDir,
    secrets: Arc<MemoryStore>,
    handle: SyncHandle,
    events: Receiver<SyncEvent>,
}

impl Rig {
    fn new(schedule: PollSchedule) -> Rig {
        Rig::with(schedule, |cloud| {
            cloud.install(&library(), Schema::V3);
        })
    }

    fn with(schedule: PollSchedule, prepare: impl FnOnce(&MockCloud)) -> Rig {
        Rig::on(runtime(), schedule, prepare)
    }

    fn on(
        rt: tokio::runtime::Runtime,
        schedule: PollSchedule,
        prepare: impl FnOnce(&MockCloud),
    ) -> Rig {
        let cloud = rt.block_on(MockCloud::start());
        prepare(&cloud);
        let dir = tempfile::tempdir().unwrap();
        let secrets = Arc::new(MemoryStore::new());
        let handle = start(
            rt.handle(),
            config(rig_server(&cloud), dir.path(), secrets.clone(), schedule),
        );
        let events = handle.events();
        Rig {
            rt,
            cloud,
            dir,
            secrets,
            handle,
            events,
        }
    }

    fn paired(schedule: PollSchedule) -> Rig {
        let rig = Rig::new(schedule);
        rig.handle.pair(CODE.to_owned());
        wait(&rig.events, Duration::from_secs(10), |e| {
            matches!(e, SyncEvent::MirrorDone(_))
        });
        rig
    }

    fn hits(&self, prefix: &str) -> usize {
        self.rt.block_on(self.cloud.hits(prefix))
    }

    fn requests(&self) -> usize {
        self.rt
            .block_on(self.cloud.server.received_requests())
            .unwrap()
            .len()
    }

    /// Another engine on the same data directory and keyring.
    fn restart(&self, schedule: PollSchedule) -> SyncHandle {
        start(
            self.rt.handle(),
            config(
                rig_server(&self.cloud),
                self.dir.path(),
                self.secrets.clone(),
                schedule,
            ),
        )
    }

    fn wait_for_socket(&self) {
        wait_until(Duration::from_secs(5), "a notification socket", || {
            self.cloud.sockets_open() == 1
        });
    }
}

fn rig_server(cloud: &MockCloud) -> ServerKind {
    ServerKind::rmfakecloud(&cloud.uri()).unwrap()
}

fn scope(server: &ServerKind) -> String {
    use sha2::Digest;
    let digest = hex::encode(sha2::Sha256::digest(server.origin().as_bytes()));
    digest[..32].to_owned()
}

fn keyring_has_a_device_token(
    secrets: &MemoryStore,
    rt: &tokio::runtime::Runtime,
    server: &ServerKind,
) -> bool {
    rt.block_on(secrets.get(&SecretKey {
        kind: SecretKind::DeviceToken,
        scope: scope(server),
    }))
    .unwrap()
    .is_some()
}

fn now_ms() -> i64 {
    i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis(),
    )
    .unwrap()
}

fn walk(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            out.extend(walk(&path));
        } else {
            out.push(path);
        }
    }
    out
}

fn state_of(handle: &SyncHandle, doc: DocId) -> DocState {
    handle
        .store()
        .unwrap()
        .snapshot()
        .docs
        .iter()
        .find(|r| r.id == doc)
        .map(|r| r.state)
        .unwrap()
}

fn pdf_doc(docs: &[pl_format::fixtures::FixtureDoc]) -> &pl_format::fixtures::FixtureDoc {
    docs.iter()
        .find(|d| d.files.iter().any(|(n, _)| n.ends_with(".pdf")))
        .unwrap()
}

// --- The brief's tests (Task B6 step 1) ---

#[test]
fn pairing_mirrors_the_library_and_reports_it() {
    let rig = Rig::new(MANUAL);
    rig.handle.pair(CODE.to_owned());
    let paired = wait(&rig.events, Duration::from_secs(10), |e| {
        matches!(e, SyncEvent::Paired(_))
    });
    let SyncEvent::Paired(info) = paired else {
        unreachable!()
    };
    assert_eq!((info.account_id.as_str(), info.sync15), (ACCOUNT, true));
    assert_eq!(
        wait(&rig.events, Duration::from_secs(10), |e| matches!(
            e,
            SyncEvent::MirrorDone(_)
        )),
        SyncEvent::MirrorDone(MirrorOutcome::Updated {
            docs_changed: 8,
            docs_removed: 0
        })
    );
    let status = rig.handle.status();
    assert!(status.paired && status.connected && status.last_sync_ms.is_some());
    assert_eq!(rig.handle.store().unwrap().snapshot().docs.len(), 8);
    assert!(
        rig.handle
            .account_paths()
            .is_some_and(|p| p.catalogue.ends_with("catalogue.sqlite")),
        "CA30"
    );
    let counts = rig.handle.transport_counts();
    assert_eq!((counts.post_token, counts.other), (2, 0));
}

#[test]
fn a_rejected_code_is_code_rejected() {
    let rig = Rig::new(MANUAL);
    rig.handle.pair("zzzzzzzz".to_owned());
    assert_eq!(
        wait(&rig.events, Duration::from_secs(5), |e| matches!(
            e,
            SyncEvent::PairFailed(_)
        )),
        SyncEvent::PairFailed(PairError::CodeRejected)
    );
    assert!(!rig.handle.status().paired);
}

#[test]
fn a_server_that_is_not_rmfakecloud_is_refused_before_any_token_request() {
    let rig = Rig::with(MANUAL, |cloud| {
        cloud.set(|s| s.health = "<html>nginx</html>".to_owned())
    });
    rig.handle.pair(CODE.to_owned());
    assert_eq!(
        wait(&rig.events, Duration::from_secs(5), |e| matches!(
            e,
            SyncEvent::PairFailed(_)
        )),
        SyncEvent::PairFailed(PairError::NotRmFakeCloud)
    );
    assert_eq!(rig.hits("/token/"), 0);
}

#[test]
fn an_unreachable_server_is_unreachable() {
    let rt = runtime();
    let dir = tempfile::tempdir().unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let server = ServerKind::rmfakecloud(&format!("http://127.0.0.1:{port}/")).unwrap();
    let handle = start(
        rt.handle(),
        config(server, dir.path(), Arc::new(MemoryStore::new()), MANUAL),
    );
    let events = handle.events();
    handle.pair(CODE.to_owned());
    assert_eq!(
        wait(&events, Duration::from_secs(8), |e| matches!(
            e,
            SyncEvent::PairFailed(_)
        )),
        SyncEvent::PairFailed(PairError::Unreachable)
    );
}

#[test]
fn a_sync_1_0_account_is_refused_and_never_read() {
    let rig = Rig::with(MANUAL, |cloud| {
        cloud.install(&library(), Schema::V3);
        cloud.set(|s| s.scopes = "intgr docedit sync:default".to_owned());
    });
    rig.handle.pair(CODE.to_owned());
    assert_eq!(
        wait(&rig.events, Duration::from_secs(5), |e| matches!(
            e,
            SyncEvent::PairFailed(_)
        )),
        SyncEvent::PairFailed(PairError::Sync10)
    );
    assert_eq!(rig.handle.status().notice, Some(SyncNotice::Sync10));
    rig.handle.sync_now();
    wait(&rig.events, Duration::from_secs(5), |e| {
        matches!(e, SyncEvent::Sync10Refused)
    });
    assert_eq!(
        rig.hits("/sync/"),
        0,
        "nothing under /sync is requested for a sync 1.0 account"
    );
}

#[test]
fn an_empty_account_shows_the_notice() {
    let rig = Rig::with(MANUAL, |_| {});
    rig.handle.pair(CODE.to_owned());
    assert_eq!(
        wait(&rig.events, Duration::from_secs(10), |e| matches!(
            e,
            SyncEvent::MirrorDone(_)
        )),
        SyncEvent::MirrorDone(MirrorOutcome::EmptyAccount)
    );
    assert_eq!(rig.handle.status().notice, Some(SyncNotice::EmptyAccount));
    rig.cloud.install(&library(), Schema::V3);
    rig.handle.sync_now();
    wait(&rig.events, Duration::from_secs(10), |e| {
        matches!(e, SyncEvent::MirrorDone(MirrorOutcome::Updated { .. }))
    });
    assert_eq!(rig.handle.status().notice, None);
}

#[test]
fn sync_now_on_an_unchanged_root_is_one_request() {
    let rig = Rig::paired(MANUAL);
    let before = rig.requests();
    rig.handle.sync_now();
    assert_eq!(
        wait(&rig.events, Duration::from_secs(5), |e| matches!(
            e,
            SyncEvent::MirrorDone(_)
        )),
        SyncEvent::MirrorDone(MirrorOutcome::Unchanged)
    );
    std::thread::sleep(Duration::from_millis(200));
    let after = rig.requests();
    assert_eq!(after - before, 1, "P16: one small request");
}

#[test]
fn focus_polls_at_most_once_per_30_seconds() {
    let rig = Rig::paired(MANUAL);
    let before = rig.hits("/sync/v4/root");
    rig.handle.window_focused();
    rig.handle.window_focused();
    wait(&rig.events, Duration::from_secs(5), |e| {
        matches!(e, SyncEvent::MirrorDone(_))
    });
    quiet(&rig.events, Duration::from_millis(800), |e| {
        matches!(e, SyncEvent::MirrorDone(_))
    });
    assert_eq!(rig.hits("/sync/v4/root") - before, 1);
}

#[test]
fn the_interval_polls_and_manual_does_not() {
    let rig = Rig::paired(MANUAL);
    let start = rig.hits("/sync/v4/root");
    let began = Instant::now();
    rig.handle.set_schedule(PollSchedule {
        interval: Some(Duration::from_millis(300)),
        at_startup: false,
    });
    // Counted against the time that passed, not a fixed window (B6 review M10): a loaded host may poll later, never
    // more often than once an interval.
    wait_until(Duration::from_secs(5), "three interval polls", || {
        rig.hits("/sync/v4/root") - start >= 3
    });
    let elapsed = began.elapsed();
    let timed = rig.hits("/sync/v4/root") - start;
    assert!(
        timed as u128 <= elapsed.as_millis() / 300 + 1,
        "{timed} interval polls in {elapsed:?}"
    );
    rig.handle.set_schedule(MANUAL);
    std::thread::sleep(Duration::from_millis(400));
    let settled = rig.hits("/sync/v4/root");
    std::thread::sleep(Duration::from_millis(1000));
    assert_eq!(
        rig.hits("/sync/v4/root"),
        settled,
        "manual: no timer, no poll"
    );
}

#[test]
fn offline_then_online_with_backoff() {
    let rt = runtime();
    let cloud = rt.block_on(MockCloud::start());
    cloud.install(&library(), Schema::V3);
    let upstream = url::Url::parse(&cloud.uri()).unwrap();
    let proxy = rt.block_on(FaultProxy::start(
        &upstream,
        vec![Fault::DropConnection {
            path_prefix: "/sync/v4/root".to_owned(),
            times: 4,
        }],
    ));
    let dir = tempfile::tempdir().unwrap();
    let server = ServerKind::rmfakecloud(proxy.url().as_str()).unwrap();
    let handle = start(
        rt.handle(),
        config(server, dir.path(), Arc::new(MemoryStore::new()), MANUAL),
    );
    let events = handle.events();
    handle.pair(CODE.to_owned());
    wait(&events, Duration::from_secs(10), |e| {
        matches!(e, SyncEvent::Offline)
    });
    assert!(!handle.status().connected);
    wait(&events, Duration::from_secs(12), |e| {
        matches!(e, SyncEvent::Online)
    });
    wait(&events, Duration::from_secs(5), |e| {
        matches!(e, SyncEvent::MirrorDone(_))
    });
    assert!(handle.status().connected);
}

#[test]
fn a_dead_device_token_asks_for_re_pairing_and_is_kept() {
    let rig = Rig::paired(MANUAL);
    rig.cloud.set(|s| {
        s.user_status = 401;
        s.root_status = 401;
    });
    rig.handle.sync_now();
    assert_eq!(
        wait(&rig.events, Duration::from_secs(10), |e| matches!(
            e,
            SyncEvent::AuthNeeded { .. }
        )),
        SyncEvent::AuthNeeded {
            after_restart_hint: true
        }
    );
    assert_eq!(rig.handle.status().notice, Some(SyncNotice::RePairNeeded));
    let server = rig_server(&rig.cloud);
    assert!(
        keyring_has_a_device_token(&rig.secrets, &rig.rt, &server),
        "S12: never discarded"
    );
}

#[test]
fn three_busy_answers_show_server_busy_and_recovery_clears_it() {
    let rig = Rig::paired(MANUAL);
    rig.cloud.set(|s| s.root_status = 503);
    rig.handle.sync_now();
    let deadline = Instant::now() + Duration::from_secs(10);
    while rig.handle.status().notice != Some(SyncNotice::ServerBusy) {
        assert!(
            Instant::now() < deadline,
            "ServerBusy did not show after three 503s"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    rig.cloud.set(|s| s.root_status = 200);
    wait(&rig.events, Duration::from_secs(10), |e| {
        matches!(e, SyncEvent::MirrorDone(_))
    });
    assert_eq!(rig.handle.status().notice, None);
}

#[test]
fn a_429_waits_at_least_its_retry_after() {
    let rig = Rig::paired(MANUAL);
    rig.cloud.set(|s| {
        s.root_status = 429;
        s.retry_after = Some("3".to_owned());
    });
    let before = rig.hits("/sync/v4/root");
    rig.handle.sync_now();
    std::thread::sleep(Duration::from_millis(2_000));
    assert_eq!(
        rig.hits("/sync/v4/root") - before,
        1,
        "inside the server's 3 s nothing polls (the engine's own first backoff is at most 1 s)"
    );
    std::thread::sleep(Duration::from_millis(2_500));
    assert!(
        rig.hits("/sync/v4/root") - before >= 2,
        "after Retry-After the retry polls"
    );
}

#[test]
fn a_root_index_that_fails_verification_backs_off_instead_of_refetching() {
    let mut index = String::new();
    let rig = Rig::with(MANUAL, |cloud| {
        let root = cloud.install(&library(), Schema::V3);
        index = format!("/sync/v3/files/{}", root.to_hex());
        cloud.set(|s| {
            s.blobs
                .insert(root, b"3\nthis is not an index line\n".to_vec());
        });
    });
    rig.handle.pair(CODE.to_owned());
    // Waited for, not assumed after a fixed sleep (B6 review M10): the first poll read the root pointer and then the
    // index that fails.
    wait_until(Duration::from_secs(5), "the first poll's index", || {
        rig.hits(&index) >= 1
    });
    // Its failure is handled well within this, and the retry it schedules is at least 500 ms away.
    std::thread::sleep(Duration::from_millis(200));
    let polls = rig.hits("/sync/v4/root");
    assert_eq!(
        polls, 1,
        "the first poll read the root pointer once and failed on its index"
    );
    rig.handle.window_focused();
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(
        rig.hits("/sync/v4/root"),
        polls,
        "while a retry is scheduled, focus starts no poll"
    );
    wait_until(Duration::from_secs(5), "the backoff retry", || {
        rig.hits("/sync/v4/root") > polls
    });
}

#[test]
fn a_payload_request_reports_ready() {
    let rig = Rig::paired(MANUAL);
    let docs = library();
    let pdf = pdf_doc(&docs);
    let pdf_hash = pl_format::ids::Hash::of(
        &pdf.files
            .iter()
            .find(|(n, _)| n.ends_with(".pdf"))
            .unwrap()
            .1,
    );
    rig.handle.fetch_payload(pdf.id, Vec::new());
    assert_eq!(
        wait(&rig.events, Duration::from_secs(10), |e| matches!(
            e,
            SyncEvent::PayloadReady(_) | SyncEvent::PayloadFailed(_)
        )),
        SyncEvent::PayloadReady(pdf.id)
    );
    assert!(rig.handle.blobs().unwrap().contains(&pdf_hash));
    assert_eq!(state_of(&rig.handle, pdf.id), DocState::Ready);
}

#[test]
fn unpair_wipes_the_account_and_forgets_the_token() {
    let rig = Rig::paired(MANUAL);
    let server = rig_server(&rig.cloud);
    let account_files = rig.dir.path().join("data").join("servers");
    assert!(
        std::fs::read_dir(&account_files)
            .map(|d| d.count())
            .unwrap_or(0)
            >= 1
            || rig.handle.store().is_some()
    );
    rig.handle.unpair(true);
    wait(&rig.events, Duration::from_secs(5), |e| {
        matches!(e, SyncEvent::Unpaired)
    });
    assert!(
        rig.handle.store().is_none()
            && rig.handle.blobs().is_none()
            && rig.handle.account_paths().is_none()
    );
    assert!(!rig.handle.status().paired);
    assert!(!keyring_has_a_device_token(&rig.secrets, &rig.rt, &server));
    // The deletion runs as a job right after `Unpaired` (B6 re-review m5).
    let leftovers = || -> Vec<_> {
        walk(rig.dir.path())
            .into_iter()
            .filter(|p| {
                p.extension()
                    .is_some_and(|e| e == "sqlite" || e == "account" || e == "wipe")
            })
            .collect()
    };
    wait_until(Duration::from_secs(5), "nothing left", || {
        leftovers().is_empty()
    });
}

#[test]
fn a_restart_against_another_origin_opens_no_account() {
    let rig = Rig::paired(MANUAL);
    stop(&rig);
    let accounts = walk(rig.dir.path())
        .iter()
        .filter(|p| p.extension().is_some_and(|e| e == "account"))
        .count();
    assert_eq!(accounts, 1, "pairing wrote one account file");
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let other = ServerKind::rmfakecloud(&format!("http://127.0.0.1:{port}/")).unwrap();
    let handle = start(
        rig.rt.handle(),
        config(other, rig.dir.path(), rig.secrets.clone(), AT_STARTUP),
    );
    std::thread::sleep(Duration::from_millis(500));
    assert!(
        handle.store().is_none(),
        "keys are per origin: another server's account is never opened"
    );
    assert!(
        !handle.status().paired,
        "and its keyring scope holds no token"
    );
}

#[test]
fn a_restart_against_the_same_server_opens_the_cache_first_and_announces_the_account() {
    let rig = Rig::paired(MANUAL);
    stop(&rig);
    rig.cloud.set(|s| s.root_status = 503);
    let handle = rig.restart(AT_STARTUP);
    let deadline = Instant::now() + Duration::from_secs(2);
    while handle.store().is_none() {
        assert!(
            Instant::now() < deadline,
            "the cached catalogue did not open before the network answered"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        handle.store().unwrap().snapshot().docs.len(),
        8,
        "offline browsing from the cache (ACC-08)"
    );
    assert!(handle.status().paired);
    rig.cloud.set(|s| s.root_status = 200);
    handle.sync_now();
    let events = handle.events();
    wait(&events, Duration::from_secs(10), |e| {
        matches!(e, SyncEvent::Paired(_))
    });
}

#[test]
fn handle_calls_return_immediately() {
    let rig = Rig::paired(MANUAL);
    let started = Instant::now();
    for _ in 0..10_000 {
        rig.handle.window_focused();
        let _ = rig.handle.status();
        let _ = rig.handle.transport_counts();
    }
    // A hang guard, not a speed test: 10,000 calls must not block on the engine (spec: handle calls
    // return immediately). Widened under coverage instrumentation (cargo-llvm-cov sets
    // LLVM_PROFILE_FILE), where every call is several times slower.
    let budget = if std::env::var_os("LLVM_PROFILE_FILE").is_some() {
        Duration::from_secs(10)
    } else {
        Duration::from_secs(2)
    };
    assert!(started.elapsed() < budget, "{:?}", started.elapsed());
}

#[test]
fn shutdown_stops_all_requests() {
    let rig = Rig::paired(PollSchedule {
        interval: Some(Duration::from_millis(200)),
        at_startup: false,
    });
    // Waited for, not assumed after 400 ms (G9): the engine has stopped, and once the mock has seen every one of its
    // connections close, every request it sent has reached the mock (a connection with a request in flight closes only
    // after the mock has answered it), so the count is final here.
    stop(&rig);
    wait_until(
        Duration::from_secs(5),
        "every connection and the notification socket closed",
        || rig.cloud.http_open() == 0 && rig.cloud.sockets_open() == 0,
    );
    let settled = rig.requests();
    rig.handle.sync_now();
    // The window a request that must not come would land in: four interval periods, and the Sync now.
    std::thread::sleep(Duration::from_millis(800));
    assert_eq!(rig.requests(), settled);
    assert!(!rig.handle.status().connected);
    assert!(
        rig.handle.store().is_none(),
        "the catalogue was closed for the next engine"
    );
}

#[test]
fn the_official_cloud_marks_a_missing_payload_archived() {
    let rt = runtime();
    let cloud = rt.block_on(MockCloud::start());
    let docs = library();
    cloud.install(&docs, Schema::V4);
    let pdf = pdf_doc(&docs);
    let content = pl_format::ids::Hash::of(
        &pdf.files
            .iter()
            .find(|(n, _)| n.ends_with(".content"))
            .unwrap()
            .1,
    );
    cloud.set(|s| {
        s.blobs.remove(&content);
    });
    let server =
        ServerKind::official_with_overrides(Some(&cloud.uri()), Some(&cloud.uri())).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let handle = start(
        rt.handle(),
        config(server, dir.path(), Arc::new(MemoryStore::new()), MANUAL),
    );
    let events = handle.events();
    handle.pair(CODE.to_owned());
    wait(&events, Duration::from_secs(10), |e| {
        matches!(e, SyncEvent::MirrorDone(_))
    });
    assert_eq!(state_of(&handle, pdf.id), DocState::Archived);
    assert_eq!(
        rt.block_on(cloud.hits("/health")),
        0,
        "the official cloud is never probed"
    );
}

// --- Notifications, triggers and the retry gate ---

#[test]
fn a_foreign_sync_complete_polls_once_and_own_ones_are_ignored() {
    let rig = Rig::paired(MANUAL);
    rig.wait_for_socket();
    let before = rig.hits("/sync/v4/root");
    rig.cloud.sync_complete(&DEVICE.to_string());
    quiet(&rig.events, Duration::from_millis(1500), |e| {
        matches!(e, SyncEvent::RemoteChanged | SyncEvent::MirrorDone(_))
    });
    assert_eq!(rig.hits("/sync/v4/root"), before, "Paperline's own sync");
    rig.cloud.sync_complete(OTHER_DEVICE);
    rig.cloud.sync_complete(OTHER_DEVICE);
    wait(&rig.events, Duration::from_secs(5), |e| {
        matches!(e, SyncEvent::RemoteChanged)
    });
    assert_eq!(
        wait(&rig.events, Duration::from_secs(5), |e| matches!(
            e,
            SyncEvent::MirrorDone(_)
        )),
        SyncEvent::MirrorDone(MirrorOutcome::Unchanged)
    );
    quiet(&rig.events, Duration::from_millis(1500), |e| {
        matches!(e, SyncEvent::RemoteChanged | SyncEvent::MirrorDone(_))
    });
    assert_eq!(
        rig.hits("/sync/v4/root") - before,
        1,
        "a burst is one RemoteChanged and one poll"
    );
}

#[test]
fn a_scheduled_retry_holds_back_remote_changed_and_focus_but_not_a_reconnect() {
    // The engine's threads report to `logs`: its "poll failed" line marks the step that scheduled the retry.
    let logs = Logs::default();
    let rig = Rig::on(logs.runtime(), MANUAL, |cloud| {
        cloud.install(&library(), Schema::V3);
    });
    rig.handle.pair(CODE.to_owned());
    wait(&rig.events, Duration::from_secs(10), |e| {
        matches!(e, SyncEvent::MirrorDone(_))
    });
    rig.wait_for_socket();
    rig.cloud.set(|s| {
        s.root_status = 429;
        s.retry_after = Some("30".to_owned());
    });
    let before = rig.hits("/sync/v4/root");
    let failed = logs.named("poll failed").len();
    rig.handle.sync_now();
    wait_until(Duration::from_secs(5), "the 429 poll", || {
        rig.hits("/sync/v4/root") == before + 1
    });
    // The 30 s retry is scheduled before the server's change arrives: waited for, not assumed within 200 ms (G9).
    wait_until(Duration::from_secs(5), "the retry scheduled", || {
        logs.named("poll failed").len() > failed
    });
    rig.cloud.sync_complete(OTHER_DEVICE);
    wait(&rig.events, Duration::from_secs(5), |e| {
        matches!(e, SyncEvent::RemoteChanged)
    });
    rig.handle.window_focused();
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(
        rig.hits("/sync/v4/root"),
        before + 1,
        "RemoteChanged and focus wait for the 30 s retry"
    );
    rig.cloud.set(|s| s.root_status = 200);
    let accepted = rig.cloud.sockets_accepted();
    rig.cloud.close_sockets();
    wait(&rig.events, Duration::from_secs(5), |e| {
        matches!(e, SyncEvent::MirrorDone(_))
    });
    assert_eq!(
        rig.cloud.sockets_accepted(),
        accepted + 1,
        "the poll followed the reconnect"
    );
    assert_eq!(rig.hits("/sync/v4/root"), before + 2);
    assert_eq!(rig.handle.status().notice, None);
}

#[test]
fn sync_now_overrides_the_backoff_and_busy_answers_still_count() {
    let rig = Rig::paired(MANUAL);
    rig.cloud.set(|s| {
        s.root_status = 429;
        s.retry_after = Some("30".to_owned());
    });
    let before = rig.hits("/sync/v4/root");
    for n in 1..=3 {
        rig.handle.sync_now();
        wait_until(Duration::from_secs(5), "a poll per Sync now", || {
            rig.hits("/sync/v4/root") == before + n
        });
        std::thread::sleep(Duration::from_millis(150));
        if n < 3 {
            assert_ne!(
                rig.handle.status().notice,
                Some(SyncNotice::ServerBusy),
                "{n} busy answer(s)"
            );
        }
    }
    wait_until(Duration::from_secs(2), "ServerBusy after three", || {
        rig.handle.status().notice == Some(SyncNotice::ServerBusy)
    });
}

#[test]
fn triggers_during_a_running_poll_coalesce_into_one_follow_up() {
    let rig = Rig::paired(MANUAL);
    rig.cloud.set(|s| s.root_delay = Duration::from_millis(600));
    let before = rig.hits("/sync/v4/root");
    rig.handle.sync_now();
    wait_until(Duration::from_secs(5), "the slow poll started", || {
        rig.hits("/sync/v4/root") == before + 1
    });
    for _ in 0..5 {
        rig.handle.sync_now();
    }
    rig.handle.window_focused();
    for _ in 0..2 {
        wait(&rig.events, Duration::from_secs(5), |e| {
            matches!(e, SyncEvent::MirrorDone(_))
        });
    }
    quiet(&rig.events, Duration::from_millis(1500), |e| {
        matches!(e, SyncEvent::MirrorDone(_))
    });
    assert_eq!(rig.hits("/sync/v4/root") - before, 2);
}

// --- Pairing and accounts ---

#[test]
fn a_pairing_whose_first_user_token_fails_stays_paired_and_is_adopted_later() {
    let rig = Rig::with(MANUAL, |cloud| {
        cloud.install(&library(), Schema::V3);
        cloud.set(|s| s.user_status = 503);
    });
    rig.handle.pair(CODE.to_owned());
    wait_until(Duration::from_secs(5), "paired", || {
        rig.handle.status().paired
    });
    quiet(&rig.events, Duration::from_millis(800), |e| {
        matches!(e, SyncEvent::PairFailed(_) | SyncEvent::Paired(_))
    });
    let server = rig_server(&rig.cloud);
    assert!(keyring_has_a_device_token(&rig.secrets, &rig.rt, &server));
    assert!(rig.handle.store().is_none(), "the account is not known yet");
    stop(&rig);
    rig.cloud.set(|s| s.user_status = 200);
    let handle = rig.restart(MANUAL);
    let events = handle.events();
    let SyncEvent::Paired(info) = wait(&events, Duration::from_secs(10), |e| {
        matches!(e, SyncEvent::Paired(_))
    }) else {
        unreachable!()
    };
    assert_eq!(info.account_id, ACCOUNT);
    assert_eq!(
        wait(&events, Duration::from_secs(10), |e| matches!(
            e,
            SyncEvent::MirrorDone(_)
        )),
        SyncEvent::MirrorDone(MirrorOutcome::Updated {
            docs_changed: 8,
            docs_removed: 0
        })
    );
    assert_eq!(handle.store().unwrap().snapshot().docs.len(), 8);
}

#[test]
fn the_account_file_holds_the_derived_key_and_a_malformed_one_opens_nothing() {
    let rig = Rig::paired(MANUAL);
    let server = rig_server(&rig.cloud);
    let file = Paths::for_tests(rig.dir.path())
        .data
        .join("servers")
        .join(format!("{}.account", scope(&server)));
    let key = AccountKey::derive(&server.origin(), ACCOUNT);
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        format!("{}\n", key.0)
    );
    let mode = |p: &Path| {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(p).unwrap().permissions().mode() & 0o777
    };
    assert_eq!((mode(&file), mode(file.parent().unwrap())), (0o600, 0o700));
    assert!(
        rig.handle
            .account_paths()
            .is_some_and(|p| p.data_dir.ends_with(&key.0)),
        "the catalogue lives under the derived key"
    );
    stop(&rig);
    std::fs::write(&file, "../../../outside\n").unwrap();
    let handle = rig.restart(MANUAL);
    wait_until(Duration::from_secs(5), "the account adopted again", || {
        handle.store().is_some()
    });
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        format!("{}\n", key.0),
        "rewritten from the server's answer"
    );
    assert!(
        !rig.dir.path().join("outside").exists() && !rig.dir.path().join("data/outside").exists()
    );
}

#[test]
fn a_newer_catalogue_shows_local_data_newer_and_syncs_nothing() {
    let rig = Rig::paired(MANUAL);
    let paths = rig.handle.account_paths().unwrap();
    rig.handle.shutdown();
    wait_until(Duration::from_secs(5), "the catalogue closed", || {
        StoreHandle::open(&paths).is_ok()
    });
    // `user_version`, bytes 60..64 of the SQLite header, as a newer Paperline would leave it (a closed
    // catalogue has no `-wal` that could hold a later header).
    let mut wal = paths.catalogue.clone().into_os_string();
    wal.push("-wal");
    assert!(!Path::new(&wal).exists());
    let mut bytes = std::fs::read(&paths.catalogue).unwrap();
    bytes[60..64].copy_from_slice(&99u32.to_be_bytes());
    std::fs::write(&paths.catalogue, bytes).unwrap();
    let (root, tokens) = (rig.hits("/sync/"), rig.hits("/token/"));
    let handle = rig.restart(AT_STARTUP);
    wait_until(Duration::from_secs(5), "the notice", || {
        handle.status().notice
            == Some(SyncNotice::LocalDataNewer {
                found: 99,
                supported: 1,
            })
    });
    std::thread::sleep(Duration::from_millis(500));
    assert!(handle.store().is_none());
    assert_eq!(
        (rig.hits("/sync/"), rig.hits("/token/")),
        (root, tokens),
        "nothing is synced into a newer catalogue"
    );
}

#[test]
fn an_unusable_ca_file_stops_the_engine_with_a_notice() {
    let rig = Rig::new(MANUAL);
    let mut cfg = config(
        rig_server(&rig.cloud),
        rig.dir.path(),
        rig.secrets.clone(),
        AT_STARTUP,
    );
    cfg.http.extra_ca_pem = Some(b"not a certificate".to_vec());
    let handle = start(rig.rt.handle(), cfg);
    let events = handle.events();
    wait(&events, Duration::from_secs(5), |e| {
        matches!(e, SyncEvent::Offline)
    });
    assert_eq!(
        handle.status().notice,
        Some(SyncNotice::TlsUntrusted {
            fingerprint_sha256: String::new()
        })
    );
    handle.pair(CODE.to_owned());
    assert_eq!(
        wait(&events, Duration::from_secs(5), |e| matches!(
            e,
            SyncEvent::PairFailed(_)
        )),
        SyncEvent::PairFailed(PairError::Other(0))
    );
    handle.sync_now();
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(rig.requests(), 0);
    assert_eq!(handle.transport_counts().get, 0);
}

#[test]
fn unpair_waits_for_handles_held_elsewhere_before_deleting() {
    let rig = Rig::paired(MANUAL);
    let held = rig.handle.store().unwrap();
    let paths = rig.handle.account_paths().unwrap();
    rig.handle.unpair(true);
    wait(&rig.events, Duration::from_secs(5), |e| {
        matches!(e, SyncEvent::Unpaired)
    });
    assert!(rig.handle.store().is_none());
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        paths.catalogue.exists(),
        "the GUI still holds the catalogue: not deleted under it"
    );
    drop(held);
    wait_until(Duration::from_secs(5), "deleted once released", || {
        !paths.catalogue.exists() && !paths.blobs.exists() && !paths.data_dir.exists()
    });
}

#[test]
fn unpair_without_delete_keeps_the_cache_for_the_next_pairing() {
    let rig = Rig::paired(MANUAL);
    let paths = rig.handle.account_paths().unwrap();
    rig.handle.unpair(false);
    wait(&rig.events, Duration::from_secs(5), |e| {
        matches!(e, SyncEvent::Unpaired)
    });
    let server = rig_server(&rig.cloud);
    assert!(!keyring_has_a_device_token(&rig.secrets, &rig.rt, &server));
    assert!(paths.catalogue.exists() && paths.blobs.exists());
    assert!(
        !walk(rig.dir.path())
            .iter()
            .any(|p| p.extension().is_some_and(|e| e == "account"))
    );
    rig.cloud.set(|s| s.root_delay = Duration::from_millis(500));
    rig.handle.pair(CODE.to_owned());
    wait(&rig.events, Duration::from_secs(5), |e| {
        matches!(e, SyncEvent::Paired(_))
    });
    assert_eq!(
        rig.handle.store().unwrap().snapshot().docs.len(),
        8,
        "the kept catalogue is open before the first poll answers"
    );
}

#[test]
fn a_restart_right_after_shutdown_waits_for_the_old_catalogue() {
    let rig = Rig::paired(MANUAL);
    let held = rig.handle.store().unwrap();
    rig.handle.shutdown();
    let handle = rig.restart(MANUAL);
    std::thread::sleep(Duration::from_millis(500));
    assert!(
        handle.store().is_none(),
        "still open elsewhere: the new engine waits"
    );
    drop(held);
    wait_until(Duration::from_secs(5), "opened once released", || {
        handle.store().is_some()
    });
    assert_eq!(handle.store().unwrap().snapshot().docs.len(), 8);
    assert!(
        handle.status().paired,
        "the status is published before the catalogue"
    );
}

#[test]
fn dropping_every_handle_stops_the_engine_and_closes_the_catalogue() {
    let Rig {
        rt,
        cloud,
        dir: _dir,
        secrets: _secrets,
        handle,
        events: _events,
    } = Rig::paired(PollSchedule {
        interval: Some(Duration::from_millis(200)),
        at_startup: false,
    });
    let paths = handle.account_paths().unwrap();
    drop(handle);
    wait_until(Duration::from_secs(5), "the catalogue closed", || {
        StoreHandle::open(&paths).is_ok()
    });
    let requests = || rt.block_on(cloud.server.received_requests()).unwrap().len();
    let settled = requests();
    std::thread::sleep(Duration::from_millis(800));
    assert_eq!(
        requests(),
        settled,
        "no interval poll after the last handle"
    );
    assert_eq!(cloud.sockets_open(), 0);
}

// --- Payloads, prefetch, retry, verify, progress ---

#[test]
fn a_partial_payload_request_fetches_the_rest_in_the_background() {
    let rig = Rig::paired(MANUAL);
    let docs = library();
    let notebook = docs
        .iter()
        .max_by_key(|d| d.files.iter().filter(|(n, _)| n.ends_with(".rm")).count())
        .unwrap();
    let prefix = format!("{}/", notebook.id.0);
    let pages: Vec<PageId> = notebook
        .files
        .iter()
        .filter_map(|(n, _)| n.strip_prefix(&prefix)?.strip_suffix(".rm"))
        .map(|p| PageId(uuid::Uuid::parse_str(p).unwrap()))
        .collect();
    assert!(pages.len() >= 2, "a notebook with several pages");
    rig.handle.fetch_payload(notebook.id, vec![pages[0]]);
    for _ in 0..2 {
        assert_eq!(
            wait(&rig.events, Duration::from_secs(10), |e| matches!(
                e,
                SyncEvent::PayloadReady(_) | SyncEvent::PayloadFailed(_)
            )),
            SyncEvent::PayloadReady(notebook.id),
            "the requested page, then the rest"
        );
    }
    assert_eq!(state_of(&rig.handle, notebook.id), DocState::Ready);
}

#[test]
fn a_lan_server_prefetches_recently_modified_documents_in_the_background() {
    let docs = library();
    let recent: HashSet<DocId> = docs
        .iter()
        .filter(|d| d.files.iter().any(|(n, _)| n.ends_with(".pdf")))
        .map(|d| d.id)
        .collect();
    assert_eq!(recent.len(), 3, "two PDFs and the EPUB's PDF");
    let day_ago = now_ms() - 86_400_000;
    let docs: Vec<_> = docs
        .into_iter()
        .map(|d| {
            if recent.contains(&d.id) {
                touched(vec![d], day_ago).pop().unwrap()
            } else {
                d
            }
        })
        .collect();
    let rig = Rig::with(MANUAL, |cloud| {
        cloud.install(&docs, Schema::V3);
    });
    rig.handle.pair(CODE.to_owned());
    wait(&rig.events, Duration::from_secs(10), |e| {
        matches!(e, SyncEvent::MirrorDone(_))
    });
    let mut ready = HashSet::new();
    while ready.len() < recent.len() {
        match wait(&rig.events, Duration::from_secs(10), |e| {
            matches!(e, SyncEvent::PayloadReady(_) | SyncEvent::PayloadFailed(_))
        }) {
            SyncEvent::PayloadReady(doc) => assert!(ready.insert(doc), "once each"),
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(ready, recent, "the 127.0.0.1 server is on the LAN");
    quiet(&rig.events, Duration::from_millis(800), |e| {
        matches!(e, SyncEvent::PayloadReady(_) | SyncEvent::PayloadFailed(_))
    });
    for id in &recent {
        assert_eq!(state_of(&rig.handle, *id), DocState::Ready);
    }
    for notebook in docs
        .iter()
        .filter(|d| !recent.contains(&d.id) && d.files.iter().any(|(n, _)| n.ends_with(".rm")))
    {
        assert_eq!(
            state_of(&rig.handle, notebook.id),
            DocState::MetadataOnly,
            "older documents wait for a request"
        );
    }
}

#[test]
fn retry_refetches_a_document_and_its_requested_payload() {
    let rig = Rig::paired(MANUAL);
    let docs = library();
    let pdf = pdf_doc(&docs);
    rig.handle.fetch_payload(pdf.id, Vec::new());
    wait(&rig.events, Duration::from_secs(10), |e| {
        matches!(e, SyncEvent::PayloadReady(_))
    });
    rig.handle.retry(pdf.id);
    assert_eq!(
        wait(&rig.events, Duration::from_secs(10), |e| matches!(
            e,
            SyncEvent::PayloadReady(_) | SyncEvent::PayloadFailed(_)
        )),
        SyncEvent::PayloadReady(pdf.id),
        "its payload was requested this session"
    );
    let other = docs
        .iter()
        .find(|d| d.id != pdf.id && d.files.iter().any(|(n, _)| n.ends_with(".rm")))
        .unwrap();
    rig.handle.retry(other.id);
    quiet(&rig.events, Duration::from_millis(800), |e| {
        matches!(e, SyncEvent::PayloadReady(_) | SyncEvent::PayloadFailed(_))
    });
    assert_eq!(state_of(&rig.handle, other.id), DocState::MetadataOnly);
}

#[test]
fn verify_library_reports_the_library() {
    let rig = Rig::paired(MANUAL);
    rig.handle.verify_library();
    let SyncEvent::Verified(report) = wait(&rig.events, Duration::from_secs(10), |e| {
        matches!(e, SyncEvent::Verified(_))
    }) else {
        unreachable!()
    };
    assert_eq!(report.docs, 8);
    assert!(report.blobs_checked > 0);
    assert!(report.missing.is_empty() && report.corrupt.is_empty());
}

#[test]
fn progress_is_published_while_transfers_run_and_never_while_idle() {
    let rig = Rig::with(MANUAL, |cloud| {
        cloud.install(&library(), Schema::V3);
        cloud.set(|s| s.blob_delay = Duration::from_millis(250));
    });
    let started = Instant::now();
    rig.handle.pair(CODE.to_owned());
    let mut progress = 0u32;
    let mut saw_fetching = false;
    while wait(&rig.events, Duration::from_secs(15), |e| {
        matches!(e, SyncEvent::Progress | SyncEvent::MirrorDone(_))
    }) == SyncEvent::Progress
    {
        progress += 1;
        saw_fetching |= rig.handle.status().fetching.is_some();
    }
    let elapsed = started.elapsed();
    assert!(saw_fetching, "the mirror's (done, total) was shown");
    let ceiling = u32::try_from(elapsed.as_millis() / 100).unwrap() + 2;
    assert!(
        progress <= ceiling,
        "{progress} Progress events in {elapsed:?}: at most one per 100 ms"
    );
    wait_until(Duration::from_secs(2), "fetching cleared", || {
        rig.handle.status().fetching.is_none()
    });
    let docs = library();
    let pdf = pdf_doc(&docs);
    rig.handle.fetch_payload(pdf.id, Vec::new());
    // The status is read again on each Progress, as the GUI does; `showed_clear` is whether the last read found no
    // download.
    let mut saw_download = false;
    let mut showed_clear = false;
    loop {
        match wait(&rig.events, Duration::from_secs(15), |e| {
            matches!(
                e,
                SyncEvent::Progress | SyncEvent::PayloadReady(_) | SyncEvent::PayloadFailed(_)
            )
        }) {
            SyncEvent::Progress => {
                let status = rig.handle.status();
                saw_download |= status
                    .downloads
                    .iter()
                    .any(|(doc, _, total)| *doc == pdf.id && *total > 0);
                showed_clear = status.downloads.is_empty();
            }
            event => {
                assert_eq!(event, SyncEvent::PayloadReady(pdf.id));
                break;
            }
        }
    }
    assert!(saw_download, "the payload download was shown");
    // The clear is published with one Progress by whichever engine step first finds the download over (G183): the
    // 100 ms tick, when it runs after the fetch wrote `Ready` and before the engine took the job's result (its Progress
    // then comes before the PayloadReady, and none follows), or else the PayloadReady's own step, which clears
    // `downloads` and ends with that Progress. So when the last read still showed the download, the clear's Progress is
    // the next one (waited for, not assumed sent within 200 ms: G9).
    if !showed_clear {
        wait(&rig.events, Duration::from_secs(5), |e| {
            matches!(e, SyncEvent::Progress)
        });
    }
    let clear = rig.handle.status();
    assert!(
        clear.downloads.is_empty(),
        "the last Progress published the clear"
    );
    // After it, idle means no Progress. One is let through only when the last read already showed the clear: a read
    // that came late can follow the PayloadReady's step storing the clear, and that step's Progress then comes after
    // the PayloadReady. It reports the stored status (the same `Arc`: nothing was published since).
    let in_flight = std::cell::Cell::new(showed_clear);
    quiet(&rig.events, Duration::from_millis(800), |e| {
        matches!(e, SyncEvent::Progress)
            && !(in_flight.replace(false) && Arc::ptr_eq(&rig.handle.status(), &clear))
    });
}

// --- Logs, threads, proxies ---

#[test]
fn the_engine_logs_no_server_address_token_or_account() {
    let logs = Logs::default();
    let rig = Rig::on(logs.runtime(), MANUAL, |cloud| {
        cloud.install(&library(), Schema::V3);
    });
    rig.handle.pair("zzzzzzzz".to_owned());
    wait(&rig.events, Duration::from_secs(5), |e| {
        matches!(e, SyncEvent::PairFailed(_))
    });
    rig.handle.pair(CODE.to_owned());
    wait(&rig.events, Duration::from_secs(10), |e| {
        matches!(e, SyncEvent::MirrorDone(_))
    });
    rig.cloud.set(|s| s.root_status = 503);
    rig.handle.sync_now();
    wait_until(Duration::from_secs(5), "a failed poll logged", || {
        !logs.named("poll failed").is_empty()
    });
    rig.handle.unpair(true);
    wait(&rig.events, Duration::from_secs(5), |e| {
        matches!(e, SyncEvent::Unpaired)
    });
    let lines = logs.all();
    assert!(!lines.is_empty());
    for line in &lines {
        for secret in [
            "127.0.0.1",
            "http",
            DEVICE_TOKEN,
            ACCOUNT,
            CODE,
            "c2ln",
            "zzzzzzzz",
        ] {
            assert!(!line.contains(secret), "{secret:?} in {line}");
        }
    }
}

#[test]
fn handles_events_and_status_cross_threads() {
    fn send_sync<T: Send + Sync>() {}
    fn send<T: Send>() {}
    send_sync::<SyncHandle>();
    send_sync::<SyncEvent>();
    send_sync::<SyncStatusSnapshot>();
    send::<EngineConfig>();
    let status = SyncStatusSnapshot {
        server_label: "private.host.example:3000".to_owned(),
        ..SyncStatusSnapshot::default()
    };
    assert!(
        !format!("{status:?}").contains("private.host"),
        "Debug redacts the server label"
    );
}

/// Set in the copies of this test binary that the proxy test below starts: which engine the copy runs,
/// `test` (`SyncEngine::start_without_proxy`) or `product` (`SyncEngine::start`).
const PROXY_CHILD: &str = "PL_SYNC_ENGINE_PROXY_CHILD";
/// Every variable reqwest reads a proxy from.
const PROXY_VARS: [&str; 6] = [
    "HTTP_PROXY",
    "http_proxy",
    "HTTPS_PROXY",
    "https_proxy",
    "ALL_PROXY",
    "all_proxy",
];

/// The child's side: the proxy variables point at the parent's counting listener, which drops every connection.
fn proxy_child(role: &str) {
    let rt = runtime();
    let cloud = rt.block_on(MockCloud::start());
    cloud.install(&library(), Schema::V3);
    let dir = tempfile::tempdir().unwrap();
    let cfg = config(
        rig_server(&cloud),
        dir.path(),
        Arc::new(MemoryStore::new()),
        MANUAL,
    );
    let handle = if role == "product" {
        SyncEngine::start(rt.handle(), cfg)
    } else {
        SyncEngine::start_without_proxy(rt.handle(), cfg)
    };
    let events = handle.events();
    handle.pair(CODE.to_owned());
    let outcome = wait(&events, Duration::from_secs(10), |e| {
        matches!(e, SyncEvent::Paired(_) | SyncEvent::PairFailed(_))
    });
    let received = rt.block_on(cloud.server.received_requests()).unwrap().len();
    if role == "product" {
        assert_eq!(
            outcome,
            SyncEvent::PairFailed(PairError::Unreachable),
            "sent to the proxy, which hangs up"
        );
        assert_eq!(received, 0, "nothing reached the server directly");
    } else {
        assert!(matches!(outcome, SyncEvent::Paired(_)), "{outcome:?}");
        assert!(received >= 3, "straight to the server");
    }
}

#[test]
fn the_product_engine_honours_the_proxy_environment_and_the_test_engine_ignores_it() {
    if let Ok(role) = std::env::var(PROXY_CHILD) {
        return proxy_child(&role);
    }
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let proxy = format!("http://{}", listener.local_addr().unwrap());
    let connections = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = connections.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            drop(stream);
        }
    });
    let run = |role: &str| {
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        child.args([
            "--exact",
            "the_product_engine_honours_the_proxy_environment_and_the_test_engine_ignores_it",
            "--nocapture",
            "--test-threads=1",
        ]);
        for var in PROXY_VARS {
            child.env(var, &proxy);
        }
        child
            .env_remove("NO_PROXY")
            .env_remove("no_proxy")
            .env(PROXY_CHILD, role)
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap()
    };
    assert!(
        run("test").success(),
        "the test engine paired with the server directly"
    );
    assert_eq!(
        connections.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "the test engine connected to the proxy"
    );
    assert!(
        run("product").success(),
        "the product engine went through the proxy"
    );
    assert!(
        connections.load(std::sync::atomic::Ordering::SeqCst) >= 1,
        "positive control: SyncEngine::start honours HTTP_PROXY"
    );
}

#[test]
fn a_stopped_engine_drops_commands_with_one_warning() {
    let rig = Rig::paired(MANUAL);
    // Stopped, not assumed stopped after 400 ms (G9): its command queue is gone, so every command below is dropped.
    stop(&rig);
    let logs = Logs::default();
    let _capture = logs.capture_thread();
    for _ in 0..100 {
        rig.handle.sync_now();
        rig.handle.window_focused();
    }
    assert_eq!(
        logs.named("sync command dropped: the engine is stopped or its queue is full")
            .len(),
        1,
        "the GUI thread logs once, not once per call"
    );
}

// --- B6 fix round 1 ---

/// Shuts the rig's own engine down and waits until it has closed its catalogue (a restart can open it) and stopped
/// altogether (`stopped`). An engine that never opened a catalogue is waited for the same way (G9: the tests used to
/// assume `shutdown(); sleep(300)` was enough).
fn stop(rig: &Rig) {
    rig.handle.shutdown();
    wait_until(
        Duration::from_secs(5),
        "the engine closed its catalogue",
        || rig.handle.store().is_none(),
    );
    stopped(&rig.events);
}

/// Waits until the engine behind `events` has stopped: its run loop has ended after its shutdown (every job stopped,
/// the notification socket and the catalogue closed, the command queue gone, so a handle's commands are dropped). The
/// engine holds the only sender of its events, so the channel reports disconnected exactly then, once the events still
/// queued are read (they are dropped here).
fn stopped(events: &Receiver<SyncEvent>) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match events.recv_deadline(deadline) {
            Ok(_) => {}
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => return,
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                panic!("the engine did not stop within 10 s")
            }
        }
    }
}

#[test]
fn the_cached_library_opens_while_the_keyring_waits_to_unlock_and_shutdown_does_not_wait_for_it() {
    // ACC-08 over deviation 15 (controller 2026-12-05): the account file's catalogue opens before the keyring is
    // read, and the read (a wallet's unlock prompt can hold it for minutes) never holds up the loop.
    let rig = Rig::paired(MANUAL);
    stop(&rig);
    let before = rig.hits("/sync/v4/root");
    let keyring = Arc::new(TestKeyring::locked(rig.secrets.clone()));
    let handle = start(
        rig.rt.handle(),
        config(
            rig_server(&rig.cloud),
            rig.dir.path(),
            keyring.clone(),
            AT_STARTUP,
        ),
    );
    let events = handle.events();
    wait_until(Duration::from_secs(5), "the cached library", || {
        handle.store().is_some()
    });
    assert_eq!(handle.store().unwrap().snapshot().docs.len(), 8);
    assert!(
        handle.status().paired,
        "paired as the account file says until the keyring answers"
    );
    wait_until(Duration::from_secs(5), "the keyring read", || {
        keyring.reads() >= 1
    });
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(
        rig.hits("/sync/v4/root"),
        before,
        "nothing is polled before the keyring answers"
    );
    keyring.unlock();
    wait(&events, Duration::from_secs(10), |e| {
        matches!(e, SyncEvent::MirrorDone(_))
    });
    handle.shutdown();
    wait_until(Duration::from_secs(5), "closed", || {
        handle.store().is_none()
    });

    let keyring = Arc::new(TestKeyring::locked(rig.secrets.clone()));
    let handle = start(
        rig.rt.handle(),
        config(
            rig_server(&rig.cloud),
            rig.dir.path(),
            keyring.clone(),
            AT_STARTUP,
        ),
    );
    wait_until(Duration::from_secs(5), "the cached library", || {
        handle.store().is_some()
    });
    wait_until(Duration::from_secs(5), "the keyring read", || {
        keyring.reads() >= 1
    });
    handle.shutdown();
    wait_until(
        Duration::from_secs(2),
        "Shutdown served while the keyring still waits",
        || handle.store().is_none(),
    );
    keyring.unlock();
}

#[test]
fn commands_are_served_while_a_catalogue_held_elsewhere_is_awaited() {
    // B6 review M9: opening waits up to 10 s for another holder, as a job; the loop answers meanwhile.
    let rig = Rig::paired(MANUAL);
    let held = rig.handle.store().unwrap();
    rig.handle.shutdown();
    let handle = rig.restart(MANUAL);
    let events = handle.events();
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        handle.store().is_none(),
        "still open elsewhere: the new engine waits for it"
    );
    handle.unpair(false);
    wait(&events, Duration::from_secs(3), |e| {
        matches!(e, SyncEvent::Unpaired)
    });
    drop(held);
    std::thread::sleep(Duration::from_millis(500));
    assert!(
        handle.store().is_none(),
        "the open the unpair cancelled does not come back"
    );
}

#[test]
fn an_unusable_ca_file_still_shows_the_cached_library() {
    // B6 review M8: a configuration error hides nothing that is on disk (ACC-08).
    let rig = Rig::paired(MANUAL);
    stop(&rig);
    let requests = rig.requests();
    let mut cfg = config(
        rig_server(&rig.cloud),
        rig.dir.path(),
        rig.secrets.clone(),
        MANUAL,
    );
    cfg.http.extra_ca_pem = Some(b"not a certificate".to_vec());
    let handle = start(rig.rt.handle(), cfg);
    wait_until(Duration::from_secs(5), "the cached library", || {
        handle.store().is_some()
    });
    assert_eq!(handle.store().unwrap().snapshot().docs.len(), 8);
    let status = handle.status();
    assert!(status.paired);
    assert_eq!(
        status.notice,
        Some(SyncNotice::TlsUntrusted {
            fingerprint_sha256: String::new()
        })
    );
    handle.sync_now();
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(rig.requests(), requests, "nothing is synced");
}

// --- B6f: SyncNotice::KeyringUnreadable ---

/// The warning one failed keyring read logs.
const MSG: &str = "the keyring could not be read: pairing unknown until it is read";

/// Shuts the rig's engine down and starts another on its data directory whose keyring refuses every read (a dismissed
/// unlock prompt), then waits until it shows the keyring notice.
fn restarted_with_an_unreadable_keyring(
    rig: &Rig,
    schedule: PollSchedule,
) -> (Arc<TestKeyring>, SyncHandle, Receiver<SyncEvent>) {
    stop(rig);
    let keyring = Arc::new(TestKeyring::new(rig.secrets.clone()));
    keyring.refuse_reads(true);
    let handle = start(
        rig.rt.handle(),
        config(
            rig_server(&rig.cloud),
            rig.dir.path(),
            keyring.clone(),
            schedule,
        ),
    );
    let events = handle.events();
    wait_until(Duration::from_secs(5), "the keyring notice", || {
        handle.status().notice == Some(SyncNotice::KeyringUnreadable)
    });
    (keyring, handle, events)
}

#[test]
fn an_unreadable_keyring_keeps_the_cached_library_says_so_and_sync_now_reads_it_again() {
    // B6f: a keyring read error is not "not paired". The cached library stays open with the notice, nothing is polled,
    // only Sync now reads the keyring again, and a read that answers lets the startup go on.
    let logs = Logs::default();
    let rig = Rig::on(logs.runtime(), MANUAL, |cloud| {
        cloud.install(&library(), Schema::V3);
    });
    rig.handle.pair(CODE.to_owned());
    wait(&rig.events, Duration::from_secs(10), |e| {
        matches!(e, SyncEvent::MirrorDone(_))
    });
    let before = rig.hits("/sync/v4/root");
    let (keyring, handle, events) = restarted_with_an_unreadable_keyring(&rig, AT_STARTUP);
    let status = handle.status();
    assert!(!status.paired, "pairing is not known");
    assert!(!status.unpair_pending);
    wait_until(Duration::from_secs(5), "the cached library", || {
        handle.store().is_some()
    });
    assert_eq!(
        handle.store().unwrap().snapshot().docs.len(),
        8,
        "the cached library stays open"
    );
    handle.window_focused();
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(keyring.reads(), 1, "focus never reads the keyring again");
    assert_eq!(
        rig.hits("/sync/v4/root"),
        before,
        "nothing is polled while pairing is not known"
    );

    handle.sync_now();
    wait_until(Duration::from_secs(5), "a second failed read", || {
        logs.named(MSG).len() == 2
    });
    assert_eq!(handle.status().notice, Some(SyncNotice::KeyringUnreadable));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(
        rig.hits("/sync/v4/root"),
        before,
        "a failed read leaves no follow-up poll behind"
    );

    keyring.refuse_reads(false);
    handle.sync_now();
    wait(&events, Duration::from_secs(10), |e| {
        matches!(e, SyncEvent::MirrorDone(_))
    });
    let status = handle.status();
    assert_eq!(status.notice, None, "the read answered");
    assert!(status.paired);
    assert_eq!(
        keyring.reads(),
        3,
        "the startup read and the two Sync now reads, nothing else"
    );

    let warnings = logs.named(MSG);
    assert_eq!(warnings.len(), 2);
    for line in &warnings {
        assert!(line.starts_with("WARN "), "{line}");
        assert!(line.contains(" error=keyring: keyring locked"), "{line}");
        assert_eq!(
            line.matches('=').count(),
            2,
            "only the error and the message: {line}"
        );
    }
    let server_scope = scope(&rig_server(&rig.cloud));
    for line in logs.all() {
        for secret in [
            "127.0.0.1",
            "http",
            DEVICE_TOKEN,
            ACCOUNT,
            CODE,
            server_scope.as_str(),
        ] {
            assert!(!line.contains(secret), "{secret:?} in {line}");
        }
    }
}

#[test]
fn an_unpaired_start_wakes_the_gui() {
    // G17 fix round 1: with no account file and no device token, every status the engine publishes equals the
    // placeholder `SyncEngine::start` stored; its first publish still replaces it and sends `Progress`, so the GUI
    // learns that the engine has answered.
    let rig = Rig::new(MANUAL);
    wait(&rig.events, Duration::from_secs(5), |e| {
        *e == SyncEvent::Progress
    });
    let status = rig.handle.status();
    assert!(!status.paired && status.notice.is_none() && !status.unpair_pending);
    assert_eq!(rig.requests(), 0, "nothing paired, nothing asked");
}

#[test]
fn the_engine_has_answered_once_its_first_publish_replaced_the_placeholder() {
    // G21: E4's `EngineGate` holds a new engine back until `answered`. A current-thread runtime runs the engine only
    // inside `block_on`, so right after `start` it has not published. Unpaired and manual, it sends no request
    // (RFC 5737 server).
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let handle = start(
        rt.handle(),
        config(
            ServerKind::rmfakecloud("https://192.0.2.10").unwrap(),
            dir.path(),
            Arc::new(MemoryStore::new()),
            MANUAL,
        ),
    );
    let placeholder = handle.status();
    assert!(!handle.answered(), "nothing published yet");
    let events = handle.events();
    rt.block_on(rt.spawn_blocking(move || {
        wait(&events, Duration::from_secs(5), |e| {
            *e == SyncEvent::Progress
        })
    }))
    .unwrap();
    assert!(handle.answered(), "the first publish answered");
    let published = handle.status();
    assert!(
        !Arc::ptr_eq(&placeholder, &published),
        "the status read after it is the engine's own"
    );
    assert_eq!(*published, *placeholder, "with the placeholder's values");
    handle.shutdown();
}

#[test]
fn a_start_whose_keyring_read_fails_wakes_the_gui_with_the_notice() {
    // G17 (B6f's start-up banner): a GUI that reads the status again on every event, as E4's `SyncStatus` does, sees
    // `KeyringUnreadable` without waiting for an unrelated wake (a focus change, a settings write).
    let rig = Rig::paired(MANUAL);
    stop(&rig);
    let keyring = Arc::new(TestKeyring::new(rig.secrets.clone()));
    keyring.refuse_reads(true);
    let handle = start(
        rig.rt.handle(),
        config(
            rig_server(&rig.cloud),
            rig.dir.path(),
            keyring.clone(),
            MANUAL,
        ),
    );
    let events = handle.events();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut seen = Vec::new();
    loop {
        let left = deadline
            .checked_duration_since(Instant::now())
            .unwrap_or_else(|| panic!("no event showed the keyring notice; saw {seen:?}"));
        let Ok(event) = events.recv_timeout(left) else {
            panic!("no event showed the keyring notice; saw {seen:?}");
        };
        seen.push(event);
        if handle.status().notice == Some(SyncNotice::KeyringUnreadable) {
            break;
        }
    }
    assert!(seen.contains(&SyncEvent::Progress), "{seen:?}");
    assert!(!handle.status().paired, "pairing is not known");
    assert_eq!(keyring.reads(), 1);
}

#[test]
fn a_pairing_ends_keyring_unreadable() {
    let rig = Rig::paired(MANUAL);
    let (keyring, handle, events) = restarted_with_an_unreadable_keyring(&rig, MANUAL);
    handle.pair(CODE.to_owned());
    wait(&events, Duration::from_secs(10), |e| {
        matches!(e, SyncEvent::Paired(_))
    });
    let status = handle.status();
    assert!(status.paired);
    assert_eq!(
        status.notice, None,
        "the pairing stored a device token: pairing is known again"
    );
    assert_eq!(
        keyring.reads(),
        1,
        "the pairing read nothing from the keyring"
    );
}

#[test]
fn an_unpair_ends_keyring_unreadable_and_both_show_while_it_waits() {
    let rig = Rig::paired(MANUAL);
    let (keyring, handle, events) = restarted_with_an_unreadable_keyring(&rig, MANUAL);
    keyring.hold_deletes();
    handle.unpair(false);
    wait_until(Duration::from_secs(5), "the unpair pending", || {
        handle.status().unpair_pending
    });
    assert_eq!(
        handle.status().notice,
        Some(SyncNotice::KeyringUnreadable),
        "both show while the keyring has not answered (E4)"
    );
    handle.sync_now();
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(keyring.reads(), 1, "no second read while an unpair waits");
    keyring.release_deletes();
    wait(&events, Duration::from_secs(5), |e| {
        matches!(e, SyncEvent::Unpaired)
    });
    let status = handle.status();
    assert_eq!(status.notice, None, "a completed unpair ends it");
    assert!(!status.paired);
    assert!(!status.unpair_pending);
    assert!(!keyring_has_a_device_token(
        &rig.secrets,
        &rig.rt,
        &rig_server(&rig.cloud)
    ));
}

#[test]
fn a_halting_notice_hidden_by_keyring_unreadable_shows_again_once_the_keyring_answers() {
    // B6f review m2: a catalogue from a newer Paperline halts syncing. While the keyring cannot be read, its notice hides
    // that one; once Sync now's read answers, the halting notice shows again and still nothing is synced.
    let rig = Rig::paired(MANUAL);
    let paths = rig.handle.account_paths().unwrap();
    rig.handle.shutdown();
    wait_until(Duration::from_secs(5), "the catalogue closed", || {
        StoreHandle::open(&paths).is_ok()
    });
    // `user_version` (bytes 60..64 of the SQLite header), as `a_newer_catalogue_shows_local_data_newer_and_syncs_nothing`
    // writes it.
    let mut bytes = std::fs::read(&paths.catalogue).unwrap();
    bytes[60..64].copy_from_slice(&99u32.to_be_bytes());
    std::fs::write(&paths.catalogue, bytes).unwrap();
    let (root, tokens) = (rig.hits("/sync/"), rig.hits("/token/"));
    let (keyring, handle, _events) = restarted_with_an_unreadable_keyring(&rig, AT_STARTUP);
    assert!(!handle.status().paired);

    keyring.refuse_reads(false);
    handle.sync_now();
    wait_until(Duration::from_secs(5), "the halting notice again", || {
        handle.status().notice
            == Some(SyncNotice::LocalDataNewer {
                found: 99,
                supported: 1,
            })
    });
    assert!(handle.status().paired, "the keyring answered");
    std::thread::sleep(Duration::from_millis(300));
    assert!(handle.store().is_none());
    assert_eq!(
        (rig.hits("/sync/"), rig.hits("/token/")),
        (root, tokens),
        "halted: nothing is synced, not even after the read answered"
    );
    assert_eq!(keyring.reads(), 2);
}

#[test]
fn a_download_while_the_keyring_is_unreadable_waits_for_its_read_and_an_answer_ends_the_notice() {
    // B6f fix rounds 1 and 2: a download needs the device token. Within 30 s of a failed read it fails at once (no unlock
    // prompt per download in a row); otherwise it waits for the engine's keyring read instead of reading the keyring
    // itself, and that read's answer is handled as any other, so the status never says the keyring could not be read
    // while a download goes on with a token.
    let rig = Rig::paired(MANUAL);
    let doc = pdf_doc(&library()).id;
    let (keyring, handle, events) = restarted_with_an_unreadable_keyring(&rig, MANUAL);
    wait_until(Duration::from_secs(5), "the cached library", || {
        handle.store().is_some()
    });
    let requests = rig.requests();
    let outcome = |events: &Receiver<SyncEvent>| {
        wait(events, Duration::from_secs(10), |e| {
            matches!(e, SyncEvent::PayloadReady(_) | SyncEvent::PayloadFailed(_))
        })
    };

    for _ in 0..3 {
        handle.fetch_payload(doc, Vec::new());
        assert_eq!(outcome(&events), SyncEvent::PayloadFailed(doc));
    }
    let status = handle.status();
    assert_eq!(
        status.notice,
        Some(SyncNotice::KeyringUnreadable),
        "a failed read keeps the notice"
    );
    assert!(!status.paired);
    assert_eq!(
        keyring.reads(),
        1,
        "downloads in a row within 30 s of the failed read read nothing"
    );
    assert_eq!(rig.requests(), requests, "nothing was asked of the server");

    // Sync now reads; a download asked for while that read waits on the unlock prompt waits for its answer.
    keyring.hold_reads();
    keyring.refuse_reads(false);
    handle.sync_now();
    wait_until(Duration::from_secs(5), "Sync now's read", || {
        keyring.reads() == 2
    });
    handle.fetch_payload(doc, Vec::new());
    quiet(&events, Duration::from_millis(300), |e| {
        matches!(e, SyncEvent::PayloadReady(_) | SyncEvent::PayloadFailed(_))
    });
    assert_eq!(
        handle.status().notice,
        Some(SyncNotice::KeyringUnreadable),
        "not answered yet"
    );
    keyring.release_reads();
    assert_eq!(outcome(&events), SyncEvent::PayloadReady(doc));
    let status = handle.status();
    assert_eq!(status.notice, None, "the read answered");
    assert!(status.paired);
    assert_eq!(
        keyring.reads(),
        2,
        "the download used the device token that read found"
    );
    assert_eq!(state_of(&handle, doc), DocState::Ready);
}

#[test]
fn a_verify_while_the_keyring_is_unreadable_waits_for_its_read_and_an_answer_ends_the_notice() {
    let rig = Rig::paired(MANUAL);
    let (keyring, handle, events) = restarted_with_an_unreadable_keyring(&rig, MANUAL);
    wait_until(Duration::from_secs(5), "the cached library", || {
        handle.store().is_some()
    });
    let outcome = |events: &Receiver<SyncEvent>| {
        wait(events, Duration::from_secs(10), |e| {
            matches!(e, SyncEvent::Verified(_) | SyncEvent::VerifyFailed)
        })
    };

    for _ in 0..3 {
        handle.verify_library();
        assert_eq!(outcome(&events), SyncEvent::VerifyFailed);
    }
    assert_eq!(
        handle.status().notice,
        Some(SyncNotice::KeyringUnreadable),
        "a failed read keeps the notice"
    );
    assert_eq!(keyring.reads(), 1, "verifies in a row read nothing");

    keyring.hold_reads();
    keyring.refuse_reads(false);
    handle.sync_now();
    wait_until(Duration::from_secs(5), "Sync now's read", || {
        keyring.reads() == 2
    });
    handle.verify_library();
    quiet(&events, Duration::from_millis(300), |e| {
        matches!(e, SyncEvent::Verified(_) | SyncEvent::VerifyFailed)
    });
    keyring.release_reads();
    let event = outcome(&events);
    assert!(matches!(event, SyncEvent::Verified(_)), "{event:?}");
    let SyncEvent::Verified(report) = event else {
        unreachable!()
    };
    assert_eq!(report.docs, 8);
    let status = handle.status();
    assert_eq!(status.notice, None, "the read answered");
    assert!(status.paired);
    assert_eq!(keyring.reads(), 2);
}

/// The document ids of a fixture library.
fn ids(docs: &[pl_format::fixtures::FixtureDoc]) -> std::collections::BTreeSet<DocId> {
    docs.iter().map(|doc| doc.id).collect()
}

/// The document ids a catalogue holds.
fn ids_in(store: &StoreHandle) -> std::collections::BTreeSet<DocId> {
    store.snapshot().docs.iter().map(|row| row.id).collect()
}

/// The catalogue of `account` on `server` under `dir`, opened once the engines have let go of it.
fn catalogue_of(dir: &Path, server: &ServerKind, account: &str) -> StoreHandle {
    let paths = Paths::for_tests(dir).account_dir(&AccountKey::derive(&server.origin(), account));
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match StoreHandle::open(&paths) {
            Ok(store) => return store,
            Err(error) if Instant::now() < deadline => {
                let _ = error;
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(error) => panic!("{error}"),
        }
    }
}

/// Every event up to the first `want` within `limit` (that one last); panics listing them if it never came.
fn events_until(
    events: &Receiver<SyncEvent>,
    limit: Duration,
    want: impl Fn(&SyncEvent) -> bool,
) -> Vec<SyncEvent> {
    let deadline = Instant::now() + limit;
    let mut seen = Vec::new();
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        match events.recv_timeout(left) {
            Ok(event) => {
                let done = want(&event);
                seen.push(event);
                if done {
                    return seen;
                }
            }
            Err(_) => break,
        }
    }
    panic!("no matching event within {limit:?}; saw {seen:?}");
}

fn paired_with(account: &str) -> impl Fn(&SyncEvent) -> bool + '_ {
    move |e| matches!(e, SyncEvent::Paired(info) if info.account_id == account)
}

#[test]
fn a_re_pairing_whose_user_token_fails_never_mirrors_the_new_account_into_the_old_library() {
    // B6 review I1 (a): `device/new` replaced the device token, then `user/new` failed. That is a pairing left
    // pending, not a failed one, and the new token names another account: the first poll that gets a user token
    // (here the next start's, since a failed refresh is repeated for 30 s) finds that out before reading anything
    // under /sync and switches to that account's library.
    let rig = Rig::paired(MANUAL);
    let server = rig_server(&rig.cloud);
    let device_new = rig.hits("/token/json/2/device/new");
    rig.cloud.set(|s| {
        s.account = OTHER_ACCOUNT.to_owned();
        s.user_status = 503;
    });
    rig.cloud.install(&other_library(), Schema::V3);
    rig.handle.pair(CODE.to_owned());
    wait_until(Duration::from_secs(5), "the new device token", || {
        rig.hits("/token/json/2/device/new") > device_new
    });
    quiet(&rig.events, Duration::from_millis(800), |e| {
        matches!(
            e,
            SyncEvent::PairFailed(_) | SyncEvent::MirrorDone(_) | SyncEvent::Paired(_)
        )
    });
    assert!(rig.handle.status().paired);
    stop(&rig);
    rig.cloud.set(|s| s.user_status = 200);
    let handle = rig.restart(AT_STARTUP);
    let events = handle.events();
    let seen = events_until(&events, Duration::from_secs(10), paired_with(OTHER_ACCOUNT));
    assert!(
        !seen.iter().any(|e| matches!(e, SyncEvent::MirrorDone(_))),
        "nothing was mirrored before the switch ({seen:?})"
    );
    wait(&events, Duration::from_secs(10), |e| {
        matches!(e, SyncEvent::MirrorDone(_))
    });
    assert_eq!(ids_in(&handle.store().unwrap()), ids(&other_library()));
    handle.shutdown();
    wait_until(Duration::from_secs(5), "closed", || {
        handle.store().is_none()
    });
    assert_eq!(
        ids_in(&catalogue_of(rig.dir.path(), &server, ACCOUNT)),
        ids(&library()),
        "the old account's library never received the new account's documents"
    );
}

#[test]
fn an_account_file_that_names_another_account_than_the_token_is_corrected_before_anything_is_mirrored()
 {
    // B6 review I1 (b): a re-pairing to another account whose account file could not be written leaves the old
    // file; the next start opens that account's library from it, and its first poll finds that the token names the
    // other account before reading anything under /sync.
    use std::os::unix::fs::PermissionsExt;
    let rig = Rig::paired(MANUAL);
    let server = rig_server(&rig.cloud);
    let servers = Paths::for_tests(rig.dir.path()).data.join("servers");
    rig.wait_for_socket();
    let sockets = rig.cloud.sockets_accepted();
    rig.cloud.set(|s| s.account = OTHER_ACCOUNT.to_owned());
    rig.cloud.install(&other_library(), Schema::V3);
    std::fs::set_permissions(&servers, std::fs::Permissions::from_mode(0o500)).unwrap();
    if !permissions_apply(
        "engine::an_account_file_that_names_another_account_than_the_token_is_corrected_before_anything_is_mirrored",
        || create_in(&servers),
        || set_mode(&servers, 0o700),
    ) {
        return;
    }
    rig.handle.pair(CODE.to_owned());
    wait(
        &rig.events,
        Duration::from_secs(10),
        paired_with(OTHER_ACCOUNT),
    );
    wait(&rig.events, Duration::from_secs(10), |e| {
        matches!(e, SyncEvent::MirrorDone(_))
    });
    wait_until(
        Duration::from_secs(5),
        "a notification socket for the new account (M3)",
        || rig.cloud.sockets_accepted() > sockets,
    );
    stop(&rig);
    let handle = rig.restart(AT_STARTUP);
    let events = handle.events();
    let seen = events_until(&events, Duration::from_secs(10), paired_with(OTHER_ACCOUNT));
    assert!(
        !seen.iter().any(|e| matches!(e, SyncEvent::MirrorDone(_))),
        "nothing was mirrored into the account file's library ({seen:?})"
    );
    wait(&events, Duration::from_secs(10), |e| {
        matches!(e, SyncEvent::MirrorDone(_))
    });
    assert_eq!(
        handle.account_paths().unwrap().data_dir,
        Paths::for_tests(rig.dir.path())
            .account_dir(&AccountKey::derive(&server.origin(), OTHER_ACCOUNT))
            .data_dir
    );
    assert_eq!(ids_in(&handle.store().unwrap()), ids(&other_library()));
    handle.shutdown();
    wait_until(Duration::from_secs(5), "closed", || {
        handle.store().is_none()
    });
    std::fs::set_permissions(&servers, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(
        ids_in(&catalogue_of(rig.dir.path(), &server, ACCOUNT)),
        ids(&library()),
        "the account file's library never received the other account's documents"
    );
}

#[test]
fn a_pairing_whose_library_cannot_be_opened_is_still_reported_as_paired() {
    // B6 review M7: the device token is stored, so the pairing worked; the library that did not open is a notice,
    // not a PairFailed next to `paired: true`.
    let rig = Rig::new(MANUAL);
    let server = rig_server(&rig.cloud);
    let data_dir = Paths::for_tests(rig.dir.path())
        .account_dir(&AccountKey::derive(&server.origin(), ACCOUNT))
        .data_dir;
    std::fs::create_dir_all(data_dir.parent().unwrap()).unwrap();
    std::fs::write(&data_dir, b"a file where the account's directory goes").unwrap();
    rig.handle.pair(CODE.to_owned());
    let event = wait(&rig.events, Duration::from_secs(10), |e| {
        matches!(e, SyncEvent::Paired(_) | SyncEvent::PairFailed(_))
    });
    assert!(matches!(event, SyncEvent::Paired(_)), "{event:?}");
    let status = rig.handle.status();
    assert!(status.paired);
    assert_eq!(status.notice, Some(SyncNotice::LocalDataUnavailable));
    assert!(rig.handle.store().is_none());
}

/// True once the account's catalogue, blobs and data directory are gone.
fn deleted(paths: &pl_store::paths::AccountPaths) -> bool {
    !paths.catalogue.exists() && !paths.blobs.exists() && !paths.data_dir.exists()
}

fn wipe_markers(dir: &Path) -> usize {
    walk(dir)
        .iter()
        .filter(|p| p.extension().is_some_and(|e| e == "wipe"))
        .count()
}

#[test]
fn a_deletion_held_up_by_open_handles_is_finished_by_the_next_start() {
    // B6 review I3: the deletion is recorded before Unpaired, so an engine that stops before the GUI lets go of the
    // catalogue does not lose it.
    let rig = Rig::new(MANUAL);
    stop(&rig);
    let first = runtime();
    let handle = start(
        first.handle(),
        config(
            rig_server(&rig.cloud),
            rig.dir.path(),
            rig.secrets.clone(),
            MANUAL,
        ),
    );
    let events = handle.events();
    handle.pair(CODE.to_owned());
    wait(&events, Duration::from_secs(10), |e| {
        matches!(e, SyncEvent::MirrorDone(_))
    });
    let held = handle.store().unwrap();
    let paths = handle.account_paths().unwrap();
    handle.unpair(true);
    wait(&events, Duration::from_secs(5), |e| {
        matches!(e, SyncEvent::Unpaired)
    });
    // This engine is gone before the GUI lets go: nothing of this run can finish the deletion.
    first.shutdown_timeout(Duration::from_secs(5));
    drop(held);
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        paths.catalogue.exists(),
        "nothing deleted it in the meantime"
    );
    assert_eq!(wipe_markers(rig.dir.path()), 1, "the deletion is recorded");
    let handle = rig.restart(MANUAL);
    wait_until(Duration::from_secs(5), "deleted by the next start", || {
        deleted(&paths)
    });
    wait_until(Duration::from_secs(2), "the record goes with it", || {
        wipe_markers(rig.dir.path()) == 0
    });
    assert!(handle.store().is_none());
    assert_eq!(handle.status().notice, None);
}

#[test]
fn a_deletion_that_fails_is_shown_and_tried_again() {
    // B6 review I3: a failure is visible (not only a log line), and the deletion completes once it can.
    use std::os::unix::fs::PermissionsExt;
    let rig = Rig::paired(MANUAL);
    let paths = rig.handle.account_paths().unwrap();
    let cache = paths.blobs.parent().unwrap().to_owned();
    std::fs::set_permissions(&cache, std::fs::Permissions::from_mode(0o500)).unwrap();
    if !permissions_apply(
        "engine::a_deletion_that_fails_is_shown_and_tried_again",
        || create_in(&cache),
        || set_mode(&cache, 0o700),
    ) {
        return;
    }
    rig.handle.unpair(true);
    wait(&rig.events, Duration::from_secs(5), |e| {
        matches!(e, SyncEvent::Unpaired)
    });
    // The attempt runs as a job right after `Unpaired` (B6 re-review m5).
    wait_until(Duration::from_secs(2), "CacheNotDeleted", || {
        rig.handle.status().notice == Some(SyncNotice::CacheNotDeleted)
    });
    std::fs::set_permissions(&cache, std::fs::Permissions::from_mode(0o700)).unwrap();
    wait_until(Duration::from_secs(10), "deleted once it can be", || {
        deleted(&paths) && !cache.exists()
    });
    wait_until(Duration::from_secs(2), "the notice goes", || {
        rig.handle.status().notice.is_none()
    });
}

#[test]
fn a_deletion_asked_for_while_the_catalogue_is_still_opening_goes_once_it_is_released() {
    // B6 review I3: with no account open (here: still waiting for its catalogue), the deletion takes the account
    // being opened (or the account file's).
    let rig = Rig::paired(MANUAL);
    let held = rig.handle.store().unwrap();
    let paths = rig.handle.account_paths().unwrap();
    rig.handle.shutdown();
    let handle = rig.restart(MANUAL);
    let events = handle.events();
    std::thread::sleep(Duration::from_millis(300));
    assert!(handle.store().is_none(), "still held elsewhere");
    handle.unpair(true);
    wait(&events, Duration::from_secs(3), |e| {
        matches!(e, SyncEvent::Unpaired)
    });
    assert!(paths.catalogue.exists(), "not deleted under its holder");
    drop(held);
    wait_until(Duration::from_secs(8), "deleted once released", || {
        deleted(&paths)
    });
    assert_eq!(wipe_markers(rig.dir.path()), 0);
}

#[test]
fn an_unpair_the_keyring_refuses_keeps_the_pairing_and_says_so() {
    // B6 review M6: while the device token stays in the keyring, the next start would pair again silently; so
    // nothing changes, and the user is told.
    let rig = Rig::new(MANUAL);
    stop(&rig);
    let keyring = Arc::new(TestKeyring::new(rig.secrets.clone()));
    let handle = start(
        rig.rt.handle(),
        config(
            rig_server(&rig.cloud),
            rig.dir.path(),
            keyring.clone(),
            MANUAL,
        ),
    );
    let events = handle.events();
    handle.pair(CODE.to_owned());
    wait(&events, Duration::from_secs(10), |e| {
        matches!(e, SyncEvent::MirrorDone(_))
    });
    let paths = handle.account_paths().unwrap();
    let server = rig_server(&rig.cloud);
    keyring.refuse_deletes(true);
    handle.unpair(true);
    let event = wait(&events, Duration::from_secs(5), |e| {
        matches!(e, SyncEvent::Unpaired | SyncEvent::UnpairFailed)
    });
    assert_eq!(event, SyncEvent::UnpairFailed);
    let status = handle.status();
    assert!(status.paired);
    assert_eq!(status.notice, Some(SyncNotice::UnpairFailed));
    assert!(handle.store().is_some(), "still paired: the library stays");
    assert!(paths.catalogue.exists());
    assert_eq!(wipe_markers(rig.dir.path()), 0, "no deletion was recorded");
    assert!(keyring_has_a_device_token(&rig.secrets, &rig.rt, &server));
    keyring.refuse_deletes(false);
    handle.unpair(true);
    wait(&events, Duration::from_secs(5), |e| {
        matches!(e, SyncEvent::Unpaired)
    });
    assert!(!keyring_has_a_device_token(&rig.secrets, &rig.rt, &server));
    wait_until(Duration::from_secs(5), "deleted", || deleted(&paths));
    assert_eq!(handle.status().notice, None);
}

#[test]
fn an_unpair_with_an_unusable_ca_file_still_forgets_the_device_token() {
    // B6 review M6: without an HTTP client there is no `Auth`; the engine deletes the keyring item itself.
    let rig = Rig::paired(MANUAL);
    stop(&rig);
    let server = rig_server(&rig.cloud);
    let mut cfg = config(server.clone(), rig.dir.path(), rig.secrets.clone(), MANUAL);
    cfg.http.extra_ca_pem = Some(b"not a certificate".to_vec());
    let handle = start(rig.rt.handle(), cfg);
    let events = handle.events();
    wait_until(Duration::from_secs(5), "the cached library", || {
        handle.store().is_some()
    });
    let paths = handle.account_paths().unwrap();
    handle.unpair(true);
    wait(&events, Duration::from_secs(5), |e| {
        matches!(e, SyncEvent::Unpaired)
    });
    assert!(!keyring_has_a_device_token(&rig.secrets, &rig.rt, &server));
    wait_until(Duration::from_secs(5), "deleted", || deleted(&paths));
}

/// How many events matching `want` arrive within `limit`.
fn count(
    events: &Receiver<SyncEvent>,
    limit: Duration,
    want: impl Fn(&SyncEvent) -> bool,
) -> usize {
    let deadline = Instant::now() + limit;
    let mut n = 0;
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        match events.recv_timeout(left) {
            Ok(event) if want(&event) => n += 1,
            Ok(_) => {}
            Err(_) => break,
        }
    }
    n
}

#[test]
fn verify_library_always_ends_with_an_event() {
    // B6 review M1: without an account, and when it fails, "Verify library" still learns it ended.
    let rig = Rig::new(MANUAL);
    rig.handle.verify_library();
    assert_eq!(
        wait(&rig.events, Duration::from_secs(5), |e| matches!(
            e,
            SyncEvent::Verified(_) | SyncEvent::VerifyFailed
        )),
        SyncEvent::VerifyFailed,
        "no account"
    );
    rig.handle.pair(CODE.to_owned());
    wait(&rig.events, Duration::from_secs(10), |e| {
        matches!(e, SyncEvent::MirrorDone(_))
    });
    rig.cloud.set(|s| s.root_status = 503);
    rig.handle.verify_library();
    assert_eq!(
        wait(&rig.events, Duration::from_secs(5), |e| matches!(
            e,
            SyncEvent::Verified(_) | SyncEvent::VerifyFailed
        )),
        SyncEvent::VerifyFailed,
        "the server is busy"
    );
}

#[test]
fn a_stopped_engine_keeps_no_connection_to_the_server_open() {
    // B6 review M2: the handle keeps the request counts, not the HTTP client with its pooled keep-alive connections.
    let rig = Rig::paired(MANUAL);
    assert!(
        rig.cloud.http_open() >= 1,
        "the client keeps its connections while the engine runs"
    );
    stop(&rig);
    wait_until(
        Duration::from_secs(5),
        "every connection closed while a handle remains",
        || rig.cloud.http_open() == 0,
    );
    assert!(
        rig.handle.transport_counts().get > 0,
        "the counts stay readable"
    );
}

#[test]
fn repeated_requests_for_one_document_download_it_once_at_a_time() {
    // B6 review M4: a request per page turn must not start parallel downloads of one document.
    let rig = Rig::paired(MANUAL);
    let docs = library();
    let pdf = pdf_doc(&docs);
    rig.cloud.set(|s| s.blob_delay = Duration::from_millis(200));
    for _ in 0..5 {
        rig.handle.fetch_payload(pdf.id, Vec::new());
    }
    assert_eq!(
        wait(&rig.events, Duration::from_secs(10), |e| matches!(
            e,
            SyncEvent::PayloadReady(_) | SyncEvent::PayloadFailed(_)
        )),
        SyncEvent::PayloadReady(pdf.id)
    );
    let more = count(&rig.events, Duration::from_millis(1500), |e| {
        matches!(e, SyncEvent::PayloadReady(_) | SyncEvent::PayloadFailed(_))
    });
    assert!(
        more <= 1,
        "one download, then at most the newest request again: {more} more"
    );
    for (name, bytes) in &pdf.files {
        let hash = pl_format::ids::Hash::of(bytes);
        let hits = rig.hits(&format!("/sync/v3/files/{}", hash.to_hex()));
        assert!(hits <= 1, "{name} was downloaded {hits} times");
    }
}

#[test]
fn a_refused_token_stops_the_prefetch_queue_instead_of_failing_every_document() {
    // B6 review M5: a download that fails for the whole account (here: its token refused) stops the prefetch queue
    // and says so, instead of failing every queued document in turn.
    let docs = library();
    let recent: HashSet<DocId> = docs
        .iter()
        .filter(|d| d.files.iter().any(|(n, _)| n.ends_with(".pdf")))
        .map(|d| d.id)
        .collect();
    assert_eq!(recent.len(), 3);
    let day_ago = now_ms() - 86_400_000;
    let docs: Vec<_> = docs
        .into_iter()
        .map(|d| {
            if recent.contains(&d.id) {
                touched(vec![d], day_ago).pop().unwrap()
            } else {
                d
            }
        })
        .collect();
    let refused: HashSet<pl_format::ids::Hash> = docs
        .iter()
        .filter(|d| recent.contains(&d.id))
        .flat_map(|d| d.files.iter())
        .filter(|(n, _)| n.ends_with(".pdf") || n.ends_with(".epub"))
        .map(|(_, bytes)| pl_format::ids::Hash::of(bytes))
        .collect();
    let rig = Rig::with(MANUAL, |cloud| {
        cloud.install(&docs, Schema::V3);
        cloud.set(|s| s.refused = refused);
    });
    rig.handle.pair(CODE.to_owned());
    wait(&rig.events, Duration::from_secs(10), |e| {
        matches!(e, SyncEvent::MirrorDone(_))
    });
    let seen = events_until(&rig.events, Duration::from_secs(10), |e| {
        matches!(e, SyncEvent::AuthNeeded { .. })
    });
    let failed = seen
        .iter()
        .filter(|e| matches!(e, SyncEvent::PayloadFailed(_)))
        .count()
        + count(&rig.events, Duration::from_millis(1000), |e| {
            matches!(e, SyncEvent::PayloadFailed(_))
        });
    assert_eq!(failed, 1, "the queue stopped after the first refusal");
    assert_eq!(rig.handle.status().notice, Some(SyncNotice::RePairNeeded));
}

#[test]
fn unpair_with_delete_removes_a_newer_paperlines_catalogue_too() {
    // B6 fix round 2 (controller 2026-12-05 ~09:55): the user's request wins whatever the catalogue's schema; it is
    // deleted under open's claim without being opened.
    let rig = Rig::paired(MANUAL);
    let paths = rig.handle.account_paths().unwrap();
    rig.handle.shutdown();
    wait_until(Duration::from_secs(5), "the catalogue closed", || {
        StoreHandle::open(&paths).is_ok()
    });
    // `user_version` (bytes 60..64 of the SQLite header) as a newer Paperline leaves it.
    let mut bytes = std::fs::read(&paths.catalogue).unwrap();
    bytes[60..64].copy_from_slice(&99u32.to_be_bytes());
    std::fs::write(&paths.catalogue, bytes).unwrap();
    let handle = rig.restart(MANUAL);
    let events = handle.events();
    wait_until(Duration::from_secs(5), "the notice", || {
        matches!(
            handle.status().notice,
            Some(SyncNotice::LocalDataNewer { .. })
        )
    });
    handle.unpair(true);
    wait(&events, Duration::from_secs(5), |e| {
        matches!(e, SyncEvent::Unpaired)
    });
    wait_until(Duration::from_secs(5), "deleted", || {
        deleted(&paths) && !paths.blobs.parent().unwrap().exists()
    });
    assert_eq!(wipe_markers(rig.dir.path()), 0, "no deletion left pending");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(handle.status().notice, None, "no CacheNotDeleted");
}

// --- B6 fix round 3 ---

/// An engine on `rig`'s data and mock whose keyring is a [`TestKeyring`] over `rig`'s, paired and mirrored.
fn paired_with_keyring(rig: &Rig) -> (Arc<TestKeyring>, SyncHandle, Receiver<SyncEvent>) {
    stop(rig);
    let keyring = Arc::new(TestKeyring::new(rig.secrets.clone()));
    let handle = start(
        rig.rt.handle(),
        config(
            rig_server(&rig.cloud),
            rig.dir.path(),
            keyring.clone(),
            MANUAL,
        ),
    );
    let events = handle.events();
    handle.pair(CODE.to_owned());
    wait(&events, Duration::from_secs(10), |e| {
        matches!(e, SyncEvent::MirrorDone(_))
    });
    (keyring, handle, events)
}

#[test]
fn an_unpair_whose_keyring_delete_waits_does_not_hold_up_the_engine() {
    // B6 re-review I-1: the keyring delete can wait on an unlock prompt for minutes; it runs as a job, so commands
    // and Shutdown are served meanwhile, and a Shutdown that cuts it short leaves the pairing as it was.
    let rig = Rig::new(MANUAL);
    let (keyring, handle, events) = paired_with_keyring(&rig);
    let server = rig_server(&rig.cloud);
    keyring.hold_deletes();
    handle.unpair(true);
    wait_until(Duration::from_secs(5), "the keyring delete", || {
        keyring.deletes() >= 1
    });
    let docs = library();
    let pdf = pdf_doc(&docs);
    handle.fetch_payload(pdf.id, Vec::new());
    assert_eq!(
        wait(&events, Duration::from_secs(5), |e| matches!(
            e,
            SyncEvent::PayloadReady(_) | SyncEvent::PayloadFailed(_)
        )),
        SyncEvent::PayloadReady(pdf.id),
        "commands are served while the keyring delete waits"
    );
    assert!(handle.status().paired, "paired until the keyring answers");
    handle.shutdown();
    wait_until(
        Duration::from_secs(2),
        "Shutdown served while the keyring delete waits",
        || handle.store().is_none(),
    );
    keyring.release_deletes();
    // The controller's R4-I1 decision (round 5): the unpair is recorded, and the next start finishes it.
    assert!(
        keyring_has_a_device_token(&rig.secrets, &rig.rt, &server),
        "the delete Shutdown cut short did not run"
    );
    assert_eq!(
        markers(rig.dir.path(), "unpair"),
        1,
        "the unpair is recorded"
    );
}

#[test]
fn a_refused_unpair_changes_nothing_so_requested_payloads_are_still_refetched() {
    // B6 re-review m6: nothing is cleared before the keyring answers.
    let rig = Rig::new(MANUAL);
    let (keyring, handle, events) = paired_with_keyring(&rig);
    let docs = library();
    let pdf = pdf_doc(&docs);
    handle.fetch_payload(pdf.id, Vec::new());
    wait(&events, Duration::from_secs(10), |e| {
        matches!(e, SyncEvent::PayloadReady(_))
    });
    keyring.refuse_deletes(true);
    handle.unpair(false);
    wait(&events, Duration::from_secs(5), |e| {
        matches!(e, SyncEvent::UnpairFailed)
    });
    handle.retry(pdf.id);
    assert_eq!(
        wait(&events, Duration::from_secs(10), |e| matches!(
            e,
            SyncEvent::PayloadReady(_) | SyncEvent::PayloadFailed(_)
        )),
        SyncEvent::PayloadReady(pdf.id),
        "the payload is still one this session requested"
    );
}

#[test]
fn a_pairing_an_unpair_overtakes_still_ends_with_an_event() {
    // B6 re-review m6 and R3-I1: a pairing in flight when an unpair comes finishes and reports its own outcome first.
    let rig = Rig::new(MANUAL);
    let server = rig_server(&rig.cloud);
    rig.cloud
        .set(|s| s.device_delay = Duration::from_millis(800));
    let device_new = rig.hits("/token/json/2/device/new");
    rig.handle.pair(CODE.to_owned());
    wait_until(Duration::from_secs(5), "the pairing in flight", || {
        rig.hits("/token/json/2/device/new") > device_new
    });
    rig.handle.unpair(false);
    let seen = events_until(&rig.events, Duration::from_secs(10), |e| {
        matches!(e, SyncEvent::Unpaired)
    });
    assert!(
        seen.iter()
            .any(|e| matches!(e, SyncEvent::Paired(_) | SyncEvent::PairFailed(_))),
        "the pairing ended with an event ({seen:?})"
    );
    std::thread::sleep(Duration::from_millis(1200));
    assert!(!rig.handle.status().paired);
    assert!(!keyring_has_a_device_token(&rig.secrets, &rig.rt, &server));
}

fn pdf_blob(doc: &pl_format::fixtures::FixtureDoc) -> pl_format::ids::Hash {
    pl_format::ids::Hash::of(
        &doc.files
            .iter()
            .find(|(n, _)| n.ends_with(".pdf"))
            .unwrap()
            .1,
    )
}

#[test]
fn a_download_after_the_token_changed_account_never_lands_in_the_shown_library() {
    // B6 re-review m1: a pending re-pairing left a device token of another account under the account file's library;
    // the first download checks the token's account (as polls do) and switches instead of downloading with it.
    let rig = Rig::paired(MANUAL);
    let server = rig_server(&rig.cloud);
    let docs = library();
    let pdf = pdf_doc(&docs);
    let device_new = rig.hits("/token/json/2/device/new");
    rig.cloud.set(|s| {
        s.account = OTHER_ACCOUNT.to_owned();
        s.user_status = 503;
    });
    rig.handle.pair(CODE.to_owned());
    wait_until(Duration::from_secs(5), "the new device token", || {
        rig.hits("/token/json/2/device/new") > device_new
    });
    quiet(&rig.events, Duration::from_millis(800), |e| {
        matches!(e, SyncEvent::PairFailed(_) | SyncEvent::Paired(_))
    });
    stop(&rig);
    rig.cloud.set(|s| s.user_status = 200);
    let handle = rig.restart(MANUAL);
    let events = handle.events();
    wait_until(Duration::from_secs(5), "the account file's library", || {
        handle.store().is_some()
    });
    handle.fetch_payload(pdf.id, Vec::new());
    let seen = events_until(&events, Duration::from_secs(10), paired_with(OTHER_ACCOUNT));
    assert!(
        seen.contains(&SyncEvent::PayloadFailed(pdf.id)),
        "the request ends, nothing downloaded ({seen:?})"
    );
    assert!(!seen.contains(&SyncEvent::PayloadReady(pdf.id)), "{seen:?}");
    handle.shutdown();
    wait_until(Duration::from_secs(5), "closed", || {
        handle.store().is_none()
    });
    let paths = Paths::for_tests(rig.dir.path())
        .account_dir(&AccountKey::derive(&server.origin(), ACCOUNT));
    assert!(
        !pl_store::blobs::BlobCache::open(&paths.blobs)
            .unwrap()
            .contains(&pdf_blob(pdf)),
        "nothing was downloaded into the shown library with the other account's token"
    );
}

#[test]
fn a_pairing_stops_running_downloads_and_holds_new_ones_until_it_ends() {
    // B6 re-review m1: the device token may change under a download, as under a poll.
    let rig = Rig::paired(MANUAL);
    let docs = library();
    let pdf = pdf_doc(&docs);
    let blob = format!("/sync/v3/files/{}", pdf_blob(pdf).to_hex());
    rig.cloud
        .set(|s| s.blob_delay = Duration::from_millis(1500));
    rig.handle.fetch_payload(pdf.id, Vec::new());
    wait_until(Duration::from_secs(5), "the download in flight", || {
        rig.hits(&blob) >= 1
    });
    rig.cloud.set(|s| {
        s.blob_delay = Duration::ZERO;
        s.device_delay = Duration::from_millis(800);
    });
    rig.handle.pair(CODE.to_owned());
    assert_eq!(
        wait(&rig.events, Duration::from_secs(5), |e| matches!(
            e,
            SyncEvent::PayloadReady(_) | SyncEvent::PayloadFailed(_)
        )),
        SyncEvent::PayloadFailed(pdf.id),
        "the running download stops when the pairing starts"
    );
    let before = rig.hits(&blob);
    rig.handle.fetch_payload(pdf.id, Vec::new());
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(
        rig.hits(&blob),
        before,
        "a new request waits for the pairing"
    );
    let seen = events_until(&rig.events, Duration::from_secs(10), |e| {
        matches!(e, SyncEvent::PayloadReady(_))
    });
    assert!(
        seen.iter().any(|e| matches!(e, SyncEvent::Paired(_))),
        "it ran once the pairing ended ({seen:?})"
    );
}

#[test]
fn a_pairing_stops_the_poll_that_runs() {
    // B6 re-review m2 (the Pair gate): the device token may change under a running poll. Re-paired to the same
    // account, no account switch stops it either, so it must not finish after the pairing started.
    let rig = Rig::paired(MANUAL);
    rig.cloud
        .set(|s| s.root_delay = Duration::from_millis(1000));
    let roots = rig.hits("/sync/v4/root");
    rig.handle.sync_now();
    wait_until(Duration::from_secs(5), "the poll in flight", || {
        rig.hits("/sync/v4/root") > roots
    });
    rig.handle.pair(CODE.to_owned());
    wait(&rig.events, Duration::from_secs(10), |e| {
        matches!(e, SyncEvent::Paired(_))
    });
    let mirrors = count(&rig.events, Duration::from_millis(3500), |e| {
        matches!(e, SyncEvent::MirrorDone(_))
    });
    assert_eq!(mirrors, 1, "only the pairing's own poll finished");
}

#[test]
fn a_poll_asked_for_during_a_pairing_waits_for_it() {
    // B6 re-review m2 (the Pair gate): no poll starts while a pairing may change the device token.
    let rig = Rig::paired(MANUAL);
    rig.cloud
        .set(|s| s.device_delay = Duration::from_millis(1000));
    let device_new = rig.hits("/token/json/2/device/new");
    rig.handle.pair(CODE.to_owned());
    wait_until(Duration::from_secs(5), "the pairing in flight", || {
        rig.hits("/token/json/2/device/new") > device_new
    });
    let roots = rig.hits("/sync/v4/root");
    rig.handle.sync_now();
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(
        rig.hits("/sync/v4/root"),
        roots,
        "no poll while the pairing runs"
    );
    wait(&rig.events, Duration::from_secs(10), |e| {
        matches!(e, SyncEvent::Paired(_))
    });
    wait(&rig.events, Duration::from_secs(10), |e| {
        matches!(e, SyncEvent::MirrorDone(_))
    });
}

#[test]
fn re_pairing_the_account_whose_deletion_was_held_up_starts_from_an_empty_library() {
    // B6 re-review m2 (the deletion marker): unpair with delete while the GUI holds the catalogue, then pair the same
    // account again. Its old data goes before the account is opened again, and the new library stays.
    let rig = Rig::paired(MANUAL);
    let docs = library();
    let pdf = pdf_doc(&docs);
    rig.handle.fetch_payload(pdf.id, Vec::new());
    wait(&rig.events, Duration::from_secs(10), |e| {
        matches!(e, SyncEvent::PayloadReady(_))
    });
    let held = rig.handle.store().unwrap();
    rig.handle.unpair(true);
    wait(&rig.events, Duration::from_secs(5), |e| {
        matches!(e, SyncEvent::Unpaired)
    });
    // The same account's library changed on the server meanwhile.
    rig.cloud.install(&other_library(), Schema::V3);
    rig.handle.pair(CODE.to_owned());
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        rig.handle.store().is_none(),
        "the old data is still held elsewhere: it is not opened again"
    );
    drop(held);
    wait(&rig.events, Duration::from_secs(15), paired_with(ACCOUNT));
    wait(&rig.events, Duration::from_secs(10), |e| {
        matches!(e, SyncEvent::MirrorDone(_))
    });
    assert_eq!(ids_in(&rig.handle.store().unwrap()), ids(&other_library()));
    assert!(
        !rig.handle.blobs().unwrap().contains(&pdf_blob(pdf)),
        "the old documents' files are gone"
    );
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(
        ids_in(&rig.handle.store().unwrap()),
        ids(&other_library()),
        "no later deletion attempt touches the new library"
    );
    assert_eq!(wipe_markers(rig.dir.path()), 0);
}

#[test]
fn a_refused_unpair_does_not_hide_why_nothing_syncs() {
    // B6 re-review m3: notices do not hide each other; what stops syncing wins.
    let rig = Rig::paired(MANUAL);
    stop(&rig);
    let keyring = Arc::new(TestKeyring::new(rig.secrets.clone()));
    keyring.refuse_deletes(true);
    let mut cfg = config(
        rig_server(&rig.cloud),
        rig.dir.path(),
        keyring.clone(),
        MANUAL,
    );
    cfg.http.extra_ca_pem = Some(b"not a certificate".to_vec());
    let handle = start(rig.rt.handle(), cfg);
    let events = handle.events();
    wait_until(Duration::from_secs(5), "the cached library", || {
        handle.store().is_some()
    });
    let untrusted = Some(SyncNotice::TlsUntrusted {
        fingerprint_sha256: String::new(),
    });
    assert_eq!(handle.status().notice, untrusted);
    handle.unpair(false);
    wait(&events, Duration::from_secs(5), |e| {
        matches!(e, SyncEvent::UnpairFailed)
    });
    assert_eq!(
        handle.status().notice,
        untrusted,
        "the reason nothing syncs stays shown"
    );
}

#[test]
fn unpair_failed_goes_with_the_next_successful_poll() {
    // B6 re-review m3: `UnpairFailed` is cleared once it no longer applies.
    let rig = Rig::new(MANUAL);
    let (keyring, handle, events) = paired_with_keyring(&rig);
    keyring.refuse_deletes(true);
    handle.unpair(false);
    wait(&events, Duration::from_secs(5), |e| {
        matches!(e, SyncEvent::UnpairFailed)
    });
    assert_eq!(handle.status().notice, Some(SyncNotice::UnpairFailed));
    handle.sync_now();
    wait(&events, Duration::from_secs(10), |e| {
        matches!(e, SyncEvent::MirrorDone(_))
    });
    assert_eq!(handle.status().notice, None);
}

#[test]
fn a_deletion_whose_account_cannot_be_named_is_shown() {
    // B6 re-review m4: no account open or opening and no account file (here: removed, and the account could not be
    // adopted at this start): nothing can be deleted, and the user is told.
    let rig = Rig::paired(MANUAL);
    stop(&rig);
    for file in walk(rig.dir.path())
        .into_iter()
        .filter(|p| p.extension().is_some_and(|e| e == "account"))
    {
        std::fs::remove_file(file).unwrap();
    }
    rig.cloud.set(|s| s.user_status = 503);
    let handle = rig.restart(MANUAL);
    let events = handle.events();
    std::thread::sleep(Duration::from_millis(500));
    assert!(handle.store().is_none(), "no account could be opened");
    handle.unpair(true);
    wait(&events, Duration::from_secs(5), |e| {
        matches!(e, SyncEvent::Unpaired)
    });
    wait_until(Duration::from_secs(2), "CacheNotDeleted", || {
        handle.status().notice == Some(SyncNotice::CacheNotDeleted)
    });
}

// --- B6 fix round 4 ---

#[test]
fn an_unpair_during_a_pairing_waits_for_it_and_leaves_no_device_token() {
    // B6 re-review R3-I1: `Auth::pair` is not cancel safe once `device/new` has answered, so an unpair that comes while
    // a pairing runs waits for it to finish, then deletes; `Unpaired` means no device token is left.
    let rig = Rig::new(MANUAL);
    let (keyring, handle, events) = paired_with_keyring(&rig);
    let server = rig_server(&rig.cloud);
    rig.cloud
        .set(|s| s.device_delay = Duration::from_millis(800));
    keyring.hold_deletes();
    assert_eq!(keyring.writes_at_first_delete(), None, "no delete yet");
    let writes = keyring.writes();
    let device_new = rig.hits("/token/json/2/device/new");
    handle.pair(CODE.to_owned());
    wait_until(Duration::from_secs(5), "the pairing in flight", || {
        rig.hits("/token/json/2/device/new") > device_new
    });
    handle.unpair(false);
    // The pairing ends with its own event (`device/new` answers after 800 ms); the held delete is let through only
    // then. Both waited for, not assumed after 300 + 800 ms (G9).
    let mut seen = events_until(&events, Duration::from_secs(10), |e| {
        matches!(e, SyncEvent::Paired(_) | SyncEvent::PairFailed(_))
    });
    keyring.release_deletes();
    seen.extend(events_until(&events, Duration::from_secs(10), |e| {
        matches!(e, SyncEvent::Unpaired)
    }));
    assert!(
        !keyring_has_a_device_token(&rig.secrets, &rig.rt, &server),
        "no device token is left once Unpaired is reported ({seen:?})"
    );
    // Ordered by the keyring itself, not by when the test looked (G9): only a pairing writes to it (its device token)
    // and only an unpair deletes from it, so a delete that started during the pairing would be followed by the
    // pairing's write. The pairing must have written (G9 fix round 1): a failed one writes nothing, and the order
    // check below would then hold whatever the order.
    assert!(
        seen.iter().any(|e| matches!(e, SyncEvent::Paired(_))),
        "the pairing succeeded ({seen:?})"
    );
    assert_eq!(
        keyring.writes(),
        writes + 1,
        "the pairing stored its device token ({seen:?})"
    );
    assert_eq!(
        keyring.writes_at_first_delete(),
        Some(writes + 1),
        "the delete started after the pairing's write ({seen:?})"
    );
    assert!(!handle.status().paired);
}

#[test]
fn a_pairing_to_another_account_after_local_data_newer_syncs_again() {
    // B6 re-review R3-m2: `LocalDataNewer` belongs to the catalogue that did not open, not to the next account.
    let rig = Rig::paired(MANUAL);
    let paths = rig.handle.account_paths().unwrap();
    rig.handle.shutdown();
    wait_until(Duration::from_secs(5), "the catalogue closed", || {
        StoreHandle::open(&paths).is_ok()
    });
    let mut bytes = std::fs::read(&paths.catalogue).unwrap();
    bytes[60..64].copy_from_slice(&99u32.to_be_bytes());
    std::fs::write(&paths.catalogue, bytes).unwrap();
    let handle = rig.restart(MANUAL);
    let events = handle.events();
    wait_until(Duration::from_secs(5), "the notice", || {
        matches!(
            handle.status().notice,
            Some(SyncNotice::LocalDataNewer { .. })
        )
    });
    rig.cloud.set(|s| s.account = OTHER_ACCOUNT.to_owned());
    rig.cloud.install(&other_library(), Schema::V3);
    handle.pair(CODE.to_owned());
    wait(&events, Duration::from_secs(10), paired_with(OTHER_ACCOUNT));
    wait(&events, Duration::from_secs(10), |e| {
        matches!(e, SyncEvent::MirrorDone(_))
    });
    assert_eq!(handle.status().notice, None);
    assert_eq!(ids_in(&handle.store().unwrap()), ids(&other_library()));
}

#[test]
fn a_request_held_during_a_pairing_that_switches_accounts_ends_with_an_event() {
    // B6 re-review R3-m3: requests that are dropped are reported, not lost.
    let rig = Rig::paired(MANUAL);
    let docs = library();
    let pdf = pdf_doc(&docs);
    rig.cloud.set(|s| {
        s.account = OTHER_ACCOUNT.to_owned();
        s.device_delay = Duration::from_millis(800);
    });
    rig.cloud.install(&other_library(), Schema::V3);
    let device_new = rig.hits("/token/json/2/device/new");
    rig.handle.pair(CODE.to_owned());
    wait_until(Duration::from_secs(5), "the pairing in flight", || {
        rig.hits("/token/json/2/device/new") > device_new
    });
    rig.handle.fetch_payload(pdf.id, Vec::new());
    let seen = events_until(&rig.events, Duration::from_secs(10), |e| {
        matches!(e, SyncEvent::MirrorDone(_))
    });
    assert!(
        seen.contains(&SyncEvent::PayloadFailed(pdf.id)),
        "the request the switch dropped is reported ({seen:?})"
    );
}

// --- B6 fix round 5 ---

/// Files under `dir` with extension `ext` (`unpair`, `wipe`, `account`).
fn markers(dir: &Path, ext: &str) -> usize {
    walk(dir)
        .iter()
        .filter(|p| p.extension().is_some_and(|e| e == ext))
        .count()
}

/// Paired through a [`TestKeyring`]; `unpair(true)` with the delete held on an unlock prompt; Shutdown before it
/// answers. Returns the account's paths.
fn unpair_cut_short_by_shutdown(rig: &Rig) -> pl_store::paths::AccountPaths {
    let (keyring, handle, _events) = paired_with_keyring(rig);
    let paths = handle.account_paths().unwrap();
    keyring.hold_deletes();
    handle.unpair(true);
    wait_until(Duration::from_secs(5), "the keyring delete", || {
        keyring.deletes() >= 1
    });
    handle.shutdown();
    wait_until(Duration::from_secs(5), "closed", || {
        handle.store().is_none()
    });
    keyring.release_deletes();
    paths
}

/// What a finished unpair leaves: no device token, the account's data and every marker gone, `paired: false`.
fn assert_unpaired(rig: &Rig, handle: &SyncHandle, paths: &pl_store::paths::AccountPaths) {
    let server = rig_server(&rig.cloud);
    assert!(!keyring_has_a_device_token(&rig.secrets, &rig.rt, &server));
    assert!(!handle.status().paired);
    wait_until(Duration::from_secs(5), "the data deleted", || {
        deleted(paths)
    });
    wait_until(
        Duration::from_secs(5),
        "no marker or account file left",
        || {
            markers(rig.dir.path(), "unpair") == 0
                && markers(rig.dir.path(), "wipe") == 0
                && markers(rig.dir.path(), "account") == 0
        },
    );
}

#[test]
fn an_unpair_queued_behind_a_pairing_at_shutdown_is_finished_by_the_next_start() {
    // B6 re-review R4-I1: an unpair is durable once requested, also while it waits for a pairing.
    let rig = Rig::paired(MANUAL);
    let paths = rig.handle.account_paths().unwrap();
    rig.cloud
        .set(|s| s.device_delay = Duration::from_millis(1500));
    let device_new = rig.hits("/token/json/2/device/new");
    rig.handle.pair(CODE.to_owned());
    wait_until(Duration::from_secs(5), "the pairing in flight", || {
        rig.hits("/token/json/2/device/new") > device_new
    });
    rig.handle.unpair(true);
    // Recorded (its markers written, then `unpair_pending` published), waited for rather than assumed within 200 ms
    // (G9).
    wait_until(Duration::from_secs(5), "the unpair recorded", || {
        rig.handle.status().unpair_pending
    });
    stop(&rig);
    let handle = rig.restart(MANUAL);
    let events = handle.events();
    wait(&events, Duration::from_secs(10), |e| {
        matches!(e, SyncEvent::Unpaired)
    });
    assert_unpaired(&rig, &handle, &paths);
}

#[test]
fn an_unpair_whose_delete_waited_at_shutdown_is_finished_by_the_next_start() {
    // B6 re-review R4-I1: the same when Shutdown comes while the delete waits on an unlock prompt.
    let rig = Rig::new(MANUAL);
    let paths = unpair_cut_short_by_shutdown(&rig);
    let handle = rig.restart(MANUAL);
    let events = handle.events();
    wait(&events, Duration::from_secs(10), |e| {
        matches!(e, SyncEvent::Unpaired)
    });
    assert_unpaired(&rig, &handle, &paths);
}

#[test]
fn a_recorded_unpair_the_keyring_refuses_at_the_next_start_is_cancelled() {
    // B6 re-review R4-I1 and M6: a refusal is an answer. Still paired, UnpairFailed, the request's markers gone.
    let rig = Rig::new(MANUAL);
    let paths = unpair_cut_short_by_shutdown(&rig);
    let server = rig_server(&rig.cloud);
    let refusing = Arc::new(TestKeyring::new(rig.secrets.clone()));
    refusing.refuse_deletes(true);
    let handle = start(
        rig.rt.handle(),
        config(server.clone(), rig.dir.path(), refusing.clone(), MANUAL),
    );
    let events = handle.events();
    wait(&events, Duration::from_secs(10), |e| {
        matches!(e, SyncEvent::UnpairFailed)
    });
    let status = handle.status();
    assert!(status.paired);
    assert_eq!(status.notice, Some(SyncNotice::UnpairFailed));
    assert!(keyring_has_a_device_token(&rig.secrets, &rig.rt, &server));
    wait_until(Duration::from_secs(5), "the cached library", || {
        handle.store().is_some()
    });
    assert!(paths.catalogue.exists(), "nothing was deleted");
    assert_eq!(markers(rig.dir.path(), "unpair"), 0);
    assert_eq!(markers(rig.dir.path(), "wipe"), 0);
    assert_eq!(markers(rig.dir.path(), "account"), 1);
}

#[test]
fn a_recorded_unpair_blocks_mirroring_and_pairing_at_the_next_start_until_it_is_answered() {
    // B6 re-review R4-I1: the next start finishes the unpair before it mirrors anything.
    let rig = Rig::new(MANUAL);
    let paths = unpair_cut_short_by_shutdown(&rig);
    let (roots, device_new) = (
        rig.hits("/sync/v4/root"),
        rig.hits("/token/json/2/device/new"),
    );
    let held = Arc::new(TestKeyring::new(rig.secrets.clone()));
    held.hold_deletes();
    let handle = start(
        rig.rt.handle(),
        config(
            rig_server(&rig.cloud),
            rig.dir.path(),
            held.clone(),
            AT_STARTUP,
        ),
    );
    let events = handle.events();
    wait_until(
        Duration::from_secs(5),
        "the recorded unpair's delete",
        || held.deletes() >= 1,
    );
    handle.pair(CODE.to_owned());
    handle.sync_now();
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(
        (
            rig.hits("/sync/v4/root"),
            rig.hits("/token/json/2/device/new")
        ),
        (roots, device_new),
        "no poll and no pairing while the recorded unpair is pending"
    );
    held.release_deletes();
    let seen = events_until(&events, Duration::from_secs(10), |e| {
        matches!(e, SyncEvent::Unpaired)
    });
    assert!(
        !seen
            .iter()
            .any(|e| matches!(e, SyncEvent::MirrorDone(_) | SyncEvent::Paired(_))),
        "{seen:?}"
    );
    // The pairing asked for meanwhile starts after the unpair.
    wait(&events, Duration::from_secs(10), |e| {
        matches!(e, SyncEvent::Paired(_))
    });
    let _ = paths;
}

// --- B6 fix round 6 ---

fn servers_dir(rig: &Rig) -> std::path::PathBuf {
    Paths::for_tests(rig.dir.path()).data.join("servers")
}

fn set_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

#[test]
fn an_unpair_record_that_cannot_be_unlinked_never_deletes_a_later_pairings_token() {
    // B6 re-review R5-m1: the record of a finished unpair whose directory refuses the unlink is cancelled in place, so
    // the next start does not unpair the pairing made afterwards.
    let rig = Rig::new(MANUAL);
    let (keyring, handle, events) = paired_with_keyring(&rig);
    let server = rig_server(&rig.cloud);
    let servers = servers_dir(&rig);
    keyring.hold_deletes();
    handle.unpair(false);
    wait_until(Duration::from_secs(5), "the keyring delete", || {
        keyring.deletes() >= 1
    });
    set_mode(&servers, 0o500);
    if !permissions_apply(
        "engine::an_unpair_record_that_cannot_be_unlinked_never_deletes_a_later_pairings_token",
        || create_in(&servers),
        || {
            set_mode(&servers, 0o700);
            keyring.release_deletes();
        },
    ) {
        return;
    }
    keyring.release_deletes();
    wait(&events, Duration::from_secs(5), |e| {
        matches!(e, SyncEvent::Unpaired)
    });
    handle.pair(CODE.to_owned());
    wait(&events, Duration::from_secs(10), |e| {
        matches!(e, SyncEvent::Paired(_))
    });
    set_mode(&servers, 0o700);
    handle.shutdown();
    wait_until(Duration::from_secs(5), "closed", || {
        handle.store().is_none()
    });
    let restarted = rig.restart(MANUAL);
    let restarted_events = restarted.events();
    quiet(&restarted_events, Duration::from_millis(1500), |e| {
        matches!(e, SyncEvent::Unpaired)
    });
    assert!(
        keyring_has_a_device_token(&rig.secrets, &rig.rt, &server),
        "the later pairing's token stays"
    );
    assert!(restarted.status().paired);
}

#[test]
fn a_pairing_is_refused_while_an_unpair_record_cannot_be_cleared() {
    // B6 re-review R5-m1: a record that can be neither removed nor rewritten is shown, and no pairing starts that the
    // next start would undo.
    let rig = Rig::new(MANUAL);
    let (keyring, handle, events) = paired_with_keyring(&rig);
    let server = rig_server(&rig.cloud);
    let servers = servers_dir(&rig);
    keyring.hold_deletes();
    handle.unpair(false);
    wait_until(Duration::from_secs(5), "the keyring delete", || {
        keyring.deletes() >= 1
    });
    let record = servers.join(format!("{}.unpair", scope(&server)));
    set_mode(&record, 0o400);
    set_mode(&servers, 0o500);
    // Both have to be denied: the unlink and the rewrite in place.
    let either = || match (
        create_in(&servers),
        std::fs::OpenOptions::new().write(true).open(&record),
    ) {
        (Err(error), Err(_)) => Err(error),
        _ => Ok(()),
    };
    if !permissions_apply(
        "engine::a_pairing_is_refused_while_an_unpair_record_cannot_be_cleared",
        either,
        || {
            set_mode(&servers, 0o700);
            set_mode(&record, 0o600);
            keyring.release_deletes();
        },
    ) {
        return;
    }
    keyring.release_deletes();
    wait(&events, Duration::from_secs(5), |e| {
        matches!(e, SyncEvent::Unpaired)
    });
    wait_until(Duration::from_secs(2), "the stuck record shown", || {
        handle.status().notice == Some(SyncNotice::UnpairRecordStuck)
    });
    let device_new = rig.hits("/token/json/2/device/new");
    handle.pair(CODE.to_owned());
    assert_eq!(
        wait(&events, Duration::from_secs(5), |e| matches!(
            e,
            SyncEvent::Paired(_) | SyncEvent::PairFailed(_)
        )),
        SyncEvent::PairFailed(PairError::Other(0))
    );
    assert_eq!(
        rig.hits("/token/json/2/device/new"),
        device_new,
        "no pairing started"
    );
    assert_eq!(handle.status().notice, Some(SyncNotice::UnpairRecordStuck));
    set_mode(&servers, 0o700);
    set_mode(&record, 0o600);
    handle.pair(CODE.to_owned());
    wait(&events, Duration::from_secs(10), |e| {
        matches!(e, SyncEvent::Paired(_))
    });
    assert_eq!(handle.status().notice, None);
    assert_eq!(markers(rig.dir.path(), "unpair"), 0);
}

#[test]
fn rerunning_a_nearly_finished_unpair_raises_no_false_alarm() {
    // B6 re-review R5-m2: an unpair that had recorded its deletion and removed the account file, but not its own
    // record, is finished again at the next start; its deletion is not "unnamed".
    let rig = Rig::paired(MANUAL);
    let server = rig_server(&rig.cloud);
    let paths = rig.handle.account_paths().unwrap();
    stop(&rig);
    let servers = servers_dir(&rig);
    let key = AccountKey::derive(&server.origin(), ACCOUNT);
    std::fs::write(
        servers.join(format!("{}.unpair", scope(&server))),
        b"delete\n",
    )
    .unwrap();
    std::fs::write(servers.join(format!("{}.wipe", key.0)), b"").unwrap();
    for file in walk(rig.dir.path())
        .into_iter()
        .filter(|p| p.extension().is_some_and(|e| e == "account"))
    {
        std::fs::remove_file(file).unwrap();
    }
    let handle = rig.restart(MANUAL);
    let events = handle.events();
    wait(&events, Duration::from_secs(10), |e| {
        matches!(e, SyncEvent::Unpaired)
    });
    wait_until(Duration::from_secs(5), "the data deleted", || {
        deleted(&paths)
    });
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(handle.status().notice, None, "no false CacheNotDeleted");
    assert_eq!(markers(rig.dir.path(), "unpair"), 0);
    assert_eq!(markers(rig.dir.path(), "wipe"), 0);
}

#[test]
fn the_status_says_an_unpair_is_pending_until_the_keyring_answers() {
    // E1: the GUI can say that an unpair waits (an unlock prompt can hold it for minutes), at runtime and at the
    // next start of a recorded one.
    let rig = Rig::new(MANUAL);
    let (keyring, handle, events) = paired_with_keyring(&rig);
    assert!(!handle.status().unpair_pending);
    keyring.hold_deletes();
    handle.unpair(true);
    wait_until(Duration::from_secs(2), "unpair_pending", || {
        handle.status().unpair_pending
    });
    assert!(handle.status().paired, "still paired meanwhile");
    handle.shutdown();
    wait_until(Duration::from_secs(5), "closed", || {
        handle.store().is_none()
    });
    keyring.release_deletes();
    drop(events);
    let held = Arc::new(TestKeyring::new(rig.secrets.clone()));
    held.hold_deletes();
    let restarted = start(
        rig.rt.handle(),
        config(rig_server(&rig.cloud), rig.dir.path(), held.clone(), MANUAL),
    );
    let restarted_events = restarted.events();
    wait_until(
        Duration::from_secs(2),
        "unpair_pending at the next start",
        || restarted.status().unpair_pending,
    );
    held.release_deletes();
    wait(&restarted_events, Duration::from_secs(10), |e| {
        matches!(e, SyncEvent::Unpaired)
    });
    assert!(!restarted.status().unpair_pending);
}

// --- B6 fix round 7 ---

#[test]
fn an_unreadable_unpair_record_is_finished_as_an_unpair_that_keeps_the_data() {
    // B6 re-review R6-m1 (controller decision): a record that exists but cannot be read is a pending unpair, in the
    // safe direction. The token goes through the keyring job; the data stays (a requested wipe has its own marker).
    let rig = Rig::paired(MANUAL);
    let server = rig_server(&rig.cloud);
    let paths = rig.handle.account_paths().unwrap();
    stop(&rig);
    let record = servers_dir(&rig).join(format!("{}.unpair", scope(&server)));
    std::fs::write(&record, b"delete\n").unwrap();
    set_mode(&record, 0o000);
    if !permissions_apply(
        "engine::an_unreadable_unpair_record_is_finished_as_an_unpair_that_keeps_the_data",
        || std::fs::File::open(&record).map(drop),
        || set_mode(&record, 0o600),
    ) {
        return;
    }
    let handle = rig.restart(MANUAL);
    let events = handle.events();
    wait(&events, Duration::from_secs(10), |e| {
        matches!(e, SyncEvent::Unpaired)
    });
    assert!(!keyring_has_a_device_token(&rig.secrets, &rig.rt, &server));
    assert!(!handle.status().paired);
    assert!(
        paths.catalogue.exists() && paths.blobs.exists(),
        "the data is untouched"
    );
    wait_until(Duration::from_secs(5), "the record removed", || {
        markers(rig.dir.path(), "unpair") == 0
    });
    assert_eq!(handle.status().notice, None);
}

// --- B6 fix round 8 ---

#[test]
fn the_permission_probe_skips_only_when_the_denied_operation_succeeds() {
    // CI runs these tests as root: the skip path of `permissions_apply`, shown without root by a probe that
    // succeeds (the SKIPPED line this prints is expected).
    let mut undone = false;
    assert!(permissions_apply(
        "engine::the_permission_probe_skips_only_when_the_denied_operation_succeeds (denied)",
        || Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied)),
        || undone = true,
    ));
    assert!(!undone, "applies: nothing to put back");
    assert!(!permissions_apply(
        "engine::the_permission_probe_skips_only_when_the_denied_operation_succeeds (forced skip, expected)",
        || Ok(()),
        || undone = true,
    ));
    assert!(undone, "skipped: the modes are put back");
    // And on a real read-only directory: denied for this user, or (as root) skipped.
    let dir = tempfile::tempdir().unwrap();
    set_mode(dir.path(), 0o500);
    let applies = permissions_apply(
        "engine::the_permission_probe_skips_only_when_the_denied_operation_succeeds (read-only dir)",
        || create_in(dir.path()),
        || {},
    );
    set_mode(dir.path(), 0o700);
    assert_eq!(applies, create_in(dir.path()).is_ok() && !running_as_root());
}

/// The effective user is root (`/proc/self/status`'s `Uid:` line, its second field).
fn running_as_root() -> bool {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|status| {
            status
                .lines()
                .find(|line| line.starts_with("Uid:"))
                .and_then(|line| line.split_whitespace().nth(2).map(|euid| euid == "0"))
        })
        .unwrap_or(false)
}

// --- G182: an account switch is announced as a pairing is ---

/// The data directory of `account`'s library under `rig`.
fn data_dir_of(rig: &Rig, account: &str) -> std::path::PathBuf {
    Paths::for_tests(rig.dir.path())
        .account_dir(&AccountKey::derive(
            &rig_server(&rig.cloud).origin(),
            account,
        ))
        .data_dir
}

/// Leaves `rig`'s engine, in this run and with [`ACCOUNT`]'s library open and announced, holding a user token of
/// [`OTHER_ACCOUNT`]: the server names the other account from now on, and a download's 401 makes the engine refresh
/// its user token (the blob is refused again, so nothing is downloaded). The next account check (a poll's) switches.
fn token_names_the_other_account(rig: &Rig) {
    let docs = library();
    let pdf = pdf_doc(&docs);
    rig.cloud.install(&other_library(), Schema::V3);
    rig.cloud.set(|s| {
        s.account = OTHER_ACCOUNT.to_owned();
        s.refused = HashSet::from([pdf_blob(pdf)]);
    });
    // A user token issued under a second ago answers the 401 again instead of a refresh (`Auth::on_unauthorized`).
    std::thread::sleep(Duration::from_millis(1100));
    let user_new = rig.hits("/token/json/2/user/new");
    rig.handle.fetch_payload(pdf.id, Vec::new());
    let seen = events_until(&rig.events, Duration::from_secs(10), |e| {
        *e == SyncEvent::PayloadFailed(pdf.id)
    });
    assert!(
        rig.hits("/token/json/2/user/new") > user_new,
        "the 401 refreshed the user token ({seen:?})"
    );
    assert!(
        !seen.iter().any(|e| matches!(e, SyncEvent::Paired(_))),
        "no switch yet ({seen:?})"
    );
    rig.cloud.set(|s| s.refused.clear());
}

#[test]
fn an_account_switch_within_a_run_is_announced_once_with_the_new_account() {
    // G182: a consumer that follows the account on `Paired` (SyncStatus.accountName, the sync hub's forced store
    // refresh) sees a switch as it sees a pairing: one `Paired` with the new account's info, once the new library is
    // the open one and before that library's first mirror. The pairing already reported `Paired(ACCOUNT)` in this run.
    let rig = Rig::paired(MANUAL);
    token_names_the_other_account(&rig);
    rig.handle.sync_now();
    let before = events_until(&rig.events, Duration::from_secs(10), |e| {
        matches!(e, SyncEvent::Paired(_))
    });
    assert_eq!(
        rig.handle.account_paths().map(|paths| paths.data_dir),
        Some(data_dir_of(&rig, OTHER_ACCOUNT)),
        "the new account's library is open when Paired reports it"
    );
    assert!(
        matches!(before.last(), Some(SyncEvent::Paired(info)) if info.account_id == OTHER_ACCOUNT && info.sync15),
        "{before:?}"
    );
    assert!(
        !before.iter().any(|e| matches!(e, SyncEvent::MirrorDone(_))),
        "nothing is mirrored before the switch is announced ({before:?})"
    );
    let after = events_until(&rig.events, Duration::from_secs(10), |e| {
        matches!(e, SyncEvent::MirrorDone(_))
    });
    assert!(
        !after.iter().any(|e| matches!(e, SyncEvent::Paired(_))),
        "announced once ({after:?})"
    );
    assert!(
        matches!(
            after.last(),
            Some(SyncEvent::MirrorDone(MirrorOutcome::Updated { .. }))
        ),
        "{after:?}"
    );
    assert_eq!(ids_in(&rig.handle.store().unwrap()), ids(&other_library()));
    quiet(&rig.events, Duration::from_millis(800), |e| {
        matches!(e, SyncEvent::Paired(_))
    });
}

#[test]
fn an_account_switch_whose_library_cannot_be_opened_is_still_announced_once() {
    // G182, as B6 review M7 for a pairing: the device token names the other account, so the switch happened and the
    // previous account's library is closed; the library that did not open is a notice. Without `Paired` a consumer
    // that follows the account on it would keep the previous account's name and store.
    let rig = Rig::paired(MANUAL);
    let data_dir = data_dir_of(&rig, OTHER_ACCOUNT);
    std::fs::create_dir_all(data_dir.parent().unwrap()).unwrap();
    std::fs::write(&data_dir, b"a file where the account's directory goes").unwrap();
    token_names_the_other_account(&rig);
    rig.handle.sync_now();
    let seen = events_until(
        &rig.events,
        Duration::from_secs(10),
        paired_with(OTHER_ACCOUNT),
    );
    assert_eq!(
        seen.iter()
            .filter(|e| matches!(e, SyncEvent::Paired(_)))
            .count(),
        1,
        "{seen:?}"
    );
    assert!(
        rig.handle.store().is_none(),
        "the previous account's library is closed"
    );
    assert!(rig.handle.status().paired);
    // Once: nothing of this switch reports it again. (That a retry of the same library does not announce it again is
    // the engine's unit test `a_switch_is_announced_when_its_library_does_not_open_and_each_later_account_once`.)
    quiet(&rig.events, Duration::from_millis(800), |e| {
        matches!(e, SyncEvent::Paired(_))
    });
}

#[test]
fn an_account_switch_to_a_sync_1_0_account_is_announced_then_refused_once_each() {
    // G182 round 2: the status names the account whose library is shown, refused or not. A download's account check
    // finds this switch (it reads the cached account; a poll asks for the token first, which sync 1.0 never gets).
    let rig = Rig::paired(MANUAL);
    rig.cloud
        .set(|s| s.scopes = "intgr docedit sync:default".to_owned());
    token_names_the_other_account(&rig);
    // The refreshed token is a sync 1.0 account's: the download that refreshed it is refused first.
    wait(&rig.events, Duration::from_secs(10), |e| {
        *e == SyncEvent::Sync10Refused
    });
    let docs = library();
    let pdf = pdf_doc(&docs);
    rig.handle.fetch_payload(pdf.id, Vec::new());
    let before = events_until(&rig.events, Duration::from_secs(10), |e| {
        matches!(e, SyncEvent::Paired(_))
    });
    assert_eq!(
        rig.handle.account_paths().map(|paths| paths.data_dir),
        Some(data_dir_of(&rig, OTHER_ACCOUNT)),
        "the new account's library is shown when Paired reports it"
    );
    assert_eq!(rig.handle.status().notice, Some(SyncNotice::Sync10));
    assert!(
        matches!(before.last(), Some(SyncEvent::Paired(info)) if info.account_id == OTHER_ACCOUNT && !info.sync15),
        "{before:?}"
    );
    assert!(
        before.contains(&SyncEvent::PayloadFailed(pdf.id))
            && !before.contains(&SyncEvent::Sync10Refused),
        "the request the switch ended is reported; nothing is refused before the announcement ({before:?})"
    );
    let after = events_until(&rig.events, Duration::from_secs(10), |e| {
        *e == SyncEvent::Sync10Refused
    });
    assert!(
        !after.iter().any(|e| matches!(e, SyncEvent::Paired(_))),
        "announced once ({after:?})"
    );
    quiet(&rig.events, Duration::from_millis(800), |e| {
        matches!(e, SyncEvent::Paired(_) | SyncEvent::Sync10Refused)
    });
}

#[test]
fn a_pairing_cancels_a_running_adoption_so_the_pairing_answers_for_itself() {
    // G182 round 3: a device token without an account file is adopted at start; a pairing while that adoption waits
    // for its user token stops it (as it stops polls, verifies and downloads), so nothing of the old token's account is
    // reported during the pairing, where PairingController would take it for the pairing's answer. Here that report
    // would be `Paired(plengine)`; the pairing's own answer is `PairFailed(Sync10)` for the new, sync 1.0 account.
    let rig = Rig::paired(MANUAL);
    let server = rig_server(&rig.cloud);
    stop(&rig);
    std::fs::remove_file(
        Paths::for_tests(rig.dir.path())
            .data
            .join("servers")
            .join(format!("{}.account", scope(&server))),
    )
    .unwrap();
    // A long delay, so the pairing is asked for while the adoption's token request waits, however loaded the machine;
    // and an HTTP timeout longer than it, so that request waits instead of failing after the rig's 3 s.
    rig.cloud.set(|s| s.user_delay = Duration::from_secs(10));
    let user_new = rig.hits("/token/json/2/user/new");
    let mut cfg = config(
        rig_server(&rig.cloud),
        rig.dir.path(),
        rig.secrets.clone(),
        MANUAL,
    );
    cfg.http.timeout = Duration::from_secs(30);
    let handle = start(rig.rt.handle(), cfg);
    let events = handle.events();
    wait_until(
        Duration::from_secs(5),
        "the adoption's user token request",
        || rig.hits("/token/json/2/user/new") > user_new,
    );
    // The mock made the adoption's answer (plengine, sync 1.5, its delay) when the request arrived; the pairing's token
    // is the new account's, answered 2 s after its request. Without the pairing stopping the adoption, the pairing
    // waits for the adoption's token request (it holds the token lock), and the adoption opens its library and reports
    // well within those 2 s; an answer at once would beat that open and hide the fault.
    rig.cloud.set(|s| {
        s.user_delay = Duration::from_secs(2);
        s.account = OTHER_ACCOUNT.to_owned();
        s.scopes = "intgr docedit sync:default".to_owned();
    });
    handle.pair(CODE.to_owned());
    let outcome = |e: &SyncEvent| {
        matches!(
            e,
            SyncEvent::Paired(_) | SyncEvent::PairFailed(_) | SyncEvent::Sync10Refused
        )
    };
    // Longer than both delays: without the pairing stopping the adoption, the adoption's report would come first.
    let seen = events_until(&events, Duration::from_secs(20), outcome);
    assert_eq!(
        seen.last(),
        Some(&SyncEvent::PairFailed(PairError::Sync10)),
        "the pairing's own answer comes first ({seen:?})"
    );
    quiet(&events, Duration::from_millis(1500), outcome);
    assert_eq!(
        handle.account_paths().map(|paths| paths.data_dir),
        Some(data_dir_of(&rig, OTHER_ACCOUNT))
    );
    handle.shutdown();
    wait_until(Duration::from_secs(5), "closed", || {
        handle.store().is_none()
    });
}
