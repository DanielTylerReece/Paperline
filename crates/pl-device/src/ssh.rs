// SPDX-License-Identifier: AGPL-3.0-or-later
//! The SSH session to the tablet. Read-only: its public surface is connect, tablet information
//! and close; inside the crate it can run a fixed template and read files. There is no way to
//! pass it a command string.

use pl_secrets::secret::Secret;
use tokio::io::AsyncWriteExt;
use tokio::sync::OnceCell;

use crate::error::DeviceError;
pub mod info;
pub(crate) mod templates;
pub(crate) mod wire;

pub use info::{TabletInfo, TabletModel};
use templates::Template;

/// Where the tablet is and which host key it must present.
#[derive(Debug, Clone)]
pub struct SshConfig {
    /// IP address or host name.
    pub host: String,
    /// SSH port (22 on a tablet).
    pub port: u16,
    /// The stored `SHA256:…` fingerprint; `None` until the user has confirmed one.
    pub known_fingerprint: Option<String>,
}

/// An authenticated, read-only session.
pub struct SshSession {
    conn: wire::Conn,
    sftp: OnceCell<wire::SftpRead>,
    info: OnceCell<TabletInfo>,
}

impl SshSession {
    /// The `SHA256:…` fingerprint of the host key at `cfg`, without authenticating. The UI shows
    /// it for confirmation (trust on first use, spec §11.2).
    pub async fn peek_host_key(cfg: &SshConfig) -> Result<String, DeviceError> {
        wire::peek(&cfg.host, cfg.port).await
    }

    /// Connects as root with the password. Refuses with `HostKeyUnknown` when
    /// `cfg.known_fingerprint` is `None` and with `HostKeyChanged` when it differs; in both
    /// cases the password is never sent. A refused password is `AuthFailed`, tried once.
    pub async fn connect(cfg: &SshConfig, password: &Secret) -> Result<SshSession, DeviceError> {
        let conn = wire::connect(
            &cfg.host,
            cfg.port,
            cfg.known_fingerprint.as_deref(),
            password.expose(),
        )
        .await?;
        tracing::info!(step = "connect", "ssh session opened");
        Ok(SshSession {
            conn,
            sftp: OnceCell::new(),
            info: OnceCell::new(),
        })
    }

    /// Model and software version, read once per session and then served from memory.
    pub async fn info(&self) -> Result<TabletInfo, DeviceError> {
        self.info
            .get_or_try_init(|| info::read(self))
            .await
            .cloned()
    }

    /// Closes the connection.
    pub async fn close(self) {
        self.conn.close().await;
        tracing::info!(step = "close", "ssh session closed");
    }

    /// Starts one template. This is the crate's only call of `wire::Conn::exec` (gate rule R3:
    /// exactly one caller, and it passes `command_line()`).
    async fn start(&self, template: Template) -> Result<wire::Exec, DeviceError> {
        self.conn.exec(template.command_line()).await
    }

    /// Runs one template and returns its stdout, at most `cap` bytes.
    pub(crate) async fn run(&self, template: Template, cap: usize) -> Result<Vec<u8>, DeviceError> {
        let mut exec = self.start(template).await?;
        let mut out = Vec::new();
        while let Some(chunk) = exec.chunk().await {
            if out.len() + chunk.len() > cap {
                exec.close().await;
                return Err(DeviceError::invalid("command output larger than its limit"));
            }
            out.extend_from_slice(&chunk);
        }
        finish(template, &exec)?;
        Ok(out)
    }

    /// Runs one template and streams its stdout into `file`, at most `cap` bytes. Returns the
    /// number of bytes written, once they have all reached the file: a local write error is
    /// reported, and it closes the command's channel so the tablet stops sending.
    pub(crate) async fn run_to_file(
        &self,
        template: Template,
        file: &mut tokio::fs::File,
        cap: u64,
    ) -> Result<u64, DeviceError> {
        let mut exec = self.start(template).await?;
        let mut written = 0u64;
        while let Some(chunk) = exec.chunk().await {
            written += chunk.len() as u64;
            if written > cap {
                exec.close().await;
                return Err(DeviceError::invalid("command output larger than its limit"));
            }
            if let Err(error) = file.write_all(&chunk).await {
                exec.close().await;
                return Err(error.into());
            }
        }
        // tokio's File finishes a write in the background and reports a failure on the next
        // operation; flushing waits for it, so a failure after the last chunk is not lost.
        file.flush().await?;
        finish(template, &exec)?;
        Ok(written)
    }

    /// The read-only SFTP channel, opened on first use.
    pub(crate) async fn sftp(&self) -> Result<&wire::SftpRead, DeviceError> {
        self.sftp.get_or_try_init(|| self.conn.sftp()).await
    }
}

/// Logs the step (template name and exit code only, spec §13.3) and maps how the command
/// ended: refused by the tablet, an exit status, or no status (connection lost).
fn finish(template: Template, exec: &wire::Exec) -> Result<(), DeviceError> {
    if exec.refused() {
        tracing::warn!(template = template.name(), "ssh step refused");
        return Err(DeviceError::Refused {
            template: template.name(),
        });
    }
    match exec.exit() {
        Some(0) => {
            tracing::info!(template = template.name(), exit = 0u32, "ssh step");
            Ok(())
        }
        Some(code) => {
            tracing::warn!(template = template.name(), exit = code, "ssh step failed");
            Err(DeviceError::Remote {
                template: template.name(),
                exit: code,
            })
        }
        None => {
            tracing::warn!(template = template.name(), "ssh step interrupted");
            Err(DeviceError::Interrupted)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pl_testkit::ssh::{SshFixture, tablet_tree};

    const PASSWORD: &str = "fixture-password";

    async fn connected() -> (tempfile::TempDir, SshFixture, SshSession) {
        let tree = tempfile::tempdir().unwrap();
        tablet_tree(tree.path(), 1, 5).unwrap();
        let fixture = SshFixture::start(tree.path(), PASSWORD).await;
        let cfg = SshConfig {
            host: "127.0.0.1".to_owned(),
            port: fixture.addr().port(),
            known_fingerprint: Some(fixture.fingerprint()),
        };
        let session = SshSession::connect(&cfg, &Secret::new(PASSWORD.as_bytes().to_vec()))
            .await
            .unwrap();
        (tree, fixture, session)
    }

    #[test]
    fn model_slugs_are_fixed_path_safe_tokens() {
        let models = [
            TabletModel::Rm1,
            TabletModel::Rm2,
            TabletModel::PaperPro,
            TabletModel::PaperProMove,
            TabletModel::Unknown("../evil name".to_owned()),
        ];
        let slugs: Vec<&str> = models.iter().map(TabletModel::slug).collect();
        assert_eq!(
            slugs,
            ["rm1", "rm2", "paper-pro", "paper-pro-move", "unknown"]
        );
    }

    #[tokio::test]
    async fn the_fixture_knows_every_template_and_none_is_a_write() {
        let (_tree, fixture, session) = connected().await;
        for template in Template::ALL {
            let result = session.run(*template, 64 * 1024 * 1024).await;
            assert!(result.is_ok(), "template {} failed", template.name());
        }
        assert_eq!(fixture.exec_log().len(), Template::ALL.len());
        assert_eq!(fixture.write_attempts(), 0);
    }

    #[tokio::test]
    async fn a_non_zero_exit_names_the_template_and_the_code() {
        let (tree, fixture, session) = connected().await;
        std::fs::remove_file(tree.path().join("etc/os-release")).unwrap();
        let err = session
            .run(Template::ReadOsRelease, 1024)
            .await
            .err()
            .unwrap();
        assert!(
            matches!(
                err,
                DeviceError::Remote {
                    template: "os-release",
                    exit: 1
                }
            ),
            "got {err}"
        );
        assert_eq!(fixture.write_attempts(), 0);
    }

    #[tokio::test]
    async fn output_beyond_the_cap_is_refused() {
        let (_tree, fixture, session) = connected().await;
        let err = session.run(Template::ReadModel, 4).await.err().unwrap();
        match err {
            DeviceError::Io(e) => assert_eq!(e.kind(), std::io::ErrorKind::InvalidData),
            other => panic!("expected InvalidData, got {other}"),
        }
        // The over-long command's channel was closed; the session itself still works.
        let again = session.run(Template::ReadModel, 1024).await.unwrap();
        assert_eq!(again, b"reMarkable 2.0\n");
        assert_eq!(fixture.write_attempts(), 0);
    }

    #[tokio::test]
    async fn run_to_file_streams_stdout() {
        let (_tree, fixture, session) = connected().await;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("out");
        let mut file = tokio::fs::File::create(&path).await.unwrap();
        let written = session
            .run_to_file(Template::ReadModel, &mut file, 1024)
            .await
            .unwrap();
        file.sync_all().await.unwrap();
        assert_eq!(written, 15);
        assert_eq!(std::fs::read(&path).unwrap(), b"reMarkable 2.0\n");
        assert_eq!(fixture.write_attempts(), 0);
    }

    /// A file opened for reading only: every write to it fails. tokio's `File` finishes a write
    /// in the background and reports the failure on the next write or flush.
    async fn read_only_file(dir: &tempfile::TempDir) -> tokio::fs::File {
        let path = dir.path().join("out");
        std::fs::write(&path, b"").unwrap();
        tokio::fs::File::open(&path).await.unwrap()
    }

    /// A local write error is reported even when it surfaces only after the last chunk.
    #[tokio::test]
    async fn a_local_write_error_after_the_last_chunk_is_reported() {
        let (_tree, fixture, session) = connected().await;
        let dir = tempfile::tempdir().unwrap();
        let mut file = read_only_file(&dir).await;
        let result = session
            .run_to_file(Template::ReadModel, &mut file, 1024)
            .await;
        match result {
            Err(DeviceError::Io(_)) => {}
            Err(other) => panic!("expected an I/O error, got {other}"),
            Ok(written) => panic!("a failed write was reported as {written} bytes written"),
        }
        assert_eq!(fixture.write_attempts(), 0);
    }

    /// A local write error during the output ends `run_to_file` and closes the command's
    /// channel, so the tablet stops sending (re-review minor 14).
    #[tokio::test]
    async fn a_local_write_error_closes_the_channel() {
        let (tree, fixture, session) = connected().await;
        // Output of many SSH packets, so the error surfaces at a later write, mid-command.
        std::fs::write(
            tree.path().join("sys/devices/soc0/machine"),
            vec![b'x'; 256 * 1024],
        )
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut file = read_only_file(&dir).await;
        let err = session
            .run_to_file(Template::ReadModel, &mut file, 1024 * 1024)
            .await
            .err()
            .unwrap();
        assert!(matches!(err, DeviceError::Io(_)), "got {err}");
        // The tablet handles one connection's messages in order: once this next command has
        // been answered, a close sent before it has been handled.
        session.run(Template::ReadVersion, 1024).await.unwrap();
        assert!(
            fixture
                .closed_exec_log()
                .iter()
                .any(|command| command == "cat /sys/devices/soc0/machine"),
            "the failed command's channel was not closed: {:?}",
            fixture.closed_exec_log()
        );
        assert_eq!(fixture.write_attempts(), 0);
    }

    #[tokio::test]
    async fn a_lost_connection_is_interrupted() {
        let (_tree, fixture, session) = connected().await;
        fixture.drop_connections();
        let err = session.run(Template::ReadModel, 1024).await.err().unwrap();
        assert!(matches!(err, DeviceError::Interrupted), "got {err}");
        assert_eq!(fixture.write_attempts(), 0);
    }

    /// A tablet that answers the exec request with a failure leaves the channel open and sends
    /// nothing else; `run` must report that at once, as a refusal naming the template, instead
    /// of waiting for output. `run_to_file` reports it the same way.
    #[tokio::test]
    async fn a_refused_command_fails_at_once() {
        let (_tree, fixture, session) = connected().await;
        fixture.refuse_commands();
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            session.run(Template::ReadModel, 1024),
        )
        .await
        .expect("a refused command must not wait for output");
        match result {
            Err(DeviceError::Refused { template }) => assert_eq!(template, "model"),
            Err(other) => panic!("expected Refused, got {other}"),
            Ok(_) => panic!("a refused command produced output"),
        }
        let dir = tempfile::tempdir().unwrap();
        let mut file = tokio::fs::File::create(dir.path().join("out"))
            .await
            .unwrap();
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            session.run_to_file(Template::ReadVersion, &mut file, 1024),
        )
        .await
        .expect("a refused command must not wait for output");
        match result {
            Err(DeviceError::Refused { template }) => assert_eq!(template, "version"),
            Err(other) => panic!("expected Refused, got {other}"),
            Ok(written) => panic!("a refused command wrote {written} bytes"),
        }
        assert_eq!(
            fixture.exec_log(),
            ["cat /sys/devices/soc0/machine", "cat /etc/version"]
        );
        assert_eq!(fixture.write_attempts(), 0);
    }

    /// A refusal's text names the template and nothing else (spec §13.3).
    #[test]
    fn a_refusal_names_only_the_template() {
        let err = DeviceError::Refused {
            template: Template::ReadOsRelease.name(),
        };
        assert_eq!(err.to_string(), "the tablet refused the command os-release");
    }

    /// A host that takes the password and never answers must not hang the sign-in: the TCP
    /// connect, the handshake and the password together stay within the connect limit. (The
    /// outer guard is twice the limit, below the 30 s the keepalives would need to notice.)
    #[tokio::test]
    async fn a_stalled_authentication_fails_within_the_connect_limit() {
        let tree = tempfile::tempdir().unwrap();
        tablet_tree(tree.path(), 1, 5).unwrap();
        let fixture = SshFixture::start(tree.path(), PASSWORD).await;
        fixture.stall_authentication();
        let cfg = SshConfig {
            host: "127.0.0.1".to_owned(),
            port: fixture.addr().port(),
            known_fingerprint: Some(fixture.fingerprint()),
        };
        let password = Secret::new(PASSWORD.as_bytes().to_vec());
        let started = std::time::Instant::now();
        let result = tokio::time::timeout(
            wire::CONNECT_TIMEOUT * 2,
            SshSession::connect(&cfg, &password),
        )
        .await
        .expect("a stalled sign-in must give up within the connect limit");
        let elapsed = started.elapsed();
        match result {
            Err(DeviceError::Unreachable) => {}
            Err(other) => panic!("expected Unreachable, got {other}"),
            Ok(_) => panic!("a stalled sign-in connected"),
        }
        assert!(
            elapsed < wire::CONNECT_TIMEOUT + std::time::Duration::from_secs(2),
            "took {elapsed:?}"
        );
        assert_eq!(fixture.auth_attempts(), 1, "the password was sent once");
        assert_eq!(fixture.write_attempts(), 0);
    }

    #[tokio::test]
    async fn sftp_reads_stats_and_links_and_never_writes() {
        let (tree, fixture, session) = connected().await;
        let sftp = session.sftp().await.unwrap();
        let stat = sftp.lstat("/etc/hosts").await.unwrap().unwrap();
        assert!(stat.regular);
        assert_eq!(stat.mode, 0o644);
        assert_eq!(
            stat.size,
            std::fs::metadata(tree.path().join("etc/hosts"))
                .unwrap()
                .len()
        );
        let mut file = sftp.open("/etc/hosts").await.unwrap().unwrap();
        let mut buf = vec![0u8; 4096];
        let mut got = Vec::new();
        loop {
            let read = file.read(&mut buf).await.unwrap();
            if read == 0 {
                break;
            }
            got.extend_from_slice(&buf[..read]);
        }
        assert_eq!(got, std::fs::read(tree.path().join("etc/hosts")).unwrap());
        let link = "/etc/systemd/system/multi-user.target.wants/rmfakecloud-proxy.service";
        assert!(!sftp.lstat(link).await.unwrap().unwrap().regular);
        assert_eq!(
            sftp.read_link(link).await.unwrap().as_deref(),
            Some("../rmfakecloud-proxy.service")
        );
        assert!(sftp.lstat("/etc/nothing-here").await.unwrap().is_none());
        assert!(sftp.open("/etc/nothing-here").await.unwrap().is_none());
        assert_eq!(fixture.write_attempts(), 0);
    }

    /// Compiles only if the session's futures are `Send` and `SshSession` is `Send + Sync`: the
    /// bridge (E9) runs them on a multi-threaded runtime. If this stops compiling, report it to
    /// the controller; never delete it.
    #[allow(clippy::type_complexity)]
    fn session_futures<'a>(
        cfg: &'a SshConfig,
        password: &'a Secret,
        session: &'a SshSession,
    ) -> (
        impl std::future::Future<Output = Result<String, DeviceError>> + Send + 'a,
        impl std::future::Future<Output = Result<SshSession, DeviceError>> + Send + 'a,
        impl std::future::Future<Output = Result<TabletInfo, DeviceError>> + Send + 'a,
    ) {
        (
            SshSession::peek_host_key(cfg),
            SshSession::connect(cfg, password),
            session.info(),
        )
    }

    fn close_future(session: SshSession) -> impl std::future::Future<Output = ()> + Send {
        session.close()
    }

    fn send_sync<T: Send + Sync>() {}

    #[test]
    fn the_session_futures_are_send() {
        // The checks are the signatures above; naming them here keeps them compiled.
        let _futures = session_futures;
        let _close = close_future;
        send_sync::<SshSession>();
    }
}
