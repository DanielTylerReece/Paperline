// SPDX-License-Identifier: AGPL-3.0-or-later
//! The container engine CLI (podman or docker). Arguments are always passed as a list (no shell).
//! Every CLI's output is read through a cap (the rest is drained and dropped), and error text has
//! the run's secrets replaced before it is cut, so a password can never reach a message.

use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::process::Stdio;

use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;

use super::{IMAGE, TestkitError};

/// Bytes kept of each of a CLI's stdout and stderr (container ids, `setuser` output, `rm` errors).
const CLI_CAP: usize = 1 << 20;
/// Bytes kept of each of the server's stdout and stderr, and of their concatenation (index CA34).
const LOG_CAP: usize = 64 << 20;
/// Characters of stderr an [`TestkitError::Engine`] carries.
const ERROR_CHARS: usize = 300;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Engine {
    Podman,
    Docker,
}

/// What a CLI run printed, each stream cut to its cap.
struct Captured {
    success: bool,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

impl Engine {
    /// `PAPERLINE_CONTAINER_ENGINE` if set, else the first of podman and docker whose `info` succeeds.
    pub(crate) async fn detect() -> Result<Engine, TestkitError> {
        let candidates = match std::env::var("PAPERLINE_CONTAINER_ENGINE").as_deref() {
            Ok("podman") => vec![Engine::Podman],
            Ok("docker") => vec![Engine::Docker],
            Ok(_) => {
                return Err(TestkitError::Refused(
                    "PAPERLINE_CONTAINER_ENGINE must be podman or docker",
                ));
            }
            Err(_) => vec![Engine::Podman, Engine::Docker],
        };
        for engine in candidates {
            let ok = Command::new(engine.program())
                .arg("info")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .await
                .is_ok_and(|status| status.success());
            if ok {
                return Ok(engine);
            }
        }
        Err(TestkitError::NoEngine)
    }

    fn program(self) -> &'static str {
        match self {
            Engine::Podman => "podman",
            Engine::Docker => "docker",
        }
    }

    /// Run the server as the owner of the data dir, so the test can read `.root.history` (0600).
    fn identity(self, data: &Path) -> Result<Vec<String>, TestkitError> {
        let meta = std::fs::metadata(data)?;
        Ok(identity_args(self, meta.uid(), meta.gid()))
    }

    /// Container output so far (stdout then stderr), lossy UTF-8, at most 64 MiB (index CA34).
    pub(crate) async fn logs(self, name: &str) -> Result<String, TestkitError> {
        let out = self
            .run(&["logs".to_owned(), name.to_owned()], LOG_CAP)
            .await?;
        if !out.success {
            return Err(TestkitError::Engine("logs".to_owned()));
        }
        let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
        text.push('\n');
        text.push_str(&String::from_utf8_lossy(&out.stderr));
        cap_at_char_boundary(&mut text, LOG_CAP);
        Ok(text)
    }

    fn volume(data: &Path) -> String {
        format!("{}:/data", data.display())
    }

    /// One-shot run of the image's CLI over `data` (e.g. `setuser`), before any server starts.
    pub(crate) async fn run_cli(
        self,
        data: &Path,
        cli: &[&str],
        secrets: &[&str],
    ) -> Result<(), TestkitError> {
        let mut args = vec![
            "run".to_owned(),
            "--rm".to_owned(),
            "-e".to_owned(),
            "DATADIR=/data".to_owned(),
        ];
        args.extend(["-v".to_owned(), Engine::volume(data)]);
        args.extend(self.identity(data)?);
        args.push(IMAGE.to_owned());
        args.extend(cli.iter().map(|s| (*s).to_owned()));
        self.output(&args, secrets).await.map(|_| ())
    }

    /// Starts the server container detached, published on 127.0.0.1:<port>.
    pub(crate) async fn start_server(
        self,
        name: &str,
        env_file: &Path,
        port: u16,
        data: &Path,
        secrets: &[&str],
    ) -> Result<(), TestkitError> {
        let mut args: Vec<String> = [
            "run",
            "-d",
            "--name",
            name,
            "--read-only",
            "--tmpfs",
            "/tmp",
            "--cap-drop",
            "ALL",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        args.extend(["--security-opt".to_owned(), "no-new-privileges".to_owned()]);
        args.extend(["--env-file".to_owned(), env_file.display().to_string()]);
        args.extend(["-p".to_owned(), format!("127.0.0.1:{port}:3000")]);
        args.extend(["-v".to_owned(), Engine::volume(data)]);
        args.extend(self.identity(data)?);
        args.push(IMAGE.to_owned());
        self.output(&args, secrets).await.map(|_| ())
    }

    /// Runs the image's binary inside the running container (it has no shell).
    pub(crate) async fn exec(
        self,
        name: &str,
        binary: &str,
        cli: &[&str],
        secrets: &[&str],
    ) -> Result<(), TestkitError> {
        let mut args = vec!["exec".to_owned(), name.to_owned(), binary.to_owned()];
        args.extend(cli.iter().map(|s| (*s).to_owned()));
        self.output(&args, secrets).await.map(|_| ())
    }

    /// Removes the container if it exists.
    pub(crate) async fn remove(self, name: &str) -> Result<(), TestkitError> {
        let out = self
            .run(
                &["rm".to_owned(), "-f".to_owned(), name.to_owned()],
                CLI_CAP,
            )
            .await?;
        // docker writes "No such container", podman "no such container".
        if out.success
            || String::from_utf8_lossy(&out.stderr)
                .to_ascii_lowercase()
                .contains("no such container")
        {
            Ok(())
        } else {
            Err(TestkitError::Engine(failure_message(&out.stderr, &[])))
        }
    }

    /// `remove` for `Drop`, which cannot await.
    pub(crate) fn remove_blocking(self, name: &str) {
        let _ = std::process::Command::new(self.program())
            .args(["rm", "-f", name])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }

    async fn output(self, args: &[String], secrets: &[&str]) -> Result<String, TestkitError> {
        let out = self.run(args, CLI_CAP).await?;
        if out.success {
            Ok(String::from_utf8_lossy(&out.stdout).into_owned())
        } else {
            Err(TestkitError::Engine(failure_message(&out.stderr, secrets)))
        }
    }

    /// Runs the engine with `args`, keeping at most `cap` bytes of each output stream. Both pipes are read
    /// concurrently and to their end, so the child never blocks on a full pipe.
    async fn run(self, args: &[String], cap: usize) -> Result<Captured, TestkitError> {
        let mut child = Command::new(self.program())
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let stdout = child
            .stdout
            .take()
            .ok_or(TestkitError::Format("container CLI stdout pipe"))?;
        let stderr = child
            .stderr
            .take()
            .ok_or(TestkitError::Format("container CLI stderr pipe"))?;
        let (stdout, stderr) =
            tokio::try_join!(read_capped(stdout, cap), read_capped(stderr, cap))?;
        let status = child.wait().await?;
        Ok(Captured {
            success: status.success(),
            stdout,
            stderr,
        })
    }
}

/// Reads at most `cap` bytes from `reader` and drains (discards) the rest.
async fn read_capped<R: AsyncRead + Unpin>(mut reader: R, cap: usize) -> std::io::Result<Vec<u8>> {
    let mut kept = Vec::new();
    (&mut reader)
        .take(cap as u64)
        .read_to_end(&mut kept)
        .await?;
    tokio::io::copy(&mut reader, &mut tokio::io::sink()).await?;
    Ok(kept)
}

/// The text of an [`TestkitError::Engine`]: stderr with every secret replaced, then cut to 300 characters
/// (in this order, so a cut can never leave part of a secret behind).
fn failure_message(stderr: &[u8], secrets: &[&str]) -> String {
    let mut text = String::from_utf8_lossy(stderr).into_owned();
    for secret in secrets.iter().filter(|secret| !secret.is_empty()) {
        text = text.replace(secret, "<redacted>");
    }
    text.chars().take(ERROR_CHARS).collect()
}

/// Cuts `text` to at most `max` bytes, on a character boundary (`String::truncate` panics inside a multi-byte
/// character, and the server output is lossy UTF-8 with `U+FFFD`s in it).
fn cap_at_char_boundary(text: &mut String, max: usize) {
    if text.len() <= max {
        return;
    }
    let mut cut = max;
    while !text.is_char_boundary(cut) {
        cut = cut.saturating_sub(1);
    }
    text.truncate(cut);
}

/// Container user arguments. Rootless podman maps the caller into the container with keep-id; podman as root (the
/// data directory owned by uid 0, as in CI's privileged containers) refuses keep-id, so it gets `--user` like docker.
fn identity_args(engine: Engine, uid: u32, gid: u32) -> Vec<String> {
    match engine {
        Engine::Podman if uid != 0 => vec!["--userns=keep-id".to_owned()],
        Engine::Podman | Engine::Docker => vec!["--user".to_owned(), format!("{uid}:{gid}")],
    }
}

#[cfg(test)]
mod identity_tests {
    use super::*;

    #[test]
    fn rootless_podman_keeps_the_callers_id() {
        assert_eq!(
            identity_args(Engine::Podman, 1000, 1000),
            vec!["--userns=keep-id".to_owned()]
        );
    }

    #[test]
    fn rootful_podman_runs_as_root_like_docker() {
        assert_eq!(
            identity_args(Engine::Podman, 0, 0),
            vec!["--user".to_owned(), "0:0".to_owned()]
        );
    }

    #[test]
    fn docker_runs_as_the_data_directory_owner() {
        assert_eq!(
            identity_args(Engine::Docker, 1000, 100),
            vec!["--user".to_owned(), "1000:100".to_owned()]
        );
    }
}

#[cfg(test)]
mod log_tests {
    use super::cap_at_char_boundary;

    #[test]
    fn log_text_is_cut_on_a_character_boundary() {
        let mut text = "a\u{e9}".repeat(3);
        cap_at_char_boundary(&mut text, 2);
        assert_eq!(text, "a", "byte 2 is inside the two-byte \u{e9}");
        let mut short = "ok".to_owned();
        cap_at_char_boundary(&mut short, 64);
        assert_eq!(short, "ok");
    }
}

#[cfg(test)]
mod capture_tests {
    use super::{failure_message, read_capped};

    #[tokio::test]
    async fn output_is_kept_up_to_the_cap_and_the_rest_is_drained() {
        let mut src: &[u8] = b"0123456789";
        assert_eq!(read_capped(&mut src, 4).await.unwrap(), b"0123");
        assert!(
            src.is_empty(),
            "the rest is read and dropped, so the child never blocks"
        );
        let mut src: &[u8] = b"0123456789";
        assert_eq!(
            read_capped(&mut src, 10).await.unwrap(),
            b"0123456789",
            "positive control: exactly the cap"
        );
    }

    #[test]
    fn a_secret_is_redacted_before_the_cut_so_no_part_of_it_survives() {
        let secret = "s3cr3t".repeat(10);
        let stderr = format!("{}{secret} tail", "e".repeat(290));
        let text = failure_message(stderr.as_bytes(), &[&secret]);
        assert_eq!(text.chars().count(), 300);
        assert!(
            !text.contains("s3cr3t"),
            "no prefix of the secret reaches the message"
        );
        assert!(text.ends_with("e<redacted>"));
        let plain = failure_message("x".repeat(400).as_bytes(), &[&secret]);
        assert_eq!(
            plain,
            "x".repeat(300),
            "positive control: text without a secret is only cut"
        );
    }
}
