// SPDX-License-Identifier: AGPL-3.0-or-later
//! The fallback when no Secret Service answers (spec §12.2): secrets live in this process only and
//! are gone at exit. This module never touches the disk.

use std::collections::HashMap;
use std::fmt;
use std::sync::Mutex;

use crate::secret::{Secret, SecretKey};
use crate::store::{BoxFuture, MAX_SECRET_BYTES, SecretError, SecretStore, limits_exceeded};

/// Secrets for this session only.
pub struct MemoryStore {
    items: Mutex<HashMap<SecretKey, Secret>>,
}

impl MemoryStore {
    /// An empty store.
    pub fn new() -> MemoryStore {
        MemoryStore {
            items: Mutex::new(HashMap::new()),
        }
    }
}

impl Default for MemoryStore {
    fn default() -> MemoryStore {
        MemoryStore::new()
    }
}

impl fmt::Debug for MemoryStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MemoryStore").finish_non_exhaustive()
    }
}

impl SecretStore for MemoryStore {
    fn get<'a>(&'a self, key: &'a SecretKey) -> BoxFuture<'a, Result<Option<Secret>, SecretError>> {
        Box::pin(async move {
            let items = self.items.lock().map_err(|_| SecretError::Unavailable)?;
            Ok(items.get(key).map(|s| Secret::new(s.expose().to_vec())))
        })
    }

    fn set<'a>(
        &'a self,
        key: &'a SecretKey,
        value: Secret,
    ) -> BoxFuture<'a, Result<(), SecretError>> {
        Box::pin(async move {
            // The same limit as the Secret Service backend, so both stores accept the same values.
            if value.expose().len() > MAX_SECRET_BYTES {
                return Err(limits_exceeded());
            }
            let mut items = self.items.lock().map_err(|_| SecretError::Unavailable)?;
            items.insert(key.clone(), value);
            Ok(())
        })
    }

    fn delete<'a>(&'a self, key: &'a SecretKey) -> BoxFuture<'a, Result<(), SecretError>> {
        Box::pin(async move {
            let mut items = self.items.lock().map_err(|_| SecretError::Unavailable)?;
            items.remove(key);
            Ok(())
        })
    }

    fn backend_name(&self) -> &str {
        "memory (not saved)"
    }

    fn persistent(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secret::SecretKind;

    fn key(kind: SecretKind, scope: &str) -> SecretKey {
        SecretKey {
            kind,
            scope: scope.to_owned(),
        }
    }

    #[tokio::test]
    async fn a_value_above_64_kib_is_refused_like_the_keyring() {
        let store = MemoryStore::new();
        let k = key(SecretKind::DeviceToken, "a");
        store
            .set(&k, Secret::new(vec![7; 64 * 1024]))
            .await
            .unwrap();
        let refused = store
            .set(&k, Secret::new(vec![8; 64 * 1024 + 1]))
            .await
            .unwrap_err();
        assert_eq!(
            refused,
            SecretError::Dbus("org.freedesktop.DBus.Error.LimitsExceeded".to_owned())
        );
        let kept = store.get(&k).await.unwrap().unwrap();
        assert!(
            kept.expose().len() == 64 * 1024 && kept.expose().iter().all(|&b| b == 7),
            "the stored value is unchanged"
        );
    }

    #[tokio::test]
    async fn set_get_and_overwrite() {
        let store = MemoryStore::new();
        let k = key(SecretKind::DeviceToken, "a");
        assert!(store.get(&k).await.unwrap().is_none());
        store.set(&k, Secret::new(b"one".to_vec())).await.unwrap();
        assert_eq!(store.get(&k).await.unwrap().unwrap().expose(), b"one");
        store.set(&k, Secret::new(b"two".to_vec())).await.unwrap();
        assert_eq!(store.get(&k).await.unwrap().unwrap().expose(), b"two");
    }

    #[tokio::test]
    async fn keys_differ_by_kind_and_scope() {
        let store = MemoryStore::new();
        store
            .set(
                &key(SecretKind::DeviceToken, "a"),
                Secret::new(b"token".to_vec()),
            )
            .await
            .unwrap();
        assert!(
            store
                .get(&key(SecretKind::SshPassword, "a"))
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            store
                .get(&key(SecretKind::DeviceToken, "b"))
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn delete_removes_one_secret() {
        let store = MemoryStore::new();
        store
            .set(
                &key(SecretKind::DeviceToken, "a"),
                Secret::new(b"x".to_vec()),
            )
            .await
            .unwrap();
        store
            .set(
                &key(SecretKind::SshPassword, "SHA256:x"),
                Secret::new(b"y".to_vec()),
            )
            .await
            .unwrap();
        store
            .delete(&key(SecretKind::DeviceToken, "a"))
            .await
            .unwrap();
        store
            .delete(&key(SecretKind::DeviceToken, "never stored"))
            .await
            .unwrap();
        assert!(
            store
                .get(&key(SecretKind::DeviceToken, "a"))
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            store
                .get(&key(SecretKind::SshPassword, "SHA256:x"))
                .await
                .unwrap()
                .is_some()
        );
    }

    #[tokio::test]
    async fn get_returns_an_independent_copy() {
        let store = MemoryStore::new();
        let k = key(SecretKind::DeviceToken, "a");
        store.set(&k, Secret::new(b"first".to_vec())).await.unwrap();
        let copy = store.get(&k).await.unwrap().unwrap();
        store
            .set(&k, Secret::new(b"second".to_vec()))
            .await
            .unwrap();
        assert_eq!(copy.expose(), b"first");
    }

    #[test]
    fn it_says_it_is_not_persistent() {
        let store = MemoryStore::new();
        assert_eq!(store.backend_name(), "memory (not saved)");
        assert!(!store.persistent());
        assert_eq!(format!("{store:?}"), "MemoryStore { .. }");
    }
}
