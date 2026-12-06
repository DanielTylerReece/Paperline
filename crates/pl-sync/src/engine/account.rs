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
//! ACC-05) that has not completed: a restart finishes it before it opens anything of that account. And
//! `<data>/servers/<scope>.unpair` records an unpair whose keyring delete has not answered (B6 re-review R4-I1): a
//! restart finishes it before it trusts its keyring read. It is named by the server scope, as the device token's
//! keyring item it removes is; its content says only whether the account's data goes too.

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

/// Removes the account file or a marker, durably; a missing one is fine.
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

/// `<data>/servers/<scope>.unpair`: an unpair the user asked for whose keyring delete has not answered yet.
pub(super) fn unpair_marker(paths: &Paths, scope: &str) -> PathBuf {
    paths.data.join("servers").join(format!("{scope}.unpair"))
}

/// Records an unpair durably, with whether the account's data is to be deleted too.
pub(super) fn write_unpair_marker(path: &Path, delete: bool) -> Result<(), SyncError> {
    write_durable(path, if delete { b"delete\n" } else { b"keep\n" })
}

/// `Some(delete)` while an unpair is recorded. Only the exact word `delete` asks for the data to go; `cancelled` (see
/// [`cancel_unpair_marker`]) reads as no record; anything else still unpairs and keeps the data. That includes a
/// record that exists but cannot be opened or read (B6 re-review R6-m1): it counts as pending, in the safe direction,
/// since a wipe it asked for has its own `.wipe` marker.
pub(super) fn read_unpair_marker(path: &Path) -> Result<Option<bool>, SyncError> {
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Ok(Some(false)),
    };
    let mut bytes = Vec::new();
    let read =
        std::io::Read::read_to_end(&mut std::io::Read::take(file, MAX_ACCOUNT_FILE), &mut bytes);
    match read {
        Ok(_) if bytes.trim_ascii() == b"cancelled" => Ok(None),
        Ok(_) => Ok(Some(bytes.trim_ascii() == b"delete")),
        Err(_) => Ok(Some(false)),
    }
}

/// Cancels a recorded unpair (B6 re-review R5-m1): removes its marker, or where the directory refuses the unlink,
/// rewrites the file in place as `cancelled` (which needs only the file's own write permission) and fsyncs it, which
/// reads as no record. An error only when both fail; a missing marker is fine.
pub(super) fn cancel_unpair_marker(path: &Path) -> Result<(), SyncError> {
    let removed = match remove(path) {
        Ok(()) => return Ok(()),
        Err(error) => error,
    };
    let rewritten = OpenOptions::new()
        .write(true)
        .truncate(true)
        .open(path)
        .and_then(|mut file| {
            file.write_all(b"cancelled\n")?;
            file.sync_all()
        });
    rewritten.map_err(|_| removed)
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
    fn an_unpair_marker_records_the_request_and_only_delete_asks_for_the_data() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::for_tests(dir.path());
        let marker = unpair_marker(&paths, "0123456789abcdef0123456789abcdef");
        assert_eq!(read_unpair_marker(&marker).unwrap(), None);
        write_unpair_marker(&marker, true).unwrap();
        assert_eq!(mode(&marker), 0o600);
        assert_eq!(read_unpair_marker(&marker).unwrap(), Some(true));
        write_unpair_marker(&marker, false).unwrap();
        assert_eq!(read_unpair_marker(&marker).unwrap(), Some(false));
        std::fs::write(&marker, b"delete please").unwrap();
        assert_eq!(read_unpair_marker(&marker).unwrap(), Some(false));
        remove(&marker).unwrap();
        assert_eq!(read_unpair_marker(&marker).unwrap(), None);
        assert!(
            pending_wipes(&paths).unwrap().is_empty(),
            "not a wipe marker"
        );
    }

    /// Whether the restrictive modes a test just set apply to this process: not for root (CI's `test` job runs in a
    /// container as root). `probe` tries the operation they are there to deny; if it succeeds anyway, `undo` puts the
    /// modes back, `SKIPPED <test>: running as root, file permissions do not apply` goes to the process's stderr
    /// directly (the pattern of `pl-store/src/catalogue/tests.rs`), and the caller returns.
    fn permissions_apply(
        test: &str,
        probe: impl FnOnce() -> std::io::Result<()>,
        undo: impl FnOnce(),
    ) -> bool {
        if probe().is_err() {
            return true;
        }
        undo();
        let _ = writeln!(
            std::io::stderr(),
            "SKIPPED {test}: running as root, file permissions do not apply"
        );
        false
    }

    #[test]
    fn an_unpair_record_that_cannot_be_read_counts_as_pending_and_keeps_the_data() {
        // B6 re-review R6-m1: it says `delete`, but cannot be opened, so it is a pending unpair that keeps the data.
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::for_tests(dir.path());
        let marker = unpair_marker(&paths, "0123456789abcdef0123456789abcdef");
        write_unpair_marker(&marker, true).unwrap();
        std::fs::set_permissions(&marker, std::fs::Permissions::from_mode(0o000)).unwrap();
        if !permissions_apply(
            "engine::account::tests::an_unpair_record_that_cannot_be_read_counts_as_pending_and_keeps_the_data",
            || std::fs::File::open(&marker).map(drop),
            || std::fs::set_permissions(&marker, std::fs::Permissions::from_mode(0o600)).unwrap(),
        ) {
            return;
        }
        assert_eq!(read_unpair_marker(&marker).unwrap(), Some(false));
        std::fs::set_permissions(&marker, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(
            read_unpair_marker(&marker).unwrap(),
            Some(true),
            "readable again"
        );
    }

    #[test]
    fn a_record_whose_directory_refuses_the_unlink_is_cancelled_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::for_tests(dir.path());
        let marker = unpair_marker(&paths, "0123456789abcdef0123456789abcdef");
        write_unpair_marker(&marker, true).unwrap();
        let servers = marker.parent().unwrap().to_owned();
        std::fs::set_permissions(&servers, std::fs::Permissions::from_mode(0o500)).unwrap();
        let unlink = || {
            let probe = servers.join(".permission-probe");
            std::fs::write(&probe, b"")?;
            std::fs::remove_file(probe)
        };
        if !permissions_apply(
            "engine::account::tests::a_record_whose_directory_refuses_the_unlink_is_cancelled_in_place",
            unlink,
            || std::fs::set_permissions(&servers, std::fs::Permissions::from_mode(0o700)).unwrap(),
        ) {
            return;
        }
        let cancelled = cancel_unpair_marker(&marker);
        std::fs::set_permissions(&servers, std::fs::Permissions::from_mode(0o700)).unwrap();
        cancelled.unwrap();
        assert_eq!(
            read_unpair_marker(&marker).unwrap(),
            None,
            "reads as no record"
        );
        cancel_unpair_marker(&marker).unwrap();
        assert!(!marker.exists(), "removed once the directory allows it");
        cancel_unpair_marker(&marker).unwrap();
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
