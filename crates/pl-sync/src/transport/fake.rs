// SPDX-License-Identifier: AGPL-3.0-or-later
//! An in-memory sync server for tests and benches (feature `fake`): a blob map, a root pointer,
//! per-blob faults, scripted root faults and a request log. It verifies exactly like
//! `HttpTransport` (same `verify` code) but never retries, so a test sees one failure per bad blob. A 401 is
//! `Unauthorized`, which is what `HttpTransport` returns once its one token refresh is answered 401 again.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use bytes::Bytes;
use pl_format::fixtures::{self, FixtureDoc};
use pl_format::ids::Hash;
use pl_format::index::Schema;
use pl_secrets::store::BoxFuture;
use pl_store::blobs::BlobCache;

use super::{BlobKind, RootPointer, Transport, VerifiedBlob, verify};
use crate::error::SyncError;

/// A fault on one blob (holds until replaced) or on one root request (`fail_next_root`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FakeFault {
    /// Serve the bytes with one bit flipped (a blob: `HashMismatch`); a root: `CrcMismatch`.
    WrongBytes,
    /// Answer 404.
    Missing,
    /// Answer this status: 401 is `Unauthorized`, 429 is `TooManyRequests` without a `Retry-After`.
    Status(u16),
    /// Answer 429 with this `Retry-After` in seconds (as the transport would clamp it).
    TooManyRequests(Option<u32>),
}

/// The error `HttpTransport` returns for an unexpected status: a 401 is `Unauthorized` (its one refresh was
/// refused too), anything else as `SyncError::from_status`.
fn status_error(status: u16) -> SyncError {
    if status == 401 {
        SyncError::Unauthorized
    } else {
        SyncError::from_status(status, None)
    }
}

/// One blob request counted in flight from `enter` until dropped, so a cancelled request is uncounted too.
struct InFlight<'a>(&'a AtomicU32);

impl<'a> InFlight<'a> {
    fn enter(in_flight: &'a AtomicU32, peak: &AtomicU32) -> InFlight<'a> {
        let now = in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        peak.fetch_max(now, Ordering::SeqCst);
        InFlight(in_flight)
    }
}

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// One request the fake answered (`hash: None` = the root pointer).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeRequest {
    /// Blob requested, or `None` for `get_root`.
    pub hash: Option<Hash>,
    /// The `rm-filename` sent (empty for the root pointer).
    pub rm_filename: String,
}

struct State {
    root: RootPointer,
    blobs: HashMap<Hash, Bytes>,
    faults: HashMap<Hash, FakeFault>,
    root_faults: VecDeque<FakeFault>,
    log: Vec<FakeRequest>,
}

/// The fake server.
pub struct FakeTransport {
    state: Mutex<State>,
    latency: Duration,
    in_flight: AtomicU32,
    peak: AtomicU32,
}

impl Default for FakeTransport {
    fn default() -> FakeTransport {
        FakeTransport::new()
    }
}

impl FakeTransport {
    /// An empty account (generation 0, no hash, schema 3).
    pub fn new() -> FakeTransport {
        let root = RootPointer {
            hash: None,
            generation: 0,
            schema: 3,
        };
        let state = State {
            root,
            blobs: HashMap::new(),
            faults: HashMap::new(),
            root_faults: VecDeque::new(),
            log: Vec::new(),
        };
        FakeTransport {
            state: Mutex::new(state),
            latency: Duration::ZERO,
            in_flight: AtomicU32::new(0),
            peak: AtomicU32::new(0),
        }
    }

    /// Every blob request waits this long (concurrency tests).
    pub fn with_latency(mut self, latency: Duration) -> FakeTransport {
        self.latency = latency;
        self
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Stores every file, every document index and the root index of `docs`, and points the root
    /// at it with the next generation (schema 3 for V3, 4 for V4). Returns the root hash.
    pub fn install(&self, docs: &[FixtureDoc], schema: Schema) -> Hash {
        let mut entries = Vec::with_capacity(docs.len());
        for doc in docs {
            for (_, bytes) in &doc.files {
                self.insert_blob(bytes.clone());
            }
            let (hash, bytes) = fixtures::doc_index(doc, schema);
            self.insert_named(hash, bytes);
            let files = u32::try_from(doc.files.len()).unwrap_or(u32::MAX);
            entries.push((
                doc.id,
                hash,
                files,
                doc.files.iter().map(|(_, b)| b.len() as u64).sum(),
            ));
        }
        let (root, bytes) = fixtures::root_index(&entries, schema);
        self.insert_named(root, bytes);
        let mut state = self.state();
        let generation = state.root.generation + 1;
        state.root = RootPointer {
            hash: Some(root),
            generation,
            schema: if schema == Schema::V4 { 4 } else { 3 },
        };
        root
    }

    /// Stores `bytes` under their SHA-256 and returns it.
    pub fn insert_blob(&self, bytes: Vec<u8>) -> Hash {
        let hash = Hash::of(&bytes);
        self.insert_named(hash, bytes);
        hash
    }

    /// Stores `bytes` under an arbitrary name (indexes, or deliberately wrong names).
    pub fn insert_named(&self, hash: Hash, bytes: Vec<u8>) {
        self.state().blobs.insert(hash, Bytes::from(bytes));
    }

    /// Replaces the root pointer.
    pub fn set_root(&self, root: RootPointer) {
        self.state().root = root;
    }

    /// The current root pointer.
    pub fn root(&self) -> RootPointer {
        self.state().root.clone()
    }

    /// Sets a fault on one blob.
    pub fn fault(&self, hash: Hash, fault: FakeFault) {
        self.state().faults.insert(hash, fault);
    }

    /// Removes a blob's fault.
    pub fn clear_fault(&self, hash: &Hash) {
        self.state().faults.remove(hash);
    }

    /// The next `get_root` calls answer these statuses, in order (as `FakeFault::Status`).
    pub fn fail_next_roots(&self, statuses: &[u16]) {
        self.state()
            .root_faults
            .extend(statuses.iter().map(|status| FakeFault::Status(*status)));
    }

    /// The next `get_root` call not already scripted answers `fault`: a 429 with its `Retry-After`, a status, a
    /// 404 (`Missing`) or bytes that fail the transfer checksum (`WrongBytes`).
    pub fn fail_next_root(&self, fault: FakeFault) {
        self.state().root_faults.push_back(fault);
    }

    /// Requests answered so far.
    pub fn requests(&self) -> Vec<FakeRequest> {
        self.state().log.clone()
    }

    /// Forgets the request log.
    pub fn clear_requests(&self) {
        self.state().log.clear();
    }

    /// Most blob requests in flight at once so far.
    pub fn peak_in_flight(&self) -> u32 {
        self.peak.load(Ordering::SeqCst)
    }

    /// A logged request for a blob of at most `cap` bytes (longer: `TooLarge`, as `HttpTransport` reports it).
    async fn serve(
        &self,
        hash: &Hash,
        rm_filename: &str,
        kind: BlobKind,
        cap: u64,
    ) -> Result<VerifiedBlob, SyncError> {
        {
            // Counted while it waits; the guard also uncounts a request cancelled during the wait.
            let _in_flight = InFlight::enter(&self.in_flight, &self.peak);
            if !self.latency.is_zero() {
                tokio::time::sleep(self.latency).await;
            }
        }
        let (fault, stored, strict_v4) = {
            let mut state = self.state();
            state.log.push(FakeRequest {
                hash: Some(*hash),
                rm_filename: rm_filename.to_owned(),
            });
            (
                state.faults.get(hash).copied(),
                state.blobs.get(hash).cloned(),
                state.root.schema >= 4,
            )
        };
        let bytes = match (fault, stored) {
            (Some(FakeFault::Missing), _) | (None, None) | (Some(FakeFault::WrongBytes), None) => {
                return Err(SyncError::Status(404));
            }
            (Some(FakeFault::Status(status)), _) => return Err(status_error(status)),
            (Some(FakeFault::TooManyRequests(retry_after_s)), _) => {
                return Err(SyncError::TooManyRequests { retry_after_s });
            }
            (Some(FakeFault::WrongBytes), Some(bytes)) => {
                let mut flipped = bytes.to_vec();
                if let Some(first) = flipped.first_mut() {
                    *first ^= 0x01;
                }
                Bytes::from(flipped)
            }
            (None, Some(bytes)) => bytes,
        };
        if bytes.len() as u64 > cap {
            return Err(SyncError::TooLarge);
        }
        verify::verify(hash, kind, &bytes, None, strict_v4)?;
        Ok(VerifiedBlob { hash: *hash, bytes })
    }
}

impl Transport for FakeTransport {
    fn get_root(&self) -> BoxFuture<'_, Result<RootPointer, SyncError>> {
        Box::pin(async move {
            let mut state = self.state();
            state.log.push(FakeRequest {
                hash: None,
                rm_filename: String::new(),
            });
            match state.root_faults.pop_front() {
                None => Ok(state.root.clone()),
                Some(FakeFault::Status(status)) => Err(status_error(status)),
                Some(FakeFault::TooManyRequests(retry_after_s)) => {
                    Err(SyncError::TooManyRequests { retry_after_s })
                }
                Some(FakeFault::Missing) => Err(SyncError::Status(404)),
                Some(FakeFault::WrongBytes) => Err(SyncError::CrcMismatch),
            }
        })
    }

    fn get_blob<'a>(
        &'a self,
        hash: &'a Hash,
        rm_filename: &'a str,
        kind: BlobKind,
    ) -> BoxFuture<'a, Result<VerifiedBlob, SyncError>> {
        Box::pin(self.serve(hash, rm_filename, kind, u64::MAX))
    }

    fn get_blob_capped<'a>(
        &'a self,
        hash: &'a Hash,
        rm_filename: &'a str,
        kind: BlobKind,
        max_len: u64,
    ) -> BoxFuture<'a, Result<VerifiedBlob, SyncError>> {
        Box::pin(self.serve(hash, rm_filename, kind, max_len))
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
            let blob = self
                .serve(hash, rm_filename, BlobKind::File, u64::MAX)
                .await?;
            cache.put_verified(hash, &blob.bytes)?;
            Ok(blob.bytes.len() as u64)
        })
    }
}
