// SPDX-License-Identifier: AGPL-3.0-or-later
//! The SSH wire. This is the only product file that may name the SSH crates, and everything it
//! offers is a read: connect, run one compile-time command, stat, open for reading, read a link.
//! `cargo xtask readonly-gate` checks both statements.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use russh::client::{self, Handle};
use russh::keys::{HashAlg, PublicKeyOrCertificate};
use russh::{Channel, ChannelMsg, Disconnect};
use russh_sftp::client::SftpSession;
use russh_sftp::protocol::{OpenFlags, StatusCode};
use tokio::io::AsyncReadExt;
use tokio::time::{Instant, timeout_at};

use crate::error::DeviceError;

/// The tablet's only account.
const USER: &str = "root";
/// TCP connect, SSH handshake and password authentication together. Commands that run
/// afterwards have no time limit (a backup manifest can take long); callers cancel them by
/// dropping the future.
pub(super) const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// A dead connection is noticed after three missed keepalives.
const KEEPALIVE: Duration = Duration::from_secs(10);
const FILE_TYPE_MASK: u32 = 0o170_000;
const REGULAR_FILE: u32 = 0o100_000;

/// What the client does with the server's host key.
enum KeyCheck {
    /// Record it and refuse (used to show the fingerprint for confirmation).
    Peek,
    /// Accept only this fingerprint; `None` accepts nothing.
    Expect(Option<String>),
}

struct Client {
    check: KeyCheck,
    seen: Arc<Mutex<Option<String>>>,
}

/// The `SHA256:…` fingerprint of a presented host key, or `None` for a host certificate. A
/// certificate is never accepted and records nothing, so a pin can only ever match a plain host
/// key (the tablet's dropbear offers a plain ed25519 key, research note R6).
fn presented(key: &PublicKeyOrCertificate) -> Option<String> {
    match key {
        PublicKeyOrCertificate::PublicKey { key, .. } => {
            Some(key.fingerprint(HashAlg::Sha256).to_string())
        }
        PublicKeyOrCertificate::Certificate(_) => None,
    }
}

impl client::Handler for Client {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let Some(fingerprint) = presented(key) else {
            return Ok(false);
        };
        let accept = matches!(&self.check, KeyCheck::Expect(Some(known)) if *known == fingerprint);
        if let Ok(mut seen) = self.seen.lock() {
            *seen = Some(fingerprint);
        }
        Ok(accept)
    }
}

/// An authenticated connection.
pub(crate) struct Conn {
    handle: Handle<Client>,
}

/// Connects far enough to see the host key, giving up at `deadline`. Returns the handshake
/// result (`None` on timeout) and the fingerprint the server presented, if it got that far.
async fn dial(
    host: &str,
    port: u16,
    check: KeyCheck,
    deadline: Instant,
) -> (Option<Result<Handle<Client>, russh::Error>>, Option<String>) {
    let seen = Arc::new(Mutex::new(None));
    let client = Client {
        check,
        seen: Arc::clone(&seen),
    };
    let config = Arc::new(client::Config {
        inactivity_timeout: Some(KEEPALIVE * 3),
        keepalive_interval: Some(KEEPALIVE),
        keepalive_max: 3,
        ..Default::default()
    });
    let attempt = timeout_at(deadline, client::connect(config, (host, port), client))
        .await
        .ok();
    let fingerprint = seen.lock().ok().and_then(|seen| seen.clone());
    (attempt, fingerprint)
}

/// The host-key fingerprint of the server, without authenticating.
pub(crate) async fn peek(host: &str, port: u16) -> Result<String, DeviceError> {
    let (attempt, fingerprint) =
        dial(host, port, KeyCheck::Peek, Instant::now() + CONNECT_TIMEOUT).await;
    if let Some(Ok(handle)) = attempt {
        // Peek never accepts a key, so no session should exist; close it if one does.
        let _ = handle.disconnect(Disconnect::ByApplication, "", "en").await;
    }
    fingerprint.ok_or(DeviceError::Unreachable)
}

/// Connects, checks the host key against `known`, then authenticates with the password, all
/// within `CONNECT_TIMEOUT`. The password is sent only after the host key matched.
pub(crate) async fn connect(
    host: &str,
    port: u16,
    known: Option<&str>,
    password: &[u8],
) -> Result<Conn, DeviceError> {
    // One deadline for the whole sign-in, so a host that stalls at any step cannot hang it.
    let deadline = Instant::now() + CONNECT_TIMEOUT;
    let (attempt, fingerprint) = dial(
        host,
        port,
        KeyCheck::Expect(known.map(str::to_owned)),
        deadline,
    )
    .await;
    let mut handle = match (attempt, fingerprint, known) {
        (Some(Ok(handle)), Some(_), _) => handle,
        (_, Some(found), None) => return Err(DeviceError::HostKeyUnknown { fingerprint: found }),
        (_, Some(found), Some(expected)) if expected != found => {
            return Err(DeviceError::HostKeyChanged {
                expected: expected.to_owned(),
                found,
            });
        }
        _ => return Err(DeviceError::Unreachable),
    };
    // russh takes the password as a String; that copy is outside Paperline's zeroising.
    let password = String::from_utf8_lossy(password).into_owned();
    // Past the deadline the handle is dropped, which closes the connection.
    let auth = timeout_at(deadline, handle.authenticate_password(USER, password))
        .await
        .map_err(|_| DeviceError::Unreachable)?
        .map_err(|_| DeviceError::Unreachable)?;
    if !auth.success() {
        let _ = handle.disconnect(Disconnect::ByApplication, "", "en").await;
        return Err(DeviceError::AuthFailed);
    }
    Ok(Conn { handle })
}

/// A running command: stdout chunks, then the exit status.
pub(crate) struct Exec {
    channel: Channel<client::Msg>,
    exit: Option<u32>,
    /// The end of the command's output has arrived.
    eof: bool,
    /// The tablet answered the exec request with a failure: the command never ran.
    refused: bool,
    /// `chunk` has returned `None` and closed the channel.
    done: bool,
}

impl Exec {
    /// The next chunk of stdout; `None` once the command is over. stderr is discarded.
    ///
    /// The command is over when both its exit status and the end of its output have arrived
    /// (in either order: servers differ), when the tablet refused it, or when the channel
    /// closed. Then this side closes the channel, which a server may already have done.
    pub(crate) async fn chunk(&mut self) -> Option<Vec<u8>> {
        while !self.done && !self.refused && !(self.eof && self.exit.is_some()) {
            match self.channel.wait().await {
                Some(ChannelMsg::Data { data }) => return Some(data.to_vec()),
                Some(ChannelMsg::ExitStatus { exit_status }) => self.exit = Some(exit_status),
                Some(ChannelMsg::Eof) => self.eof = true,
                Some(ChannelMsg::Failure) => self.refused = true,
                Some(_) => {}
                None => break,
            }
        }
        self.close().await;
        None
    }

    /// Closes this side of the channel, once; used when the command is over and when the caller
    /// stops reading early (output over its limit), so the tablet stops sending.
    pub(crate) async fn close(&mut self) {
        if !self.done {
            self.done = true;
            let _ = self.channel.close().await;
        }
    }

    /// The exit status, once `chunk` has returned `None`. `None` means the connection was lost
    /// before the command reported one, or the tablet refused the command.
    pub(crate) fn exit(&self) -> Option<u32> {
        self.exit
    }

    /// Whether the tablet refused to run the command, once `chunk` has returned `None`.
    pub(crate) fn refused(&self) -> bool {
        self.refused
    }
}

impl Conn {
    /// Starts one command. `command` is a compile-time constant by type.
    pub(crate) async fn exec(&self, command: &'static str) -> Result<Exec, DeviceError> {
        let channel = self
            .handle
            .channel_open_session()
            .await
            .map_err(|_| DeviceError::Interrupted)?;
        channel
            .exec(true, command)
            .await
            .map_err(|_| DeviceError::Interrupted)?;
        Ok(Exec {
            channel,
            exit: None,
            eof: false,
            refused: false,
            done: false,
        })
    }

    /// Opens the SFTP subsystem for reading.
    #[cfg_attr(not(test), allow(dead_code))] // used by backup (Task D4)
    pub(crate) async fn sftp(&self) -> Result<SftpRead, DeviceError> {
        let channel = self
            .handle
            .channel_open_session()
            .await
            .map_err(|_| DeviceError::Interrupted)?;
        channel
            .request_subsystem(true, "sftp")
            .await
            .map_err(|_| DeviceError::Interrupted)?;
        let inner = SftpSession::new(channel.into_stream())
            .await
            .map_err(|_| DeviceError::Interrupted)?;
        Ok(SftpRead { inner })
    }

    /// Says goodbye and closes the connection.
    pub(crate) async fn close(self) {
        let _ = self
            .handle
            .disconnect(Disconnect::ByApplication, "", "en")
            .await;
    }
}

/// What `lstat` reports about a path.
#[cfg_attr(not(test), allow(dead_code))] // used by backup (Task D4)
pub(crate) struct Stat {
    /// Size in bytes.
    pub(crate) size: u64,
    /// Permission bits (`0o7777` mask).
    pub(crate) mode: u32,
    /// True for a regular file (not a directory, link or device).
    pub(crate) regular: bool,
}

/// SFTP, reading only: this type has no method that changes anything on the tablet.
pub(crate) struct SftpRead {
    inner: SftpSession,
}

/// A remote file opened for reading.
#[cfg_attr(not(test), allow(dead_code))] // used by backup (Task D4)
pub(crate) struct RemoteFile {
    inner: russh_sftp::client::fs::File,
}

/// `Ok(None)` for "not there" and "not readable". Any other answer from the tablet (a generic
/// failure, an unsupported request) is an error of its own, never `Interrupted`: the connection
/// is fine. Only a transport failure (closed channel, timeout) is `Interrupted`.
fn absent<T>(error: russh_sftp::client::error::Error) -> Result<Option<T>, DeviceError> {
    match error {
        russh_sftp::client::error::Error::Status(status)
            if matches!(
                status.status_code,
                StatusCode::NoSuchFile | StatusCode::PermissionDenied
            ) =>
        {
            Ok(None)
        }
        // The SFTP draft's pseudo-errors for a missing or lost connection.
        russh_sftp::client::error::Error::Status(status)
            if matches!(
                status.status_code,
                StatusCode::NoConnection | StatusCode::ConnectionLost
            ) =>
        {
            Err(DeviceError::Interrupted)
        }
        russh_sftp::client::error::Error::Status(_) => Err(DeviceError::invalid(
            "the tablet could not serve a file request",
        )),
        _ => Err(DeviceError::Interrupted),
    }
}

impl SftpRead {
    /// Attributes of `path` itself (links are not followed).
    #[cfg_attr(not(test), allow(dead_code))] // used by backup (Task D4)
    pub(crate) async fn lstat(&self, path: &str) -> Result<Option<Stat>, DeviceError> {
        match self.inner.symlink_metadata(path).await {
            Ok(attrs) => {
                let permissions = attrs.permissions.unwrap_or(0);
                Ok(Some(Stat {
                    size: attrs.size.unwrap_or(0),
                    mode: permissions & 0o7777,
                    regular: permissions & FILE_TYPE_MASK == REGULAR_FILE,
                }))
            }
            Err(error) => absent(error),
        }
    }

    /// Opens `path` with the read flag only.
    #[cfg_attr(not(test), allow(dead_code))] // used by backup (Task D4)
    pub(crate) async fn open(&self, path: &str) -> Result<Option<RemoteFile>, DeviceError> {
        match self.inner.open_with_flags(path, OpenFlags::READ).await {
            Ok(inner) => Ok(Some(RemoteFile { inner })),
            Err(error) => absent(error),
        }
    }

    /// The target of the symlink at `path`.
    #[cfg_attr(not(test), allow(dead_code))] // used by backup (Task D4)
    pub(crate) async fn read_link(&self, path: &str) -> Result<Option<String>, DeviceError> {
        match self.inner.read_link(path).await {
            Ok(target) => Ok(Some(target)),
            Err(error) => absent(error),
        }
    }
}

impl RemoteFile {
    /// Reads up to `buf.len()` bytes; 0 means end of file.
    #[cfg_attr(not(test), allow(dead_code))] // used by backup (Task D4)
    pub(crate) async fn read(&mut self, buf: &mut [u8]) -> Result<usize, DeviceError> {
        self.inner
            .read(buf)
            .await
            .map_err(|_| DeviceError::Interrupted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use russh::keys::PrivateKey;
    use russh::keys::ssh_key::certificate::{Builder, CertType};
    use russh::keys::ssh_key::private::Ed25519Keypair;

    fn key(seed: u8) -> PrivateKey {
        PrivateKey::from(Ed25519Keypair::from_seed(&[seed; 32]))
    }

    /// A pin only ever matches a plain host key: a host certificate (even one for the same key)
    /// yields no fingerprint, so `check_server_key` refuses it and records nothing.
    #[test]
    fn only_a_plain_host_key_yields_a_fingerprint() {
        let host = key(1);
        let expected = host.public_key().fingerprint(HashAlg::Sha256).to_string();
        assert!(expected.starts_with("SHA256:"));
        let plain = PublicKeyOrCertificate::PublicKey {
            key: host.public_key().clone(),
            hash_alg: None,
        };
        assert_eq!(presented(&plain), Some(expected));
        let mut builder =
            Builder::new([0u8; 16], host.public_key().key_data().clone(), 0, u64::MAX).unwrap();
        builder
            .cert_type(CertType::Host)
            .unwrap()
            .key_id("synthetic")
            .unwrap()
            .all_principals_valid()
            .unwrap();
        let certificate = builder.sign(&key(2)).unwrap();
        assert_eq!(
            presented(&PublicKeyOrCertificate::Certificate(certificate)),
            None
        );
    }

    /// SFTP answers: "not there" and "not readable" are `None`; any other answer from the tablet
    /// is an error of its own; only a transport failure is `Interrupted`.
    #[test]
    fn sftp_errors_map_to_absent_refused_or_interrupted() {
        use russh_sftp::client::error::Error;
        use russh_sftp::protocol::Status;

        let status = |status_code| {
            Error::Status(Status {
                id: 1,
                status_code,
                error_message: String::new(),
                language_tag: String::new(),
            })
        };
        for code in [StatusCode::NoSuchFile, StatusCode::PermissionDenied] {
            assert!(matches!(absent::<()>(status(code)), Ok(None)));
        }
        for code in [
            StatusCode::Failure,
            StatusCode::BadMessage,
            StatusCode::OpUnsupported,
            StatusCode::Eof,
        ] {
            match absent::<()>(status(code)) {
                Err(DeviceError::Io(error)) => {
                    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData)
                }
                Err(other) => panic!("expected InvalidData, got {other}"),
                Ok(_) => panic!("expected an error"),
            }
        }
        for error in [
            status(StatusCode::NoConnection),
            status(StatusCode::ConnectionLost),
            Error::Timeout,
            Error::IO("synthetic".to_owned()),
            Error::UnexpectedBehavior("synthetic".to_owned()),
        ] {
            assert!(matches!(absent::<()>(error), Err(DeviceError::Interrupted)));
        }
    }
}
