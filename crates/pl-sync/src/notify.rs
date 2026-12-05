// SPDX-License-Identifier: AGPL-3.0-or-later
//! Notifications and polling triggers (spec §6.6; R2 §6). The websocket tells Paperline that
//! another device synced; polling stays mandatory because delivery is best-effort.
//!
//! **The task.** [`Notifications::spawn`] runs one task that holds the socket
//! `GET {sync}/notifications/ws/json/1`, with the user token on the handshake (`Http::websocket`: one
//! `ws_upgrade` in the transport log per attempt), and reports [`NotifyEvent`]s to the engine (B6) over
//! a bounded channel. It acts only on a `SyncComplete` from another device and turns a burst of them
//! into one `RemoteChanged`, 1 s after the first. It sends nothing but the upgrade, its keepalive pings,
//! tungstenite's automatic replies to the server's pings, and a close frame (when stopped, when the
//! server closes, and when the socket is found dead).
//!
//! **Keepalive and idle cost (P16, P22).** Spec P22 allows timer wakeups only for the poll interval and
//! the websocket (controller decision 2026-12-05). While connected the task holds at most two timers: the
//! keepalive deadline, and the 1 s debounce, which exists only after a SyncComplete. After 45 s
//! without a frame from the server ([`PING_IDLE`], under nginx's default 60 s idle close) it sends a
//! ping; if no frame of any kind (a message, a ping or a pong) arrives within 20 s after that
//! ([`PONG_WAIT`]), the socket is dead and is replaced through the normal backoff. Any received frame
//! resets the clock. This finds a path that died without a FIN or RST (a network change under a
//! laptop, an expired NAT mapping), which rmfakecloud's silence (it sends no pings, R2 §6) would hide.
//!
//! **Reconnects.** A closed socket or a failed attempt waits [`backoff`] (1 s doubling to 60 s, uniform
//! in `[d/2, d]`), or the `Retry-After` of a 429 (on the upgrade or on `user/new`) when that is longer.
//! The backoff resets after a socket stayed up 15 s ([`STABLE`]), so a server that closes every socket
//! at once is retried with the growing backoff, while a socket a proxy closes after a while comes back
//! within a second. Each attempt takes the token from the `TokenSource` (which refreshes it at 80 % of
//! its life). A 401 on the upgrade refreshes it once; if the refreshed token is refused too, the task
//! keeps the cached token and retries every 60 s (the cap), refreshing again only after an upgrade has
//! succeeded, so a server that refuses the websocket costs one upgrade a minute and no `user/new` POST.
//!
//! **When the task ends.** On [`Notifications::stop`] or drop; when the token source says the account
//! cannot be used (`NotPaired`, `Sync10`, `Unauthorized`: with a revoked device token every attempt
//! would be one more `user/new` POST); and on an untrusted certificate (`Tls`), which only the user can
//! accept. The channel then closes, and the engine starts a new task after pairing and after its next
//! successful poll (B6).
//!
//! **Proxies.** tokio-tungstenite opens the socket, not reqwest, so notifications **ignore the proxy
//! environment** (`HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY`, `NO_PROXY`) and always connect directly
//! (`http.rs`, "Proxies"). Behind a proxy that blocks direct connections every upgrade fails: the task
//! keeps retrying at the backoff cap and reports nothing for a failed upgrade, so Paperline runs on
//! polling alone ("poll only"), and nothing here reads as an outage. Whether the server is reachable
//! is decided by polls (B6), never by this task.
//!
//! **Limits.** `Http::websocket` caps a frame and a message at 64 KiB: a larger one is refused at its
//! header and drops the socket (then the usual reconnect), so a server cannot make Paperline buffer
//! more; [`parse`] checks the same limit itself. It also caps what waits to be written at 4 KiB, so a
//! server that sends pings and never reads cannot grow the pong backlog.

mod schedule;
#[cfg(test)]
mod tests;

use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use serde_json::Value;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;
use tokio_util::sync::CancellationToken;
use url::Url;
use uuid::Uuid;

#[allow(unused_imports)] // B6 (engine) names it `notify::PollTimer`
pub(crate) use schedule::PollTimer;

use crate::error::SyncError;
use crate::http::{Http, WsStream};
use crate::transport::TokenSource;

/// SyncComplete bursts collapse into one mirror this long after the first message.
const DEBOUNCE: Duration = Duration::from_secs(1);
/// Longest notification message read.
const MAX_MESSAGE: usize = 64 << 10;
/// Reconnect backoff cap (spec §6.6).
pub(crate) const RECONNECT_CAP: Duration = Duration::from_secs(60);
/// A socket that stayed up this long resets the reconnect backoff.
const STABLE: Duration = Duration::from_secs(15);
/// A client ping goes out after this long without a frame from the server.
const PING_IDLE: Duration = Duration::from_secs(45);
/// After a ping, a socket that delivers no frame of any kind for this long is dead.
const PONG_WAIT: Duration = Duration::from_secs(20);
/// Longest a stopped task waits to hand its close frame to a peer that does not read.
const CLOSE_WAIT: Duration = Duration::from_secs(1);
/// Events the engine has not read yet; a full channel holds the task back (it never drops an event).
const EVENT_QUEUE: usize = 16;

/// The task's time limits: [`Timing::PRODUCT`] in the product; tests shrink them to prove each is
/// wired in (like `http::Limits`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Timing {
    /// [`PING_IDLE`].
    ping_idle: Duration,
    /// [`PONG_WAIT`].
    pong_wait: Duration,
    /// [`STABLE`].
    stable: Duration,
    /// [`RECONNECT_CAP`]: the backoff's cap, and the spacing of retries once a refreshed token was refused.
    cap: Duration,
}

impl Timing {
    /// The product's limits.
    const PRODUCT: Timing = Timing {
        ping_idle: PING_IDLE,
        pong_wait: PONG_WAIT,
        stable: STABLE,
        cap: RECONNECT_CAP,
    };
}

/// When to poll (Settings → Account & sync, `sync.interval_min`, `sync.at_startup`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PollSchedule {
    /// Poll interval; `None` = manual.
    pub interval: Option<Duration>,
    /// Poll once at startup.
    pub at_startup: bool,
}

impl Default for PollSchedule {
    fn default() -> PollSchedule {
        PollSchedule {
            interval: Some(Duration::from_secs(300)),
            at_startup: true,
        }
    }
}

/// What the notification task reports to the engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NotifyEvent {
    /// The socket is up; `first` is false after a reconnect (which triggers a poll).
    Connected {
        /// First connection of this task.
        first: bool,
    },
    /// The socket closed (the task reconnects by itself).
    Disconnected,
    /// Another device synced (debounced).
    RemoteChanged,
}

/// How one text message was read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Parsed {
    /// A SyncComplete from another device.
    ForeignSyncComplete,
    /// A SyncComplete Paperline caused itself.
    Own,
    /// Anything else.
    Ignored,
}

/// The running notification task: stopped by [`Notifications::stop`] or when dropped.
pub struct Notifications {
    cancel: CancellationToken,
}

/// Reads one text message leniently (R2 §6): only `message.attributes.event == "SyncComplete"` counts,
/// and one whose `sourceDeviceID` is `own` (any case, surrounding spaces ignored) is Paperline's own.
/// A message over 64 KiB, anything that is not JSON and every other event are `Ignored`.
pub(crate) fn parse(text: &str, own: &Uuid) -> Parsed {
    if text.len() > MAX_MESSAGE {
        return Parsed::Ignored;
    }
    let Ok(value) = serde_json::from_str::<Value>(text) else {
        return Parsed::Ignored;
    };
    let Some(attributes) = value.get("message").and_then(|m| m.get("attributes")) else {
        return Parsed::Ignored;
    };
    if attributes.get("event").and_then(Value::as_str) != Some("SyncComplete") {
        return Parsed::Ignored;
    }
    let mut buffer = Uuid::encode_buffer();
    let own = own.hyphenated().encode_lower(&mut buffer);
    match attributes.get("sourceDeviceID").and_then(Value::as_str) {
        Some(source) if source.trim().eq_ignore_ascii_case(own) => Parsed::Own,
        _ => Parsed::ForeignSyncComplete,
    }
}

/// The delay before reconnect attempt `attempt` (from 0): uniform in `[d/2, d]` by `jitter`, where
/// `d = min(cap, 2^attempt s)`. B6 uses it with its own 5-minute cap.
pub(crate) fn backoff(attempt: u32, cap: Duration, jitter: u64) -> Duration {
    let cap_ms = u64::try_from(cap.as_millis()).unwrap_or(u64::MAX);
    let full = 1000u64.saturating_mul(1u64 << attempt.min(20)).min(cap_ms);
    let half = full / 2;
    Duration::from_millis(half + jitter % (full - half + 1))
}

/// The backoff attempt after a socket that stayed up `lasted`: back to 0 once it lasted `stable`
/// ([`STABLE`]), unchanged otherwise, so a server that accepts every upgrade and closes the socket at once
/// is retried with the same growing backoff as one that refuses the upgrade.
fn attempt_after(attempt: u32, lasted: Duration, stable: Duration) -> u32 {
    if lasted >= stable { 0 } else { attempt }
}

/// A random value for jitter (std only: a fresh `RandomState` is randomly keyed).
pub(crate) fn jitter() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u128(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0),
    );
    hasher.finish()
}

impl Notifications {
    /// Starts the task on `rt`: it connects to `url` (`ServerKind::notifications_url`) with the tokens of
    /// `tokens`, skips messages from `own_device`, and reports on the returned channel, which closes when
    /// the task ends (module doc, "When the task ends").
    #[allow(dead_code)] // B6 (engine) starts it after pairing, at startup and after a successful poll
    pub(crate) fn spawn(
        rt: &tokio::runtime::Handle,
        http: Arc<Http>,
        url: Url,
        tokens: Arc<dyn TokenSource>,
        own_device: Uuid,
    ) -> (Notifications, mpsc::Receiver<NotifyEvent>) {
        Notifications::spawn_timed(rt, http, url, tokens, own_device, Timing::PRODUCT)
    }

    /// [`Notifications::spawn`] with other time limits (tests).
    fn spawn_timed(
        rt: &tokio::runtime::Handle,
        http: Arc<Http>,
        url: Url,
        tokens: Arc<dyn TokenSource>,
        own_device: Uuid,
        timing: Timing,
    ) -> (Notifications, mpsc::Receiver<NotifyEvent>) {
        let cancel = CancellationToken::new();
        let (tx, rx) = mpsc::channel(EVENT_QUEUE);
        rt.spawn(run(
            http,
            url,
            tokens,
            own_device,
            tx,
            cancel.clone(),
            timing,
        ));
        (Notifications { cancel }, rx)
    }

    /// Closes the socket and ends the task.
    #[allow(dead_code)] // B6 (engine) stops it on unpair and shutdown
    pub(crate) fn stop(&self) {
        self.cancel.cancel();
    }
}

impl Drop for Notifications {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

/// Why one connection attempt failed.
enum Failure {
    /// The token source refused.
    Token(SyncError),
    /// The upgrade failed.
    Upgrade(SyncError),
}

/// How [`serve`] and [`read`] ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ended {
    /// The socket broke or ended without a close frame: reconnect.
    Broken,
    /// The server sent a close frame: answer it, then reconnect.
    ClosedByServer,
    /// No frame of any kind after a keepalive ping: close it, then reconnect.
    Dead,
    /// The task was stopped, or the engine dropped the receiver: close the socket and end.
    Stopped,
}

/// Errors after which retrying is pointless until the engine starts a new task (module doc).
fn ends_task(error: &SyncError) -> bool {
    matches!(
        error,
        SyncError::NotPaired | SyncError::Sync10 | SyncError::Unauthorized | SyncError::Tls { .. }
    )
}

fn ending(error: &SyncError) {
    tracing::info!(%error, "notifications stopped; polling continues");
}

async fn connect(http: &Http, url: &Url, tokens: &dyn TokenSource) -> Result<WsStream, Failure> {
    let token = tokens.bearer().await.map_err(Failure::Token)?;
    http.websocket(url, &token).await.map_err(Failure::Upgrade)
}

/// The task: connect, serve, reconnect with backoff, until stopped or a reason to end (module doc).
/// Every wait (token, upgrade, refresh, backoff, a full event channel) ends at once when stopped.
async fn run(
    http: Arc<Http>,
    url: Url,
    tokens: Arc<dyn TokenSource>,
    own: Uuid,
    events: mpsc::Sender<NotifyEvent>,
    cancel: CancellationToken,
    timing: Timing,
) {
    let mut attempt: u32 = 0;
    let mut first = true;
    // A 401 on the upgrade led to a refreshed token. Until an upgrade succeeds, a further 401 refreshes
    // nothing: the task retries at the cap with the cached token (module doc, "Reconnects").
    let mut refreshed = false;
    loop {
        let Some(outcome) = cancel
            .run_until_cancelled(connect(&http, &url, tokens.as_ref()))
            .await
        else {
            return;
        };
        // The least the next attempt waits: the server's Retry-After, or the cap after a refused refreshed token.
        let floor = match outcome {
            Ok(stream) => {
                refreshed = false;
                let since = Instant::now();
                let ended = serve(stream, first, &own, &events, &cancel, &timing).await;
                first = false;
                let lasted = since.elapsed();
                // Why, and after how long: tells a keepalive death (`Dead`, e.g. a server that never answers
                // pings, B8's checklist) from a server's close or a broken socket. Ids and numbers only.
                tracing::debug!(
                    ended = ?ended,
                    lasted_ms = u64::try_from(lasted.as_millis()).unwrap_or(u64::MAX),
                    "notification socket ended"
                );
                if ended == Ended::Stopped
                    || !emit(&events, &cancel, NotifyEvent::Disconnected).await
                {
                    return;
                }
                attempt = attempt_after(attempt, lasted, timing.stable);
                None
            }
            Err(Failure::Token(error)) if ends_task(&error) => {
                ending(&error);
                return;
            }
            Err(Failure::Token(error)) => error.retry_after(),
            Err(Failure::Upgrade(SyncError::Unauthorized)) if refreshed => {
                tracing::debug!("the refreshed token was refused too; retrying at the cap");
                Some(timing.cap)
            }
            Err(Failure::Upgrade(SyncError::Unauthorized)) => {
                match cancel.run_until_cancelled(tokens.refresh()).await {
                    None => return,
                    Some(Ok(_)) => {
                        refreshed = true;
                        None
                    }
                    Some(Err(error)) if ends_task(&error) => {
                        ending(&error);
                        return;
                    }
                    // Not refreshed (network, 5xx, 429, keyring): the next 401 tries again.
                    Some(Err(error)) => error.retry_after(),
                }
            }
            Err(Failure::Upgrade(error)) if ends_task(&error) => {
                ending(&error);
                return;
            }
            Err(Failure::Upgrade(error)) => error.retry_after(),
        };
        let delay = backoff(attempt, timing.cap, jitter()).max(floor.unwrap_or(Duration::ZERO));
        attempt = attempt.saturating_add(1);
        tracing::debug!(
            attempt,
            delay_ms = u64::try_from(delay.as_millis()).unwrap_or(u64::MAX),
            "notification socket: next attempt"
        );
        if cancel
            .run_until_cancelled(tokio::time::sleep(delay))
            .await
            .is_none()
        {
            return;
        }
    }
}

/// Sends `event`, waiting while the channel is full; false when stopped first or the receiver is gone.
async fn emit(
    events: &mpsc::Sender<NotifyEvent>,
    cancel: &CancellationToken,
    event: NotifyEvent,
) -> bool {
    matches!(
        cancel.run_until_cancelled(events.send(event)).await,
        Some(Ok(()))
    )
}

/// One connected socket: reports it, reads it until it ends, and then, unless it broke, completes the
/// close handshake: sends our close frame (stopped, dead) or flushes tungstenite's reply to the server's
/// (closed by the server). Never waits long on a peer that does not read.
async fn serve(
    mut stream: WsStream,
    first: bool,
    own: &Uuid,
    events: &mpsc::Sender<NotifyEvent>,
    cancel: &CancellationToken,
    timing: &Timing,
) -> Ended {
    let ended = if emit(events, cancel, NotifyEvent::Connected { first }).await {
        read(&mut stream, own, events, cancel, timing).await
    } else {
        Ended::Stopped
    };
    if ended != Ended::Broken {
        // The sink's close (not the inherent `close`, which refuses to write once the server has
        // closed) sends our close frame, or flushes the reply tungstenite queued for the server's.
        let _ = tokio::time::timeout(CLOSE_WAIT, futures_util::SinkExt::close(&mut stream)).await;
    }
    ended
}

/// Reads until the socket ends or the task is stopped. At most two timers exist: the keepalive deadline
/// (which also bounds the write of a ping, should the server stop reading) and, after a SyncComplete, the
/// debounce (module doc, "Keepalive"). A change still pending when the socket ends is reported then.
async fn read(
    stream: &mut WsStream,
    own: &Uuid,
    events: &mpsc::Sender<NotifyEvent>,
    cancel: &CancellationToken,
    timing: &Timing,
) -> Ended {
    let mut due: Option<tokio::time::Instant> = None;
    // The keepalive: when the last frame arrived, and when a ping went out since then.
    let mut heard = tokio::time::Instant::now();
    let mut pinged: Option<tokio::time::Instant> = None;
    loop {
        let at = due;
        let debounce = async move {
            match at {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending::<()>().await,
            }
        };
        let keepalive = match pinged {
            Some(sent) => sent + timing.pong_wait,
            None => heard + timing.ping_idle,
        };
        let ended = tokio::select! {
            () = cancel.cancelled() => return Ended::Stopped,
            () = debounce => {
                due = None;
                if !emit(events, cancel, NotifyEvent::RemoteChanged).await {
                    return Ended::Stopped;
                }
                continue;
            }
            () = tokio::time::sleep_until(keepalive) => {
                if pinged.is_some() {
                    Ended::Dead
                } else {
                    let sent = tokio::time::Instant::now();
                    match ping(stream, cancel, sent + timing.pong_wait).await {
                        Some(true) => {
                            pinged = Some(sent);
                            continue;
                        }
                        Some(false) => Ended::Dead,
                        None => return Ended::Stopped,
                    }
                }
            }
            message = stream.next() => match message {
                Some(Ok(message)) => {
                    heard = tokio::time::Instant::now();
                    pinged = None;
                    match message {
                        Message::Text(text) => {
                            if due.is_none() && parse(&text, own) == Parsed::ForeignSyncComplete {
                                due = Some(heard + DEBOUNCE);
                            }
                            continue;
                        }
                        Message::Close(_) => Ended::ClosedByServer,
                        // Binary frames, pings (tungstenite answers them on the next read) and pongs.
                        _ => continue,
                    }
                }
                Some(Err(_)) | None => Ended::Broken,
            },
        };
        if due.is_some() && !emit(events, cancel, NotifyEvent::RemoteChanged).await {
            return Ended::Stopped;
        }
        return ended;
    }
}

/// Sends one keepalive ping, by `deadline` at the latest (a peer that stopped reading can block the
/// write). `Some(true)` once it is written, `Some(false)` when it failed or ran out of time, `None` when
/// the task was stopped.
async fn ping(
    stream: &mut WsStream,
    cancel: &CancellationToken,
    deadline: tokio::time::Instant,
) -> Option<bool> {
    let send = futures_util::SinkExt::send(stream, Message::Ping(bytes::Bytes::new()));
    let sent = cancel
        .run_until_cancelled(tokio::time::timeout_at(deadline, send))
        .await?;
    Some(matches!(sent, Ok(Ok(()))))
}
