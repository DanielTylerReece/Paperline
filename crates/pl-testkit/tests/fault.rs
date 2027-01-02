// SPDX-License-Identifier: AGPL-3.0-or-later
//! FaultProxy behaviour against a wiremock upstream (Task B1).

use pl_format::ids::Hash;
use pl_testkit::fault::{Fault, FaultProxy};
use wiremock::matchers::{header, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// Test client: never through a proxy the environment names (reqwest honours `HTTP_PROXY` even for loopback).
fn client() -> reqwest::Client {
    reqwest::Client::builder().no_proxy().build().unwrap()
}

fn hash(byte: u8) -> Hash {
    Hash([byte; 32])
}

fn blob_path(h: &Hash) -> String {
    format!("/sync/v3/files/{}", h.to_hex())
}

async fn upstream(h: &Hash, body: &'static [u8]) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(path(blob_path(h)))
        .and(header("rm-filename", "doc.pdf"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_bytes(body)
                .insert_header("x-goog-hash", "crc32c=AAAAAA=="),
        )
        .mount(&server)
        .await;
    server
}

async fn get(
    proxy: &FaultProxy,
    p: &str,
) -> Result<(u16, Option<String>, Vec<u8>), reqwest::Error> {
    let reply = client()
        .get(proxy.url().join(p.trim_start_matches('/')).unwrap())
        .header("rm-filename", "doc.pdf")
        .send()
        .await?;
    let status = reply.status().as_u16();
    let goog = reply
        .headers()
        .get("x-goog-hash")
        .map(|v| v.to_str().unwrap().to_owned());
    Ok((status, goog, reply.bytes().await?.to_vec()))
}

#[tokio::test]
async fn passes_requests_through_unchanged() {
    let h = hash(1);
    let up = upstream(&h, b"hello blob").await;
    let proxy = FaultProxy::start(&up.uri().parse().unwrap(), Vec::new()).await;
    let (status, goog, body) = get(&proxy, &blob_path(&h)).await.unwrap();
    assert_eq!(
        (status, goog.as_deref(), body.as_slice()),
        (200, Some("crc32c=AAAAAA=="), &b"hello blob"[..])
    );
    assert_eq!(proxy.fired(), 0);
}

#[tokio::test]
async fn truncates_a_blob_on_every_request() {
    let h = hash(2);
    let up = upstream(&h, b"0123456789").await;
    let proxy = FaultProxy::start(
        &up.uri().parse().unwrap(),
        vec![Fault::TruncateBlob { hash: h, keep: 3 }],
    )
    .await;
    for _ in 0..2 {
        assert_eq!(get(&proxy, &blob_path(&h)).await.unwrap().2, b"012");
    }
    assert_eq!(proxy.fired(), 2);
}

#[tokio::test]
async fn corrupts_exactly_one_byte_and_keeps_the_length() {
    let h = hash(3);
    let up = upstream(&h, b"0123456789").await;
    let proxy = FaultProxy::start(
        &up.uri().parse().unwrap(),
        vec![Fault::CorruptBlob { hash: h }],
    )
    .await;
    let body = get(&proxy, &blob_path(&h)).await.unwrap().2;
    assert_eq!(body.len(), 10);
    let differing: Vec<usize> = body
        .iter()
        .zip(b"0123456789")
        .enumerate()
        .filter(|(_, (a, b))| a != b)
        .map(|(i, _)| i)
        .collect();
    assert_eq!(differing, vec![5]);
    assert_eq!(proxy.fired(), 1);
}

#[tokio::test]
async fn injects_a_status_the_given_number_of_times() {
    let h = hash(4);
    let up = upstream(&h, b"ok").await;
    let fault = Fault::Status {
        path_prefix: "/sync/v3/files/".to_owned(),
        status: 503,
        times: 1,
    };
    let proxy = FaultProxy::start(&up.uri().parse().unwrap(), vec![fault]).await;
    assert_eq!(get(&proxy, &blob_path(&h)).await.unwrap().0, 503);
    assert_eq!(get(&proxy, &blob_path(&h)).await.unwrap().0, 200);
    assert_eq!(proxy.fired(), 1);
}

#[tokio::test]
async fn drops_the_connection_the_given_number_of_times() {
    let h = hash(5);
    let up = upstream(&h, b"ok").await;
    let fault = Fault::DropConnection {
        path_prefix: "/sync/".to_owned(),
        times: 1,
    };
    let proxy = FaultProxy::start(&up.uri().parse().unwrap(), vec![fault]).await;
    assert!(
        get(&proxy, &blob_path(&h)).await.is_err(),
        "the first request must see a dropped connection"
    );
    assert_eq!(get(&proxy, &blob_path(&h)).await.unwrap().0, 200);
}

#[tokio::test]
async fn answers_a_websocket_upgrade_with_501() {
    let up = MockServer::start().await;
    let proxy = FaultProxy::start(&up.uri().parse().unwrap(), Vec::new()).await;
    let reply = client()
        .get(proxy.url().join("notifications/ws/json/1").unwrap())
        .header("connection", "upgrade")
        .header("upgrade", "websocket")
        .send()
        .await
        .unwrap();
    assert_eq!(reply.status().as_u16(), 501);
}

#[tokio::test]
async fn faults_apply_only_to_their_own_blob() {
    let (a, b) = (hash(6), hash(7));
    let up = upstream(&a, b"aaaa").await;
    Mock::given(path(blob_path(&b)))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(&b"bbbb"[..]))
        .mount(&up)
        .await;
    let proxy = FaultProxy::start(
        &up.uri().parse().unwrap(),
        vec![Fault::TruncateBlob { hash: a, keep: 1 }],
    )
    .await;
    assert_eq!(get(&proxy, &blob_path(&b)).await.unwrap().2, b"bbbb");
    assert_eq!(get(&proxy, &blob_path(&a)).await.unwrap().2, b"a");
}

#[tokio::test]
async fn dropping_the_proxy_closes_its_open_connections() {
    let h = hash(8);
    let up = upstream(&h, b"ok").await;
    let proxy = FaultProxy::start(&up.uri().parse().unwrap(), Vec::new()).await;
    let url = proxy
        .url()
        .join(blob_path(&h).trim_start_matches('/'))
        .unwrap();
    let keep_alive = client();
    let first = keep_alive
        .get(url.clone())
        .header("rm-filename", "doc.pdf")
        .send()
        .await
        .unwrap();
    assert_eq!(
        first.status().as_u16(),
        200,
        "positive control: the proxy answers while it lives"
    );
    first.bytes().await.unwrap();
    drop(proxy);
    // Task abort is asynchronous: let the runtime run the cancelled tasks.
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let second = keep_alive
        .get(url)
        .header("rm-filename", "doc.pdf")
        .send()
        .await;
    assert!(
        second.is_err(),
        "a pooled connection must not outlive the proxy"
    );
}

/// Starts a proxy in front of `upstream` on its own task and returns the panic text it dies with.
async fn upstream_refusal(upstream: &str) -> String {
    let upstream: url::Url = upstream.parse().unwrap();
    let died = tokio::spawn(async move {
        let _ = FaultProxy::start(&upstream, Vec::new()).await;
    })
    .await
    .expect_err("FaultProxy::start must refuse this upstream");
    // `panic!` with format arguments carries a `String`, with a plain literal a `&'static str`.
    match died.into_panic().downcast::<String>() {
        Ok(text) => *text,
        Err(payload) => (*payload
            .downcast::<&'static str>()
            .expect("a text panic message"))
        .to_owned(),
    }
}

/// The refusal names the upstream check, not the seeding guard it shares its address rule with.
fn assert_upstream_refusal(text: &str) {
    assert!(text.starts_with("FaultProxy: upstream"), "{text}");
    assert!(!text.contains("seeding"), "{text}");
}

#[tokio::test]
async fn refuses_an_upstream_that_is_not_a_loopback_ip_literal() {
    assert_upstream_refusal(&upstream_refusal("http://192.0.2.1:80/").await);
}

#[tokio::test]
async fn refuses_an_https_or_named_upstream() {
    assert_upstream_refusal(&upstream_refusal("https://rm.example.invalid/").await);
}
