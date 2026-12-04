// SPDX-License-Identifier: AGPL-3.0-or-later
//! The pinned rmfakecloud container the protocol tests run against (spec §15.5): one container per
//! `FakeCloud`, its own data directory, a random `JWT_SECRET_KEY`, published on 127.0.0.1 only.
//! Nothing in this module talks to a server it did not start, except [`dev::DevAccount`], which
//! talks only to the one account named in its file.

pub mod dev;
mod engine;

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

impl FakeCloud {
    /// Starts a container with a fresh data directory and a random secret.
    pub async fn start() -> Result<FakeCloud, TestkitError> {
        FakeCloud::start_with_env(&[]).await
    }

    /// As [`FakeCloud::start`], with extra server environment (e.g. `HASH_SCHEMA_VERSION=4`).
    pub async fn start_with_env(env: &[(&str, &str)]) -> Result<FakeCloud, TestkitError> {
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
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| TestkitError::Network)?;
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
        self.wait_healthy(Duration::from_secs(30)).await
    }

    async fn wait_healthy(&self, limit: Duration) -> Result<(), TestkitError> {
        let health = self
            .base
            .join("health")
            .map_err(|_| TestkitError::Format("health URL"))?;
        let deadline = Instant::now() + limit;
        while Instant::now() < deadline {
            if let Ok(reply) = self.http.get(health.as_str()).send().await
                && reply.status().is_success()
                && let Ok(body) = read_body(reply, SMALL_BODY).await
                && body.starts_with(b"Working")
            {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Err(TestkitError::Timeout("rmfakecloud /health"))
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

    /// Bytes of the user's `.root.history` (empty when the file does not exist yet).
    pub fn root_history(&self, user: &TestUser) -> Vec<u8> {
        let path = self
            .data
            .path()
            .join("users")
            .join(&user.name)
            .join("sync")
            .join(".root.history");
        std::fs::read(path).unwrap_or_default()
    }

    /// The server's own output so far (index CA34): one gin `[GIN] … | <status> | … | <METHOD> "<path>"` line per
    /// request on stdout and logrus lines on stderr, including `[auth-middleware] UserId: … deviceId: <id> …` for
    /// every request with a user token (rmfakecloud v0.0.32 `internal/app`). Used by the end-to-end read-only proof (F4).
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
        let _ = self.engine.remove(&self.container).await;
        self.stopped = true;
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
        let reply = reqwest::get(format!("{}/b", server.uri())).await.unwrap();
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
        let reply = reqwest::get(format!("http://{addr}/")).await.unwrap();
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
