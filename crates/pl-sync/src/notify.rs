// SPDX-License-Identifier: AGPL-3.0-or-later
//! Notifications and polling triggers (spec §6.6; R2 §6). The websocket tells Paperline that
//! another device synced; polling stays mandatory because delivery is best-effort.
//!
//! **The task.** [`Notifications::spawn`] runs one task that holds the socket
//! `GET {sync}/notifications/ws/json/1`, with the user token on the handshake (`Http::websocket`: one
//! `ws_upgrade` in the transport log per attempt), and reports [`NotifyEvent`]s to the engine (B6) over
//! a bounded channel. It acts only on a `SyncComplete` from another device and turns a burst of them
//! into one `RemoteChanged`, 1 s after the first. While connected and idle it waits on the socket
//! alone: the debounce timer exists only after a message (P16, P22). It sends nothing but the upgrade,
//! tungstenite's automatic replies to pings and a close frame when stopped.
//!
//! **Reconnects.** A closed socket or a failed attempt waits [`backoff`] (1 s doubling to 60 s, uniform
//! in `[d/2, d]`), or the `Retry-After` of a 429 (on the upgrade or on `user/new`) when that is longer.
//! The backoff resets only after a socket stayed up for a minute, so a server that closes every socket
//! at once costs at most about one upgrade a minute. Each attempt takes the token from the
//! `TokenSource` (which refreshes it at 80 % of its life); a 401 on the upgrade refreshes it once, and a
//! 401 with the refreshed token ends the task.
//!
//! **When the task ends.** On [`Notifications::stop`] or drop; when the token source says the account
//! cannot be used (`NotPaired`, `Sync10`, `Unauthorized`: with a revoked device token every attempt
//! would be one more `user/new` POST); on a second 401 in a row; and on an untrusted certificate
//! (`Tls`), which only the user can accept. The channel then closes, and the engine starts a new task
//! after pairing and after its next successful poll (B6).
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
//! more; [`parse`] checks the same limit itself.
//!
//! **Residual.** rmfakecloud sends no pings (R2 §6) and this task sends none while idle (P22), so a
//! socket that died without a FIN or RST (the network changed under it) is noticed only when the
//! server or the network closes it; until then polling covers the gap.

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
const STABLE: Duration = RECONNECT_CAP;
/// Longest a stopped task waits to hand its close frame to a peer that does not read.
const CLOSE_WAIT: Duration = Duration::from_secs(1);
/// Events the engine has not read yet; a full channel holds the task back (it never drops an event).
const EVENT_QUEUE: usize = 16;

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

/// The backoff attempt after a socket that stayed up `lasted`: back to 0 once it lasted [`STABLE`],
/// unchanged otherwise, so a server that accepts every upgrade and closes the socket at once is retried
/// with the same growing backoff as one that refuses the upgrade.
fn attempt_after(attempt: u32, lasted: Duration) -> u32 {
    if lasted >= STABLE { 0 } else { attempt }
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
        let cancel = CancellationToken::new();
        let (tx, rx) = mpsc::channel(EVENT_QUEUE);
        rt.spawn(run(http, url, tokens, own_device, tx, cancel.clone()));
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
    /// The socket closed or broke: reconnect.
    Closed,
    /// The task was stopped, or the engine dropped the receiver: end.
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
) {
    let mut attempt: u32 = 0;
    let mut first = true;
    // A 401 on the upgrade has already cost one token refresh: the next 401 ends the task.
    let mut refreshed = false;
    loop {
        let Some(outcome) = cancel
            .run_until_cancelled(connect(&http, &url, tokens.as_ref()))
            .await
        else {
            return;
        };
        let server_wait = match outcome {
            Ok(stream) => {
                refreshed = false;
                let since = Instant::now();
                let ended = serve(stream, first, &own, &events, &cancel).await;
                first = false;
                if ended == Ended::Stopped
                    || !emit(&events, &cancel, NotifyEvent::Disconnected).await
                {
                    return;
                }
                attempt = attempt_after(attempt, since.elapsed());
                None
            }
            Err(Failure::Token(error)) if ends_task(&error) => {
                ending(&error);
                return;
            }
            Err(Failure::Token(error)) => error.retry_after(),
            Err(Failure::Upgrade(SyncError::Unauthorized)) if refreshed => {
                ending(&SyncError::Unauthorized);
                return;
            }
            Err(Failure::Upgrade(SyncError::Unauthorized)) => {
                refreshed = true;
                match cancel.run_until_cancelled(tokens.refresh()).await {
                    None => return,
                    Some(Ok(_)) => None,
                    Some(Err(error)) if ends_task(&error) => {
                        ending(&error);
                        return;
                    }
                    Some(Err(error)) => error.retry_after(),
                }
            }
            Err(Failure::Upgrade(error)) if ends_task(&error) => {
                ending(&error);
                return;
            }
            Err(Failure::Upgrade(error)) => error.retry_after(),
        };
        let delay =
            backoff(attempt, RECONNECT_CAP, jitter()).max(server_wait.unwrap_or(Duration::ZERO));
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

/// One connected socket: reports it, reads it until it closes or the task is stopped, and when
/// stopped sends a close frame (never waiting long on a peer that does not read).
async fn serve(
    mut stream: WsStream,
    first: bool,
    own: &Uuid,
    events: &mpsc::Sender<NotifyEvent>,
    cancel: &CancellationToken,
) -> Ended {
    let ended = if emit(events, cancel, NotifyEvent::Connected { first }).await {
        read(&mut stream, own, events, cancel).await
    } else {
        Ended::Stopped
    };
    if ended == Ended::Stopped {
        let _ = tokio::time::timeout(CLOSE_WAIT, stream.close(None)).await;
    }
    ended
}

/// Reads until the socket closes or the task is stopped. Waits on the socket alone unless a debounce is
/// pending (P22: no idle timer). A change still pending when the socket closes is reported then.
async fn read(
    stream: &mut WsStream,
    own: &Uuid,
    events: &mpsc::Sender<NotifyEvent>,
    cancel: &CancellationToken,
) -> Ended {
    let mut due: Option<tokio::time::Instant> = None;
    loop {
        let at = due;
        let debounce = async move {
            match at {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending::<()>().await,
            }
        };
        tokio::select! {
            () = cancel.cancelled() => return Ended::Stopped,
            () = debounce => {
                due = None;
                if !emit(events, cancel, NotifyEvent::RemoteChanged).await {
                    return Ended::Stopped;
                }
            }
            message = stream.next() => match message {
                Some(Ok(Message::Text(text))) => {
                    if due.is_none() && parse(&text, own) == Parsed::ForeignSyncComplete {
                        due = Some(tokio::time::Instant::now() + DEBOUNCE);
                    }
                }
                Some(Ok(Message::Close(_)) | Err(_)) | None => {
                    if due.is_some() && !emit(events, cancel, NotifyEvent::RemoteChanged).await {
                        return Ended::Stopped;
                    }
                    return Ended::Closed;
                }
                // Binary frames, pings (tungstenite answers them on the next read) and pongs.
                Some(Ok(_)) => {}
            },
        }
    }
}
