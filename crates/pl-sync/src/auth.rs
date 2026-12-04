// SPDX-License-Identifier: AGPL-3.0-or-later
// Derived from: rmapi api/auth.go and auth/{auth,transport}.go (AGPL-3.0).
//! Pairing and tokens (spec §6.1; R2 §2). The device token lives in the keyring and survives
//! every transient failure (S12); the user token is cached, refreshed at 80 % of its lifetime and
//! after a 401, one refresh at a time.
//!
//! **A transient refresh failure never fails a call the current token can still serve.** When the
//! refresh due at 80 % fails transiently (network, 5xx, 429, the keyring), callers keep getting the
//! cached user token until its expiry less [`EXPIRY_MARGIN_MS`] (30 s), both counted from the local
//! time the token arrived (its own `exp − iat`; clock skew only shifts timing, R2 §2.5). The failure is
//! remembered for [`FAILED_REFRESH_MS`] (30 s), so the refresh is retried at most once per 30 s however
//! many calls come in. Only when no valid token remains does a caller get the refresh's error.
//!
//! **A revoked device token is definitive.** A 401 or 403 from `user/new` is `Unauthorized` ("re-pair
//! needed"): the cached user token is dropped and every caller gets `Unauthorized` at once (remembered
//! for 30 s like any failure, then tried again). The device token is still kept: only `unpair`, the
//! user's action, deletes it (spec §6.1 step 6). Any other failure (a TLS rejection, a reply that is not
//! a token, another status) is not ridden out either: it reaches the caller at once. A user token the
//! server answered 401 to is not valid whatever its expiry: `on_unauthorized` drops it before
//! refreshing, so it is never served again.

mod jwt;
#[cfg(test)]
mod tests;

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

/// `deviceDesc` Paperline registers with (R2 §2.2).
const DEVICE_DESC: &str = "desktop-linux";
/// One-time codes are 8 ASCII letters or digits (rmfakecloud mints 8 lowercase letters).
const CODE_LEN: usize = 8;
/// Longest `/health` body read; rmfakecloud's "Working, N clients" is a few bytes.
const MAX_HEALTH_BYTES: u64 = 4096;
/// `on_unauthorized` reuses a token younger than this (the 401 was for the one before it).
const FRESH_MS: i64 = 1_000;
/// A failed refresh is repeated, without a POST or a keyring read, for this long.
const FAILED_REFRESH_MS: i64 = 30_000;
/// After a failed refresh the cached user token is served until this long before it expires, so a request
/// sent with it still arrives in time.
const EXPIRY_MARGIN_MS: i64 = 30_000;

/// A refresh failure the cached user token may ride out (module doc): the network, a 5xx, a 429 or the
/// keyring. A revoked device token (`Unauthorized`), a TLS rejection, a reply that is not a token and any
/// other status are not.
fn transient(error: &SyncError) -> bool {
    match error {
        SyncError::Network | SyncError::TooManyRequests { .. } | SyncError::Secret(_) => true,
        SyncError::Status(status) => (500..=599).contains(status),
        _ => false,
    }
}

/// `now` lies in `[start, start + window)`. A wall clock stepped back puts `now` before `start`, which is
/// outside: a step back never stretches a reuse or a remembered failure.
fn within(start: i64, now: i64, window: i64) -> bool {
    matches!(now.checked_sub(start), Some(age) if (0..window).contains(&age))
}

/// What `GET /health` said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeResult {
    /// The body started with "Working" (rmfakecloud's health text).
    pub is_rmfakecloud: bool,
}

/// What the user token says about the account (ACC-04). `Debug` redacts `account_id` (the account name on
/// rmfakecloud, spec §13.3).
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
            .field("scopes", &self.scopes)
            .field("sync15", &self.sync15)
            .field("level", &self.level)
            .field("expires_ms", &self.expires_ms)
            .finish()
    }
}

/// Pairing and token state for one server. Every token operation holds `state`'s one async mutex, so
/// refreshes are serialised and concurrent callers share one (spec §6.1 step 5).
pub struct Auth {
    http: Arc<Http>,
    server: ServerKind,
    secrets: Arc<dyn SecretStore>,
    /// The device token's keyring item: `DeviceToken` under the account scope.
    key: SecretKey,
    device_id: Uuid,
    state: Mutex<State>,
    /// The account the last user token named, outside `state` so `account` does not wait behind a refresh.
    info: StdMutex<Option<AccountInfo>>,
    /// Milliseconds since the epoch (the system clock; tests inject theirs).
    clock: fn() -> i64,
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
    /// When the refresh that failed started (the injected clock).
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
    /// 80 % of its lifetime after it arrived.
    refresh_at_ms: i64,
    /// Its expiry less [`EXPIRY_MARGIN_MS`] (local clock): served past a failed refresh until then.
    valid_until_ms: i64,
    /// When it arrived (local clock).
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
            info: StdMutex::new(None),
            clock: now_ms,
        }
    }

    #[cfg(test)]
    pub(crate) fn with_clock(mut self, clock: fn() -> i64) -> Auth {
        self.clock = clock;
        self
    }

    /// `GET /health` on rmfakecloud (its answer is "Working, N clients"); the official cloud is not probed.
    /// Discovery answers are never followed (R2 §1.2). A body over 4 KiB is not rmfakecloud's.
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
        Ok(ProbeResult {
            is_rmfakecloud: reply.status == 200 && reply.body.starts_with(b"Working"),
        })
    }

    /// Registers this installation with a one-time code and fetches the first user token. The code is
    /// trimmed and lowercased and must be 8 ASCII letters or digits, else `Status(400)` without a request.
    /// The device token is kept in memory first, then written to the keyring; a keyring that refuses it
    /// keeps the pairing for this session (a warning is logged). A sync 1.0 account pairs
    /// (`AccountInfo.sync15 == false`); `user_token` then refuses it.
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
        state.user = None;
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
    /// cached token until 30 s before it expires (module doc). `Sync10` for a sync 1.0 account, so nothing under
    /// `/sync` is ever requested for one.
    pub async fn user_token(&self) -> Result<Secret, SyncError> {
        let mut state = self.state.lock().await;
        if let Some(cached) = &state.user
            && (self.clock)() < cached.refresh_at_ms
        {
            return cached.answer();
        }
        self.refresh_locked(&mut state).await
    }

    /// A fresh user token after a 401 from a data endpoint. A token obtained under a second ago is
    /// returned as it is: the 401 was for the one before it (the burst one expiry causes refreshes once).
    pub async fn on_unauthorized(&self) -> Result<Secret, SyncError> {
        let mut state = self.state.lock().await;
        if let Some(cached) = &state.user
            && cached.info.sync15
            && within(cached.obtained_ms, (self.clock)(), FRESH_MS)
        {
            return Ok(copy(&cached.token));
        }
        state.user = None;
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

    /// Forgets the tokens and deletes the keyring item. Sends nothing to the server (rmfakecloud's
    /// `device/delete` is a no-op, and it is not one of the two POSTs M1 may send).
    pub async fn unpair(&self) -> Result<(), SyncError> {
        let mut state = self.state.lock().await;
        *state = State::default();
        self.set_info(None);
        self.secrets.delete(&self.key).await?;
        Ok(())
    }

    /// Whether a device token is held (memory or keyring).
    #[allow(dead_code)] // B6 (engine) reports it in the status snapshot; B3 only tests it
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

    /// One refresh, under the state lock the caller holds: refreshes are serialised and concurrent callers
    /// share one (single-flight). A failure (keyring read or `user/new`) is remembered for
    /// `FAILED_REFRESH_MS` and repeated without asking again. While it fails transiently, the cached token answers
    /// until its `valid_until_ms`; only then does the caller get the error (`pair` and `on_unauthorized` drop
    /// the cached token first, so they never fall back to it); a revoked device token (`Unauthorized`) drops it.
    /// Never clears `state.device`.
    async fn refresh_locked(&self, state: &mut State) -> Result<Secret, SyncError> {
        let now = (self.clock)();
        let remembered = state
            .failed
            .as_ref()
            .filter(|failed| within(failed.at_ms, now, FAILED_REFRESH_MS))
            .map(|failed| failed.error.to_error());
        let error = match remembered {
            Some(error) => error,
            None => match self.fetch_locked(state, now).await {
                Ok(fetched) => return self.install_locked(state, fetched, now),
                Err(SyncError::NotPaired) => return Err(SyncError::NotPaired),
                Err(error) => {
                    state.failed = Some(Failed {
                        at_ms: now,
                        error: Remembered::of(&error),
                    });
                    if matches!(error, SyncError::Unauthorized) {
                        // The device token was revoked: its user tokens are dead too.
                        state.user = None;
                    } else if transient(&error)
                        && state
                            .user
                            .as_ref()
                            .is_some_and(|cached| now < cached.valid_until_ms)
                    {
                        tracing::warn!(%error, "user token refresh failed; the current token stays in use until it expires");
                    }
                    error
                }
            },
        };
        match &state.user {
            Some(cached) if transient(&error) && now < cached.valid_until_ms => cached.answer(),
            _ => Err(error),
        }
    }

    /// Caches a fetched token (clearing a remembered failure) and answers with it.
    fn install_locked(
        &self,
        state: &mut State,
        fetched: Fetched,
        now: i64,
    ) -> Result<Secret, SyncError> {
        state.failed = None;
        self.set_info(Some(fetched.info.clone()));
        let cached = Cached {
            token: fetched.token,
            refresh_at_ms: fetched.refresh_at_ms,
            valid_until_ms: fetched.valid_until_ms,
            obtained_ms: now,
            info: fetched.info,
        };
        let answer = cached.answer();
        state.user = Some(cached);
        answer
    }

    /// The device token (memory, else the keyring), then one `user/new` POST: the user token, its account,
    /// when to refresh it and how long to serve it if that refresh fails.
    async fn fetch_locked(&self, state: &mut State, now: i64) -> Result<Fetched, SyncError> {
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
        let info = claims.account_info(now)?;
        let ours = self.device_id.hyphenated().to_string();
        if claims
            .device_id
            .as_deref()
            .is_some_and(|id| !id.eq_ignore_ascii_case(&ours))
        {
            tracing::warn!("the user token names a different device id (S11)");
        }
        Ok(Fetched {
            token,
            info,
            refresh_at_ms: claims.refresh_at_ms(now),
            valid_until_ms: now
                .saturating_add(claims.valid_for_ms())
                .saturating_sub(EXPIRY_MARGIN_MS),
        })
    }
}
