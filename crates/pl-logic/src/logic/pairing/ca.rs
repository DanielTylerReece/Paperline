// SPDX-License-Identifier: AGPL-3.0-or-later
//! The user CA file behind "Trust this CA" (spec §4.7 "custom CA certificate (with fingerprint)";
//! the threat table's "an optional user CA shown by fingerprint").
//!
//! **One certificate per file.** pl-sync's HTTP client adds every certificate of the CA file as a
//! root (`http/tls.rs`, `add_user_ca`), while the screens show one fingerprint. So a file that holds
//! anything besides one certificate is refused (`caMultiple`): the fingerprint shown is the whole set
//! that is trusted, and trusting a file that differs from the trusted one changes the fingerprint
//! shown (the copy is named by it).
//!
//! **Reads** are bounded, refuse anything but a regular file before and after opening, and open with
//! the caller's flags (the bridge passes `O_NONBLOCK | O_NOCTTY`), so a path swapped for a FIFO
//! between the checks never blocks a pool thread. **The copy** lives in a 0700 directory that is
//! never a link, is 0600, and is written to a unique temporary name, synced and renamed into place.
//!
//! Every error is a message id of `pairing::message_text` (the screens show it through `Gates`),
//! never a path.
use std::fs::{DirBuilder, File, OpenOptions, Permissions};
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use pl_sync::http::validate_ca_pem;

/// The largest CA file `trustCa` reads (a CA certificate is about 1-2 KiB).
pub const MAX_TRUSTED_CA_BYTES: u64 = 64 << 10;
/// The largest `server.ca_path` file read for a probe or a fingerprint: the bound the sync hub reads
/// it with, so the probe and the engine trust the same file.
pub const MAX_CA_FILE_BYTES: u64 = 1 << 20;

/// The start of every PEM block (`-----BEGIN <label>-----`): a file with one occurrence holds one
/// block at most, whatever its label, which is how pl-sync's PEM reader finds blocks.
const PEM_BEGIN: &[u8] = b"-----BEGIN";

/// Temporary copies made by this process, so two copies at once never share a name.
static TEMPORARIES: AtomicU64 = AtomicU64::new(0);

/// Why a CA file could not be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReadError {
    /// Missing, not permitted or failed while reading.
    Unreadable,
    /// A directory, FIFO, device or socket.
    NotAFile,
    /// Larger than the bound.
    TooLarge,
}

impl ReadError {
    fn id(self) -> &'static str {
        match self {
            ReadError::Unreadable => "caUnreadable",
            ReadError::NotAFile => "caNotAFile",
            ReadError::TooLarge => "caTooLarge",
        }
    }
}

/// The bytes of the regular file at `path`, at most `max`. A stat refuses anything but a regular
/// file before it is opened; the opened descriptor is checked again, since the path can change in
/// between.
fn read_bounded(path: &Path, max: u64, open_flags: i32) -> Result<Vec<u8>, ReadError> {
    match std::fs::metadata(path) {
        Ok(meta) if !meta.is_file() => return Err(ReadError::NotAFile),
        Ok(_) => {}
        Err(_) => return Err(ReadError::Unreadable),
    }
    read_opened(path, max, open_flags)
}

/// Opens `path` with `open_flags`, checks the descriptor is a regular file and reads at most `max`
/// bytes (`max + 1` are asked for, so a file that grew past the bound is refused, not cut).
fn read_opened(path: &Path, max: u64, open_flags: i32) -> Result<Vec<u8>, ReadError> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(open_flags)
        .open(path)
        .map_err(|_| ReadError::Unreadable)?;
    match file.metadata() {
        Ok(meta) if !meta.is_file() => return Err(ReadError::NotAFile),
        Ok(_) => {}
        Err(_) => return Err(ReadError::Unreadable),
    }
    let mut bytes = Vec::new();
    file.take(max.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|_| ReadError::Unreadable)?;
    if bytes.len() as u64 > max {
        return Err(ReadError::TooLarge);
    }
    Ok(bytes)
}

/// The fingerprint of `pem` when it is one certificate the HTTP client accepts: `caMultiple` for
/// more than one PEM block, `caInvalid` for anything else.
fn single_certificate(pem: &[u8]) -> Result<String, &'static str> {
    let blocks = pem
        .windows(PEM_BEGIN.len())
        .filter(|w| *w == PEM_BEGIN)
        .count();
    if blocks > 1 {
        return Err("caMultiple");
    }
    validate_ca_pem(pem).map_err(|_| "caInvalid")
}

/// The configured CA file's bytes (at most `MAX_CA_FILE_BYTES`) for a probe; `None` when it cannot
/// be read, as the engine then trusts the system roots only.
pub fn ca_bytes(path: &Path, open_flags: i32) -> Option<Vec<u8>> {
    read_bounded(path, MAX_CA_FILE_BYTES, open_flags).ok()
}

/// The SHA-256 fingerprint of the configured CA file, which must hold one certificate; a message id
/// otherwise (`caUnreadable`, `caNotAFile`, `caTooLarge`, `caMultiple`, `caInvalid`).
pub fn ca_fingerprint(path: &Path, open_flags: i32) -> Result<String, &'static str> {
    let pem = read_bounded(path, MAX_CA_FILE_BYTES, open_flags).map_err(ReadError::id)?;
    single_certificate(&pem)
}

/// A CA file `trust_ca_file` trusted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustedCa {
    /// The certificate's SHA-256, lower-case hex: what the screens show.
    pub fingerprint: String,
    /// The copy, `<ca_dir>/<fingerprint>.pem`.
    pub path: PathBuf,
    /// The copy's bytes were written by this call (a new copy, or one replaced in place under the
    /// same name): the engine has to load the file again even though `server.ca_path` is unchanged.
    pub written: bool,
}

/// Trusts the CA file at `source`: reads it (at most `MAX_TRUSTED_CA_BYTES`), requires one
/// certificate the HTTP client accepts and keeps a copy as `<ca_dir>/<fingerprint>.pem`. Returns
/// the copy, or a message id: `caUnreadable`, `caNotAFile`, `caTooLarge`, `caMultiple`,
/// `caInvalid`, `caNotStored`. A copy of that name with the same bytes and mode 0600 is kept; any
/// other is replaced atomically.
pub fn trust_ca_file(
    source: &Path,
    ca_dir: &Path,
    open_flags: i32,
) -> Result<TrustedCa, &'static str> {
    let pem = read_bounded(source, MAX_TRUSTED_CA_BYTES, open_flags).map_err(ReadError::id)?;
    let fingerprint = single_certificate(&pem)?;
    let (path, written) =
        store_ca(ca_dir, &fingerprint, &pem, open_flags).map_err(|_| "caNotStored")?;
    Ok(TrustedCa {
        fingerprint,
        path,
        written,
    })
}

/// The most directory entries [`remove_stale_temporaries`] looks at (the directory holds one copy
/// per trusted certificate).
const MAX_SCANNED: usize = 1024;

/// Removes temporary copies another process left behind (`.<fingerprint>.pem.<pid>.<n>.tmp` with a
/// pid not this process's: a run that stopped mid-copy). This process's own temporaries belong to
/// copies in progress, which remove their own on failure.
fn remove_stale_temporaries(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let ours = std::process::id().to_string();
    for entry in entries.flatten().take(MAX_SCANNED) {
        let name = entry.file_name();
        let Some(rest) = name.to_str().and_then(|n| n.strip_prefix('.')) else {
            continue;
        };
        let parts: Vec<&str> = rest.split('.').collect();
        let stale = matches!(parts.as_slice(), [fp, "pem", pid, n, "tmp"]
            if fp.len() == 64
                && fp.bytes().all(|b| b.is_ascii_hexdigit())
                && !pid.is_empty()
                && pid.bytes().all(|b| b.is_ascii_digit())
                && n.bytes().all(|b| b.is_ascii_digit())
                && *pid != ours);
        if stale {
            // `remove_file` removes a link itself, never what it points at.
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Writes `pem` as `<dir>/<fingerprint>.pem` (see [`trust_ca_file`]); the copy's path and whether
/// its bytes were written now.
fn store_ca(
    dir: &Path,
    fingerprint: &str,
    pem: &[u8],
    open_flags: i32,
) -> std::io::Result<(PathBuf, bool)> {
    use std::io::{Error, ErrorKind};
    let hex = fingerprint.len() == 64
        && fingerprint
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    if !hex {
        return Err(Error::from(ErrorKind::InvalidInput));
    }
    DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    // The directory itself, never a symbolic link to one elsewhere.
    if !std::fs::symlink_metadata(dir)?.is_dir() {
        return Err(Error::from(ErrorKind::InvalidInput));
    }
    std::fs::set_permissions(dir, Permissions::from_mode(0o700))?;
    let target = dir.join(format!("{fingerprint}.pem"));
    match std::fs::symlink_metadata(&target) {
        Ok(meta) if meta.is_file() => {
            let private = meta.permissions().mode() & 0o777 == 0o600;
            if private
                && read_bounded(&target, MAX_TRUSTED_CA_BYTES, open_flags)
                    .is_ok_and(|kept| kept == pem)
            {
                return Ok((target, false));
            }
        }
        // A link or a directory where the copy goes is not ours to replace.
        Ok(_) => return Err(Error::from(ErrorKind::InvalidInput)),
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    remove_stale_temporaries(dir);
    let n = TEMPORARIES.fetch_add(1, Ordering::Relaxed);
    let temporary = dir.join(format!(".{fingerprint}.pem.{}.{n}.tmp", std::process::id()));
    let written = write_then_rename(dir, &temporary, &target, pem);
    if written.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    written.map(|()| (target, true))
}

/// Writes `bytes` to the new file `temporary` (0600), syncs it, renames it to `target` and syncs
/// `dir`, so a crash leaves either the old copy or the new one.
fn write_then_rename(
    dir: &Path,
    temporary: &Path,
    target: &Path,
    bytes: &[u8],
) -> std::io::Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(temporary)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    std::fs::rename(temporary, target)?;
    File::open(dir)?.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A synthetic CA certificate (CN "Paperline test CA", generated for these tests; its private
    /// key was discarded), so the tests need neither the system's roots nor openssl.
    const TEST_CA_PEM: &str = "-----BEGIN CERTIFICATE-----
MIIBfjCCASSgAwIBAgIUbCnjVLHNUut6AVCVjExNT70O3B0wCgYIKoZIzj0EAwIw
HDEaMBgGA1UEAwwRUGFwZXJsaW5lIHRlc3QgQ0EwIBcNMjYxMjExMTMxNDU2WhgP
MjEyNjExMTcxMzE0NTZaMBwxGjAYBgNVBAMMEVBhcGVybGluZSB0ZXN0IENBMFkw
EwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEWkrr1PspBrtQ+b8lvw2Gjc/ZNFMER9SZ
hbI6tSyglOlaYjmmxsamGsoJt9IdoTXy8xF1VBHSE1be/9Z3CaCqY6NCMEAwHQYD
VR0OBBYEFDUCCzAUNiAo4s/o1Q6UiwmXGGLqMA8GA1UdEwEB/wQFMAMBAf8wDgYD
VR0PAQH/BAQDAgEGMAoGCCqGSM49BAMCA0gAMEUCICwNrj6AXFkD2/uu1f4MEIls
WE3KpX+Q3UWh+3lUpm4JAiEA59FkSeNgOe9VQuqGKbxqE5CbZx14IhkrmAje+GgD
bjQ=
-----END CERTIFICATE-----
";
    /// Its SHA-256 (`openssl x509 -fingerprint -sha256`, lower-cased, without colons).
    const TEST_CA_FINGERPRINT: &str =
        "19bced8d4f80202e9b0a5462958251272f06733bc76e89aef0789e2ad8f6e80e";
    /// A second synthetic CA (CN "Paperline other test CA"; private key discarded).
    const OTHER_CA_PEM: &str = "-----BEGIN CERTIFICATE-----
MIIBiTCCATCgAwIBAgIUW9dMuyHN6PkK1z1yIvJbzegNDUUwCgYIKoZIzj0EAwIw
IjEgMB4GA1UEAwwXUGFwZXJsaW5lIG90aGVyIHRlc3QgQ0EwIBcNMjYxMjExMTcx
MjM3WhgPMjEyNjExMTcxNzEyMzdaMCIxIDAeBgNVBAMMF1BhcGVybGluZSBvdGhl
ciB0ZXN0IENBMFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEmJIiY4tQ6m3ogtz8
VoZZzKHZZr2/D6UuYNsDWBrzT+8yCQsCdXjqSR2MFs4OUCJMqrjDTjC1MSBHJuAa
yaJFyqNCMEAwHQYDVR0OBBYEFEeTjBJVqoOmdGtchYT4DrMXDjtwMA8GA1UdEwEB
/wQFMAMBAf8wDgYDVR0PAQH/BAQDAgEGMAoGCCqGSM49BAMCA0cAMEQCIHOwDBlp
/XKNsVO/CL2hTwji14cmMYhfgcGoSHUvU8grAiB7H1qxp6YdC2+OYwFokRDzj4sj
uFuRP+6aC2uwXj8WJg==
-----END CERTIFICATE-----
";
    const OTHER_CA_FINGERPRINT: &str =
        "ae8dab1e5ebd5edaf3efe2629224d4ee0ea556b19f2bf24415a6ed05ad6543a4";

    /// `O_NONBLOCK | O_NOCTTY` as the bridge passes them (libc's values on Linux x86-64 and
    /// AArch64; pl-logic links no libc). Elsewhere the tests that need them are skipped.
    #[cfg(all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    const NONBLOCKING: Option<i32> = Some(0o4000 | 0o400);
    #[cfg(not(all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )))]
    const NONBLOCKING: Option<i32> = None;
    /// The flags the other tests open with.
    const FLAGS: i32 = 0;

    fn mode(path: &Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    fn mkfifo(path: &Path) -> bool {
        let made = std::process::Command::new("mkfifo").arg(path).status();
        if made.is_ok_and(|s| s.success()) {
            true
        } else {
            eprintln!("skipped: mkfifo is not available");
            false
        }
    }

    #[test]
    fn a_trusted_ca_is_kept_private_under_its_fingerprint() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("picked.crt");
        std::fs::write(&source, TEST_CA_PEM).unwrap();
        let ca_dir = dir.path().join("config").join("ca");
        let first = trust_ca_file(&source, &ca_dir, FLAGS).unwrap();
        assert_eq!(first.fingerprint, TEST_CA_FINGERPRINT);
        assert!(first.written, "a new copy");
        let stored = first.path.clone();
        assert_eq!(stored, ca_dir.join(format!("{TEST_CA_FINGERPRINT}.pem")));
        assert_eq!(std::fs::read(&stored).unwrap(), TEST_CA_PEM.as_bytes());
        assert_eq!(mode(&ca_dir), 0o700);
        assert_eq!(mode(&stored), 0o600);
        assert_eq!(
            trust_ca_file(&source, &ca_dir, FLAGS).unwrap(),
            TrustedCa {
                written: false,
                ..first
            },
            "the same certificate again: the copy is kept, nothing to reload"
        );
        assert_eq!(names(&ca_dir).len(), 1, "no temporary file left");
        assert_eq!(
            ca_fingerprint(&stored, FLAGS).as_deref(),
            Ok(TEST_CA_FINGERPRINT)
        );
        assert_eq!(
            ca_bytes(&stored, FLAGS).as_deref(),
            Some(TEST_CA_PEM.as_bytes())
        );
    }

    #[test]
    fn a_file_with_more_than_one_block_is_refused_so_the_fingerprint_is_all_that_is_trusted() {
        let dir = tempfile::tempdir().unwrap();
        let ca_dir = dir.path().join("ca");
        let source = dir.path().join("picked.pem");
        std::fs::write(&source, TEST_CA_PEM).unwrap();
        let stored = trust_ca_file(&source, &ca_dir, FLAGS).unwrap().path;
        // The trusted certificate first, then another anchor: same first fingerprint, more trust.
        std::fs::write(&source, format!("{TEST_CA_PEM}{OTHER_CA_PEM}")).unwrap();
        assert_eq!(trust_ca_file(&source, &ca_dir, FLAGS), Err("caMultiple"));
        assert_eq!(
            std::fs::read(&stored).unwrap(),
            TEST_CA_PEM.as_bytes(),
            "the trusted copy is unchanged"
        );
        assert_eq!(names(&ca_dir).len(), 1);
        // A key next to the certificate is a second block too.
        std::fs::write(
            &source,
            format!("{TEST_CA_PEM}-----BEGIN PRIVATE KEY-----\nAA==\n-----END PRIVATE KEY-----\n"),
        )
        .unwrap();
        assert_eq!(trust_ca_file(&source, &ca_dir, FLAGS), Err("caMultiple"));
        // The same certificate twice is two anchors in pl-sync's reading.
        std::fs::write(&source, format!("{TEST_CA_PEM}{TEST_CA_PEM}")).unwrap();
        assert_eq!(trust_ca_file(&source, &ca_dir, FLAGS), Err("caMultiple"));
        // A configured file (a hand-edited server.ca_path) is held to the same rule.
        let bundle = dir.path().join("bundle.pem");
        std::fs::write(&bundle, format!("{OTHER_CA_PEM}{TEST_CA_PEM}")).unwrap();
        assert_eq!(ca_fingerprint(&bundle, FLAGS), Err("caMultiple"));
    }

    #[test]
    fn trusting_another_certificate_changes_the_fingerprint_shown() {
        let dir = tempfile::tempdir().unwrap();
        let ca_dir = dir.path().join("ca");
        let source = dir.path().join("picked.pem");
        std::fs::write(&source, TEST_CA_PEM).unwrap();
        let first = trust_ca_file(&source, &ca_dir, FLAGS).unwrap();
        std::fs::write(&source, OTHER_CA_PEM).unwrap();
        let second = trust_ca_file(&source, &ca_dir, FLAGS).unwrap();
        assert_eq!(
            (first.fingerprint.as_str(), second.fingerprint.as_str()),
            (TEST_CA_FINGERPRINT, OTHER_CA_FINGERPRINT)
        );
        let (first_copy, second_copy) = (first.path, second.path);
        assert_ne!(first_copy, second_copy, "each certificate has its own copy");
        assert_eq!(std::fs::read(&first_copy).unwrap(), TEST_CA_PEM.as_bytes());
        assert_eq!(
            std::fs::read(&second_copy).unwrap(),
            OTHER_CA_PEM.as_bytes()
        );
    }

    #[test]
    fn a_kept_copy_that_is_not_private_or_differs_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let ca_dir = dir.path().join("ca");
        let source = dir.path().join("picked.pem");
        std::fs::write(&source, TEST_CA_PEM).unwrap();
        let stored = trust_ca_file(&source, &ca_dir, FLAGS).unwrap().path;
        std::fs::set_permissions(&stored, Permissions::from_mode(0o644)).unwrap();
        let again = trust_ca_file(&source, &ca_dir, FLAGS).unwrap();
        assert_eq!(again.path, stored);
        assert!(
            again.written,
            "rewritten under the same name: the engine must reload it"
        );
        assert_eq!(
            mode(&stored),
            0o600,
            "a copy readable by others is rewritten"
        );
        std::fs::write(&stored, b"tampered").unwrap();
        std::fs::set_permissions(&stored, Permissions::from_mode(0o600)).unwrap();
        let again = trust_ca_file(&source, &ca_dir, FLAGS).unwrap();
        assert_eq!(again.path, stored);
        assert!(
            again.written,
            "tampered bytes replaced: the engine must reload them"
        );
        assert_eq!(std::fs::read(&stored).unwrap(), TEST_CA_PEM.as_bytes());
        assert_eq!(names(&ca_dir).len(), 1);
    }

    #[test]
    fn copies_made_at_once_do_not_share_a_temporary_name() {
        let dir = tempfile::tempdir().unwrap();
        let ca_dir = dir.path().join("ca");
        let source = dir.path().join("picked.pem");
        std::fs::write(&source, TEST_CA_PEM).unwrap();
        let start = std::sync::Arc::new(std::sync::Barrier::new(4));
        let threads: Vec<_> = (0..4)
            .map(|_| {
                let (source, ca_dir, start) = (source.clone(), ca_dir.clone(), start.clone());
                std::thread::spawn(move || {
                    start.wait();
                    trust_ca_file(&source, &ca_dir, FLAGS)
                })
            })
            .collect();
        for t in threads {
            assert_eq!(t.join().unwrap().unwrap().fingerprint, TEST_CA_FINGERPRINT);
        }
        assert_eq!(
            names(&ca_dir),
            vec![format!("{TEST_CA_FINGERPRINT}.pem")],
            "one copy, no temporary left"
        );
        assert_eq!(
            std::fs::read(ca_dir.join(format!("{TEST_CA_FINGERPRINT}.pem"))).unwrap(),
            TEST_CA_PEM.as_bytes()
        );
    }

    #[test]
    fn temporaries_another_run_left_behind_are_removed() {
        let dir = tempfile::tempdir().unwrap();
        let ca_dir = dir.path().join("ca");
        std::fs::create_dir(&ca_dir).unwrap();
        // Runs with other pids (1 and 2 are never a user process) stopped mid-copy, of this
        // certificate and of another.
        let stale = [
            format!(".{TEST_CA_FINGERPRINT}.pem.1.0.tmp"),
            format!(".{OTHER_CA_FINGERPRINT}.pem.2.7.tmp"),
        ];
        for name in &stale {
            std::fs::write(ca_dir.join(name), b"partial").unwrap();
        }
        // Not temporaries of this module: left alone.
        let kept = [
            "notes.txt".to_owned(),
            format!(".{TEST_CA_FINGERPRINT}.pem.x.0.tmp"),
        ];
        for name in &kept {
            std::fs::write(ca_dir.join(name), b"x").unwrap();
        }
        let source = dir.path().join("picked.pem");
        std::fs::write(&source, TEST_CA_PEM).unwrap();
        trust_ca_file(&source, &ca_dir, FLAGS).unwrap();
        let mut expected = vec![format!("{TEST_CA_FINGERPRINT}.pem")];
        expected.extend(kept.iter().cloned());
        expected.sort();
        assert_eq!(names(&ca_dir), expected);
    }

    #[test]
    fn a_ca_that_cannot_be_trusted_says_why_without_a_path() {
        let dir = tempfile::tempdir().unwrap();
        let ca_dir = dir.path().join("ca");
        let missing = dir.path().join("missing.pem");
        assert_eq!(trust_ca_file(&missing, &ca_dir, FLAGS), Err("caUnreadable"));
        assert_eq!(
            trust_ca_file(dir.path(), &ca_dir, FLAGS),
            Err("caNotAFile"),
            "a directory"
        );
        let large = dir.path().join("large.pem");
        std::fs::write(&large, vec![b'A'; (MAX_TRUSTED_CA_BYTES + 1) as usize]).unwrap();
        assert_eq!(trust_ca_file(&large, &ca_dir, FLAGS), Err("caTooLarge"));
        let text = dir.path().join("text.pem");
        std::fs::write(&text, "not a certificate").unwrap();
        assert_eq!(trust_ca_file(&text, &ca_dir, FLAGS), Err("caInvalid"));
        assert!(!ca_dir.exists(), "nothing stored for a refused file");
        assert_eq!(ca_fingerprint(&missing, FLAGS), Err("caUnreadable"));
        assert_eq!(ca_fingerprint(&text, FLAGS), Err("caInvalid"));
        assert!(ca_bytes(&missing, FLAGS).is_none());
        let huge = dir.path().join("huge.pem");
        std::fs::write(&huge, vec![b'A'; (MAX_CA_FILE_BYTES + 1) as usize]).unwrap();
        assert!(ca_bytes(&huge, FLAGS).is_none(), "over the engine's bound");
        assert_eq!(ca_fingerprint(&huge, FLAGS), Err("caTooLarge"));
    }

    #[test]
    fn a_fifo_is_refused_before_it_is_opened() {
        let dir = tempfile::tempdir().unwrap();
        let fifo = dir.path().join("pipe.pem");
        if !mkfifo(&fifo) {
            return;
        }
        // Opening a FIFO for reading blocks until a writer appears: this returns only because the
        // FIFO is never opened.
        assert_eq!(
            trust_ca_file(&fifo, &dir.path().join("ca"), FLAGS),
            Err("caNotAFile")
        );
        assert!(ca_bytes(&fifo, FLAGS).is_none());
    }

    #[test]
    fn a_fifo_swapped_in_after_the_check_does_not_block_the_open() {
        let Some(flags) = NONBLOCKING else {
            eprintln!("skipped: no O_NONBLOCK value for this target");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let fifo = dir.path().join("pipe.pem");
        if !mkfifo(&fifo) {
            return;
        }
        // `read_opened` is what runs after the stat: as if the path became a FIFO in between. On a
        // thread, so a regression fails the test instead of hanging it.
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(read_opened(&fifo, MAX_TRUSTED_CA_BYTES, flags));
        });
        let answer = rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("the open did not block");
        assert_eq!(answer, Err(ReadError::NotAFile));
    }

    #[test]
    fn a_link_where_the_copy_goes_is_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("picked.pem");
        std::fs::write(&source, TEST_CA_PEM).unwrap();
        let elsewhere = dir.path().join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        let ca_dir = dir.path().join("ca");
        std::os::unix::fs::symlink(&elsewhere, &ca_dir).unwrap();
        assert_eq!(
            trust_ca_file(&source, &ca_dir, FLAGS),
            Err("caNotStored"),
            "a linked directory"
        );
        assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0);
        let real = dir.path().join("real");
        std::fs::create_dir(&real).unwrap();
        let target = real.join(format!("{TEST_CA_FINGERPRINT}.pem"));
        let victim = dir.path().join("victim");
        std::fs::write(&victim, b"keep").unwrap();
        std::os::unix::fs::symlink(&victim, &target).unwrap();
        assert_eq!(
            trust_ca_file(&source, &real, FLAGS),
            Err("caNotStored"),
            "a linked copy"
        );
        assert_eq!(std::fs::read(&victim).unwrap(), b"keep");
    }
}
