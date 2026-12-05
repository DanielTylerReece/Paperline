// SPDX-License-Identifier: AGPL-3.0-or-later
//! Tests for `Http` (Task B2). The only servers contacted are a wiremock server, a websocket
//! listener and an `openssl s_server`, all started here on 127.0.0.1.

use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use pl_secrets::secret::Secret;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use url::Url;
use wiremock::matchers::{body_bytes, header, header_exists, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::{
    Http, HttpConfig, Limits, LogEntry, MethodCounts, STALL_BYTES, STALL_WINDOW, StallGuard,
    TokenPath, TransportLog, parse_retry_after, tls, validate_ca_pem,
};
use crate::error::SyncError;
use crate::server::ServerKind;

/// The server configured at the wiremock server's root.
fn root(server: &MockServer) -> ServerKind {
    ServerKind::rmfakecloud(&server.uri()).unwrap()
}

fn config(extra_ca_pem: Option<Vec<u8>>) -> HttpConfig {
    HttpConfig {
        user_agent: "Paperline/0.0.0 (Linux)".to_owned(),
        extra_ca_pem,
        timeout: Duration::from_secs(5),
    }
}

fn http() -> Http {
    Http::new_without_proxy(&config(None)).unwrap()
}

fn token(text: &str) -> Secret {
    Secret::new(text.as_bytes().to_vec())
}

fn at(server: &MockServer, p: &str) -> Url {
    Url::parse(&server.uri()).unwrap().join(p).unwrap()
}

#[tokio::test]
async fn get_sends_user_agent_bearer_and_extra_headers() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/sync/v3/files/ab"))
        .and(header("user-agent", "Paperline/0.0.0 (Linux)"))
        .and(header("authorization", "Bearer tok"))
        .and(header("rm-filename", "a.pdf"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_bytes(&b"ok"[..])
                .insert_header("x-goog-hash", "crc32c=AAAAAA=="),
        )
        .mount(&server)
        .await;
    let http = http();
    let reply = http
        .get(
            &at(&server, "sync/v3/files/ab"),
            Some(&token("tok")),
            &[("rm-filename", "a.pdf")],
            1024,
        )
        .await
        .unwrap();
    assert_eq!(
        (reply.status, &reply.body[..], reply.goog_hash.as_deref()),
        (200, &b"ok"[..], Some("crc32c=AAAAAA=="))
    );
    assert_eq!(
        http.log().entries(),
        vec![LogEntry {
            method: "GET",
            path: "/sync/v3/files/ab".to_owned(),
            status: 200
        }]
    );
}

#[tokio::test]
async fn every_x_goog_hash_header_is_kept() {
    let server = MockServer::start().await;
    Mock::given(path("/sync/v3/files/cd"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_bytes(&b"ok"[..])
                .append_header("x-goog-hash", "crc32c=AAAAAA==")
                .append_header("x-goog-hash", "md5=AAAAAAAAAAAAAAAAAAAAAA=="),
        )
        .mount(&server)
        .await;
    let reply = http()
        .get(&at(&server, "sync/v3/files/cd"), None, &[], 1024)
        .await
        .unwrap();
    assert_eq!(
        reply.goog_hash.as_deref(),
        Some("crc32c=AAAAAA==, md5=AAAAAAAAAAAAAAAAAAAAAA=="),
        "GCS sends crc32c and md5 as two headers"
    );
}

#[tokio::test]
async fn a_reply_carries_its_retry_after() {
    let server = MockServer::start().await;
    Mock::given(path("/busy"))
        .respond_with(ResponseTemplate::new(429).insert_header("retry-after", "120"))
        .mount(&server)
        .await;
    Mock::given(path("/plain"))
        .respond_with(ResponseTemplate::new(429))
        .mount(&server)
        .await;
    let http = http();
    assert_eq!(
        http.get(&at(&server, "busy"), None, &[], 1024)
            .await
            .unwrap()
            .retry_after_s,
        Some(120)
    );
    assert_eq!(
        http.get(&at(&server, "plain"), None, &[], 1024)
            .await
            .unwrap()
            .retry_after_s,
        None,
        "no header"
    );
}

#[test]
fn retry_after_is_delta_seconds_or_an_http_date_clamped_to_an_hour() {
    let now = 784_111_777; // Sun, 06 Nov 1994 08:49:37 GMT (RFC 9110's example date)
    assert_eq!(parse_retry_after("120", now), Some(120));
    assert_eq!(parse_retry_after(" 7 ", now), Some(7));
    assert_eq!(parse_retry_after("0", now), Some(1), "clamped up to 1 s");
    assert_eq!(
        parse_retry_after("99999", now),
        Some(3600),
        "clamped down to an hour"
    );
    assert_eq!(
        parse_retry_after("99999999999999999999999", now),
        Some(3600),
        "too long for u64 is still later"
    );
    assert_eq!(
        parse_retry_after("Sun, 06 Nov 1994 08:51:07 GMT", now),
        Some(90)
    );
    assert_eq!(
        parse_retry_after("Sun, 06 Nov 1994 08:00:00 GMT", now),
        Some(1),
        "a date in the past: retry soon"
    );
    assert_eq!(
        parse_retry_after("Mon, 07 Nov 1994 08:49:37 GMT", now),
        Some(3600),
        "a day later: clamped"
    );
    for garbage in [
        "",
        "soon",
        "-5",
        "1.5",
        "12s",
        "Sunday, 06-Nov-94 08:49:37 GMT",
        "Sun, 06 Nov 1994 25:00:00 GMT",
        "Sun, 32 Nov 1994 08:49:37 GMT",
        "Sun, 06 Nov 1994 08:49:37 UTC",
    ] {
        assert_eq!(parse_retry_after(garbage, now), None, "{garbage:?}");
    }
}

#[test]
fn a_trickling_body_is_a_stall() {
    let t0 = Instant::now();
    let mut slow = StallGuard::starting(t0, STALL_WINDOW, STALL_BYTES);
    assert!(
        slow.feed_at(1, t0 + Duration::from_secs(10)).is_ok(),
        "inside the first window"
    );
    assert!(
        matches!(slow.feed_at(1, t0 + STALL_WINDOW), Err(SyncError::Network)),
        "two bytes in a whole window"
    );
    let mut steady = StallGuard::starting(t0, STALL_WINDOW, STALL_BYTES);
    for second in 1..=120u64 {
        assert!(
            steady
                .feed_at(16 << 10, t0 + Duration::from_secs(second))
                .is_ok(),
            "16 KiB/s is not a stall (second {second})"
        );
    }
}

#[tokio::test]
async fn get_without_a_bearer_sends_no_authorization_header() {
    let server = MockServer::start().await;
    Mock::given(header_exists("authorization"))
        .respond_with(ResponseTemplate::new(500))
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(path("/health"))
        .respond_with(ResponseTemplate::new(200).set_body_string("Working, 0 clients"))
        .mount(&server)
        .await;
    assert_eq!(
        http()
            .get(&at(&server, "health"), None, &[], 1024)
            .await
            .unwrap()
            .status,
        200
    );
}

#[tokio::test]
async fn get_enforces_max_bytes() {
    let server = MockServer::start().await;
    Mock::given(path("/big"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(vec![7u8; 100]))
        .mount(&server)
        .await;
    let http = http();
    assert!(matches!(
        http.get(&at(&server, "big"), None, &[], 99).await,
        Err(SyncError::TooLarge)
    ));
    assert_eq!(
        http.get(&at(&server, "big"), None, &[], 100)
            .await
            .unwrap()
            .body
            .len(),
        100
    );
}

/// Every path a POST reached, in order.
async fn posted(server: &MockServer) -> Vec<String> {
    let all = server.received_requests().await.unwrap();
    all.iter()
        .map(|r| (r.method.to_string(), r.url.path().to_owned()))
        .filter(|(m, _)| m == "POST")
        .map(|(_, p)| p)
        .collect()
}

#[tokio::test]
async fn a_token_post_goes_exactly_to_its_path_under_the_configured_base() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    let http = http();
    // The configured base, with or without a path prefix (an rmfakecloud behind a reverse proxy).
    for (base, prefix) in [("", ""), ("rm", "/rm"), ("rm/;v=1/", "/rm/;v=1")] {
        let configured = ServerKind::rmfakecloud(at(&server, base).as_str()).unwrap();
        for (which, tail) in [
            (TokenPath::Device, "/token/json/2/device/new"),
            (TokenPath::User, "/token/json/2/user/new"),
        ] {
            assert_eq!(
                http.post_token(&configured, which, Some(&token("t")), None)
                    .await
                    .unwrap()
                    .status,
                200
            );
            assert_eq!(
                posted(&server).await.last().map(String::as_str),
                Some(format!("{prefix}{tail}").as_str()),
                "{base:?} {which:?}"
            );
        }
    }
    assert_eq!(posted(&server).await.len(), 6);
    assert_eq!(
        http.log().counts(),
        MethodCounts {
            get: 0,
            post_token: 6,
            ws_upgrade: 0,
            other: 0
        }
    );
}

#[tokio::test]
async fn a_look_alike_token_path_is_never_posted() {
    let server = MockServer::start().await;
    // Routes a suffix or prefix rule would let through: deeper paths, path parameters, a trailing slash.
    for look_alike in [
        "/sync/v3/files/x/token/json/2/user/new",
        "/doc/v2/files;/token/json/2/user/new",
        "/token/json/2/user/new;x=1",
        "/token/json/2/user/new/",
        "/xtoken/json/2/device/new",
    ] {
        Mock::given(method("POST"))
            .and(path(look_alike))
            .respond_with(ResponseTemplate::new(500))
            .with_priority(1)
            .mount(&server)
            .await;
    }
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    let http = http();
    for which in [TokenPath::Device, TokenPath::User] {
        assert_eq!(
            http.post_token(&root(&server), which, None, None)
                .await
                .unwrap()
                .status,
            200,
            "{which:?}"
        );
    }
    assert_eq!(
        posted(&server).await,
        vec![
            "/token/json/2/device/new".to_owned(),
            "/token/json/2/user/new".to_owned()
        ]
    );
}

#[tokio::test]
async fn on_the_official_cloud_a_token_post_goes_to_the_auth_host_and_never_to_the_sync_host() {
    let auth = MockServer::start().await;
    let sync = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&auth)
        .await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&sync)
        .await;
    let official = ServerKind::Official {
        auth: Url::parse(&auth.uri()).unwrap(),
        sync: Url::parse(&sync.uri()).unwrap(),
    };
    let http = http();
    for which in [TokenPath::Device, TokenPath::User] {
        assert_eq!(
            http.post_token(&official, which, None, None)
                .await
                .unwrap()
                .status,
            200
        );
    }
    assert_eq!(posted(&auth).await.len(), 2);
    assert!(
        sync.received_requests().await.unwrap().is_empty(),
        "another host receives nothing"
    );
}

#[tokio::test]
async fn device_registration_sends_the_literal_bearer_header_and_the_json_body() {
    let server = MockServer::start().await;
    let body = br#"{"code":"abcdefgh"}"#;
    Mock::given(method("POST"))
        .and(path("/token/json/2/device/new"))
        .and(header("authorization", "Bearer"))
        .and(header("content-type", "application/json"))
        .and(body_bytes(&body[..]))
        .respond_with(ResponseTemplate::new(200).set_body_string("device.jwt.token"))
        .mount(&server)
        .await;
    let http = http();
    let reply = http
        .post_token(&root(&server), TokenPath::Device, None, Some(body))
        .await
        .unwrap();
    assert_eq!(
        (reply.status, &reply.body[..]),
        (200, &b"device.jwt.token"[..])
    );
    assert_eq!(
        http.log().counts(),
        MethodCounts {
            get: 0,
            post_token: 1,
            ws_upgrade: 0,
            other: 0
        }
    );
}

#[tokio::test]
async fn user_token_request_sends_the_device_token_and_no_body() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token/json/2/user/new"))
        .and(header("authorization", "Bearer device.jwt.token"))
        .and(body_bytes(Vec::<u8>::new()))
        .respond_with(ResponseTemplate::new(200).set_body_string("user.jwt.token"))
        .mount(&server)
        .await;
    let reply = http()
        .post_token(
            &root(&server),
            TokenPath::User,
            Some(&token("device.jwt.token")),
            None,
        )
        .await
        .unwrap();
    assert_eq!(reply.status, 200);
}

#[tokio::test]
async fn token_replies_are_limited_to_64_kib() {
    let server = MockServer::start().await;
    Mock::given(path("/token/json/2/user/new"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(vec![b'a'; 70 << 10]))
        .mount(&server)
        .await;
    let result = http()
        .post_token(&root(&server), TokenPath::User, Some(&token("d")), None)
        .await;
    assert!(matches!(result, Err(SyncError::TooLarge)));
}

#[tokio::test]
async fn log_records_paths_without_host_or_query_and_counts_by_kind() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    let http = http();
    for _ in 0..3 {
        http.get(&at(&server, "sync/v4/root?probe=1"), None, &[], 1024)
            .await
            .unwrap();
    }
    http.post_token(&root(&server), TokenPath::User, Some(&token("d")), None)
        .await
        .unwrap();
    assert_eq!(
        http.log().counts(),
        MethodCounts {
            get: 3,
            post_token: 1,
            ws_upgrade: 0,
            other: 0
        }
    );
    let entries = http.log().entries();
    assert_eq!(
        entries.first(),
        Some(&LogEntry {
            method: "GET",
            path: "/sync/v4/root".to_owned(),
            status: 404
        })
    );
    assert!(
        entries
            .iter()
            .all(|e| !e.path.contains('?') && !e.path.contains("127.0.0.1"))
    );
    for received in server.received_requests().await.unwrap() {
        assert!(
            matches!(received.method.as_str(), "GET" | "POST"),
            "the server saw {}",
            received.method
        );
    }
}

#[test]
fn the_log_keeps_the_last_4096_entries_and_counts_everything() {
    let log = TransportLog::new();
    for i in 0..5000u32 {
        log.record("GET", &format!("/sync/v3/files/{i}"), 200);
    }
    let entries = log.entries();
    assert_eq!(entries.len(), 4096);
    assert_eq!(
        entries.first().map(|e| e.path.as_str()),
        Some("/sync/v3/files/904")
    );
    assert_eq!(log.counts().get, 5000);
}

#[tokio::test]
async fn a_refused_connection_is_network_and_is_logged_with_status_0() {
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let http = http();
    let url = Url::parse(&format!("http://127.0.0.1:{port}/sync/v4/root")).unwrap();
    assert!(matches!(
        http.get(&url, None, &[], 1024).await,
        Err(SyncError::Network)
    ));
    assert_eq!(
        http.log().entries(),
        vec![LogEntry {
            method: "GET",
            path: "/sync/v4/root".to_owned(),
            status: 0
        }]
    );
}

/// A CA and a leaf for 127.0.0.1 made with the openssl CLI at test time (never committed), served
/// by `openssl s_server -www`. The notification tests (B5) also use it, as an untrusted `wss://` server.
pub(crate) struct TlsServer {
    child: Child,
    pub(crate) url: Url,
    ca_pem: Vec<u8>,
    leaf_pem: Vec<u8>,
    _dir: tempfile::TempDir,
}

impl Drop for TlsServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn openssl(dir: &Path, args: &[&str]) {
    let status = Command::new("openssl")
        .args(args)
        .current_dir(dir)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    assert!(
        status.is_ok_and(|s| s.success()),
        "openssl {args:?} failed (is the openssl CLI installed?)"
    );
}

pub(crate) fn tls_server() -> TlsServer {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    openssl(
        d,
        &[
            "req",
            "-x509",
            "-newkey",
            "ec",
            "-pkeyopt",
            "ec_paramgen_curve:P-256",
            "-nodes",
            "-keyout",
            "ca.key",
            "-out",
            "ca.pem",
            "-days",
            "2",
            "-subj",
            "/CN=Paperline test CA",
            "-addext",
            "basicConstraints=critical,CA:TRUE",
            "-addext",
            "keyUsage=critical,keyCertSign,cRLSign",
        ],
    );
    openssl(
        d,
        &[
            "req",
            "-newkey",
            "ec",
            "-pkeyopt",
            "ec_paramgen_curve:P-256",
            "-nodes",
            "-keyout",
            "leaf.key",
            "-out",
            "leaf.csr",
            "-subj",
            "/CN=127.0.0.1",
        ],
    );
    std::fs::write(d.join("ext.cnf"), "subjectAltName=IP:127.0.0.1\nbasicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature\nextendedKeyUsage=serverAuth\n").unwrap();
    openssl(
        d,
        &[
            "x509",
            "-req",
            "-in",
            "leaf.csr",
            "-CA",
            "ca.pem",
            "-CAkey",
            "ca.key",
            "-CAcreateserial",
            "-out",
            "leaf.pem",
            "-days",
            "2",
            "-extfile",
            "ext.cnf",
        ],
    );
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let accept = format!("127.0.0.1:{port}");
    let child = Command::new("openssl")
        .args([
            "s_server", "-accept", &accept, "-cert", "leaf.pem", "-key", "leaf.key", "-www",
            "-quiet",
        ])
        .current_dir(d)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    for _ in 0..100 {
        if std::net::TcpStream::connect(&accept).is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let ca_pem = std::fs::read(d.join("ca.pem")).unwrap();
    let leaf_pem = std::fs::read(d.join("leaf.pem")).unwrap();
    TlsServer {
        child,
        url: Url::parse(&format!("https://127.0.0.1:{port}/")).unwrap(),
        ca_pem,
        leaf_pem,
        _dir: dir,
    }
}

#[tokio::test]
async fn an_untrusted_certificate_reports_the_leaf_fingerprint() {
    let server = tls_server();
    let expected = tls::first_fingerprint(&server.leaf_pem).unwrap();
    let result = http().get(&server.url, None, &[], 1 << 20).await;
    match result {
        Err(SyncError::Tls { fingerprint_sha256 }) => assert_eq!(fingerprint_sha256, expected),
        // `HttpReply` has no `Debug` (a token reply's body is a token): print the status only.
        other => panic!("expected Tls, got {:?}", other.map(|reply| reply.status)),
    }
}

#[tokio::test]
async fn a_user_ca_makes_the_same_server_trusted() {
    let server = tls_server();
    let http = Http::new_without_proxy(&config(Some(server.ca_pem.clone()))).unwrap();
    assert_eq!(
        http.get(&server.url, None, &[], 1 << 20)
            .await
            .unwrap()
            .status,
        200
    );
}

#[test]
fn validate_ca_pem_returns_the_first_fingerprint_and_refuses_garbage() {
    let server = tls_server();
    let fingerprint = validate_ca_pem(&server.ca_pem).unwrap();
    assert_eq!(fingerprint.len(), 64);
    assert!(
        fingerprint
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    );
    assert!(matches!(
        validate_ca_pem(b"not a certificate"),
        Err(SyncError::Format(_))
    ));
    assert!(matches!(
        Http::new_without_proxy(&config(Some(b"garbage".to_vec()))),
        Err(SyncError::Format(_))
    ));
}

async fn ws_listener(reject: Option<u16>) -> (Url, Arc<Mutex<Option<String>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = Url::parse(&format!(
        "ws://{}/notifications/ws/json/1",
        listener.local_addr().unwrap()
    ))
    .unwrap();
    let seen = Arc::new(Mutex::new(None));
    let seen_in = seen.clone();
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        // tungstenite's handshake `Callback` trait fixes this signature, `ErrorResponse` included.
        #[allow(clippy::result_large_err)]
        let callback = move |hs: &Request, reply: Response| -> Result<Response, ErrorResponse> {
            *seen_in.lock().unwrap() = hs
                .headers()
                .get("authorization")
                .map(|v| v.to_str().unwrap().to_owned());
            match reject {
                None => Ok(reply),
                Some(code) => {
                    let mut refusal = ErrorResponse::new(None);
                    *refusal.status_mut() =
                        tokio_tungstenite::tungstenite::http::StatusCode::from_u16(code).unwrap();
                    Err(refusal)
                }
            }
        };
        if let Ok(ws) = tokio_tungstenite::accept_hdr_async(stream, callback).await {
            tokio::time::sleep(Duration::from_millis(200)).await;
            drop(ws);
        }
    });
    (url, seen)
}

#[tokio::test]
async fn the_websocket_upgrade_carries_the_bearer_and_is_logged() {
    let (url, seen) = ws_listener(None).await;
    let http = http();
    let _stream = http.websocket(&url, &token("user.jwt")).await.unwrap();
    assert_eq!(seen.lock().unwrap().as_deref(), Some("Bearer user.jwt"));
    assert_eq!(http.log().counts().ws_upgrade, 1);
    assert_eq!(
        http.log().entries(),
        vec![LogEntry {
            method: "WS",
            path: "/notifications/ws/json/1".to_owned(),
            status: 101
        }]
    );
}

#[tokio::test]
async fn a_401_on_the_upgrade_is_unauthorized() {
    let (url, _) = ws_listener(Some(401)).await;
    let http = http();
    assert!(matches!(
        http.websocket(&url, &token("old")).await,
        Err(SyncError::Unauthorized)
    ));
    assert_eq!(http.log().entries().first().map(|e| e.status), Some(401));
}

#[tokio::test]
async fn the_websocket_caps_what_it_reads_and_what_it_holds_to_write() {
    let (url, _) = ws_listener(None).await;
    let stream = http().websocket(&url, &token("user.jwt")).await.unwrap();
    let config = stream.get_config();
    assert_eq!(config.max_message_size, Some(64 << 10));
    assert_eq!(config.max_frame_size, Some(64 << 10));
    assert_eq!(
        config.write_buffer_size, 0,
        "every frame is handed to the socket at once"
    );
    assert_eq!(
        config.max_write_buffer_size,
        4 << 10,
        "a server that sends pings and never reads cannot grow the pong backlog (B5 review I1)"
    );
}

/// Serves every connection one chunked reply (no `Content-Length`) made of `chunks`, then closes it.
async fn chunked_server(chunks: Vec<Vec<u8>>) -> Url {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = Url::parse(&format!(
        "http://{}/sync/v3/files/ab",
        listener.local_addr().unwrap()
    ))
    .unwrap();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let chunks = chunks.clone();
            tokio::spawn(async move {
                let mut seen = Vec::new();
                let mut buf = [0u8; 1024];
                while !seen.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut buf).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => seen.extend_from_slice(&buf[..n]),
                    }
                }
                let mut reply =
                    b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
                        .to_vec();
                for chunk in &chunks {
                    reply.extend_from_slice(format!("{:x}\r\n", chunk.len()).as_bytes());
                    reply.extend_from_slice(chunk);
                    reply.extend_from_slice(b"\r\n");
                }
                reply.extend_from_slice(b"0\r\n\r\n");
                let _ = stream.write_all(&reply).await;
                let _ = stream.shutdown().await;
            });
        }
    });
    url
}

#[tokio::test]
async fn a_reply_without_a_length_is_cut_off_at_the_limit_while_it_streams() {
    let url = chunked_server(vec![vec![1u8; 40], vec![2u8; 40], vec![3u8; 40]]).await;
    let http = http();
    assert!(
        matches!(
            http.get(&url, None, &[], 119).await,
            Err(SyncError::TooLarge)
        ),
        "one byte over the limit"
    );
    assert_eq!(
        http.get(&url, None, &[], 120).await.unwrap().body.len(),
        120,
        "exactly the limit"
    );
}

#[test]
fn validate_ca_pem_refuses_a_pem_block_that_is_not_a_certificate() {
    use base64::Engine as _;
    let body =
        base64::engine::general_purpose::STANDARD.encode(b"these bytes are not a DER certificate");
    let pem = format!("-----BEGIN CERTIFICATE-----\n{body}\n-----END CERTIFICATE-----\n");
    assert!(
        matches!(validate_ca_pem(pem.as_bytes()), Err(SyncError::Format(_))),
        "a fingerprint would promise a CA Http::new then refuses"
    );
    assert!(matches!(
        Http::new_without_proxy(&config(Some(pem.into_bytes()))),
        Err(SyncError::Format(_))
    ));
}

/// Set in the copies of this test binary that the proxy test below starts: which client the copy runs, `test`
/// (`Http::new_without_proxy`, what every test and bench builds) or `product` (`Http::new`).
const PROXY_CHILD: &str = "PL_SYNC_TEST_PROXY_CHILD";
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
async fn proxy_child(role: &str) {
    let server = MockServer::start().await;
    Mock::given(path("/sync/v4/root"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    let url = at(&server, "sync/v4/root");
    if role == "product" {
        let http = Http::new(&config(None)).unwrap();
        assert!(
            matches!(
                http.post_token(&root(&server), TokenPath::User, None, None)
                    .await,
                Err(SyncError::Network)
            ),
            "the token POST also goes to the proxy, which hangs up"
        );
        assert!(
            matches!(
                http.get(&url, None, &[], 1024).await,
                Err(SyncError::Network)
            ),
            "sent to the proxy, which hangs up"
        );
        assert!(
            server.received_requests().await.unwrap().is_empty(),
            "nothing reached the server directly"
        );
    } else {
        assert_eq!(
            http().get(&url, None, &[], 1024).await.unwrap().status,
            200,
            "straight to the server"
        );
        let http = http();
        let reply = http
            .post_token(&root(&server), TokenPath::User, None, None)
            .await;
        assert_eq!(
            reply.unwrap().status,
            404,
            "straight to the server, which has no token route"
        );
        assert_eq!(server.received_requests().await.unwrap().len(), 2);
    }
}

#[tokio::test]
async fn test_clients_ignore_the_proxy_environment_and_the_product_client_honours_it() {
    if let Ok(role) = std::env::var(PROXY_CHILD) {
        return proxy_child(&role).await;
    }
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let proxy = format!("http://{}", listener.local_addr().unwrap());
    let connections = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = connections.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            // Counted before the connection is dropped, so a client has seen the hang-up only once it is counted.
            counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            drop(stream);
        }
    });
    let run = |role: &str| {
        let mut child = Command::new(std::env::current_exe().unwrap());
        child.args([
            "--exact",
            "http::tests::test_clients_ignore_the_proxy_environment_and_the_product_client_honours_it",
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
            .stdout(Stdio::null())
            .status()
            .unwrap()
    };
    assert!(
        run("test").success(),
        "the test client reached the server directly"
    );
    assert_eq!(
        connections.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "a test client connected to the proxy"
    );
    assert!(
        run("product").success(),
        "the product client went through the proxy"
    );
    assert!(
        connections.load(std::sync::atomic::Ordering::SeqCst) >= 1,
        "positive control: Http::new honours HTTP_PROXY"
    );
}

#[tokio::test]
async fn redirects_are_returned_and_never_followed() {
    let target = MockServer::start().await;
    Mock::given(path("/landing"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&target)
        .await;
    let elsewhere = at(&target, "landing");
    let server = MockServer::start().await;
    for (verb, route) in [("POST", "/token/json/2/user/new"), ("GET", "/sync/v4/root")] {
        Mock::given(method(verb))
            .and(path(route))
            .respond_with(ResponseTemplate::new(307).insert_header("location", elsewhere.as_str()))
            .mount(&server)
            .await;
    }
    let http = http();
    // A followed 307 would re-POST the body to the target, past the token-path rule.
    assert_eq!(
        http.post_token(
            &root(&server),
            TokenPath::User,
            Some(&token("d")),
            Some(b"{}")
        )
        .await
        .unwrap()
        .status,
        307
    );
    assert_eq!(
        http.get(&at(&server, "sync/v4/root"), None, &[], 1024)
            .await
            .unwrap()
            .status,
        307
    );
    assert_eq!(
        http.get_stream(&at(&server, "sync/v4/root"), &token("u"), &[])
            .await
            .unwrap()
            .status(),
        307
    );
    assert!(
        target.received_requests().await.unwrap().is_empty(),
        "the redirect target receives nothing"
    );
}

/// Answers every connection with a `Content-Length` reply whose body arrives one byte every `gap`.
async fn trickle_server(body: Vec<u8>, gap: Duration) -> Url {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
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
                    tokio::time::sleep(gap).await;
                }
            });
        }
    });
    url
}

/// The product limits with some replaced (`Limits` fields are crate-private so tests can shrink them).
fn limits(change: impl FnOnce(&mut Limits)) -> Limits {
    let mut limits = Limits::PRODUCT;
    change(&mut limits);
    limits
}

#[tokio::test]
async fn a_whole_reply_that_trickles_is_a_stall() {
    // 20 bytes, one every 50 ms: about 4 bytes in each 200 ms window.
    let url = trickle_server(vec![b'x'; 20], Duration::from_millis(50))
        .await
        .join("sync/v4/root")
        .unwrap();
    let window = Duration::from_millis(200);
    let strict = http().with_limits(limits(|l| (l.stall_window, l.stall_bytes) = (window, 100)));
    assert!(
        matches!(
            strict.get(&url, None, &[], 1024).await,
            Err(SyncError::Network)
        ),
        "under 100 bytes per window"
    );
    let lenient = http().with_limits(limits(|l| (l.stall_window, l.stall_bytes) = (window, 1)));
    assert_eq!(
        lenient.get(&url, None, &[], 1024).await.unwrap().body.len(),
        20,
        "positive control: 1 byte per window is enough"
    );
}

#[tokio::test]
async fn a_whole_reply_must_finish_within_its_deadline() {
    // 20 bytes, one every 50 ms: about a second, well inside every read timeout and stall window.
    let url = trickle_server(vec![b'x'; 20], Duration::from_millis(50))
        .await
        .join("sync/v4/root")
        .unwrap();
    let late = http().with_limits(limits(|l| l.reply_deadline = Duration::from_millis(300)));
    assert!(
        matches!(
            late.get(&url, None, &[], 1024).await,
            Err(SyncError::Network)
        ),
        "past the deadline"
    );
    let timely = http().with_limits(limits(|l| l.reply_deadline = Duration::from_secs(30)));
    assert_eq!(
        timely.get(&url, None, &[], 1024).await.unwrap().body.len(),
        20,
        "positive control"
    );
}

#[tokio::test]
async fn a_token_post_must_finish_within_its_deadline() {
    let base = trickle_server(vec![b't'; 20], Duration::from_millis(50)).await;
    let server = ServerKind::rmfakecloud(base.as_str()).unwrap();
    let late = http().with_limits(limits(|l| l.token_deadline = Duration::from_millis(300)));
    assert!(
        matches!(
            late.post_token(&server, TokenPath::User, Some(&token("d")), None)
                .await,
            Err(SyncError::Network)
        ),
        "past the deadline"
    );
    let timely = http().with_limits(limits(|l| l.token_deadline = Duration::from_secs(30)));
    assert_eq!(
        timely
            .post_token(&server, TokenPath::User, Some(&token("d")), None)
            .await
            .unwrap()
            .body
            .len(),
        20,
        "positive control"
    );
}
