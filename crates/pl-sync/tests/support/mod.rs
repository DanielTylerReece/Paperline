// SPDX-License-Identifier: AGPL-3.0-or-later
//! Shared support for pl-sync's integration tests: a wiremock stand-in for rmfakecloud with
//! programmable state, the notification websocket on the same origin (Task B6), and the
//! log-capture subscriber (B8 review M7). Tokens are built at run time; nothing here is a real
//! credential. Every server binds 127.0.0.1.
#![allow(dead_code)]

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use futures_util::{SinkExt, StreamExt};
use pl_format::fixtures::{self, FixtureDoc, LibraryShape, PayloadKind};
use pl_format::ids::Hash;
use pl_format::index::Schema;
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio::sync::broadcast;
use tokio_tungstenite::tungstenite::Message;
use wiremock::matchers::{path, path_regex};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

/// The one code the mock accepts.
pub const CODE: &str = "abcdefgh";
/// The device token the mock hands out.
pub const DEVICE_TOKEN: &str = "mock.device.token";
/// The account the mock's user tokens name unless a test changes [`State::account`].
pub const ACCOUNT: &str = "plengine";
/// A second account, for tests where the device token comes to name another account.
pub const OTHER_ACCOUNT: &str = "plother";
/// `lastModified` of every document [`library`] serves: long before any test runs, so no document is
/// recent enough for prefetch unless a test makes it so ([`touched`]).
pub const OLD_MS: i64 = 1_600_000_000_000;

/// What the mock answers; tests change it through [`MockCloud::set`].
pub struct State {
    /// `(root hash, generation, schemaVersion)`; `None` answers an empty account.
    pub root: Option<(Hash, i64, u8)>,
    /// Every blob served, by hash.
    pub blobs: HashMap<Hash, Vec<u8>>,
    /// Status of `user/new` (200 answers a token).
    pub user_status: u16,
    /// Status of `GET /sync/v4/root` (200 answers the root).
    pub root_status: u16,
    /// `Retry-After` sent with a non-200 root answer.
    pub retry_after: Option<String>,
    /// The user token's `scopes` claim.
    pub scopes: String,
    /// The user token's `sub` claim: the account the device token belongs to.
    pub account: String,
    /// The body of `/health`.
    pub health: String,
    /// Delay of every root answer (a slow poll).
    pub root_delay: Duration,
    /// Delay of every blob answer (a slow transfer).
    pub blob_delay: Duration,
    /// Delay of `device/new` (a pairing in flight).
    pub device_delay: Duration,
    /// Blobs answered 401 (a token the server no longer accepts for them).
    pub refused: std::collections::HashSet<Hash>,
}

/// What the test tells every open notification socket.
#[derive(Clone)]
enum WsCommand {
    Text(String),
    Close,
}

/// The notification side of the mock.
struct Sockets {
    commands: broadcast::Sender<WsCommand>,
    /// Upgrades accepted so far.
    accepted: AtomicUsize,
    /// Sockets open now.
    open: AtomicUsize,
    /// Plain HTTP connections (the client's keep-alive pool) open now.
    http_open: AtomicUsize,
}

/// The mock cloud: wiremock for every HTTP route, behind a front on its own port that hands the
/// notification upgrade (`GET /notifications/…`) to a websocket the test drives and passes every
/// other connection through to wiremock. `uri()` is the front's.
pub struct MockCloud {
    /// The wiremock server (its `received_requests` hold every HTTP request, never a websocket).
    pub server: MockServer,
    /// What the mock answers.
    pub state: Arc<Mutex<State>>,
    front: SocketAddr,
    sockets: Arc<Sockets>,
    task: tokio::task::JoinHandle<()>,
}

#[derive(Clone, Copy)]
enum Kind {
    Health,
    DeviceNew,
    UserNew,
    Root,
    Blob,
}

struct Reply {
    state: Arc<Mutex<State>>,
    kind: Kind,
}

/// A synthetic user token for [`ACCOUNT`] (built at run time: a literal would trip the secret scanner).
pub fn jwt(scopes: &str) -> String {
    jwt_for(ACCOUNT, scopes)
}

/// A synthetic user token for `account`.
pub fn jwt_for(account: &str, scopes: &str) -> String {
    let enc = |v: Value| {
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(serde_json::to_vec(&v).unwrap())
    };
    format!(
        "{}.{}.c2ln",
        enc(json!({"alg": "HS256", "kid": "1"})),
        enc(
            json!({"sub": account, "scopes": scopes, "level": "connect", "iat": 0, "exp": 4_102_444_800i64})
        )
    )
}

impl Respond for Reply {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let state = self.state.lock().unwrap();
        match self.kind {
            Kind::Health => ResponseTemplate::new(200).set_body_string(state.health.clone()),
            Kind::DeviceNew => {
                let body: Value = serde_json::from_slice(&request.body).unwrap_or(Value::Null);
                let bare_bearer = request
                    .headers
                    .get("authorization")
                    .is_some_and(|v| v.as_bytes() == b"Bearer");
                if bare_bearer && body["code"] == CODE {
                    ResponseTemplate::new(200)
                        .set_body_string(DEVICE_TOKEN)
                        .set_delay(state.device_delay)
                } else {
                    ResponseTemplate::new(400)
                }
            }
            Kind::UserNew if state.user_status != 200 => ResponseTemplate::new(state.user_status),
            Kind::UserNew => {
                ResponseTemplate::new(200).set_body_string(jwt_for(&state.account, &state.scopes))
            }
            Kind::Root if state.root_status != 200 => {
                let reply = ResponseTemplate::new(state.root_status).set_delay(state.root_delay);
                match &state.retry_after {
                    Some(wait) => reply.insert_header("retry-after", wait.as_str()),
                    None => reply,
                }
            }
            Kind::Root => {
                let body = match state.root {
                    Some((hash, generation, schema)) => format!(
                        r#"{{"generation":{generation},"hash":"{}","schemaVersion":{schema}}}"#,
                        hash.to_hex()
                    ),
                    None => r#"{"generation":0,"schemaVersion":3}"#.to_owned(),
                };
                ResponseTemplate::new(200)
                    .set_body_string(body)
                    .set_delay(state.root_delay)
            }
            Kind::Blob => {
                let hash = request
                    .url
                    .path()
                    .rsplit('/')
                    .next()
                    .and_then(|hex| Hash::from_hex(hex).ok());
                if hash.is_some_and(|hash| state.refused.contains(&hash)) {
                    return ResponseTemplate::new(401);
                }
                let found = hash.and_then(|hash| state.blobs.get(&hash).cloned());
                match found {
                    Some(bytes) => ResponseTemplate::new(200)
                        .set_body_bytes(bytes)
                        .set_delay(state.blob_delay),
                    None => ResponseTemplate::new(404),
                }
            }
        }
    }
}

/// One connection to the front: a notification upgrade becomes a socket the test drives, anything else
/// is passed through to wiremock byte for byte.
async fn route(stream: TcpStream, upstream: SocketAddr, sockets: Arc<Sockets>) {
    const UPGRADE: &[u8] = b"GET /notifications/";
    let mut head = [0u8; 64];
    let mut seen = 0;
    // The request line arrives in the client's first write; give a slow one a few milliseconds.
    for _ in 0..200 {
        match stream.peek(&mut head).await {
            Ok(0) | Err(_) => return,
            Ok(n) => seen = n,
        }
        if seen >= UPGRADE.len() || head[..seen].contains(&b'\n') {
            break;
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    if head[..seen].starts_with(UPGRADE) {
        serve_socket(stream, sockets).await;
    } else if let Ok(mut upstream) = TcpStream::connect(upstream).await {
        let mut stream = stream;
        sockets.http_open.fetch_add(1, Ordering::SeqCst);
        let _ = tokio::io::copy_bidirectional(&mut stream, &mut upstream).await;
        sockets.http_open.fetch_sub(1, Ordering::SeqCst);
    }
}

/// A notification socket: answers the upgrade, then sends what the test says until it closes it, the
/// client goes away, or the mock is dropped.
async fn serve_socket(stream: TcpStream, sockets: Arc<Sockets>) {
    // Subscribed before the upgrade completes, so a message sent once `accepted` moved is never missed.
    let mut commands = sockets.commands.subscribe();
    let Ok(mut socket) = tokio_tungstenite::accept_async(stream).await else {
        return;
    };
    sockets.accepted.fetch_add(1, Ordering::SeqCst);
    sockets.open.fetch_add(1, Ordering::SeqCst);
    loop {
        tokio::select! {
            command = commands.recv() => match command {
                Ok(WsCommand::Text(text)) => {
                    if socket.send(Message::text(text)).await.is_err() {
                        break;
                    }
                }
                Ok(WsCommand::Close) | Err(broadcast::error::RecvError::Closed) => {
                    let _ = socket.close(None).await;
                    break;
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {}
            },
            // Pings are answered by tungstenite while reading; a close or an error ends the socket.
            message = socket.next() => match message {
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                Some(Ok(_)) => {}
            },
        }
    }
    sockets.open.fetch_sub(1, Ordering::SeqCst);
}

impl MockCloud {
    /// Starts the mock on the current runtime.
    pub async fn start() -> MockCloud {
        let state = Arc::new(Mutex::new(State {
            root: None,
            blobs: HashMap::new(),
            user_status: 200,
            root_status: 200,
            retry_after: None,
            scopes: "intgr docedit sync:tortoise".to_owned(),
            account: ACCOUNT.to_owned(),
            health: "Working, 0 clients".to_owned(),
            root_delay: Duration::ZERO,
            blob_delay: Duration::ZERO,
            device_delay: Duration::ZERO,
            refused: std::collections::HashSet::new(),
        }));
        let server = MockServer::start().await;
        for (matcher, kind) in [
            ("/health", Kind::Health),
            ("/token/json/2/device/new", Kind::DeviceNew),
            ("/token/json/2/user/new", Kind::UserNew),
            ("/sync/v4/root", Kind::Root),
        ] {
            Mock::given(path(matcher))
                .respond_with(Reply {
                    state: state.clone(),
                    kind,
                })
                .mount(&server)
                .await;
        }
        Mock::given(path_regex("^/sync/v3/files/[0-9a-f]{64}$"))
            .respond_with(Reply {
                state: state.clone(),
                kind: Kind::Blob,
            })
            .mount(&server)
            .await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let front = listener.local_addr().unwrap();
        let upstream = *server.address();
        let (commands, _) = broadcast::channel(64);
        let sockets = Arc::new(Sockets {
            commands,
            accepted: AtomicUsize::new(0),
            open: AtomicUsize::new(0),
            http_open: AtomicUsize::new(0),
        });
        let routed = sockets.clone();
        let task = tokio::spawn(async move {
            // Connections live in a set owned by this task: aborting it (drop) aborts them all.
            let mut connections = tokio::task::JoinSet::new();
            loop {
                while connections.try_join_next().is_some() {}
                let Ok((stream, _)) = listener.accept().await else {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                    continue;
                };
                connections.spawn(route(stream, upstream, routed.clone()));
            }
        });
        MockCloud {
            server,
            state,
            front,
            sockets,
            task,
        }
    }

    /// `http://127.0.0.1:<front port>`.
    pub fn uri(&self) -> String {
        format!("http://{}", self.front)
    }

    /// Changes what the mock answers.
    pub fn set(&self, edit: impl FnOnce(&mut State)) {
        edit(&mut self.state.lock().unwrap());
    }

    /// Serves `docs` as the whole tree under the next generation; returns the root hash.
    pub fn install(&self, docs: &[FixtureDoc], schema: Schema) -> Hash {
        let mut state = self.state.lock().unwrap();
        let mut entries = Vec::new();
        for doc in docs {
            for (_, bytes) in &doc.files {
                state.blobs.insert(Hash::of(bytes), bytes.clone());
            }
            let (hash, bytes) = fixtures::doc_index(doc, schema);
            state.blobs.insert(hash, bytes);
            entries.push((
                doc.id,
                hash,
                u32::try_from(doc.files.len()).unwrap(),
                doc.files.iter().map(|(_, b)| b.len() as u64).sum(),
            ));
        }
        let (root, bytes) = fixtures::root_index(&entries, schema);
        state.blobs.insert(root, bytes);
        let generation = state.root.map_or(1, |(_, g, _)| g + 1);
        state.root = Some((root, generation, 3));
        root
    }

    /// Requests whose path starts with `prefix`.
    pub async fn hits(&self, prefix: &str) -> usize {
        self.server
            .received_requests()
            .await
            .unwrap_or_default()
            .iter()
            .filter(|r| r.url.path().starts_with(prefix))
            .count()
    }

    /// Notification upgrades accepted so far.
    pub fn sockets_accepted(&self) -> usize {
        self.sockets.accepted.load(Ordering::SeqCst)
    }

    /// Notification sockets open now.
    pub fn sockets_open(&self) -> usize {
        self.sockets.open.load(Ordering::SeqCst)
    }

    /// HTTP connections (not notification sockets) open now: what the client's pool keeps.
    pub fn http_open(&self) -> usize {
        self.sockets.http_open.load(Ordering::SeqCst)
    }

    /// Sends a `SyncComplete` from `source_device` on every open notification socket (R2 §6).
    pub fn sync_complete(&self, source_device: &str) {
        let message = json!({"message": {"attributes": {"event": "SyncComplete", "sourceDeviceID": source_device}}});
        let _ = self
            .sockets
            .commands
            .send(WsCommand::Text(message.to_string()));
    }

    /// Closes every open notification socket (the client reconnects).
    pub fn close_sockets(&self) {
        let _ = self.sockets.commands.send(WsCommand::Close);
    }
}

impl Drop for MockCloud {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn placeholder(kind: PayloadKind, seed: u64, pages: u32) -> Vec<u8> {
    format!("%PDF-1.7\n% synthetic placeholder {kind:?} {seed} {pages}\n").into_bytes()
}

/// `docs` with every `.metadata`'s `lastModified` set to `ms` (the `.metadata` blob changes with it).
pub fn touched(mut docs: Vec<FixtureDoc>, ms: i64) -> Vec<FixtureDoc> {
    for doc in &mut docs {
        for (name, bytes) in &mut doc.files {
            if name.ends_with(".metadata") {
                let mut metadata: Value = serde_json::from_slice(bytes).unwrap();
                metadata["lastModified"] = Value::String(ms.to_string());
                *bytes = serde_json::to_vec(&metadata).unwrap();
            }
        }
    }
    docs
}

/// 3 notebooks, 2 PDFs, 1 EPUB, 2 folders, all last modified long ago ([`OLD_MS`]).
pub fn library() -> Vec<FixtureDoc> {
    library_from(41)
}

/// The same shape with other documents (other ids and contents): another account's library.
pub fn other_library() -> Vec<FixtureDoc> {
    library_from(97)
}

fn library_from(seed: u64) -> Vec<FixtureDoc> {
    touched(
        fixtures::library(
            seed,
            &LibraryShape {
                notebooks: 3,
                pdfs: 2,
                epubs: 1,
                folders: 2,
            },
            &placeholder,
        ),
        OLD_MS,
    )
}

// --- Keyring ---

/// A memory keyring whose reads can be held (a wallet waiting on its unlock prompt) or refused (a dismissed unlock
/// prompt), and whose deletes can be held or refused (a keyring that says no).
pub struct TestKeyring {
    inner: Arc<pl_secrets::memory::MemoryStore>,
    /// Closed when reads may go on: a read waits on it while it is open.
    gate: tokio::sync::Semaphore,
    held: bool,
    reads: AtomicUsize,
    /// `true` while reads wait (from [`TestKeyring::hold_reads`] until [`TestKeyring::release_reads`]); unlike
    /// [`TestKeyring::locked`], it can be held again.
    read_hold: tokio::sync::watch::Sender<bool>,
    refuse_reads: std::sync::atomic::AtomicBool,
    refuse_deletes: std::sync::atomic::AtomicBool,
    /// Open while deletes wait (a wallet waiting on its unlock prompt); closed lets them through.
    delete_gate: tokio::sync::Semaphore,
    hold_deletes: std::sync::atomic::AtomicBool,
    deletes: AtomicUsize,
    /// Writes completed so far (a pairing stores its device token).
    writes: AtomicUsize,
    /// [`TestKeyring::writes`] when the first delete started; `usize::MAX` before any.
    writes_at_first_delete: AtomicUsize,
}

impl TestKeyring {
    /// Over `inner`, answering at once.
    pub fn new(inner: Arc<pl_secrets::memory::MemoryStore>) -> TestKeyring {
        TestKeyring {
            inner,
            gate: tokio::sync::Semaphore::new(0),
            held: false,
            reads: AtomicUsize::new(0),
            read_hold: tokio::sync::watch::channel(false).0,
            refuse_reads: std::sync::atomic::AtomicBool::new(false),
            refuse_deletes: std::sync::atomic::AtomicBool::new(false),
            delete_gate: tokio::sync::Semaphore::new(0),
            hold_deletes: std::sync::atomic::AtomicBool::new(false),
            deletes: AtomicUsize::new(0),
            writes: AtomicUsize::new(0),
            writes_at_first_delete: AtomicUsize::new(usize::MAX),
        }
    }

    /// Over `inner`, every read waiting until [`TestKeyring::unlock`].
    pub fn locked(inner: Arc<pl_secrets::memory::MemoryStore>) -> TestKeyring {
        TestKeyring {
            held: true,
            ..TestKeyring::new(inner)
        }
    }

    /// Lets every waiting and later read through.
    pub fn unlock(&self) {
        self.gate.close();
    }

    /// Reads started so far.
    pub fn reads(&self) -> usize {
        self.reads.load(Ordering::SeqCst)
    }

    /// Reads fail with `Locked` from now on, as when the unlock prompt is dismissed (or answer again). Still counted, and
    /// still held while the keyring is [`TestKeyring::locked`].
    pub fn refuse_reads(&self, refuse: bool) {
        self.refuse_reads.store(refuse, Ordering::SeqCst);
    }

    /// Reads wait from now on (an unlock prompt not answered yet) until [`TestKeyring::release_reads`]; still counted
    /// when they start.
    pub fn hold_reads(&self) {
        self.read_hold.send_replace(true);
    }

    /// Lets every waiting and later read through (until the next [`TestKeyring::hold_reads`]).
    pub fn release_reads(&self) {
        self.read_hold.send_replace(false);
    }

    /// Deletes fail with `Locked` from now on (or work again).
    pub fn refuse_deletes(&self, refuse: bool) {
        self.refuse_deletes.store(refuse, Ordering::SeqCst);
    }

    /// Deletes wait from now on until [`TestKeyring::release_deletes`].
    pub fn hold_deletes(&self) {
        self.hold_deletes.store(true, Ordering::SeqCst);
    }

    /// Lets every waiting and later delete through.
    pub fn release_deletes(&self) {
        self.delete_gate.close();
    }

    /// Deletes started so far.
    pub fn deletes(&self) -> usize {
        self.deletes.load(Ordering::SeqCst)
    }

    /// Writes completed so far.
    pub fn writes(&self) -> usize {
        self.writes.load(Ordering::SeqCst)
    }

    /// [`TestKeyring::writes`] at the moment the first delete started (`None` before any): orders a delete against the
    /// writes around it without a clock.
    pub fn writes_at_first_delete(&self) -> Option<usize> {
        Some(self.writes_at_first_delete.load(Ordering::SeqCst)).filter(|w| *w != usize::MAX)
    }
}

impl pl_secrets::store::SecretStore for TestKeyring {
    fn get<'a>(
        &'a self,
        key: &'a pl_secrets::secret::SecretKey,
    ) -> pl_secrets::store::BoxFuture<
        'a,
        Result<Option<pl_secrets::secret::Secret>, pl_secrets::store::SecretError>,
    > {
        Box::pin(async move {
            self.reads.fetch_add(1, Ordering::SeqCst);
            if self.held {
                // No permit is ever added: this returns once the gate is closed.
                let _ = self.gate.acquire().await;
            }
            let _ = self.read_hold.subscribe().wait_for(|held| !*held).await;
            if self.refuse_reads.load(Ordering::SeqCst) {
                return Err(pl_secrets::store::SecretError::Locked);
            }
            self.inner.get(key).await
        })
    }

    fn set<'a>(
        &'a self,
        key: &'a pl_secrets::secret::SecretKey,
        value: pl_secrets::secret::Secret,
    ) -> pl_secrets::store::BoxFuture<'a, Result<(), pl_secrets::store::SecretError>> {
        Box::pin(async move {
            let written = self.inner.set(key, value).await;
            self.writes.fetch_add(1, Ordering::SeqCst);
            written
        })
    }

    fn delete<'a>(
        &'a self,
        key: &'a pl_secrets::secret::SecretKey,
    ) -> pl_secrets::store::BoxFuture<'a, Result<(), pl_secrets::store::SecretError>> {
        Box::pin(async move {
            let _ = self.writes_at_first_delete.compare_exchange(
                usize::MAX,
                self.writes.load(Ordering::SeqCst),
                Ordering::SeqCst,
                Ordering::SeqCst,
            );
            self.deletes.fetch_add(1, Ordering::SeqCst);
            if self.hold_deletes.load(Ordering::SeqCst) {
                // No permit is ever added: this returns once the gate is closed.
                let _ = self.delete_gate.acquire().await;
            }
            if self.refuse_deletes.load(Ordering::SeqCst) {
                return Err(pl_secrets::store::SecretError::Locked);
            }
            self.inner.delete(key).await
        })
    }

    fn backend_name(&self) -> &str {
        "test keyring"
    }

    fn persistent(&self) -> bool {
        true
    }
}

// --- Log capture ---

/// The `pl_sync` events as `LEVEL field=value …` lines (pl-sync has no tracing-subscriber; the same
/// minimal subscriber as the mirror and notify unit tests). [`Logs::capture_thread`] captures the calling
/// thread (`#[tokio::test]` runs its async body there); [`Logs::runtime`] builds a runtime whose every
/// thread, blocking pool included, reports here (the engine's events come from its workers).
#[derive(Clone)]
pub struct Logs(Arc<Mutex<Vec<String>>>);

impl Default for Logs {
    /// A new capture; installs the [`InterestFloor`] first (once per process), so every capture in
    /// the process is registered after it.
    fn default() -> Self {
        install_interest_floor();
        Logs(Arc::default())
    }
}

/// The process-wide floor under every capture (G9). tracing-core works out a callsite's interest
/// once, at its first use, and caches it for the whole process until a dispatcher next registers.
/// While a single dispatcher is registered, that first use asks only the calling thread's default:
/// a test thread with no subscriber answers `never`, and the cache then hides the callsite from
/// every capture in the process, so a capturing test running beside it (plain `cargo test` runs
/// the tests of a binary as threads of one process) lost its lines. This global subscriber never
/// goes away, so once a capture exists at least two dispatchers are registered and a registration
/// asks every one of them; it answers `sometimes`, so the cached interest is never `never` and
/// each event asks its own thread's subscriber. It drops the events of threads without a capture.
struct InterestFloor;

impl tracing::Subscriber for InterestFloor {
    fn register_callsite(
        &self,
        _: &'static tracing::Metadata<'static>,
    ) -> tracing::subscriber::Interest {
        tracing::subscriber::Interest::sometimes()
    }
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        false
    }
    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn event(&self, _: &tracing::Event<'_>) {}
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
}

/// Installs the [`InterestFloor`] as the global default, once per process. Nothing else in these
/// test binaries sets one; if something did, every capture would be unprotected, so that fails here.
fn install_interest_floor() {
    static FLOOR: std::sync::Once = std::sync::Once::new();
    FLOOR.call_once(|| {
        tracing::subscriber::set_global_default(InterestFloor)
            .expect("no other global tracing subscriber in pl-sync's test binaries");
    });
}

impl Logs {
    /// Every line whose message is `message`.
    pub fn named(&self, message: &str) -> Vec<String> {
        let needle = format!(" message={message}");
        self.0
            .lock()
            .unwrap()
            .iter()
            .filter(|line| line.contains(&needle))
            .cloned()
            .collect()
    }

    /// Every line so far.
    pub fn all(&self) -> Vec<String> {
        self.0.lock().unwrap().clone()
    }

    /// Captures this thread's events until the guard drops.
    pub fn capture_thread(&self) -> tracing::subscriber::DefaultGuard {
        tracing::subscriber::set_default(self.clone())
    }

    /// A 2-worker runtime (as the bridge's) whose threads all report here for their whole life.
    pub fn runtime(&self) -> tokio::runtime::Runtime {
        let logs = self.clone();
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .on_thread_start(move || {
                // The guard would restore the previous default when dropped; these threads report here
                // until they end.
                std::mem::forget(tracing::subscriber::set_default(logs.clone()));
            })
            .build()
            .unwrap()
    }
}

impl tracing::Subscriber for Logs {
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        use std::fmt::Write as _;
        // Paperline's own lines only: hyper's TRACE lines name the host (the product's log filter keeps
        // those crates quiet, E1/F3).
        if !event.metadata().target().starts_with("pl_sync") {
            return;
        }
        let mut line = event.metadata().level().to_string();
        event.record(
            &mut |field: &tracing::field::Field, value: &dyn std::fmt::Debug| {
                let _ = write!(line, " {}={value:?}", field.name());
            },
        );
        self.0.lock().unwrap().push(line);
    }
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
}
