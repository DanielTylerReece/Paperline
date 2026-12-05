// SPDX-License-Identifier: AGPL-3.0-or-later
//! Reads a JWT's payload WITHOUT verifying it (R2 §2.4: rmapi does the same; the server is the
//! one that verifies). Only the claims Paperline needs are read.

use base64::Engine as _;
use pl_format::ids::FormatError;
use serde_json::Value;

use super::AccountInfo;
use crate::error::SyncError;
use crate::http::MAX_TOKEN_BYTES;

/// Assumed lifetime when a token carries no `exp`/`iat` [I] (official lifetime unknown, R2 §10 Q3).
pub(crate) const DEFAULT_LIFETIME_MS: i64 = 3_600_000;
/// Shortest lifetime used for refresh timing: an `exp − iat` of a few seconds (broken or hostile) would
/// otherwise refresh on nearly every request.
pub(crate) const MIN_LIFETIME_MS: i64 = 60_000;

/// The claims Paperline reads.
pub(crate) struct Claims {
    pub(crate) exp: Option<i64>,
    pub(crate) iat: Option<i64>,
    pub(crate) scopes: Vec<String>,
    pub(crate) device_id: Option<String>,
    /// The region claim (`eu` on rmfakecloud). Read, never acted on: the sync host does not follow it
    /// (B8; R2 §1.1 marks the claim-to-host link as inferred).
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) tectonic: Option<String>,
    pub(crate) level: Option<String>,
    pub(crate) account_id: Option<String>,
}

fn malformed() -> SyncError {
    SyncError::Format(FormatError::Json)
}

/// The claims of `token`, at most [`MAX_TOKEN_BYTES`] long (the token reply limit; `http.rs` already caps
/// replies there, this keeps the bound next to the decoder).
pub(crate) fn decode_unverified(token: &[u8]) -> Result<Claims, SyncError> {
    if token.len() as u64 > MAX_TOKEN_BYTES {
        return Err(SyncError::TooLarge);
    }
    let text = std::str::from_utf8(token).map_err(|_| malformed())?;
    let mut parts = text.split('.');
    let (Some(_header), Some(payload)) = (parts.next(), parts.next()) else {
        return Err(malformed());
    };
    let raw = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload.trim_end_matches('='))
        .map_err(|_| malformed())?;
    let value: Value = serde_json::from_slice(&raw).map_err(|_| malformed())?;
    let object = value.as_object().ok_or_else(malformed)?;
    let string = |key: &str| object.get(key).and_then(Value::as_str).map(str::to_owned);
    let account_id = string("sub").filter(|s| !s.is_empty()).or_else(|| {
        object
            .get("auth0-profile")
            .and_then(|p| p.get("UserID"))
            .and_then(Value::as_str)
            .map(str::to_owned)
    });
    Ok(Claims {
        exp: object.get("exp").and_then(Value::as_i64),
        iat: object.get("iat").and_then(Value::as_i64),
        scopes: string("scopes")
            .map(|s| s.split_whitespace().map(str::to_owned).collect())
            .unwrap_or_default(),
        device_id: string("device-id"),
        tectonic: string("tectonic"),
        level: string("level"),
        account_id,
    })
}

impl Claims {
    /// sync 1.5 scopes (R2 §2.4).
    pub(crate) fn sync15(&self) -> bool {
        self.scopes
            .iter()
            .any(|s| matches!(s.as_str(), "sync:tortoise" | "sync:fox" | "sync:hare"))
    }

    /// `exp − iat` in ms, at least [`MIN_LIFETIME_MS`]; [`DEFAULT_LIFETIME_MS`] without both or when `exp` is not
    /// after `iat`. Saturates: the claims are untrusted.
    pub(crate) fn lifetime_ms(&self) -> i64 {
        match (self.exp, self.iat) {
            (Some(exp), Some(iat)) if exp > iat => exp
                .saturating_sub(iat)
                .saturating_mul(1000)
                .max(MIN_LIFETIME_MS),
            _ => DEFAULT_LIFETIME_MS,
        }
    }

    /// How long the token is valid by its own claims, from its arrival: `exp − iat` with no minimum (the
    /// clamp in [`Claims::lifetime_ms`] only paces refreshes), [`DEFAULT_LIFETIME_MS`] without both, 0 when
    /// `exp` is not after `iat` (a token that claims no life is never served past a failed refresh).
    pub(crate) fn valid_for_ms(&self) -> i64 {
        match (self.exp, self.iat) {
            (Some(exp), Some(iat)) if exp > iat => exp.saturating_sub(iat).saturating_mul(1000),
            (Some(_), Some(_)) => 0,
            _ => DEFAULT_LIFETIME_MS,
        }
    }

    /// 80 % of the lifetime after `now` (the local arrival time).
    pub(crate) fn refresh_at_ms(&self, now: i64) -> i64 {
        now.saturating_add(self.lifetime_ms() / 10 * 8)
    }

    pub(crate) fn account_info(&self, now: i64) -> Result<AccountInfo, SyncError> {
        let account_id = self.account_id.clone().ok_or_else(malformed)?;
        let expires_ms = self
            .exp
            .map_or(now.saturating_add(self.lifetime_ms()), |exp| {
                exp.saturating_mul(1000)
            });
        Ok(AccountInfo {
            account_id,
            scopes: self.scopes.clone(),
            sync15: self.sync15(),
            level: self.level.clone(),
            expires_ms,
        })
    }
}
