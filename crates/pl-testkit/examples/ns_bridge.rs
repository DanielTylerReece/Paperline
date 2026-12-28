// SPDX-License-Identifier: AGPL-3.0-or-later
//! The two ends of the network-policy test's server bridge (Task F3b). A network namespace has sockets of its own but
//! shares the filesystem, so the app inside reaches the configured server through a Unix socket:
//!
//! - `ns_bridge inside --listen <addr> --unix <path>` (in the namespace) accepts TCP on `<addr>` and pipes each
//!   connection to a new connection to the Unix socket `<path>`, until it is killed.
//! - `ns_bridge outside --unix <path> --to <addr>` (outside it) binds `<path>` (replacing a stale socket there, never
//!   another kind of file) and pipes each connection to a new TCP connection to `<addr>`. When stdin closes it prints
//!   `ns-bridge: <n> connections` (the connections it accepted) and exits 0.
//!
//! `<addr>` is an IP address and port (`127.0.0.1:47011`). tests/netpolicy.rs runs the outside end in-process; the
//! `outside` subcommand is for scripts/tests/netpolicy.test.sh. A setup or accept error ends the process with a message
//! and exit 2; a connection whose far end cannot be reached is dropped with a message, and the bridge goes on.

use std::io::{ErrorKind, Read};
use std::net::SocketAddr;
use std::os::unix::fs::FileTypeExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use tokio::net::{TcpListener, TcpStream, UnixListener, UnixStream};

const USAGE: &str = "usage: ns_bridge inside --listen <addr> --unix <path> | ns_bridge outside --unix <path> --to <addr>";

fn fail(msg: &str) -> ! {
    eprintln!("ns-bridge: {msg}");
    std::process::exit(2);
}

/// A parsed command line.
#[derive(Debug, PartialEq)]
enum Command {
    Inside { listen: SocketAddr, unix: PathBuf },
    Outside { unix: PathBuf, to: SocketAddr },
}

/// Parses the arguments after the program name.
fn parse(args: &[String]) -> Result<Command, String> {
    let addr = |s: &str| {
        s.parse::<SocketAddr>()
            .map_err(|_| format!("not an IP address and port: {s}"))
    };
    let path = |s: &str| {
        if s.is_empty() {
            Err("the socket path is empty".to_owned())
        } else {
            Ok(PathBuf::from(s))
        }
    };
    match args {
        [cmd, l, listen, u, unix] if cmd == "inside" && l == "--listen" && u == "--unix" => {
            Ok(Command::Inside {
                listen: addr(listen)?,
                unix: path(unix)?,
            })
        }
        [cmd, u, unix, t, to] if cmd == "outside" && u == "--unix" && t == "--to" => {
            Ok(Command::Outside {
                unix: path(unix)?,
                to: addr(to)?,
            })
        }
        _ => Err("wrong arguments".to_owned()),
    }
}

/// Binds a Unix listener at `path`. A socket already there is a stale one and is replaced; any other file there is an
/// error and is left as it is.
fn bind_unix(path: &Path) -> std::io::Result<UnixListener> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_socket() => std::fs::remove_file(path)?,
        Ok(_) => {
            return Err(std::io::Error::new(
                ErrorKind::AlreadyExists,
                "a file that is not a socket is in the way",
            ));
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    UnixListener::bind(path)
}

/// An accept error that concerns one connection only (it was gone before it was accepted): the listener goes on.
fn one_connection_only(e: &std::io::Error) -> bool {
    matches!(
        e.kind(),
        ErrorKind::ConnectionAborted | ErrorKind::ConnectionReset | ErrorKind::Interrupted
    )
}

/// The inside end: every TCP connection accepted on `listener` is piped to a new connection to the socket at `unix`.
/// Returns only on an accept error.
async fn run_inside(listener: TcpListener, unix: PathBuf) -> std::io::Error {
    loop {
        let mut near = match listener.accept().await {
            Ok((stream, _)) => stream,
            Err(e) if one_connection_only(&e) => continue,
            Err(e) => return e,
        };
        let unix = unix.clone();
        tokio::spawn(async move {
            match UnixStream::connect(&unix).await {
                Ok(mut far) => {
                    let _ = tokio::io::copy_bidirectional(&mut near, &mut far).await;
                }
                Err(e) => eprintln!("ns-bridge: cannot reach the outside end: {e}"),
            }
        });
    }
}

/// The outside end: every connection accepted on `listener` is counted in `accepted` and piped to a new TCP connection
/// to `to`. Returns only on an accept error.
async fn run_outside(
    listener: UnixListener,
    to: SocketAddr,
    accepted: Arc<AtomicU64>,
) -> std::io::Error {
    loop {
        let mut near = match listener.accept().await {
            Ok((stream, _)) => stream,
            Err(e) if one_connection_only(&e) => continue,
            Err(e) => return e,
        };
        accepted.fetch_add(1, Ordering::Relaxed);
        tokio::spawn(async move {
            match TcpStream::connect(to).await {
                Ok(mut far) => {
                    let _ = tokio::io::copy_bidirectional(&mut near, &mut far).await;
                }
                Err(e) => eprintln!("ns-bridge: cannot connect to {to}: {e}"),
            }
        });
    }
}

/// Resolves once stdin reaches its end (or fails). Stdin is read on a plain thread, never on tokio's blocking pool,
/// whose shutdown would wait for a read that cannot be cancelled (reflib_serve's `Stop` says more).
fn stdin_closed() -> tokio::sync::oneshot::Receiver<()> {
    let (closed_tx, closed) = tokio::sync::oneshot::channel();
    let spawned = std::thread::Builder::new()
        .name("ns-bridge-stdin".to_owned())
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
        });
    if spawned.is_err() {
        fail("cannot start the stdin thread");
    }
    closed
}

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match parse(&args).unwrap_or_else(|e| fail(&format!("{e}\n{USAGE}"))) {
        Command::Inside { listen, unix } => {
            let listener = TcpListener::bind(listen)
                .await
                .unwrap_or_else(|e| fail(&format!("cannot listen on {listen}: {e}")));
            let e = run_inside(listener, unix).await;
            fail(&format!("accept: {e}"));
        }
        Command::Outside { unix, to } => {
            let listener = bind_unix(&unix)
                .unwrap_or_else(|e| fail(&format!("cannot bind the Unix socket: {e}")));
            let accepted = Arc::new(AtomicU64::new(0));
            tokio::select! {
                e = run_outside(listener, to, accepted.clone()) => fail(&format!("accept: {e}")),
                _ = stdin_closed() => {}
            }
            println!(
                "ns-bridge: {} connections",
                accepted.load(Ordering::Relaxed)
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;

    /// How long any one step of these tests may take.
    const BOUND: Duration = Duration::from_secs(10);

    fn args(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| (*w).to_owned()).collect()
    }

    /// A TCP server on 127.0.0.1 that sends back what it reads, until the client stops writing.
    async fn echo_server() -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let (mut read, mut write) = stream.split();
                    let _ = tokio::io::copy(&mut read, &mut write).await;
                });
            }
        });
        addr
    }

    /// Both ends started: inside on 127.0.0.1:<returned port>, outside on `<dir>/bridge.sock` towards `to`.
    async fn bridge(dir: &Path, to: SocketAddr) -> (SocketAddr, Arc<AtomicU64>) {
        let sock = dir.join("bridge.sock");
        let accepted = Arc::new(AtomicU64::new(0));
        let outside = bind_unix(&sock).unwrap();
        tokio::spawn(run_outside(outside, to, accepted.clone()));
        let inside = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = inside.local_addr().unwrap();
        tokio::spawn(run_inside(inside, sock));
        (addr, accepted)
    }

    /// Sends `payload` through the bridge at `addr` and stops writing, while reading what comes back to the end (at
    /// once, so a large payload never waits on full buffers).
    async fn round_trip(addr: SocketAddr, payload: &[u8]) -> Vec<u8> {
        let stream = TcpStream::connect(addr).await.unwrap();
        let (mut read, mut write) = stream.into_split();
        let send = async {
            write.write_all(payload).await.unwrap();
            write.shutdown().await.unwrap();
        };
        let mut back = Vec::new();
        let ((), got) = tokio::time::timeout(BOUND, async {
            tokio::join!(send, read.read_to_end(&mut back))
        })
        .await
        .expect("the bridge closed the connection in time");
        got.unwrap();
        back
    }

    #[test]
    fn the_command_line_names_one_end_and_its_two_addresses() {
        assert_eq!(
            parse(&args(&[
                "inside",
                "--listen",
                "127.0.0.1:47011",
                "--unix",
                "/run/x.sock"
            ])),
            Ok(Command::Inside {
                listen: "127.0.0.1:47011".parse().unwrap(),
                unix: PathBuf::from("/run/x.sock"),
            })
        );
        assert_eq!(
            parse(&args(&[
                "outside",
                "--unix",
                "/run/x.sock",
                "--to",
                "127.0.0.1:1"
            ])),
            Ok(Command::Outside {
                unix: PathBuf::from("/run/x.sock"),
                to: "127.0.0.1:1".parse().unwrap(),
            })
        );
        for bad in [
            &["inside", "--unix", "/run/x.sock", "--listen", "127.0.0.1:1"][..],
            &["outside", "--unix", "/run/x.sock", "--to", "localhost:1"],
            &["inside", "--listen", "127.0.0.1", "--unix", "/run/x.sock"],
            &["outside", "--unix", "", "--to", "127.0.0.1:1"],
            &["inside"],
            &[],
        ] {
            assert!(parse(&args(bad)).is_err(), "{bad:?}");
        }
    }

    #[tokio::test]
    async fn connections_go_through_both_ends_and_are_counted() {
        let dir = tempfile::tempdir().unwrap();
        let (addr, accepted) = bridge(dir.path(), echo_server().await).await;
        assert_eq!(round_trip(addr, b"first").await, b"first");
        assert_eq!(
            round_trip(addr, &[7_u8; 300_000]).await,
            vec![7_u8; 300_000]
        );
        assert_eq!(accepted.load(Ordering::Relaxed), 2);
    }

    #[tokio::test]
    async fn a_far_end_that_refuses_ends_the_connection_and_the_bridge_goes_on() {
        let dir = tempfile::tempdir().unwrap();
        // A port nothing listens on: bound, then released.
        let closed = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        let (addr, accepted) = bridge(dir.path(), closed).await;
        // The client sees the end of the stream (the shell test's `allowed` case waits for it). It sends nothing, as
        // that case does: a socket closed with unread data resets its peer, and a reset is not the end it waits for.
        assert_eq!(round_trip(addr, b"").await, b"");
        assert_eq!(round_trip(addr, b"").await, b"");
        assert_eq!(accepted.load(Ordering::Relaxed), 2);
    }

    #[tokio::test]
    async fn an_inside_end_without_its_socket_drops_the_connection_and_goes_on() {
        let dir = tempfile::tempdir().unwrap();
        let inside = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = inside.local_addr().unwrap();
        tokio::spawn(run_inside(inside, dir.path().join("absent.sock")));
        assert_eq!(round_trip(addr, b"").await, b"");
        assert_eq!(round_trip(addr, b"").await, b"");
    }

    #[tokio::test]
    async fn a_stale_socket_is_replaced_and_any_other_file_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let stale = dir.path().join("stale.sock");
        drop(std::os::unix::net::UnixListener::bind(&stale).unwrap());
        assert!(stale.exists(), "a dropped listener leaves its socket file");
        let listener = bind_unix(&stale).unwrap();
        let client = UnixStream::connect(&stale);
        let (accepted, connected) = tokio::join!(listener.accept(), client);
        assert!(
            accepted.is_ok() && connected.is_ok(),
            "the new socket accepts"
        );

        let file = dir.path().join("notes.txt");
        std::fs::write(&file, b"keep me").unwrap();
        assert!(bind_unix(&file).is_err());
        assert_eq!(std::fs::read(&file).unwrap(), b"keep me");
    }
}
