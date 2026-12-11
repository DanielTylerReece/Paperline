// SPDX-License-Identifier: AGPL-3.0-or-later
//! Probe and pairing flow of PairingController's logic against a local wiremock (Task E4).
//!
//! Every request goes to a loopback server the test started, through `Http::new_without_proxy`
//! (pl-sync's test rule: a test never follows the system proxy). `probe_server` builds the
//! product client, so it is called here only where it sends nothing.
use std::time::Duration;

use pl_logic::logic::pairing::{choose_server, probe_server, probe_with};
use pl_sync::http::{Http, HttpConfig};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn http() -> Http {
    Http::new_without_proxy(&HttpConfig {
        user_agent: "Paperline/0.0.0 (Linux)".to_owned(),
        extra_ca_pem: None,
        timeout: Duration::from_secs(5),
    })
    .expect("HTTP client")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_answering_working_is_rmfakecloud() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/health"))
        .respond_with(ResponseTemplate::new(200).set_body_string("Working"))
        .mount(&server)
        .await;
    let choice = choose_server("rmfakecloud", &server.uri()).unwrap();
    assert_eq!(
        probe_with(&http(), &choice).await,
        ("ok", "probeOk", String::new())
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_without_health_is_not_rmfakecloud() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/health"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&server)
        .await;
    let choice = choose_server("rmfakecloud", &server.uri()).unwrap();
    assert_eq!(probe_with(&http(), &choice).await.0, "notRmfakecloud");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_closed_port_is_unreachable_quickly() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let choice = choose_server("rmfakecloud", &format!("http://127.0.0.1:{port}")).unwrap();
    let started = std::time::Instant::now();
    assert_eq!(probe_with(&http(), &choice).await.0, "unreachable");
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_official_cloud_is_not_probed() {
    let choice = choose_server("official", "").unwrap();
    assert_eq!(probe_server(&choice, None).await, ("ok", "", String::new()));
    assert_eq!(
        probe_with(&http(), &choice).await,
        ("ok", "", String::new())
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failing_server_reads_as_unreachable_not_as_another_server() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/health"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&server)
        .await;
    let choice = choose_server("rmfakecloud", &server.uri()).unwrap();
    assert_eq!(
        probe_with(&http(), &choice).await,
        ("unreachable", "probeUnreachable", String::new()),
        "Auth::probe: a 5xx is a server to retry, not 'not rmfakecloud'"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_ca_file_the_client_refuses_reads_as_an_untrusted_certificate() {
    // Http::new refuses the CA before any request: nothing is sent.
    let choice = choose_server("rmfakecloud", "https://127.0.0.1:9").unwrap();
    assert_eq!(
        probe_server(&choice, Some(b"not a certificate".to_vec())).await,
        ("tls", "probeTls", String::new())
    );
}
