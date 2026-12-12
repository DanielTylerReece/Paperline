// SPDX-License-Identifier: AGPL-3.0-or-later
//! The only file in Paperline that names `reqwest` (index Global Constraints, "Read-only server").
//! Its surface sends exactly three kinds of request: `GET`, the websocket upgrade, and `POST` to
//! `token/json/2/device/new` or `token/json/2/user/new` under the configured server. A POST
//! takes no URL: [`Http::post_token`] gets the server and a [`TokenPath`] and builds the URL
//! itself (`ServerKind::auth_url`), so no caller can POST anywhere else, a look-alike path
//! included. No other sending method exists. Redirects are never followed (a 307 or 308 would
//! re-send a POST to its `Location`): every reply, a redirect included, goes back to the caller.
//! Every request sent is recorded in the [`TransportLog`] by method, path and status (never host,
//! query, headers or body, spec §13.3). `cargo xtask readonly-gate` bans the identifiers that
//! could build any other kind of request in this file (CA3).
//!
//! **Proxies.** The product client ([`Http::new`]) honours the system proxy environment, read
//! once when the client is built (reqwest's default): `HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY` and
//! the exclusions in `NO_PROXY`, each also in lowercase. Users behind a proxy can therefore sync.
//! Loopback addresses are not exempt unless `NO_PROXY` lists them. A proxy changes only where the
//! connection goes: the request itself (method, URL, the token-path rule) is decided here
//! before reqwest sees it, so the server still receives nothing but the GETs and the two token
//! POSTs, the log still records the request URL's path, and an HTTPS proxy additionally sees a
//! `CONNECT` naming the server's host and port. The notification websocket (`Http::websocket`,
//! tokio-tungstenite) connects directly and does not use the proxy. Tests and benches build
//! their clients with `Http::new_without_proxy` (feature `fake`, never in a product build), so
//! they reach only the 127.0.0.1 servers they started, whatever the developer's environment holds.
//!
//! **Tokens in memory.** The `Authorization` value is assembled in a zeroized buffer, but reqwest
//! and tokio-tungstenite copy it into their own `HeaderValue` and connection buffers, which are
//! never zeroed (a documented residual, like zbus's copies in `pl-secrets`).

#[cfg(test)]
pub(crate) mod tests;
mod tls;

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bytes::{Bytes, BytesMut};
use pl_format::ids::FormatError;
use pl_secrets::secret::Secret;
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderValue, USER_AGENT};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use url::Url;
use zeroize::Zeroizing;

use crate::error::SyncError;
use crate::server::ServerKind;

/// Largest token reply read (index Global Constraints, size limits).
pub(crate) const MAX_TOKEN_BYTES: u64 = 64 << 10;
/// Largest websocket message accepted.
const MAX_WS_MESSAGE: usize = 64 << 10;
/// Most bytes the websocket holds waiting to be written. Paperline writes only pongs, its own keepalive pings and
/// one close frame (each at most 131 bytes), so this bounds the pong backlog a server that sends pings and never
/// reads could otherwise grow without limit (tungstenite's default is unlimited); past it tungstenite keeps only
/// the newest pong.
const MAX_WS_WRITE: usize = 4 << 10;
/// Entries the log keeps; counts cover the whole process lifetime.
const LOG_CAPACITY: usize = 4096;
/// Longest a whole-reply GET may take, from connecting to the last body byte (a 64 MiB index at about 1 Mbit/s
/// still fits); [`StallGuard`] ends a trickling reply much sooner.
const REPLY_DEADLINE: Duration = Duration::from_secs(600);
/// Longest a token POST may take in total.
const TOKEN_DEADLINE: Duration = Duration::from_secs(60);
/// A body that delivers fewer than this many bytes in one [`STALL_WINDOW`] is stalled.
pub(crate) const STALL_BYTES: u64 = 256 << 10;
/// See [`STALL_BYTES`].
pub(crate) const STALL_WINDOW: Duration = Duration::from_secs(30);

/// The two token requests, the only POSTs M1 sends (R2 §1.3, §2.2-2.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenPath {
    /// `token/json/2/device/new`: pairing, with the one-time code as the JSON body.
    Device,
    /// `token/json/2/user/new`: a user token, with the device token as the bearer.
    User,
}

impl TokenPath {
    /// The path under the server's base URL.
    fn path(self) -> &'static str {
        match self {
            TokenPath::Device => "token/json/2/device/new",
            TokenPath::User => "token/json/2/user/new",
        }
    }
}

/// The time limits of one client: the constants above in the product; tests shrink them to prove each is wired in.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Limits {
    /// Overall deadline of a whole-reply GET ([`REPLY_DEADLINE`]).
    pub(crate) reply_deadline: Duration,
    /// Overall deadline of a token POST ([`TOKEN_DEADLINE`]).
    pub(crate) token_deadline: Duration,
    /// [`STALL_WINDOW`].
    pub(crate) stall_window: Duration,
    /// [`STALL_BYTES`].
    pub(crate) stall_bytes: u64,
}

impl Limits {
    /// The product's limits.
    pub(crate) const PRODUCT: Limits = Limits {
        reply_deadline: REPLY_DEADLINE,
        token_deadline: TOKEN_DEADLINE,
        stall_window: STALL_WINDOW,
        stall_bytes: STALL_BYTES,
    };
}

/// Client settings.
#[derive(Clone)]
pub struct HttpConfig {
    /// `Paperline/<version> (Linux)` (R2 §2.6).
    pub user_agent: String,
    /// A user CA (PEM) trusted in addition to the system roots.
    pub extra_ca_pem: Option<Vec<u8>>,
    /// Connect and read timeout.
    pub timeout: Duration,
}

/// The allow-listed HTTP client.
pub struct Http {
    client: reqwest::Client,
    ws_tls: Arc<rustls::ClientConfig>,
    user_agent: String,
    timeout: Duration,
    tls_failure: Arc<Mutex<Option<String>>>,
    limits: Limits,
    log: TransportLog,
}

/// A whole reply read into memory.
pub struct HttpReply {
    /// HTTP status.
    pub status: u16,
    /// Body (within the caller's limit).
    pub body: Bytes,
    /// The `x-goog-hash` header, if any.
    pub goog_hash: Option<String>,
    /// The `Retry-After` header in seconds, clamped to 1..=3600 (`parse_retry_after`); `None` when absent or
    /// unreadable.
    pub retry_after_s: Option<u32>,
}

/// A reply whose body is read chunk by chunk (payload downloads).
pub struct HttpBody {
    inner: reqwest::Response,
    status: u16,
    goog_hash: Option<String>,
    content_length: Option<u64>,
    retry_after_s: Option<u32>,
}

/// Every request this client has sent.
pub struct TransportLog {
    get: AtomicU64,
    post_token: AtomicU64,
    ws_upgrade: AtomicU64,
    other: AtomicU64,
    entries: Mutex<VecDeque<LogEntry>>,
}

/// Requests sent, by kind. `other` is structurally always 0; tests assert it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MethodCounts {
    /// GET requests.
    pub get: u64,
    /// POSTs to the two token paths.
    pub post_token: u64,
    /// Websocket upgrades.
    pub ws_upgrade: u64,
    /// Anything else.
    pub other: u64,
}

/// One sent request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogEntry {
    /// `"GET"`, `"POST"` or `"WS"`.
    pub method: &'static str,
    /// URL path only.
    pub path: String,
    /// Status, or 0 when no reply came.
    pub status: u16,
}

/// A websocket to the notification endpoint.
pub(crate) type WsStream =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

fn bad_input(what: &'static str) -> SyncError {
    SyncError::Format(FormatError::Unsupported(what))
}

/// `Bearer` alone (device registration, R2 §2.2) or `Bearer <token>`.
/// The buffer is sized up front so it never reallocates (a reallocation would leave an un-zeroed copy) and is
/// zeroed when dropped; the `HeaderValue` copies made from it are the residual the module doc names.
fn bearer_bytes(bearer: Option<&Secret>) -> Zeroizing<Vec<u8>> {
    let token = bearer.map_or(&[][..], Secret::expose);
    let mut raw = Zeroizing::new(Vec::with_capacity(b"Bearer ".len() + token.len()));
    raw.extend_from_slice(b"Bearer");
    if bearer.is_some() {
        raw.push(b' ');
        raw.extend_from_slice(token);
    }
    raw
}

fn bearer_value(bearer: Option<&Secret>) -> Result<HeaderValue, SyncError> {
    let mut value = HeaderValue::from_bytes(&bearer_bytes(bearer))
        .map_err(|_| bad_input("the token is not a valid header value"))?;
    value.set_sensitive(true);
    Ok(value)
}

fn add_headers(
    mut builder: reqwest::RequestBuilder,
    headers: &[(&str, &str)],
) -> reqwest::RequestBuilder {
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    builder
}

/// Every `x-goog-hash` value, joined with ", " (GCS sends `crc32c=` and `md5=` as two headers; A5 note).
fn goog_hash(reply: &reqwest::Response) -> Option<String> {
    let values: Vec<&str> = reply
        .headers()
        .get_all("x-goog-hash")
        .iter()
        .filter_map(|h| h.to_str().ok())
        .collect();
    (!values.is_empty()).then(|| values.join(", "))
}

/// Longest wait a `Retry-After` may ask for; shorter than 1 s is read as 1 s.
const MAX_RETRY_AFTER_S: u64 = 3600;

fn unix_now_s() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// The reply's `Retry-After`, read with [`parse_retry_after`].
fn retry_after(headers: &reqwest::header::HeaderMap) -> Option<u32> {
    headers
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| parse_retry_after(v, unix_now_s()))
}

/// Seconds to wait from a `Retry-After` value (RFC 9110 §10.2.3): delta-seconds, or an HTTP-date in its
/// preferred IMF-fixdate form (`Sun, 06 Nov 1994 08:49:37 GMT`) measured from `now_unix_s`; clamped to 1..=3600.
/// Anything else, the obsolete RFC 850 and asctime date forms included, is `None`.
pub(crate) fn parse_retry_after(value: &str, now_unix_s: i64) -> Option<u32> {
    let value = value.trim();
    let wait = if !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) {
        // All digits: only an overflow can fail, and a number too long for u64 is still "later".
        value.parse::<u64>().unwrap_or(u64::MAX)
    } else {
        u64::try_from(imf_fixdate(value)?.saturating_sub(now_unix_s)).unwrap_or(0)
    };
    u32::try_from(wait.clamp(1, MAX_RETRY_AFTER_S)).ok()
}

/// Unix seconds of an IMF-fixdate: exactly `Ddd, DD Mmm YYYY HH:MM:SS GMT` (29 bytes).
fn imf_fixdate(text: &str) -> Option<i64> {
    const DAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let layout_ok = text.len() == 29
        && text.ends_with(" GMT")
        && [
            (3, b','),
            (4, b' '),
            (7, b' '),
            (11, b' '),
            (16, b' '),
            (19, b':'),
            (22, b':'),
        ]
        .iter()
        .all(|(at, want)| text.as_bytes().get(*at) == Some(want));
    if !layout_ok || !DAYS.contains(&text.get(0..3)?) {
        return None;
    }
    let number = |from: usize, to: usize| -> Option<i64> {
        let digits = text.get(from..to)?;
        if digits.bytes().all(|b| b.is_ascii_digit()) {
            digits.parse().ok()
        } else {
            None
        }
    };
    let day = number(5, 7)?;
    let month = i64::try_from(MONTHS.iter().position(|m| Some(*m) == text.get(8..11))?).ok()? + 1;
    let (year, hour, minute, second) = (
        number(12, 16)?,
        number(17, 19)?,
        number(20, 22)?,
        number(23, 25)?,
    );
    if !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    Some(days_from_civil(year, month, day) * 86_400 + hour * 3_600 + minute * 60 + second)
}

/// Days from 1970-01-01 to a proleptic Gregorian date (H. Hinnant's `days_from_civil`).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Fails a body that delivers fewer than [`STALL_BYTES`] during a [`STALL_WINDOW`]: every single read can beat the
/// read timeout while the reply never finishes, which would hold one of the mirror's 16 request permits for ever.
/// [`Http::stall_guard`] makes one with the client's limits.
pub(crate) struct StallGuard {
    window: Duration,
    min_bytes: u64,
    window_start: Instant,
    in_window: u64,
}

impl StallGuard {
    fn starting(at: Instant, window: Duration, min_bytes: u64) -> StallGuard {
        StallGuard {
            window,
            min_bytes,
            window_start: at,
            in_window: 0,
        }
    }

    /// Counts `n` more bytes; `Network` once a whole window has passed with too few.
    pub(crate) fn feed(&mut self, n: usize) -> Result<(), SyncError> {
        self.feed_at(n, Instant::now())
    }

    fn feed_at(&mut self, n: usize, now: Instant) -> Result<(), SyncError> {
        self.in_window = self.in_window.saturating_add(n as u64);
        if now.saturating_duration_since(self.window_start) >= self.window {
            if self.in_window < self.min_bytes {
                return Err(SyncError::Network);
            }
            self.window_start = now;
            self.in_window = 0;
        }
        Ok(())
    }
}

/// The body, at most `max` bytes, read under `stall`. A known length is reserved once (it is at most `max`), so a
/// 64 MiB index is not copied through doubling buffers. Trade-off: a hostile `Content-Length` reserves up to `max`
/// before any body byte arrives (bounded per kind, ended by the stall guard and the deadline); with glibc's lazily
/// committed `mmap` the resident size still follows the bytes actually received.
async fn read_limited(
    mut reply: reqwest::Response,
    max: u64,
    mut stall: StallGuard,
) -> Result<Bytes, SyncError> {
    let declared = reply.content_length();
    if declared.is_some_and(|n| n > max) {
        return Err(SyncError::TooLarge);
    }
    let reserve = declared.and_then(|n| usize::try_from(n).ok()).unwrap_or(0);
    let mut out = BytesMut::with_capacity(reserve);
    while let Some(chunk) = reply.chunk().await.map_err(|_| SyncError::Network)? {
        if (out.len() + chunk.len()) as u64 > max {
            return Err(SyncError::TooLarge);
        }
        stall.feed(chunk.len())?;
        out.extend_from_slice(&chunk);
    }
    Ok(out.freeze())
}

/// SHA-256 fingerprint (lowercase hex) of the first certificate of a user CA file, for Settings
/// to show before the user trusts it (spec §12.1). Errors when the file holds no PEM certificate.
pub fn validate_ca_pem(pem: &[u8]) -> Result<String, SyncError> {
    tls::first_fingerprint(pem)
}

impl Http {
    /// Builds the client with system roots plus `cfg.extra_ca_pem`, honouring the system proxy
    /// environment (module doc, "Proxies").
    pub fn new(cfg: &HttpConfig) -> Result<Http, SyncError> {
        Http::build(cfg, true)
    }

    /// [`Http::new`] without any proxy, whatever `HTTP_PROXY`, `HTTPS_PROXY` or `ALL_PROXY` say: the
    /// client tests and benches use, so they reach only the 127.0.0.1 servers they started. Behind the
    /// `fake` feature, never in a product build.
    #[cfg(any(test, feature = "fake"))]
    pub fn new_without_proxy(cfg: &HttpConfig) -> Result<Http, SyncError> {
        Http::build(cfg, false)
    }

    fn build(cfg: &HttpConfig, system_proxy: bool) -> Result<Http, SyncError> {
        let tls_failure = Arc::new(Mutex::new(None));
        let (https, ws) = tls::client_configs(cfg.extra_ca_pem.as_deref(), tls_failure.clone())?;
        let mut builder = reqwest::Client::builder()
            .user_agent(cfg.user_agent.as_str())
            .connect_timeout(cfg.timeout)
            .read_timeout(cfg.timeout)
            .redirect(reqwest::redirect::Policy::none())
            .pool_max_idle_per_host(16)
            .tls_backend_preconfigured(https);
        if !system_proxy {
            builder = builder.no_proxy();
        }
        let client = builder
            .build()
            .map_err(|_| bad_input("HTTP client configuration"))?;
        Ok(Http {
            client,
            ws_tls: Arc::new(ws),
            user_agent: cfg.user_agent.clone(),
            timeout: cfg.timeout,
            tls_failure,
            limits: Limits::PRODUCT,
            log: TransportLog::new(),
        })
    }

    /// The client with other time limits (tests prove each limit is wired in with a short one).
    #[cfg(test)]
    pub(crate) fn with_limits(mut self, limits: Limits) -> Http {
        self.limits = limits;
        self
    }

    /// A [`StallGuard`] with this client's window, started now: for every body read whole here and for streamed
    /// payloads in the transport.
    pub(crate) fn stall_guard(&self) -> StallGuard {
        StallGuard::starting(
            Instant::now(),
            self.limits.stall_window,
            self.limits.stall_bytes,
        )
    }

    /// The error for a request that got no reply: TLS when the verifier just rejected a
    /// certificate, otherwise `Network`. Known limit: the slot is shared, so a concurrent request that
    /// fails at the same moment can take the fingerprint; both go to the one configured server.
    fn failure(&self) -> SyncError {
        match self
            .tls_failure
            .lock()
            .ok()
            .and_then(|mut slot| slot.take())
        {
            Some(fingerprint_sha256) => SyncError::Tls { fingerprint_sha256 },
            None => SyncError::Network,
        }
    }

    async fn send(
        &self,
        kind: &'static str,
        url: &Url,
        builder: reqwest::RequestBuilder,
    ) -> Result<reqwest::Response, SyncError> {
        match builder.send().await {
            Ok(reply) => {
                self.log.record(kind, url.path(), reply.status().as_u16());
                Ok(reply)
            }
            Err(_) => {
                self.log.record(kind, url.path(), 0);
                Err(self.failure())
            }
        }
    }

    /// GET, reading at most `max_bytes` of body within `REPLY_DEADLINE` (10 min). Any status is returned in the reply.
    pub async fn get(
        &self,
        url: &Url,
        bearer: Option<&Secret>,
        headers: &[(&str, &str)],
        max_bytes: u64,
    ) -> Result<HttpReply, SyncError> {
        let mut builder = self
            .client
            .get(url.as_str())
            .timeout(self.limits.reply_deadline);
        if bearer.is_some() {
            builder = builder.header(AUTHORIZATION, bearer_value(bearer)?);
        }
        let reply = self.send("GET", url, add_headers(builder, headers)).await?;
        let status = reply.status().as_u16();
        let goog_hash = goog_hash(&reply);
        let retry_after_s = retry_after(reply.headers());
        let body = read_limited(reply, max_bytes, self.stall_guard()).await?;
        Ok(HttpReply {
            status,
            body,
            goog_hash,
            retry_after_s,
        })
    }

    /// GET whose body the caller streams (payloads; no overall deadline for 2 GiB bodies, the caller runs a
    /// `StallGuard`).
    pub async fn get_stream(
        &self,
        url: &Url,
        bearer: &Secret,
        headers: &[(&str, &str)],
    ) -> Result<HttpBody, SyncError> {
        let builder = self
            .client
            .get(url.as_str())
            .header(AUTHORIZATION, bearer_value(Some(bearer))?);
        let reply = self.send("GET", url, add_headers(builder, headers)).await?;
        Ok(HttpBody {
            status: reply.status().as_u16(),
            goog_hash: goog_hash(&reply),
            content_length: reply.content_length(),
            retry_after_s: retry_after(reply.headers()),
            inner: reply,
        })
    }

    /// POST to `which` under `server` (its auth host on the official cloud, its base URL on rmfakecloud): the only
    /// POST there is. The URL is built here from the configured server, never taken from the caller, so nothing
    /// else, a look-alike path included, can be POSTed. `bearer: None` sends the literal `Authorization: Bearer`
    /// (R2 §2.2); `json_body` goes out as `application/json`.
    pub async fn post_token(
        &self,
        server: &ServerKind,
        which: TokenPath,
        bearer: Option<&Secret>,
        json_body: Option<&[u8]>,
    ) -> Result<HttpReply, SyncError> {
        let url = server.auth_url(which.path())?;
        let mut builder = self
            .client
            .post(url.as_str())
            .timeout(self.limits.token_deadline)
            .header(AUTHORIZATION, bearer_value(bearer)?);
        if let Some(body) = json_body {
            builder = builder
                .header(CONTENT_TYPE, "application/json")
                .body(body.to_vec());
        }
        let reply = self.send("POST", &url, builder).await?;
        let status = reply.status().as_u16();
        let goog_hash = goog_hash(&reply);
        let retry_after_s = retry_after(reply.headers());
        let body = read_limited(reply, MAX_TOKEN_BYTES, self.stall_guard()).await?;
        Ok(HttpReply {
            status,
            body,
            goog_hash,
            retry_after_s,
        })
    }

    /// Opens the notification websocket with the bearer on the handshake (R2 §6).
    pub(crate) async fn websocket(
        &self,
        url: &Url,
        bearer: &Secret,
    ) -> Result<WsStream, SyncError> {
        // reqwest and tungstenite share one `http` crate, so the handshake takes the same header types.
        let mut handshake = url
            .as_str()
            .into_client_request()
            .map_err(|_| bad_input("the notifications URL"))?;
        handshake
            .headers_mut()
            .insert(AUTHORIZATION, bearer_value(Some(bearer))?);
        let agent = HeaderValue::from_str(&self.user_agent).map_err(|_| bad_input("user agent"))?;
        handshake.headers_mut().insert(USER_AGENT, agent);
        let limits = tokio_tungstenite::tungstenite::protocol::WebSocketConfig::default()
            .max_message_size(Some(MAX_WS_MESSAGE))
            .max_frame_size(Some(MAX_WS_MESSAGE))
            // Frames go to the socket at once; tungstenite requires the cap above this size.
            .write_buffer_size(0)
            .max_write_buffer_size(MAX_WS_WRITE);
        let connector = tokio_tungstenite::Connector::Rustls(self.ws_tls.clone());
        let connect = tokio_tungstenite::connect_async_tls_with_config(
            handshake,
            Some(limits),
            false,
            Some(connector),
        );
        match tokio::time::timeout(self.timeout, connect).await {
            Ok(Ok((stream, reply))) => {
                self.log.record("WS", url.path(), reply.status().as_u16());
                Ok(stream)
            }
            Ok(Err(tokio_tungstenite::tungstenite::Error::Http(reply))) => {
                let status = reply.status().as_u16();
                self.log.record("WS", url.path(), status);
                Err(if status == 401 {
                    SyncError::Unauthorized
                } else {
                    SyncError::from_status(status, retry_after(reply.headers()))
                })
            }
            Ok(Err(_)) | Err(_) => {
                self.log.record("WS", url.path(), 0);
                Err(self.failure())
            }
        }
    }

    /// The request log.
    pub fn log(&self) -> &TransportLog {
        &self.log
    }
}

impl HttpBody {
    pub(crate) fn status(&self) -> u16 {
        self.status
    }

    pub(crate) fn goog_hash(&self) -> Option<&str> {
        self.goog_hash.as_deref()
    }

    pub(crate) fn content_length(&self) -> Option<u64> {
        self.content_length
    }

    pub(crate) fn retry_after_s(&self) -> Option<u32> {
        self.retry_after_s
    }

    /// The next body chunk; a broken stream is `Network` (a short read).
    pub(crate) async fn chunk(&mut self) -> Result<Option<Bytes>, SyncError> {
        self.inner.chunk().await.map_err(|_| SyncError::Network)
    }
}

impl TransportLog {
    fn new() -> TransportLog {
        TransportLog {
            get: AtomicU64::new(0),
            post_token: AtomicU64::new(0),
            ws_upgrade: AtomicU64::new(0),
            other: AtomicU64::new(0),
            entries: Mutex::new(VecDeque::with_capacity(LOG_CAPACITY)),
        }
    }

    /// Requests sent so far, by kind.
    pub fn counts(&self) -> MethodCounts {
        MethodCounts {
            get: self.get.load(Ordering::SeqCst),
            post_token: self.post_token.load(Ordering::SeqCst),
            ws_upgrade: self.ws_upgrade.load(Ordering::SeqCst),
            other: self.other.load(Ordering::SeqCst),
        }
    }

    /// The last 4,096 requests, oldest first.
    pub fn entries(&self) -> Vec<LogEntry> {
        self.entries
            .lock()
            .map(|log| log.iter().cloned().collect())
            .unwrap_or_default()
    }

    fn record(&self, kind: &'static str, path: &str, status: u16) {
        let counter = match kind {
            "GET" => &self.get,
            "POST" => &self.post_token,
            "WS" => &self.ws_upgrade,
            _ => &self.other,
        };
        counter.fetch_add(1, Ordering::SeqCst);
        tracing::debug!(kind, path, status, "sync request");
        if let Ok(mut log) = self.entries.lock() {
            if log.len() == LOG_CAPACITY {
                log.pop_front();
            }
            log.push_back(LogEntry {
                method: kind,
                path: path.to_owned(),
                status,
            });
        }
    }
}
