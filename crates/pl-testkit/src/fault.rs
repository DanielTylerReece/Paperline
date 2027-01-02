// SPDX-License-Identifier: AGPL-3.0-or-later
//! A fault-injecting HTTP/1.1 proxy between a client under test and a test server (spec §15.5).
//! Plain HTTP on 127.0.0.1. It forwards every method (it is test support, never in a product
//! build), answers a websocket upgrade with 501 (notifications are tested without it) and
//! applies the faults it was given. Blob faults hold for every request to that blob, so a
//! client's single retry also fails; `Status` and `DropConnection` count down.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use pl_format::ids::Hash;
use url::Url;

/// One injected fault.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fault {
    /// Answer `GET /sync/v3/files/<hash>` with only the first `keep` bytes (a well-formed, shorter body).
    TruncateBlob {
        /// Blob to truncate.
        hash: Hash,
        /// Bytes kept.
        keep: usize,
    },
    /// Flip the lowest bit of the byte at `len / 2` of that blob.
    CorruptBlob {
        /// Blob to corrupt.
        hash: Hash,
    },
    /// Answer the next `times` requests whose path starts with `path_prefix` with `status` and no body.
    Status {
        /// Path prefix, e.g. `/sync/v4/root`.
        path_prefix: String,
        /// Status to answer.
        status: u16,
        /// How many requests.
        times: u32,
    },
    /// Close the connection without an answer for the next `times` matching requests.
    DropConnection {
        /// Path prefix.
        path_prefix: String,
        /// How many requests.
        times: u32,
    },
}

/// The running proxy; dropping it stops it and closes every connection it has open.
pub struct FaultProxy {
    addr: SocketAddr,
    fired: Arc<AtomicU32>,
    task: tokio::task::JoinHandle<()>,
}

struct Shared {
    upstream: Url,
    client: reqwest::Client,
    faults: Mutex<Vec<Fault>>,
    fired: Arc<AtomicU32>,
}

/// The service error that makes hyper close the connection without a response.
#[derive(Debug)]
struct Dropped;

impl std::fmt::Display for Dropped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("connection dropped by FaultProxy")
    }
}

impl std::error::Error for Dropped {}

enum Action {
    Pass,
    Status(u16),
    Drop,
    Truncate(usize),
    Corrupt,
}

/// Largest request or response body the proxy holds; a larger one drops the connection. Synthetic
/// test blobs are far smaller, so this only bounds memory.
const MAX_BODY: usize = 256 << 20;

/// Request headers never forwarded (hop-by-hop, or set by the forwarding client itself).
const NOT_FORWARDED: [&str; 9] = [
    "host",
    "connection",
    "content-length",
    "transfer-encoding",
    "upgrade",
    "keep-alive",
    "proxy-connection",
    "te",
    "trailer",
];

impl FaultProxy {
    /// Starts the proxy on `127.0.0.1:0` in front of `upstream`. Panics if it cannot bind, and
    /// refuses (panics on) an upstream that is not plain `http` to a loopback IP literal: the proxy
    /// forwards every method, so it may only ever front a server the test started (test support:
    /// a test cannot continue without it).
    pub async fn start(upstream: &Url, faults: Vec<Fault>) -> FaultProxy {
        // The address half of the seeding guard; its error text speaks of seeding, so it is not quoted.
        if crate::seed::guard::check_loopback(upstream).is_err() {
            panic!(
                "FaultProxy: upstream must be plain http to a loopback IP literal, with no userinfo, query or fragment \
                 (the proxy forwards every method, so it fronts only a server the test started)"
            );
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("FaultProxy: bind 127.0.0.1:0");
        let addr = listener.local_addr().expect("FaultProxy: local address");
        let fired = Arc::new(AtomicU32::new(0));
        let client = crate::cloud::http_client().expect("FaultProxy: HTTP client");
        let shared = Arc::new(Shared {
            upstream: upstream.clone(),
            client,
            faults: Mutex::new(faults),
            fired: fired.clone(),
        });
        let task = tokio::spawn(async move {
            // Connection tasks live in a set owned by this task: aborting it (`Drop`) drops the
            // set, which aborts every connection, so no pooled keep-alive connection outlives
            // the proxy.
            let mut connections = tokio::task::JoinSet::new();
            loop {
                while connections.try_join_next().is_some() {}
                let Ok((stream, _)) = listener.accept().await else {
                    // A lasting accept error (out of file descriptors) must not spin a core.
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                    continue;
                };
                let shared = shared.clone();
                connections.spawn(async move {
                    let service = hyper::service::service_fn(move |incoming| {
                        handle(shared.clone(), incoming)
                    });
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(hyper_util::rt::TokioIo::new(stream), service)
                        .await;
                });
            }
        });
        FaultProxy { addr, fired, task }
    }

    /// `http://127.0.0.1:<port>/`.
    pub fn url(&self) -> Url {
        Url::parse(&format!("http://{}/", self.addr)).expect("FaultProxy: own URL")
    }

    /// How many requests a fault was applied to so far.
    pub fn fired(&self) -> u32 {
        self.fired.load(Ordering::SeqCst)
    }
}

impl Drop for FaultProxy {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn blob_path(hash: &Hash) -> String {
    format!("/sync/v3/files/{}", hash.to_hex())
}

fn choose(faults: &mut [Fault], path: &str) -> Action {
    for fault in faults.iter_mut() {
        match fault {
            Fault::Status {
                path_prefix,
                status,
                times,
            } if *times > 0 && path.starts_with(path_prefix.as_str()) => {
                *times -= 1;
                return Action::Status(*status);
            }
            Fault::DropConnection { path_prefix, times }
                if *times > 0 && path.starts_with(path_prefix.as_str()) =>
            {
                *times -= 1;
                return Action::Drop;
            }
            Fault::TruncateBlob { hash, keep } if path == blob_path(hash) => {
                return Action::Truncate(*keep);
            }
            Fault::CorruptBlob { hash } if path == blob_path(hash) => return Action::Corrupt,
            _ => {}
        }
    }
    Action::Pass
}

fn empty(status: u16) -> hyper::Response<Full<Bytes>> {
    let mut reply = hyper::Response::new(Full::new(Bytes::new()));
    *reply.status_mut() =
        hyper::StatusCode::from_u16(status).unwrap_or(hyper::StatusCode::INTERNAL_SERVER_ERROR);
    reply
}

async fn handle(
    shared: Arc<Shared>,
    incoming: hyper::Request<hyper::body::Incoming>,
) -> Result<hyper::Response<Full<Bytes>>, Dropped> {
    if incoming.headers().contains_key(hyper::header::UPGRADE) {
        return Ok(empty(501));
    }
    let path = incoming.uri().path().to_owned();
    let action = {
        let mut faults = shared.faults.lock().map_err(|_| Dropped)?;
        choose(&mut faults, &path)
    };
    match action {
        Action::Status(status) => {
            shared.fired.fetch_add(1, Ordering::SeqCst);
            return Ok(empty(status));
        }
        Action::Drop => {
            shared.fired.fetch_add(1, Ordering::SeqCst);
            return Err(Dropped);
        }
        Action::Pass | Action::Truncate(_) | Action::Corrupt => {}
    }
    let (parts, body) = incoming.into_parts();
    let body = http_body_util::Limited::new(body, MAX_BODY)
        .collect()
        .await
        .map_err(|_| Dropped)?
        .to_bytes();
    let mut target = shared.upstream.clone();
    target.set_path(&path);
    target.set_query(parts.uri.query());
    let method =
        reqwest::Method::from_bytes(parts.method.as_str().as_bytes()).map_err(|_| Dropped)?;
    let mut builder = shared.client.request(method, target.as_str());
    for (name, value) in &parts.headers {
        if !NOT_FORWARDED.contains(&name.as_str()) {
            builder = builder.header(name.as_str(), value.as_bytes());
        }
    }
    let reply = builder
        .body(body.to_vec())
        .send()
        .await
        .map_err(|_| Dropped)?;
    let status = reply.status().as_u16();
    let headers = reply.headers().clone();
    let mut bytes = crate::cloud::read_body(reply, MAX_BODY)
        .await
        .map_err(|_| Dropped)?;
    match action {
        Action::Truncate(keep) => {
            shared.fired.fetch_add(1, Ordering::SeqCst);
            bytes.truncate(keep);
        }
        Action::Corrupt => {
            shared.fired.fetch_add(1, Ordering::SeqCst);
            let middle = bytes.len() / 2;
            if let Some(byte) = bytes.get_mut(middle) {
                *byte ^= 0x01;
            }
        }
        Action::Pass | Action::Status(_) | Action::Drop => {}
    }
    let mut out = hyper::Response::builder().status(status);
    for (name, value) in headers.iter() {
        if !NOT_FORWARDED.contains(&name.as_str()) {
            out = out.header(name.as_str(), value.as_bytes());
        }
    }
    out.body(Full::new(Bytes::from(bytes))).map_err(|_| Dropped)
}
