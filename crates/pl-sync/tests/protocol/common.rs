// SPDX-License-Identifier: AGPL-3.0-or-later
//! Helpers shared by the protocol cases. Every client here ignores the proxy environment
//! (`Http::new_without_proxy`, `SyncEngine::start_without_proxy`), so a developer's proxy
//! variables can never route a test to anything but the server it names.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossbeam_channel::Receiver;
use pl_format::fixtures::{self, FixtureDoc, LibraryShape, PayloadKind};
use pl_secrets::memory::MemoryStore;
use pl_secrets::secret::{SecretKey, SecretKind};
use pl_secrets::store::SecretStore;
use pl_store::blobs::BlobCache;
use pl_store::catalogue::StoreHandle;
use pl_store::paths::{AccountKey, Paths};
use pl_sync::auth::{AccountInfo, Auth};
use pl_sync::engine::{EngineConfig, SyncEngine, SyncEvent, SyncHandle};
use pl_sync::error::SyncError;
use pl_sync::http::{Http, HttpConfig};
use pl_sync::mirror::Mirror;
use pl_sync::notify::PollSchedule;
use pl_sync::server::ServerKind;
use pl_sync::transport::HttpTransport;
use pl_testkit::cloud::{FakeCloud, TestkitError};
use sha2::Digest;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use url::Url;
use uuid::Uuid;

/// Paperline's device id in these tests (C0 `DEVICE_ID_TEST`).
pub const DEVICE: Uuid = uuid::uuid!("22222222-0000-4000-8000-000000000001");
/// The seeding client's device id (a "tablet").
pub const SEED_DEVICE: Uuid = uuid::uuid!("33333333-0000-4000-8000-000000000001");
/// The only POST paths Paperline may send (index "Read-only server").
pub const TOKEN_PATHS: [&str; 2] = ["/token/json/2/device/new", "/token/json/2/user/new"];
/// A minimal synthetic PDF for rmfakecloud's server-side upload.
pub const MINIMAL_PDF: &[u8] = b"%PDF-1.4\n1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj\n2 0 obj<</Type/Pages/Kids[3 0 R]/Count 1>>endobj\n3 0 obj<</Type/Page/Parent 2 0 R/MediaBox[0 0 595 842]>>endobj\ntrailer<</Root 1 0 R>>\n%%EOF\n";

fn http_config() -> HttpConfig {
    HttpConfig {
        user_agent: "Paperline/0.0.0 (Linux)".to_owned(),
        extra_ca_pem: None,
        timeout: Duration::from_secs(10),
    }
}

pub fn http() -> Arc<Http> {
    Arc::new(
        Http::new_without_proxy(&http_config())
            .unwrap_or_else(|e| panic!("HTTP client: {}", kind(&e))),
    )
}

pub fn placeholder(kind: PayloadKind, seed: u64, pages: u32) -> Vec<u8> {
    format!("%PDF-1.7\n% synthetic placeholder {kind:?} {seed} {pages}\n").into_bytes()
}

/// 2 notebooks, 1 PDF, 1 EPUB, 1 folder.
pub fn small_library(seed: u64) -> Vec<FixtureDoc> {
    fixtures::library(
        seed,
        &LibraryShape {
            notebooks: 2,
            pdfs: 1,
            epubs: 1,
            folders: 1,
        },
        &placeholder,
    )
}

/// Keyring scope of a server (equals `engine::account::server_scope`).
pub fn scope_of(server: &ServerKind) -> String {
    hex::encode(sha2::Sha256::digest(server.origin().as_bytes()))
        .get(..32)
        .unwrap()
        .to_owned()
}

/// The variant of a sync error, with its status where it has one: never a payload that could carry server text
/// (the dev case's rule: failures print kinds, counts and statuses only).
pub fn kind(error: &SyncError) -> String {
    match error {
        SyncError::Network => "Network".to_owned(),
        SyncError::Tls { .. } => "Tls".to_owned(),
        SyncError::Status(status) => format!("Status({status})"),
        SyncError::TooManyRequests { .. } => "TooManyRequests".to_owned(),
        SyncError::Unauthorized => "Unauthorized".to_owned(),
        SyncError::HashMismatch => "HashMismatch".to_owned(),
        SyncError::CrcMismatch => "CrcMismatch".to_owned(),
        SyncError::TooLarge => "TooLarge".to_owned(),
        SyncError::WriteBlocked => "WriteBlocked".to_owned(),
        SyncError::Format(_) => "Format".to_owned(),
        SyncError::Store(_) => "Store".to_owned(),
        SyncError::Secret(_) => "Secret".to_owned(),
        SyncError::NotPaired => "NotPaired".to_owned(),
        SyncError::Sync10 => "Sync10".to_owned(),
    }
}

/// [`kind`] for the harness's errors (their texts are static, but `Engine` and `Io` can carry local text).
pub fn testkit_kind(error: &TestkitError) -> String {
    match error {
        TestkitError::NoEngine => "NoEngine".to_owned(),
        TestkitError::Engine(_) => "Engine".to_owned(),
        TestkitError::Timeout(what) => format!("Timeout({what})"),
        TestkitError::Http(status) => format!("Http({status})"),
        TestkitError::Network => "Network".to_owned(),
        TestkitError::Refused(why) => format!("Refused({why})"),
        TestkitError::Io(error) => format!("Io({:?})", error.kind()),
        TestkitError::Format(what) => format!("Format({what})"),
    }
}

/// Paperline's read path, built from public pieces, paired to `base` with `code`.
pub struct Reader {
    pub http: Arc<Http>,
    pub server: ServerKind,
    pub secrets: Arc<MemoryStore>,
    pub auth: Arc<Auth>,
    pub transport: Arc<HttpTransport>,
    pub store: StoreHandle,
    pub blobs: Arc<BlobCache>,
    pub mirror: Mirror,
    pub info: AccountInfo,
    _dir: tempfile::TempDir,
}

/// Pairs; `check` runs on the account id before anything under `/sync` is requested.
pub async fn reader(base: &Url, code: &str, device: Uuid, check: impl FnOnce(&str)) -> Reader {
    let http = http();
    let server = ServerKind::rmfakecloud(base.as_str())
        .unwrap_or_else(|e| panic!("server URL: {}", kind(&e)));
    let secrets = Arc::new(MemoryStore::new());
    let auth = Arc::new(Auth::new(
        http.clone(),
        server.clone(),
        secrets.clone(),
        scope_of(&server),
        device,
    ));
    let info = auth
        .pair(code)
        .await
        .unwrap_or_else(|e| panic!("pairing failed: {}", kind(&e)));
    check(&info.account_id);
    let transport = Arc::new(HttpTransport::new(
        http.clone(),
        server.clone(),
        auth.clone(),
    ));
    let dir = tempfile::tempdir().unwrap();
    let account = Paths::for_tests(dir.path())
        .account_dir(&AccountKey::derive(&server.origin(), &info.account_id));
    let store = StoreHandle::open(&account).unwrap();
    let blobs = Arc::new(BlobCache::open(&account.blobs).unwrap());
    let mirror = Mirror::new(
        transport.clone(),
        store.clone(),
        blobs.clone(),
        dir.path().join("quarantine"),
    );
    Reader {
        http,
        server,
        secrets,
        auth,
        transport,
        store,
        blobs,
        mirror,
        info,
        _dir: dir,
    }
}

impl Reader {
    /// Every payload of every catalogued document, then "Verify library".
    pub async fn fetch_everything(&self) {
        for doc in self.store.snapshot().docs.iter().map(|row| row.id) {
            self.mirror
                .fetch_payload(doc, &[])
                .await
                .unwrap_or_else(|e| panic!("payload fetch failed: {}", kind(&e)));
        }
        let report = self
            .mirror
            .verify_library()
            .await
            .unwrap_or_else(|e| panic!("verify_library failed: {}", kind(&e)));
        assert!(
            report.missing.is_empty() && report.corrupt.is_empty(),
            "verify_library: {} missing, {} corrupt",
            report.missing.len(),
            report.corrupt.len()
        );
    }

    pub async fn has_device_token(&self) -> bool {
        self.secrets
            .get(&SecretKey {
                kind: SecretKind::DeviceToken,
                scope: scope_of(&self.server),
            })
            .await
            .unwrap()
            .is_some()
    }
}

/// The M1 rule on a transport log: nothing but GET under /sync or /health, the websocket upgrade,
/// and POSTs to the two token paths, all under the server's base path (an rmfakecloud base URL can
/// carry a path prefix, as the dev server's may). Messages print counts only.
pub fn assert_read_only(http: &Http, server: &ServerKind, expected_posts: u64) {
    let prefix = match server {
        ServerKind::RmFakeCloud { base, .. } => base.path().trim_end_matches('/').to_owned(),
        ServerKind::Official { .. } => String::new(),
    };
    let sync = format!("{prefix}/sync/");
    let health = format!("{prefix}/health");
    let counts = http.log().counts();
    assert_eq!(counts.other, 0, "a request of another kind was sent");
    assert_eq!(counts.post_token, expected_posts, "token POSTs");
    // The log keeps the last 4,096 requests: the path rule below is only a proof if it saw every one.
    let entries = http.log().entries();
    let total = counts.get + counts.post_token + counts.ws_upgrade + counts.other;
    assert_eq!(
        entries.len() as u64,
        total,
        "the log kept fewer requests than were sent, so the path check would be partial"
    );
    for entry in entries {
        match entry.method {
            "GET" => assert!(
                entry.path.starts_with(&sync) || entry.path == health,
                "a GET outside /sync and /health"
            ),
            "POST" => assert!(
                TOKEN_PATHS
                    .iter()
                    .any(|p| entry.path == format!("{prefix}{p}")),
                "a POST outside the token paths"
            ),
            "WS" => assert!(
                entry.path == format!("{prefix}/notifications/ws/json/1"),
                "a websocket outside the notifications path"
            ),
            _ => panic!("a request of another kind was logged"),
        }
    }
}

pub fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
}

pub fn engine_config(base: &str, dir: &Path, secrets: Arc<MemoryStore>) -> EngineConfig {
    EngineConfig {
        server: ServerKind::rmfakecloud(base).unwrap(),
        http: http_config(),
        paths: Paths::for_tests(dir),
        secrets,
        device_id: DEVICE,
        schedule: PollSchedule {
            interval: None,
            at_startup: false,
        },
        cpu: Some(Arc::new(
            rayon::ThreadPoolBuilder::new()
                .num_threads(2)
                .build()
                .unwrap(),
        )),
    }
}

/// The engine as the tests run it: the product engine with a client that ignores the proxy environment.
pub fn start_engine(rt: &tokio::runtime::Runtime, cfg: EngineConfig) -> SyncHandle {
    SyncEngine::start_without_proxy(rt.handle(), cfg)
}

pub fn wait(
    events: &Receiver<SyncEvent>,
    limit: Duration,
    want: impl Fn(&SyncEvent) -> bool,
) -> SyncEvent {
    let deadline = Instant::now() + limit;
    let mut seen = Vec::new();
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        match events.recv_timeout(left) {
            Ok(event) if want(&event) => return event,
            Ok(event) => seen.push(format!("{event:?}").chars().take(60).collect::<String>()),
            Err(_) => break,
        }
    }
    panic!("no matching event within {limit:?}; saw {seen:?}");
}

pub fn quiet(events: &Receiver<SyncEvent>, limit: Duration, unwanted: impl Fn(&SyncEvent) -> bool) {
    let deadline = Instant::now() + limit;
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        if let Ok(event) = events.recv_timeout(left) {
            assert!(!unwanted(&event), "an unexpected event arrived");
        }
    }
}

// --- Server-side checks (B7 fix round 1): what the server stored and what it was asked, so the read-only proofs do
// not rest on the client grading itself.

/// A [`FakeCloud`] over a data directory the test owns. The container runs as the caller and bind-mounts this
/// directory, so the test can read the server's own storage ([`storage_snapshot`]). Field order matters: the
/// container is removed before the directory goes.
pub struct OwnedCloud {
    pub cloud: FakeCloud,
    pub data: tempfile::TempDir,
}

/// Starts a [`FakeCloud`] with a fresh data directory of the test's own and a random secret.
pub async fn owned_cloud() -> OwnedCloud {
    let data = tempfile::Builder::new()
        .prefix("pl-fakecloud-")
        .tempdir()
        .unwrap();
    let secret = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    let cloud = FakeCloud::start_with_secret(&secret, data.path())
        .await
        .unwrap();
    OwnedCloud { cloud, data }
}

/// The server's own storage for `user`: every entry under `<data>/users/<name>/`, by path relative to it, as
/// `file <size> <sha256>`, `dir` or `other`. Any read error fails the test, so a snapshot is never silently empty,
/// and the user's root history must be in it, so a wrong directory cannot compare empty with empty.
pub fn storage_snapshot(data: &Path, user: &str) -> BTreeMap<String, String> {
    let top = data.join("users").join(user);
    let mut out = BTreeMap::new();
    let mut dirs = vec![top.clone()];
    while let Some(dir) = dirs.pop() {
        let entries = std::fs::read_dir(&dir)
            .unwrap_or_else(|e| panic!("the server's storage is unreadable: {:?}", e.kind()));
        for entry in entries {
            let path = entry
                .unwrap_or_else(|e| panic!("the server's storage is unreadable: {:?}", e.kind()))
                .path();
            let relative = path
                .strip_prefix(&top)
                .unwrap()
                .to_string_lossy()
                .into_owned();
            let meta = std::fs::symlink_metadata(&path)
                .unwrap_or_else(|e| panic!("cannot stat a stored file: {:?}", e.kind()));
            let value = if meta.is_dir() {
                dirs.push(path.clone());
                "dir".to_owned()
            } else if meta.is_file() {
                let bytes = std::fs::read(&path)
                    .unwrap_or_else(|e| panic!("cannot read a stored file: {:?}", e.kind()));
                format!(
                    "file {} {}",
                    bytes.len(),
                    hex::encode(sha2::Sha256::digest(&bytes))
                )
            } else {
                "other".to_owned()
            };
            out.insert(relative, value);
        }
    }
    assert!(
        out.contains_key("sync/.root.history"),
        "the storage snapshot holds no root history: wrong directory?"
    );
    out
}

/// Fails, naming at most ten paths, unless the two snapshots are identical.
pub fn assert_same_storage(before: &BTreeMap<String, String>, after: &BTreeMap<String, String>) {
    let changed: Vec<&String> = before
        .keys()
        .chain(after.keys())
        .filter(|path| before.get(*path) != after.get(*path))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    assert!(
        changed.is_empty(),
        "the server's storage changed: {} paths, first {:?}",
        changed.len(),
        changed.iter().take(10).collect::<Vec<_>>()
    );
}

/// Sends `GET /health?plmark=<random>` to `cloud` (a raw HTTP/1.1 request: this crate may not name reqwest, and it
/// must not pass through Paperline's client) and waits up to 10 s until the server's log shows it. Returns the
/// marker's path, which [`requests_between`] looks for. It first waits 200 ms: gin writes a request's log line
/// after its handler, so a reply the client already holds can still be logging, and the marker must come after it.
pub async fn log_mark(cloud: &FakeCloud) -> String {
    tokio::time::sleep(Duration::from_millis(200)).await;
    let path = format!("/health?plmark={}", Uuid::new_v4().simple());
    let host = cloud.base.host_str().unwrap();
    let port = cloud.base.port().unwrap();
    let mut stream = tokio::net::TcpStream::connect((host, port)).await.unwrap();
    stream
        .write_all(
            format!("GET {path} HTTP/1.1\r\nHost: {host}:{port}\r\nConnection: close\r\n\r\n")
                .as_bytes(),
        )
        .await
        .unwrap();
    let mut reply = Vec::new();
    (&mut stream)
        .take(64 << 10)
        .read_to_end(&mut reply)
        .await
        .unwrap();
    assert!(
        reply.starts_with(b"HTTP/1.1 200"),
        "the marker request was not answered 200"
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if cloud.server_log().await.unwrap().contains(&path) {
            return path;
        }
        assert!(
            Instant::now() < deadline,
            "the server log did not show the marker request within 10 s"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// `(method, path)` of one request line in rmfakecloud's log (index CA34: a logrus entry
/// `msg="[GIN] … | <status> | … | <METHOD> \"<path>\""`, the path with its query); `None` for any other line.
pub fn gin_request(line: &str) -> Option<(String, String)> {
    if !line.contains("[GIN]") {
        return None;
    }
    let tail = line.rsplit('|').next()?.replace("\\\"", "\"");
    let method = tail.split_whitespace().next()?.to_owned();
    let start = tail.find('"')? + 1;
    let len = tail.get(start..)?.find('"')?;
    Some((method, tail.get(start..start + len)?.to_owned()))
}

/// Every request the server logged strictly between the two marker requests, in order. Fails unless each marker
/// was logged exactly once, in that order, and every `[GIN]` line parses.
pub fn requests_between(log: &str, start: &str, end: &str) -> Vec<(String, String)> {
    let requests: Vec<(String, String)> = log
        .lines()
        .filter(|line| line.contains("[GIN]"))
        .map(|line| gin_request(line).unwrap_or_else(|| panic!("a [GIN] log line did not parse")))
        .collect();
    let find = |marker: &str| {
        let at: Vec<usize> = requests
            .iter()
            .enumerate()
            .filter(|(_, (_, path))| path == marker)
            .map(|(i, _)| i)
            .collect();
        assert_eq!(
            at.len(),
            1,
            "a marker request was logged {} times",
            at.len()
        );
        at[0]
    };
    let (from, to) = (find(start), find(end));
    assert!(
        from < to,
        "the end marker was logged before the start marker"
    );
    requests[from + 1..to].to_vec()
}

/// What the server saw between the marks, by kind.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct ServerSeen {
    /// GETs under `/sync/`.
    pub sync_gets: u64,
    /// POSTs to the two token paths.
    pub token_posts: u64,
}

/// The read-only rule on the server's side: between the marks it saw only GETs under `/sync/`, `GET /health`, the
/// notification upgrade (logged when the socket closes) and POSTs to the two token paths, plus exactly one sign-in
/// and one code from the harness (`FakeCloud::mint_code`); nothing else. It must have seen at least one read, so an
/// empty window proves nothing.
pub fn assert_server_saw_only_reads(
    requests: &[(String, String)],
    expected_posts: u64,
) -> ServerSeen {
    let mut seen = ServerSeen::default();
    let (mut logins, mut codes) = (0, 0);
    for (method, path) in requests {
        match (method.as_str(), path.as_str()) {
            ("GET", p) if p.starts_with("/sync/") => seen.sync_gets += 1,
            ("GET", "/health" | "/notifications/ws/json/1") => {}
            ("POST", p) if TOKEN_PATHS.contains(&p) => seen.token_posts += 1,
            ("POST", "/ui/api/login") => logins += 1,
            ("GET", "/ui/api/newcode") => codes += 1,
            _ => panic!("the server was sent {method} {path} during a read-only run"),
        }
    }
    assert_eq!(
        (seen.token_posts, logins, codes),
        (expected_posts, 1, 1),
        "(token POSTs, harness sign-ins, harness codes) the server saw"
    );
    assert!(
        seen.sync_gets > 0,
        "the server logged no read between the marks: the check saw nothing"
    );
    seen
}

/// Self-tests of the helpers above (they run in every `cargo nextest run`; no container).
mod selftest {
    use super::*;

    /// Logged writes, written out whole: the read-only gate keeps a bare write verb out of this crate, and here it
    /// is only text in a server log line.
    const LOGGED_ROOT_WRITE: &str = r#"time="2026-12-05T18:04:05Z" level=info msg="[GIN] 2026/12/05 - 18:04:05 | 200 |    1.234ms |      192.0.2.1 | PUT      \"/sync/v3/root\"""#;
    const LOGGED_BLOB_WRITE: &str = r#"time="2026-12-05T18:04:05Z" level=info msg="[GIN] 2026/12/05 - 18:04:05 | 200 |    1.234ms |      192.0.2.1 | PUT      \"/sync/v3/files/ab\"""#;

    fn line(method: &str, path: &str) -> String {
        format!(
            r#"time="2026-12-05T18:04:05Z" level=info msg="[GIN] 2026/12/05 - 18:04:05 | 200 |    1.234ms |      192.0.2.1 | {method:<7}  \"{path}\"""#
        )
    }

    fn lines(requests: &[(&str, &str)]) -> Vec<String> {
        requests
            .iter()
            .map(|(method, path)| line(method, path))
            .collect()
    }

    /// A log with a write before the start marker and one after the end marker, `inside` between them.
    fn window(inside: &[String]) -> String {
        let mut log = vec![
            "Log level: info".to_owned(),
            LOGGED_ROOT_WRITE.to_owned(),
            line("GET", "/health?plmark=a"),
        ];
        log.extend_from_slice(inside);
        log.push(r#"time="2026-12-05T18:04:05Z" level=info msg="[auth-middleware] UserId: x deviceId: y""#.to_owned());
        log.push(line("GET", "/health?plmark=b"));
        log.push(LOGGED_BLOB_WRITE.to_owned());
        log.join("\n")
    }

    const READS: [(&str, &str); 6] = [
        ("POST", "/ui/api/login"),
        ("GET", "/ui/api/newcode"),
        ("POST", TOKEN_PATHS[0]),
        ("POST", TOKEN_PATHS[1]),
        ("GET", "/sync/v4/root"),
        ("GET", "/sync/v3/files/ab"),
    ];

    #[test]
    fn the_server_log_window_holds_only_the_requests_between_the_marks() {
        assert_eq!(
            gin_request(&line("GET", "/sync/v4/root")),
            Some(("GET".to_owned(), "/sync/v4/root".to_owned()))
        );
        assert_eq!(
            gin_request(LOGGED_ROOT_WRITE)
                .map(|(_, path)| path)
                .as_deref(),
            Some("/sync/v3/root")
        );
        assert_eq!(
            gin_request("time=x level=info msg=\"Version: 0.0.32\""),
            None
        );
        let requests = requests_between(
            &window(&lines(&READS)),
            "/health?plmark=a",
            "/health?plmark=b",
        );
        assert_eq!(
            requests.len(),
            READS.len(),
            "the write before the start marker and the one after the end marker are outside"
        );
        assert_eq!(
            assert_server_saw_only_reads(&requests, 2),
            ServerSeen {
                sync_gets: 2,
                token_posts: 2
            }
        );
    }

    #[test]
    fn the_server_side_rule_refuses_a_write_a_stray_get_and_an_empty_window() {
        let refused = |inside: &[String]| {
            let requests =
                requests_between(&window(inside), "/health?plmark=a", "/health?plmark=b");
            std::panic::catch_unwind(|| assert_server_saw_only_reads(&requests, 2)).is_err()
        };
        assert!(
            !refused(&lines(&READS)),
            "control: the read-only window passes"
        );
        for stray in [
            LOGGED_BLOB_WRITE.to_owned(),
            line("GET", "/ui/api/newcode"),
            line("GET", "/doc/v2/files"),
            line("POST", "/sync/v3/root"),
        ] {
            let mut inside = lines(&READS);
            inside.push(stray);
            assert!(
                refused(&inside),
                "a request outside the read-only rule must be refused"
            );
        }
        assert!(
            refused(&lines(&READS[..4])),
            "a window with no read proves nothing"
        );
        let unmarked = window(&lines(&READS)).replace("plmark=b", "plmark=c");
        assert!(
            std::panic::catch_unwind(|| requests_between(
                &unmarked,
                "/health?plmark=a",
                "/health?plmark=b"
            ))
            .is_err(),
            "a missing end marker fails"
        );
    }

    #[test]
    fn the_storage_snapshot_sees_an_added_a_changed_and_a_removed_file() {
        let data = tempfile::tempdir().unwrap();
        let sync = data.path().join("users/plself/sync");
        std::fs::create_dir_all(&sync).unwrap();
        std::fs::write(sync.join(".root.history"), b"h\n").unwrap();
        std::fs::write(sync.join("blob"), b"one").unwrap();
        let before = storage_snapshot(data.path(), "plself");
        assert_same_storage(&before, &storage_snapshot(data.path(), "plself"));
        let differs = |change: &dyn Fn()| {
            change();
            let after = storage_snapshot(data.path(), "plself");
            std::panic::catch_unwind(|| assert_same_storage(&before, &after)).is_err()
        };
        assert!(
            differs(&|| std::fs::write(sync.join("blob"), b"two").unwrap()),
            "same size, new bytes"
        );
        assert!(
            differs(&|| std::fs::write(sync.join("blob"), b"one")
                .and_then(|()| std::fs::write(sync.join("new"), b""))
                .unwrap()),
            "an added empty file"
        );
        assert!(
            differs(&|| std::fs::remove_file(sync.join("new"))
                .and_then(|()| std::fs::create_dir(data.path().join("users/plself/other")))
                .unwrap()),
            "an added directory"
        );
        std::fs::remove_dir(data.path().join("users/plself/other")).unwrap();
        assert!(
            differs(&|| std::fs::remove_file(sync.join("blob")).unwrap()),
            "a removed file"
        );
        assert!(
            std::panic::catch_unwind(|| storage_snapshot(data.path(), "someoneelse")).is_err(),
            "a missing user directory fails"
        );
    }
}
