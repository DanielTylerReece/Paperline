// SPDX-License-Identifier: AGPL-3.0-or-later
//! The sync engine pl_bridge drives (spec §5.3, §5.5, §6). `SyncEngine::start` spawns one task
//! on the bridge's 2-thread tokio runtime; `SyncHandle` methods only enqueue (O(1), never block);
//! state reaches the GUI as an `arc-swap` status snapshot plus a bounded event channel.
//!
//! **Lifetime.** The engine runs until [`SyncHandle::shutdown`] or until every `SyncHandle` clone is
//! dropped (the command queue then closes). Either way it stops the notification socket, cancels every
//! job and closes the account's catalogue, so a new engine on the same data can open it (`StoreHandle`
//! allows one open per catalogue; a new engine waits up to 10 s for the old handles to go).
//!
//! **Proxies.** [`SyncEngine::start`] builds the product HTTP client, which honours the system proxy
//! environment (`http.rs`, "Proxies"); tests and benches use `SyncEngine::start_without_proxy`
//! (feature `fake`), so they reach only the 127.0.0.1 servers they started.

mod account;
mod run;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};

use arc_swap::{ArcSwap, ArcSwapOption};
use pl_format::ids::{DocId, PageId};
use pl_secrets::store::SecretStore;
use pl_store::blobs::BlobCache;
use pl_store::catalogue::StoreHandle;
use pl_store::paths::{AccountPaths, Paths};
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::auth::AccountInfo;
use crate::error::SyncError;
use crate::http::{Http, HttpConfig, MethodCounts};
use crate::mirror::{MirrorOutcome, VerifyReport};
use crate::notify::PollSchedule;
use crate::server::ServerKind;

/// Commands the GUI has sent and the engine has not read yet; a full queue drops the command.
const COMMAND_QUEUE: usize = 256;
/// Events the GUI has not read yet; a full channel drops the event (the snapshot stays authoritative).
const EVENT_QUEUE: usize = 256;

/// Starts the engine.
pub struct SyncEngine;

/// Everything the engine needs.
pub struct EngineConfig {
    /// The server.
    pub server: ServerKind,
    /// HTTP client settings.
    pub http: HttpConfig,
    /// Data, cache, state and config directories.
    pub paths: Paths,
    /// The keyring.
    pub secrets: Arc<dyn SecretStore>,
    /// Per-installation device id (S11).
    pub device_id: Uuid,
    /// Poll schedule.
    pub schedule: PollSchedule,
    /// The bridge's interactive rayon pool for parsing and hashing; `None` runs them inline (CR-B3).
    pub cpu: Option<Arc<rayon::ThreadPool>>,
}

/// The GUI's handle; every method is O(1). The engine stops when the last clone is dropped.
#[derive(Clone)]
pub struct SyncHandle {
    shared: Arc<Shared>,
    commands: mpsc::Sender<Command>,
    events: crossbeam_channel::Receiver<SyncEvent>,
}

/// What happened (hints; `SyncHandle::status` is authoritative).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncEvent {
    /// Paired, or the account behind the stored pairing: once per run, and again for each account the engine switches
    /// to (the device token names another account than the open library's), also when that account's library does not
    /// open, as for a pairing. The library shown (`SyncHandle::store`) is the new account's, or none, when it arrives.
    /// An account announced while its library did not open is not announced again when that library opens later: the
    /// library is then shown from the next `MirrorDone` or `Online`, or, for a sync 1.0 account (no poll follows), from
    /// the `Sync10Refused` sent once it is open. An adopted (no account file) or switched-to sync
    /// 1.0 account is reported too, with `Sync10Refused` after it; a pairing answers `PairFailed(Sync10)` instead, and
    /// with an account file the first poll refuses sync 1.0 before it compares accounts, so only `Sync10Refused` is
    /// sent (G187).
    Paired(AccountInfo),
    /// Pairing failed.
    PairFailed(PairError),
    /// Unpaired. With `delete_cache`, the account's data is gone already or goes as soon as nothing holds its
    /// catalogue any more (drop every `StoreHandle` on this event); a deletion that cannot complete shows
    /// `SyncNotice::CacheNotDeleted` and is finished by a later start. When it is reported the keyring holds no device
    /// token for this server. An unpair that comes while a pairing runs waits for that pairing's outcome (`Paired` or
    /// `PairFailed` comes first); a pairing asked for during an unpair starts after it (a newer code replaces one that
    /// waits). An unpair is recorded on disk when asked: if the engine stops before the keyring answers, the next
    /// start finishes it, before it polls or pairs, and reports `Unpaired` (or `UnpairFailed`) then.
    Unpaired,
    /// Unpairing did not happen: the keyring refused to delete the device token, so the engine is still paired
    /// (`SyncNotice::UnpairFailed`) and the request is cancelled. (A keyring delete that ended without an answer, a
    /// bug, is reported the same way but stays recorded for the next start.)
    UnpairFailed,
    /// Another device synced (a mirror follows).
    RemoteChanged,
    /// A poll finished.
    MirrorDone(MirrorOutcome),
    /// The server became unreachable.
    Offline,
    /// It is reachable again.
    Online,
    /// The device token no longer works: re-pair.
    AuthNeeded {
        /// Explain the unset `JWT_SECRET_KEY` cause (rmfakecloud, after this account worked).
        after_restart_hint: bool,
    },
    /// The account is on sync 1.0; nothing is synced. An account the engine adopts (no account file) or switches to is
    /// announced with `Paired` first; a refusal a poll, a verify or a download meets is not (G187).
    Sync10Refused,
    /// The requested payload files are cached.
    PayloadReady(DocId),
    /// A payload download failed (the document's state says why).
    PayloadFailed(DocId),
    /// "Verify library" finished.
    Verified(VerifyReport),
    /// "Verify library" ended without a report: no account that can sync, a pairing in progress, a failure (the
    /// status says which), or the device token named another account (the engine switched to it).
    VerifyFailed,
    /// The published status changed (read it again with `SyncHandle::status`). One per engine step that changed it
    /// (a command, a finished job, a notification, a timer, the startup, the shutdown), sent at the end of the step,
    /// after the step's other events: `Offline, Progress`; `Online, Paired(..), MirrorDone(..), Progress`. None for a
    /// step that changed nothing. The engine's first publish counts as a change even when it equals the placeholder
    /// `SyncEngine::start` stores, so the GUI learns that the engine has answered. It covers changes no other event
    /// reports (whether the keyring holds a device token, `KeyringUnreadable`, `unpair_pending`, `ServerBusy`,
    /// `CacheNotDeleted`, local data that did not open) and `fetching` and `downloads`, which change at most every
    /// 100 ms (CR-B4). The status itself is stored before the events that report the same change.
    Progress,
}

/// Why pairing failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PairError {
    /// The code is not a valid one-time code (locally or per the server).
    CodeRejected,
    /// No connection.
    Unreachable,
    /// The certificate is not trusted.
    TlsUntrusted {
        /// SHA-256 of the server's certificate.
        fingerprint_sha256: String,
    },
    /// `/health` did not answer like rmfakecloud.
    NotRmFakeCloud,
    /// sync 1.0 account.
    Sync10,
    /// Another status (0 = no status).
    Other(u16),
}

/// The status the Sync card and the header show. `Debug` redacts `server_label` (a host name can be
/// private, spec §13.3), so a `?status` log field leaks nothing.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct SyncStatusSnapshot {
    /// The last poll reached the server.
    pub connected: bool,
    /// A device token is held for this server. False while `notice` is `KeyringUnreadable`: the keyring could not be
    /// read, so pairing is not known (the cached library stays open).
    pub paired: bool,
    /// Host and port, or "reMarkable cloud".
    pub server_label: String,
    /// Last successful poll (ms since the epoch).
    pub last_sync_ms: Option<i64>,
    /// `(documents done, documents to fetch)` while a mirror fetches.
    pub fetching: Option<(u32, u32)>,
    /// Payload downloads in progress: `(document, files done, files total)`.
    pub downloads: Vec<(DocId, u32, u32)>,
    /// The one notice to show, if any.
    pub notice: Option<SyncNotice>,
    /// An unpair was asked for (or recorded by an earlier run) and the keyring has not answered yet: the device is
    /// still paired and its library still shown, until `Unpaired` or `UnpairFailed`.
    pub unpair_pending: bool,
}

impl std::fmt::Debug for SyncStatusSnapshot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SyncStatusSnapshot")
            .field("connected", &self.connected)
            .field("paired", &self.paired)
            .field("server_label", &"<redacted>")
            .field("last_sync_ms", &self.last_sync_ms)
            .field("fetching", &self.fetching)
            .field("downloads", &self.downloads)
            .field("notice", &self.notice)
            .field("unpair_pending", &self.unpair_pending)
            .finish()
    }
}

/// A persistent notice. Several can apply at once; `SyncStatusSnapshot::notice` shows one, in this order:
/// `KeyringUnreadable` (without it the GUI cannot tell a paired computer from one that is not), then what stops syncing
/// (`LocalDataNewer`, `TlsUntrusted`, `Sync10`), then `RePairNeeded`, `UnpairFailed`, `UnpairRecordStuck`,
/// `CacheNotDeleted`, `LocalDataUnavailable`, `ServerBusy`, `EmptyAccount`. A notice another hides shows again once that
/// one clears.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncNotice {
    /// Three 403/429/5xx in a row: "Server busy, retrying".
    ServerBusy,
    /// The device token was refused: "Re-pair needed".
    RePairNeeded,
    /// sync 1.0 account.
    Sync10,
    /// "No documents yet: has your tablet synced to this server?" (ACC-03).
    EmptyAccount,
    /// "The server's certificate is not trusted" (empty fingerprint: the CA file is unusable) (CR-B4).
    TlsUntrusted {
        /// SHA-256 of the rejected certificate.
        fingerprint_sha256: String,
    },
    /// "The documents of the unpaired account could not be deleted yet": a deletion the user asked for has not
    /// completed after 10 s (something still holds the catalogue) or failed. It is retried while the engine runs and
    /// at every start, and the notice goes once it completes. Also shown when nothing named the account to delete (no
    /// account open or opening, no account file), until the next pairing.
    CacheNotDeleted,
    /// "Unpairing failed: the keyring did not delete the device token": still paired. Shown until the next successful
    /// poll, pairing or unpair.
    UnpairFailed,
    /// "The record of an unpair could not be cleared from this computer": `<data>/servers` refused to remove or
    /// rewrite it, so pairing is refused (the next start would otherwise unpair the new pairing). Goes once a pairing
    /// clears it.
    UnpairRecordStuck,
    /// "The library on this computer could not be opened": the account's catalogue failed to open (not a newer
    /// Paperline's, which is `LocalDataNewer`); opening is tried again with the next adoption.
    LocalDataUnavailable,
    /// Local data written by a newer Paperline (ACC-09) (CR-B4).
    LocalDataNewer {
        /// Schema on disk.
        found: u32,
        /// Highest schema this build reads.
        supported: u32,
    },
    /// "Keyring locked": the keyring could not be read (an unlock prompt dismissed or not answered, no Secret Service
    /// answering, a D-Bus error), so whether this computer is paired is not known. `SyncStatusSnapshot::paired` stays
    /// false and nothing is polled, but the cached library stays open: the GUI keeps showing it, with this notice,
    /// instead of first run. Sync now reads the keyring again, and so does a request that needs the device token
    /// (downloading a payload, a retry, a verify), which waits for that read's answer instead of reading the keyring
    /// itself; within 30 s of a failed read such a request fails at once instead (no unlock prompt for each one). The
    /// notice goes once a read answers, a pairing stores a device token or an unpair completes. It outranks every other
    /// notice.
    KeyringUnreadable,
}

pub(crate) enum Command {
    Pair(String),
    Unpair { delete_cache: bool },
    SyncNow,
    Focus,
    Fetch { doc: DocId, pages: Vec<PageId> },
    Retry(DocId),
    Verify,
    Schedule(PollSchedule),
    Shutdown,
}

/// The open account's local data, as the GUI reads it.
pub(crate) struct Local {
    pub(crate) store: StoreHandle,
    pub(crate) blobs: Arc<BlobCache>,
    pub(crate) paths: AccountPaths,
}

/// What the engine publishes and the handle reads. It holds no command sender: when the last
/// `SyncHandle` drops, the queue closes and the engine stops. Nor does it keep the HTTP client: its pooled
/// keep-alive connections close when the engine stops, and the request counts stay readable.
pub(crate) struct Shared {
    pub(crate) status: ArcSwap<SyncStatusSnapshot>,
    /// The engine's first publish has replaced the placeholder in `status` ([`SyncHandle::answered`], G21). Only the
    /// engine writes it, once, after storing that status (`Release`); the handle reads it with `Acquire`.
    pub(crate) answered: AtomicBool,
    pub(crate) local: ArcSwapOption<Local>,
    /// The engine's client while it runs.
    pub(crate) http: Weak<Http>,
    /// Its counts when the engine stopped.
    pub(crate) counts: ArcSwap<MethodCounts>,
    /// Commands are being dropped (the engine is stopped or wedged): logged once per run of drops.
    dropping: AtomicBool,
}

impl SyncEngine {
    /// Spawns the engine on `rt` and returns its handle. Waits on neither the network nor the disk; it
    /// builds the HTTP client (which reads the system's CA certificates), honouring the system proxy
    /// environment.
    pub fn start(rt: &tokio::runtime::Handle, cfg: EngineConfig) -> SyncHandle {
        let http = Http::new(&cfg.http);
        SyncEngine::launch(rt, cfg, http)
    }

    /// [`SyncEngine::start`] with an HTTP client that ignores the proxy environment
    /// (`Http::new_without_proxy`): what tests and benches use, so they reach only the 127.0.0.1 servers
    /// they started. Behind the `fake` feature, never in a product build.
    #[cfg(any(test, feature = "fake"))]
    pub fn start_without_proxy(rt: &tokio::runtime::Handle, cfg: EngineConfig) -> SyncHandle {
        let http = Http::new_without_proxy(&cfg.http);
        SyncEngine::launch(rt, cfg, http)
    }

    fn launch(
        rt: &tokio::runtime::Handle,
        cfg: EngineConfig,
        http: Result<Http, SyncError>,
    ) -> SyncHandle {
        let (commands, inbox) = mpsc::channel(COMMAND_QUEUE);
        let (events_tx, events) = crossbeam_channel::bounded(EVENT_QUEUE);
        let http = match http {
            Ok(http) => Some(Arc::new(http)),
            Err(error) => {
                tracing::error!(%error, "the HTTP client could not be built: the CA file is unusable");
                None
            }
        };
        let status = SyncStatusSnapshot {
            server_label: cfg.server.label(),
            ..SyncStatusSnapshot::default()
        };
        let shared = Arc::new(Shared {
            status: ArcSwap::from_pointee(status),
            answered: AtomicBool::new(false),
            local: ArcSwapOption::empty(),
            http: http.as_ref().map(Arc::downgrade).unwrap_or_default(),
            counts: ArcSwap::from_pointee(MethodCounts::default()),
            dropping: AtomicBool::new(false),
        });
        let engine = run::Engine::new(cfg, http, shared.clone(), events_tx, rt.clone());
        rt.spawn(engine.run(inbox));
        SyncHandle {
            shared,
            commands,
            events,
        }
    }
}

impl SyncHandle {
    fn send(&self, command: Command) {
        match self.commands.try_send(command) {
            Ok(()) => {
                if self.shared.dropping.load(Ordering::Relaxed) {
                    self.shared.dropping.store(false, Ordering::Relaxed);
                }
            }
            // One warning per run of drops, so a stopped engine never has the GUI thread logging in a loop.
            Err(_) if !self.shared.dropping.swap(true, Ordering::Relaxed) => {
                tracing::warn!("sync command dropped: the engine is stopped or its queue is full");
            }
            Err(_) => {}
        }
    }

    /// Pairs with a one-time code.
    pub fn pair(&self, code: String) {
        self.send(Command::Pair(code));
    }

    /// Unpairs; with `delete_cache` the account's catalogue and caches are deleted (ACC-05).
    pub fn unpair(&self, delete_cache: bool) {
        self.send(Command::Unpair { delete_cache });
    }

    /// Polls now.
    pub fn sync_now(&self) {
        self.send(Command::SyncNow);
    }

    /// A Paperline window gained focus (polls at most once per 30 s).
    pub fn window_focused(&self) {
        self.send(Command::Focus);
    }

    /// Downloads a document's payload, `pages_first` first (empty = everything).
    pub fn fetch_payload(&self, doc: DocId, pages_first: Vec<PageId>) {
        self.send(Command::Fetch {
            doc,
            pages: pages_first,
        });
    }

    /// Retries a document that failed to download.
    pub fn retry(&self, doc: DocId) {
        self.send(Command::Retry(doc));
    }

    /// Runs "Verify library" (ACC-07).
    pub fn verify_library(&self) {
        self.send(Command::Verify);
    }

    /// Changes the poll schedule.
    pub fn set_schedule(&self, s: PollSchedule) {
        self.send(Command::Schedule(s));
    }

    /// Stops the engine.
    pub fn shutdown(&self) {
        self.send(Command::Shutdown);
    }

    /// The event stream (bounded 256).
    pub fn events(&self) -> crossbeam_channel::Receiver<SyncEvent> {
        self.events.clone()
    }

    /// The current status (arc-swap load).
    pub fn status(&self) -> Arc<SyncStatusSnapshot> {
        self.shared.status.load_full()
    }

    /// Whether the engine has answered: its first publish has replaced the placeholder status [`SyncEngine::start`]
    /// stores (everything default but the server label), even when that publish has the same values (an unpaired
    /// engine). Once `true` it stays `true`. Read it before [`SyncHandle::status`]: after a `true`, `status` returns the
    /// engine's own status (that first publish or a later one), never the placeholder. The GUI holds a new engine's
    /// status back until then (E4's `EngineGate`, G21).
    pub fn answered(&self) -> bool {
        self.shared.answered.load(Ordering::Acquire)
    }

    /// The open account's catalogue; `None` until paired.
    pub fn store(&self) -> Option<StoreHandle> {
        self.shared
            .local
            .load_full()
            .map(|local| local.store.clone())
    }

    /// The open account's blob cache; `None` until paired.
    pub fn blobs(&self) -> Option<Arc<BlobCache>> {
        self.shared
            .local
            .load_full()
            .map(|local| local.blobs.clone())
    }

    /// The open account's file locations (index CA30); `None` until paired.
    pub fn account_paths(&self) -> Option<AccountPaths> {
        self.shared
            .local
            .load_full()
            .map(|local| local.paths.clone())
    }

    /// Requests sent so far, by kind (`other` is always 0); after the engine stopped, its final counts.
    pub fn transport_counts(&self) -> MethodCounts {
        match self.shared.http.upgrade() {
            Some(http) => http.log().counts(),
            None => **self.shared.counts.load(),
        }
    }
}
