// SPDX-License-Identifier: AGPL-3.0-or-later
//! The pinned rmfakecloud container the protocol tests run against (spec §15.5): one container per
//! `FakeCloud`, its own data directory, a random `JWT_SECRET_KEY`, published on 127.0.0.1 only.
//! Nothing in this module talks to a server it did not start, except [`dev::DevAccount`], which
//! talks only to the one account named in its file.

pub mod app;
pub mod dev;
mod engine;
pub mod reference;
pub mod serverlog;

use std::collections::HashSet;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use url::Url;

/// The pinned image (index Global Constraints, "Accounts"); fully qualified for podman.
pub const IMAGE: &str = "docker.io/ddvk/rmfakecloud:0.0.32@sha256:630a5c9e0b412a12e236c2a39034cf62fe1cde29a186d53a3459195ce8aaaf1f";
/// The binary inside the `FROM scratch` image (rmfakecloud `Dockerfile` ENTRYPOINT).
const BINARY: &str = "/rmfakecloud-docker";
/// The admin user every container gets before its server first starts (R2 §2.1 hazard).
pub const ADMIN_USER: &str = "pladmin";
/// Largest token, one-time code or small JSON reply the harness reads (index: token response ≤ 64 KiB).
pub(crate) const SMALL_BODY: usize = 64 << 10;
/// Largest index the harness reads (index: index ≤ 64 MiB).
pub(crate) const INDEX_BODY: usize = 64 << 20;

/// Errors of the test harness. No variant carries a URL, token or password.
#[derive(Debug, thiserror::Error)]
pub enum TestkitError {
    /// Neither podman nor docker answers.
    #[error("no container engine: install podman or docker, or set PAPERLINE_CONTAINER_ENGINE")]
    NoEngine,
    /// The container CLI failed; the text is its stderr, cut to 300 characters.
    #[error("container engine failed: {0}")]
    Engine(String),
    /// Something did not become ready in time.
    #[error("timed out waiting for {0}")]
    Timeout(&'static str),
    /// The test server answered with this status.
    #[error("server answered HTTP {0}")]
    Http(u16),
    /// A connection failed (the reqwest error is dropped so no URL can leak).
    #[error("network error talking to the test server")]
    Network,
    /// The harness refused to do what it was asked (refusal rule, bad input).
    #[error("refused: {0}")]
    Refused(&'static str),
    /// Local file I/O.
    #[error("I/O: {0}")]
    Io(#[from] std::io::Error),
    /// The server answered something the harness did not expect.
    #[error("unexpected response: {0}")]
    Format(&'static str),
}

/// A user of a [`FakeCloud`]. No `Debug`: it holds the password.
#[derive(Clone)]
pub struct TestUser {
    /// User name (3-32 lowercase letters or digits).
    pub name: String,
    /// Random per-run password.
    pub password: String,
    /// Whether the user has sync 1.5 (`setuser -s`).
    pub sync15: bool,
}

/// A running rmfakecloud container.
pub struct FakeCloud {
    /// `http://127.0.0.1:<port>/`.
    pub base: Url,
    engine: engine::Engine,
    container: String,
    port: u16,
    data: Data,
    run_dir: tempfile::TempDir,
    secret: String,
    env: Vec<(String, String)>,
    http: reqwest::Client,
    stopped: bool,
}

enum Data {
    Owned(tempfile::TempDir),
    Borrowed(PathBuf),
}

impl Data {
    fn path(&self) -> &Path {
        match self {
            Data::Owned(dir) => dir.path(),
            Data::Borrowed(path) => path,
        }
    }
}

fn started_ports() -> &'static Mutex<HashSet<u16>> {
    static PORTS: OnceLock<Mutex<HashSet<u16>>> = OnceLock::new();
    PORTS.get_or_init(|| Mutex::new(HashSet::new()))
}

/// Ports of the containers this process has running (the refusal rule reads it).
pub(crate) fn our_ports() -> HashSet<u16> {
    started_ports()
        .lock()
        .map(|ports| ports.clone())
        .unwrap_or_default()
}

/// Panics unless `PAPERLINE_PROTOCOL=1`: container tests run only through `scripts/protocol-tests.sh`.
pub fn require_protocol_env() {
    assert!(
        std::env::var("PAPERLINE_PROTOCOL").as_deref() == Ok("1"),
        "container test: run it with scripts/protocol-tests.sh (sets PAPERLINE_PROTOCOL=1)"
    );
}

fn random_secret() -> String {
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}

fn free_loopback_port() -> Result<u16, TestkitError> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    Ok(listener.local_addr()?.port())
}

/// Picks a port with `pick` that no other `FakeCloud` of this process holds and records it for the
/// refusal rule. Two clouds started at once could otherwise pick the same free port before either
/// container binds it, and the loser's `Drop` would take the winner's port out of the set.
fn reserve_port(mut pick: impl FnMut() -> Result<u16, TestkitError>) -> Result<u16, TestkitError> {
    for _ in 0..16 {
        let port = pick()?;
        let mut ports = started_ports()
            .lock()
            .map_err(|_| TestkitError::Refused("the port registry is poisoned"))?;
        if ports.insert(port) {
            return Ok(port);
        }
    }
    Err(TestkitError::Refused(
        "no loopback port free of this process's other containers",
    ))
}

/// Forgets a port recorded by [`reserve_port`].
fn release_port(port: u16) {
    if let Ok(mut ports) = started_ports().lock() {
        ports.remove(&port);
    }
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<(), TestkitError> {
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .mode(0o600)
        .open(path)?;
    std::io::Write::write_all(&mut file, bytes)?;
    Ok(())
}

fn valid_user_name(name: &str) -> bool {
    (3..=32).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

/// Reads a response body of at most `cap` bytes; a longer one (declared or streamed) is refused
/// before more than `cap` bytes are held. The reqwest error is dropped so no URL can leak.
pub(crate) async fn read_body(
    mut reply: reqwest::Response,
    cap: usize,
) -> Result<Vec<u8>, TestkitError> {
    const OVER: TestkitError = TestkitError::Format("response body over the harness's size limit");
    if reply.content_length().is_some_and(|len| len > cap as u64) {
        return Err(OVER);
    }
    let mut out = Vec::new();
    while let Some(chunk) = reply.chunk().await.map_err(|_| TestkitError::Network)? {
        if out.len().saturating_add(chunk.len()) > cap {
            return Err(OVER);
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

/// Total deadline of one harness request (connect, upload, answer and body): long enough for any
/// synthetic blob, short enough that a server that accepts and stalls cannot hang a test.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);
/// Connect deadline of one harness request.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Longest single `/health` probe; `wait_healthy` also never waits past its own deadline.
const PROBE_TIMEOUT: Duration = Duration::from_secs(2);

/// The one HTTP client constructor of the harness (`SeedClient`, `FakeCloud`, `DevAccount`,
/// `FaultProxy`). No redirects, so a 3xx cannot move a request elsewhere; no proxy, because reqwest
/// otherwise sends requests through `HTTP_PROXY`/`ALL_PROXY` even for loopback, which would carry
/// a URL the refusal rule approved (with its bearer token and body) to wherever the environment
/// points; and a deadline on every request.
pub(crate) fn http_client() -> Result<reqwest::Client, TestkitError> {
    client_with_timeout(REQUEST_TIMEOUT)
}

fn client_with_timeout(timeout: Duration) -> Result<reqwest::Client, TestkitError> {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .timeout(timeout)
        .connect_timeout(CONNECT_TIMEOUT.min(timeout))
        .build()
        .map_err(|_| TestkitError::Network)
}

/// Polls `<base>health` until it answers `Working…` or `limit` has passed. Each probe is cut at
/// `PROBE_TIMEOUT` and at the deadline, so a server that accepts and stalls cannot stretch `limit`.
async fn wait_healthy(
    http: &reqwest::Client,
    base: &Url,
    limit: Duration,
) -> Result<(), TestkitError> {
    let health = base
        .join("health")
        .map_err(|_| TestkitError::Format("health URL"))?;
    let deadline = Instant::now() + limit;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(TestkitError::Timeout("rmfakecloud /health"));
        }
        let probe = async {
            let reply = http.get(health.as_str()).send().await.ok()?;
            if !reply.status().is_success() {
                return None;
            }
            read_body(reply, SMALL_BODY).await.ok()
        };
        if let Ok(Some(body)) = tokio::time::timeout(left.min(PROBE_TIMEOUT), probe).await
            && body.starts_with(b"Working")
        {
            return Ok(());
        }
        let left = deadline.saturating_duration_since(Instant::now());
        tokio::time::sleep(left.min(Duration::from_millis(100))).await;
    }
}

/// Server variables the harness sets itself and a caller may not override (the last duplicate in
/// an env file wins, so an override would replace the random secret, the data dir or the port).
const RESERVED_ENV: [&str; 3] = ["JWT_SECRET_KEY", "DATADIR", "PORT"];

/// Checks extra server environment before it is written to the env file: keys are
/// `[A-Z_][A-Z0-9_]*` and not reserved, values carry no line break or NUL (each would start a
/// new env-file line or cut the value).
fn check_env(env: &[(&str, &str)]) -> Result<(), TestkitError> {
    for (key, value) in env {
        let mut bytes = key.bytes();
        let plain_key = bytes
            .next()
            .is_some_and(|b| b.is_ascii_uppercase() || b == b'_')
            && bytes.all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_');
        if !plain_key {
            return Err(TestkitError::Refused(
                "server variable names are [A-Z_][A-Z0-9_]*",
            ));
        }
        if RESERVED_ENV.contains(key) {
            return Err(TestkitError::Refused(
                "JWT_SECRET_KEY, DATADIR and PORT are set by the harness",
            ));
        }
        if value.contains(['\n', '\r', '\0']) {
            return Err(TestkitError::Refused(
                "server variable values carry no line break or NUL",
            ));
        }
    }
    Ok(())
}

impl FakeCloud {
    /// Starts a container with a fresh data directory and a random secret.
    pub async fn start() -> Result<FakeCloud, TestkitError> {
        FakeCloud::start_with_env(&[]).await
    }

    /// As [`FakeCloud::start`], with extra server environment (e.g. `HASH_SCHEMA_VERSION=4`).
    pub async fn start_with_env(env: &[(&str, &str)]) -> Result<FakeCloud, TestkitError> {
        check_env(env)?;
        let data = tempfile::Builder::new().prefix("pl-fakecloud-").tempdir()?;
        let env = env
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        FakeCloud::launch_new(Data::Owned(data), random_secret(), env).await
    }

    /// Starts a container over an existing data directory with a given secret.
    pub async fn start_with_secret(
        secret: &str,
        data_dir: &Path,
    ) -> Result<FakeCloud, TestkitError> {
        FakeCloud::launch_new(
            Data::Borrowed(data_dir.to_owned()),
            secret.to_owned(),
            Vec::new(),
        )
        .await
    }

    async fn launch_new(
        data: Data,
        secret: String,
        env: Vec<(String, String)>,
    ) -> Result<FakeCloud, TestkitError> {
        let engine = engine::Engine::detect().await?;
        let admin_password = random_secret();
        // The one recorded exception to "no secrets in argv" (the maintainer, 2026-11-29, global-constraints.md): random per
        // run, a throwaway container, CI only; rmfakecloud's setuser has no other input. Redacted from any error text.
        engine
            .run_cli(
                data.path(),
                &[
                    "setuser",
                    "-u",
                    ADMIN_USER,
                    "-p",
                    &admin_password,
                    "-a",
                    "-s",
                ],
                &[&admin_password],
            )
            .await?;
        let run_dir = tempfile::Builder::new()
            .prefix("pl-fakecloud-run-")
            .tempdir()?;
        let http = http_client()?;
        // Reserved last, so every later error path goes through `Drop`, which releases it.
        let port = reserve_port(free_loopback_port)?;
        let Ok(base) = Url::parse(&format!("http://127.0.0.1:{port}/")) else {
            release_port(port);
            return Err(TestkitError::Format("base URL"));
        };
        let mut cloud = FakeCloud {
            base,
            engine,
            container: format!("plfc{}", uuid::Uuid::new_v4().simple()),
            port,
            data,
            run_dir,
            secret,
            env,
            http,
            stopped: false,
        };
        cloud.launch().await?;
        Ok(cloud)
    }

    async fn launch(&mut self) -> Result<(), TestkitError> {
        let env_file = self.run_dir.path().join("env");
        let mut text = format!(
            "JWT_SECRET_KEY={}\nDATADIR=/data\nPORT=3000\nLOGLEVEL=info\n",
            self.secret
        );
        for (key, value) in &self.env {
            text.push_str(&format!("{key}={value}\n"));
        }
        write_private(&env_file, text.as_bytes())?;
        self.engine
            .start_server(
                &self.container,
                &env_file,
                self.port,
                self.data.path(),
                &[&self.secret],
            )
            .await?;
        wait_healthy(&self.http, &self.base, Duration::from_secs(30)).await
    }

    /// Creates a user through the server CLI (`setuser`, sync 1.5 when `sync15`).
    pub async fn add_user(&self, name: &str, sync15: bool) -> Result<TestUser, TestkitError> {
        if !valid_user_name(name) {
            return Err(TestkitError::Refused(
                "user names are 3-32 lowercase letters or digits",
            ));
        }
        let password = random_secret();
        // Recorded argv exception, as in `launch_new` (global-constraints.md, the maintainer 2026-11-29).
        let mut cli = vec!["setuser", "-u", name, "-p", password.as_str()];
        if sync15 {
            cli.push("-s");
        }
        self.engine
            .exec(&self.container, BINARY, &cli, &[&password])
            .await?;
        Ok(TestUser {
            name: name.to_owned(),
            password,
            sync15,
        })
    }

    /// Mints a one-time code for `user` (signs in to the web UI as that user).
    pub async fn mint_code(&self, user: &TestUser) -> Result<String, TestkitError> {
        ui_mint_code(&self.http, &self.base, &user.name, &user.password).await
    }

    /// Bytes of the user's `.root.history` (empty when the file does not exist yet). Panics when the file is there but
    /// cannot be read, so a read-only proof never compares two empty reads.
    pub fn root_history(&self, user: &TestUser) -> Vec<u8> {
        let path = self
            .data
            .path()
            .join("users")
            .join(&user.name)
            .join("sync")
            .join(".root.history");
        read_history(&path)
    }

    /// The server's own output so far (index CA34): container stdout, then stderr. In rmfakecloud v0.0.32 gin writes
    /// through logrus (`gin.DefaultWriter` is the logrus writer, `cmd/rmfakecloud/main.go`), so each request is a logrus
    /// Info entry on stderr, `time=… level=info msg="[GIN] … | <status> | … | <METHOD> \"<path>\""` with the inner
    /// quotes escaped, next to `[auth-middleware] UserId: … deviceId: <id> …` for every request with a user token
    /// (`internal/app`). The harness sets `LOGLEVEL=info`, which these lines need. Used by the end-to-end read-only
    /// proof (F4), whose parser must unwrap the logrus `msg="…"` field.
    pub async fn server_log(&self) -> Result<String, TestkitError> {
        self.engine.logs(&self.container).await
    }

    /// Stops and starts the server on the same port and data, with the same or a new secret.
    pub async fn restart(&mut self, new_secret: bool) -> Result<(), TestkitError> {
        self.engine.remove(&self.container).await?;
        if new_secret {
            self.secret = random_secret();
        }
        self.launch().await
    }

    /// Removes the container (the owned data directory goes with `self`).
    pub async fn stop(mut self) {
        // A failed remove leaves `stopped` false, so `Drop` tries `remove_blocking` once more.
        self.stopped = self.engine.remove(&self.container).await.is_ok();
    }
}

impl Drop for FakeCloud {
    fn drop(&mut self) {
        if !self.stopped {
            self.engine.remove_blocking(&self.container);
        }
        release_port(self.port);
    }
}

/// [`FakeCloud::root_history`]'s read: a file not written yet is empty, any other read error panics (the message
/// carries the error kind, not the path).
fn read_history(path: &Path) -> Vec<u8> {
    match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => panic!("root history unreadable: {e}"),
    }
}

/// Signs in to rmfakecloud's web UI as `user` and mints a one-time code for that user
/// (`POST /ui/api/login`, then `GET /ui/api/newcode` with the session cookie).
pub(crate) async fn ui_mint_code(
    http: &reqwest::Client,
    base: &Url,
    user: &str,
    password: &str,
) -> Result<String, TestkitError> {
    let login = base
        .join("ui/api/login")
        .map_err(|_| TestkitError::Format("login URL"))?;
    let body = serde_json::to_vec(&serde_json::json!({"email": user, "password": password}))
        .map_err(|_| TestkitError::Format("login body"))?;
    let reply = http
        .post(login.as_str())
        .header("content-type", "application/json")
        .body(body)
        .send()
        .await
        .map_err(|_| TestkitError::Network)?;
    if !reply.status().is_success() {
        return Err(TestkitError::Http(reply.status().as_u16()));
    }
    let token = read_body(reply, SMALL_BODY).await?;
    let token = std::str::from_utf8(&token)
        .map_err(|_| TestkitError::Format("UI token is not text"))?
        .trim()
        .to_owned();
    let newcode = base
        .join("ui/api/newcode")
        .map_err(|_| TestkitError::Format("newcode URL"))?;
    let reply = http
        .get(newcode.as_str())
        .header("cookie", format!(".Authrmfakecloud={token}"))
        .send()
        .await
        .map_err(|_| TestkitError::Network)?;
    if !reply.status().is_success() {
        return Err(TestkitError::Http(reply.status().as_u16()));
    }
    let bytes = read_body(reply, SMALL_BODY).await?;
    let code: String = serde_json::from_slice(&bytes)
        .map_err(|_| TestkitError::Format("newcode is not a JSON string"))?;
    if code.len() != 8 || !code.bytes().all(|b| b.is_ascii_lowercase()) {
        return Err(TestkitError::Format("the code is not 8 lowercase letters"));
    }
    Ok(code)
}

#[cfg(test)]
mod body_tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use wiremock::matchers::path;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    async fn declared(len: usize) -> (MockServer, reqwest::Response) {
        let server = MockServer::start().await;
        Mock::given(path("/b"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(vec![b'x'; len]))
            .mount(&server)
            .await;
        let reply = http_client()
            .unwrap()
            .get(format!("{}/b", server.uri()))
            .send()
            .await
            .unwrap();
        (server, reply)
    }

    /// A one-shot server answering with a chunked body of 10 bytes (no content-length).
    async fn chunked() -> reqwest::Response {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut buf = [0u8; 1024];
            while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = stream.read(&mut buf).await.unwrap();
                if n == 0 {
                    return;
                }
                request.extend_from_slice(&buf[..n]);
            }
            let reply = b"HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\nconnection: close\r\n\r\n6\r\n012345\r\n4\r\n6789\r\n0\r\n\r\n";
            stream.write_all(reply).await.unwrap();
        });
        let reply = http_client()
            .unwrap()
            .get(format!("http://{addr}/"))
            .send()
            .await
            .unwrap();
        assert_eq!(
            reply.content_length(),
            None,
            "the streamed path is the one under test"
        );
        reply
    }

    #[tokio::test]
    async fn a_declared_length_over_the_cap_is_refused() {
        let (_server, reply) = declared(10).await;
        assert!(matches!(
            read_body(reply, 9).await,
            Err(TestkitError::Format(_))
        ));
        let (_server, reply) = declared(10).await;
        assert_eq!(
            read_body(reply, 10).await.unwrap().len(),
            10,
            "positive control: exactly the cap is read"
        );
    }

    #[tokio::test]
    async fn a_streamed_body_over_the_cap_is_refused() {
        assert!(matches!(
            read_body(chunked().await, 9).await,
            Err(TestkitError::Format(_))
        ));
        assert_eq!(
            read_body(chunked().await, 10).await.unwrap(),
            b"0123456789",
            "positive control: exactly the cap is read"
        );
    }
}

#[cfg(test)]
mod history_tests {
    use super::*;

    #[test]
    fn a_history_not_written_yet_reads_as_empty() {
        let dir = tempfile::tempdir().unwrap();
        assert!(read_history(&dir.path().join("sync").join(".root.history")).is_empty());
    }

    #[test]
    #[should_panic(expected = "root history unreadable")]
    fn a_history_that_cannot_be_read_fails_the_test_instead_of_reading_as_empty() {
        // A directory in the file's place: the read fails with something other than "not found".
        let dir = tempfile::tempdir().unwrap();
        read_history(dir.path());
    }
}

#[cfg(test)]
mod port_tests {
    use super::*;

    #[test]
    fn a_port_another_cloud_of_this_process_holds_is_not_reserved_twice() {
        // Synthetic port numbers: nothing is bound, only the refusal rule's registry is used.
        let first = reserve_port(|| Ok(1)).unwrap();
        let mut picks = [1u16, 2].into_iter();
        let second = reserve_port(|| Ok(picks.next().unwrap())).unwrap();
        assert_eq!(
            (first, second),
            (1, 2),
            "the second pick of a held port is skipped"
        );
        assert!(our_ports().contains(&1) && our_ports().contains(&2));
        release_port(1);
        release_port(2);
        assert!(!our_ports().contains(&1) && !our_ports().contains(&2));
    }
}

#[cfg(test)]
mod proxy_tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use wiremock::matchers::path;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    /// Set only in the child process the parent test starts.
    const CHILD: &str = "PL_TESTKIT_PROXY_CHILD";
    const CHILD_TEST: &str = "cloud::proxy_tests::child_reaches_its_target_directly";

    /// reqwest reads `HTTP_PROXY`/`ALL_PROXY` (no loopback exemption), so without `no_proxy` a
    /// request the refusal rule approved for 127.0.0.1 would go to whatever proxy the environment
    /// names. The probe runs in a child process of this test binary with the proxy variables set
    /// (mutating this process's environment would race other tests' threads); a counting listener
    /// stands in for the proxy and must see no connection while the child reaches its targets.
    #[test]
    fn harness_clients_ignore_the_proxy_environment() {
        let proxy = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        proxy.set_nonblocking(true).unwrap();
        let proxy_url = format!("http://{}", proxy.local_addr().unwrap());
        let done = Arc::new(AtomicBool::new(false));
        let counter = {
            let done = done.clone();
            std::thread::spawn(move || count_connections(&proxy, &done))
        };
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args([CHILD_TEST, "--exact", "--nocapture", "--test-threads=1"])
            .env(CHILD, "1")
            .env("HTTP_PROXY", &proxy_url)
            .env("http_proxy", &proxy_url)
            .env("ALL_PROXY", &proxy_url)
            .env("all_proxy", &proxy_url)
            .env_remove("NO_PROXY")
            .env_remove("no_proxy")
            .output()
            .unwrap();
        done.store(true, Ordering::SeqCst);
        let seen = counter.join().unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && stdout.contains("1 passed"),
            "the child must reach its targets directly:\n{stdout}\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            seen, 0,
            "no harness client may connect to the proxy the environment names"
        );
    }

    /// Counts connection attempts on the non-blocking `listener` until `done` is set and the
    /// backlog is empty, so a connection whose handshake finished before `done` is still counted.
    fn count_connections(listener: &std::net::TcpListener, done: &AtomicBool) -> usize {
        let mut seen = 0;
        loop {
            // Read before accepting: once `done` was seen, the next empty accept proves the
            // backlog held nothing more.
            let stopping = done.load(Ordering::SeqCst);
            match listener.accept() {
                Ok((stream, _)) => {
                    seen += 1;
                    drop(stream);
                }
                // A connection that arrived and was reset before it was accepted still came here.
                Err(e) if e.kind() == std::io::ErrorKind::ConnectionAborted => seen += 1,
                Err(_) if stopping => return seen,
                Err(_) => std::thread::sleep(Duration::from_millis(5)),
            }
        }
    }

    #[test]
    fn the_counter_drains_its_backlog_before_it_stops() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        // Three handshakes complete into the backlog before the counter runs, and it is already
        // told to stop: it must still count them.
        let _clients: Vec<_> = (0..3)
            .map(|_| std::net::TcpStream::connect(addr).unwrap())
            .collect();
        assert_eq!(count_connections(&listener, &AtomicBool::new(true)), 3);
        assert_eq!(
            count_connections(&listener, &AtomicBool::new(true)),
            0,
            "positive control: an empty backlog counts nothing"
        );
    }

    /// The child half of `harness_clients_ignore_the_proxy_environment`; a no-op unless that test
    /// starts it with the proxy variables set.
    #[tokio::test]
    async fn child_reaches_its_target_directly() {
        if std::env::var_os(CHILD).is_none() {
            return;
        }
        let target = MockServer::start().await;
        Mock::given(path("/t"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&target)
            .await;
        let http = http_client().unwrap();
        let direct = http
            .get(format!("{}/t", target.uri()))
            .send()
            .await
            .expect("the harness client reaches the target");
        assert_eq!(direct.status().as_u16(), 200);
        let fault_proxy =
            crate::fault::FaultProxy::start(&target.uri().parse().unwrap(), Vec::new()).await;
        let forwarded = http
            .get(fault_proxy.url().join("t").unwrap())
            .send()
            .await
            .expect("FaultProxy forwards directly");
        assert_eq!(forwarded.status().as_u16(), 200);
    }
}

#[cfg(test)]
mod timeout_tests {
    use super::*;
    use wiremock::matchers::path;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    /// A server that accepts connections, holds them and never answers.
    async fn stalling_server() -> Url {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((stream, _)) = listener.accept().await {
                held.push(stream);
            }
        });
        Url::parse(&format!("http://{addr}/")).unwrap()
    }

    #[tokio::test]
    async fn a_request_to_a_stalled_server_times_out() {
        let base = stalling_server().await;
        let http = client_with_timeout(Duration::from_millis(300)).unwrap();
        let result =
            tokio::time::timeout(Duration::from_secs(10), http.get(base.as_str()).send()).await;
        assert!(
            matches!(&result, Ok(Err(e)) if e.is_timeout()),
            "the client's own timeout fires, long before 10 s"
        );
    }

    #[tokio::test]
    async fn wait_healthy_keeps_its_deadline_against_a_server_that_stalls() {
        let base = stalling_server().await;
        let started = Instant::now();
        let result = tokio::time::timeout(
            Duration::from_secs(10),
            wait_healthy(&http_client().unwrap(), &base, Duration::from_secs(1)),
        )
        .await;
        assert!(
            matches!(result, Ok(Err(TestkitError::Timeout(_)))),
            "the 1 s deadline holds"
        );
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[tokio::test]
    async fn wait_healthy_returns_once_the_server_is_working() {
        let server = MockServer::start().await;
        Mock::given(path("/health"))
            .respond_with(ResponseTemplate::new(200).set_body_string("Working, 0 clients"))
            .mount(&server)
            .await;
        let base = Url::parse(&format!("{}/", server.uri())).unwrap();
        wait_healthy(&http_client().unwrap(), &base, Duration::from_secs(5))
            .await
            .expect("positive control");
    }
}

#[cfg(test)]
mod env_tests {
    use super::*;

    #[test]
    fn bad_or_reserved_variables_are_refused() {
        let refused: [(&str, &str); 10] = [
            ("JWT_SECRET_KEY", "x"),
            ("DATADIR", "/elsewhere"),
            ("PORT", "1"),
            ("lowercase", "1"),
            ("1LEADING_DIGIT", "1"),
            ("HAS-DASH", "1"),
            ("", "1"),
            ("HASH_SCHEMA_VERSION", "4\nJWT_SECRET_KEY=x"),
            ("LOGLEVEL", "info\rdebug"),
            ("LOGLEVEL", "info\0"),
        ];
        for (key, value) in refused {
            assert!(
                matches!(check_env(&[(key, value)]), Err(TestkitError::Refused(_))),
                "{key:?} must be refused"
            );
        }
    }

    /// The one case through the public API: it proves `start_with_env` runs the check before it
    /// looks for an engine. Only one, so a regression here cannot start a run of real containers
    /// in a plain `cargo nextest run` on a host that has an engine.
    #[tokio::test]
    async fn start_with_env_checks_before_it_starts_anything() {
        assert!(matches!(
            FakeCloud::start_with_env(&[("JWT_SECRET_KEY", "x")]).await,
            Err(TestkitError::Refused(_))
        ));
    }

    #[test]
    fn plain_variables_pass_the_check() {
        check_env(&[
            ("HASH_SCHEMA_VERSION", "4"),
            ("LOGLEVEL", "debug"),
            ("_X1", ""),
        ])
        .expect("positive control");
    }
}
