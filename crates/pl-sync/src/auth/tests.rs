// SPDX-License-Identifier: AGPL-3.0-or-later
//! Auth tests (Task B3) against a wiremock server; the clock is injected (thread-local, so each
//! current-thread test owns its own). `clock` stands still while a request runs; `live_clock` also
//! runs with real time (sped up), so a slow `user/new` takes clock time as it does in the product.

use std::cell::Cell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use base64::Engine as _;
use pl_secrets::memory::MemoryStore;
use pl_secrets::secret::Secret;
use pl_secrets::secret::{SecretKey, SecretKind};
use pl_secrets::store::{BoxFuture, SecretError, SecretStore};
use serde_json::json;
use uuid::Uuid;
use wiremock::matchers::{body_json, header, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::{AccountInfo, Auth, jwt};
use crate::error::SyncError;
use crate::http::{Http, HttpConfig, Limits};
use crate::server::ServerKind;
use crate::transport::{HttpTransport, Transport};

const DEVICE: Uuid = uuid::uuid!("22222222-0000-4000-8000-000000000001");

thread_local! {
    static NOW: Cell<i64> = const { Cell::new(1_000_000) };
    static LIVE_START: Cell<Option<Instant>> = const { Cell::new(None) };
    static LIVE_SPEED: Cell<i64> = const { Cell::new(1) };
}

fn clock() -> i64 {
    NOW.with(Cell::get)
}

fn advance(ms: i64) {
    NOW.with(|now| now.set(now.get() + ms));
}

/// `clock` plus the real time since `go_live`, times its speed.
fn live_clock() -> i64 {
    let elapsed = LIVE_START.with(Cell::get).map_or(0, |start| {
        i64::try_from(start.elapsed().as_millis()).unwrap()
    });
    clock() + elapsed * LIVE_SPEED.with(Cell::get)
}

/// Starts `live_clock`: from now on it runs `speed` times faster than real time.
fn go_live(speed: i64) {
    LIVE_START.with(|start| start.set(Some(Instant::now())));
    LIVE_SPEED.with(|s| s.set(speed));
}

/// A JWT built at run time (a literal would trip the secret scanner, and these are not secrets).
fn jwt_of(claims: serde_json::Value) -> String {
    let enc = |v: serde_json::Value| {
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(serde_json::to_vec(&v).unwrap())
    };
    format!(
        "{}.{}.c2ln",
        enc(json!({"alg": "HS256", "kid": "1"})),
        enc(claims)
    )
}

fn user_jwt(scopes: &str) -> String {
    jwt_of(
        json!({"sub": "plreader", "scopes": scopes, "level": "connect", "device-id": DEVICE.to_string(), "tectonic": "eu", "iat": 0, "exp": 10_000}),
    )
}

fn key() -> SecretKey {
    SecretKey {
        kind: SecretKind::DeviceToken,
        scope: "server-scope".to_owned(),
    }
}

/// A client that ignores the developer's proxy variables (tests reach only their own 127.0.0.1 servers).
fn http() -> Arc<Http> {
    Arc::new(
        Http::new_without_proxy(&HttpConfig {
            user_agent: "Paperline/0.0.0 (Linux)".to_owned(),
            extra_ca_pem: None,
            timeout: Duration::from_secs(5),
        })
        .unwrap(),
    )
}

fn auth_for(uri: &str, store: Arc<dyn SecretStore>) -> Auth {
    Auth::new(
        http(),
        ServerKind::rmfakecloud(uri).unwrap(),
        store,
        "server-scope".to_owned(),
        DEVICE,
    )
    .with_clock(clock)
}

async fn mount_pairing(server: &MockServer, user_token: String) {
    Mock::given(path("/token/json/2/device/new"))
        .and(header("authorization", "Bearer"))
        .and(body_json(
            json!({"code": "abcdefgh", "deviceDesc": "desktop-linux", "deviceID": DEVICE.to_string()}),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_string("device.tok.en"))
        .mount(server)
        .await;
    Mock::given(path("/token/json/2/user/new"))
        .and(header("authorization", "Bearer device.tok.en"))
        .respond_with(ResponseTemplate::new(200).set_body_string(user_token))
        .mount(server)
        .await;
}

async fn hits(server: &MockServer, p: &str) -> usize {
    server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.url.path() == p)
        .count()
}

/// Whether `token` is `expected` (a bool, so a failing assertion prints no token).
fn same(token: &Secret, expected: &str) -> bool {
    token.expose() == expected.as_bytes()
}

/// Whether the keyring holds the test device token (a bool, so a failing assertion prints no token).
async fn holds_device_token(store: &MemoryStore) -> bool {
    stored(store).await.as_deref() == Some(&b"device.tok.en"[..])
}

/// Whether the keyring holds nothing for the test key.
async fn holds_nothing(store: &MemoryStore) -> bool {
    stored(store).await.is_none()
}

async fn stored(store: &MemoryStore) -> Option<Vec<u8>> {
    store
        .get(&key())
        .await
        .unwrap()
        .map(|s| s.expose().to_vec())
}

async fn paired() -> (MockServer, Arc<MemoryStore>, Auth) {
    let server = MockServer::start().await;
    mount_pairing(&server, user_jwt("intgr docedit sync:tortoise")).await;
    let store = Arc::new(MemoryStore::new());
    let auth = auth_for(&server.uri(), store.clone());
    auth.pair("abcdefgh").await.unwrap();
    (server, store, auth)
}

/// [`paired`] on `live_clock` running `speed` times real time; then `user/new` answers `reply` after `delay`
/// (real time).
async fn paired_live(speed: i64, reply: ResponseTemplate, delay: Duration) -> (MockServer, Auth) {
    let server = MockServer::start().await;
    mount_pairing(&server, user_jwt("intgr docedit sync:tortoise")).await;
    go_live(speed);
    let auth = Auth::new(
        http(),
        ServerKind::rmfakecloud(&server.uri()).unwrap(),
        Arc::new(MemoryStore::new()),
        "server-scope".to_owned(),
        DEVICE,
    )
    .with_clock(live_clock);
    auth.pair("abcdefgh").await.unwrap();
    server.reset().await;
    Mock::given(path("/token/json/2/user/new"))
        .respond_with(reply.set_delay(delay))
        .mount(&server)
        .await;
    (server, auth)
}

/// A working keyring whose deletes fail while `refuse` is set.
struct StickyStore {
    inner: MemoryStore,
    refuse: AtomicBool,
}

impl SecretStore for StickyStore {
    fn get<'a>(&'a self, key: &'a SecretKey) -> BoxFuture<'a, Result<Option<Secret>, SecretError>> {
        self.inner.get(key)
    }
    fn set<'a>(
        &'a self,
        key: &'a SecretKey,
        value: Secret,
    ) -> BoxFuture<'a, Result<(), SecretError>> {
        self.inner.set(key, value)
    }
    fn delete<'a>(&'a self, key: &'a SecretKey) -> BoxFuture<'a, Result<(), SecretError>> {
        if self.refuse.load(Ordering::SeqCst) {
            Box::pin(async { Err(SecretError::Locked) })
        } else {
            self.inner.delete(key)
        }
    }
    fn backend_name(&self) -> &str {
        "sticky test keyring"
    }
    fn persistent(&self) -> bool {
        true
    }
}

/// A keyring that refuses everything (locked collection).
struct LockedStore;

impl SecretStore for LockedStore {
    fn get<'a>(
        &'a self,
        _key: &'a SecretKey,
    ) -> BoxFuture<'a, Result<Option<Secret>, SecretError>> {
        Box::pin(async { Err(SecretError::Locked) })
    }
    fn set<'a>(
        &'a self,
        _key: &'a SecretKey,
        _value: Secret,
    ) -> BoxFuture<'a, Result<(), SecretError>> {
        Box::pin(async { Err(SecretError::Locked) })
    }
    fn delete<'a>(&'a self, _key: &'a SecretKey) -> BoxFuture<'a, Result<(), SecretError>> {
        Box::pin(async { Err(SecretError::Locked) })
    }
    fn backend_name(&self) -> &str {
        "locked test keyring"
    }
    fn persistent(&self) -> bool {
        true
    }
}

/// A locked keyring that counts the reads it refuses (each one would be an unlock prompt).
#[derive(Default)]
struct CountingLockedStore(AtomicUsize);

impl CountingLockedStore {
    fn reads(&self) -> usize {
        self.0.load(Ordering::SeqCst)
    }
}

impl SecretStore for CountingLockedStore {
    fn get<'a>(
        &'a self,
        _key: &'a SecretKey,
    ) -> BoxFuture<'a, Result<Option<Secret>, SecretError>> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Err(SecretError::Locked) })
    }
    fn set<'a>(
        &'a self,
        _key: &'a SecretKey,
        _value: Secret,
    ) -> BoxFuture<'a, Result<(), SecretError>> {
        Box::pin(async { Err(SecretError::Locked) })
    }
    fn delete<'a>(&'a self, _key: &'a SecretKey) -> BoxFuture<'a, Result<(), SecretError>> {
        Box::pin(async { Err(SecretError::Locked) })
    }
    fn backend_name(&self) -> &str {
        "counting locked test keyring"
    }
    fn persistent(&self) -> bool {
        true
    }
}

#[tokio::test]
async fn probe_recognises_rmfakecloud_and_never_probes_the_official_cloud() {
    for (reply, expected) in [
        (
            ResponseTemplate::new(200).set_body_string("Working, 2 clients"),
            true,
        ),
        (ResponseTemplate::new(200).set_body_string("OK"), false),
        (ResponseTemplate::new(404), false),
        // Some other web application's large page: an answer, not an error.
        (
            ResponseTemplate::new(200).set_body_string(format!("<html>{}", "x".repeat(8192))),
            false,
        ),
    ] {
        let server = MockServer::start().await;
        Mock::given(path("/health"))
            .respond_with(reply)
            .mount(&server)
            .await;
        let result = Auth::probe(&http(), &ServerKind::rmfakecloud(&server.uri()).unwrap())
            .await
            .unwrap();
        assert_eq!(result.is_rmfakecloud, expected);
    }
    // A busy or restarting server is an error to retry, not "not rmfakecloud".
    for status in [429u16, 500, 503] {
        let server = MockServer::start().await;
        Mock::given(path("/health"))
            .respond_with(ResponseTemplate::new(status).insert_header("retry-after", "7"))
            .mount(&server)
            .await;
        let result = Auth::probe(&http(), &ServerKind::rmfakecloud(&server.uri()).unwrap()).await;
        if status == 429 {
            assert!(
                matches!(
                    result,
                    Err(SyncError::TooManyRequests {
                        retry_after_s: Some(7)
                    })
                ),
                "429"
            );
        } else {
            assert!(
                matches!(result, Err(SyncError::Status(s)) if s == status),
                "{status}"
            );
        }
    }
    let server = MockServer::start().await;
    let url = url::Url::parse(&server.uri()).unwrap();
    let official = ServerKind::Official {
        auth: url.clone(),
        sync: url,
    };
    assert!(
        !Auth::probe(&http(), &official)
            .await
            .unwrap()
            .is_rmfakecloud
    );
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn pairing_registers_with_the_literal_bearer_and_stores_the_device_token() {
    let (server, store, auth) = paired().await;
    let info = auth.account().await.unwrap().unwrap();
    assert_eq!(
        (info.account_id.as_str(), info.sync15, info.level.as_deref()),
        ("plreader", true, Some("connect"))
    );
    assert_eq!(info.scopes, vec!["intgr", "docedit", "sync:tortoise"]);
    assert!(
        holds_device_token(&store).await,
        "the device token is stored"
    );
    assert_eq!(
        (
            hits(&server, "/token/json/2/device/new").await,
            hits(&server, "/token/json/2/user/new").await
        ),
        (1, 1)
    );
}

#[tokio::test]
async fn the_code_shape_is_checked_locally_and_upper_case_is_lowered() {
    let server = MockServer::start().await;
    mount_pairing(&server, user_jwt("sync:tortoise")).await;
    let auth = auth_for(&server.uri(), Arc::new(MemoryStore::new()));
    for bad in ["abc", "abcdefghi", "abcd efg", "abcdefg!"] {
        assert!(
            matches!(auth.pair(bad).await, Err(SyncError::Status(400))),
            "{bad}"
        );
    }
    assert!(server.received_requests().await.unwrap().is_empty());
    auth.pair(" ABCDEFGH ").await.unwrap();
}

#[tokio::test]
async fn a_code_the_server_rejects_stores_nothing() {
    let server = MockServer::start().await;
    Mock::given(path("/token/json/2/device/new"))
        .respond_with(ResponseTemplate::new(400))
        .mount(&server)
        .await;
    let store = Arc::new(MemoryStore::new());
    let auth = auth_for(&server.uri(), store.clone());
    assert!(matches!(
        auth.pair("abcdefgh").await,
        Err(SyncError::Status(400))
    ));
    assert!(holds_nothing(&store).await, "nothing is stored");
}

#[tokio::test]
async fn a_busy_server_during_pairing_is_too_many_requests_and_stores_nothing() {
    let server = MockServer::start().await;
    Mock::given(path("/token/json/2/device/new"))
        .respond_with(ResponseTemplate::new(429).insert_header("retry-after", "30"))
        .mount(&server)
        .await;
    let store = Arc::new(MemoryStore::new());
    let auth = auth_for(&server.uri(), store.clone());
    assert!(matches!(
        auth.pair("abcdefgh").await,
        Err(SyncError::TooManyRequests {
            retry_after_s: Some(30)
        })
    ));
    assert!(holds_nothing(&store).await, "nothing is stored");
    assert!(!auth.has_device_token().await.unwrap());
}

#[tokio::test]
async fn a_reply_that_is_not_a_token_never_loses_the_pairing() {
    // A device reply that is not a token: nothing is stored and no user token is asked for.
    for body in ["", " \n ", "dev\u{7}ice"] {
        let server = MockServer::start().await;
        Mock::given(path("/token/json/2/device/new"))
            .respond_with(ResponseTemplate::new(200).set_body_string(body))
            .mount(&server)
            .await;
        let store = Arc::new(MemoryStore::new());
        let auth = auth_for(&server.uri(), store.clone());
        assert!(
            matches!(auth.pair("abcdefgh").await, Err(SyncError::Format(_))),
            "{body:?}"
        );
        assert!(holds_nothing(&store).await, "{body:?}");
        assert_eq!(hits(&server, "/token/json/2/user/new").await, 0);
    }
    // A user reply that is not a JWT after a good device reply: the single-use pairing is kept.
    let server = MockServer::start().await;
    mount_pairing(&server, "notajwt".to_owned()).await;
    let store = Arc::new(MemoryStore::new());
    let auth = auth_for(&server.uri(), store.clone());
    assert!(matches!(
        auth.pair("abcdefgh").await,
        Err(SyncError::Format(_))
    ));
    assert!(
        holds_device_token(&store).await,
        "the device token is stored"
    );
    assert!(auth.has_device_token().await.unwrap());
}

#[tokio::test]
async fn the_user_token_is_cached_until_80_percent_of_its_lifetime() {
    let (server, _store, auth) = paired().await;
    auth.user_token().await.unwrap();
    advance(7_999_000);
    auth.user_token().await.unwrap();
    assert_eq!(
        hits(&server, "/token/json/2/user/new").await,
        1,
        "still inside 80 % of 10,000 s"
    );
    advance(2_000);
    auth.user_token().await.unwrap();
    assert_eq!(hits(&server, "/token/json/2/user/new").await, 2);
}

#[tokio::test]
async fn a_token_lifetime_of_seconds_is_clamped_to_a_minute() {
    let server = MockServer::start().await;
    mount_pairing(
        &server,
        jwt_of(json!({"sub": "plreader", "scopes": "sync:fox", "iat": 0, "exp": 1})),
    )
    .await;
    let auth = auth_for(&server.uri(), Arc::new(MemoryStore::new()));
    auth.pair("abcdefgh").await.unwrap();
    advance(47_999);
    auth.user_token().await.unwrap();
    assert_eq!(
        hits(&server, "/token/json/2/user/new").await,
        1,
        "a 1 s token is refreshed at 80 % of 60 s, not of 1 s"
    );
    advance(1);
    auth.user_token().await.unwrap();
    assert_eq!(hits(&server, "/token/json/2/user/new").await, 2);
}

#[tokio::test]
async fn concurrent_callers_share_one_refresh() {
    let server = MockServer::start().await;
    mount_pairing(&server, user_jwt("sync:tortoise")).await;
    let auth = Arc::new(auth_for(&server.uri(), Arc::new(MemoryStore::new())));
    auth.pair("abcdefgh").await.unwrap();
    advance(9_000_000);
    let calls = (0..16).map(|_| {
        let a = auth.clone();
        async move { a.user_token().await.map(|_| ()) }
    });
    for result in futures_util::future::join_all(calls).await {
        result.unwrap();
    }
    assert_eq!(
        hits(&server, "/token/json/2/user/new").await,
        2,
        "pairing + one shared refresh"
    );
}

#[tokio::test]
async fn on_unauthorized_refreshes_but_reuses_a_token_under_one_second_old() {
    let (server, _store, auth) = paired().await;
    advance(10_000);
    auth.on_unauthorized().await.unwrap();
    assert_eq!(hits(&server, "/token/json/2/user/new").await, 2);
    advance(500);
    auth.on_unauthorized().await.unwrap();
    assert_eq!(
        hits(&server, "/token/json/2/user/new").await,
        2,
        "the burst of 401s one expiry causes refreshes once"
    );
    advance(2_000);
    auth.on_unauthorized().await.unwrap();
    assert_eq!(hits(&server, "/token/json/2/user/new").await, 3);
}

#[tokio::test]
async fn a_clock_stepped_back_extends_neither_reuse_nor_a_remembered_failure() {
    let (server, _store, auth) = paired().await;
    advance(-3_600_000);
    auth.on_unauthorized().await.unwrap();
    assert_eq!(
        hits(&server, "/token/json/2/user/new").await,
        2,
        "a token from the clock's future is not under a second old"
    );
    server.reset().await;
    Mock::given(path("/token/json/2/user/new"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&server)
        .await;
    advance(10_000);
    assert!(matches!(
        auth.on_unauthorized().await,
        Err(SyncError::Status(503))
    ));
    assert_eq!(hits(&server, "/token/json/2/user/new").await, 1);
    advance(-3_600_000);
    assert!(matches!(
        auth.on_unauthorized().await,
        Err(SyncError::Status(503))
    ));
    assert_eq!(
        hits(&server, "/token/json/2/user/new").await,
        2,
        "a failure from the clock's future is not remembered"
    );
}

#[tokio::test]
async fn transient_failures_never_discard_the_device_token() {
    let (server, store, auth) = paired().await;
    for status in [403u16, 429, 500, 502, 503] {
        server.reset().await;
        Mock::given(path("/token/json/2/user/new"))
            .respond_with(ResponseTemplate::new(status))
            .mount(&server)
            .await;
        // Past the cached token's expiry: while it is valid a transient failure is not an error (Round 2).
        advance(10_000_000);
        let result = auth.user_token().await;
        if status == 403 {
            // A 403 from user/new revokes the device token for the caller ("re-pair needed"), yet the token is
            // kept (Round 2, controller decision).
            assert!(matches!(result, Err(SyncError::Unauthorized)), "403");
        } else if status == 429 {
            assert!(
                matches!(
                    result,
                    Err(SyncError::TooManyRequests {
                        retry_after_s: None
                    })
                ),
                "429 without Retry-After"
            );
        } else {
            assert!(
                matches!(result, Err(SyncError::Status(s)) if s == status),
                "{status}"
            );
        }
        assert!(holds_device_token(&store).await, "{status}");
    }
    let closed = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let offline = auth_for(&format!("http://127.0.0.1:{closed}/"), store.clone());
    assert!(matches!(
        offline.user_token().await,
        Err(SyncError::Network)
    ));
    assert!(
        holds_device_token(&store).await,
        "the device token is stored"
    );
    server.reset().await;
    mount_pairing(&server, user_jwt("sync:tortoise")).await;
    advance(30_000);
    auth.user_token().await.unwrap();
}

#[tokio::test]
async fn a_401_from_user_new_is_unauthorized_and_keeps_the_device_token() {
    let (server, store, auth) = paired().await;
    server.reset().await;
    Mock::given(path("/token/json/2/user/new"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&server)
        .await;
    advance(9_000_000);
    assert!(matches!(
        auth.user_token().await,
        Err(SyncError::Unauthorized)
    ));
    assert!(stored(&store).await.is_some());
    server.reset().await;
    mount_pairing(&server, user_jwt("sync:tortoise")).await;
    advance(30_000);
    auth.user_token().await.unwrap();
}

#[tokio::test]
async fn a_failed_refresh_is_shared_and_remembered_for_30_s() {
    let (server, _store, auth) = paired().await;
    server.reset().await;
    Mock::given(path("/token/json/2/user/new"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&server)
        .await;
    // Past the cached token's expiry, so the refresh's answer reaches the callers.
    advance(10_000_000);
    let results = futures_util::future::join_all((0..8).map(|_| auth.user_token())).await;
    assert!(
        results
            .iter()
            .all(|r| matches!(r, Err(SyncError::Status(503))))
    );
    assert_eq!(
        hits(&server, "/token/json/2/user/new").await,
        1,
        "eight concurrent callers, one POST"
    );
    advance(29_999);
    assert!(matches!(
        auth.user_token().await,
        Err(SyncError::Status(503))
    ));
    assert_eq!(
        hits(&server, "/token/json/2/user/new").await,
        1,
        "remembered for 30 s: no POST"
    );
    advance(1);
    assert!(matches!(
        auth.user_token().await,
        Err(SyncError::Status(503))
    ));
    assert_eq!(
        hits(&server, "/token/json/2/user/new").await,
        2,
        "after 30 s the next call refreshes again"
    );
}

/// Mounts a `user/new` that answers 503 and nothing else.
async fn failing_user_new(server: &MockServer) {
    server.reset().await;
    Mock::given(path("/token/json/2/user/new"))
        .respond_with(ResponseTemplate::new(503))
        .mount(server)
        .await;
}

#[tokio::test]
async fn a_failed_refresh_keeps_serving_the_valid_token_without_another_post() {
    let (server, _store, auth) = paired().await;
    let original = user_jwt("intgr docedit sync:tortoise");
    failing_user_new(&server).await;
    advance(8_000_000);
    assert!(
        same(&auth.user_token().await.unwrap(), &original),
        "the refresh at 80 % failed, the token is still valid: the call succeeds with it"
    );
    assert_eq!(
        hits(&server, "/token/json/2/user/new").await,
        1,
        "the refresh was tried"
    );
    advance(29_999);
    assert!(
        same(&auth.user_token().await.unwrap(), &original),
        "the token differs"
    );
    assert_eq!(
        hits(&server, "/token/json/2/user/new").await,
        1,
        "inside the failure memory: no POST"
    );
    advance(1);
    auth.user_token().await.unwrap();
    assert_eq!(
        hits(&server, "/token/json/2/user/new").await,
        2,
        "after 30 s the refresh is tried again"
    );
    // Once a refresh works, its token replaces the old one.
    server.reset().await;
    let renewed = jwt_of(
        json!({"sub": "plreader", "scopes": "sync:tortoise", "device-id": DEVICE.to_string(), "iat": 0, "exp": 20_000}),
    );
    mount_pairing(&server, renewed.clone()).await;
    advance(30_000);
    assert!(
        same(&auth.user_token().await.unwrap(), &renewed),
        "the token differs"
    );
}

#[tokio::test]
async fn after_the_tokens_expiry_a_failing_refresh_is_an_error() {
    let (server, _store, auth) = paired().await;
    failing_user_new(&server).await;
    // The 10,000 s token is served until 30 s before it expires (EXPIRY_MARGIN_MS).
    advance(9_969_999);
    assert!(auth.user_token().await.is_ok(), "1 ms before the margin");
    assert_eq!(hits(&server, "/token/json/2/user/new").await, 1);
    advance(1);
    assert!(
        matches!(auth.user_token().await, Err(SyncError::Status(503))),
        "no valid token remains: the refresh's error"
    );
    assert_eq!(
        hits(&server, "/token/json/2/user/new").await,
        1,
        "the failure 1 ms ago is still remembered: no POST"
    );
    advance(30_000);
    assert!(matches!(
        auth.user_token().await,
        Err(SyncError::Status(503))
    ));
    assert_eq!(hits(&server, "/token/json/2/user/new").await, 2);
}

#[tokio::test]
async fn concurrent_callers_share_one_failed_refresh_while_the_token_is_valid() {
    let (server, _store, auth) = paired().await;
    let original = user_jwt("intgr docedit sync:tortoise");
    failing_user_new(&server).await;
    advance(8_000_000);
    let results = futures_util::future::join_all((0..16).map(|_| auth.user_token())).await;
    for result in results {
        assert!(same(&result.unwrap(), &original), "the token differs");
    }
    assert_eq!(
        hits(&server, "/token/json/2/user/new").await,
        1,
        "sixteen callers, one failed POST"
    );
}

#[tokio::test]
async fn a_token_the_server_rejected_is_not_served_after_a_failed_refresh() {
    let (server, _store, auth) = paired().await;
    failing_user_new(&server).await;
    advance(8_000_000);
    auth.user_token().await.unwrap();
    assert!(
        matches!(auth.on_unauthorized().await, Err(SyncError::Status(503))),
        "after a 401 the token is not valid, whatever its expiry"
    );
    assert!(
        matches!(auth.user_token().await, Err(SyncError::Status(503))),
        "nor is it served again"
    );
    assert_eq!(
        hits(&server, "/token/json/2/user/new").await,
        1,
        "both answered by the remembered failure"
    );
}

#[tokio::test]
async fn a_revoked_device_token_is_unauthorized_at_once_though_the_user_token_is_valid() {
    for status in [401u16, 403] {
        let (server, store, auth) = paired().await;
        server.reset().await;
        Mock::given(path("/token/json/2/user/new"))
            .respond_with(ResponseTemplate::new(status))
            .mount(&server)
            .await;
        advance(8_000_000);
        assert!(
            matches!(auth.user_token().await, Err(SyncError::Unauthorized)),
            "{status} at 80 %: re-pair needed, the still-valid user token is not served"
        );
        assert_eq!(hits(&server, "/token/json/2/user/new").await, 1, "{status}");
        advance(29_999);
        assert!(
            matches!(auth.user_token().await, Err(SyncError::Unauthorized)),
            "{status}: the cached user token was dropped"
        );
        assert_eq!(
            hits(&server, "/token/json/2/user/new").await,
            1,
            "{status}: inside the failure memory, no POST"
        );
        assert!(
            holds_device_token(&store).await,
            "{status}: the device token is kept (unpair is the user's action)"
        );
        // The next refresh, 30 s on, is tried again with the kept device token.
        server.reset().await;
        mount_pairing(&server, user_jwt("sync:tortoise")).await;
        advance(1);
        auth.user_token().await.unwrap();
    }
}

#[tokio::test]
async fn only_transient_refresh_failures_keep_serving_the_cached_token() {
    let original = user_jwt("intgr docedit sync:tortoise");
    for reply in [500u16, 502, 503, 429, 408] {
        let (server, _store, auth) = paired().await;
        server.reset().await;
        Mock::given(path("/token/json/2/user/new"))
            .respond_with(ResponseTemplate::new(reply))
            .mount(&server)
            .await;
        advance(8_000_000);
        assert!(
            same(&auth.user_token().await.unwrap(), &original),
            "{reply}: a transient failure at 80 % serves the cached token"
        );
    }
    // Definitive failures: the error kind at once, and still no cached token within the 30 s memory.
    type Kind = fn(&Result<Secret, SyncError>) -> bool;
    let cases: [(ResponseTemplate, Kind); 2] = [
        (ResponseTemplate::new(404), |r| {
            matches!(r, Err(SyncError::Status(404)))
        }),
        (ResponseTemplate::new(200).set_body_string("notajwt"), |r| {
            matches!(r, Err(SyncError::Format(_)))
        }),
    ];
    for (reply, kind) in cases {
        let (server, _store, auth) = paired().await;
        server.reset().await;
        Mock::given(path("/token/json/2/user/new"))
            .respond_with(reply)
            .mount(&server)
            .await;
        advance(8_000_000);
        assert!(
            kind(&auth.user_token().await),
            "the refresh's error at once"
        );
        advance(29_999);
        assert!(
            kind(&auth.user_token().await),
            "within the memory the cached token is still not served"
        );
        assert_eq!(hits(&server, "/token/json/2/user/new").await, 1);
    }
    // A network failure is transient too: a `user/new` that outlasts a 300 ms token deadline.
    let server = MockServer::start().await;
    mount_pairing(&server, original.clone()).await;
    let short = Http::new_without_proxy(&HttpConfig {
        user_agent: "Paperline/0.0.0 (Linux)".to_owned(),
        extra_ca_pem: None,
        timeout: Duration::from_secs(5),
    })
    .unwrap()
    .with_limits(Limits {
        token_deadline: Duration::from_millis(300),
        ..Limits::PRODUCT
    });
    let auth = Auth::new(
        Arc::new(short),
        ServerKind::rmfakecloud(&server.uri()).unwrap(),
        Arc::new(MemoryStore::new()),
        "server-scope".to_owned(),
        DEVICE,
    )
    .with_clock(clock);
    auth.pair("abcdefgh").await.unwrap();
    server.reset().await;
    Mock::given(path("/token/json/2/user/new"))
        .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_secs(5)))
        .mount(&server)
        .await;
    advance(8_000_000);
    assert!(
        same(&auth.user_token().await.unwrap(), &original),
        "the token differs"
    );
    assert!(
        matches!(auth.on_unauthorized().await, Err(SyncError::Network)),
        "positive control: the refresh did fail with Network"
    );
}

#[tokio::test]
async fn a_401_burst_behind_a_slow_refresh_makes_one_post() {
    // The POST takes 1.5 s (real time = clock): longer than the 1 s reuse window, which the queued callers
    // reach with about 1 s of real margin (room for a loaded machine).
    let renewed =
        jwt_of(json!({"sub": "plreader", "scopes": "sync:tortoise", "iat": 0, "exp": 20_000}));
    let (server, auth) = paired_live(
        1,
        ResponseTemplate::new(200).set_body_string(renewed.clone()),
        Duration::from_millis(1_500),
    )
    .await;
    advance(10_000);
    let results = futures_util::future::join_all((0..8).map(|_| auth.on_unauthorized())).await;
    for result in results {
        assert!(
            same(&result.unwrap(), &renewed),
            "every caller gets the one new token"
        );
    }
    assert_eq!(
        hits(&server, "/token/json/2/user/new").await,
        1,
        "eight 401s queued behind one slow refresh: one POST"
    );
}

#[tokio::test]
async fn a_slow_failing_refresh_burst_makes_one_post_within_the_memory() {
    // The failing POST takes 4 s of real time, 40 s of clock: longer than the 30 s failure memory, which the
    // queued callers reach with about 3 s of real margin.
    let (server, auth) = paired_live(10, ResponseTemplate::new(503), Duration::from_secs(4)).await;
    advance(10_000_000);
    let results = futures_util::future::join_all((0..8).map(|_| auth.user_token())).await;
    assert!(
        results
            .iter()
            .all(|r| matches!(r, Err(SyncError::Status(503))))
    );
    assert_eq!(
        hits(&server, "/token/json/2/user/new").await,
        1,
        "the failure is remembered from when it arrived: one POST"
    );
}

#[tokio::test]
async fn a_valid_token_is_served_without_waiting_for_a_slow_refresh() {
    let original = user_jwt("intgr docedit sync:tortoise");
    let (server, auth) = paired_live(1, ResponseTemplate::new(503), Duration::from_secs(2)).await;
    // The refresh is due; the token is served until 9,970 s.
    advance(8_000_000);
    let slow = auth.user_token();
    let quick = async {
        tokio::time::sleep(Duration::from_millis(200)).await;
        let asked = Instant::now();
        let answer = auth.user_token().await;
        (answer, asked.elapsed())
    };
    let (slow, (quick, waited)) = tokio::join!(slow, quick);
    assert!(same(&quick.unwrap(), &original), "the cached token");
    assert!(
        waited < Duration::from_secs(1),
        "answered while the 2 s refresh was in flight (waited {waited:?})"
    );
    assert!(
        same(&slow.unwrap(), &original),
        "the refresh failed transiently: the cached token"
    );
    assert_eq!(hits(&server, "/token/json/2/user/new").await, 1);
}

#[tokio::test]
async fn no_expired_token_is_served_after_a_long_failing_refresh() {
    // The failing POST takes 4 s of real time, 20 s of clock.
    let (server, auth) = paired_live(5, ResponseTemplate::new(503), Duration::from_secs(4)).await;
    // 10 s of clock (2 s of real margin) before the token stops being served (its expiry less 30 s): it
    // expires during the POST.
    advance(9_960_000);
    assert!(
        matches!(auth.user_token().await, Err(SyncError::Status(503))),
        "a token that expired while the refresh ran is not served"
    );
    assert_eq!(hits(&server, "/token/json/2/user/new").await, 1);
}

#[tokio::test]
async fn a_token_rejected_during_a_refresh_is_not_handed_out_from_the_copy() {
    let original = user_jwt("intgr docedit sync:tortoise");
    let renewed =
        jwt_of(json!({"sub": "plreader", "scopes": "sync:tortoise", "iat": 0, "exp": 20_000}));
    let (server, auth) = paired_live(
        1,
        ResponseTemplate::new(200).set_body_string(renewed.clone()),
        Duration::from_millis(1_500),
    )
    .await;
    // At 80 % a proactive refresh takes the mutex for 1.5 s.
    advance(8_000_000);
    let refreshing = auth.user_token();
    // Meanwhile a data endpoint rejects the cached token: the transport calls `on_unauthorized`.
    let rejected = async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        auth.on_unauthorized().await
    };
    // Then another request asks for a token while the mutex is still held.
    let contended = async {
        tokio::time::sleep(Duration::from_millis(600)).await;
        auth.user_token().await
    };
    let (refreshing, rejected, contended) = tokio::join!(refreshing, rejected, contended);
    assert!(same(&refreshing.unwrap(), &renewed), "the refresh's token");
    assert!(same(&rejected.unwrap(), &renewed), "the 401 shares it");
    let contended = contended.unwrap();
    assert!(
        !same(&contended, &original),
        "the token the server just rejected is not handed out from the copy"
    );
    assert!(same(&contended, &renewed), "it waits for the new token");
    assert_eq!(hits(&server, "/token/json/2/user/new").await, 1);
}

#[tokio::test]
async fn unpair_forgets_nothing_when_the_keyring_refuses_the_delete() {
    let server = MockServer::start().await;
    mount_pairing(&server, user_jwt("sync:tortoise")).await;
    let store = Arc::new(StickyStore {
        inner: MemoryStore::new(),
        refuse: AtomicBool::new(true),
    });
    let auth = auth_for(&server.uri(), store.clone());
    auth.pair("abcdefgh").await.unwrap();
    assert!(matches!(
        auth.unpair().await,
        Err(SyncError::Secret(SecretError::Locked))
    ));
    auth.user_token().await.unwrap();
    assert_eq!(
        hits(&server, "/token/json/2/user/new").await,
        1,
        "memory kept the pairing, as the keyring did: the cached token answers"
    );
    assert!(store.inner.get(&key()).await.unwrap().is_some());
    store.refuse.store(false, Ordering::SeqCst);
    auth.unpair().await.unwrap();
    assert!(store.inner.get(&key()).await.unwrap().is_none());
    assert!(matches!(auth.user_token().await, Err(SyncError::NotPaired)));
}

#[tokio::test]
async fn a_failed_keyring_read_is_shared_and_remembered_for_30_s() {
    let server = MockServer::start().await;
    let store = Arc::new(CountingLockedStore::default());
    let auth = auth_for(&server.uri(), store.clone());
    let results = futures_util::future::join_all((0..8).map(|_| auth.user_token())).await;
    assert!(
        results
            .iter()
            .all(|r| matches!(r, Err(SyncError::Secret(SecretError::Locked))))
    );
    assert_eq!(
        store.reads(),
        1,
        "eight callers, one keyring read (one unlock prompt)"
    );
    advance(29_999);
    assert!(matches!(
        auth.user_token().await,
        Err(SyncError::Secret(SecretError::Locked))
    ));
    assert_eq!(
        store.reads(),
        1,
        "remembered for 30 s: the keyring is not asked"
    );
    advance(1);
    assert!(matches!(
        auth.user_token().await,
        Err(SyncError::Secret(SecretError::Locked))
    ));
    assert_eq!(store.reads(), 2, "after 30 s the keyring is asked again");
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn re_pairing_forgets_the_previous_account() {
    let (server, _store, auth) = paired().await;
    assert!(auth.account().await.unwrap().is_some());
    server.reset().await;
    Mock::given(path("/token/json/2/device/new"))
        .respond_with(ResponseTemplate::new(200).set_body_string("device.tok.en"))
        .mount(&server)
        .await;
    Mock::given(path("/token/json/2/user/new"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&server)
        .await;
    assert!(matches!(
        auth.pair("abcdefgh").await,
        Err(SyncError::Status(503))
    ));
    assert!(
        matches!(auth.account().await, Err(SyncError::Status(503))),
        "the account of the previous pairing is not reported for the new one"
    );
}

#[tokio::test]
async fn a_sync_1_0_account_pairs_but_is_refused() {
    let server = MockServer::start().await;
    mount_pairing(&server, user_jwt("intgr docedit sync:default")).await;
    let store = Arc::new(MemoryStore::new());
    let auth = Arc::new(auth_for(&server.uri(), store.clone()));
    let info = auth.pair("abcdefgh").await.unwrap();
    assert!(!info.sync15);
    assert!(matches!(auth.user_token().await, Err(SyncError::Sync10)));
    assert!(stored(&store).await.is_some(), "the device token is kept");
    let transport = HttpTransport::new(
        http(),
        ServerKind::rmfakecloud(&server.uri()).unwrap(),
        auth,
    );
    assert!(matches!(transport.get_root().await, Err(SyncError::Sync10)));
    assert!(
        server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .all(|r| !r.url.path().starts_with("/sync")),
        "nothing under /sync is requested"
    );
}

#[tokio::test]
async fn every_sync_1_5_scope_is_accepted() {
    for scope in ["sync:tortoise", "sync:fox", "sync:hare"] {
        let server = MockServer::start().await;
        mount_pairing(&server, user_jwt(scope)).await;
        let auth = auth_for(&server.uri(), Arc::new(MemoryStore::new()));
        assert!(auth.pair("abcdefgh").await.unwrap().sync15, "{scope}");
        auth.user_token().await.unwrap();
    }
}

#[test]
fn jwt_payloads_are_read_leniently_but_need_an_account() {
    assert!(jwt::decode_unverified(b"").is_err());
    assert!(jwt::decode_unverified(b"onlyonepart").is_err());
    assert!(jwt::decode_unverified(b"a.!!!.c").is_err());
    let not_json = format!(
        "a.{}.c",
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode("not json")
    );
    assert!(jwt::decode_unverified(not_json.as_bytes()).is_err());
    let no_account =
        jwt::decode_unverified(jwt_of(json!({"scopes": "sync:fox"})).as_bytes()).unwrap();
    assert!(no_account.account_info(0).is_err());
    let profile = jwt::decode_unverified(
        jwt_of(json!({"auth0-profile": {"UserID": "alt"}, "exp": 100})).as_bytes(),
    )
    .unwrap();
    let info = profile.account_info(0).unwrap();
    assert_eq!(
        (info.account_id.as_str(), info.expires_ms, info.sync15),
        ("alt", 100_000, false)
    );
    assert_eq!(
        profile.lifetime_ms(),
        jwt::DEFAULT_LIFETIME_MS,
        "exp without iat: assumed lifetime"
    );
    let full = jwt::decode_unverified(user_jwt("a  b\tsync:hare").as_bytes()).unwrap();
    assert_eq!(full.scopes, vec!["a", "b", "sync:hare"]);
    assert_eq!(
        (full.tectonic.as_deref(), full.refresh_at_ms(0)),
        (Some("eu"), 8_000_000)
    );
    let brief =
        jwt::decode_unverified(jwt_of(json!({"sub": "s", "iat": 0, "exp": 1})).as_bytes()).unwrap();
    assert_eq!(
        brief.lifetime_ms(),
        jwt::MIN_LIFETIME_MS,
        "a lifetime of seconds is clamped"
    );
}

/// RUSTSEC-2026-0650 (`crate::raw_value_trigger`): the deepest nesting a token within the 64 KiB reply limit can
/// carry, as a claim Paperline never reads, decoded on a product thread's stack. The key is plain data here, so
/// the other claims read as usual; with serde_json's `raw_value` feature on, 1.0.157 refuses the payload.
#[test]
fn rustsec_2026_0650_nested_raw_values_in_a_token_return_cleanly() {
    use crate::http::MAX_TOKEN_BYTES;
    use crate::raw_value_trigger::{by_feature, deepest, on_parse_stack, ran_in_child};
    if ran_in_child("auth::tests::rustsec_2026_0650_nested_raw_values_in_a_token_return_cleanly") {
        return;
    }
    let token = |nested: &str| {
        let claims = format!(r#"{{"sub":"plreader","scopes":"sync:fox","x":{nested}}}"#);
        let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(claims);
        format!("e30.{payload}.c2ln")
    };
    let (layers, nested) = deepest(|n| token(n).len() as u64 <= MAX_TOKEN_BYTES);
    let bearer = token(&nested);
    println!("token: {layers} layers, {} bytes", bearer.len());
    // `Err(true)`: refused as JSON.
    let read = on_parse_stack(move || {
        jwt::decode_unverified(bearer.as_bytes())
            .map(|c| (c.account_id, c.scopes))
            .map_err(|e| matches!(e, SyncError::Format(pl_format::ids::FormatError::Json)))
    });
    let claims = (Some("plreader".to_owned()), vec!["sync:fox".to_owned()]);
    assert_eq!(read, by_feature(Ok(claims), Err(true)));
}

#[test]
fn validity_follows_the_tokens_own_life_without_the_refresh_clamp() {
    let claims = |v: serde_json::Value| jwt::decode_unverified(jwt_of(v).as_bytes()).unwrap();
    let brief = claims(json!({"sub": "s", "iat": 0, "exp": 1}));
    assert_eq!(
        (brief.lifetime_ms(), brief.valid_for_ms()),
        (jwt::MIN_LIFETIME_MS, 1_000),
        "the 60 s clamp paces refreshes only"
    );
    assert_eq!(
        claims(json!({"sub": "s", "iat": 5, "exp": 5})).valid_for_ms(),
        0,
        "no life claimed: never served past a failed refresh"
    );
    assert_eq!(
        claims(json!({"sub": "s"})).valid_for_ms(),
        jwt::DEFAULT_LIFETIME_MS
    );
    assert_eq!(
        claims(json!({"sub": "s", "iat": i64::MIN, "exp": i64::MAX})).valid_for_ms(),
        i64::MAX
    );
}

#[test]
fn hostile_numeric_claims_never_overflow() {
    let extreme = jwt::decode_unverified(
        jwt_of(json!({"sub": "s", "iat": i64::MIN, "exp": i64::MAX})).as_bytes(),
    )
    .unwrap();
    assert_eq!(extreme.lifetime_ms(), i64::MAX);
    assert_eq!(extreme.refresh_at_ms(i64::MAX), i64::MAX);
    assert_eq!(extreme.account_info(0).unwrap().expires_ms, i64::MAX);
    let past = jwt::decode_unverified(
        jwt_of(json!({"sub": "s", "iat": i64::MAX, "exp": i64::MIN})).as_bytes(),
    )
    .unwrap();
    assert_eq!(past.lifetime_ms(), jwt::DEFAULT_LIFETIME_MS);
    assert_eq!(past.account_info(0).unwrap().expires_ms, i64::MIN);
}

#[test]
fn a_token_over_the_reply_limit_is_refused_before_decoding() {
    let token = jwt_of(json!({"sub": "s", "scopes": "sync:fox"}));
    let (signed_part, _) = token.rsplit_once('.').unwrap();
    // The signature is never read, so it pads the token to exactly the 64 KiB reply limit.
    let fill = (64 << 10) - signed_part.len() - 1;
    let at_limit = format!("{signed_part}.{}", "A".repeat(fill));
    assert_eq!(at_limit.len(), 64 << 10);
    assert!(
        jwt::decode_unverified(at_limit.as_bytes()).is_ok(),
        "a token at the limit is read"
    );
    let over = format!("{at_limit}A");
    assert!(matches!(
        jwt::decode_unverified(over.as_bytes()),
        Err(SyncError::TooLarge)
    ));
}

#[test]
fn the_product_clock_is_boottime_milliseconds() {
    let first = super::boottime_ms();
    std::thread::sleep(Duration::from_millis(20));
    let second = super::boottime_ms();
    assert!(
        first > 0 && (20..10_000).contains(&(second - first)),
        "{first} then {second}"
    );
}

#[test]
fn account_info_debug_hides_the_account_id() {
    let info = AccountInfo {
        account_id: "synthetic-account-q7".to_owned(),
        scopes: vec!["sync:fox".to_owned()],
        sync15: true,
        level: None,
        expires_ms: 0,
    };
    let text = format!("{info:?}");
    assert!(
        !text.contains("synthetic-account-q7") && text.contains("sync:fox"),
        "{text}"
    );
}

#[test]
fn account_info_debug_shows_server_text_only_as_short_words_and_caps_the_scopes() {
    // Spec §13.3 (B8 review I2): the engine's events carry an `AccountInfo`, so its Debug takes the same filter as
    // the `user token claims` event.
    let mut scopes = vec!["sync:fox".to_owned(), "person@mail.example".to_owned()];
    scopes.extend((0..40).map(|i| format!("s{i}")));
    let info = AccountInfo {
        account_id: "x".to_owned(),
        scopes,
        sync15: true,
        level: Some("Plan for person@mail.example".to_owned()),
        expires_ms: 0,
    };
    let text = format!("{info:?}");
    assert!(
        text.contains(r#"scopes: ["sync:fox", Other, "s0", "#)
            && text.contains(r#""s29"]"#)
            && !text.contains("s30")
            && text.contains("scopes_more: 10")
            && text.contains("level: Some(Other)")
            && !text.contains('@')
            && !text.contains("Plan"),
        "{text}"
    );
}

#[tokio::test]
async fn unpair_deletes_the_keyring_item_and_sends_nothing() {
    let (server, store, auth) = paired().await;
    let fresh = auth_for(&server.uri(), store.clone());
    assert!(
        fresh.has_device_token().await.unwrap(),
        "a fresh Auth finds the paired token in the keyring"
    );
    let before = server.received_requests().await.unwrap().len();
    auth.unpair().await.unwrap();
    assert!(holds_nothing(&store).await, "nothing is stored");
    assert_eq!(server.received_requests().await.unwrap().len(), before);
    assert!(matches!(auth.user_token().await, Err(SyncError::NotPaired)));
    assert!(!auth.has_device_token().await.unwrap());
}

#[tokio::test]
async fn without_a_device_token_nothing_is_requested() {
    let server = MockServer::start().await;
    let auth = auth_for(&server.uri(), Arc::new(MemoryStore::new()));
    assert!(matches!(auth.user_token().await, Err(SyncError::NotPaired)));
    assert_eq!(auth.account().await.unwrap(), None);
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_locked_keyring_keeps_the_pairing_for_the_session() {
    let server = MockServer::start().await;
    mount_pairing(&server, user_jwt("sync:tortoise")).await;
    let auth = auth_for(&server.uri(), Arc::new(LockedStore));
    auth.pair("abcdefgh").await.unwrap();
    advance(9_000_000);
    auth.user_token().await.unwrap();
    assert!(auth.has_device_token().await.unwrap());
}

#[tokio::test]
async fn http_transport_refreshes_through_auth_after_a_401() {
    let (server, store, _) = paired().await;
    let auth = Arc::new(auth_for(&server.uri(), store));
    auth.user_token().await.unwrap();
    Mock::given(path("/sync/v4/root"))
        .respond_with(ResponseTemplate::new(401))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(path("/sync/v4/root"))
        .respond_with(
            ResponseTemplate::new(200).set_body_string(r#"{"generation":0,"schemaVersion":3}"#),
        )
        .mount(&server)
        .await;
    let transport = HttpTransport::new(
        http(),
        ServerKind::rmfakecloud(&server.uri()).unwrap(),
        auth,
    );
    advance(5_000);
    assert_eq!(transport.get_root().await.unwrap().generation, 0);
    assert_eq!(
        hits(&server, "/token/json/2/user/new").await,
        3,
        "pairing, first token for this Auth, one refresh after the 401"
    );
}
