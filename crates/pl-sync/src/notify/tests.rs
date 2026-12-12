// SPDX-License-Identifier: AGPL-3.0-or-later
//! Notification tests (Task B5) against in-process websocket servers on 127.0.0.1, plus the HTTP
//! tests' `openssl s_server` on 127.0.0.1 as an untrusted `wss://` server. Real sockets, so real time
//! (no `tokio::time::pause`, phase B rule): tests that need the keepalive or the backoff reset shrink
//! the task's [`Timing`] instead of waiting minutes.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use pl_secrets::secret::Secret;
use pl_secrets::store::BoxFuture;
use tokio::net::TcpStream;
use tokio::runtime::Handle;
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http::{HeaderValue, StatusCode};
use tokio_util::sync::CancellationToken;
use url::Url;
use uuid::Uuid;

use super::schedule::FOCUS_MIN;
use super::{
    MAX_MESSAGE, Notifications, NotifyEvent, PING_IDLE, PONG_WAIT, Parsed, PollSchedule, PollTimer,
    RECONNECT_CAP, STABLE, Timing, attempt_after, backoff, parse, run,
};
use crate::error::SyncError;
use crate::http::{Http, HttpConfig};
use crate::transport::TokenSource;

const OWN: Uuid = uuid::uuid!("22222222-0000-4000-8000-000000000001");

struct Tokens {
    current: AtomicU32,
    refreshes: AtomicU32,
    bearers: AtomicU32,
    /// The error every `bearer` call returns, if any.
    refuse: Option<fn() -> SyncError>,
    /// Errors the first `bearer` calls return, one each, before any token.
    first: Mutex<VecDeque<SyncError>>,
    /// The error every `refresh` call returns, if any.
    refresh_fails: Option<fn() -> SyncError>,
    /// Errors the first `refresh` calls return, one each, before any token.
    refresh_first: Mutex<VecDeque<SyncError>>,
}

impl Tokens {
    fn with(
        refuse: Option<fn() -> SyncError>,
        first: Vec<SyncError>,
        refresh_fails: Option<fn() -> SyncError>,
    ) -> Arc<Tokens> {
        Arc::new(Tokens {
            current: AtomicU32::new(1),
            refreshes: AtomicU32::new(0),
            bearers: AtomicU32::new(0),
            refuse,
            first: Mutex::new(first.into()),
            refresh_fails,
            refresh_first: Mutex::new(VecDeque::new()),
        })
    }

    fn new(refuse: bool) -> Arc<Tokens> {
        let refuse = refuse.then_some((|| SyncError::NotPaired) as fn() -> SyncError);
        Tokens::with(refuse, Vec::new(), None)
    }

    /// A device token the server no longer accepts: `user/new` answers 401.
    fn dead() -> Arc<Tokens> {
        Tokens::with(Some(|| SyncError::Unauthorized), Vec::new(), None)
    }
}

impl TokenSource for Tokens {
    fn bearer(&self) -> BoxFuture<'_, Result<Secret, SyncError>> {
        self.bearers.fetch_add(1, Ordering::SeqCst);
        let scripted = self.first.lock().unwrap().pop_front();
        let n = self.current.load(Ordering::SeqCst);
        let refuse = self.refuse;
        Box::pin(async move {
            if let Some(error) = scripted {
                return Err(error);
            }
            match refuse {
                Some(error) => Err(error()),
                None => Ok(Secret::new(format!("tok-{n}").into_bytes())),
            }
        })
    }
    fn refresh(&self) -> BoxFuture<'_, Result<Secret, SyncError>> {
        self.refreshes.fetch_add(1, Ordering::SeqCst);
        if let Some(error) = self.refresh_first.lock().unwrap().pop_front() {
            return Box::pin(async move { Err(error) });
        }
        if let Some(error) = self.refresh_fails {
            return Box::pin(async move { Err(error()) });
        }
        let n = self.current.fetch_add(1, Ordering::SeqCst) + 1;
        Box::pin(async move { Ok(Secret::new(format!("tok-{n}").into_bytes())) })
    }
}

struct Conn {
    auth: Option<String>,
    ws: WebSocketStream<TcpStream>,
}

/// A refusal: status and `Retry-After`.
type Refusal = (StatusCode, Option<&'static str>);
/// Every handshake a scripted server saw, in order: when, and its `Authorization` header.
type Attempts = Arc<Mutex<Vec<(Instant, Option<String>)>>>;

/// Accepts connections; rejects the first `reject` handshakes with 401.
async fn server(reject: u32) -> (Url, mpsc::Receiver<Conn>) {
    server_with(reject, StatusCode::UNAUTHORIZED, None).await
}

/// Accepts connections; rejects the first `reject` handshakes with `status` (and `Retry-After` when given).
async fn server_with(
    reject: u32,
    status: StatusCode,
    retry_after: Option<&'static str>,
) -> (Url, mpsc::Receiver<Conn>) {
    let (url, conns, _) =
        scripted_server(move |n| (n <= reject).then_some((status, retry_after))).await;
    (url, conns)
}

/// Accepts or refuses handshake `n` (from 1) as `decide(n)` says, and records every handshake.
async fn scripted_server(
    decide: impl Fn(u32) -> Option<Refusal> + Send + 'static,
) -> (Url, mpsc::Receiver<Conn>, Attempts) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = Url::parse(&format!(
        "ws://{}/notifications/ws/json/1",
        listener.local_addr().unwrap()
    ))
    .unwrap();
    let (tx, rx) = mpsc::channel(8);
    let attempts: Attempts = Arc::new(Mutex::new(Vec::new()));
    let log = attempts.clone();
    tokio::spawn(async move {
        let mut seen = 0u32;
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            seen += 1;
            let refusal = decide(seen);
            let header = Arc::new(Mutex::new(None));
            let header_in = header.clone();
            let log_in = log.clone();
            // tungstenite's handshake `Callback` trait fixes this signature, `ErrorResponse` included.
            #[allow(clippy::result_large_err)]
            let callback =
                move |hs: &Request, reply: Response| -> Result<Response, ErrorResponse> {
                    let auth = hs
                        .headers()
                        .get("authorization")
                        .map(|v| v.to_str().unwrap().to_owned());
                    log_in.lock().unwrap().push((Instant::now(), auth.clone()));
                    *header_in.lock().unwrap() = auth;
                    match refusal {
                        Some((status, retry_after)) => {
                            let mut refusal = ErrorResponse::new(None);
                            *refusal.status_mut() = status;
                            if let Some(wait) = retry_after {
                                refusal
                                    .headers_mut()
                                    .insert("retry-after", HeaderValue::from_static(wait));
                            }
                            Err(refusal)
                        }
                        None => Ok(reply),
                    }
                };
            if let Ok(ws) = tokio_tungstenite::accept_hdr_async(stream, callback).await {
                let auth = header.lock().unwrap().clone();
                if tx.send(Conn { auth, ws }).await.is_err() {
                    return;
                }
            }
        }
    });
    (url, rx, attempts)
}

/// The next accepted connection; fails fast instead of hanging.
async fn accept(conns: &mut mpsc::Receiver<Conn>) -> Conn {
    accept_within(conns, Duration::from_secs(3)).await
}

async fn accept_within(conns: &mut mpsc::Receiver<Conn>, within: Duration) -> Conn {
    tokio::time::timeout(within, conns.recv())
        .await
        .expect("no websocket connection in time")
        .expect("server task ended")
}

fn config(timeout: Duration) -> HttpConfig {
    HttpConfig {
        user_agent: "Paperline/0.0.0 (Linux)".to_owned(),
        extra_ca_pem: None,
        timeout,
    }
}

fn http() -> Arc<Http> {
    Arc::new(Http::new_without_proxy(&config(Duration::from_secs(5))).unwrap())
}

fn spawn(
    http: Arc<Http>,
    url: Url,
    tokens: Arc<Tokens>,
) -> (Notifications, mpsc::Receiver<NotifyEvent>) {
    Notifications::spawn(&Handle::current(), http, url, tokens, OWN)
}

/// [`spawn`] with shrunken time limits.
fn spawn_timed(
    http: Arc<Http>,
    url: Url,
    tokens: Arc<Tokens>,
    timing: Timing,
) -> (Notifications, mpsc::Receiver<NotifyEvent>) {
    Notifications::spawn_timed(&Handle::current(), http, url, tokens, OWN, timing)
}

/// A keepalive of a few hundred milliseconds: ping after `ping_idle_ms` of silence, dead `pong_wait_ms` later.
fn keepalive(ping_idle_ms: u64, pong_wait_ms: u64) -> Timing {
    Timing {
        ping_idle: Duration::from_millis(ping_idle_ms),
        pong_wait: Duration::from_millis(pong_wait_ms),
        ..Timing::PRODUCT
    }
}

fn sync_complete(source: &str) -> Message {
    Message::text(format!(
        r#"{{"message":{{"attributes":{{"auth0UserID":"u","event":"SyncComplete","sourceDeviceDesc":"","sourceDeviceID":"{source}"}},"messageid":"1"}}}}"#
    ))
}

/// A foreign SyncComplete exactly `len` bytes long.
fn padded(len: usize) -> String {
    let head = r#"{"message":{"attributes":{"event":"SyncComplete","sourceDeviceID":"tablet-serial-0001","pad":""#;
    let tail = r#""}}}"#;
    let text = format!("{head}{}{tail}", "x".repeat(len - head.len() - tail.len()));
    assert_eq!(text.len(), len);
    text
}

async fn next(events: &mut mpsc::Receiver<NotifyEvent>, within: Duration) -> Option<NotifyEvent> {
    tokio::time::timeout(within, events.recv())
        .await
        .ok()
        .flatten()
}

async fn next_change(events: &mut mpsc::Receiver<NotifyEvent>, within: Duration) -> bool {
    let deadline = tokio::time::Instant::now() + within;
    while let Ok(Some(event)) = tokio::time::timeout_at(deadline, events.recv()).await {
        if event == NotifyEvent::RemoteChanged {
            return true;
        }
    }
    false
}

/// Whether the task ended (its channel closed) within `within`.
async fn ended(events: &mut mpsc::Receiver<NotifyEvent>, within: Duration) -> bool {
    matches!(tokio::time::timeout(within, events.recv()).await, Ok(None))
}

fn statuses(http: &Http) -> Vec<u16> {
    http.log().entries().iter().map(|e| e.status).collect()
}

#[tokio::test]
async fn the_handshake_carries_the_user_token() {
    let (url, mut conns) = server(0).await;
    let (_n, mut events) = spawn(http(), url, Tokens::new(false));
    let conn = accept(&mut conns).await;
    assert_eq!(conn.auth.as_deref(), Some("Bearer tok-1"));
    assert_eq!(
        next(&mut events, Duration::from_secs(2)).await,
        Some(NotifyEvent::Connected { first: true })
    );
}

#[tokio::test]
async fn a_foreign_sync_complete_becomes_one_change_after_the_debounce() {
    let (url, mut conns) = server(0).await;
    let (_n, mut events) = spawn(http(), url, Tokens::new(false));
    let mut conn = accept(&mut conns).await;
    assert_eq!(
        next(&mut events, Duration::from_secs(2)).await,
        Some(NotifyEvent::Connected { first: true })
    );
    let sent = Instant::now();
    conn.ws
        .send(sync_complete("33333333-0000-4000-8000-000000000001"))
        .await
        .unwrap();
    assert!(next_change(&mut events, Duration::from_secs(3)).await);
    let waited = sent.elapsed();
    assert!(
        waited >= Duration::from_millis(900) && waited < Duration::from_millis(2500),
        "{waited:?}"
    );
}

#[tokio::test]
async fn a_burst_collapses_into_one_change() {
    let (url, mut conns) = server(0).await;
    let (_n, mut events) = spawn(http(), url, Tokens::new(false));
    let mut conn = accept(&mut conns).await;
    for _ in 0..5 {
        conn.ws
            .send(sync_complete("tablet-serial-0001"))
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(60)).await;
    }
    assert!(next_change(&mut events, Duration::from_secs(3)).await);
    assert!(
        !next_change(&mut events, Duration::from_millis(1500)).await,
        "exactly one change for the burst"
    );
}

#[tokio::test]
async fn messages_from_this_device_are_ignored() {
    let (url, mut conns) = server(0).await;
    let (_n, mut events) = spawn(http(), url, Tokens::new(false));
    let mut conn = accept(&mut conns).await;
    conn.ws
        .send(sync_complete(&OWN.hyphenated().to_string().to_uppercase()))
        .await
        .unwrap();
    assert!(!next_change(&mut events, Duration::from_millis(1600)).await);
}

#[tokio::test]
async fn other_events_and_garbage_are_ignored() {
    let (url, mut conns) = server(0).await;
    let (_n, mut events) = spawn(http(), url, Tokens::new(false));
    let mut conn = accept(&mut conns).await;
    conn.ws
        .send(Message::text(
            r#"{"message":{"attributes":{"event":"DocAdded","sourceDeviceID":"x"}}}"#,
        ))
        .await
        .unwrap();
    conn.ws.send(Message::text("not json")).await.unwrap();
    conn.ws
        .send(Message::binary(vec![1u8, 2, 3]))
        .await
        .unwrap();
    assert!(!next_change(&mut events, Duration::from_millis(1600)).await);
}

#[tokio::test]
async fn a_closed_socket_reconnects() {
    let (url, mut conns) = server(0).await;
    let (_n, mut events) = spawn(http(), url, Tokens::new(false));
    let conn = accept(&mut conns).await;
    assert_eq!(
        next(&mut events, Duration::from_secs(2)).await,
        Some(NotifyEvent::Connected { first: true })
    );
    drop(conn);
    assert_eq!(
        next(&mut events, Duration::from_secs(2)).await,
        Some(NotifyEvent::Disconnected)
    );
    let second = accept(&mut conns).await;
    assert_eq!(second.auth.as_deref(), Some("Bearer tok-1"));
    assert_eq!(
        next(&mut events, Duration::from_secs(2)).await,
        Some(NotifyEvent::Connected { first: false })
    );
}

#[tokio::test]
async fn a_401_on_the_upgrade_refreshes_the_token_once() {
    let (url, mut conns) = server(1).await;
    let tokens = Tokens::new(false);
    let (_n, _events) = spawn(http(), url, tokens.clone());
    let conn = accept(&mut conns).await;
    assert_eq!(conn.auth.as_deref(), Some("Bearer tok-2"));
    assert_eq!(tokens.refreshes.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_429_on_the_upgrade_waits_at_least_its_retry_after() {
    let (url, mut conns) = server_with(1, StatusCode::TOO_MANY_REQUESTS, Some("2")).await;
    let started = Instant::now();
    let (_n, _events) = spawn(http(), url, Tokens::new(false));
    let conn = tokio::time::timeout(Duration::from_secs(6), conns.recv())
        .await
        .expect("reconnected after the 429")
        .expect("server task ended");
    assert_eq!(conn.auth.as_deref(), Some("Bearer tok-1"));
    assert!(
        started.elapsed() >= Duration::from_secs(2),
        "the own backoff is at most 1 s; Retry-After asked for 2 s: {:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn stop_closes_the_socket_and_does_not_reconnect() {
    let (url, mut conns) = server(0).await;
    let (notifications, mut events) = spawn(http(), url, Tokens::new(false));
    let mut conn = accept(&mut conns).await;
    assert_eq!(
        next(&mut events, Duration::from_secs(2)).await,
        Some(NotifyEvent::Connected { first: true })
    );
    notifications.stop();
    let closed = tokio::time::timeout(Duration::from_secs(2), conn.ws.next())
        .await
        .unwrap();
    assert!(matches!(
        closed,
        None | Some(Ok(Message::Close(_))) | Some(Err(_))
    ));
    assert!(
        tokio::time::timeout(Duration::from_secs(2), conns.recv())
            .await
            .is_err(),
        "no reconnect after stop"
    );
}

#[tokio::test]
async fn without_a_token_the_task_ends_without_connecting() {
    let (url, mut conns) = server(0).await;
    let (_n, mut events) = spawn(http(), url, Tokens::new(true));
    assert!(
        tokio::time::timeout(Duration::from_secs(1), conns.recv())
            .await
            .is_err()
    );
    assert_eq!(
        next(&mut events, Duration::from_millis(200)).await,
        None,
        "the channel closes when the task ends"
    );
}

#[tokio::test]
async fn a_dead_device_token_ends_the_task_instead_of_retrying() {
    let (url, mut conns) = server(0).await;
    let tokens = Tokens::dead();
    let (_n, mut events) = spawn(http(), url, tokens.clone());
    assert!(
        tokio::time::timeout(Duration::from_secs(1), conns.recv())
            .await
            .is_err(),
        "no upgrade is attempted"
    );
    assert!(
        matches!(
            tokio::time::timeout(Duration::from_secs(1), events.recv()).await,
            Ok(None)
        ),
        "the channel closed: the task ended"
    );
    assert_eq!(
        tokens.refreshes.load(Ordering::SeqCst),
        0,
        "and it asked for no new token"
    );
}

#[test]
fn messages_are_parsed_leniently() {
    let own = OWN.hyphenated().to_string();
    let rmfc = r#"{"message":{"attributes":{"auth0UserID":"u","event":"SyncComplete","sourceDeviceDesc":"","sourceDeviceID":"other"},"messageid":"1"}}"#;
    assert_eq!(parse(rmfc, &OWN), Parsed::ForeignSyncComplete);
    let official = r#"{"message":{"attributes":{"event":"SyncComplete","sourceDeviceID":"RM110-000","eventType":"SyncEventNotification","eventVersion":"1","orgID":"o","userID":"u"},"messageid":"2"}}"#;
    assert_eq!(parse(official, &OWN), Parsed::ForeignSyncComplete);
    assert_eq!(
        parse(
            r#"{"message":{"attributes":{"event":"SyncComplete"}}}"#,
            &OWN
        ),
        Parsed::ForeignSyncComplete,
        "no source: not ours"
    );
    let mine = format!(
        r#"{{"message":{{"attributes":{{"event":"SyncComplete","sourceDeviceID":"{}"}}}}}}"#,
        own.to_uppercase()
    );
    assert_eq!(parse(&mine, &OWN), Parsed::Own);
    for ignored in [
        r#"{"message":{"attributes":{"event":"DocAdded"}}}"#,
        "[]",
        "42",
        "not json",
        r#"{"message":"x"}"#,
    ] {
        assert_eq!(parse(ignored, &OWN), Parsed::Ignored, "{ignored}");
    }
    let huge = format!(
        r#"{{"message":{{"attributes":{{"event":"SyncComplete","pad":"{}"}}}}}}"#,
        "x".repeat(70 << 10)
    );
    assert_eq!(parse(&huge, &OWN), Parsed::Ignored);
}

/// RUSTSEC-2026-0650 (`crate::raw_value_trigger`): the deepest nesting a message within `MAX_MESSAGE` can carry,
/// beside the attributes Paperline reads, parsed on a product thread's stack. The key is plain data here, so the
/// message still counts; with serde_json's `raw_value` feature on, 1.0.157 refuses it and it is ignored.
#[test]
fn rustsec_2026_0650_nested_raw_values_in_a_message_return_cleanly() {
    use crate::raw_value_trigger::{by_feature, deepest, on_parse_stack, ran_in_child};
    if ran_in_child(
        "notify::tests::rustsec_2026_0650_nested_raw_values_in_a_message_return_cleanly",
    ) {
        return;
    }
    let message = |nested: &str| {
        format!(
            r#"{{"message":{{"attributes":{{"event":"SyncComplete","sourceDeviceID":"other","x":{nested}}}}}}}"#
        )
    };
    let (layers, nested) = deepest(|n| message(n).len() <= MAX_MESSAGE);
    let text = message(&nested);
    println!("message: {layers} layers, {} bytes", text.len());
    let parsed = on_parse_stack(move || parse(&text, &OWN));
    assert_eq!(
        parsed,
        by_feature(Parsed::ForeignSyncComplete, Parsed::Ignored)
    );
}

#[test]
fn reconnect_backoff_doubles_to_the_cap_with_jitter() {
    for attempt in 0..12u32 {
        let full = Duration::from_secs(1u64 << attempt.min(6)).min(RECONNECT_CAP);
        for jitter in [0u64, 1, 12_345, u64::MAX] {
            let delay = backoff(attempt, RECONNECT_CAP, jitter);
            assert!(
                delay >= full / 2 && delay <= full,
                "attempt {attempt}: {delay:?} not in [{:?}, {full:?}]",
                full / 2
            );
        }
    }
    assert_eq!(
        backoff(40, Duration::from_secs(300), 0),
        Duration::from_secs(150),
        "the engine's 5-minute cap"
    );
}

#[test]
fn the_poll_timer_follows_the_schedule() {
    let t0 = Instant::now();
    let manual = PollTimer::new(
        PollSchedule {
            interval: None,
            at_startup: false,
        },
        t0,
    );
    assert_eq!(manual.next_due(), None, "manual: no timer at all");
    assert!(!manual.startup_poll());
    let mut timer = PollTimer::new(PollSchedule::default(), t0);
    assert!(timer.startup_poll());
    assert_eq!(timer.next_due(), Some(t0 + Duration::from_secs(300)));
    timer.polled(t0 + Duration::from_secs(10));
    assert_eq!(timer.next_due(), Some(t0 + Duration::from_secs(310)));
    timer.set(PollSchedule {
        interval: Some(Duration::from_secs(900)),
        at_startup: true,
    });
    assert_eq!(timer.next_due(), Some(t0 + Duration::from_secs(910)));
    assert!(timer.focus(t0));
    assert!(!timer.focus(t0 + Duration::from_secs(29)));
    assert!(timer.focus(t0 + FOCUS_MIN));
}

// --- Beyond the brief's list: deviations and hardening (report, "Deviations") ---

#[tokio::test]
async fn a_refused_refreshed_token_is_retried_at_the_cap_without_another_refresh() {
    // Handshakes 1-4 and 6 on are refused with 401; handshake 5 is accepted.
    let (url, mut conns, attempts) =
        scripted_server(|n| (n != 5).then_some((StatusCode::UNAUTHORIZED, None))).await;
    let cap = Duration::from_millis(300);
    let tokens = Tokens::new(false);
    let (_n, mut events) = spawn_timed(
        http(),
        url,
        tokens.clone(),
        Timing {
            cap,
            ..Timing::PRODUCT
        },
    );
    let fifth = accept_within(&mut conns, Duration::from_secs(5)).await;
    assert_eq!(
        next(&mut events, Duration::from_secs(2)).await,
        Some(NotifyEvent::Connected { first: true }),
        "the task stayed alive through the refusals"
    );
    drop(fifth);
    for _ in 0..250 {
        if attempts.lock().unwrap().len() >= 8 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let seen = attempts.lock().unwrap().clone();
    let tokens_used: Vec<&str> = seen
        .iter()
        .take(8)
        .map(|(_, auth)| auth.as_deref().unwrap_or(""))
        .collect();
    assert_eq!(
        tokens_used,
        [
            "Bearer tok-1",
            "Bearer tok-2",
            "Bearer tok-2",
            "Bearer tok-2",
            "Bearer tok-2",
            "Bearer tok-2",
            "Bearer tok-3",
            "Bearer tok-3",
        ],
        "one refresh after the first 401; none while the refreshed token is refused; one more after an upgrade succeeded"
    );
    assert_eq!(tokens.refreshes.load(Ordering::SeqCst), 2);
    for pair in [(1, 2), (2, 3), (6, 7)] {
        let gap = seen[pair.1].0 - seen[pair.0].0;
        assert!(
            gap >= cap,
            "attempts {} and {} (both after a refused refreshed token) are a full cap apart: {gap:?}",
            pair.0 + 1,
            pair.1 + 1
        );
    }
}

#[tokio::test]
async fn a_refresh_that_failed_is_tried_again_on_the_next_401() {
    let (url, mut conns) = server(2).await;
    let tokens = Tokens::new(false);
    tokens
        .refresh_first
        .lock()
        .unwrap()
        .push_back(SyncError::Network);
    let (_n, _events) = spawn(http(), url, tokens.clone());
    let conn = accept_within(&mut conns, Duration::from_secs(5)).await;
    assert_eq!(
        conn.auth.as_deref(),
        Some("Bearer tok-2"),
        "the second 401 came with a token that was never refreshed, so it refreshes"
    );
    assert_eq!(tokens.refreshes.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn a_refresh_that_finds_the_device_revoked_ends_the_task() {
    let (url, mut conns) = server(1).await;
    let tokens = Tokens::with(None, Vec::new(), Some(|| SyncError::Unauthorized));
    let http = http();
    let (_n, mut events) = spawn(http.clone(), url, tokens.clone());
    assert!(ended(&mut events, Duration::from_secs(3)).await);
    assert_eq!(
        statuses(&http),
        [401],
        "no upgrade after user/new said the device is gone"
    );
    assert!(conns.try_recv().is_err());
    assert_eq!(tokens.refreshes.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_429_from_the_token_source_waits_at_least_its_retry_after() {
    let (url, mut conns) = server(0).await;
    let tokens = Tokens::with(
        None,
        vec![SyncError::TooManyRequests {
            retry_after_s: Some(2),
        }],
        None,
    );
    let started = Instant::now();
    let (_n, _events) = spawn(http(), url, tokens.clone());
    let conn = accept_within(&mut conns, Duration::from_secs(6)).await;
    assert!(
        started.elapsed() >= Duration::from_secs(2),
        "user/new's Retry-After (2 s) outlasts the own backoff (at most 1 s): {:?}",
        started.elapsed()
    );
    assert_eq!(conn.auth.as_deref(), Some("Bearer tok-1"));
    assert_eq!(tokens.bearers.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn an_untrusted_certificate_ends_the_task() {
    // From the token source: user/new came from a certificate Paperline does not trust.
    let (url, _conns) = server(0).await;
    let tokens = Tokens::with(
        Some(|| SyncError::Tls {
            fingerprint_sha256: String::new(),
        }),
        Vec::new(),
        None,
    );
    let http_a = http();
    let (_a, mut events) = spawn(http_a.clone(), url, tokens.clone());
    assert!(ended(&mut events, Duration::from_secs(2)).await);
    assert_eq!(http_a.log().counts().ws_upgrade, 0);
    assert_eq!(tokens.bearers.load(Ordering::SeqCst), 1);

    // From the upgrade itself: the notification host presents an untrusted certificate.
    let tls = crate::http::tests::tls_server();
    let mut wss = tls.url.clone();
    wss.set_scheme("wss").unwrap();
    wss.set_path("/notifications/ws/json/1");
    let http_b = http();
    let (_b, mut events) = spawn(http_b.clone(), wss, Tokens::new(false));
    assert!(
        ended(&mut events, Duration::from_secs(3)).await,
        "no retry against a certificate only the user can accept"
    );
    assert_eq!(
        statuses(&http_b),
        [0],
        "one attempt, refused before any HTTP"
    );
}

#[tokio::test]
async fn a_socket_that_closes_at_once_backs_off_like_a_failed_upgrade() {
    let (url, mut conns) = server(0).await;
    let (_n, _events) = spawn(http(), url, Tokens::new(false));
    let mut at = Vec::new();
    for _ in 0..4 {
        let conn = accept_within(&mut conns, Duration::from_secs(6)).await;
        at.push(Instant::now());
        drop(conn);
    }
    let gap = at[3] - at[2];
    assert!(
        gap >= Duration::from_secs(2),
        "the third short-lived socket waits backoff(2) >= 2 s, not a reset 0.5-1 s: {gap:?}"
    );
}

#[test]
fn the_backoff_resets_only_after_a_stable_connection() {
    assert_eq!(
        attempt_after(5, STABLE - Duration::from_millis(1), STABLE),
        5,
        "a socket that closed within 15 s keeps the backoff growing"
    );
    assert_eq!(
        attempt_after(5, STABLE, STABLE),
        0,
        "one that stayed up 15 s resets it"
    );
    assert_eq!(attempt_after(0, Duration::ZERO, STABLE), 0);
}

#[test]
fn the_product_keepalive_and_backoff_limits() {
    assert_eq!(
        PING_IDLE,
        Duration::from_secs(45),
        "under nginx's 60 s idle close"
    );
    assert_eq!(PONG_WAIT, Duration::from_secs(20));
    assert_eq!(STABLE, Duration::from_secs(15));
    assert_eq!(RECONNECT_CAP, Duration::from_secs(60));
    assert_eq!(
        Timing::PRODUCT,
        Timing {
            ping_idle: PING_IDLE,
            pong_wait: PONG_WAIT,
            stable: STABLE,
            cap: RECONNECT_CAP,
        }
    );
}

#[tokio::test]
async fn a_socket_that_stayed_up_resets_the_backoff() {
    let (url, mut conns) = server(0).await;
    let stable = Duration::from_millis(300);
    let (_n, _events) = spawn_timed(
        http(),
        url,
        Tokens::new(false),
        Timing {
            stable,
            ..Timing::PRODUCT
        },
    );
    // Two sockets closed at once grow the backoff to attempt 2 (2-4 s) ...
    for _ in 0..2 {
        drop(accept_within(&mut conns, Duration::from_secs(4)).await);
    }
    // ... and a socket that stays up past `stable` brings it back to attempt 0 (0.5-1 s).
    let held = accept_within(&mut conns, Duration::from_secs(4)).await;
    tokio::time::sleep(stable * 2).await;
    drop(held);
    let closed = Instant::now();
    let _next = accept_within(&mut conns, Duration::from_secs(5)).await;
    let gap = closed.elapsed();
    assert!(
        gap < Duration::from_millis(1900),
        "reconnected at the reset backoff (at most 1 s), not attempt 2's (at least 2 s): {gap:?}"
    );
}

#[tokio::test]
async fn a_change_pending_when_the_socket_closes_is_not_lost() {
    let (url, mut conns) = server(0).await;
    let (_n, mut events) = spawn(http(), url, Tokens::new(false));
    let mut conn = accept(&mut conns).await;
    assert_eq!(
        next(&mut events, Duration::from_secs(2)).await,
        Some(NotifyEvent::Connected { first: true })
    );
    conn.ws
        .send(sync_complete("tablet-serial-0001"))
        .await
        .unwrap();
    drop(conn);
    assert_eq!(
        next(&mut events, Duration::from_secs(2)).await,
        Some(NotifyEvent::RemoteChanged),
        "the change is reported when the socket closes, not lost with it"
    );
    assert_eq!(
        next(&mut events, Duration::from_secs(2)).await,
        Some(NotifyEvent::Disconnected)
    );
}

#[test]
fn parse_reads_messages_up_to_64_kib() {
    assert_eq!(
        parse(&padded(MAX_MESSAGE), &OWN),
        Parsed::ForeignSyncComplete
    );
    assert_eq!(parse(&padded(MAX_MESSAGE + 1), &OWN), Parsed::Ignored);
}

#[tokio::test]
async fn an_oversized_message_drops_the_socket_and_one_within_the_limit_still_counts() {
    let (url, mut conns) = server(0).await;
    let (_n, mut events) = spawn(http(), url, Tokens::new(false));
    let mut conn = accept(&mut conns).await;
    assert_eq!(
        next(&mut events, Duration::from_secs(2)).await,
        Some(NotifyEvent::Connected { first: true })
    );
    // The client may drop the socket before the whole frame is written: the send's result does not matter.
    let _ = conn.ws.send(Message::text(padded(70 << 10))).await;
    assert_eq!(
        next(&mut events, Duration::from_secs(2)).await,
        Some(NotifyEvent::Disconnected),
        "a frame over 64 KiB is refused at its header (WebSocketConfig limits in Http::websocket)"
    );
    // Positive control: a message just under the limit is read and counts.
    let mut second = accept(&mut conns).await;
    assert_eq!(
        next(&mut events, Duration::from_secs(2)).await,
        Some(NotifyEvent::Connected { first: false })
    );
    second
        .ws
        .send(Message::text(padded(60 << 10)))
        .await
        .unwrap();
    assert!(next_change(&mut events, Duration::from_secs(3)).await);
}

#[tokio::test]
async fn pings_are_answered_and_ignored() {
    let (url, mut conns) = server(0).await;
    let (_n, mut events) = spawn(http(), url, Tokens::new(false));
    let mut conn = accept(&mut conns).await;
    assert_eq!(
        next(&mut events, Duration::from_secs(2)).await,
        Some(NotifyEvent::Connected { first: true })
    );
    conn.ws
        .send(Message::Ping(Bytes::from_static(b"are you there")))
        .await
        .unwrap();
    let reply = tokio::time::timeout(Duration::from_secs(2), conn.ws.next())
        .await
        .expect("a reply within 2 s");
    assert!(
        matches!(&reply, Some(Ok(Message::Pong(payload))) if payload.as_ref() == b"are you there"),
        "{reply:?}"
    );
    assert_eq!(
        next(&mut events, Duration::from_millis(1500)).await,
        None,
        "no change and no disconnect"
    );
}

#[tokio::test]
async fn failed_upgrades_report_nothing_and_the_first_connection_is_first() {
    let (url, mut conns) = server_with(2, StatusCode::SERVICE_UNAVAILABLE, None).await;
    let http = http();
    let (_n, mut events) = spawn(http.clone(), url, Tokens::new(false));
    let _conn = accept_within(&mut conns, Duration::from_secs(6)).await;
    assert_eq!(
        next(&mut events, Duration::from_secs(2)).await,
        Some(NotifyEvent::Connected { first: true }),
        "refused upgrades send no event: polling alone covers them ('poll only'), nothing reads as an outage"
    );
    assert_eq!(statuses(&http), [503, 503, 101]);
}

#[tokio::test]
async fn stop_during_the_upgrade_ends_the_task_at_once() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = Url::parse(&format!(
        "ws://{}/notifications/ws/json/1",
        listener.local_addr().unwrap()
    ))
    .unwrap();
    let (held_tx, held_rx) = oneshot::channel();
    tokio::spawn(async move {
        // Accepts the connection and never answers the handshake.
        let (stream, _) = listener.accept().await.unwrap();
        let _ = held_tx.send(stream);
    });
    let http = Arc::new(Http::new_without_proxy(&config(Duration::from_secs(30))).unwrap());
    let (notifications, mut events) = spawn(http, url, Tokens::new(false));
    let _held = tokio::time::timeout(Duration::from_secs(3), held_rx)
        .await
        .expect("the task connected")
        .unwrap();
    notifications.stop();
    assert!(
        ended(&mut events, Duration::from_secs(3)).await,
        "the task ended without waiting out the 30 s handshake timeout"
    );
}

#[tokio::test]
async fn stop_ends_a_long_wait_at_once() {
    let (url, _conns) = server_with(1, StatusCode::TOO_MANY_REQUESTS, Some("3600")).await;
    let http = http();
    let (notifications, mut events) = spawn(http.clone(), url, Tokens::new(false));
    for _ in 0..150 {
        if http.log().counts().ws_upgrade == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(statuses(&http), [429]);
    notifications.stop();
    assert!(
        ended(&mut events, Duration::from_secs(2)).await,
        "stop ends the hour's wait"
    );
}

#[tokio::test]
async fn dropping_the_handle_stops_the_task() {
    let (url, mut conns) = server(0).await;
    let (notifications, mut events) = spawn(http(), url, Tokens::new(false));
    let mut conn = accept(&mut conns).await;
    assert_eq!(
        next(&mut events, Duration::from_secs(2)).await,
        Some(NotifyEvent::Connected { first: true })
    );
    drop(notifications);
    let closed = tokio::time::timeout(Duration::from_secs(2), conn.ws.next())
        .await
        .expect("the socket closed");
    assert!(matches!(
        closed,
        None | Some(Ok(Message::Close(_))) | Some(Err(_))
    ));
    assert!(ended(&mut events, Duration::from_secs(2)).await);
}

#[test]
fn the_task_and_its_handle_can_move_between_threads() {
    fn send<T: Send>(_: &T) {}
    fn send_sync<T: Send + Sync>() {}
    send_sync::<Notifications>();
    send_sync::<PollTimer>();
    let (tx, _rx) = mpsc::channel(1);
    let url = Url::parse("ws://127.0.0.1:9/notifications/ws/json/1").unwrap();
    let task = run(
        http(),
        url,
        Tokens::new(false),
        OWN,
        tx,
        CancellationToken::new(),
        Timing::PRODUCT,
    );
    send(&task);
}

#[test]
fn the_poll_timer_never_overflows() {
    let t0 = Instant::now();
    let mut timer = PollTimer::new(
        PollSchedule {
            interval: Some(Duration::MAX),
            at_startup: true,
        },
        t0,
    );
    assert_eq!(
        timer.next_due(),
        None,
        "an interval past the end of time is no timer, not a panic"
    );
    timer.polled(t0 + Duration::from_secs(1));
    assert_eq!(timer.next_due(), None);
}

// --- Fix round 1 (review I2/I4 keepalive, m1 close handshake) ---

#[tokio::test]
async fn a_socket_that_stops_answering_is_found_dead_and_replaced() {
    let (url, mut conns) = server(0).await;
    // Taken before the task exists: its keepalive clock starts later, so the 700 ms below is a true lower
    // bound whatever the scheduler does.
    let started = Instant::now();
    let (_n, mut events) = spawn_timed(http(), url, Tokens::new(false), keepalive(300, 400));
    // Accepted, then never read again: no pong, no FIN, no RST.
    let mut silent = accept(&mut conns).await;
    assert_eq!(
        next(&mut events, Duration::from_secs(2)).await,
        Some(NotifyEvent::Connected { first: true })
    );
    assert_eq!(
        next(&mut events, Duration::from_secs(3)).await,
        Some(NotifyEvent::Disconnected),
        "300 ms of silence, a ping, then 400 ms without a frame: dead"
    );
    let detected = started.elapsed();
    eprintln!("dead socket detected {detected:?} after spawn (300 ms idle + 400 ms pong wait)");
    assert!(
        detected >= Duration::from_millis(700),
        "not before the ping's deadline: {detected:?}"
    );
    assert!(
        detected < Duration::from_secs(2),
        "within one keepalive cycle plus scheduling, not some later event: {detected:?}"
    );
    let _second = accept(&mut conns).await;
    assert_eq!(
        next(&mut events, Duration::from_secs(2)).await,
        Some(NotifyEvent::Connected { first: false }),
        "reconnected through the normal backoff"
    );
    let sent = tokio::time::timeout(Duration::from_secs(2), silent.ws.next())
        .await
        .expect("the silent socket holds what the client sent");
    assert!(
        matches!(sent, Some(Ok(Message::Ping(_)))),
        "the client pinged the silent socket: {sent:?}"
    );
}

#[tokio::test]
async fn a_healthy_idle_socket_stays_open_across_ping_intervals() {
    let (url, mut conns) = server(0).await;
    let http = http();
    // A long pong wait costs nothing here (each pong comes back at once) and leaves no window for a false
    // `Dead` on a loaded host (re-review N1).
    let (_n, mut events) = spawn_timed(http.clone(), url, Tokens::new(false), keepalive(300, 2000));
    let mut conn = accept(&mut conns).await;
    assert_eq!(
        next(&mut events, Duration::from_secs(2)).await,
        Some(NotifyEvent::Connected { first: true })
    );
    // The server keeps reading, so tungstenite answers every ping; it counts them.
    let pings = Arc::new(AtomicU32::new(0));
    let counted = pings.clone();
    let reader = tokio::spawn(async move {
        while let Some(Ok(message)) = conn.ws.next().await {
            if matches!(message, Message::Ping(_)) {
                counted.fetch_add(1, Ordering::SeqCst);
            }
        }
    });
    assert_eq!(
        next(&mut events, Duration::from_millis(2500)).await,
        None,
        "no disconnect and no change in 2.5 s"
    );
    let pinged = pings.load(Ordering::SeqCst);
    assert!(
        (3..=10).contains(&pinged),
        "one ping per 300 ms of silence, each answered, no ping storm: {pinged}"
    );
    assert_eq!(http.log().counts().ws_upgrade, 1, "one socket throughout");
    assert!(conns.try_recv().is_err());
    reader.abort();
}

#[tokio::test]
async fn a_server_that_never_answers_pings_but_keeps_sending_stays_connected() {
    let (url, mut conns) = server(0).await;
    let http = http();
    let (_n, mut events) = spawn_timed(http.clone(), url, Tokens::new(false), keepalive(200, 600));
    let mut conn = accept(&mut conns).await;
    assert_eq!(
        next(&mut events, Duration::from_secs(2)).await,
        Some(NotifyEvent::Connected { first: true })
    );
    // Never read (so no ping is answered); a message that is not a change every 250 ms.
    for _ in 0..10 {
        tokio::time::sleep(Duration::from_millis(250)).await;
        conn.ws
            .send(Message::text(
                r#"{"message":{"attributes":{"event":"DocAdded"}}}"#,
            ))
            .await
            .unwrap();
    }
    assert_eq!(
        next(&mut events, Duration::from_millis(300)).await,
        None,
        "any frame proves the socket alive, not only a pong"
    );
    assert_eq!(http.log().counts().ws_upgrade, 1);
    let sent = tokio::time::timeout(Duration::from_secs(2), conn.ws.next())
        .await
        .expect("the client's pings are queued at the server");
    assert!(
        matches!(sent, Some(Ok(Message::Ping(_)))),
        "the client did ping, unanswered: {sent:?}"
    );
}

#[tokio::test]
async fn a_close_from_the_server_is_answered() {
    let (url, mut conns) = server(0).await;
    let (_n, mut events) = spawn(http(), url, Tokens::new(false));
    let mut conn = accept(&mut conns).await;
    assert_eq!(
        next(&mut events, Duration::from_secs(2)).await,
        Some(NotifyEvent::Connected { first: true })
    );
    conn.ws.close(None).await.unwrap();
    let reply = tokio::time::timeout(Duration::from_secs(2), conn.ws.next())
        .await
        .expect("the client answered or hung up within 2 s");
    assert!(
        matches!(reply, Some(Ok(Message::Close(_)))),
        "a close handshake, not a bare TCP close: {reply:?}"
    );
    assert_eq!(
        next(&mut events, Duration::from_secs(2)).await,
        Some(NotifyEvent::Disconnected)
    );
}

// --- Fix round 2 (re-review N2: why a socket ended is logged) ---

/// The events of the test's own thread as `LEVEL field=value …` lines (pl-sync has no tracing-subscriber; the
/// same minimal subscriber as the mirror tests). The task runs on the test's thread (current-thread runtime).
#[derive(Clone)]
struct Logs(Arc<Mutex<Vec<String>>>);

impl Default for Logs {
    /// A new capture, made after the process-wide interest floor (G9, `crate::test_log`).
    fn default() -> Self {
        crate::test_log::install_interest_floor();
        Logs(Arc::default())
    }
}

impl Logs {
    /// The "socket ended" lines, in order.
    fn ended(&self) -> Vec<String> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .filter(|line| line.contains("notification socket ended"))
            .cloned()
            .collect()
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

#[tokio::test]
async fn why_a_socket_ended_is_logged_without_url_or_token() {
    let logs = Logs::default();
    let _capture = tracing::subscriber::set_default(logs.clone());
    let (url, mut conns) = server(0).await;
    let (_n, mut events) = spawn_timed(http(), url, Tokens::new(false), keepalive(300, 400));
    // First socket: never answers, so the keepalive finds it dead.
    let _silent = accept(&mut conns).await;
    assert_eq!(
        next(&mut events, Duration::from_secs(2)).await,
        Some(NotifyEvent::Connected { first: true })
    );
    assert_eq!(
        next(&mut events, Duration::from_secs(3)).await,
        Some(NotifyEvent::Disconnected)
    );
    // Second socket: the server closes it (what B8 must tell apart from a keepalive death).
    let mut closing = accept(&mut conns).await;
    assert_eq!(
        next(&mut events, Duration::from_secs(2)).await,
        Some(NotifyEvent::Connected { first: false })
    );
    closing.ws.close(None).await.unwrap();
    assert_eq!(
        next(&mut events, Duration::from_secs(2)).await,
        Some(NotifyEvent::Disconnected)
    );
    let ended = logs.ended();
    assert_eq!(ended.len(), 2, "{ended:?}");
    assert!(
        ended[0].starts_with("DEBUG")
            && ended[0].contains("ended=Dead")
            && ended[0].contains("lasted_ms="),
        "{ended:?}"
    );
    assert!(ended[1].contains("ended=ClosedByServer"), "{ended:?}");
    for line in logs.0.lock().unwrap().iter() {
        assert!(
            !line.contains("tok-") && !line.contains("127.0.0.1") && !line.contains("ws://"),
            "no token, host or URL in any line: {line}"
        );
    }
}
