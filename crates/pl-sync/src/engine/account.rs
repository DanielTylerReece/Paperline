// SPDX-License-Identifier: AGPL-3.0-or-later
//! The server scope (keyring scope and account-file name) and the account file: the one piece of
//! engine state on disk, so a restart opens the right catalogue before any network (ACC-08).
//!
//! The file holds the account's key (`AccountKey::derive(origin, account id)`, 32 lowercase hex
//! characters), never the account name (spec §5.6). Reading it back is the one place an `AccountKey`
//! is built from stored text, and only text of exactly that shape is accepted, so it can never name a
//! directory outside `data` and `cache` (`Paths::account_dir`).
//!
//! Next to it, `<data>/servers/<key>.wipe` marks a cache deletion the user asked for (unpair with "delete",
//! ACC-05) that has not completed: a restart finishes it before it opens anything of that account.

use std::fs::{DirBuilder, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use pl_store::error::StoreError;
use pl_store::paths::{AccountKey, Paths};
use sha2::{Digest, Sha256};

use crate::error::SyncError;
use crate::server::ServerKind;

/// Longest account file read (a key and a newline are 33 bytes).
const MAX_ACCOUNT_FILE: u64 = 64;

/// First 32 hex of `sha256(origin)` (spec §12.2: the device token's scope is the server hash).
pub(super) fn server_scope(server: &ServerKind) -> String {
    let digest = hex::encode(Sha256::digest(server.origin().as_bytes()));
    digest.get(..32).map(str::to_owned).unwrap_or(digest)
}

/// `<data>/servers/<scope>.account`.
pub(super) fn account_file(paths: &Paths, scope: &str) -> PathBuf {
    paths.data.join("servers").join(format!("{scope}.account"))
}

fn io(error: std::io::Error) -> SyncError {
    SyncError::Store(StoreError::Io(error))
}

/// Exactly what `AccountKey::derive` produces: 32 lowercase hex characters.
fn is_key(text: &str) -> bool {
    text.len() == 32
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The account key stored for this server, if any (a malformed or oversized file reads as none).
pub(super) fn read(path: &Path) -> Result<Option<AccountKey>, SyncError> {
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(io(error)),
    };
    let mut text = String::new();
    let read = std::io::Read::read_to_string(
        &mut std::io::Read::take(file, MAX_ACCOUNT_FILE + 1),
        &mut text,
    );
    match read {
        Ok(len) if len as u64 <= MAX_ACCOUNT_FILE => {
            let key = text.trim();
            Ok(is_key(key).then(|| AccountKey(key.to_owned())))
        }
        // Longer than any key, or not UTF-8: not an account file this build wrote.
        Ok(_) => Ok(None),
        Err(error) if error.kind() == std::io::ErrorKind::InvalidData => Ok(None),
        Err(error) => Err(io(error)),
    }
}

/// Writes the key (temp file, fsync, rename; file 0600, directory 0700).
pub(super) fn write(path: &Path, key: &AccountKey) -> Result<(), SyncError> {
    write_durable(path, format!("{}\n", key.0).as_bytes())
}

/// Writes `bytes` to `path` so that it survives a crash: a temp file next to it, fsync, rename, then the directory
/// synced (file 0600, directory 0700).
fn write_durable(path: &Path, bytes: &[u8]) -> Result<(), SyncError> {
    if let Some(dir) = path.parent() {
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(io)?;
    }
    let mut temp = path.as_os_str().to_owned();
    temp.push(".tmp");
    let temp = PathBuf::from(temp);
    let mut file = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .mode(0o600)
        .open(&temp)
        .map_err(io)?;
    file.write_all(bytes).map_err(io)?;
    file.sync_all().map_err(io)?;
    std::fs::rename(&temp, path).map_err(io)?;
    sync_parent(path)
}

/// The rename or removal of `path` is durable once its directory is synced.
fn sync_parent(path: &Path) -> Result<(), SyncError> {
    if let Some(dir) = path.parent() {
        std::fs::File::open(dir)
            .and_then(|dir| dir.sync_all())
            .map_err(io)?;
    }
    Ok(())
}

/// Removes the account file or a wipe marker, durably; a missing one is fine.
pub(super) fn remove(path: &Path) -> Result<(), SyncError> {
    match std::fs::remove_file(path) {
        Ok(()) => sync_parent(path),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(io(error)),
    }
}

/// `<data>/servers/<key>.wipe`: the deletion of `key`'s catalogue and caches the user asked for and that has not
/// completed. It names the account by its key only.
pub(super) fn wipe_marker(paths: &Paths, key: &AccountKey) -> PathBuf {
    paths.data.join("servers").join(format!("{}.wipe", key.0))
}

/// Records a requested deletion durably (an empty marker file).
pub(super) fn write_marker(path: &Path) -> Result<(), SyncError> {
    write_durable(path, b"")
}

/// Every account whose deletion a marker records (a name of any other shape is ignored).
pub(super) fn pending_wipes(paths: &Paths) -> Result<Vec<AccountKey>, SyncError> {
    let entries = match std::fs::read_dir(paths.data.join("servers")) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(io(error)),
    };
    let mut keys = Vec::new();
    for entry in entries {
        let name = entry.map_err(io)?.file_name();
        if let Some(key) = name
            .to_str()
            .and_then(|name| name.strip_suffix(".wipe"))
            .filter(|key| is_key(key))
        {
            keys.push(AccountKey(key.to_owned()));
        }
    }
    Ok(keys)
}

/// Blocking file or store work off the async workers.
pub(super) async fn blocking<R: Send + 'static>(
    job: impl FnOnce() -> Result<R, SyncError> + Send + 'static,
) -> Result<R, SyncError> {
    tokio::task::spawn_blocking(job)
        .await
        .map_err(|_| SyncError::Store(StoreError::Corrupt("an engine task did not finish")))?
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    fn mode(path: &Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn wipe_markers_name_accounts_by_key_and_nothing_else_counts() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::for_tests(dir.path());
        assert!(
            pending_wipes(&paths).unwrap().is_empty(),
            "no directory yet"
        );
        let key = AccountKey::derive("http://127.0.0.1:3000", "someone");
        let marker = wipe_marker(&paths, &key);
        write_marker(&marker).unwrap();
        assert_eq!(mode(&marker), 0o600);
        let servers = paths.data.join("servers");
        assert_eq!(mode(&servers), 0o700);
        std::fs::write(servers.join("NOT-A-KEY.wipe"), b"").unwrap();
        std::fs::write(servers.join(format!("{}.wipe.tmp", key.0)), b"").unwrap();
        std::fs::write(servers.join(format!("{}.account", key.0)), b"").unwrap();
        assert_eq!(pending_wipes(&paths).unwrap(), vec![key]);
        remove(&marker).unwrap();
        remove(&marker).unwrap();
        assert!(pending_wipes(&paths).unwrap().is_empty());
    }

    #[test]
    fn the_scope_is_the_first_32_hex_of_the_origin_hash() {
        let server = ServerKind::rmfakecloud("http://127.0.0.1:3000/base").unwrap();
        let full = hex::encode(Sha256::digest(server.origin().as_bytes()));
        assert_eq!(server_scope(&server), full[..32]);
        let other = ServerKind::rmfakecloud("http://127.0.0.1:3001/base").unwrap();
        assert_ne!(server_scope(&server), server_scope(&other), "per origin");
        assert_eq!(
            server_scope(&server),
            server_scope(&ServerKind::rmfakecloud("http://127.0.0.1:3000/base/").unwrap()),
            "the trailing slash is not part of the origin"
        );
    }

    #[test]
    fn the_file_is_private_and_holds_the_key_only() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::for_tests(dir.path());
        let path = account_file(&paths, "0123456789abcdef0123456789abcdef");
        assert_eq!(
            path,
            paths
                .data
                .join("servers/0123456789abcdef0123456789abcdef.account")
        );
        let key = AccountKey::derive("http://127.0.0.1:3000", "reader");
        write(&path, &key).unwrap();
        assert_eq!(mode(&path), 0o600);
        assert_eq!(mode(path.parent().unwrap()), 0o700);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            format!("{}\n", key.0)
        );
        assert!(!std::fs::read_to_string(&path).unwrap().contains("reader"));
        assert_eq!(read(&path).unwrap(), Some(key.clone()));
        let leftovers: Vec<_> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(leftovers.len(), 1, "no temp file left: {leftovers:?}");
        let second = AccountKey::derive("http://127.0.0.1:3000", "writer");
        write(&path, &second).unwrap();
        assert_eq!(read(&path).unwrap(), Some(second), "replaced in place");
        remove(&path).unwrap();
        assert_eq!(read(&path).unwrap(), None);
        remove(&path).unwrap();
    }

    #[test]
    fn only_a_derived_key_shape_is_accepted() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.account");
        assert_eq!(read(&path).unwrap(), None, "missing");
        let derived = AccountKey::derive("http://127.0.0.1:3000", "reader");
        for (text, accepted) in [
            (format!("{}\n", derived.0), true),
            (format!("  {}  \n", derived.0), true),
            (derived.0.to_uppercase(), false),
            (derived.0[..31].to_owned(), false),
            (format!("{}0", derived.0), false),
            ("../../../../etc/passwd".to_owned(), false),
            ("/tmp/elsewhere".to_owned(), false),
            (String::new(), false),
            (format!("{}\n{}", derived.0, "a".repeat(100)), false),
        ] {
            std::fs::write(&path, text.as_bytes()).unwrap();
            assert_eq!(
                read(&path).unwrap().is_some(),
                accepted,
                "{text:?} accepted: {accepted}"
            );
        }
        std::fs::write(&path, [0xff, 0xfe, 0x00]).unwrap();
        assert_eq!(read(&path).unwrap(), None, "not UTF-8");
    }
}
