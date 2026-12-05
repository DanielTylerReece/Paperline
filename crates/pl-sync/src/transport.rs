// SPDX-License-Identifier: AGPL-3.0-or-later
// Derived from: rmapi transport/transport.go:126-224 and api/sync15/blobstorage.go (AGPL-3.0).
//! The read-only transport (spec §5.3, with the M1 deviation: `Transport` has no write methods
//! until M3). `HttpTransport` verifies everything it returns (spec §6.2 step 5): CRC-32C against
//! `x-goog-hash` when present, `sha256 == name` for file blobs, `Index::parse_verified` for indexes.
//! A failed verification, a short read or a dropped connection is retried once; a 401 triggers
//! one token refresh and one retry.

mod cpu;
#[cfg(any(test, feature = "fake"))]
mod fake;
#[cfg(test)]
mod tests;
pub(crate) mod verify;

use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use bytes::Bytes;
use pl_format::ids::Hash;
use pl_secrets::secret::Secret;
use pl_secrets::store::BoxFuture;
use pl_store::blobs::{BlobCache, BlobWriter};
use pl_store::error::StoreError;
use url::Url;

pub use cpu::CpuHandoff;
#[cfg(any(test, feature = "fake"))]
pub use fake::{FakeFault, FakeRequest, FakeTransport};

use crate::error::SyncError;
use crate::http::{Http, HttpBody, HttpReply};
use crate::server::ServerKind;

/// `rm-filename` of the root index (R2 §3.1).
pub(crate) const ROOT_FILENAME: &str = "root.docSchema";
/// Root pointer JSON limit.
const MAX_ROOT_JSON: u64 = 64 << 10;
/// Indexes read whole (index ≤ 64 MiB, index Global Constraints).
const MAX_INDEX_BLOB: u64 = 64 << 20;
/// `.metadata` and `.content` read whole: pl-format parses at most 16 MiB of JSON (A6 `MAX_JSON_BYTES`, which is
/// crate-private there), so 16 reads in flight stay near 256 MiB instead of 1 GiB.
const MAX_JSON_BLOB: u64 = 16 << 20;
/// Streamed payload limit (blob ≤ 2 GiB).
const MAX_PAYLOAD: u64 = 2 << 30;

/// The root pointer (R2 §3.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RootPointer {
    /// Current root index; `None` on an empty account.
    pub hash: Option<Hash>,
    /// Opaque server generation; never compared across servers.
    pub generation: i64,
    /// `schemaVersion` as reported (rmfakecloud always says 3).
    pub schema: u8,
}

/// Bytes that passed verification.
#[derive(Clone)]
pub struct VerifiedBlob {
    /// The name they were fetched by.
    pub hash: Hash,
    /// The verified bytes.
    pub bytes: Bytes,
}

/// How a blob is verified.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlobKind {
    /// `sha256(bytes) == name`.
    File,
    /// `Index::parse_verified` (v3 hash-of-hashes or sha256, R2 §3.4; sha256 only for a v4-headed index on a
    /// server reporting schema ≥ 4 or on the official cloud).
    Index,
}

/// Reads from a sync server. No write methods in M1.
pub trait Transport: Send + Sync {
    /// `GET /sync/v4/root`, always fresh.
    fn get_root(&self) -> BoxFuture<'_, Result<RootPointer, SyncError>>;
    /// A whole blob, verified: an index (≤ 64 MiB) or a `.metadata`/`.content` (`File`, ≤ 16 MiB).
    fn get_blob<'a>(
        &'a self,
        hash: &'a Hash,
        rm_filename: &'a str,
        kind: BlobKind,
    ) -> BoxFuture<'a, Result<VerifiedBlob, SyncError>>;
    /// [`Transport::get_blob`] with the caller's own limit as well: a body over `max_len` bytes is `TooLarge`, and
    /// the read stops as soon as the body passes it (a declared length over it is refused before the body is read).
    /// A cap above the kind's limit does not raise that limit. The mirror passes a document index's weight (B4).
    fn get_blob_capped<'a>(
        &'a self,
        hash: &'a Hash,
        rm_filename: &'a str,
        kind: BlobKind,
        max_len: u64,
    ) -> BoxFuture<'a, Result<VerifiedBlob, SyncError>>;
    /// A payload streamed into `cache`, verified; returns bytes written (0 when already cached).
    fn get_blob_to_cache<'a>(
        &'a self,
        hash: &'a Hash,
        rm_filename: &'a str,
        cache: &'a BlobCache,
    ) -> BoxFuture<'a, Result<u64, SyncError>>;
}

/// Where `HttpTransport` gets its bearer (B3 implements it for `Auth`).
pub(crate) trait TokenSource: Send + Sync {
    /// The current user token (refreshed proactively by the implementation).
    fn bearer(&self) -> BoxFuture<'_, Result<Secret, SyncError>>;
    /// A refreshed token after a 401.
    fn refresh(&self) -> BoxFuture<'_, Result<Secret, SyncError>>;
}

/// The real transport over [`Http`].
pub struct HttpTransport {
    http: Arc<Http>,
    server: ServerKind,
    tokens: Arc<dyn TokenSource>,
    cpu: CpuHandoff,
    /// A v4-headed index must carry its SHA-256 name: the official cloud, or a root that reported
    /// `schemaVersion` ≥ 4 (set by every `root_once`; A5 binding note).
    strict_v4: AtomicBool,
}

/// Failures worth one more attempt: verification, short reads, dropped connections.
pub(crate) fn retryable(error: &SyncError) -> bool {
    matches!(
        error,
        SyncError::HashMismatch | SyncError::CrcMismatch | SyncError::Network
    )
}

/// Runs `attempt`, and once more if the first result is [`retryable`].
pub(crate) async fn retry_once<T, F, Fut>(mut attempt: F) -> Result<T, SyncError>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<T, SyncError>>,
{
    match attempt().await {
        Err(error) if retryable(&error) => attempt().await,
        other => other,
    }
}

/// Installs a streamed payload (last hash bytes, fsync, rename): the job `stream_once` runs on tokio's blocking
/// pool. Its own never-inlined function, so the `transport_get_blob_to_cache` bench can collect it on that thread
/// (`worker:`); `BlobWriter::commit` is inlined into its caller in bench builds and has no symbol of its own.
#[inline(never)]
fn commit_blob(writer: BlobWriter) -> Result<(), StoreError> {
    writer.commit()
}

fn blob_url(server: &ServerKind, hash: &Hash) -> Result<Url, SyncError> {
    server.sync_url(&format!("sync/v3/files/{}", hash.to_hex()))
}

impl HttpTransport {
    /// The transport with any bearer source; [`HttpTransport::new`] passes its `Auth`.
    pub(crate) fn with_tokens(
        http: Arc<Http>,
        server: ServerKind,
        tokens: Arc<dyn TokenSource>,
    ) -> HttpTransport {
        let strict_v4 = AtomicBool::new(!server.is_rmfakecloud());
        HttpTransport {
            http,
            server,
            tokens,
            cpu: CpuHandoff::inline(),
            strict_v4,
        }
    }

    /// Runs whole-blob verification on `cpu` instead of the calling task (CR-B3).
    pub fn with_cpu(mut self, cpu: CpuHandoff) -> HttpTransport {
        self.cpu = cpu;
        self
    }

    /// Sends with the current bearer; on a 401, one token refresh and one more send (spec §6.1 step 5). A second
    /// 401 is `Unauthorized`. `status` reads a reply's status; the 401 reply is dropped before the second send.
    async fn with_bearer<T, F, Fut>(
        &self,
        send: F,
        status: impl Fn(&T) -> u16,
    ) -> Result<T, SyncError>
    where
        F: Fn(Secret) -> Fut,
        Fut: Future<Output = Result<T, SyncError>>,
    {
        let first = send(self.tokens.bearer().await?).await?;
        if status(&first) != 401 {
            return Ok(first);
        }
        drop(first);
        let second = send(self.tokens.refresh().await?).await?;
        if status(&second) == 401 {
            Err(SyncError::Unauthorized)
        } else {
            Ok(second)
        }
    }

    async fn authed_get(
        &self,
        url: &Url,
        headers: &[(&str, &str)],
        max: u64,
    ) -> Result<HttpReply, SyncError> {
        let send =
            |token: Secret| async move { self.http.get(url, Some(&token), headers, max).await };
        self.with_bearer(send, |reply: &HttpReply| reply.status)
            .await
    }

    async fn authed_stream(
        &self,
        url: &Url,
        headers: &[(&str, &str)],
    ) -> Result<HttpBody, SyncError> {
        let send = |token: Secret| async move { self.http.get_stream(url, &token, headers).await };
        self.with_bearer(send, HttpBody::status).await
    }

    async fn root_once(&self) -> Result<RootPointer, SyncError> {
        let url = self.server.sync_url("sync/v4/root")?;
        let reply = self.authed_get(&url, &[], MAX_ROOT_JSON).await?;
        if reply.status != 200 {
            return Err(SyncError::from_status(reply.status, reply.retry_after_s));
        }
        if let Some(header) = reply.goog_hash.as_deref()
            && !pl_format::index::check_crc32c_header(header, &reply.body)
        {
            return Err(SyncError::CrcMismatch);
        }
        let pointer = verify::parse_root(&reply.body)?;
        // For the official cloud's manual checklist (B8): ids and numbers, and `deletedImmutableAction` read
        // only when debug logging is on (the fields are evaluated only then).
        tracing::debug!(
            schema = pointer.schema,
            generation = pointer.generation,
            empty = pointer.hash.is_none(),
            deleted_immutable_action = ?verify::deleted_immutable_action(&reply.body),
            "root pointer"
        );
        self.strict_v4.store(
            pointer.schema >= 4 || !self.server.is_rmfakecloud(),
            Ordering::SeqCst,
        );
        Ok(pointer)
    }

    /// One verified blob of at most `cap` bytes and the kind's limit.
    async fn blob_once(
        &self,
        hash: &Hash,
        rm_filename: &str,
        kind: BlobKind,
        cap: u64,
    ) -> Result<VerifiedBlob, SyncError> {
        let url = blob_url(&self.server, hash)?;
        let max = match kind {
            BlobKind::Index => MAX_INDEX_BLOB,
            BlobKind::File => MAX_JSON_BLOB,
        }
        .min(cap);
        let reply = self
            .authed_get(&url, &[("rm-filename", rm_filename)], max)
            .await?;
        if reply.status != 200 {
            return Err(SyncError::from_status(reply.status, reply.retry_after_s));
        }
        let (claimed, bytes, goog) = (*hash, reply.body, reply.goog_hash);
        let checked = bytes.clone();
        let strict_v4 = self.strict_v4.load(Ordering::SeqCst);
        self.cpu
            .run(move || verify::verify(&claimed, kind, &checked, goog.as_deref(), strict_v4))
            .await??;
        Ok(VerifiedBlob {
            hash: claimed,
            bytes,
        })
    }

    async fn stream_once(
        &self,
        hash: &Hash,
        rm_filename: &str,
        cache: &BlobCache,
    ) -> Result<u64, SyncError> {
        let url = blob_url(&self.server, hash)?;
        let mut body = self
            .authed_stream(&url, &[("rm-filename", rm_filename)])
            .await?;
        if body.status() != 200 {
            return Err(SyncError::from_status(body.status(), body.retry_after_s()));
        }
        if body.content_length().is_some_and(|n| n > MAX_PAYLOAD) {
            return Err(SyncError::TooLarge);
        }
        let goog = body.goog_hash().map(str::to_owned);
        let mut writer = cache.put_stream(hash)?;
        let mut crc = 0u32;
        let mut total = 0u64;
        let mut stall = self.http.stall_guard();
        while let Some(chunk) = body.chunk().await? {
            total += chunk.len() as u64;
            if total > MAX_PAYLOAD {
                return Err(SyncError::TooLarge);
            }
            stall.feed(chunk.len())?;
            crc = crc32c::crc32c_append(crc, &chunk);
            // Known cost: the buffered write (and its flushes) and the chunk's SHA-256 run on this runtime worker;
            // each is short and overlaps the network.
            writer.write(&chunk)?;
        }
        if let Some(header) = goog.as_deref()
            && !verify::crc_matches(header, crc)
        {
            return Err(SyncError::CrcMismatch);
        }
        // commit hashes the last bytes, fsyncs and renames: blocking I/O, so off the async workers.
        let committed = tokio::task::spawn_blocking(move || commit_blob(writer))
            .await
            .map_err(|_| {
                SyncError::Store(StoreError::Corrupt("the blob commit task did not finish"))
            })?;
        committed.map_err(|error| match error {
            StoreError::HashMismatch => SyncError::HashMismatch,
            other => SyncError::Store(other),
        })?;
        Ok(total)
    }
}

impl HttpTransport {
    /// The transport for `server`, authorised by `auth` (every refresh goes through its one mutex). Whole-blob
    /// verification runs on the calling task until [`HttpTransport::with_cpu`] hands it to a pool (the engine
    /// passes the bridge's interactive pool, CA19).
    pub fn new(http: Arc<Http>, server: ServerKind, auth: Arc<crate::auth::Auth>) -> HttpTransport {
        HttpTransport::with_tokens(http, server, auth)
    }
}

impl TokenSource for crate::auth::Auth {
    fn bearer(&self) -> BoxFuture<'_, Result<Secret, SyncError>> {
        Box::pin(self.user_token())
    }

    fn refresh(&self) -> BoxFuture<'_, Result<Secret, SyncError>> {
        Box::pin(self.on_unauthorized())
    }
}

impl Transport for HttpTransport {
    fn get_root(&self) -> BoxFuture<'_, Result<RootPointer, SyncError>> {
        Box::pin(retry_once(|| self.root_once()))
    }

    fn get_blob<'a>(
        &'a self,
        hash: &'a Hash,
        rm_filename: &'a str,
        kind: BlobKind,
    ) -> BoxFuture<'a, Result<VerifiedBlob, SyncError>> {
        Box::pin(retry_once(move || {
            self.blob_once(hash, rm_filename, kind, u64::MAX)
        }))
    }

    fn get_blob_capped<'a>(
        &'a self,
        hash: &'a Hash,
        rm_filename: &'a str,
        kind: BlobKind,
        max_len: u64,
    ) -> BoxFuture<'a, Result<VerifiedBlob, SyncError>> {
        Box::pin(retry_once(move || {
            self.blob_once(hash, rm_filename, kind, max_len)
        }))
    }

    fn get_blob_to_cache<'a>(
        &'a self,
        hash: &'a Hash,
        rm_filename: &'a str,
        cache: &'a BlobCache,
    ) -> BoxFuture<'a, Result<u64, SyncError>> {
        Box::pin(async move {
            if cache.contains(hash) {
                return Ok(0);
            }
            retry_once(|| self.stream_once(hash, rm_filename, cache)).await
        })
    }
}
