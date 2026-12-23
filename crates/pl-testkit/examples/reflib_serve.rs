// SPDX-License-Identifier: AGPL-3.0-or-later
//! Serves a generated library for a measurement run: starts the pinned container over <dir>/server-data with
//! <dir>/secret, resets the reference user's password, mints a one-time code and writes
//! `PAPERLINE_SCENARIO_SERVER=<url>` and `PAPERLINE_SCENARIO_CODE=<code>` to <env-file> (mode 0600 from its first
//! byte). Prints `reflib-serve: ready`, then serves until stdin closes or SIGINT/SIGTERM arrives (stdin may stay
//! open), removes the container, prints `reflib-serve: stopped` and exits 0. The signal handlers are in place before
//! the container starts, and an error after it started removes it too (exit 2).
//! Usage: reflib_serve <dir> <env-file>

use std::fs::{OpenOptions, Permissions};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use pl_testkit::cloud::FakeCloud;
use pl_testkit::cloud::reference::REFERENCE_USER;
use tokio::signal::unix::{Signal, SignalKind, signal};

fn fail(msg: &str) -> ! {
    eprintln!("reflib-serve: {msg}");
    std::process::exit(2);
}

/// Writes `bytes` to `path`, readable by the owner only from the first byte on.
fn write_private(path: &Path, bytes: &[u8]) -> Result<(), &'static str> {
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .map_err(|_| "cannot write the env file")?;
    file.set_permissions(Permissions::from_mode(0o600))
        .map_err(|_| "cannot set the env file mode")?;
    file.write_all(bytes)
        .map_err(|_| "cannot write the env file")
}

/// Serves until stdin closes or a signal arrives. Every error after the container started drops `cloud`, whose
/// `Drop` removes the container.
async fn serve(dir: &Path, env_file: &Path) -> Result<(), &'static str> {
    if !dir.join("manifest.json").is_file() {
        return Err("no library: run cargo xtask gen-library first");
    }
    let secret = std::fs::read_to_string(dir.join("secret"))
        .map_err(|_| "no secret: run cargo xtask gen-library first")?;
    if secret.trim().is_empty() {
        return Err("the secret is empty: run cargo xtask gen-library --force");
    }
    let stop = Stop::install()?;
    let cloud = FakeCloud::start_with_secret(secret.trim(), &dir.join("server-data"))
        .await
        .map_err(|_| "the container did not start")?;
    let user = cloud
        .add_user(REFERENCE_USER, true)
        .await
        .map_err(|_| "add_user failed")?;
    let code = cloud
        .mint_code(&user)
        .await
        .map_err(|_| "mint_code failed")?;
    write_private(
        env_file,
        format!(
            "PAPERLINE_SCENARIO_SERVER={}\nPAPERLINE_SCENARIO_CODE={code}\n",
            cloud.base
        )
        .as_bytes(),
    )?;
    println!("reflib-serve: ready");
    stop.wait().await?;
    cloud.stop().await;
    println!("reflib-serve: stopped");
    Ok(())
}

/// What ends serving: SIGTERM, SIGINT or the end of stdin. The handlers are installed before the container starts,
/// so an early signal is not lost.
struct Stop {
    term: Signal,
    int: Signal,
}

impl Stop {
    fn install() -> Result<Stop, &'static str> {
        Ok(Stop {
            term: signal(SignalKind::terminate()).map_err(|_| "signal")?,
            int: signal(SignalKind::interrupt()).map_err(|_| "signal")?,
        })
    }

    /// Waits for the first of SIGTERM, SIGINT and the end of stdin (or a read error).
    ///
    /// Stdin is read on a plain thread of its own, never on tokio's blocking pool (`tokio::io::stdin`): a blocking
    /// read cannot be cancelled and the runtime's shutdown waits for every blocking-pool task, so after a signal with
    /// stdin still open the process would never exit (tokio's documented `stdin` caveat; F2b review, Important 2).
    /// The runtime does not wait for this thread: after a signal it stays blocked in its read until the process ends.
    async fn wait(mut self) -> Result<(), &'static str> {
        let (closed_tx, closed) = tokio::sync::oneshot::channel::<()>();
        std::thread::Builder::new()
            .name("reflib-serve-stdin".to_owned())
            .spawn(move || {
                let mut stdin = std::io::stdin().lock();
                let mut buf = [0_u8; 64];
                loop {
                    match stdin.read(&mut buf) {
                        Ok(1..) => {}
                        Err(e) if e.kind() == ErrorKind::Interrupted => {}
                        Ok(0) | Err(_) => break,
                    }
                }
                let _ = closed_tx.send(());
            })
            .map_err(|_| "cannot start the stdin thread")?;
        tokio::select! {
            _ = self.term.recv() => {}
            _ = self.int.recv() => {}
            _ = closed => {}
        }
        Ok(())
    }
}

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [dir, env_file] = args.as_slice() else {
        fail("usage: reflib_serve <dir> <env-file>")
    };
    serve(&PathBuf::from(dir), &PathBuf::from(env_file))
        .await
        .unwrap_or_else(|e| fail(e));
}

#[cfg(test)]
mod tests {
    //! The stop path as a process: the test binary runs itself as a child that builds `main`'s runtime, installs
    //! [`Stop`](super::Stop), says so, waits and returns. The runtime's shutdown and the process's exit are what is
    //! measured, because that is where a stop with stdin still open used to hang.

    use std::io::{BufRead, BufReader};
    use std::process::{ChildStdin, Command, ExitStatus, Stdio};
    use std::sync::mpsc::{Receiver, channel};
    use std::time::{Duration, Instant};

    /// Set in the child's environment: only then does `waiting_child` wait.
    const CHILD_ENV: &str = "PL_REFLIB_SERVE_STOP_CHILD";
    /// The line the child prints once its handlers are installed.
    const WAITING: &str = "reflib-serve-test: waiting";
    /// How long the child may take to say it is waiting, and to exit once told to stop.
    const BOUND: Duration = Duration::from_secs(10);

    /// The child: `main`'s runtime, `Stop` installed and waited on, then the runtime dropped and the process ended.
    #[test]
    #[ignore = "a child process of the stop tests below"]
    fn waiting_child() {
        if std::env::var_os(CHILD_ENV).is_none() {
            return;
        }
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let stop = super::Stop::install().unwrap();
            println!("{WAITING}");
            stop.wait().await.unwrap();
        });
        drop(runtime);
    }

    /// A running child: its stdin (open until dropped), its stdout lines and, once it has ended, its exit status.
    struct Waiting {
        pid: libc::pid_t,
        stdin: Option<ChildStdin>,
        lines: Receiver<String>,
        exit: Receiver<std::io::Result<ExitStatus>>,
    }

    impl Waiting {
        /// Starts the child and returns once it waits.
        fn start() -> Waiting {
            let mut child = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "tests::waiting_child",
                    "--ignored",
                    "--nocapture",
                ])
                .env(CHILD_ENV, "1")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let pid = libc::pid_t::try_from(child.id()).unwrap();
            let stdin = child.stdin.take();
            let stdout = child.stdout.take().unwrap();
            let (line_tx, lines) = channel();
            let (exit_tx, exit) = channel();
            std::thread::spawn(move || {
                for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                    let _ = line_tx.send(line);
                }
                let _ = exit_tx.send(child.wait());
            });
            let waiting = Waiting {
                pid,
                stdin,
                lines,
                exit,
            };
            let deadline = Instant::now() + BOUND;
            loop {
                match waiting
                    .lines
                    .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                {
                    // With one test thread libtest starts the line with `test … ... `, so the marker may come after it.
                    Ok(line) if line.contains(WAITING) => return waiting,
                    Ok(_) => {}
                    Err(_) => {
                        waiting.signal(libc::SIGKILL);
                        panic!("the child did not start waiting within {BOUND:?}");
                    }
                }
            }
        }

        fn signal(&self, signal: libc::c_int) {
            // SAFETY: kill only sends a signal: it takes no pointers. The child is not reaped before its exit status
            // arrives, so `pid` is still the child's.
            unsafe { libc::kill(self.pid, signal) };
        }

        /// The child's exit status and the rest of its output; fails (and kills it) unless it ends within [`BOUND`].
        fn ended(&self) -> (ExitStatus, Vec<String>) {
            match self.exit.recv_timeout(BOUND) {
                Ok(status) => (status.unwrap(), self.lines.try_iter().collect()),
                Err(_) => {
                    self.signal(libc::SIGKILL);
                    panic!("the child still ran {BOUND:?} after it was told to stop");
                }
            }
        }
    }

    #[test]
    fn sigterm_with_stdin_held_open_ends_the_process() {
        let child = Waiting::start();
        child.signal(libc::SIGTERM);
        let (status, rest) = child.ended();
        assert!(child.stdin.is_some(), "stdin stayed open throughout");
        assert!(status.success(), "{status}: {rest:?}");
        assert!(rest.iter().any(|l| l.contains("1 passed")), "{rest:?}");
    }

    #[test]
    fn the_end_of_stdin_ends_the_process() {
        let mut child = Waiting::start();
        drop(child.stdin.take());
        let (status, rest) = child.ended();
        assert!(status.success(), "{status}: {rest:?}");
        assert!(rest.iter().any(|l| l.contains("1 passed")), "{rest:?}");
    }
}
