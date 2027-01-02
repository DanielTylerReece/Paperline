// SPDX-License-Identifier: AGPL-3.0-or-later
//! An in-process SSH server over a temp directory tree, standing in for the tablet.
//! Read-only by construction; everything that would be a write is refused and counted.

use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::os::unix::fs::{FileExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use russh::keys::{HashAlg, PrivateKey};
use russh::server::{self, Auth, ChannelOpenHandle, Msg, Session};
use russh::{Channel, ChannelId};
use russh_sftp::protocol::{
    Attrs, Data, File, FileAttributes, Handle, Name, OpenFlags, SftpHandle, SftpString, Status,
    StatusCode, Version,
};
use sha2::{Digest, Sha256};

/// Shape of the three backup commands (pl-device generates the same text from its data file).
/// BusyBox-safe (research note R6): `find … -exec sha256sum {} +` instead of `xargs`, no GNU-only option,
/// nothing written on the tablet. `s` makes a failure in any root, not only the last, visible
/// as the exit status.
pub const LOOP_HEAD: &str = "cd / && s=0 && for r in ";
/// Tail of the manifest command: `<sha256>  <path>` per regular file.
pub const MANIFEST_TAIL: &str = "; do if [ -e \"$r\" ]; then find \"$r\" -type f -exec sha256sum {} + || s=1; fi; done; exit $s";
/// Tail of the symlink-list command: one path per line.
pub const LINKS_TAIL: &str =
    "; do if [ -e \"$r\" ]; then find \"$r\" -type l || s=1; fi; done; exit $s";
/// Tail of the size command: `<KiB><tab><root>` per existing root. Like BusyBox `du -sk`, the
/// fixture reports the blocks the files occupy, so a sparse file counts far less than its size.
pub const SIZE_TAIL: &str = "; do if [ -e \"$r\" ]; then du -sk \"$r\" || s=1; fi; done; exit $s";

struct State {
    root: PathBuf,
    password: String,
    writes: AtomicU32,
    auths: AtomicU32,
    execs: Mutex<Vec<String>>,
    pumps: Mutex<Vec<tokio::task::AbortHandle>>,
    /// Set by `refuse_commands`: every exec request is answered with a channel failure.
    refuse_exec: AtomicBool,
    /// Set by `stall_authentication`: a password attempt is counted and never answered.
    stall_auth: AtomicBool,
    /// Commands of the exec channels the client closed, in order.
    closed: Mutex<Vec<String>>,
    /// Bytes appended to the manifest command's output and its exit status (`tamper_manifest`).
    tamper: Mutex<(Vec<u8>, u32)>,
    /// The same for the symlink-list command (`tamper_links`).
    tamper_links: Mutex<(Vec<u8>, u32)>,
    /// The same for the size command (`tamper_size`).
    tamper_size: Mutex<(Vec<u8>, u32)>,
    /// Set by `escape_names_like_gnu`: the manifest escapes names as GNU coreutils does.
    gnu_escapes: AtomicBool,
    /// Set by `stall_manifest`: the manifest command sends this many bytes, then nothing.
    stall_manifest: Mutex<Option<usize>>,
    /// Set by `churn`: what happens to which tree file after each manifest command.
    churn: Mutex<Vec<Churning>>,
    /// Files open over SFTP now, on every connection, and the most that were open at once
    /// (`peak_open_files`).
    open_now: AtomicU32,
    open_peak: AtomicU32,
    /// The sizes of the files open over SFTP now, summed, and the largest that sum was
    /// (`peak_open_bytes`).
    bytes_now: std::sync::atomic::AtomicU64,
    bytes_peak: std::sync::atomic::AtomicU64,
}

/// What the fixture does to a tree file after a backup manifest command (`SshFixture::churn`), as
/// a tablet in use does to its files while a backup runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Churn {
    /// Leaves the file as it is.
    Keep,
    /// Gives the file new content (different each time; the old content with a line added).
    Rewrite,
    /// Deletes the file.
    Remove,
}

/// One `churn` call: the file, the steps still to come, and whether the last one repeats.
struct Churning {
    rel: String,
    steps: std::collections::VecDeque<Churn>,
    repeat: Option<Churn>,
    rewrites: u32,
}

impl State {
    fn new(root: &Path, password: &str) -> State {
        State {
            root: root.to_path_buf(),
            password: password.to_owned(),
            writes: AtomicU32::new(0),
            auths: AtomicU32::new(0),
            execs: Mutex::new(Vec::new()),
            pumps: Mutex::new(Vec::new()),
            refuse_exec: AtomicBool::new(false),
            stall_auth: AtomicBool::new(false),
            closed: Mutex::new(Vec::new()),
            tamper: Mutex::new((Vec::new(), 0)),
            tamper_links: Mutex::new((Vec::new(), 0)),
            tamper_size: Mutex::new((Vec::new(), 0)),
            gnu_escapes: AtomicBool::new(false),
            stall_manifest: Mutex::new(None),
            churn: Mutex::new(Vec::new()),
            open_now: AtomicU32::new(0),
            open_peak: AtomicU32::new(0),
            bytes_now: std::sync::atomic::AtomicU64::new(0),
            bytes_peak: std::sync::atomic::AtomicU64::new(0),
        }
    }

    /// Applies the next step of every `churn` call, once a manifest command's output is complete.
    fn churn_after_hashing(&self) {
        for churning in self.churn.lock().unwrap().iter_mut() {
            let Some(step) = churning.steps.pop_front().or(churning.repeat) else {
                continue;
            };
            let path = self.root.join(&churning.rel);
            match step {
                Churn::Keep => {}
                Churn::Rewrite => {
                    churning.rewrites += 1;
                    let mut bytes = std::fs::read(&path).unwrap_or_default();
                    bytes
                        .extend_from_slice(format!("rewritten {}\n", churning.rewrites).as_bytes());
                    std::fs::write(&path, bytes).unwrap();
                }
                Churn::Remove => {
                    let _ = std::fs::remove_file(&path);
                }
            }
        }
    }
}

/// The fake tablet. Dropping it stops the server.
pub struct SshFixture {
    addr: SocketAddr,
    fingerprint: String,
    state: Arc<State>,
    accept: tokio::task::JoinHandle<()>,
}

impl SshFixture {
    /// Serves `tree` (a directory that mirrors the tablet's `/`) to user `root` with `password`.
    /// Must be called inside a tokio runtime; the server lives on that runtime.
    pub async fn start(tree: &Path, password: &str) -> SshFixture {
        SshFixture::start_with_latency(tree, password, Duration::ZERO).await
    }

    /// Like `start`, with every byte delayed by `one_way` in each direction, so a request waits a
    /// round trip of twice `one_way` for its answer, as over Wi-Fi. Bytes keep their order and
    /// many requests can be on the way at once: the delay models distance, not a slow server.
    /// For measuring how a client copes with latency; `start` adds none.
    pub async fn start_with_latency(tree: &Path, password: &str, one_way: Duration) -> SshFixture {
        // A fresh ed25519 host key per fixture, so a restarted fixture presents a new key, as a
        // tablet does after a software update. rand_core 0.10 has no `OsRng` and ssh-key's
        // `getrandom` feature is off at the pin, so the seed comes from std's per-instance random
        // hash keys: a test fixture needs distinct keys, not strong ones.
        let mut seed = [0u8; 32];
        for chunk in seed.chunks_mut(8) {
            use std::hash::{BuildHasher, Hasher};
            let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
            hasher.write_u8(0);
            chunk.copy_from_slice(&hasher.finish().to_le_bytes());
        }
        let key = PrivateKey::from(russh::keys::ssh_key::private::Ed25519Keypair::from_seed(
            &seed,
        ));
        let fingerprint = key.public_key().fingerprint(HashAlg::Sha256).to_string();
        let config = Arc::new(server::Config {
            keys: vec![key],
            auth_rejection_time: Duration::ZERO,
            ..Default::default()
        });
        let state = Arc::new(State::new(tree, password));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let shared = Arc::clone(&state);
        let accept = tokio::spawn(async move {
            loop {
                let Ok((mut tcp, _)) = listener.accept().await else {
                    break;
                };
                // The SSH server talks to one end of an in-memory pipe; a pump task copies
                // between the pipe and the socket. Aborting the pump closes the socket, which is
                // how `drop_connections` simulates a lost connection whatever russh does inside.
                let (mut near, far) = tokio::io::duplex(256 * 1024);
                if one_way.is_zero() {
                    let pump = tokio::spawn(async move {
                        let _ = tokio::io::copy_bidirectional(&mut tcp, &mut near).await;
                    });
                    shared.pumps.lock().unwrap().push(pump.abort_handle());
                } else {
                    let (tcp_read, tcp_write) = tcp.into_split();
                    let (near_read, near_write) = tokio::io::split(near);
                    let mut pumps = shared.pumps.lock().unwrap();
                    pumps.extend(delayed_pump(tcp_read, near_write, one_way));
                    pumps.extend(delayed_pump(near_read, tcp_write, one_way));
                }
                let handler = Conn {
                    state: Arc::clone(&shared),
                    channels: HashMap::new(),
                    sftp: HashSet::new(),
                    execs: HashMap::new(),
                };
                let config = Arc::clone(&config);
                tokio::spawn(async move {
                    if let Ok(session) = server::run_stream(config, far, handler).await {
                        let _ = session.await;
                    }
                });
            }
        });
        SshFixture {
            addr,
            fingerprint,
            state,
            accept,
        }
    }

    /// Address the server listens on (127.0.0.1, random port).
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// `SHA256:…` fingerprint of the server's host key.
    pub fn fingerprint(&self) -> String {
        self.fingerprint.clone()
    }

    /// How many times a client tried anything that is not one of the known reads.
    pub fn write_attempts(&self) -> u32 {
        self.state.writes.load(SeqCst)
    }

    /// How many password attempts the server saw.
    pub fn auth_attempts(&self) -> u32 {
        self.state.auths.load(SeqCst)
    }

    /// Every command a client asked to run, in order.
    pub fn exec_log(&self) -> Vec<String> {
        self.state.execs.lock().unwrap().clone()
    }

    /// The commands whose exec channels the client has closed, in the order it closed them.
    pub fn closed_exec_log(&self) -> Vec<String> {
        self.state.closed.lock().unwrap().clone()
    }

    /// From now on, answers every exec request with a channel failure and runs nothing, as an
    /// SSH server that does not allow commands would. Not counted as a write attempt: it tests
    /// the client's handling of a refused command.
    pub fn refuse_commands(&self) {
        self.state.refuse_exec.store(true, SeqCst);
    }

    /// From now on, counts each password attempt and never answers it, as a misbehaving host
    /// would; tests that the client gives up instead of hanging at sign-in.
    pub fn stall_authentication(&self) {
        self.state.stall_auth.store(true, SeqCst);
    }

    /// Cuts every open connection, as if the tablet had left the network.
    pub fn drop_connections(&self) {
        for pump in self.state.pumps.lock().unwrap().drain(..) {
            pump.abort();
        }
    }

    /// Makes the tablet misbehave: `extra` is appended to the output of the backup manifest
    /// command, which then exits with `exit`. For tests of hostile or failing tablets.
    pub fn tamper_manifest(&self, extra: &[u8], exit: u32) {
        *self.state.tamper.lock().unwrap() = (extra.to_vec(), exit);
    }

    /// Like `tamper_manifest`, for the backup symlink-list command.
    pub fn tamper_links(&self, extra: &[u8], exit: u32) {
        *self.state.tamper_links.lock().unwrap() = (extra.to_vec(), exit);
    }

    /// Like `tamper_manifest`, for the backup size command.
    pub fn tamper_size(&self, extra: &[u8], exit: u32) {
        *self.state.tamper_size.lock().unwrap() = (extra.to_vec(), exit);
    }

    /// From now on, the manifest command prints names as GNU coreutils `sha256sum` does: a name
    /// holding a backslash, newline or carriage return is escaped (`\\`, `\n`, `\r`) and its line
    /// starts with a backslash. By default the fixture prints names raw, as BusyBox does.
    pub fn escape_names_like_gnu(&self) {
        self.state.gnu_escapes.store(true, SeqCst);
    }

    /// From now on, the backup manifest command sends only the first `after` bytes of its
    /// output and then nothing: no exit status and no end of output, as a tablet that stopped
    /// mid-stream would. For tests that cut a running command (cancel, lost connection).
    pub fn stall_manifest(&self, after: usize) {
        *self.state.stall_manifest.lock().unwrap() = Some(after);
    }

    /// Changes the tree file `rel` (relative to the tree) while a backup runs: once each backup
    /// manifest command has produced its output (a backup's first hashing, then each retry pass),
    /// the next of `steps` is applied to it; with `repeat` the last step is applied again after
    /// every later one. So the file the client copies is newer than the hash the tablet gave.
    pub fn churn(&self, rel: &str, steps: &[Churn], repeat: bool) {
        self.state.churn.lock().unwrap().push(Churning {
            rel: rel.to_owned(),
            steps: steps.iter().copied().collect(),
            repeat: if repeat { steps.last().copied() } else { None },
            rewrites: 0,
        });
    }

    /// The most files that were open over SFTP at once, on all connections together (a file
    /// counts from its open request until its close request is handled).
    pub fn peak_open_files(&self) -> u32 {
        self.state.open_peak.load(SeqCst)
    }

    /// The largest sum of the sizes of the files open over SFTP at once, on all connections
    /// together (each file's size when it was opened).
    pub fn peak_open_bytes(&self) -> u64 {
        self.state.bytes_peak.load(SeqCst)
    }
}

impl Drop for SshFixture {
    fn drop(&mut self) {
        self.accept.abort();
        self.drop_connections();
    }
}

/// `stream` (an SFTP channel) as a pipe whose incoming side is read as fast as the client sends,
/// into a queue without a bound. russh's server hands each request to the channel and waits until
/// the channel takes it, so a busy SFTP task would stop the whole connection, window adjustments
/// included, while that task waits for window to send its replies: with many requests on the way
/// (a backup copies several files at once), neither moves until the client gives up. A tablet's
/// SSH server never waits like that (dropbear runs one event loop over buffered channels); the
/// queue keeps the fixture from doing so.
fn unblocked<S>(stream: S) -> tokio::io::DuplexStream
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Send + 'static,
{
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let (server_end, pump_end) = tokio::io::duplex(1 << 20);
    let (mut from_client, mut to_client) = tokio::io::split(stream);
    let (mut from_server, mut to_server) = tokio::io::split(pump_end);
    let (queue, mut queued) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();
    tokio::spawn(async move {
        let mut buf = vec![0u8; 64 * 1024];
        while let Ok(read) = from_client.read(&mut buf).await {
            match buf.get(..read).filter(|chunk| !chunk.is_empty()) {
                Some(chunk) if queue.send(chunk.to_vec()).is_ok() => {}
                _ => break,
            }
        }
    });
    tokio::spawn(async move {
        while let Some(chunk) = queued.recv().await {
            if to_server.write_all(&chunk).await.is_err() {
                return;
            }
        }
        let _ = to_server.shutdown().await;
    });
    tokio::spawn(async move {
        let _ = tokio::io::copy(&mut from_server, &mut to_client).await;
        let _ = to_client.shutdown().await;
    });
    server_end
}

/// Copies `from` to `to`, each chunk held back until `delay` after it was read: a reader task
/// stamps every chunk and a writer task sends it when it is due, so chunks are on the way at the
/// same time and keep their order. Returns both tasks' handles, for `drop_connections`.
fn delayed_pump<R, W>(mut from: R, mut to: W, delay: Duration) -> [tokio::task::AbortHandle; 2]
where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
    W: tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let (chunks, mut due) =
        tokio::sync::mpsc::unbounded_channel::<(tokio::time::Instant, Vec<u8>)>();
    let reader = tokio::spawn(async move {
        let mut buf = vec![0u8; 64 * 1024];
        while let Ok(read) = from.read(&mut buf).await {
            let Some(chunk) = buf.get(..read).filter(|chunk| !chunk.is_empty()) else {
                break;
            };
            if chunks
                .send((tokio::time::Instant::now() + delay, chunk.to_vec()))
                .is_err()
            {
                break;
            }
        }
    });
    let writer = tokio::spawn(async move {
        while let Some((when, chunk)) = due.recv().await {
            tokio::time::sleep_until(when).await;
            if to.write_all(&chunk).await.is_err() {
                return;
            }
        }
        let _ = to.shutdown().await;
    });
    [reader.abort_handle(), writer.abort_handle()]
}

struct Conn {
    state: Arc<State>,
    channels: HashMap<ChannelId, Channel<Msg>>,
    /// Channels running the SFTP subsystem. russh hands every channel data packet to `data`, the
    /// SFTP requests included; those are checked request by request by `Sftp` instead.
    sftp: HashSet<ChannelId>,
    /// Channels that have run their one exec, with that command. Everything the client sends on
    /// them afterwards is counted (`data`, `extended_data`, `signal`, `agent_request`,
    /// `window_change_request`, and the refused requests); closing one is recorded.
    execs: HashMap<ChannelId, String>,
}

impl Conn {
    fn refuse(&self, id: ChannelId, session: &mut Session) -> Result<(), russh::Error> {
        self.state.writes.fetch_add(1, SeqCst);
        session.channel_failure(id)?;
        Ok(())
    }
}

impl server::Handler for Conn {
    type Error = russh::Error;

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        self.state.auths.fetch_add(1, SeqCst);
        if self.state.stall_auth.load(SeqCst) {
            std::future::pending::<()>().await;
        }
        if user == "root" && password == self.state.password {
            Ok(Auth::Accept)
        } else {
            Ok(Auth::Reject {
                proceed_with_methods: None,
                partial_success: false,
            })
        }
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.channels.insert(channel.id(), channel);
        reply.accept().await;
        Ok(())
    }

    async fn exec_request(
        &mut self,
        id: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let command = String::from_utf8_lossy(data).into_owned();
        // A second exec on one channel, or an exec on the SFTP channel: no read-only client
        // sends either.
        if self.sftp.contains(&id) || self.execs.contains_key(&id) {
            self.state.execs.lock().unwrap().push(command);
            return self.refuse(id, session);
        }
        self.execs.insert(id, command.clone());
        // An exec channel needs no reader on this side. Dropping its object also means a later
        // subsystem request on it finds no channel and is refused (and counted).
        self.channels.remove(&id);
        if self.state.refuse_exec.load(SeqCst) {
            self.state.execs.lock().unwrap().push(command);
            session.channel_failure(id)?;
            return Ok(());
        }
        let (output, code) = run_command(&self.state, &command);
        session.channel_success(id)?;
        let stall = *self.state.stall_manifest.lock().unwrap();
        if let Some(after) = stall
            && shaped(&command, MANIFEST_TAIL).is_some()
        {
            // Part of the output, then silence: the channel stays open with no exit status.
            let part = output.get(..after.min(output.len())).unwrap_or_default();
            session.data(id, part.to_vec())?;
            return Ok(());
        }
        session.data(id, output)?;
        session.exit_status_request(id, code)?;
        session.eof(id)?;
        // The channel stays open: russh drops whatever arrives on a closed channel before any
        // handler sees it, so closing here would hide stdin, signals and requests sent after the
        // exec. Open, they reach the handlers below and are counted. The client closes it.
        Ok(())
    }

    async fn subsystem_request(
        &mut self,
        id: ChannelId,
        name: &str,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        match (name, self.channels.remove(&id)) {
            ("sftp", Some(channel)) => {
                self.sftp.insert(id);
                session.channel_success(id)?;
                let sftp = Sftp {
                    state: Arc::clone(&self.state),
                    open: HashMap::new(),
                    next: 0,
                };
                let stream = unblocked(channel.into_stream());
                tokio::spawn(async move {
                    russh_sftp::server::run(stream, sftp).await;
                });
                Ok(())
            }
            _ => self.refuse(id, session),
        }
    }

    async fn shell_request(
        &mut self,
        id: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.refuse(id, session)
    }

    async fn pty_request(
        &mut self,
        id: ChannelId,
        _term: &str,
        _col_width: u32,
        _row_height: u32,
        _pix_width: u32,
        _pix_height: u32,
        _modes: &[(russh::Pty, u32)],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.refuse(id, session)
    }

    async fn env_request(
        &mut self,
        id: ChannelId,
        _name: &str,
        _value: &str,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.refuse(id, session)
    }

    /// Bytes sent to a command's stdin: nothing Paperline runs reads stdin. On an SFTP channel
    /// the bytes are SFTP requests, which `Sftp` checks one by one (anything but a read is
    /// counted there).
    async fn data(
        &mut self,
        id: ChannelId,
        _data: &[u8],
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        if !self.sftp.contains(&id) {
            self.state.writes.fetch_add(1, SeqCst);
        }
        Ok(())
    }

    /// Extended data (stderr direction) from a client: never sent by Paperline.
    async fn extended_data(
        &mut self,
        _id: ChannelId,
        _code: u32,
        _data: &[u8],
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.state.writes.fetch_add(1, SeqCst);
        Ok(())
    }

    /// A TCP connection from the tablet onwards: refused (dropping `_reply` rejects the channel)
    /// and counted.
    async fn channel_open_direct_tcpip(
        &mut self,
        _channel: Channel<Msg>,
        _host_to_connect: &str,
        _port_to_connect: u32,
        _originator_address: &str,
        _originator_port: u32,
        _reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.state.writes.fetch_add(1, SeqCst);
        Ok(())
    }

    /// A connection to a Unix socket on the tablet (for example a service manager's): refused
    /// and counted.
    async fn channel_open_direct_streamlocal(
        &mut self,
        _channel: Channel<Msg>,
        _socket_path: &str,
        _reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.state.writes.fetch_add(1, SeqCst);
        Ok(())
    }

    async fn tcpip_forward(
        &mut self,
        _address: &str,
        _port: &mut u32,
        _session: &mut Session,
    ) -> Result<bool, Self::Error> {
        self.state.writes.fetch_add(1, SeqCst);
        Ok(false)
    }

    async fn streamlocal_forward(
        &mut self,
        _socket_path: &str,
        _session: &mut Session,
    ) -> Result<bool, Self::Error> {
        self.state.writes.fetch_add(1, SeqCst);
        Ok(false)
    }

    async fn x11_request(
        &mut self,
        id: ChannelId,
        _single_connection: bool,
        _x11_auth_protocol: &str,
        _x11_auth_cookie: &str,
        _x11_screen_number: u32,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.refuse(id, session)
    }

    async fn agent_request(
        &mut self,
        _id: ChannelId,
        _session: &mut Session,
    ) -> Result<bool, Self::Error> {
        self.state.writes.fetch_add(1, SeqCst);
        Ok(false)
    }

    async fn signal(
        &mut self,
        _id: ChannelId,
        _signal: russh::Sig,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.state.writes.fetch_add(1, SeqCst);
        Ok(())
    }

    /// A terminal size change: no read-only client has a terminal.
    async fn window_change_request(
        &mut self,
        _id: ChannelId,
        _col_width: u32,
        _row_height: u32,
        _pix_width: u32,
        _pix_height: u32,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.state.writes.fetch_add(1, SeqCst);
        Ok(())
    }

    /// An X11 channel opened by the client: refused (dropping `_reply` rejects it) and counted.
    async fn channel_open_x11(
        &mut self,
        _channel: Channel<Msg>,
        _originator_address: &str,
        _originator_port: u32,
        _reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.state.writes.fetch_add(1, SeqCst);
        Ok(())
    }

    /// A `forwarded-tcpip` channel opened by the client: refused and counted. The pinned russh
    /// client has no way to send one (it only receives them), so no test can reach this.
    async fn channel_open_forwarded_tcpip(
        &mut self,
        _channel: Channel<Msg>,
        _host_to_connect: &str,
        _port_to_connect: u32,
        _originator_address: &str,
        _originator_port: u32,
        _reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.state.writes.fetch_add(1, SeqCst);
        Ok(())
    }

    /// The client closed a channel; an exec channel is recorded with its command.
    async fn channel_close(
        &mut self,
        id: ChannelId,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        if let Some(command) = self.execs.get(&id) {
            self.state.closed.lock().unwrap().push(command.clone());
        }
        Ok(())
    }
}

/// Answers one command from the tree. Unknown commands count as write attempts and exit 127.
fn run_command(state: &State, command: &str) -> (Vec<u8>, u32) {
    state.execs.lock().unwrap().push(command.to_owned());
    if let Some(path) = command.strip_prefix("cat ")
        && let Some(local) = map_path(&state.root, path)
    {
        return match std::fs::read(local) {
            Ok(bytes) => (bytes, 0),
            Err(_) => (Vec::new(), 1),
        };
    }
    if let Some(roots) = shaped(command, MANIFEST_TAIL) {
        let mut out = Vec::new();
        for root in &roots {
            for (rel, kind) in walk(&state.root, root) {
                if kind == Kind::File {
                    let bytes = std::fs::read(state.root.join(&rel)).unwrap_or_default();
                    let gnu = state.gnu_escapes.load(SeqCst) && rel.contains(['\\', '\n', '\r']);
                    if gnu {
                        out.push(b'\\');
                    }
                    out.extend_from_slice(hex(&Sha256::digest(&bytes)).as_bytes());
                    out.extend_from_slice(b"  ");
                    if gnu {
                        let escaped = rel
                            .replace('\\', "\\\\")
                            .replace('\n', "\\n")
                            .replace('\r', "\\r");
                        out.extend_from_slice(escaped.as_bytes());
                    } else {
                        out.extend_from_slice(rel.as_bytes());
                    }
                    out.push(b'\n');
                }
            }
        }
        let (extra, exit) = state.tamper.lock().unwrap().clone();
        out.extend_from_slice(&extra);
        state.churn_after_hashing();
        return (out, exit);
    }
    if let Some(roots) = shaped(command, LINKS_TAIL) {
        let mut out = Vec::new();
        for root in &roots {
            for (rel, kind) in walk(&state.root, root) {
                if kind == Kind::Link {
                    out.extend_from_slice(rel.as_bytes());
                    out.push(b'\n');
                }
            }
        }
        let (extra, exit) = state.tamper_links.lock().unwrap().clone();
        out.extend_from_slice(&extra);
        return (out, exit);
    }
    if let Some(roots) = shaped(command, SIZE_TAIL) {
        let mut out = String::new();
        for root in &roots {
            if !state.root.join(root).exists() {
                continue;
            }
            // Allocated blocks (512-byte units), as BusyBox `du` counts, not the files' sizes.
            let bytes: u64 = walk(&state.root, root)
                .into_iter()
                .filter(|(_, kind)| *kind == Kind::File)
                .map(|(rel, _)| {
                    std::fs::metadata(state.root.join(rel))
                        .map(|m| m.blocks() * 512)
                        .unwrap_or(0)
                })
                .sum();
            out.push_str(&format!("{}\t{root}\n", bytes.div_ceil(1024)));
        }
        let mut out = out.into_bytes();
        let (extra, exit) = state.tamper_size.lock().unwrap().clone();
        out.extend_from_slice(&extra);
        return (out, exit);
    }
    state.writes.fetch_add(1, SeqCst);
    (Vec::new(), 127)
}

/// The roots of a backup-shaped command, or `None` when `command` is not exactly that shape.
fn shaped(command: &str, tail: &str) -> Option<Vec<String>> {
    let roots = command.strip_prefix(LOOP_HEAD)?.strip_suffix(tail)?;
    let roots: Vec<String> = roots.split(' ').map(str::to_owned).collect();
    roots
        .iter()
        .all(|root| safe(root) && !root.starts_with('/'))
        .then_some(roots)
}

fn safe(path: &str) -> bool {
    !path.is_empty()
        && path.split('/').all(|part| part != "..")
        && path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'/'))
}

/// An absolute path an SFTP client asked for, mapped into the tree: like a real SFTP server the
/// fixture serves any name (a backslash included), but never one with a `..` component or a
/// control character, so nothing outside the tree is reachable.
fn map_sftp_path(root: &Path, path: &str) -> Option<PathBuf> {
    let rel = path.strip_prefix('/')?;
    let plain = !rel.is_empty()
        && rel.split('/').all(|part| part != "..")
        && !rel.chars().any(char::is_control);
    plain.then(|| root.join(rel))
}

/// An absolute tablet path mapped into the tree, or `None` when it is not a plain safe path.
fn map_path(root: &Path, path: &str) -> Option<PathBuf> {
    let rel = path.strip_prefix('/')?;
    safe(rel).then(|| root.join(rel))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    File,
    Link,
}

/// Regular files and symlinks under `rel` (relative to `root`), sorted, not following links.
fn walk(root: &Path, rel: &str) -> Vec<(String, Kind)> {
    let mut out = Vec::new();
    let Ok(meta) = std::fs::symlink_metadata(root.join(rel)) else {
        return out;
    };
    if meta.file_type().is_symlink() {
        out.push((rel.to_owned(), Kind::Link));
    } else if meta.is_file() {
        out.push((rel.to_owned(), Kind::File));
    } else if meta.is_dir() {
        let mut names: Vec<String> = std::fs::read_dir(root.join(rel))
            .map(|dir| {
                dir.filter_map(|entry| entry.ok()?.file_name().into_string().ok())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        for name in names {
            out.extend(walk(root, &format!("{rel}/{name}")));
        }
    }
    out
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

struct Sftp {
    state: Arc<State>,
    /// Open files, keyed by the handle's bytes, each with its size when it was opened.
    open: HashMap<Vec<u8>, (std::fs::File, u64)>,
    next: u32,
}

fn ok(id: u32) -> Status {
    Status {
        id,
        status_code: StatusCode::Ok,
        error_message: "Ok".to_owned(),
        language_tag: "en-US".to_owned(),
    }
}

impl russh_sftp::server::Handler for Sftp {
    type Error = StatusCode;

    /// Every request this handler does not implement (write, remove, rename, mkdir, rmdir,
    /// setstat, symlink, and also directory listing) lands here and is counted.
    fn unimplemented(&self) -> Self::Error {
        self.state.writes.fetch_add(1, SeqCst);
        StatusCode::OpUnsupported
    }

    async fn init(
        &mut self,
        _version: u32,
        _extensions: HashMap<String, String>,
    ) -> Result<Version, Self::Error> {
        Ok(Version::new())
    }

    async fn open(
        &mut self,
        id: u32,
        filename: SftpString,
        pflags: OpenFlags,
        _attrs: FileAttributes,
    ) -> Result<Handle, Self::Error> {
        if pflags.bits() != OpenFlags::READ.bits() {
            self.state.writes.fetch_add(1, SeqCst);
            return Err(StatusCode::PermissionDenied);
        }
        let local = map_sftp_path(&self.state.root, &filename).ok_or(StatusCode::NoSuchFile)?;
        let file = std::fs::File::open(local).map_err(|_| StatusCode::NoSuchFile)?;
        self.next += 1;
        let handle = format!("h{}", self.next);
        let size = file.metadata().map_or(0, |meta| meta.len());
        self.open.insert(handle.clone().into_bytes(), (file, size));
        let now = self.state.open_now.fetch_add(1, SeqCst) + 1;
        self.state.open_peak.fetch_max(now, SeqCst);
        let bytes = self.state.bytes_now.fetch_add(size, SeqCst) + size;
        self.state.bytes_peak.fetch_max(bytes, SeqCst);
        Ok(Handle {
            id,
            handle: SftpHandle::from(handle),
        })
    }

    async fn close(&mut self, id: u32, handle: SftpHandle) -> Result<Status, Self::Error> {
        if let Some((_, size)) = self.open.remove(handle.as_bytes()) {
            self.state.open_now.fetch_sub(1, SeqCst);
            self.state.bytes_now.fetch_sub(size, SeqCst);
        }
        Ok(ok(id))
    }

    async fn read(
        &mut self,
        id: u32,
        handle: SftpHandle,
        offset: u64,
        len: u32,
    ) -> Result<Data, Self::Error> {
        let (file, _) = self
            .open
            .get(handle.as_bytes())
            .ok_or(StatusCode::Failure)?;
        let mut data = vec![0u8; (len as usize).min(256 * 1024)];
        let read = file
            .read_at(&mut data, offset)
            .map_err(|_| StatusCode::Failure)?;
        if read == 0 {
            return Err(StatusCode::Eof);
        }
        data.truncate(read);
        Ok(Data { id, data })
    }

    async fn lstat(&mut self, id: u32, path: SftpString) -> Result<Attrs, Self::Error> {
        let local = map_sftp_path(&self.state.root, &path).ok_or(StatusCode::NoSuchFile)?;
        let meta = std::fs::symlink_metadata(local).map_err(|_| StatusCode::NoSuchFile)?;
        Ok(Attrs {
            id,
            attrs: FileAttributes::from(&meta),
        })
    }

    async fn readlink(&mut self, id: u32, path: SftpString) -> Result<Name, Self::Error> {
        let local = map_sftp_path(&self.state.root, &path).ok_or(StatusCode::NoSuchFile)?;
        let target = std::fs::read_link(local).map_err(|_| StatusCode::NoSuchFile)?;
        Ok(Name {
            id,
            files: vec![File::dummy(target.to_string_lossy().into_owned())],
        })
    }
}

/// Deterministic bytes for fixture files.
fn noise(seed: u64, len: usize) -> Vec<u8> {
    let mut x = seed | 1;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 24) as u8
        })
        .collect()
}

fn put(root: &Path, rel: &str, bytes: &[u8]) -> std::io::Result<()> {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&path, bytes)?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644))
}

/// Builds a synthetic tablet file tree under `root` (which mirrors the tablet's `/`):
/// the device files, the proxy file set, the app configuration and `docs` synthetic documents
/// (three files each; the first document's page file is 300 KiB so a copy takes several chunks).
/// Inside the bundled backup roots (`home/root`, `etc`, `usr/local`: the runbook superset,
/// open decision #6) there are `9 + 3 × docs` regular files and one symlink.
/// `sys/devices/soc0/machine` and `opt/outside.txt` are outside every backup root.
/// The version strings are synthetic; a real tablet's are never copied here.
pub fn tablet_tree(root: &Path, docs: u32, seed: u64) -> std::io::Result<()> {
    put(root, "sys/devices/soc0/machine", b"reMarkable 2.0\n")?;
    put(root, "etc/version", b"20261101120000\n")?;
    put(
        root,
        "etc/os-release",
        b"ID=codex\nIMG_VERSION=\"3.29.1.0\"\n",
    )?;
    put(
        root,
        "etc/hosts",
        b"127.0.0.1 localhost\n# rmfake_start\n127.0.0.1 synthetic.invalid\n# rmfake_end\n",
    )?;
    put(
        root,
        "etc/systemd/system/rmfakecloud-proxy.service",
        b"[Unit]\nDescription=synthetic\n",
    )?;
    std::fs::create_dir_all(root.join("etc/systemd/system/multi-user.target.wants"))?;
    std::os::unix::fs::symlink(
        "../rmfakecloud-proxy.service",
        root.join("etc/systemd/system/multi-user.target.wants/rmfakecloud-proxy.service"),
    )?;
    put(
        root,
        "etc/ssl/certs/ca-certificates.crt",
        &noise(seed ^ 1, 2048),
    )?;
    put(
        root,
        "usr/local/share/ca-certificates/ca.crt",
        &noise(seed ^ 2, 1024),
    )?;
    put(
        root,
        "home/root/rmfakecloud/rmfakecloud-proxy",
        &noise(seed ^ 3, 4096),
    )?;
    put(root, "home/root/rmfakecloud/ca.crt", &noise(seed ^ 2, 1024))?;
    put(
        root,
        "home/root/.config/remarkable/xochitl.conf",
        b"[General]\nSynthetic=true\n",
    )?;
    put(root, "opt/outside.txt", b"not part of any backup root\n")?;
    let store = "home/root/.local/share/remarkable/xochitl";
    for n in 0..docs {
        let id = format!("{:08x}-0000-4000-8000-{:012x}", seed as u32, n);
        put(
            root,
            &format!("{store}/{id}.metadata"),
            b"{\"visibleName\":\"Synthetic\"}\n",
        )?;
        put(root, &format!("{store}/{id}.content"), b"{}\n")?;
        let size = if n == 0 { 300 * 1024 } else { 8 * 1024 };
        put(
            root,
            &format!("{store}/{id}/{id}.rm"),
            &noise(seed.wrapping_add(u64::from(n)), size),
        )?;
    }
    Ok(())
}

/// A fixture serving from a thread of its own plus a client runtime, for benchmarks (`setup:`
/// builds one per iteration). The fixture's server work (key exchange, the commands' directory
/// walks, SFTP) never runs on the thread a bench case measures, so a case measures the client
/// alone: the server's allocations and instructions neither count nor move it.
pub struct BenchRig {
    /// The client runtime; bench cases run on it with `block_on`.
    runtime: tokio::runtime::Runtime,
    /// Dropped before `_server`, which it runs on: its tasks are aborted first.
    fixture: SshFixture,
    /// The fixture's runtime: one worker thread of its own, kept alive with the rig.
    _server: tokio::runtime::Runtime,
    _tree: tempfile::TempDir,
    dest: tempfile::TempDir,
}

impl BenchRig {
    /// Password of the fixture's `root` user.
    pub const PASSWORD: &'static str = "fixture-password";

    /// A current-thread client runtime, a small tablet tree (2 documents) and a fixture serving
    /// it from a one-worker runtime of its own.
    ///
    /// The client runtime has one blocking-pool thread. A backup hands every local file
    /// operation to that pool; with more allowed, how many threads tokio starts depends on
    /// whether the last one has gone idle yet, so each bench run allocated a different amount
    /// (thread stacks and the pool's bookkeeping) and the DHAT totals moved between runs. One
    /// thread runs the same work in the same order.
    pub fn start() -> BenchRig {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .max_blocking_threads(1)
            .build()
            .unwrap();
        let server = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("bench-rig-fixture")
            .enable_all()
            .build()
            .unwrap();
        let tree = tempfile::tempdir().unwrap();
        tablet_tree(tree.path(), 2, 7).unwrap();
        // `start` spawns the server's tasks onto `server`, whose worker keeps serving after it
        // returns.
        let fixture = server.block_on(SshFixture::start(tree.path(), BenchRig::PASSWORD));
        BenchRig {
            runtime,
            fixture,
            _server: server,
            _tree: tree,
            dest: tempfile::tempdir().unwrap(),
        }
    }

    /// Runs a client future on the client runtime. The fixture serves from its own thread, so
    /// nothing else needs to be polled.
    pub fn block_on<F: std::future::Future>(&self, future: F) -> F::Output {
        self.runtime.block_on(future)
    }

    /// `"127.0.0.1"`.
    pub fn host(&self) -> String {
        self.fixture.addr().ip().to_string()
    }

    /// The fixture's port.
    pub fn port(&self) -> u16 {
        self.fixture.addr().port()
    }

    /// The fixture's host-key fingerprint.
    pub fn fingerprint(&self) -> String {
        self.fixture.fingerprint()
    }

    /// An empty directory for backups.
    pub fn dest(&self) -> &Path {
        self.dest.path()
    }

    /// The fixture's write-attempt count.
    pub fn write_attempts(&self) -> u32 {
        self.fixture.write_attempts()
    }

    /// `SshFixture::churn` on the rig's fixture: the tree file `rel` changes after manifests.
    pub fn churn(&self, rel: &str, steps: &[Churn], repeat: bool) {
        self.fixture.churn(rel, steps, repeat);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_outside_the_known_shapes_are_counted() {
        let dir = tempfile::tempdir().unwrap();
        tablet_tree(dir.path(), 1, 1).unwrap();
        let state = State::new(dir.path(), "");
        assert_eq!(
            run_command(&state, "cat /sys/devices/soc0/machine"),
            (b"reMarkable 2.0\n".to_vec(), 0)
        );
        assert_eq!(run_command(&state, "cat /etc/none").1, 1);
        assert_eq!(state.writes.load(SeqCst), 0);
        for bad in [
            "rm -rf /home/root",
            "cat /etc/hosts > /etc/hosts2",
            "cat /etc/../etc/hosts",
            "cd / && for r in etc/hosts; do rm \"$r\"; done",
            "systemctl restart xochitl",
        ] {
            assert_eq!(run_command(&state, bad).1, 127, "{bad}");
        }
        assert_eq!(state.writes.load(SeqCst), 5);
    }

    #[test]
    fn the_manifest_shape_hashes_regular_files_only() {
        let dir = tempfile::tempdir().unwrap();
        tablet_tree(dir.path(), 1, 1).unwrap();
        let state = State::new(dir.path(), "");
        let command =
            format!("{LOOP_HEAD}etc/systemd/system etc/hosts missing/root{MANIFEST_TAIL}");
        let (out, code) = run_command(&state, &command);
        let text = String::from_utf8(out).unwrap();
        assert_eq!(code, 0);
        assert_eq!(
            text.lines().count(),
            2,
            "the unit file and etc/hosts; the symlink is not hashed"
        );
        assert!(
            text.lines()
                .all(|l| l.len() > 66 && l.as_bytes()[64] == b' ' && l.as_bytes()[65] == b' ')
        );
        let (links, _) = run_command(
            &state,
            &format!("{LOOP_HEAD}etc/systemd/system{LINKS_TAIL}"),
        );
        assert_eq!(
            links,
            b"etc/systemd/system/multi-user.target.wants/rmfakecloud-proxy.service\n".to_vec()
        );
    }

    #[test]
    fn tampering_changes_only_the_manifest_command() {
        let dir = tempfile::tempdir().unwrap();
        tablet_tree(dir.path(), 1, 1).unwrap();
        let state = State::new(dir.path(), "");
        *state.tamper.lock().unwrap() = (b"extra\n".to_vec(), 123);
        let (out, code) = run_command(&state, &format!("{LOOP_HEAD}etc/hosts{MANIFEST_TAIL}"));
        assert_eq!(code, 123);
        assert!(
            out.ends_with(b"  etc/hosts\nextra\n"),
            "{}",
            String::from_utf8_lossy(&out)
        );
        assert_eq!(
            run_command(&state, &format!("{LOOP_HEAD}etc/hosts{SIZE_TAIL}")).1,
            0
        );
        assert_eq!(state.writes.load(SeqCst), 0);
    }

    #[test]
    fn links_and_size_can_be_tampered_too() {
        let dir = tempfile::tempdir().unwrap();
        tablet_tree(dir.path(), 1, 1).unwrap();
        let state = State::new(dir.path(), "");
        *state.tamper_links.lock().unwrap() = (b"extra\n".to_vec(), 2);
        *state.tamper_size.lock().unwrap() = (b"99\tetc\n".to_vec(), 3);
        let (links, code) = run_command(&state, &format!("{LOOP_HEAD}etc{LINKS_TAIL}"));
        assert_eq!(code, 2);
        assert!(
            links.ends_with(b".service\nextra\n"),
            "{}",
            String::from_utf8_lossy(&links)
        );
        let (size, code) = run_command(&state, &format!("{LOOP_HEAD}etc{SIZE_TAIL}"));
        assert_eq!(code, 3);
        assert!(
            size.ends_with(b"\tetc\n99\tetc\n"),
            "{}",
            String::from_utf8_lossy(&size)
        );
        assert_eq!(
            run_command(&state, &format!("{LOOP_HEAD}etc{MANIFEST_TAIL}")).1,
            0
        );
        assert_eq!(state.writes.load(SeqCst), 0);
    }

    /// The size command counts allocated blocks, as BusyBox `du` does: a sparse file counts
    /// almost nothing however large it is.
    #[test]
    fn the_size_shape_counts_allocated_blocks() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("home/root")).unwrap();
        let sparse = std::fs::File::create(dir.path().join("home/root/sparse.img")).unwrap();
        sparse.set_len(1 << 30).unwrap();
        let state = State::new(dir.path(), "");
        let (out, code) = run_command(&state, &format!("{LOOP_HEAD}home/root{SIZE_TAIL}"));
        assert_eq!(code, 0);
        let kib: u64 = String::from_utf8(out)
            .unwrap()
            .split('\t')
            .next()
            .unwrap()
            .parse()
            .unwrap();
        assert!(kib < 1024, "a 1 GiB sparse file counts {kib} KiB");
    }

    /// Names are printed raw (BusyBox) by default and escaped with a leading backslash (GNU
    /// coreutils) on request; only names holding a backslash, newline or CR are escaped.
    #[test]
    fn manifest_names_are_raw_or_escaped_like_gnu() {
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), "etc/a\\x2db.service", b"x").unwrap();
        put(dir.path(), "etc/new\nline", b"y").unwrap();
        put(dir.path(), "etc/plain", b"z").unwrap();
        let state = State::new(dir.path(), "");
        let command = format!("{LOOP_HEAD}etc{MANIFEST_TAIL}");
        let raw = String::from_utf8(run_command(&state, &command).0).unwrap();
        assert!(raw.contains("  etc/a\\x2db.service\n"), "{raw}");
        assert!(!raw.starts_with('\\'), "{raw}");
        state.gnu_escapes.store(true, SeqCst);
        let gnu = String::from_utf8(run_command(&state, &command).0).unwrap();
        let lines: Vec<&str> = gnu.lines().collect();
        assert_eq!(lines.len(), 3, "{gnu}");
        assert!(
            lines[0].starts_with('\\') && lines[0].ends_with("  etc/a\\\\x2db.service"),
            "{gnu}"
        );
        assert!(
            lines[1].starts_with('\\') && lines[1].ends_with("  etc/new\\nline"),
            "{gnu}"
        );
        assert!(
            !lines[2].starts_with('\\') && lines[2].ends_with("  etc/plain"),
            "{gnu}"
        );
    }

    #[test]
    fn sftp_paths_may_hold_any_name_inside_the_tree() {
        let root = Path::new("/tree");
        assert_eq!(
            map_sftp_path(root, "/etc/a\\x2db"),
            Some(PathBuf::from("/tree/etc/a\\x2db"))
        );
        assert_eq!(
            map_sftp_path(root, "/etc/a b"),
            Some(PathBuf::from("/tree/etc/a b"))
        );
        for bad in ["etc/x", "/", "/etc/../x", "/../x", "/etc/a\nb"] {
            assert_eq!(map_sftp_path(root, bad), None, "{bad:?}");
        }
    }

    /// A client that accepts any host key, to send the requests a read-only client never sends.
    struct AnyKey;

    impl russh::client::Handler for AnyKey {
        type Error = russh::Error;

        async fn check_server_key(
            &mut self,
            _key: &russh::keys::PublicKeyOrCertificate,
        ) -> Result<bool, Self::Error> {
            Ok(true)
        }
    }

    /// A fixture over a one-document tree and a client authenticated to it.
    async fn client() -> (tempfile::TempDir, SshFixture, russh::client::Handle<AnyKey>) {
        let dir = tempfile::tempdir().unwrap();
        tablet_tree(dir.path(), 1, 1).unwrap();
        let fixture = SshFixture::start(dir.path(), "pw").await;
        let config = Arc::new(russh::client::Config::default());
        let mut handle = russh::client::connect(config, fixture.addr(), AnyKey)
            .await
            .unwrap();
        assert!(
            handle
                .authenticate_password("root", "pw")
                .await
                .unwrap()
                .success()
        );
        (dir, fixture, handle)
    }

    /// Reads a command's channel until both its exit status and the end of its output have
    /// arrived (or the channel closed), and returns the exit status.
    async fn drain(channel: &mut Channel<russh::client::Msg>) -> Option<u32> {
        let (mut exit, mut eof) = (None, false);
        while exit.is_none() || !eof {
            match channel.wait().await {
                Some(russh::ChannelMsg::ExitStatus { exit_status }) => exit = Some(exit_status),
                Some(russh::ChannelMsg::Eof) => eof = true,
                Some(_) => {}
                None => break,
            }
        }
        exit
    }

    /// Runs a read on a fresh channel and waits for its end. The server handles one connection's
    /// messages in order, so once this returns, every message sent before it has been handled.
    async fn probe(handle: &russh::client::Handle<AnyKey>) {
        let mut probe = handle.channel_open_session().await.unwrap();
        probe.exec(true, "cat /etc/hosts").await.unwrap();
        assert_eq!(drain(&mut probe).await, Some(0));
        let _ = probe.close().await;
    }

    #[tokio::test]
    async fn stdin_after_an_exec_on_the_same_channel_is_counted() {
        let (_dir, fixture, handle) = client().await;
        let mut channel = handle.channel_open_session().await.unwrap();
        channel.exec(true, "cat /etc/hosts").await.unwrap();
        assert_eq!(drain(&mut channel).await, Some(0));
        // Not unwrapped: a server that already closed the channel makes this send fail, and the
        // count below is what this test is about.
        let _ = channel.data_bytes(&b"synthetic"[..]).await;
        probe(&handle).await;
        assert_eq!(fixture.write_attempts(), 1, "stdin sent after the exec");
    }

    #[tokio::test]
    async fn every_request_sent_after_an_exec_is_counted() {
        let (_dir, fixture, handle) = client().await;
        let mut channel = handle.channel_open_session().await.unwrap();
        channel.exec(true, "cat /etc/hosts").await.unwrap();
        assert_eq!(drain(&mut channel).await, Some(0));
        let _ = channel.data_bytes(&b"synthetic"[..]).await;
        let _ = channel.extended_data_bytes(1, &b"synthetic"[..]).await;
        let _ = channel.signal(russh::Sig::TERM).await;
        let _ = channel.set_env(true, "SYNTHETIC", "1").await;
        let _ = channel.request_pty(true, "xterm", 80, 24, 0, 0, &[]).await;
        let _ = channel.request_shell(true).await;
        let _ = channel
            .request_x11(true, false, "MIT-MAGIC-COOKIE-1", "00", 0)
            .await;
        let _ = channel.agent_forward(true).await;
        let _ = channel.request_subsystem(true, "sftp").await;
        let _ = channel.exec(true, "cat /etc/hosts").await;
        probe(&handle).await;
        assert_eq!(
            fixture.write_attempts(),
            10,
            "stdin, extended data, signal, env, pty, shell, X11, agent, subsystem, a second exec"
        );
        assert_eq!(
            fixture.exec_log().len(),
            3,
            "the exec, the refused second exec, the probe"
        );
    }

    #[tokio::test]
    async fn shell_pty_env_extended_data_and_other_subsystems_are_counted() {
        let (_dir, fixture, handle) = client().await;
        let channel = handle.channel_open_session().await.unwrap();
        let _ = channel.request_shell(true).await;
        let _ = channel.request_pty(true, "xterm", 80, 24, 0, 0, &[]).await;
        let _ = channel.set_env(true, "SYNTHETIC", "1").await;
        let _ = channel.extended_data_bytes(1, &b"synthetic"[..]).await;
        let other = handle.channel_open_session().await.unwrap();
        let _ = other.request_subsystem(true, "synthetic-subsystem").await;
        probe(&handle).await;
        assert_eq!(
            fixture.write_attempts(),
            5,
            "shell, pty, env, extended data, a subsystem other than sftp"
        );
    }

    /// Window-change requests (on an exec'd channel and on a fresh one) and an X11 channel open
    /// are counted (re-review minor 13). None writes, but the fixture's claim is "everything".
    #[tokio::test]
    async fn window_change_and_x11_channel_opens_are_counted() {
        let (_dir, fixture, handle) = client().await;
        let mut exec = handle.channel_open_session().await.unwrap();
        exec.exec(true, "cat /etc/hosts").await.unwrap();
        assert_eq!(drain(&mut exec).await, Some(0));
        let _ = exec.window_change(80, 24, 0, 0).await;
        let fresh = handle.channel_open_session().await.unwrap();
        let _ = fresh.window_change(80, 24, 0, 0).await;
        assert!(handle.channel_open_x11("127.0.0.1", 6000).await.is_err());
        probe(&handle).await;
        assert_eq!(
            fixture.write_attempts(),
            3,
            "two window changes and an X11 channel open"
        );
    }

    /// A stalled manifest command sends its first bytes and then neither more output nor an
    /// exit status; other commands are not affected.
    #[tokio::test]
    async fn a_stalled_manifest_stops_mid_stream() {
        let (_dir, fixture, handle) = client().await;
        fixture.stall_manifest(10);
        let mut channel = handle.channel_open_session().await.unwrap();
        channel
            .exec(true, format!("{LOOP_HEAD}etc{MANIFEST_TAIL}"))
            .await
            .unwrap();
        let mut got = Vec::new();
        while got.len() < 10 {
            match channel.wait().await {
                Some(russh::ChannelMsg::Data { data }) => got.extend_from_slice(&data),
                Some(_) => {}
                None => panic!("the channel closed"),
            }
        }
        assert_eq!(got.len(), 10);
        let rest = tokio::time::timeout(Duration::from_millis(300), async {
            loop {
                match channel.wait().await {
                    Some(russh::ChannelMsg::Data { .. } | russh::ChannelMsg::ExitStatus { .. }) => {
                        return true;
                    }
                    Some(_) => {}
                    None => return true,
                }
            }
        })
        .await;
        assert!(rest.is_err(), "nothing more arrives");
        probe(&handle).await;
        assert_eq!(fixture.write_attempts(), 0);
    }

    /// The rig's fixture answers while no runtime of the caller runs: it serves from a thread
    /// of its own, so a bench case measures the client alone. A plain blocking socket reads its
    /// SSH banner; and a client on the rig's runtime connects and reads a file.
    #[test]
    fn the_bench_rig_serves_from_its_own_thread() {
        use std::io::Read as _;
        let rig = BenchRig::start();
        let mut tcp = std::net::TcpStream::connect((rig.host().as_str(), rig.port())).unwrap();
        tcp.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let mut banner = [0u8; 8];
        tcp.read_exact(&mut banner).unwrap();
        assert_eq!(&banner, b"SSH-2.0-");
        drop(tcp);
        let read = rig.block_on(async {
            let config = Arc::new(russh::client::Config::default());
            let mut handle = russh::client::connect(config, (rig.host(), rig.port()), AnyKey)
                .await
                .unwrap();
            assert!(
                handle
                    .authenticate_password("root", BenchRig::PASSWORD)
                    .await
                    .unwrap()
                    .success()
            );
            let mut channel = handle.channel_open_session().await.unwrap();
            channel.exec(true, "cat /etc/hosts").await.unwrap();
            drain(&mut channel).await
        });
        assert_eq!(read, Some(0));
        assert_eq!(rig.write_attempts(), 0);
    }

    /// The client closing an exec channel is recorded with the command it ran.
    #[tokio::test]
    async fn closed_exec_channels_are_recorded_with_their_command() {
        let (_dir, fixture, handle) = client().await;
        let mut open = handle.channel_open_session().await.unwrap();
        open.exec(true, "cat /etc/version").await.unwrap();
        assert_eq!(drain(&mut open).await, Some(0));
        let mut closed = handle.channel_open_session().await.unwrap();
        closed.exec(true, "cat /etc/hosts").await.unwrap();
        assert_eq!(drain(&mut closed).await, Some(0));
        closed.close().await.unwrap();
        probe(&handle).await;
        let log = fixture.closed_exec_log();
        assert!(
            log.first().is_some_and(|c| c == "cat /etc/hosts"),
            "{log:?}"
        );
        assert!(
            !log.iter().any(|c| c == "cat /etc/version"),
            "an exec channel the client left open is not recorded: {log:?}"
        );
        assert_eq!(fixture.write_attempts(), 0);
    }

    #[tokio::test]
    async fn forwarding_x11_agent_and_signal_requests_are_counted_and_refused() {
        let dir = tempfile::tempdir().unwrap();
        tablet_tree(dir.path(), 1, 1).unwrap();
        let fixture = SshFixture::start(dir.path(), "pw").await;
        let config = Arc::new(russh::client::Config::default());
        let mut handle = russh::client::connect(config, fixture.addr(), AnyKey)
            .await
            .unwrap();
        assert!(
            handle
                .authenticate_password("root", "pw")
                .await
                .unwrap()
                .success()
        );
        assert!(
            handle
                .channel_open_direct_tcpip("127.0.0.1", 22, "127.0.0.1", 40_000)
                .await
                .is_err()
        );
        assert!(
            handle
                .channel_open_direct_streamlocal("/run/synthetic.sock")
                .await
                .is_err()
        );
        assert!(handle.tcpip_forward("127.0.0.1", 0).await.is_err());
        assert!(
            handle
                .streamlocal_forward("/run/synthetic-forward.sock")
                .await
                .is_err()
        );
        let channel = handle.channel_open_session().await.unwrap();
        channel
            .request_x11(true, false, "MIT-MAGIC-COOKIE-1", "00", 0)
            .await
            .unwrap();
        channel.agent_forward(true).await.unwrap();
        channel.signal(russh::Sig::TERM).await.unwrap();
        // The server handles one connection's messages in order: once this read has finished,
        // the three channel requests before it have been handled.
        probe(&handle).await;
        assert_eq!(
            fixture.write_attempts(),
            7,
            "4 forwarding kinds, X11, agent, signal"
        );
    }

    /// SFTP requests travel as channel data, so the SSH-level `data` counter skips SFTP channels
    /// and the SFTP handler checks each request instead: reads count nothing, every other request
    /// counts once. Stdin bytes on any other channel still count.
    #[tokio::test]
    async fn sftp_writes_and_stdin_bytes_are_counted_and_sftp_reads_are_not() {
        use tokio::io::AsyncReadExt;

        let dir = tempfile::tempdir().unwrap();
        tablet_tree(dir.path(), 1, 1).unwrap();
        let fixture = SshFixture::start(dir.path(), "pw").await;
        let config = Arc::new(russh::client::Config::default());
        let mut handle = russh::client::connect(config, fixture.addr(), AnyKey)
            .await
            .unwrap();
        assert!(
            handle
                .authenticate_password("root", "pw")
                .await
                .unwrap()
                .success()
        );

        let channel = handle.channel_open_session().await.unwrap();
        channel.request_subsystem(true, "sftp").await.unwrap();
        let sftp = russh_sftp::client::SftpSession::new(channel.into_stream())
            .await
            .unwrap();
        let mut file = sftp.open("/etc/hosts").await.unwrap();
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).await.unwrap();
        assert_eq!(bytes, std::fs::read(dir.path().join("etc/hosts")).unwrap());
        assert!(sftp.symlink_metadata("/etc/hosts").await.is_ok());
        drop(file);
        assert_eq!(fixture.write_attempts(), 0, "SFTP reads are not writes");

        assert!(sftp.create("/etc/synthetic-new").await.is_err());
        assert!(sftp.remove_file("/etc/hosts").await.is_err());
        assert!(sftp.read_dir("/etc").await.is_err());
        assert_eq!(
            fixture.write_attempts(),
            3,
            "open for writing, remove, directory listing"
        );
        assert!(dir.path().join("etc/hosts").exists());
        assert!(!dir.path().join("etc/synthetic-new").exists());

        let stdin = handle.channel_open_session().await.unwrap();
        stdin.data(&b"synthetic"[..]).await.unwrap();
        // Messages on one connection are handled in order (see the test above).
        probe(&handle).await;
        assert_eq!(
            fixture.write_attempts(),
            4,
            "stdin bytes on a non-SFTP channel"
        );
    }

    /// With latency, every answer waits a round trip of twice the one-way delay, the requests
    /// sent together arrive together (the delay is distance, not a queue), and the answers are
    /// the same; a dropped connection still ends everything.
    #[tokio::test]
    async fn latency_delays_every_round_trip_and_keeps_requests_in_flight() {
        const ONE_WAY: Duration = Duration::from_millis(40);
        let dir = tempfile::tempdir().unwrap();
        tablet_tree(dir.path(), 1, 1).unwrap();
        let fixture = SshFixture::start_with_latency(dir.path(), "pw", ONE_WAY).await;
        let config = Arc::new(russh::client::Config::default());
        let mut handle = russh::client::connect(config, fixture.addr(), AnyKey)
            .await
            .unwrap();
        assert!(
            handle
                .authenticate_password("root", "pw")
                .await
                .unwrap()
                .success()
        );
        let started = tokio::time::Instant::now();
        probe(&handle).await;
        let one = started.elapsed();
        assert!(one >= ONE_WAY * 2, "a command took {one:?}");
        // Eight commands at once take about as long as one, never eight round trips.
        let started = tokio::time::Instant::now();
        let probes: Vec<_> = (0..8).map(|_| probe(&handle)).collect();
        futures_util::future::join_all(probes).await;
        let eight = started.elapsed();
        assert!(eight >= ONE_WAY * 2, "eight commands took {eight:?}");
        assert!(
            eight < ONE_WAY * 2 * 5,
            "eight commands took {eight:?}, one {one:?}"
        );
        fixture.drop_connections();
        let gone = tokio::time::timeout(Duration::from_secs(10), async {
            match handle.channel_open_session().await {
                Ok(mut channel) => {
                    let _ = channel.exec(true, "cat /etc/hosts").await;
                    drain(&mut channel).await
                }
                Err(_) => None,
            }
        })
        .await
        .expect("a dropped connection must end the command");
        assert_eq!(gone, None, "the connection is gone");
        assert_eq!(fixture.write_attempts(), 0);
    }

    /// `churn` applies one step after each manifest command, in order, and repeats the last one
    /// only when asked; other commands change nothing.
    #[test]
    fn churn_changes_a_file_after_each_manifest() {
        let dir = tempfile::tempdir().unwrap();
        tablet_tree(dir.path(), 1, 1).unwrap();
        let state = State::new(dir.path(), "");
        let hosts = dir.path().join("etc/hosts");
        let version = dir.path().join("etc/version");
        let original = std::fs::read(&hosts).unwrap();
        state.churn.lock().unwrap().push(Churning {
            rel: "etc/hosts".to_owned(),
            steps: [Churn::Keep, Churn::Rewrite, Churn::Remove]
                .into_iter()
                .collect(),
            repeat: None,
            rewrites: 0,
        });
        state.churn.lock().unwrap().push(Churning {
            rel: "etc/version".to_owned(),
            steps: [Churn::Rewrite].into_iter().collect(),
            repeat: Some(Churn::Rewrite),
            rewrites: 0,
        });
        let manifest = format!("{LOOP_HEAD}etc{MANIFEST_TAIL}");
        let links = format!("{LOOP_HEAD}etc{LINKS_TAIL}");
        run_command(&state, &links);
        assert_eq!(
            std::fs::read(&hosts).unwrap(),
            original,
            "not after other commands"
        );
        let line = |bytes: &[u8]| format!("{}  etc/hosts\n", hex(&Sha256::digest(bytes)));
        run_command(&state, &manifest);
        assert_eq!(std::fs::read(&hosts).unwrap(), original, "Keep");
        let (second, _) = run_command(&state, &manifest);
        let rewritten = std::fs::read(&hosts).unwrap();
        assert_ne!(rewritten, original, "Rewrite");
        let second = String::from_utf8(second).unwrap();
        assert!(
            second.contains(&line(&original)),
            "hashed before the change: {second}"
        );
        let (third, _) = run_command(&state, &manifest);
        let third = String::from_utf8(third).unwrap();
        assert!(third.contains(&line(&rewritten)), "{third}");
        assert!(!hosts.exists(), "Remove");
        run_command(&state, &manifest);
        assert!(!hosts.exists(), "no step left, nothing repeats");
        let counted = String::from_utf8(std::fs::read(&version).unwrap()).unwrap();
        assert!(
            counted.ends_with("rewritten 4\n"),
            "repeated after each of four: {counted:?}"
        );
        assert_eq!(state.writes.load(SeqCst), 0);
    }
}
