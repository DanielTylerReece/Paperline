// SPDX-License-Identifier: AGPL-3.0-or-later
//! Tests for the transport (Task B2): verification, retry, 401 refresh, streaming, the CPU
//! hand-off and the in-memory fake.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use bytes::Bytes;
use pl_format::fixtures::{self, PageSpec};
use pl_format::ids::Hash;
use pl_format::index::{Index, Schema, crc32c_header};
use pl_format::json::Parent;
use pl_secrets::secret::Secret;
use pl_secrets::store::BoxFuture;
use pl_store::blobs::BlobCache;
use wiremock::matchers::{header, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::{
    BlobKind, CpuHandoff, FakeFault, FakeTransport, HttpTransport, RootPointer, TokenSource,
    Transport, retry_once,
};
use crate::error::SyncError;
use crate::http::{Http, HttpConfig, Limits};
use crate::server::ServerKind;

/// Hands out `t1`, `t2`, … ; `refresh` moves to the next one.
struct Tokens(AtomicU32);

impl TokenSource for Tokens {
    fn bearer(&self) -> BoxFuture<'_, Result<Secret, SyncError>> {
        let n = self.0.load(Ordering::SeqCst);
        Box::pin(async move { Ok(Secret::new(format!("t{n}").into_bytes())) })
    }
    fn refresh(&self) -> BoxFuture<'_, Result<Secret, SyncError>> {
        let n = self.0.fetch_add(1, Ordering::SeqCst) + 1;
        Box::pin(async move { Ok(Secret::new(format!("t{n}").into_bytes())) })
    }
}

fn transport(server: &MockServer) -> (HttpTransport, Arc<Tokens>) {
    let http = Arc::new(
        Http::new_without_proxy(&HttpConfig {
            user_agent: "Paperline/0.0.0 (Linux)".to_owned(),
            extra_ca_pem: None,
            timeout: Duration::from_secs(5),
        })
        .unwrap(),
    );
    let tokens = Arc::new(Tokens(AtomicU32::new(1)));
    let kind = ServerKind::rmfakecloud(&server.uri()).unwrap();
    (
        HttpTransport::with_tokens(http, kind, tokens.clone()),
        tokens,
    )
}

fn blob_path(h: &Hash) -> String {
    format!("/sync/v3/files/{}", h.to_hex())
}

fn ok_blob(bytes: &[u8]) -> ResponseTemplate {
    ResponseTemplate::new(200)
        .set_body_bytes(bytes.to_vec())
        .insert_header("x-goog-hash", crc32c_header(bytes).as_str())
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

#[tokio::test]
async fn get_root_parses_the_pointer_and_checks_the_crc() {
    let server = MockServer::start().await;
    let h = Hash::of(b"root");
    let body = format!(
        r#"{{"generation":2,"hash":"{}","schemaVersion":3}}"#,
        h.to_hex()
    );
    Mock::given(path("/sync/v4/root"))
        .respond_with(ok_blob(body.as_bytes()))
        .mount(&server)
        .await;
    let (t, _) = transport(&server);
    assert_eq!(
        t.get_root().await.unwrap(),
        RootPointer {
            hash: Some(h),
            generation: 2,
            schema: 3
        }
    );
}

#[tokio::test]
async fn a_bad_root_crc_is_retried_once_then_reported() {
    let server = MockServer::start().await;
    Mock::given(path("/sync/v4/root"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string(r#"{"generation":0,"schemaVersion":3}"#)
                .insert_header("x-goog-hash", "crc32c=AAAAAA=="),
        )
        .mount(&server)
        .await;
    let (t, _) = transport(&server);
    assert!(matches!(t.get_root().await, Err(SyncError::CrcMismatch)));
    assert_eq!(hits(&server, "/sync/v4/root").await, 2);
}

#[tokio::test]
async fn an_empty_account_has_no_hash() {
    let server = MockServer::start().await;
    Mock::given(path("/sync/v4/root"))
        .respond_with(
            ResponseTemplate::new(200).set_body_string(r#"{"generation":0,"schemaVersion":3}"#),
        )
        .mount(&server)
        .await;
    let (t, _) = transport(&server);
    assert_eq!(
        t.get_root().await.unwrap(),
        RootPointer {
            hash: None,
            generation: 0,
            schema: 3
        }
    );
}

#[test]
fn root_pointer_rules() {
    use super::verify::parse_root;
    assert_eq!(
        parse_root(br#"{"generation":0,"hash":"","schemaVersion":3}"#)
            .unwrap()
            .hash,
        None
    );
    assert!(
        matches!(
            parse_root(br#"{"generation":5,"schemaVersion":3}"#),
            Err(SyncError::Format(_))
        ),
        "no hash but generation 5"
    );
    let short = format!(r#"{{"generation":1,"hash":"{}"}}"#, "a".repeat(63));
    assert!(
        matches!(parse_root(short.as_bytes()), Err(SyncError::Format(_))),
        "hash must be 64 hex"
    );
    assert!(matches!(
        parse_root(br#"{"generation":"1"}"#),
        Err(SyncError::Format(_))
    ));
    assert_eq!(parse_root(br#"{"generation":1500000000000000,"hash":"0000000000000000000000000000000000000000000000000000000000000000"}"#).unwrap().schema, 3, "a missing schemaVersion reads as 3");
}

/// RUSTSEC-2026-0650 (`crate::raw_value_trigger`): the deepest nesting a root reply within `MAX_ROOT_JSON` can
/// carry, read by both of its parses on a product thread's stack. `parse_root` is typed and skips the unknown key
/// without building a `Value`, so it reads the pointer either way; `deleted_immutable_action` reads a `Value`: the
/// key is plain data here, and with serde_json's `raw_value` feature on, 1.0.157 refuses the reply (`Other`).
#[test]
fn rustsec_2026_0650_nested_raw_values_in_a_root_reply_return_cleanly() {
    use super::MAX_ROOT_JSON;
    use super::verify::{ImmutableAction, deleted_immutable_action, parse_root};
    use crate::raw_value_trigger::{by_feature, deepest, on_parse_stack, ran_in_child};
    if ran_in_child(
        "transport::tests::rustsec_2026_0650_nested_raw_values_in_a_root_reply_return_cleanly",
    ) {
        return;
    }
    let hash = "ab".repeat(32);
    let reply = |nested: &str| {
        format!(
            r#"{{"generation":7,"hash":"{hash}","schemaVersion":4,"deletedImmutableAction":"None","x":{nested}}}"#
        )
    };
    let (layers, nested) = deepest(|n| reply(n).len() as u64 <= MAX_ROOT_JSON);
    let body = reply(&nested);
    println!("root reply: {layers} layers, {} bytes", body.len());
    let (pointer, action) = on_parse_stack(move || {
        (
            parse_root(body.as_bytes()).map(|p| (p.generation, p.schema)),
            deleted_immutable_action(body.as_bytes()),
        )
    });
    assert_eq!(pointer.unwrap(), (7, 4));
    assert_eq!(
        action,
        by_feature(
            ImmutableAction::Word("None".to_owned()),
            ImmutableAction::Other
        )
    );
}

#[tokio::test]
async fn a_file_blob_is_verified_and_sent_with_rm_filename() {
    let server = MockServer::start().await;
    let bytes = b"{\"fileType\":\"pdf\"}".to_vec();
    let h = Hash::of(&bytes);
    Mock::given(path(blob_path(&h)))
        .and(header("rm-filename", "x.content"))
        .respond_with(ok_blob(&bytes))
        .mount(&server)
        .await;
    let (t, _) = transport(&server);
    let blob = t.get_blob(&h, "x.content", BlobKind::File).await.unwrap();
    assert_eq!((blob.hash, &blob.bytes[..]), (h, &bytes[..]));
}

#[tokio::test]
async fn wrong_bytes_are_retried_once_then_hash_mismatch() {
    let server = MockServer::start().await;
    let h = Hash::of(b"right");
    Mock::given(path(blob_path(&h)))
        .respond_with(ok_blob(b"wrong"))
        .mount(&server)
        .await;
    let (t, _) = transport(&server);
    assert!(matches!(
        t.get_blob(&h, "f", BlobKind::File).await,
        Err(SyncError::HashMismatch)
    ));
    assert_eq!(hits(&server, &blob_path(&h)).await, 2);
}

#[tokio::test]
async fn one_bad_attempt_then_a_good_one_succeeds() {
    let server = MockServer::start().await;
    let h = Hash::of(b"right");
    Mock::given(path(blob_path(&h)))
        .respond_with(ok_blob(b"wrong"))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(path(blob_path(&h)))
        .respond_with(ok_blob(b"right"))
        .mount(&server)
        .await;
    let (t, _) = transport(&server);
    assert_eq!(
        &t.get_blob(&h, "f", BlobKind::File).await.unwrap().bytes[..],
        b"right"
    );
}

#[tokio::test]
async fn indexes_verify_by_either_algorithm() {
    let server = MockServer::start().await;
    let doc = fixtures::folder(3, "Test", Parent::Root);
    let (v3, v3_bytes) = fixtures::doc_index(&doc, Schema::V3);
    let (v4, v4_bytes) = fixtures::doc_index(&doc, Schema::V4);
    assert_ne!(
        v3,
        Hash::of(&v3_bytes),
        "a v3 index is named by hash-of-hashes, not by its bytes"
    );
    Mock::given(path(blob_path(&v3)))
        .respond_with(ok_blob(&v3_bytes))
        .mount(&server)
        .await;
    Mock::given(path(blob_path(&v4)))
        .respond_with(ok_blob(&v4_bytes))
        .mount(&server)
        .await;
    let (t, _) = transport(&server);
    t.get_blob(&v3, "d.docSchema", BlobKind::Index)
        .await
        .unwrap();
    t.get_blob(&v4, "d.docSchema", BlobKind::Index)
        .await
        .unwrap();
    assert!(
        matches!(
            t.get_blob(&v3, "d.docSchema", BlobKind::File).await,
            Err(SyncError::HashMismatch)
        ),
        "File kind never accepts hash-of-hashes"
    );
}

/// A root pointer for an empty account that reports `schemaVersion`.
async fn root_reporting(server: &MockServer, schema: u8) {
    let body = format!(r#"{{"generation":0,"schemaVersion":{schema}}}"#);
    Mock::given(path("/sync/v4/root"))
        .respond_with(ok_blob(body.as_bytes()))
        .mount(server)
        .await;
}

/// A v4-headed document index served under its hash of hashes instead of its SHA-256.
fn v4_index_named_by_hash_of_hashes() -> (Hash, Vec<u8>) {
    let doc = fixtures::folder(4, "Strict", Parent::Root);
    let (_, bytes) = fixtures::doc_index(&doc, Schema::V4);
    let name = Index::parse(&bytes).unwrap().name(Schema::V3);
    assert_ne!(name, Hash::of(&bytes));
    (name, bytes)
}

#[tokio::test]
async fn a_schema_4_server_refuses_a_v4_index_named_by_hash_of_hashes() {
    let server = MockServer::start().await;
    root_reporting(&server, 4).await;
    let (name, bytes) = v4_index_named_by_hash_of_hashes();
    Mock::given(path(blob_path(&name)))
        .respond_with(ok_blob(&bytes))
        .mount(&server)
        .await;
    let (t, _) = transport(&server);
    t.get_root().await.unwrap();
    assert!(
        matches!(
            t.get_blob(&name, "d.docSchema", BlobKind::Index).await,
            Err(SyncError::HashMismatch)
        ),
        "v4 indexes need SHA-256 names on a schema 4 server"
    );
    assert_eq!(
        hits(&server, &blob_path(&name)).await,
        2,
        "retried once, like any failed verification"
    );
}

#[tokio::test]
async fn a_schema_3_server_accepts_a_v4_index_named_by_hash_of_hashes() {
    let server = MockServer::start().await;
    root_reporting(&server, 3).await;
    let (name, bytes) = v4_index_named_by_hash_of_hashes();
    Mock::given(path(blob_path(&name)))
        .respond_with(ok_blob(&bytes))
        .mount(&server)
        .await;
    let (t, _) = transport(&server);
    t.get_root().await.unwrap();
    t.get_blob(&name, "d.docSchema", BlobKind::Index)
        .await
        .unwrap();
}

#[tokio::test]
async fn an_index_that_does_not_parse_is_a_retried_hash_mismatch() {
    let server = MockServer::start().await;
    let bytes = b"3\nthis is not an index line\n".to_vec();
    let name = Hash::of(&bytes);
    Mock::given(path(blob_path(&name)))
        .respond_with(ok_blob(&bytes))
        .mount(&server)
        .await;
    let (t, _) = transport(&server);
    assert!(matches!(
        t.get_blob(&name, "d.docSchema", BlobKind::Index).await,
        Err(SyncError::HashMismatch)
    ));
    assert_eq!(hits(&server, &blob_path(&name)).await, 2);
}

#[tokio::test]
async fn a_404_is_returned_without_retry() {
    let server = MockServer::start().await;
    let h = Hash::of(b"gone");
    Mock::given(path(blob_path(&h)))
        .respond_with(ResponseTemplate::new(404))
        .mount(&server)
        .await;
    let (t, _) = transport(&server);
    assert!(matches!(
        t.get_blob(&h, "f", BlobKind::File).await,
        Err(SyncError::Status(404))
    ));
    assert_eq!(hits(&server, &blob_path(&h)).await, 1);
}

#[tokio::test]
async fn a_429_is_too_many_requests_with_its_wait_and_is_not_retried() {
    let server = MockServer::start().await;
    Mock::given(path("/sync/v4/root"))
        .respond_with(ResponseTemplate::new(429).insert_header("retry-after", "30"))
        .mount(&server)
        .await;
    let busy = Hash::of(b"busy");
    Mock::given(path(blob_path(&busy)))
        .respond_with(ResponseTemplate::new(429).insert_header("retry-after", "soon"))
        .mount(&server)
        .await;
    let slow = Hash::of(b"slow");
    Mock::given(path(blob_path(&slow)))
        .respond_with(ResponseTemplate::new(429).insert_header("retry-after", "86400"))
        .mount(&server)
        .await;
    let (t, _) = transport(&server);
    assert!(
        matches!(
            t.get_root().await,
            Err(SyncError::TooManyRequests {
                retry_after_s: Some(30)
            })
        ),
        "header present"
    );
    assert_eq!(
        hits(&server, "/sync/v4/root").await,
        1,
        "not retried by the transport"
    );
    assert!(
        matches!(
            t.get_blob(&busy, "f", BlobKind::File).await,
            Err(SyncError::TooManyRequests {
                retry_after_s: None
            })
        ),
        "garbage header"
    );
    let dir = tempfile::tempdir().unwrap();
    let cache = BlobCache::open(dir.path()).unwrap();
    assert!(
        matches!(
            t.get_blob_to_cache(&slow, "s.pdf", &cache).await,
            Err(SyncError::TooManyRequests {
                retry_after_s: Some(3600)
            })
        ),
        "over the clamp, streamed"
    );
}

#[tokio::test]
async fn a_401_refreshes_once_and_retries_with_the_new_token() {
    let server = MockServer::start().await;
    let body = br#"{"generation":0,"schemaVersion":3}"#;
    Mock::given(path("/sync/v4/root"))
        .and(header("authorization", "Bearer t1"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&server)
        .await;
    Mock::given(path("/sync/v4/root"))
        .and(header("authorization", "Bearer t2"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(&body[..]))
        .mount(&server)
        .await;
    let (t, tokens) = transport(&server);
    assert_eq!(t.get_root().await.unwrap().generation, 0);
    assert_eq!(tokens.0.load(Ordering::SeqCst), 2, "exactly one refresh");
}

#[tokio::test]
async fn a_second_401_is_unauthorized() {
    let server = MockServer::start().await;
    Mock::given(path("/sync/v4/root"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&server)
        .await;
    let (t, _) = transport(&server);
    assert!(matches!(t.get_root().await, Err(SyncError::Unauthorized)));
}

#[tokio::test]
async fn payloads_stream_into_the_cache_verified() {
    let server = MockServer::start().await;
    let payload: Vec<u8> = (0..300_000u32).map(|i| (i * 31 % 251) as u8).collect();
    let h = Hash::of(&payload);
    Mock::given(path(blob_path(&h)))
        .and(header("rm-filename", "d.pdf"))
        .respond_with(ok_blob(&payload))
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let cache = BlobCache::open(dir.path()).unwrap();
    let (t, _) = transport(&server);
    assert_eq!(
        t.get_blob_to_cache(&h, "d.pdf", &cache).await.unwrap(),
        300_000
    );
    assert!(cache.contains(&h));
    assert_eq!(
        t.get_blob_to_cache(&h, "d.pdf", &cache).await.unwrap(),
        0,
        "already cached: no request"
    );
    assert_eq!(hits(&server, &blob_path(&h)).await, 1);
}

#[tokio::test]
async fn a_streamed_crc_or_hash_mismatch_leaves_nothing_in_the_cache() {
    let server = MockServer::start().await;
    let good = Hash::of(b"payload-a");
    let bad_crc = ResponseTemplate::new(200)
        .set_body_bytes(&b"payload-a"[..])
        .insert_header("x-goog-hash", "crc32c=AAAAAA==");
    Mock::given(path(blob_path(&good)))
        .respond_with(bad_crc)
        .mount(&server)
        .await;
    let wrong = Hash::of(b"payload-b");
    Mock::given(path(blob_path(&wrong)))
        .respond_with(ok_blob(b"something else"))
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let cache = BlobCache::open(dir.path()).unwrap();
    let (t, _) = transport(&server);
    assert!(matches!(
        t.get_blob_to_cache(&good, "a.pdf", &cache).await,
        Err(SyncError::CrcMismatch)
    ));
    assert!(matches!(
        t.get_blob_to_cache(&wrong, "b.pdf", &cache).await,
        Err(SyncError::HashMismatch)
    ));
    assert!(!cache.contains(&good) && !cache.contains(&wrong));
    assert_eq!(hits(&server, &blob_path(&good)).await, 2, "retried once");
}

#[tokio::test]
async fn cpu_jobs_run_on_the_given_pool_and_inline_jobs_on_the_caller() {
    let pool = Arc::new(
        rayon::ThreadPoolBuilder::new()
            .num_threads(1)
            .thread_name(|_| "pl-cpu-test".to_owned())
            .build()
            .unwrap(),
    );
    let cpu = CpuHandoff::new(pool, 2);
    let name = cpu
        .run(|| std::thread::current().name().map(str::to_owned))
        .await
        .unwrap();
    assert_eq!(name.as_deref(), Some("pl-cpu-test"));
    let caller = std::thread::current().id();
    assert!(
        CpuHandoff::inline()
            .run(move || std::thread::current().id() == caller)
            .await
            .unwrap()
    );
    let results = futures_util::future::join_all((0..16u32).map(|i| cpu.run(move || i * 2))).await;
    assert_eq!(results.into_iter().map(Result::unwrap).sum::<u32>(), 240);
}

#[tokio::test]
async fn a_panicking_cpu_job_is_an_error_not_an_abort() {
    let pool = Arc::new(
        rayon::ThreadPoolBuilder::new()
            .num_threads(1)
            .build()
            .unwrap(),
    );
    let cpu = CpuHandoff::new(pool, 2);
    assert!(matches!(
        cpu.run(|| -> u8 { panic!("synthetic panic in a CPU job") })
            .await,
        Err(SyncError::Format(_))
    ));
    assert_eq!(
        cpu.run(|| 7u8).await.unwrap(),
        7,
        "the pool still works afterwards"
    );
    assert!(matches!(
        CpuHandoff::inline()
            .run(|| -> u8 { panic!("synthetic panic inline") })
            .await,
        Err(SyncError::Format(_))
    ));
}

#[tokio::test]
async fn retry_once_retries_only_transient_failures() {
    let calls = AtomicU32::new(0);
    let result: Result<u8, SyncError> = retry_once(|| async {
        if calls.fetch_add(1, Ordering::SeqCst) == 0 {
            Err(SyncError::Network)
        } else {
            Ok(1)
        }
    })
    .await;
    assert_eq!((result.unwrap(), calls.load(Ordering::SeqCst)), (1, 2));
    let calls = AtomicU32::new(0);
    let result: Result<u8, SyncError> = retry_once(|| async {
        calls.fetch_add(1, Ordering::SeqCst);
        Err(SyncError::Status(500))
    })
    .await;
    assert!(matches!(result, Err(SyncError::Status(500))));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn the_fake_serves_an_installed_library_with_faults_and_a_log() {
    let docs = vec![
        fixtures::folder(1, "A", Parent::Root),
        fixtures::notebook(
            2,
            2,
            &PageSpec {
                strokes: 1,
                points_per_stroke: 2,
                layers: 1,
                text: false,
                template: "Blank",
            },
        ),
    ];
    let fake = FakeTransport::new();
    assert_eq!(
        fake.get_root().await.unwrap(),
        RootPointer {
            hash: None,
            generation: 0,
            schema: 3
        }
    );
    let root = fake.install(&docs, Schema::V3);
    assert_eq!(
        fake.get_root().await.unwrap(),
        RootPointer {
            hash: Some(root),
            generation: 1,
            schema: 3
        }
    );
    fake.get_blob(&root, "root.docSchema", BlobKind::Index)
        .await
        .unwrap();
    let file = fake.insert_blob(b"bytes".to_vec());
    fake.fault(file, FakeFault::WrongBytes);
    assert!(matches!(
        fake.get_blob(&file, "x", BlobKind::File).await,
        Err(SyncError::HashMismatch)
    ));
    fake.fault(file, FakeFault::Missing);
    assert!(matches!(
        fake.get_blob(&file, "x", BlobKind::File).await,
        Err(SyncError::Status(404))
    ));
    fake.fault(file, FakeFault::TooManyRequests(Some(30)));
    assert!(matches!(
        fake.get_blob(&file, "x", BlobKind::File).await,
        Err(SyncError::TooManyRequests {
            retry_after_s: Some(30)
        })
    ));
    fake.fail_next_roots(&[503]);
    assert!(matches!(fake.get_root().await, Err(SyncError::Status(503))));
    assert_eq!(fake.requests().len(), 7);
    fake.clear_requests();
    assert!(fake.requests().is_empty());
}

#[tokio::test]
async fn the_fake_reports_its_peak_concurrency() {
    let fake = Arc::new(FakeTransport::new().with_latency(Duration::from_millis(50)));
    let h = fake.insert_blob(b"x".to_vec());
    let jobs: Vec<_> = (0..4)
        .map(|_| {
            let f = fake.clone();
            tokio::spawn(async move { f.get_blob(&h, "x", BlobKind::File).await.map(|b| b.bytes) })
        })
        .collect();
    for job in jobs {
        assert_eq!(job.await.unwrap().unwrap(), Bytes::from_static(b"x"));
    }
    assert_eq!(fake.peak_in_flight(), 4);
}

#[tokio::test]
async fn the_official_cloud_refuses_a_v4_index_named_by_hash_of_hashes_before_any_root() {
    let server = MockServer::start().await;
    let (name, bytes) = v4_index_named_by_hash_of_hashes();
    Mock::given(path(blob_path(&name)))
        .respond_with(ok_blob(&bytes))
        .mount(&server)
        .await;
    let http = Arc::new(
        Http::new_without_proxy(&HttpConfig {
            user_agent: "Paperline/0.0.0 (Linux)".to_owned(),
            extra_ca_pem: None,
            timeout: Duration::from_secs(5),
        })
        .unwrap(),
    );
    let base = url::Url::parse(&server.uri()).unwrap();
    let official = ServerKind::Official {
        auth: base.clone(),
        sync: base,
    };
    let t = HttpTransport::with_tokens(http, official, Arc::new(Tokens(AtomicU32::new(1))));
    assert!(matches!(
        t.get_blob(&name, "d.docSchema", BlobKind::Index).await,
        Err(SyncError::HashMismatch)
    ));
}

#[tokio::test]
async fn a_file_blob_over_16_mib_is_refused_unread_while_an_index_may_be_larger() {
    let server = MockServer::start().await;
    let h = Hash::of(b"large");
    Mock::given(path(blob_path(&h)))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(vec![b'3'; (16 << 20) + 1]))
        .mount(&server)
        .await;
    let (t, _) = transport(&server);
    assert!(
        matches!(
            t.get_blob(&h, "x.content", BlobKind::File).await,
            Err(SyncError::TooLarge)
        ),
        ".metadata and .content stop at 16 MiB"
    );
    assert_eq!(
        hits(&server, &blob_path(&h)).await,
        1,
        "too large is not retried"
    );
    // The same reply read as an index passes the size check and fails only verification.
    assert!(matches!(
        t.get_blob(&h, "d.docSchema", BlobKind::Index).await,
        Err(SyncError::HashMismatch)
    ));
}

#[tokio::test]
async fn a_payload_declaring_more_than_2_gib_is_refused_before_its_body_is_read() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/", listener.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut seen = Vec::new();
                let mut buf = [0u8; 1024];
                while !seen.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut buf).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => seen.extend_from_slice(&buf[..n]),
                    }
                }
                // Headers only: the 3 GiB body never comes, so a reader would hang or fail on a short read.
                let _ = stream
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 3221225472\r\n\r\n")
                    .await;
                tokio::time::sleep(Duration::from_secs(2)).await;
            });
        }
    });
    let http = Arc::new(
        Http::new_without_proxy(&HttpConfig {
            user_agent: "Paperline/0.0.0 (Linux)".to_owned(),
            extra_ca_pem: None,
            timeout: Duration::from_secs(5),
        })
        .unwrap(),
    );
    let t = HttpTransport::with_tokens(
        http,
        ServerKind::rmfakecloud(&base).unwrap(),
        Arc::new(Tokens(AtomicU32::new(1))),
    );
    let dir = tempfile::tempdir().unwrap();
    let cache = BlobCache::open(dir.path()).unwrap();
    let h = Hash::of(b"huge");
    assert!(matches!(
        t.get_blob_to_cache(&h, "huge.pdf", &cache).await,
        Err(SyncError::TooLarge)
    ));
    assert!(!cache.contains(&h));
}

#[tokio::test]
async fn the_hand_off_admits_at_most_depth_jobs_at_once() {
    use std::sync::{Condvar, Mutex};
    use std::time::Instant;
    for (depth, admitted) in [(2usize, 2u32), (3, 3)] {
        let pool = Arc::new(
            rayon::ThreadPoolBuilder::new()
                .num_threads(4)
                .build()
                .unwrap(),
        );
        let cpu = CpuHandoff::new(pool, depth);
        let started = Arc::new(AtomicU32::new(0));
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let jobs: Vec<_> = (0..3)
            .map(|_| {
                let (cpu, started, gate) = (cpu.clone(), started.clone(), gate.clone());
                tokio::spawn(async move {
                    cpu.run(move || {
                        started.fetch_add(1, Ordering::SeqCst);
                        let (open, wake) = &*gate;
                        let mut open = open.lock().unwrap();
                        while !*open {
                            open = wake.wait(open).unwrap();
                        }
                    })
                    .await
                })
            })
            .collect();
        let deadline = Instant::now() + Duration::from_secs(10);
        while started.load(Ordering::SeqCst) < admitted && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        // Give a job beyond the bound every chance to start before counting.
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(started.load(Ordering::SeqCst), admitted, "depth {depth}");
        *gate.0.lock().unwrap() = true;
        gate.1.notify_all();
        for job in jobs {
            job.await.unwrap().unwrap();
        }
        assert_eq!(started.load(Ordering::SeqCst), 3);
    }
}

#[tokio::test]
async fn a_streamed_401_refreshes_once_and_retries_with_the_new_token() {
    let server = MockServer::start().await;
    let payload = b"streamed payload".to_vec();
    let h = Hash::of(&payload);
    Mock::given(path(blob_path(&h)))
        .and(header("authorization", "Bearer t1"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&server)
        .await;
    Mock::given(path(blob_path(&h)))
        .and(header("authorization", "Bearer t2"))
        .respond_with(ok_blob(&payload))
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let cache = BlobCache::open(dir.path()).unwrap();
    let (t, tokens) = transport(&server);
    assert_eq!(
        t.get_blob_to_cache(&h, "s.pdf", &cache).await.unwrap(),
        payload.len() as u64
    );
    assert_eq!(tokens.0.load(Ordering::SeqCst), 2, "exactly one refresh");
    assert!(cache.contains(&h));
}

#[tokio::test]
async fn a_second_streamed_401_is_unauthorized() {
    let server = MockServer::start().await;
    let h = Hash::of(b"never");
    Mock::given(path(blob_path(&h)))
        .respond_with(ResponseTemplate::new(401))
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let cache = BlobCache::open(dir.path()).unwrap();
    let (t, tokens) = transport(&server);
    assert!(matches!(
        t.get_blob_to_cache(&h, "s.pdf", &cache).await,
        Err(SyncError::Unauthorized)
    ));
    assert_eq!(
        (
            tokens.0.load(Ordering::SeqCst),
            hits(&server, &blob_path(&h)).await
        ),
        (2, 2),
        "one refresh, no further retry"
    );
    assert!(!cache.contains(&h));
}

#[tokio::test]
async fn a_streamed_payload_that_trickles_is_a_stall() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    // Every connection: the 20-byte payload, one byte every 50 ms (about 4 bytes in each 200 ms window).
    let payload = vec![b'p'; 20];
    let h = Hash::of(&payload);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/", listener.local_addr().unwrap());
    let body = payload.clone();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let body = body.clone();
            tokio::spawn(async move {
                let mut seen = Vec::new();
                let mut buf = [0u8; 1024];
                while !seen.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut buf).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => seen.extend_from_slice(&buf[..n]),
                    }
                }
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                if stream.write_all(head.as_bytes()).await.is_err() {
                    return;
                }
                for byte in body {
                    if stream.write_all(&[byte]).await.is_err() || stream.flush().await.is_err() {
                        return;
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            });
        }
    });
    let config = HttpConfig {
        user_agent: "Paperline/0.0.0 (Linux)".to_owned(),
        extra_ca_pem: None,
        timeout: Duration::from_secs(5),
    };
    let transport_needing = |bytes: u64| {
        let mut limits = Limits::PRODUCT;
        (limits.stall_window, limits.stall_bytes) = (Duration::from_millis(200), bytes);
        let http = Arc::new(
            Http::new_without_proxy(&config)
                .unwrap()
                .with_limits(limits),
        );
        HttpTransport::with_tokens(
            http,
            ServerKind::rmfakecloud(&base).unwrap(),
            Arc::new(Tokens(AtomicU32::new(1))),
        )
    };
    let dir = tempfile::tempdir().unwrap();
    let cache = BlobCache::open(dir.path()).unwrap();
    assert!(
        matches!(
            transport_needing(100)
                .get_blob_to_cache(&h, "p.pdf", &cache)
                .await,
            Err(SyncError::Network)
        ),
        "under 100 bytes per window"
    );
    assert!(!cache.contains(&h));
    assert_eq!(
        transport_needing(1)
            .get_blob_to_cache(&h, "p.pdf", &cache)
            .await
            .unwrap(),
        20,
        "positive control: 1 byte per window is enough"
    );
    assert!(cache.contains(&h));
}

#[tokio::test]
async fn the_fake_answers_a_401_as_the_transport_does_after_its_refresh_and_scripts_root_faults() {
    let fake = FakeTransport::new();
    fake.fail_next_roots(&[401]);
    assert!(matches!(
        fake.get_root().await,
        Err(SyncError::Unauthorized)
    ));
    let file = fake.insert_blob(b"x".to_vec());
    fake.fault(file, FakeFault::Status(401));
    assert!(matches!(
        fake.get_blob(&file, "x", BlobKind::File).await,
        Err(SyncError::Unauthorized)
    ));
    fake.fail_next_root(FakeFault::TooManyRequests(Some(30)));
    fake.fail_next_root(FakeFault::WrongBytes);
    fake.fail_next_root(FakeFault::Missing);
    assert!(matches!(
        fake.get_root().await,
        Err(SyncError::TooManyRequests {
            retry_after_s: Some(30)
        })
    ));
    assert!(matches!(fake.get_root().await, Err(SyncError::CrcMismatch)));
    assert!(matches!(fake.get_root().await, Err(SyncError::Status(404))));
    assert_eq!(
        fake.get_root().await.unwrap().generation,
        0,
        "each scripted fault answers once"
    );
}

#[tokio::test]
async fn a_cancelled_fake_request_leaves_the_in_flight_count() {
    let fake = Arc::new(FakeTransport::new().with_latency(Duration::from_millis(300)));
    let h = fake.insert_blob(b"x".to_vec());
    let abandoned = {
        let f = fake.clone();
        tokio::spawn(async move { f.get_blob(&h, "x", BlobKind::File).await.map(|b| b.bytes) })
    };
    tokio::time::sleep(Duration::from_millis(50)).await;
    abandoned.abort();
    assert!(abandoned.await.is_err(), "cancelled during its latency");
    // Two at once afterwards: a count the cancelled request left behind would make the peak 3.
    let jobs: Vec<_> = (0..2)
        .map(|_| {
            let f = fake.clone();
            tokio::spawn(async move { f.get_blob(&h, "x", BlobKind::File).await.map(|b| b.bytes) })
        })
        .collect();
    for job in jobs {
        job.await.unwrap().unwrap();
    }
    assert_eq!(fake.peak_in_flight(), 2);
}

/// A server on 127.0.0.1 answering every request with `len` bytes of `fill`, chunked, or with a Content-Length
/// when `declared`. Each connection sends, when it ends, how many body bytes it managed to write.
async fn streaming_server(
    len: u64,
    fill: u8,
    declared: bool,
) -> (String, tokio::sync::mpsc::UnboundedReceiver<u64>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/", listener.local_addr().unwrap());
    let (sent, written) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let sent = sent.clone();
            tokio::spawn(async move {
                let mut seen = Vec::new();
                let mut buf = [0u8; 1024];
                while !seen.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut buf).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => seen.extend_from_slice(&buf[..n]),
                    }
                }
                let head = if declared {
                    format!("HTTP/1.1 200 OK\r\nContent-Length: {len}\r\n\r\n")
                } else {
                    "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n".to_owned()
                };
                let mut total = 0u64;
                if stream.write_all(head.as_bytes()).await.is_ok() {
                    let chunk = vec![fill; 64 << 10];
                    while total < len {
                        let n = (len - total).min(chunk.len() as u64) as usize;
                        let mut frame = if declared {
                            Vec::new()
                        } else {
                            format!("{n:x}\r\n").into_bytes()
                        };
                        frame.extend_from_slice(&chunk[..n]);
                        if !declared {
                            frame.extend_from_slice(b"\r\n");
                        }
                        if stream.write_all(&frame).await.is_err() {
                            break;
                        }
                        total += n as u64;
                    }
                    if total == len && !declared {
                        let _ = stream.write_all(b"0\r\n\r\n").await;
                    }
                }
                let _ = sent.send(total);
            });
        }
    });
    (base, written)
}

fn transport_at(base: &str) -> HttpTransport {
    let http = Arc::new(
        Http::new_without_proxy(&HttpConfig {
            user_agent: "Paperline/0.0.0 (Linux)".to_owned(),
            extra_ca_pem: None,
            timeout: Duration::from_secs(30),
        })
        .unwrap(),
    );
    HttpTransport::with_tokens(
        http,
        ServerKind::rmfakecloud(base).unwrap(),
        Arc::new(Tokens(AtomicU32::new(1))),
    )
}

/// What the connection wrote once it ended (the server's write fails once the client has closed it).
async fn written(counts: &mut tokio::sync::mpsc::UnboundedReceiver<u64>) -> u64 {
    tokio::time::timeout(Duration::from_secs(30), counts.recv())
        .await
        .expect("the connection ends once the client stops reading")
        .unwrap()
}

#[tokio::test]
async fn a_capped_blob_stops_reading_at_its_cap_and_a_body_under_it_passes() {
    const CAP: u64 = 64 << 10;
    let endless = 256u64 << 20;
    let h = Hash::of(b"a lying index");
    // Positive control: uncapped, an index is read on to the kind's 64 MiB limit, and the server's count shows it.
    let (base, mut counts) = streaming_server(endless, b'3', false).await;
    assert!(matches!(
        transport_at(&base)
            .get_blob(&h, "d.docSchema", BlobKind::Index)
            .await,
        Err(SyncError::TooLarge)
    ));
    let uncapped = written(&mut counts).await;
    assert!(
        uncapped >= 64 << 20,
        "positive control: an uncapped index read took {uncapped} bytes"
    );
    // Capped at 64 KiB: refused once the body passes the cap. The server could write only what the socket buffers
    // hold beyond it.
    let (base, mut counts) = streaming_server(endless, b'3', false).await;
    assert!(matches!(
        transport_at(&base)
            .get_blob_capped(&h, "d.docSchema", BlobKind::Index, CAP)
            .await,
        Err(SyncError::TooLarge)
    ));
    let capped = written(&mut counts).await;
    assert!(
        capped < 16 << 20,
        "a capped read stopped early: the server wrote {capped} bytes"
    );
    // A Content-Length over the cap is refused before the body is read.
    let (base, _counts) = streaming_server(1 << 20, b'3', true).await;
    assert!(matches!(
        transport_at(&base)
            .get_blob_capped(&h, "d.docSchema", BlobKind::Index, CAP)
            .await,
        Err(SyncError::TooLarge)
    ));
    // A cap above the kind's limit does not raise it.
    let (base, _counts) = streaming_server((16 << 20) + 1, b'3', true).await;
    assert!(matches!(
        transport_at(&base)
            .get_blob_capped(&h, "d.content", BlobKind::File, u64::MAX)
            .await,
        Err(SyncError::TooLarge)
    ));
    // Control: a body under the cap is read and verified as usual, and so is one of exactly the cap.
    for len in [CAP / 2, CAP] {
        let body = vec![b'p'; usize::try_from(len).unwrap()];
        let (base, _counts) = streaming_server(len, b'p', false).await;
        let blob = transport_at(&base)
            .get_blob_capped(&Hash::of(&body), "d.content", BlobKind::File, CAP)
            .await
            .unwrap();
        assert_eq!(blob.bytes, body);
    }
}

#[tokio::test]
async fn the_fake_honours_a_cap() {
    let fake = FakeTransport::new();
    let h = fake.insert_blob(vec![b'x'; 100]);
    assert!(matches!(
        fake.get_blob_capped(&h, "x.content", BlobKind::File, 99)
            .await,
        Err(SyncError::TooLarge)
    ));
    assert_eq!(
        fake.get_blob_capped(&h, "x.content", BlobKind::File, 100)
            .await
            .unwrap()
            .bytes
            .len(),
        100
    );
    assert_eq!(
        fake.requests().len(),
        2,
        "a refused request is still logged"
    );
}
