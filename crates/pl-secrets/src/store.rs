// SPDX-License-Identifier: AGPL-3.0-or-later
//! The `SecretStore` trait (spec §5.3, §12.2), its error type, and `open_default`.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use crate::memory::MemoryStore;
use crate::secret::{Secret, SecretKey};
use crate::service::SecretService;

/// A boxed, sendable future: keeps `SecretStore` object-safe without `async-trait`.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Why a keyring call failed. Texts carry fixed words and D-Bus error names only.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SecretError {
    /// The user dismissed the unlock prompt, or did not answer it in time.
    #[error("keyring locked")]
    Locked,
    /// No Secret Service answers on the session bus.
    #[error("no keyring available")]
    Unavailable,
    /// The service returned another D-Bus error (its error name).
    #[error("keyring error: {0}")]
    Dbus(String),
}

/// Where secrets live: the Secret Service, or memory for this session only.
pub trait SecretStore: Send + Sync {
    /// The secret for `key`, if one is stored.
    fn get<'a>(&'a self, key: &'a SecretKey) -> BoxFuture<'a, Result<Option<Secret>, SecretError>>;
    /// Stores (or replaces) the secret for `key`.
    fn set<'a>(
        &'a self,
        key: &'a SecretKey,
        value: Secret,
    ) -> BoxFuture<'a, Result<(), SecretError>>;
    /// Deletes the secret for `key`; deleting nothing is not an error.
    fn delete<'a>(&'a self, key: &'a SecretKey) -> BoxFuture<'a, Result<(), SecretError>>;
    /// For the Settings diagnostic: "KWallet", "GNOME Keyring", "memory (not saved)", …
    fn backend_name(&self) -> &str;
    /// False when secrets are lost at exit.
    fn persistent(&self) -> bool;
}

/// The session's Secret Service when one answers with a default collection, else memory only.
pub async fn open_default() -> Arc<dyn SecretStore> {
    open_at(None).await
}

/// `open_default` on the session bus (`None`) or on the bus at `address` (tests).
pub(crate) async fn open_at(address: Option<&str>) -> Arc<dyn SecretStore> {
    match SecretService::connect(address).await {
        Ok(service) => Arc::new(service),
        Err(e) => {
            tracing::warn!(error = %e, "no usable Secret Service; secrets stay in memory for this session");
            Arc::new(MemoryStore::new())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_memory_store_and_secret_types_never_touch_files_or_the_environment() {
        for (file, source) in [
            ("memory.rs", include_str!("memory.rs")),
            ("secret.rs", include_str!("secret.rs")),
        ] {
            for banned in [
                "std::fs",
                "tokio::fs",
                "File::",
                "OpenOptions",
                "std::env",
                "Command::",
            ] {
                assert!(!source.contains(banned), "{file} mentions {banned}");
            }
        }
        // Compiles only while the trait stays object-safe (dyn-compatible).
        let _object_safe: Option<Box<dyn SecretStore>> = None;
    }
}
