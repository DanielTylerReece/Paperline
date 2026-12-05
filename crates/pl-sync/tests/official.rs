// SPDX-License-Identifier: AGPL-3.0-or-later
//! Official-cloud request routing (Task B8): pairing on the auth host only, reads on the sync host
//! with `rm-filename` on every blob, a schema-4 root, and the cloud-limit input from a pairing. Two
//! wiremock servers on 127.0.0.1 stand in for the auth host and the sync host (plain http is allowed
//! for a loopback override only). Also checks the debug lines the manual checklist
//! (`docs/validation/official-cloud-checklist.md`) reads: numbers, scopes and the root's fields, never
//! an account id, a token or a host.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use pl_format::fixtures::{self, PageSpec};
use pl_format::index::Schema;
use pl_format::json::Parent;
use pl_secrets::memory::MemoryStore;
use pl_store::blobs::BlobCache;
use pl_store::catalogue::StoreHandle;
use pl_store::paths::{AccountKey, Paths};
use pl_sync::auth::Auth;
use pl_sync::http::{Http, HttpConfig};
use pl_sync::mirror::{Mirror, MirrorOutcome};
use pl_sync::server::{ServerKind, cloud_limit_warning};
use pl_sync::transport::{BlobKind, HttpTransport, Transport};
use serde_json::json;
use wiremock::matchers::{header, path, path_regex};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

/// A synthetic user token (built at run time: a literal would trip the secret scanner).
fn jwt_with(claims: serde_json::Value) -> String {
    let enc = |v: serde_json::Value| {
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(serde_json::to_vec(&v).unwrap())
    };
    format!("{}.{}.c2ln", enc(json!({"alg": "HS256"})), enc(claims))
}

fn jwt(scopes: &str, level: &str) -> String {
    jwt_with(
        json!({"sub": "auth0|synthetic", "scopes": scopes, "level": level, "iat": 0, "exp": 4_102_444_800i64}),
    )
}

/// Every test client ignores the proxy environment (controller decision 2026-12-04).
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

/// An auth host answering both token POSTs (the user token is `user_token`) and an empty sync host.
async fn hosts_with(user_token: String) -> (MockServer, MockServer, ServerKind) {
    let auth = MockServer::start().await;
    let sync = MockServer::start().await;
    Mock::given(path("/token/json/2/device/new"))
        .and(header("authorization", "Bearer"))
        .respond_with(ResponseTemplate::new(200).set_body_string("official.device.token"))
        .mount(&auth)
        .await;
    Mock::given(path("/token/json/2/user/new"))
        .respond_with(ResponseTemplate::new(200).set_body_string(user_token))
        .mount(&auth)
        .await;
    let kind = ServerKind::official_with_overrides(Some(&auth.uri()), Some(&sync.uri())).unwrap();
    (auth, sync, kind)
}

async fn hosts(scopes: &str, level: &str) -> (MockServer, MockServer, ServerKind) {
    hosts_with(jwt(scopes, level)).await
}

#[tokio::test]
async fn pairing_goes_to_the_auth_host_only_and_feeds_the_cloud_limit_rule() {
    let (auth_host, sync_host, kind) = hosts("intgr sync:fox", "free").await;
    let auth = Auth::new(
        http(),
        kind.clone(),
        Arc::new(MemoryStore::new()),
        "official".to_owned(),
        uuid::Uuid::nil(),
    );
    let info = auth.pair("abcdefgh").await.unwrap();
    assert!(info.sync15);
    assert!(cloud_limit_warning(&kind, &info));
    let received = auth_host.received_requests().await.unwrap();
    assert_eq!(received.len(), 2);
    assert!(
        received
            .iter()
            .all(|r| r.method.as_str() == "POST" && r.url.path().starts_with("/token/json/2/")),
        "the two token POSTs only"
    );
    assert!(sync_host.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn reads_go_to_the_sync_host_and_every_blob_carries_rm_filename() {
    let (auth_host, sync_host, kind) = hosts("sync:tortoise", "connect").await;
    let docs = vec![
        fixtures::folder(31, "Folder", Parent::Root),
        fixtures::notebook(
            32,
            2,
            &PageSpec {
                strokes: 2,
                points_per_stroke: 4,
                layers: 1,
                text: false,
                template: "Blank",
            },
        ),
    ];
    let mut entries = Vec::new();
    let mut named: Vec<(pl_format::ids::Hash, Vec<u8>, String)> = Vec::new();
    for doc in &docs {
        for (name, bytes) in &doc.files {
            named.push((pl_format::ids::Hash::of(bytes), bytes.clone(), name.clone()));
        }
        let (hash, bytes) = fixtures::doc_index(doc, Schema::V4);
        named.push((hash, bytes, format!("{}.docSchema", doc.id.0.hyphenated())));
        entries.push((
            doc.id,
            hash,
            u32::try_from(doc.files.len()).unwrap(),
            doc.files.iter().map(|(_, b)| b.len() as u64).sum(),
        ));
    }
    let (root, root_bytes) = fixtures::root_index(&entries, Schema::V4);
    named.push((root, root_bytes, "root.docSchema".to_owned()));
    Mock::given(path("/sync/v4/root"))
        .respond_with(ResponseTemplate::new(200).set_body_string(format!(
            r#"{{"generation":1700000000000001,"hash":"{}","schemaVersion":4}}"#,
            root.to_hex()
        )))
        .mount(&sync_host)
        .await;
    for (hash, bytes, name) in &named {
        Mock::given(path(format!("/sync/v3/files/{}", hash.to_hex())))
            .and(header("rm-filename", name.as_str()))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(bytes.clone()))
            .with_priority(1)
            .mount(&sync_host)
            .await;
    }
    // What the official cloud does without the right `rm-filename` (R2 §3.5): any blob GET that matched no
    // mock above fails, so the mirror's success proves every name was sent.
    Mock::given(path_regex("^/sync/v3/files/"))
        .respond_with(
            ResponseTemplate::new(400).set_body_string(r#"{"message":"missing rm-filename"}"#),
        )
        .with_priority(5)
        .mount(&sync_host)
        .await;
    let auth = Arc::new(Auth::new(
        http(),
        kind.clone(),
        Arc::new(MemoryStore::new()),
        "official".to_owned(),
        uuid::Uuid::nil(),
    ));
    let info = auth.pair("abcdefgh").await.unwrap();
    assert!(
        !cloud_limit_warning(&kind, &info),
        "sync:tortoise at level connect"
    );
    let transport = Arc::new(HttpTransport::new(http(), kind.clone(), auth));
    let pointer = transport.get_root().await.unwrap();
    assert_eq!(
        (pointer.schema, pointer.generation),
        (4, 1_700_000_000_000_001)
    );
    transport
        .get_blob(&root, "root.docSchema", BlobKind::Index)
        .await
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let account = Paths::for_tests(dir.path())
        .account_dir(&AccountKey::derive(&kind.origin(), "auth0|synthetic"));
    let store = StoreHandle::open(&account).unwrap();
    let blobs = Arc::new(BlobCache::open(&account.blobs).unwrap());
    let mirror = Mirror::new(
        transport.clone(),
        store.clone(),
        blobs,
        dir.path().join("q"),
    );
    assert_eq!(
        mirror.poll().await.unwrap(),
        MirrorOutcome::Updated {
            docs_changed: 2,
            docs_removed: 0
        }
    );
    mirror.fetch_payload(docs[1].id, &[]).await.unwrap();
    let received: Vec<Request> = sync_host.received_requests().await.unwrap();
    let mut names_sent = std::collections::BTreeSet::new();
    for blob in received
        .iter()
        .filter(|r| r.url.path().starts_with("/sync/v3/files/"))
    {
        let name = blob.headers.get("rm-filename");
        assert!(
            name.is_some(),
            "{} sent without rm-filename",
            blob.url.path()
        );
        names_sent.insert(name.unwrap().to_str().unwrap().to_owned());
    }
    let pages: Vec<&String> = docs[1]
        .files
        .iter()
        .map(|(name, _)| name)
        .filter(|name| name.ends_with(".rm"))
        .collect();
    assert_eq!(pages.len(), 2, "the notebook has two pages");
    for doc in &docs {
        let index = format!("{}.docSchema", doc.id.0.hyphenated());
        assert!(names_sent.contains(&index), "{index} was read");
        assert!(
            names_sent.iter().any(|name| name.ends_with(".metadata")
                && name.starts_with(&doc.id.0.hyphenated().to_string())),
            "its .metadata was read"
        );
    }
    assert!(names_sent.contains("root.docSchema"));
    for page in pages {
        assert!(
            names_sent.contains(page),
            "page {page} was fetched by its name"
        );
    }
    assert!(
        received.iter().all(|r| matches!(r.method.as_str(), "GET")),
        "nothing but GET reaches the sync host"
    );
    assert!(
        auth_host
            .received_requests()
            .await
            .unwrap()
            .iter()
            .all(|r| r.url.path().starts_with("/token/json/2/")),
        "reads never go to the auth host"
    );
}

// --- The debug lines the manual checklist reads (rows on token claims, the root pointer) ---

/// The `pl_sync` events of the test's own thread as `LEVEL field=value …` lines (pl-sync has no tracing-subscriber;
/// the same minimal subscriber as the mirror and notify unit tests). `#[tokio::test]` runs on that thread.
#[derive(Clone, Default)]
struct Logs(Arc<Mutex<Vec<String>>>);

impl Logs {
    /// Every line whose message is `message`.
    fn named(&self, message: &str) -> Vec<String> {
        let needle = format!(" message={message}");
        self.0
            .lock()
            .unwrap()
            .iter()
            .filter(|line| line.contains(&needle))
            .cloned()
            .collect()
    }

    fn all(&self) -> Vec<String> {
        self.0.lock().unwrap().clone()
    }
}

impl tracing::Subscriber for Logs {
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        use std::fmt::Write as _;
        // Paperline's own lines only: hyper's TRACE lines name the host (the product's log filter keeps
        // those crates quiet, E1/F3).
        if !event.metadata().target().starts_with("pl_sync") {
            return;
        }
        let mut line = event.metadata().level().to_string();
        event.record(
            &mut |field: &tracing::field::Field, value: &dyn std::fmt::Debug| {
                let _ = write!(line, " {}={value:?}", field.name());
            },
        );
        self.0.lock().unwrap().push(line);
    }
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
}

/// No line holds the account id, a token, a host, a URL or an e-mail-like value.
fn assert_clean(logs: &Logs, token: &str) {
    for line in logs.all() {
        assert!(
            !line.contains("synthetic")
                && !line.contains("official.device.token")
                && !line.contains(token)
                && !line.contains("c2ln")
                && !line.contains("127.0.0.1")
                && !line.contains("http")
                && !line.contains('@'),
            "no account id, token, host, URL or e-mail in any line: {line}"
        );
    }
}

/// Pairs with an auth host that hands out `token`; returns the one `user token claims` line.
async fn claims_line(logs: &Logs, token: &str) -> String {
    let (_auth_host, _sync_host, kind) = hosts_with(token.to_owned()).await;
    let auth = Auth::new(
        http(),
        kind,
        Arc::new(MemoryStore::new()),
        "official".to_owned(),
        uuid::Uuid::nil(),
    );
    auth.pair("abcdefgh").await.unwrap();
    let lines = logs.named("user token claims");
    assert_eq!(lines.len(), 1, "{lines:?}");
    lines.into_iter().next().unwrap()
}

#[tokio::test]
async fn the_user_token_line_records_lifetime_scopes_level_and_region() {
    let logs = Logs::default();
    let _capture = tracing::subscriber::set_default(logs.clone());
    let token = jwt_with(json!({
        "sub": "auth0|synthetic", "scopes": "intgr docedit sync:fox hwcmail:-1", "level": "free", "tectonic": "eu",
        "iat": 1_700_000_000i64, "exp": 1_700_003_600i64,
    }));
    let line = claims_line(&logs, &token).await;
    for expected in [
        "DEBUG",
        "exp_minus_iat_s=Some(3600)",
        "refresh_in_ms=2880000",
        "expires_ms=1700003600000",
        "sync15=true",
        r#"level=Some("free")"#,
        r#"tectonic=Some("eu")"#,
        r#"scopes=["intgr", "docedit", "sync:fox", "hwcmail:-1"]"#,
        "scopes_more=0",
    ] {
        assert!(line.contains(expected), "{expected} in {line}");
    }
    assert!(
        !line.contains("info=") && !line.contains("AccountInfo"),
        "field by field, never the whole AccountInfo: {line}"
    );
    assert_clean(&logs, &token);
}

#[tokio::test]
async fn server_chosen_text_never_reaches_the_claims_line() {
    // Spec §13.3: log calls take ids and enums. A claim is logged only as a word of 1-32 characters of
    // `[A-Za-z0-9:_-]`, else `Other`; at most 32 scopes are listed and the rest only counted.
    let logs = Logs::default();
    let _capture = tracing::subscriber::set_default(logs.clone());
    let long = "s".repeat(33);
    let mut scopes = vec![
        "sync:fox".to_owned(),
        "person@mail.example".to_owned(),
        "path/to".to_owned(),
        long.clone(),
        "bell\u{7}x".to_owned(),
        "dotted.name".to_owned(),
    ];
    scopes.extend((0..34).map(|i| format!("scope{i}")));
    let token = jwt_with(json!({
        "sub": "auth0|synthetic", "scopes": scopes.join(" "),
        "level": "Customer 4711 <person@mail.example>", "tectonic": "e\nu west",
        "iat": 1_700_000_000i64, "exp": 1_700_003_600i64,
    }));
    let line = claims_line(&logs, &token).await;
    for expected in [
        "level=Some(Other)",
        "tectonic=Some(Other)",
        r#"scopes=["sync:fox", Other, Other, Other, Other, Other, "scope0", "#,
        r#""scope25"]"#,
        "scopes_more=8",
    ] {
        assert!(line.contains(expected), "{expected} in {line}");
    }
    assert!(
        !line.contains("scope26"),
        "the 33rd scope is only counted: {line}"
    );
    for leaked in [
        "person",
        "mail.example",
        "Customer",
        "4711",
        "path/to",
        long.as_str(),
        "bell",
        "\u{7}",
        "\\u{7}",
        "dotted",
        "west",
        "e\\nu",
    ] {
        assert!(!line.contains(leaked), "{leaked:?} leaked into {line}");
    }
    assert_clean(&logs, &token);
}

#[tokio::test]
async fn a_token_without_exp_and_iat_says_so() {
    let logs = Logs::default();
    let _capture = tracing::subscriber::set_default(logs.clone());
    let token = jwt_with(json!({"sub": "auth0|synthetic", "scopes": "sync:hare"}));
    let line = claims_line(&logs, &token).await;
    assert!(
        line.contains("exp_minus_iat_s=None")
            && line.contains("refresh_in_ms=2880000")
            && line.contains("tectonic=None")
            && line.contains("level=None"),
        "no exp/iat: the 1 h default lifetime, refreshed at 80 %: {line}"
    );
    assert_clean(&logs, &token);
}

#[tokio::test]
async fn the_root_pointer_line_records_schema_generation_and_deleted_immutable_action() {
    let logs = Logs::default();
    let _capture = tracing::subscriber::set_default(logs.clone());
    let token = jwt("sync:tortoise", "connect");
    let (_auth_host, sync_host, kind) = hosts_with(token.clone()).await;
    let hash = "ab".repeat(32);
    let with = |generation: u64, action: &str| {
        format!(
            r#"{{"generation":{generation},"hash":"{hash}","schemaVersion":4,"deletedImmutableAction":{action}}}"#
        )
    };
    // One reply each, in this order (a used-up mock steps aside for the next priority).
    let replies = [
        with(1_800_000_000_000_002, r#""Rollback""#),
        format!(r#"{{"generation":1800000000000003,"hash":"{hash}","schemaVersion":3}}"#),
        with(7, "null"),
        with(8, r#""Roll\nback http://h""#),
        with(9, r#"{"a":1}"#),
        with(10, &format!(r#""{}""#, "A".repeat(33))),
        with(11, &format!(r#""{}""#, "B".repeat(32))),
        with(12, r#""""#),
        with(13, r#""Rollbäck""#),
        with(14, "3"),
    ];
    for (priority, body) in (1u8..).zip(&replies) {
        Mock::given(path("/sync/v4/root"))
            .respond_with(ResponseTemplate::new(200).set_body_string(body.clone()))
            .up_to_n_times(1)
            .with_priority(priority)
            .mount(&sync_host)
            .await;
    }
    let auth = Arc::new(Auth::new(
        http(),
        kind.clone(),
        Arc::new(MemoryStore::new()),
        "official".to_owned(),
        uuid::Uuid::nil(),
    ));
    auth.pair("abcdefgh").await.unwrap();
    let transport = HttpTransport::new(http(), kind, auth);
    for _ in &replies {
        transport.get_root().await.unwrap();
    }
    let lines = logs.named("root pointer");
    assert_eq!(lines.len(), replies.len(), "{lines:?}");
    let longest = format!(r#"deleted_immutable_action=Word("{}")"#, "B".repeat(32));
    for (line, expected) in lines.iter().zip([
        r#"schema=4 generation=1800000000000002 empty=false deleted_immutable_action=Word("Rollback")"#,
        "schema=3 generation=1800000000000003 empty=false deleted_immutable_action=Absent",
        "deleted_immutable_action=Null",
        "deleted_immutable_action=Other",
        "deleted_immutable_action=Other",
        "deleted_immutable_action=Other",
        longest.as_str(),
        "deleted_immutable_action=Other",
        "deleted_immutable_action=Other",
        "deleted_immutable_action=Other",
    ]) {
        assert!(
            line.starts_with("DEBUG") && line.contains(expected),
            "{expected} in {line}"
        );
    }
    assert_clean(&logs, &token);
}
