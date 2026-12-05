// SPDX-License-Identifier: AGPL-3.0-or-later
//! The sync error type. No variant carries a URL, header, body or token (spec §13.3).

use std::time::Duration;

use pl_format::ids::FormatError;
use pl_secrets::store::SecretError;
use pl_store::error::StoreError;

/// Everything `pl-sync` can fail with.
#[derive(Debug, thiserror::Error)]
pub enum SyncError {
    /// Connection refused, DNS failure, timeout, reset or short read.
    #[error("network unreachable")]
    Network,
    /// The server's certificate was rejected; the SHA-256 fingerprint of its leaf certificate.
    #[error("the server's certificate is not trusted")]
    Tls {
        /// Lowercase hex SHA-256 of the rejected certificate (empty when none was seen).
        fingerprint_sha256: String,
    },
    /// The server answered with an unexpected status (never 429: see `TooManyRequests`).
    #[error("server answered HTTP {0}")]
    Status(u16),
    /// The server answered 429 Too Many Requests. `retry_after_s` is its `Retry-After` (delta-seconds or an
    /// HTTP-date) clamped to 1..=3600 s, `None` when absent or unreadable; B5 and B6 wait at least that long.
    #[error("the server asks Paperline to slow down")]
    TooManyRequests {
        /// Seconds the server asked for (1..=3600), when it said.
        retry_after_s: Option<u32>,
    },
    /// 401 after one refresh (data endpoint), or 401 or 403 from `user/new` (the device token was revoked).
    #[error("not authorised")]
    Unauthorized,
    /// Bytes do not hash to their name.
    #[error("downloaded bytes do not match their hash")]
    HashMismatch,
    /// Bytes do not match the `x-goog-hash` CRC-32C.
    #[error("downloaded bytes do not match the transfer checksum")]
    CrcMismatch,
    /// A response was larger than its limit.
    #[error("response larger than its limit")]
    TooLarge,
    /// A request M1 may not send (anything but GET, the websocket upgrade and the two token POSTs).
    #[error("blocked: Paperline M1 sends nothing to the server but reads and token requests")]
    WriteBlocked,
    /// Server data failed to parse.
    #[error("format: {0}")]
    Format(#[from] FormatError),
    /// The local store failed.
    #[error("store: {0}")]
    Store(#[from] StoreError),
    /// The keyring failed.
    #[error("keyring: {0}")]
    Secret(#[from] SecretError),
    /// No device token is stored for this server.
    #[error("not paired")]
    NotPaired,
    /// The account is on legacy sync 1.0 (`sync:default`); Paperline refuses to sync (S15).
    #[error("the account uses sync 1.0")]
    Sync10,
}

impl SyncError {
    /// The error for an unexpected status: 429 is `TooManyRequests` with the reply's `Retry-After`, any other
    /// status is `Status`.
    pub(crate) fn from_status(status: u16, retry_after_s: Option<u32>) -> SyncError {
        if status == 429 {
            SyncError::TooManyRequests { retry_after_s }
        } else {
            SyncError::Status(status)
        }
    }

    /// How long the server asked to wait: a `TooManyRequests` that carried a `Retry-After`.
    #[allow(dead_code)] // B5 and B6 wait at least this long; B2 only produces it
    pub(crate) fn retry_after(&self) -> Option<Duration> {
        match self {
            SyncError::TooManyRequests {
                retry_after_s: Some(seconds),
            } => Some(Duration::from_secs(u64::from(*seconds))),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_429_is_too_many_requests_and_only_it_carries_a_wait() {
        let busy = SyncError::from_status(429, Some(30));
        assert!(matches!(
            busy,
            SyncError::TooManyRequests {
                retry_after_s: Some(30)
            }
        ));
        assert_eq!(busy.retry_after(), Some(Duration::from_secs(30)));
        assert_eq!(
            SyncError::from_status(429, None).retry_after(),
            None,
            "no Retry-After"
        );
        let unavailable = SyncError::from_status(503, Some(30));
        assert!(
            matches!(unavailable, SyncError::Status(503)),
            "a 503's Retry-After is not kept"
        );
        assert_eq!(unavailable.retry_after(), None);
    }
}
