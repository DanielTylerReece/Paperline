// SPDX-License-Identifier: AGPL-3.0-or-later
// Derived from: rmapi api/auth.go and auth/{auth,transport}.go (AGPL-3.0).
//! Pairing and tokens (spec §6.1; R2 §2). The device token lives in the keyring and survives
//! every transient failure (S12); the user token is cached, refreshed at 80 % of its lifetime and
//! after a 401, one refresh at a time.
//!
//! **A transient refresh failure never fails a call the current token can still serve.** When the
//! refresh due at 80 % fails transiently (network, 5xx, 408, 429, the keyring), callers keep getting the
//! cached user token until its expiry less [`EXPIRY_MARGIN_MS`] (30 s), both counted from the local
//! time the token arrived (its own `exp − iat`; clock skew only shifts timing, R2 §2.5). The failure is
//! remembered for [`FAILED_REFRESH_MS`] (30 s), so the refresh is retried at most once per 30 s however
//! many calls come in. Only when no valid token remains does a caller get the refresh's error.
//!
//! **A refresh in flight never stalls the data path.** A copy of the cached token and its validity is
//! kept outside the token mutex: `user_token` callers that find the mutex held (a slow or hung
//! `user/new`) take the copy while it is valid instead of waiting. `on_unauthorized` withdraws the copy
//! before it waits for the mutex, so the copy never hands out a token a data endpoint just rejected. The
//! 1 s reuse and the 30 s failure memory are stamped when the POST ends, so callers queued behind a slow
//! POST share its answer.
//!
//! **A revoked device token is definitive.** A 401 or 403 from `user/new` is `Unauthorized` ("re-pair
//! needed"): the cached user token is dropped and every caller gets `Unauthorized` at once (remembered
//! for 30 s like any failure, then tried again). The device token is still kept: only `unpair`, the
//! user's action, deletes it (spec §6.1 step 6). Any other failure that is not transient (a TLS
//! rejection, a reply that is not a token, another status) drops the cached token too and reaches the
//! caller at once. `on_unauthorized` drops the user token the server rejected before refreshing, so the
//! transient fallback never serves it; its 1 s reuse still hands out a token issued just before, which is
//! what the burst of 401s one expiry causes needs.
//!
//! **Clocks.** Every window above (the 1 s reuse, the 30 s memory, the 80 % refresh point and the
//! validity) is measured on `CLOCK_BOOTTIME`: monotonic, so a wall-clock step neither stretches nor
//! shortens one, and still counting while the machine is suspended. `std::time::Instant` is
//! `CLOCK_MONOTONIC` on Linux, which stops during suspend: a laptop asleep for an hour would then serve a
//! token an hour past its expiry. Only [`AccountInfo::expires_ms`] uses the wall clock (it is a date).

mod jwt;
#[cfg(test)]
mod tests;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use pl_format::ids::FormatError;
use pl_secrets::secret::Secret;
use pl_secrets::secret::{SecretKey, SecretKind};
use pl_secrets::store::{SecretError, SecretStore};
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::error::SyncError;
use crate::http::{Http, TokenPath};
use crate::server::ServerKind;
use crate::transport::verify::{LogScopes, LogWord};

/// `deviceDesc` Paperline registers with (R2 §2.2).
const DEVICE_DESC: &str = "desktop-linux";
/// One-time codes are 8 ASCII letters or digits (rmfakecloud mints 8 lowercase letters).
const CODE_LEN: usize = 8;
/// Longest `/health` body read; rmfakecloud's "Working, N clients" is a few bytes.
const MAX_HEALTH_BYTES: u64 = 4096;
/// `on_unauthorized` reuses a token younger than this (the 401 was for the one before it).
const FRESH_MS: i64 = 1_000;
/// A failed refresh is repeated, without a POST or a keyring read, for this long.
pub(crate) const FAILED_REFRESH_MS: i64 = 30_000;
/// After a failed refresh the cached user token is served until this long before it expires, so a request
/// sent with it still arrives in time.
const EXPIRY_MARGIN_MS: i64 = 30_000;

/// A refresh failure the cached user token may ride out (module doc): the network, a 5xx, a 429, a 408
/// (Request Timeout) or the keyring. A revoked device token (`Unauthorized`), a TLS rejection, a reply
/// that is not a token and any other status are not.
fn transient(error: &SyncError) -> bool {
    match error {
        SyncError::Network | SyncError::TooManyRequests { .. } | SyncError::Secret(_) => true,
        SyncError::Status(status) => *status == 408 || (500..=599).contains(status),
        _ => false,
    }
}

/// `now` lies in `[start, start + window)`. A clock that went back (an injected one; `CLOCK_BOOTTIME` does
/// not) puts `now` before `start`, which is outside: a step back never stretches a reuse or a memory.
pub(crate) fn within(start: i64, now: i64, window: i64) -> bool {
    matches!(now.checked_sub(start), Some(age) if (0..window).contains(&age))
}

/// What `GET /health` said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeResult {
    /// The body started with "Working" (rmfakecloud's health text).
    pub is_rmfakecloud: bool,
}

/// What the user token says about the account (ACC-04). `Debug` redacts `account_id` (the account name on
/// rmfakecloud) and shows `level` and the scopes only as log words (`transport::verify::is_log_word`), at most
/// 32 scopes plus a count of the rest (spec §13.3).
#[derive(Clone, PartialEq, Eq)]
pub struct AccountInfo {
    /// `sub`, else `auth0-profile.UserID`.
    pub account_id: String,
    /// The space-separated `scopes` claim.
    pub scopes: Vec<String>,
    /// A sync 1.5 scope is present.
    pub sync15: bool,
    /// The `level` claim ("connect" on rmfakecloud), when present.
    pub level: Option<String>,
    /// Token expiry (ms since the epoch).
    pub expires_ms: i64,
}

impl std::fmt::Debug for AccountInfo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AccountInfo")
            .field("account_id", &"<redacted>")
            .field("scopes", &LogScopes(&self.scopes))
            .field("scopes_more", &LogScopes(&self.scopes).more())
            .field("sync15", &self.sync15)
            .field("level", &self.level.as_deref().map(LogWord))
            .field("expires_ms", &self.expires_ms)
            .finish()
    }
}

/// Pairing and token state for one server. Every token operation holds `state`'s one async mutex, so
/// refreshes are serialised and concurrent callers share one (spec §6.1 step 5); `user_token` alone may
/// answer from `published` instead of waiting for it.
pub struct Auth {
    http: Arc<Http>,
    server: ServerKind,
    secrets: Arc<dyn SecretStore>,
    /// The device token's keyring item: `DeviceToken` under the account scope.
    key: SecretKey,
    device_id: Uuid,
    state: Mutex<State>,
    /// A copy of `state.user`, kept in step with it under the mutex and read without it.
    published: StdMutex<Option<Published>>,
    /// The account the last user token named, outside `state` so `account` does not wait behind a refresh.
    info: StdMutex<Option<AccountInfo>>,
    /// Counts the device tokens `pair` has installed, so a caller can tell a pairing that failed after
    /// `device/new` replaced the token (B6) from one that changed nothing.
    device_generation: AtomicU64,
    /// Milliseconds on `CLOCK_BOOTTIME` ([`boottime_ms`]); tests inject theirs.
    clock: fn() -> i64,
}

/// What `user_token` may answer without the mutex: the cached token while it is valid.
struct Published {
    token: Secret,
    valid_until_ms: i64,
    sync15: bool,
}

/// Milliseconds on `CLOCK_BOOTTIME`: monotonic and counting through suspend (module doc, "Clocks").
// `tv_nsec` is `i64` on 64-bit targets but a 32-bit `c_long` with rustix's libc backend on 32-bit ones.
#[allow(clippy::useless_conversion)]
pub(crate) fn boottime_ms() -> i64 {
    let now = rustix::time::clock_gettime(rustix::time::ClockId::Boottime);
    now.tv_sec
        .saturating_mul(1000)
        .saturating_add(i64::from(now.tv_nsec) / 1_000_000)
}

/// Everything behind the one token mutex.
#[derive(Default)]
struct State {
    /// Held in memory once paired or read, so a keyring that refuses to store it loses the pairing only at
    /// exit.
    device: Option<Secret>,
    user: Option<Cached>,
    /// The last refresh failed: its answer, repeated for `FAILED_REFRESH_MS` (single-flight on failure).
    failed: Option<Failed>,
}

/// A remembered refresh failure.
struct Failed {
    /// When the failed refresh ended (`clock`): a POST that took long still covers the callers behind it.
    at_ms: i64,
    error: Remembered,
}

/// What a refresh failure is repeated as (`SyncError` is not `Clone`: it can carry a `StoreError`).
#[derive(Clone)]
enum Remembered {
    Network,
    Tls(String),
    Unauthorized,
    Status(u16),
    TooManyRequests(Option<u32>),
    TooLarge,
    Format(FormatError),
    Secret(SecretError),
    Other,
}

impl Remembered {
    fn of(error: &SyncError) -> Remembered {
        match error {
            SyncError::Network => Remembered::Network,
            SyncError::Tls { fingerprint_sha256 } => Remembered::Tls(fingerprint_sha256.clone()),
            SyncError::Unauthorized => Remembered::Unauthorized,
            SyncError::Status(status) => Remembered::Status(*status),
            SyncError::TooManyRequests { retry_after_s } => {
                Remembered::TooManyRequests(*retry_after_s)
            }
            SyncError::TooLarge => Remembered::TooLarge,
            SyncError::Format(error) => Remembered::Format(error.clone()),
            SyncError::Secret(error) => Remembered::Secret(error.clone()),
            _ => Remembered::Other,
        }
    }

    fn to_error(&self) -> SyncError {
        match self {
            Remembered::Network => SyncError::Network,
            Remembered::Tls(fingerprint_sha256) => SyncError::Tls {
                fingerprint_sha256: fingerprint_sha256.clone(),
            },
            Remembered::Unauthorized => SyncError::Unauthorized,
            Remembered::Status(status) => SyncError::Status(*status),
            Remembered::TooManyRequests(retry_after_s) => SyncError::TooManyRequests {
                retry_after_s: *retry_after_s,
            },
            Remembered::TooLarge => SyncError::TooLarge,
            Remembered::Format(error) => SyncError::Format(error.clone()),
            Remembered::Secret(error) => SyncError::Secret(error.clone()),
            // No refresh fails with another kind today (store, hash, sync 1.0 and not-paired errors cannot come
            // out of one, and not-paired is never remembered); this keeps the match total.
            Remembered::Other => {
                SyncError::Format(FormatError::Unsupported("the last token refresh failed"))
            }
        }
    }
}

/// The current user token and what it says.
struct Cached {
    token: Secret,
    /// 80 % of its lifetime after its refresh started (`clock`; counting from the start is conservative).
    refresh_at_ms: i64,
    /// Its expiry less [`EXPIRY_MARGIN_MS`], also from the start: served past a failed refresh until then.
    valid_until_ms: i64,
    /// When its refresh ended (`clock`), for the 1 s reuse.
    obtained_ms: i64,
    info: AccountInfo,
}

impl Cached {
    /// What a caller gets from it: a copy of the token, or `Sync10` for a sync 1.0 account.
    fn answer(&self) -> Result<Secret, SyncError> {
        if self.info.sync15 {
            Ok(copy(&self.token))
        } else {
            Err(SyncError::Sync10)
        }
    }
}

/// One `user/new` answer: the token, its account, and when to refresh and stop serving it.
struct Fetched {
    token: Secret,
    info: AccountInfo,
    refresh_at_ms: i64,
    valid_until_ms: i64,
}

/// Wall-clock milliseconds since the epoch: only for [`AccountInfo::expires_ms`].
fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn copy(secret: &Secret) -> Secret {
    Secret::new(secret.expose().to_vec())
}

/// A token reply: trimmed, non-empty, printable ASCII.
fn token_from_body(body: &[u8]) -> Result<Secret, SyncError> {
    let text = std::str::from_utf8(body)
        .map_err(|_| SyncError::Format(FormatError::Json))?
        .trim();
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(SyncError::Format(FormatError::Unsupported(
            "the token reply is not a token",
        )));
    }
    Ok(Secret::new(text.as_bytes().to_vec()))
}

impl Auth {
    /// Pairing state for `server`; the device token is stored under `account_scope`.
    pub fn new(
        http: Arc<Http>,
        server: ServerKind,
        secrets: Arc<dyn SecretStore>,
        account_scope: String,
        device_id: Uuid,
    ) -> Auth {
        Auth {
            http,
            server,
            secrets,
            key: SecretKey {
                kind: SecretKind::DeviceToken,
                scope: account_scope,
            },
            device_id,
            state: Mutex::new(State::default()),
            published: StdMutex::new(None),
            info: StdMutex::new(None),
            device_generation: AtomicU64::new(0),
            clock: boottime_ms,
        }
    }

    /// Replaces the `CLOCK_BOOTTIME` clock of every token window (tests). `AccountInfo::expires_ms` keeps the
    /// wall clock.
    #[cfg(test)]
    pub(crate) fn with_clock(mut self, clock: fn() -> i64) -> Auth {
        self.clock = clock;
        self
    }

    /// `GET /health` on rmfakecloud (its answer is "Working, N clients"); the official cloud is not probed.
    /// Discovery answers are never followed (R2 §1.2). A body over 4 KiB is not rmfakecloud's. A 429 or a
    /// 5xx is an error to retry later (a busy or restarting server), not "not rmfakecloud".
    pub async fn probe(http: &Http, server: &ServerKind) -> Result<ProbeResult, SyncError> {
        if !server.is_rmfakecloud() {
            return Ok(ProbeResult {
                is_rmfakecloud: false,
            });
        }
        let reply = match http
            .get(&server.auth_url("health")?, None, &[], MAX_HEALTH_BYTES)
            .await
        {
            Ok(reply) => reply,
            Err(SyncError::TooLarge) => {
                return Ok(ProbeResult {
                    is_rmfakecloud: false,
                });
            }
            Err(other) => return Err(other),
        };
        if reply.status == 429 || (500..=599).contains(&reply.status) {
            return Err(SyncError::from_status(reply.status, reply.retry_after_s));
        }
        Ok(ProbeResult {
            is_rmfakecloud: reply.status == 200 && reply.body.starts_with(b"Working"),
        })
    }

    /// Registers this installation with a one-time code and fetches the first user token. The code is
    /// trimmed and lowercased and must be 8 ASCII letters or digits, else `Status(400)` without a request.
    /// The device token is kept in memory first, then written to the keyring; a keyring that refuses it
    /// keeps the pairing for this session (a warning is logged). A sync 1.0 account pairs
    /// (`AccountInfo.sync15 == false`); `user_token` then refuses it.
    ///
    /// **`Err` after the device token was stored.** The first user token is fetched after the device
    /// token is kept, so `pair` can fail on that `user/new` (network, 5xx, 401, …) with the pairing already
    /// made. The error kind does not say which step failed: when `pair` returns `Err`, check
    /// `has_device_token()`; if it is true the installation is paired and `user_token` will fetch a token later
    /// (after the 30 s failure memory).
    ///
    /// **Cancel safety.** Not cancel safe. Once `device/new` has answered, the single-use code is consumed
    /// and the device token exists only in this future until it is stored, which can include waiting for the
    /// token mutex behind an in-flight refresh (up to the token POST deadline). Dropping the future then loses
    /// the pairing, and the user needs a new code. Run it to completion (a spawned task).
    pub async fn pair(&self, code: &str) -> Result<AccountInfo, SyncError> {
        let code = code.trim();
        if code.len() != CODE_LEN || !code.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Err(SyncError::Status(400));
        }
        let body = serde_json::to_vec(&serde_json::json!({
            "code": code.to_ascii_lowercase(),
            "deviceDesc": DEVICE_DESC,
            "deviceID": self.device_id.hyphenated().to_string(),
        }))
        .map_err(|_| SyncError::Format(FormatError::Json))?;
        let reply = self
            .http
            .post_token(&self.server, TokenPath::Device, None, Some(&body))
            .await?;
        if reply.status != 200 {
            return Err(SyncError::from_status(reply.status, reply.retry_after_s));
        }
        let device = token_from_body(&reply.body)?;
        let mut state = self.state.lock().await;
        state.device = Some(copy(&device));
        self.device_generation.fetch_add(1, Ordering::AcqRel);
        self.set_user(&mut state, None);
        state.failed = None;
        self.set_info(None);
        if let Err(error) = self.secrets.set(&self.key, device).await {
            tracing::warn!(
                ?error,
                backend = self.secrets.backend_name(),
                "device token kept in memory only: the keyring refused it"
            );
        }
        match self.refresh_locked(&mut state).await {
            Ok(_) | Err(SyncError::Sync10) => {}
            Err(other) => return Err(other),
        }
        state
            .user
            .as_ref()
            .map(|cached| cached.info.clone())
            .ok_or(SyncError::NotPaired)
    }

    /// The cached user token, refreshed at 80 % of its lifetime; while that refresh fails transiently, the
    /// cached token until 30 s before it expires (module doc). While another token operation holds the mutex
    /// (a refresh in flight), the cached token's copy answers at once if it is still valid. `Sync10` for a
    /// sync 1.0 account, so nothing under `/sync` is ever requested for one.
    pub async fn user_token(&self) -> Result<Secret, SyncError> {
        let mut state = match self.state.try_lock() {
            Ok(state) => state,
            Err(_) => {
                if let Some(answer) = self.published_answer((self.clock)()) {
                    return answer;
                }
                self.state.lock().await
            }
        };
        if let Some(cached) = &state.user
            && (self.clock)() < cached.refresh_at_ms
        {
            return cached.answer();
        }
        self.refresh_locked(&mut state).await
    }

    /// A fresh user token after a 401 from a data endpoint. A token obtained under a second ago is
    /// returned as it is: the 401 was for the one before it (the burst one expiry causes refreshes once).
    /// The published copy is withdrawn first, before waiting for the mutex, so `user_token` callers that
    /// find the mutex held (a refresh in flight) never get the token a data endpoint just rejected.
    pub async fn on_unauthorized(&self) -> Result<Secret, SyncError> {
        *self
            .published
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
        let mut state = self.state.lock().await;
        if let Some(cached) = &state.user
            && cached.info.sync15
            && within(cached.obtained_ms, (self.clock)(), FRESH_MS)
        {
            // A token issued after the rejected one: publish it again (the withdrawal may have taken it).
            self.publish(state.user.as_ref());
            return Ok(copy(&cached.token));
        }
        self.set_user(&mut state, None);
        self.refresh_locked(&mut state).await
    }

    /// The account the last user token named (fetches one if none is cached); `None` when not paired.
    pub async fn account(&self) -> Result<Option<AccountInfo>, SyncError> {
        if let Some(info) = self.cached_info() {
            return Ok(Some(info));
        }
        match self.user_token().await {
            Ok(_) | Err(SyncError::Sync10) => Ok(self.cached_info()),
            Err(SyncError::NotPaired) => Ok(None),
            Err(other) => Err(other),
        }
    }

    /// Deletes the keyring item, then forgets the tokens. Sends nothing to the server (rmfakecloud's
    /// `device/delete` is a no-op, and it is not one of the two POSTs M1 may send). A keyring that refuses the
    /// delete leaves everything as it was (memory and keyring agree: still paired) and returns its error.
    pub async fn unpair(&self) -> Result<(), SyncError> {
        let mut state = self.state.lock().await;
        self.secrets.delete(&self.key).await?;
        self.set_user(&mut state, None);
        *state = State::default();
        self.set_info(None);
        Ok(())
    }

    /// How many device tokens `pair` has installed: a pairing that changed it and then failed (on the first user
    /// token) still replaced the device token.
    pub(crate) fn device_generation(&self) -> u64 {
        self.device_generation.load(Ordering::Acquire)
    }

    /// Whether a device token is held (memory or keyring).
    pub(crate) async fn has_device_token(&self) -> Result<bool, SyncError> {
        let mut state = self.state.lock().await;
        if state.device.is_none() {
            state.device = self.secrets.get(&self.key).await?;
        }
        Ok(state.device.is_some())
    }

    fn cached_info(&self) -> Option<AccountInfo> {
        self.info
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn set_info(&self, info: Option<AccountInfo>) {
        *self.info.lock().unwrap_or_else(PoisonError::into_inner) = info;
    }

    /// Sets the cached user token (under the mutex, which `state` proves) and its published copy together.
    fn set_user(&self, state: &mut State, user: Option<Cached>) {
        self.publish(user.as_ref());
        state.user = user;
    }

    /// Replaces the published copy with a copy of `user`, or withdraws it.
    fn publish(&self, user: Option<&Cached>) {
        *self
            .published
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = user.map(|cached| Published {
            token: copy(&cached.token),
            valid_until_ms: cached.valid_until_ms,
            sync15: cached.info.sync15,
        });
    }

    /// The published copy's answer at `now`, when it is still valid.
    fn published_answer(&self, now: i64) -> Option<Result<Secret, SyncError>> {
        let slot = self
            .published
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let published = slot.as_ref().filter(|p| now < p.valid_until_ms)?;
        Some(if published.sync15 {
            Ok(copy(&published.token))
        } else {
            Err(SyncError::Sync10)
        })
    }

    /// One refresh, under the state lock the caller holds: refreshes are serialised and concurrent callers
    /// share one (single-flight). A failure (keyring read or `user/new`) is remembered for
    /// `FAILED_REFRESH_MS` and repeated without asking again. While it fails transiently, the cached token
    /// answers until its `valid_until_ms`; only then does the caller get the error (`pair` and
    /// `on_unauthorized` drop the cached token first, so they never fall back to it). A failure that is not
    /// transient (a revoked device token among them) drops the cached token. Never clears `state.device`.
    ///
    /// The clock is read twice. The start (`started`) checks the failure memory and dates the token's refresh
    /// point and validity (counting from the start is conservative). The end (`ended`), read once the POST is
    /// over, stamps the 1 s reuse and the failure memory and decides the fallback, so the callers queued
    /// behind a slow POST share its answer and no token that expired during it is served.
    async fn refresh_locked(&self, state: &mut State) -> Result<Secret, SyncError> {
        let started = (self.clock)();
        let remembered = state
            .failed
            .as_ref()
            .filter(|failed| within(failed.at_ms, started, FAILED_REFRESH_MS))
            .map(|failed| failed.error.to_error());
        let (error, now) = match remembered {
            Some(error) => (error, started),
            None => {
                let fetched = self.fetch_locked(state, started).await;
                let ended = (self.clock)();
                match fetched {
                    Ok(fetched) => return self.install_locked(state, fetched, ended),
                    Err(SyncError::NotPaired) => return Err(SyncError::NotPaired),
                    Err(error) => {
                        state.failed = Some(Failed {
                            at_ms: ended,
                            error: Remembered::of(&error),
                        });
                        if !transient(&error) {
                            // Definitive (a revoked device token, a TLS rejection, a reply that is not a
                            // token, another status): the cached token is not ridden on.
                            self.set_user(state, None);
                        } else if state
                            .user
                            .as_ref()
                            .is_some_and(|cached| ended < cached.valid_until_ms)
                        {
                            tracing::warn!(%error, "user token refresh failed; the current token stays in use until it expires");
                        }
                        (error, ended)
                    }
                }
            }
        };
        match &state.user {
            Some(cached) if transient(&error) && now < cached.valid_until_ms => cached.answer(),
            _ => Err(error),
        }
    }

    /// Caches a fetched token (clearing a remembered failure), stamped `ended`, and answers with it.
    fn install_locked(
        &self,
        state: &mut State,
        fetched: Fetched,
        ended: i64,
    ) -> Result<Secret, SyncError> {
        state.failed = None;
        self.set_info(Some(fetched.info.clone()));
        let cached = Cached {
            token: fetched.token,
            refresh_at_ms: fetched.refresh_at_ms,
            valid_until_ms: fetched.valid_until_ms,
            obtained_ms: ended,
            info: fetched.info,
        };
        let answer = cached.answer();
        self.set_user(state, Some(cached));
        answer
    }

    /// The device token (memory, else the keyring), then one `user/new` POST: the user token, its account,
    /// when to refresh it and how long to serve it if that refresh fails (both counted from `started`).
    async fn fetch_locked(&self, state: &mut State, started: i64) -> Result<Fetched, SyncError> {
        if state.device.is_none() {
            state.device = self.secrets.get(&self.key).await?;
        }
        let device = state.device.as_ref().ok_or(SyncError::NotPaired)?;
        let reply = self
            .http
            .post_token(&self.server, TokenPath::User, Some(device), None)
            .await?;
        match reply.status {
            200 => {}
            // The device token was revoked (module doc): definitive, though the token itself is kept.
            401 | 403 => return Err(SyncError::Unauthorized),
            status => return Err(SyncError::from_status(status, reply.retry_after_s)),
        }
        let token = token_from_body(&reply.body)?;
        let claims = jwt::decode_unverified(token.expose())?;
        // The one wall-clock reading: `expires_ms` is a date (used only when the token has no `exp`).
        let info = claims.account_info(now_ms())?;
        let ours = self.device_id.hyphenated().to_string();
        if claims
            .device_id
            .as_deref()
            .is_some_and(|id| !id.eq_ignore_ascii_case(&ours))
        {
            tracing::warn!("the user token names a different device id (S11)");
        }
        // For the official cloud's manual checklist (B8): its token lifetime, `level` values, scopes and region are
        // unverified (R2 §2.5, §10 Q3). Ids and enums only (spec §13.3): numbers, and each string the server chose
        // as a log word or `Other` (`transport::verify::is_log_word`), at most 32 scopes plus the count of the
        // rest. Field by field, so no future `AccountInfo` field can join the line unnoticed.
        let scopes = LogScopes(&info.scopes);
        tracing::debug!(
            exp_minus_iat_s = ?claims.exp.zip(claims.iat).map(|(exp, iat)| exp.saturating_sub(iat)),
            refresh_in_ms = claims.refresh_at_ms(0),
            expires_ms = info.expires_ms,
            sync15 = info.sync15,
            level = ?info.level.as_deref().map(LogWord),
            tectonic = ?claims.tectonic.as_deref().map(LogWord),
            scopes = ?scopes,
            scopes_more = scopes.more(),
            "user token claims"
        );
        Ok(Fetched {
            token,
            info,
            refresh_at_ms: claims.refresh_at_ms(started),
            valid_until_ms: started
                .saturating_add(claims.valid_for_ms())
                .saturating_sub(EXPIRY_MARGIN_MS),
        })
    }
}
