// SPDX-License-Identifier: AGPL-3.0-or-later
//! Helpers shared by the protocol cases. Every client here ignores the proxy environment
//! (`Http::new_without_proxy`, `SyncEngine::start_without_proxy`), so a developer's proxy
//! variables can never route a test to anything but the server it names.
#![allow(dead_code)]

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
use pl_testkit::cloud::TestkitError;
use sha2::Digest;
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
