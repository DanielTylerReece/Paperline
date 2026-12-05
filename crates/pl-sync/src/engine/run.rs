// SPDX-License-Identifier: AGPL-3.0-or-later
//! The engine task: one loop owns all sync state. It waits on commands, notification events,
//! finished jobs and at most three timers (poll interval, retry, re-pair retry), plus a 100 ms
//! progress tick only while a transfer runs and a deletion retry only while a requested deletion is
//! pending (P22). Network work runs as jobs in one `JoinSet` on the
//! same runtime; parsing and hashing go to the CPU pool through one `CpuHandoff` shared by the
//! transport and the mirror; SQLite, fsync and keyring-independent file work go to the blocking pool.
//!
//! **Triggers (spec §6.5, §6.6).** A poll starts at startup ("At startup"), on a websocket reconnect,
//! on `RemoteChanged`, on window focus (at most once per 30 s), on Sync now and on the interval. A trigger
//! while a poll runs becomes exactly one follow-up poll. While a retry is scheduled (offline, a busy
//! server, data that did not verify, "Re-pair needed"), focus, `RemoteChanged` and the interval start
//! nothing; a reconnect and Sync now do (Sync now also clears the scheduled retry), and the retry timer
//! does when it fires.
//!
//! **Startup (ACC-08).** The cached catalogue named by the account file opens first, with `paired` taken
//! from the account file (unpair removes it); the keyring is read next, as a job, and corrects `paired`.
//! Both are jobs, so the loop serves Shutdown and every other command while a wallet's unlock prompt
//! waits or a catalogue another holder still has open is awaited. The startup poll (or, for a device token
//! without an account file, the adoption of its account) follows once both are done.
//!
//! **Accounts.** A pairing whose first user token fails after the device token was stored is "paired, user
//! token pending" (B3): the engine adopts the account (one `Auth::account` call) on the next trigger,
//! as it does at startup for a device token without an account file. Before a poll or a verify reads anything
//! under `/sync`, it checks that the device token names the open account (`AccountKey::derive` of the token's
//! account): a re-pairing to another account, or a keyring that changed under the account file, switches to
//! that account's catalogue instead of mirroring one account into another. A pairing stops the running poll and
//! verify, and polls wait for it, so the device token cannot change under one. Opening an account's catalogue is a
//! job ([`Job::Open`]); one that is still open elsewhere (a previous engine shutting down, handles the GUI
//! still holds) is awaited for up to [`OPEN_WAIT`]. While a catalogue opens, polls wait as one follow-up.
//!
//! **Deleting an account's data (ACC-05).** Unpair with "delete" records the deletion on disk (a wipe marker, by
//! account key) before it reports `Unpaired`, then deletes the account's catalogue, blobs and thumbnails at once
//! when nothing else holds the catalogue, or in the background as soon as nothing does (the GUI drops its handles
//! on `Unpaired`), retrying with backoff while the engine runs. The next start finishes any deletion still
//! recorded, before it opens anything of that account. One that has not completed after [`OPEN_WAIT`], or that
//! failed, shows `SyncNotice::CacheNotDeleted` until it completes. With no account open (it did not open, or is
//! still opening), the deletion takes the account file's account.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use pl_format::ids::{DocId, PageId};
use pl_secrets::secret::{SecretKey, SecretKind};
use pl_secrets::store::SecretStore;
use pl_store::blobs::BlobCache;
use pl_store::catalogue::{CatalogueClaim, CatalogueSnapshot, DocState, StoreHandle};
use pl_store::error::StoreError;
use pl_store::paths::{AccountKey, AccountPaths, Paths};
use tokio::sync::mpsc;
use tokio::task::{AbortHandle, JoinSet};
use uuid::Uuid;

use super::account::{self, blocking};
use super::{
    Command, EngineConfig, Local, PairError, Shared, SyncEvent, SyncNotice, SyncStatusSnapshot,
};
use crate::auth::{AccountInfo, Auth};
use crate::error::SyncError;
use crate::http::Http;
use crate::mirror::{Mirror, MirrorOutcome, VerifyReport, prefetch};
use crate::notify::{self, Notifications, NotifyEvent, PollTimer};
use crate::server::ServerKind;
use crate::transport::{CpuHandoff, HttpTransport, Transport};

/// Offline and busy retries back off to this (spec §13.1).
const RETRY_CAP: Duration = Duration::from_secs(300);
/// "Re-pair needed" retries hourly (spec §13.1).
const REPAIR_RETRY: Duration = Duration::from_secs(3600);
/// `ServerBusy` shows from this many busy answers (403, 429, 5xx) in a row.
const BUSY_NOTICE_AFTER: u32 = 3;
/// `fetching` and `downloads` are republished at most this often while a transfer runs.
const PROGRESS_EVERY: Duration = Duration::from_millis(100);
/// Parse and hash jobs queued on the CPU pool at once.
const CPU_DEPTH: usize = 16;
/// How long opening (or wiping) an account's catalogue waits for its other holders to let go.
const OPEN_WAIT: Duration = Duration::from_secs(10);
/// How often a catalogue held elsewhere is tried again within [`OPEN_WAIT`].
const BUSY_RECHECK: Duration = Duration::from_millis(50);
/// A requested deletion whose catalogue is still held elsewhere is tried again after this, doubling up to
/// [`WIPE_RETRY_CAP`] (so it completes at most that long after the last holder lets go).
const WIPE_RETRY_FIRST: Duration = Duration::from_millis(50);
const WIPE_RETRY_CAP: Duration = Duration::from_secs(5);

/// What a job was started for; kept per running job, so its end (or its panic) releases what it held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Job {
    /// The startup keyring read (it can wait on a wallet's unlock prompt).
    Keyring,
    /// Opening an account's catalogue (it can wait for another holder to let go).
    Open,
    Pair,
    Adopt,
    Poll,
    Fetch {
        doc: DocId,
        background: bool,
    },
    Retry {
        doc: DocId,
    },
    Verify,
    Lan,
    /// One attempt at the requested deletions of accounts that are neither open nor opening.
    Wipe,
}

impl Job {
    /// Works on the open account (its mirror), so it must not outlive it.
    fn uses_account(self) -> bool {
        matches!(
            self,
            Job::Poll | Job::Fetch { .. } | Job::Retry { .. } | Job::Verify
        )
    }

    /// Moves data, so `fetching`/`downloads` may change while it runs.
    fn transfers(self) -> bool {
        self.uses_account()
    }

    fn doc(self) -> Option<DocId> {
        match self {
            Job::Fetch { doc, .. } | Job::Retry { doc } => Some(doc),
            _ => None,
        }
    }
}

/// Why a pairing did not produce an account.
enum PairFailure {
    /// Nothing was stored: the pairing failed.
    Refused(PairError),
    /// The device token was stored, then the first user token failed: paired, user token pending.
    Pending(SyncError),
}

/// What an account job (poll, verify) found: its result, or that the device token names another account than the
/// open one (then nothing under `/sync` was read).
enum Checked<T> {
    Done(T, AccountInfo),
    OtherAccount(AccountInfo),
}

/// A finished job.
enum Done {
    /// Whether a device token is stored.
    Keyring(Result<bool, SyncError>),
    /// The catalogue and blob cache of `key`; `wiped`: a deletion the user asked for was done first.
    Open {
        key: AccountKey,
        wiped: bool,
        result: Result<(StoreHandle, BlobCache), OpenError>,
    },
    Pair(Result<AccountInfo, PairFailure>),
    Adopt(Result<AccountInfo, SyncError>),
    /// The outcome and the account (announced once per run).
    Poll(Result<Checked<MirrorOutcome>, SyncError>),
    Fetch {
        doc: DocId,
        background: bool,
        partial: bool,
        result: Result<(), SyncError>,
    },
    Retry {
        doc: DocId,
        result: Result<(), SyncError>,
    },
    Verify(Result<Checked<VerifyReport>, SyncError>),
    /// Whether the server is an rmfakecloud on the LAN (prefetch rule), resolved after startup.
    Lan(bool),
    /// Per account: deleted (`true`), still held elsewhere (`false`), or why not.
    Wipe(Vec<(AccountKey, Result<bool, SyncError>)>),
}

/// Why an account's catalogue was not opened.
enum OpenError {
    /// The deletion the user asked for did not complete first, so the old data is not used again.
    NotWiped(SyncError),
    Store(StoreError),
}

/// A deletion the user asked for that has not completed.
struct Wiping {
    since: Instant,
    /// Its marker is on disk (a restart finishes it).
    marked: bool,
    /// An attempt failed (not just "still held elsewhere").
    failed: bool,
}

/// How strongly a trigger asks for a poll.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Trigger {
    /// Focus, `RemoteChanged`, the interval: waits while a retry is scheduled.
    Weak,
    /// Startup, Sync now, a websocket reconnect, pairing: polls anyway.
    Strong,
}

enum Wake {
    Command(Option<Command>),
    Notify(Option<NotifyEvent>),
    Job(Option<Result<(tokio::task::Id, Done), tokio::task::JoinError>>),
    Timer,
    Progress,
}

/// What waits for the account being opened.
enum AfterOpen {
    /// A pairing produced it: reported every time.
    Paired(AccountInfo),
    /// The token's account (a device token without an account file, a pending pairing): reported once per run.
    Adopted(AccountInfo),
}

struct Account {
    key: AccountKey,
    /// `None` without an HTTP client (an unusable CA file): the cached library is shown, nothing is synced.
    mirror: Option<Arc<Mirror>>,
}

pub(crate) struct Engine {
    server: ServerKind,
    paths: Paths,
    device_id: Uuid,
    cpu: CpuHandoff,
    rt: tokio::runtime::Handle,
    http: Option<Arc<Http>>,
    auth: Option<Arc<Auth>>,
    /// The keyring and the device token's item, for reading and deleting it without `auth` (an unusable CA file).
    secrets: Arc<dyn SecretStore>,
    token_key: SecretKey,
    shared: Arc<Shared>,
    events: crossbeam_channel::Sender<SyncEvent>,
    account_file: PathBuf,
    account: Option<Account>,
    /// The account whose catalogue a [`Job::Open`] is opening.
    opening: Option<AccountKey>,
    /// What runs once `opening` is open.
    after_open: Option<AfterOpen>,
    /// The startup keyring read or the account file's catalogue is still pending: polls wait.
    starting: bool,
    /// Requested deletions that have not completed, and when the next attempt runs.
    wipes: HashMap<AccountKey, Wiping>,
    wipe_at: Option<Instant>,
    wipe_delay: Duration,
    notifications: Option<(Notifications, mpsc::Receiver<NotifyEvent>)>,
    timer: PollTimer,
    lan: bool,
    status: SyncStatusSnapshot,
    jobs: JoinSet<Done>,
    running: HashMap<tokio::task::Id, (Job, AbortHandle)>,
    /// Results that came in while `cancel_jobs` drained other jobs; handled before anything else.
    deferred: VecDeque<Done>,
    /// A trigger came while a poll ran: one follow-up, as strong as the strongest such trigger.
    poll_again: Option<Trigger>,
    retry_attempt: u32,
    busy_streak: u32,
    retry_at: Option<Instant>,
    repair_at: Option<Instant>,
    /// No automatic poll until Sync now: an untrusted certificate, a sync 1.0 account, newer local data, or
    /// an unusable CA file.
    halted: bool,
    offline_announced: bool,
    /// `Paired` was reported in this run.
    announced: bool,
    /// Documents whose payload was requested this session (`retry` fetches it again).
    requested: HashSet<DocId>,
    /// A newer request for a document whose priority download runs: started when that one ends (the newest
    /// request's pages; cached blobs cost nothing), so one document never downloads twice at once (B6 review M4).
    fetch_again: HashMap<DocId, Vec<PageId>>,
    /// Documents waiting for a background download, in order, and the same set for lookups.
    background: VecDeque<DocId>,
    queued: HashSet<DocId>,
    next_progress: Option<Instant>,
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

/// The pairing error a sync error means.
fn pair_error(error: SyncError) -> PairError {
    match error {
        SyncError::Status(400) => PairError::CodeRejected,
        SyncError::Network => PairError::Unreachable,
        SyncError::Tls { fingerprint_sha256 } => PairError::TlsUntrusted { fingerprint_sha256 },
        SyncError::Sync10 => PairError::Sync10,
        SyncError::Status(status) => PairError::Other(status),
        SyncError::TooManyRequests { .. } => PairError::Other(429),
        SyncError::Unauthorized => PairError::Other(401),
        _ => PairError::Other(0),
    }
}

/// rmfakecloud is probed first (`NotRmFakeCloud` unless `/health` answers "Working"); then `Auth::pair`, run to
/// completion (it is not cancel safe). An error after a fresh device token was stored is `Pending`.
async fn pair_flow(
    http: Arc<Http>,
    server: ServerKind,
    auth: Arc<Auth>,
    code: String,
) -> Result<AccountInfo, PairFailure> {
    if server.is_rmfakecloud() {
        match Auth::probe(&http, &server).await {
            Ok(probe) if !probe.is_rmfakecloud => {
                return Err(PairFailure::Refused(PairError::NotRmFakeCloud));
            }
            Ok(_) => {}
            Err(error) => return Err(PairFailure::Refused(pair_error(error))),
        }
    }
    // A first pairing and a re-pairing alike: once `device/new` has answered, its token replaced any earlier one,
    // so a failure after that leaves the new device token in place (paired, its account still to learn).
    let before = auth.device_generation();
    match auth.pair(&code).await {
        Ok(info) => Ok(info),
        Err(error) if auth.device_generation() != before => Err(PairFailure::Pending(error)),
        Err(error) => Err(PairFailure::Refused(pair_error(error))),
    }
}

/// Runs `work` (a poll, a verify) for the account `key` only if the device token names that account
/// (`AccountKey::derive` of the account the user token names): a token from a re-pairing, or a keyring that changed
/// under the account file, is never used to mirror one account into another account's catalogue.
async fn checked<T>(
    auth: &Auth,
    origin: &str,
    key: &AccountKey,
    work: impl Future<Output = Result<T, SyncError>>,
) -> Result<Checked<T>, SyncError> {
    // Sync10, NotPaired and Unauthorized come from here, before anything under /sync is asked.
    auth.user_token().await?;
    let info = auth.account().await?.ok_or(SyncError::NotPaired)?;
    if AccountKey::derive(origin, &info.account_id) != *key {
        return Ok(Checked::OtherAccount(info));
    }
    Ok(Checked::Done(work.await?, info))
}

async fn next_notify(
    slot: &mut Option<(Notifications, mpsc::Receiver<NotifyEvent>)>,
) -> Option<NotifyEvent> {
    match slot {
        Some((_, events)) => events.recv().await,
        None => std::future::pending().await,
    }
}

async fn sleep_until(at: Option<Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(tokio::time::Instant::from_std(at)).await,
        None => std::future::pending::<()>().await,
    }
}

fn busy(error: &StoreError) -> bool {
    matches!(error, StoreError::Io(io) if io.kind() == std::io::ErrorKind::ResourceBusy)
}

/// Opens an account's catalogue and blob cache, waiting up to [`OPEN_WAIT`] while the catalogue is open
/// elsewhere (`Io(ResourceBusy)`: an engine that is shutting down, handles the GUI still holds).
async fn open_local(paths: AccountPaths) -> Result<(StoreHandle, BlobCache), StoreError> {
    let deadline = Instant::now() + OPEN_WAIT;
    loop {
        let open = paths.clone();
        let opened = tokio::task::spawn_blocking(move || {
            let store = StoreHandle::open(&open)?;
            let blobs = BlobCache::open(&open.blobs)?;
            Ok::<_, StoreError>((store, blobs))
        })
        .await
        .map_err(|_| StoreError::Corrupt("an engine task did not finish"))?;
        match opened {
            Err(error) if busy(&error) && Instant::now() < deadline => {
                tokio::time::sleep(BUSY_RECHECK).await;
            }
            other => return other,
        }
    }
}

/// Deletes an account's catalogue, blobs and thumbnails if nothing else holds its catalogue, then removes its wipe
/// marker. The catalogue is claimed as `StoreHandle::open` claims it (refused while any handle exists) but never
/// opened, so a catalogue `open` refuses (a newer Paperline's, ACC-09) is deleted too: the user asked (ACC-05; B6
/// fix round 2). With `checked`, only while the marker is still there, checked while the claim is held: an account
/// that was opened again meanwhile removed it first, so a late attempt never deletes a library in use.
/// `Ok(false)`: still open elsewhere.
async fn try_wipe(paths: AccountPaths, marker: PathBuf, checked: bool) -> Result<bool, SyncError> {
    blocking(move || {
        if checked && !marker.exists() {
            return Ok(true);
        }
        match CatalogueClaim::take(&paths) {
            Ok(claim) if checked && !marker.exists() => {
                drop(claim);
                Ok(true)
            }
            Ok(claim) => {
                claim.wipe(&paths)?;
                account::remove(&marker)?;
                Ok(true)
            }
            Err(error) if busy(&error) => Ok(false),
            Err(error) => Err(SyncError::from(error)),
        }
    })
    .await
}

/// [`try_wipe`] until it completes, waiting up to [`OPEN_WAIT`] for the catalogue's other holders to let go.
async fn wipe_waiting(paths: AccountPaths, marker: PathBuf) -> Result<(), SyncError> {
    let deadline = Instant::now() + OPEN_WAIT;
    loop {
        if try_wipe(paths.clone(), marker.clone(), false).await? {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(SyncError::Store(StoreError::Io(std::io::Error::new(
                std::io::ErrorKind::ResourceBusy,
                "the catalogue is still open elsewhere",
            ))));
        }
        tokio::time::sleep(BUSY_RECHECK).await;
    }
}

impl Engine {
    pub(crate) fn new(
        cfg: EngineConfig,
        http: Option<Arc<Http>>,
        shared: Arc<Shared>,
        events: crossbeam_channel::Sender<SyncEvent>,
        rt: tokio::runtime::Handle,
    ) -> Engine {
        let scope = account::server_scope(&cfg.server);
        let secrets: Arc<dyn SecretStore> = cfg.secrets;
        let token_key = SecretKey {
            kind: SecretKind::DeviceToken,
            scope: scope.clone(),
        };
        let auth = http.clone().map(|http| {
            Arc::new(Auth::new(
                http,
                cfg.server.clone(),
                secrets.clone(),
                scope.clone(),
                cfg.device_id,
            ))
        });
        let cpu = cfg
            .cpu
            .map_or_else(CpuHandoff::inline, |pool| CpuHandoff::new(pool, CPU_DEPTH));
        let account_file = account::account_file(&cfg.paths, &scope);
        let status = (*shared.status.load_full()).clone();
        Engine {
            server: cfg.server,
            paths: cfg.paths,
            device_id: cfg.device_id,
            cpu,
            rt,
            http,
            auth,
            secrets,
            token_key,
            shared,
            events,
            account_file,
            account: None,
            opening: None,
            after_open: None,
            starting: false,
            wipes: HashMap::new(),
            wipe_at: None,
            wipe_delay: WIPE_RETRY_FIRST,
            notifications: None,
            timer: PollTimer::new(cfg.schedule, Instant::now()),
            lan: false,
            status,
            jobs: JoinSet::new(),
            running: HashMap::new(),
            deferred: VecDeque::new(),
            poll_again: None,
            retry_attempt: 0,
            busy_streak: 0,
            retry_at: None,
            repair_at: None,
            halted: false,
            offline_announced: false,
            announced: false,
            requested: HashSet::new(),
            fetch_again: HashMap::new(),
            background: VecDeque::new(),
            queued: HashSet::new(),
            next_progress: None,
        }
    }

    pub(crate) async fn run(mut self, mut inbox: mpsc::Receiver<Command>) {
        self.startup().await;
        loop {
            if let Some(done) = self.deferred.pop_front() {
                self.finished(done).await;
                self.after_jobs_changed();
                continue;
            }
            let timer = self.next_deadline();
            let progress = self.next_progress;
            let wake = tokio::select! {
                command = inbox.recv() => Wake::Command(command),
                event = next_notify(&mut self.notifications) => Wake::Notify(event),
                done = self.jobs.join_next_with_id(), if !self.jobs.is_empty() => Wake::Job(done),
                () = sleep_until(timer) => Wake::Timer,
                () = sleep_until(progress) => Wake::Progress,
            };
            match wake {
                // Every handle is gone, or Shutdown.
                Wake::Command(None | Some(Command::Shutdown)) => break,
                Wake::Command(Some(command)) => self.command(command).await,
                Wake::Notify(Some(event)) => self.notified(event),
                Wake::Notify(None) => self.notifications = None,
                Wake::Job(Some(Ok((id, done)))) => {
                    self.running.remove(&id);
                    self.finished(done).await;
                    self.after_jobs_changed();
                }
                Wake::Job(Some(Err(error))) => {
                    let job = self.running.remove(&error.id()).map(|(job, _)| job);
                    self.job_lost(job, error.is_panic());
                    self.after_jobs_changed();
                }
                Wake::Job(None) => {}
                Wake::Timer => self.timer_fired(),
                Wake::Progress => self.progress_tick(),
            }
        }
        self.shutdown().await;
    }

    fn publish(&self) {
        self.shared.status.store(Arc::new(self.status.clone()));
    }

    fn emit(&self, event: SyncEvent) {
        if self.events.try_send(event).is_err() {
            tracing::debug!(
                "sync event dropped: the GUI is not draining (the status stays authoritative)"
            );
        }
    }

    fn spawn(&mut self, job: Job, work: impl Future<Output = Done> + Send + 'static) {
        let handle = self.jobs.spawn(work);
        self.running.insert(handle.id(), (job, handle));
        if job.transfers() && self.next_progress.is_none() {
            self.next_progress = Some(Instant::now() + PROGRESS_EVERY);
        }
    }

    fn is_running(&self, wanted: impl Fn(Job) -> bool) -> bool {
        self.running.values().any(|(job, _)| wanted(*job))
    }

    /// Aborts the running jobs `which` selects and waits until they are gone (their results are dropped);
    /// results of other jobs that finish meanwhile are kept in `deferred`.
    async fn cancel_jobs(&mut self, which: impl Fn(Job) -> bool) {
        for (job, handle) in self.running.values() {
            if which(*job) {
                handle.abort();
            }
        }
        while self.is_running(&which) {
            let Some(result) = self.jobs.join_next_with_id().await else {
                self.running.clear();
                break;
            };
            match result {
                Ok((id, done)) => {
                    let job = self.running.remove(&id).map(|(job, _)| job);
                    if job.is_some_and(&which) {
                        self.cancelled(job);
                        // A cancelled open may have finished: its catalogue's last handle waits for the writer thread.
                        drop(tokio::task::spawn_blocking(move || drop(done)));
                    } else {
                        self.deferred.push_back(done);
                    }
                }
                Err(error) => {
                    let job = self.running.remove(&error.id()).map(|(job, _)| job);
                    if job.is_some_and(&which) {
                        self.cancelled(job);
                    } else {
                        // Not one of ours: it panicked meanwhile.
                        self.job_lost(job, error.is_panic());
                    }
                }
            }
        }
    }

    /// A job `cancel_jobs` stopped: a verify the GUI asked for still ends with an event (B6 review M1).
    fn cancelled(&self, job: Option<Job>) {
        if job == Some(Job::Verify) {
            self.emit(SyncEvent::VerifyFailed);
        }
    }

    async fn startup(&mut self) {
        if self.auth.is_none() {
            self.status.notice = Some(SyncNotice::TlsUntrusted {
                fingerprint_sha256: String::new(),
            });
            self.halted = true;
            // Published before the event, so a GUI that reacts to it reads the notice.
            self.publish();
            self.emit(SyncEvent::Offline);
        }
        self.starting = true;
        // Deletions an earlier run recorded and did not finish: each goes before its account is opened again.
        let paths = self.paths.clone();
        match blocking(move || account::pending_wipes(&paths)).await {
            Ok(keys) => {
                for key in keys {
                    self.wipes.insert(
                        key,
                        Wiping {
                            since: Instant::now(),
                            marked: true,
                            failed: false,
                        },
                    );
                }
            }
            Err(error) => tracing::warn!(%error, "the recorded cache deletions could not be read"),
        }
        let file = self.account_file.clone();
        match blocking(move || account::read(&file)).await {
            Ok(Some(key)) => {
                // Paired as far as the disk says (unpair removes the account file); the keyring read corrects it.
                // Published before the catalogue, so a GUI that sees the store also sees `paired`.
                self.status.paired = true;
                self.start_open(key);
            }
            Ok(None) => {}
            Err(error) => {
                tracing::warn!(%error, "the account file could not be read; the account is adopted online")
            }
        }
        self.publish();
        self.start_keyring();
        self.start_wipes();
        // Resolving the host can take up to 2 s, so the LAN check runs as a job (a poll that finishes first just
        // skips prefetch once).
        let server = self.server.clone();
        self.spawn(Job::Lan, async move {
            Done::Lan(prefetch::lan_rmfakecloud(&server).await)
        });
    }

    /// Reads whether a device token is stored, as a job: a locked wallet can hold the read on its unlock prompt for
    /// minutes, and the loop serves commands meanwhile.
    fn start_keyring(&mut self) {
        match self.auth.clone() {
            // Through `Auth`, which keeps the token it reads.
            Some(auth) => self.spawn(Job::Keyring, async move {
                Done::Keyring(auth.has_device_token().await)
            }),
            None => {
                let (secrets, key) = (self.secrets.clone(), self.token_key.clone());
                self.spawn(Job::Keyring, async move {
                    Done::Keyring(
                        secrets
                            .get(&key)
                            .await
                            .map(|token| token.is_some())
                            .map_err(SyncError::from),
                    )
                });
            }
        }
    }

    /// Once the keyring was read and the account file's catalogue opened (or not): the startup poll, or the
    /// adoption of the token's account when no catalogue is open.
    fn startup_done(&mut self) {
        if !self.starting || self.is_running(|job| matches!(job, Job::Keyring | Job::Open)) {
            return;
        }
        self.starting = false;
        let asked = self.poll_again.take();
        if !self.status.paired || self.halted || self.auth.is_none() {
            return;
        }
        if self.account.is_none() {
            // A device token without an account file (or whose catalogue did not open): learn the account.
            self.start_adopt();
            return;
        }
        self.start_notifications();
        if self.timer.startup_poll() || asked.is_some() {
            self.start_poll(Trigger::Strong);
        }
    }

    /// Opens `key`'s catalogue as a job; [`Engine::opened`] installs it. The caller has released any open account.
    fn start_open(&mut self, key: AccountKey) {
        let paths = self.paths.account_dir(&key);
        // A deletion the user asked for goes first: the account's old data is never used again.
        let wipe = self
            .wipes
            .contains_key(&key)
            .then(|| account::wipe_marker(&self.paths, &key));
        self.opening = Some(key.clone());
        self.spawn(Job::Open, async move {
            let wiped = match wipe {
                Some(marker) => match wipe_waiting(paths.clone(), marker).await {
                    Ok(()) => true,
                    Err(error) => {
                        return Done::Open {
                            key,
                            wiped: false,
                            result: Err(OpenError::NotWiped(error)),
                        };
                    }
                },
                None => false,
            };
            let result = open_local(paths).await.map_err(OpenError::Store);
            Done::Open { key, wiped, result }
        });
    }

    /// A [`Job::Open`] ended: installs the account, or reports why it did not open; then runs what waited for it.
    async fn opened(
        &mut self,
        key: AccountKey,
        wiped: bool,
        result: Result<(StoreHandle, BlobCache), OpenError>,
    ) {
        if wiped {
            self.wiped(vec![(key.clone(), Ok(true))]);
        }
        if self.opening.as_ref() != Some(&key) {
            // Superseded (an account switch or an unpair cancels the open, so this is only a safeguard).
            let _ = tokio::task::spawn_blocking(move || drop(result)).await;
            return;
        }
        self.opening = None;
        let result = match result {
            Ok(opened) => Ok(opened),
            Err(OpenError::Store(error)) => Err(error),
            Err(OpenError::NotWiped(error)) => {
                // Not opened: its data stays until the deletion completes (tried again later).
                tracing::error!(%error, "the requested deletion of the account's data did not complete");
                self.wiped(vec![(key, Err(error))]);
                self.open_failed();
                self.startup_done();
                return;
            }
        };
        match result {
            Ok((store, blobs)) => {
                self.install(key, store, blobs);
                self.account_ready();
            }
            Err(StoreError::NewerSchema { found, supported }) => {
                tracing::warn!(
                    found,
                    supported,
                    "the account's local data is from a newer Paperline: nothing is synced"
                );
                self.status.notice = Some(SyncNotice::LocalDataNewer { found, supported });
                self.halted = true;
                self.publish();
                self.open_failed();
            }
            Err(error) => {
                tracing::error!(%error, "the account's local data could not be opened");
                self.status.notice = Some(SyncNotice::LocalDataUnavailable);
                self.publish();
                self.open_failed();
            }
        }
        self.startup_done();
    }

    /// Makes an opened catalogue the account's: published status first, then the store the GUI reads.
    fn install(&mut self, key: AccountKey, store: StoreHandle, blobs: BlobCache) {
        let paths = self.paths.account_dir(&key);
        let blobs = Arc::new(blobs);
        let mirror = match (self.http.clone(), self.auth.clone()) {
            (Some(http), Some(auth)) => {
                // One hand-off for both, so verification and parsing share the CPU pool's permits (B2, B4).
                let transport: Arc<dyn Transport> = Arc::new(
                    HttpTransport::new(http, self.server.clone(), auth).with_cpu(self.cpu.clone()),
                );
                let mirror = Mirror::new(
                    transport,
                    store.clone(),
                    blobs.clone(),
                    self.paths.quarantine_dir(),
                )
                .with_cpu(self.cpu.clone())
                .with_missing_state(self.server.missing_blob_state());
                Some(Arc::new(mirror))
            }
            // An unusable CA file: the cached library is still shown (ACC-08); nothing is synced.
            _ => None,
        };
        if self.status.notice == Some(SyncNotice::LocalDataUnavailable) {
            self.status.notice = None;
        }
        self.publish();
        self.shared.local.store(Some(Arc::new(Local {
            store,
            blobs,
            paths,
        })));
        self.account = Some(Account { key, mirror });
    }

    /// The account did not open (its notice says why). A pairing that waited for it is still reported: the device
    /// token is stored, so `paired` is true and `Paired` says so (B6 review M7); an adoption is tried again by the
    /// next trigger.
    fn open_failed(&mut self) {
        if let Some(AfterOpen::Paired(info)) = self.after_open.take() {
            self.report_pairing(info);
        }
    }

    /// What waited for the account, now that it is open.
    fn account_ready(&mut self) {
        match self.after_open.take() {
            Some(AfterOpen::Paired(info)) => self.report_pairing(info),
            Some(AfterOpen::Adopted(info)) => self.report_adoption(info),
            None => {}
        }
    }

    /// A pairing's account is open: reported every time, then polled.
    fn report_pairing(&mut self, info: AccountInfo) {
        self.reset_retry();
        if !info.sync15 {
            // S15: the device token is kept (S12), nothing under /sync is ever asked.
            self.status.notice = Some(SyncNotice::Sync10);
            self.halted = true;
            self.publish();
            self.emit(SyncEvent::PairFailed(PairError::Sync10));
            return;
        }
        if matches!(
            self.status.notice,
            Some(
                SyncNotice::Sync10
                    | SyncNotice::RePairNeeded
                    | SyncNotice::ServerBusy
                    | SyncNotice::TlsUntrusted { .. }
            )
        ) {
            self.status.notice = None;
        }
        if !matches!(self.status.notice, Some(SyncNotice::LocalDataNewer { .. })) {
            self.halted = false;
        }
        self.announced = true;
        self.publish();
        self.emit(SyncEvent::Paired(info));
        if self.account.is_some() {
            self.start_notifications();
            self.start_poll(Trigger::Strong);
        }
    }

    /// The token's account is open: reported once per run, then polled.
    fn report_adoption(&mut self, info: AccountInfo) {
        if !info.sync15 {
            self.status.notice = Some(SyncNotice::Sync10);
            self.halted = true;
            self.publish();
            self.emit(SyncEvent::Sync10Refused);
            return;
        }
        self.announce(info);
        self.start_notifications();
        self.start_poll(Trigger::Strong);
    }

    /// Closes the open account: the GUI's `store()` becomes `None` at once, and this engine's handles are
    /// dropped on the blocking pool (a catalogue's last handle waits for its writer thread).
    async fn release_account(&mut self) {
        let account = self.account.take();
        let local = self.shared.local.swap(None);
        if account.is_some() || local.is_some() {
            let _ = tokio::task::spawn_blocking(move || drop((account, local))).await;
        }
    }

    /// Makes `info`'s account the open one, then runs `then` (at once when it is open already, else once its
    /// catalogue has opened). `AccountKey::derive` is the only source of the key (never the account name).
    async fn adopt(&mut self, info: &AccountInfo, then: AfterOpen) {
        let key = AccountKey::derive(&self.server.origin(), &info.account_id);
        if self.account.as_ref().is_some_and(|open| open.key == key) {
            self.after_open = Some(then);
            self.account_ready();
            return;
        }
        if self.opening.as_ref() == Some(&key) {
            // Already opening: a pairing waiting for it stays one, reported with the newer details.
            self.after_open = Some(match (self.after_open.take(), then) {
                (Some(AfterOpen::Paired(_)), AfterOpen::Adopted(info)) => AfterOpen::Paired(info),
                (_, then) => then,
            });
            return;
        }
        if self.account.is_some() || self.opening.is_some() {
            // Another account on the same server: nothing of the old one may run on, and the notification socket is
            // authenticated as the old account's user (B6 review M3).
            self.cancel_jobs(|job| job.uses_account() || job == Job::Open)
                .await;
            self.opening = None;
            self.poll_again = None;
            self.clear_background();
            self.requested.clear();
            self.fetch_again.clear();
            self.stop_notifications();
            self.release_account().await;
            // The new account is announced.
            self.announced = false;
        }
        let (file, written) = (self.account_file.clone(), key.clone());
        if let Err(error) = blocking(move || account::write(&file, &written)).await {
            // An older account file would make the next start show that account's library first (its first poll's
            // check then switches back here); without one, the next start adopts the account online.
            let file = self.account_file.clone();
            match blocking(move || account::remove(&file)).await {
                Ok(()) => {
                    tracing::warn!(%error, "the account file was not written; the next start adopts the account online")
                }
                Err(_) => {
                    tracing::warn!(%error, "the account file was not written and the old one stays; the next start corrects the account with its first poll")
                }
            }
        }
        self.after_open = Some(then);
        self.start_open(key);
    }

    fn start_notifications(&mut self) {
        if self.notifications.is_some() {
            return;
        }
        let (Some(http), Some(auth)) = (self.http.clone(), self.auth.clone()) else {
            return;
        };
        match self.server.notifications_url() {
            Ok(url) => {
                self.notifications = Some(Notifications::spawn(
                    &self.rt,
                    http,
                    url,
                    auth,
                    self.device_id,
                ));
            }
            Err(error) => tracing::warn!(%error, "no notification address: polling only"),
        }
    }

    fn stop_notifications(&mut self) {
        if let Some((notifications, _)) = self.notifications.take() {
            notifications.stop();
        }
    }

    /// A retry or a re-pair retry is scheduled: weak triggers wait for it.
    fn waiting(&self) -> bool {
        self.retry_at.is_some() || self.repair_at.is_some()
    }

    fn start_poll(&mut self, trigger: Trigger) {
        if self.auth.is_none() || self.halted || !self.status.paired {
            return;
        }
        if trigger == Trigger::Weak && self.waiting() {
            return;
        }
        // While the startup is settling, a catalogue opens, a poll runs or a pairing may change the device token,
        // the trigger waits as one follow-up (as strong as the strongest that asked); `resume` starts it.
        if self.starting
            || self.opening.is_some()
            || self.is_running(|job| matches!(job, Job::Poll | Job::Pair))
        {
            self.poll_again = Some(match self.poll_again {
                Some(Trigger::Strong) => Trigger::Strong,
                _ => trigger,
            });
            return;
        }
        if self.account.is_none() {
            self.start_adopt();
            return;
        }
        let Some((auth, mirror, key)) = self.account_job() else {
            return;
        };
        // This poll answers every trigger before it.
        self.poll_again = None;
        self.timer.polled(Instant::now());
        let origin = self.server.origin();
        self.spawn(Job::Poll, async move {
            Done::Poll(checked(&auth, &origin, &key, mirror.poll()).await)
        });
    }

    /// What a poll or a verify of the open account needs.
    fn account_job(&self) -> Option<(Arc<Auth>, Arc<Mirror>, AccountKey)> {
        let account = self.account.as_ref()?;
        Some((
            self.auth.clone()?,
            account.mirror.clone()?,
            account.key.clone(),
        ))
    }

    fn start_adopt(&mut self) {
        if self.is_running(|job| job == Job::Adopt) {
            return;
        }
        let Some(auth) = self.auth.clone() else {
            return;
        };
        self.spawn(Job::Adopt, async move {
            Done::Adopt(
                auth.account()
                    .await
                    .and_then(|info| info.ok_or(SyncError::NotPaired)),
            )
        });
    }

    /// The open account's mirror, when it can sync.
    fn mirror(&self) -> Option<Arc<Mirror>> {
        self.account
            .as_ref()
            .and_then(|account| account.mirror.clone())
    }

    fn start_fetch(&mut self, doc: DocId, pages: Vec<PageId>, background: bool) {
        let Some(mirror) = self.mirror() else {
            self.emit(SyncEvent::PayloadFailed(doc));
            return;
        };
        let partial = !pages.is_empty();
        self.spawn(Job::Fetch { doc, background }, async move {
            let result = if background {
                mirror.fetch_payload_background(doc).await
            } else {
                mirror.fetch_payload(doc, &pages).await
            };
            Done::Fetch {
                doc,
                background,
                partial,
                result,
            }
        });
    }

    /// A priority download (a request or a retry) of `doc` runs.
    fn downloading(&self, doc: DocId) -> bool {
        self.is_running(|job| {
            matches!(job, Job::Fetch { doc: d, background: false } | Job::Retry { doc: d } if d == doc)
        })
    }

    /// Stops a background download of `doc`, so a request for it runs now instead of after it (a partial request
    /// queues the rest again when it ends).
    async fn preempt_background(&mut self, doc: DocId) {
        let background = Job::Fetch {
            doc,
            background: true,
        };
        if self.is_running(|job| job == background) {
            self.cancel_jobs(|job| job == background).await;
        }
    }

    /// A priority download of `doc` ended: the request that came meanwhile runs now.
    fn fetch_follow_up(&mut self, doc: DocId) {
        if let Some(pages) = self.fetch_again.remove(&doc) {
            self.start_fetch(doc, pages, false);
        }
    }

    /// A download failed. One the account cannot do at all (no connection, a refused token or certificate, sync 1.0)
    /// also stops the prefetch queue, which waits for the next poll instead of failing document by document, and the
    /// status says why (B6 review M5).
    fn download_failed(&mut self, doc: DocId, error: SyncError) {
        tracing::info!(doc = %doc.0, %error, "a payload download failed");
        self.emit(SyncEvent::PayloadFailed(doc));
        if matches!(
            error,
            SyncError::Network
                | SyncError::Unauthorized
                | SyncError::Tls { .. }
                | SyncError::NotPaired
                | SyncError::Sync10
        ) {
            self.clear_background();
            self.fetch_again.remove(&doc);
            self.poll_failed(error);
        }
    }

    fn fetching(&self, doc: DocId) -> bool {
        self.is_running(|job| job.doc() == Some(doc))
    }

    /// Starts the next background download unless one runs (prefetch is one document at a time).
    fn pump_background(&mut self) {
        if self.is_running(|job| {
            matches!(
                job,
                Job::Fetch {
                    background: true,
                    ..
                }
            )
        }) {
            return;
        }
        while let Some(doc) = self.background.pop_front() {
            self.queued.remove(&doc);
            if !self.fetching(doc) {
                self.start_fetch(doc, Vec::new(), true);
                return;
            }
        }
    }

    fn queue_background(&mut self, doc: DocId, front: bool) {
        if !self.queued.insert(doc) {
            return;
        }
        if front {
            self.background.push_front(doc);
        } else {
            self.background.push_back(doc);
        }
    }

    fn clear_background(&mut self) {
        self.background.clear();
        self.queued.clear();
    }

    /// The open account's catalogue snapshot (an `arc-swap` load).
    fn catalogue(&self) -> Option<Arc<CatalogueSnapshot>> {
        self.shared
            .local
            .load()
            .as_ref()
            .map(|local| local.store.snapshot())
    }

    fn transfers_active(&self) -> bool {
        self.is_running(Job::transfers)
    }

    /// The 100 ms tick: publishes what changed, and runs again only while a transfer runs (P22; jobs an account
    /// change cancelled end it here).
    fn progress_tick(&mut self) {
        self.publish_progress();
        self.next_progress = self
            .transfers_active()
            .then(|| Instant::now() + PROGRESS_EVERY);
    }

    /// After a job ended: the progress tick stops with the last transfer, and the final `fetching` and
    /// `downloads` (cleared) are published then.
    fn after_jobs_changed(&mut self) {
        if !self.transfers_active() {
            self.next_progress = None;
            self.publish_progress();
        }
        self.resume();
    }

    /// Starts the follow-up poll a trigger left while the startup settled, a catalogue opened or a poll ran, once
    /// none of that is the case any more.
    fn resume(&mut self) {
        if self.poll_again.is_some()
            && !self.starting
            && self.opening.is_none()
            && !self.is_running(|job| matches!(job, Job::Poll | Job::Pair))
            && let Some(trigger) = self.poll_again.take()
        {
            self.start_poll(trigger);
        }
    }

    /// Publishes `fetching` and `downloads` when they changed (the tick calls it at most every 100 ms).
    fn publish_progress(&mut self) {
        let fetching = self.mirror().and_then(|mirror| mirror.progress());
        let docs: BTreeSet<DocId> = self
            .running
            .values()
            .filter_map(|(job, _)| job.doc())
            .collect();
        let downloads: Vec<(DocId, u32, u32)> = match (docs.is_empty(), self.catalogue()) {
            (false, Some(snapshot)) => docs
                .iter()
                .filter_map(|doc| {
                    let at = snapshot.docs.binary_search_by_key(doc, |row| row.id).ok()?;
                    match snapshot.docs.get(at)?.state {
                        DocState::Downloading { done, total } => Some((*doc, done, total)),
                        _ => None,
                    }
                })
                .collect(),
            _ => Vec::new(),
        };
        if fetching != self.status.fetching || downloads != self.status.downloads {
            self.status.fetching = fetching;
            self.status.downloads = downloads;
            self.publish();
            self.emit(SyncEvent::Progress);
        }
    }

    /// The interval runs only while nothing else governs the next poll (P22: no timer while unpaired, halted or
    /// manual).
    fn interval_armed(&self) -> bool {
        self.status.paired && !self.halted && !self.waiting()
    }

    fn next_deadline(&self) -> Option<Instant> {
        let interval = self
            .interval_armed()
            .then(|| self.timer.next_due())
            .flatten();
        [interval, self.retry_at, self.repair_at, self.wipe_at]
            .into_iter()
            .flatten()
            .min()
    }

    fn timer_fired(&mut self) {
        let now = Instant::now();
        if self.wipe_at.is_some_and(|at| at <= now) {
            self.wipe_at = None;
            self.start_wipes();
        }
        let mut trigger = None;
        if self.retry_at.is_some_and(|at| at <= now) {
            self.retry_at = None;
            trigger = Some(Trigger::Strong);
        }
        if self.repair_at.is_some_and(|at| at <= now) {
            self.repair_at = None;
            trigger = Some(Trigger::Strong);
        }
        if self.interval_armed() && self.timer.next_due().is_some_and(|at| at <= now) {
            // Counted as polled even when the poll coalesces, so a due interval cannot spin the loop.
            self.timer.polled(now);
            trigger.get_or_insert(Trigger::Weak);
        }
        if let Some(trigger) = trigger {
            self.start_poll(trigger);
        }
    }

    /// The next retry: the engine's own backoff (1 s doubling to 5 min, with jitter), or the server's
    /// `Retry-After` when that is longer.
    fn schedule_retry(&mut self, server_wait: Option<Duration>) -> Duration {
        let delay = notify::backoff(self.retry_attempt, RETRY_CAP, notify::jitter())
            .max(server_wait.unwrap_or(Duration::ZERO));
        self.retry_attempt = self.retry_attempt.saturating_add(1);
        self.retry_at = Some(Instant::now() + delay);
        delay
    }

    /// 403, 429 and 5xx: retry with backoff, and `ServerBusy` from the third busy answer in a row.
    fn server_busy(&mut self, error: &SyncError) {
        let delay = self.schedule_retry(error.retry_after());
        self.busy_streak = self.busy_streak.saturating_add(1);
        tracing::info!(%error, busy_in_a_row = self.busy_streak, retry_in_ms = millis(delay), "poll failed");
        if self.busy_streak >= BUSY_NOTICE_AFTER
            && self.status.notice != Some(SyncNotice::ServerBusy)
        {
            self.status.notice = Some(SyncNotice::ServerBusy);
            self.publish();
        }
    }

    async fn command(&mut self, command: Command) {
        match command {
            Command::Pair(code) => self.pair(code).await,
            Command::Unpair { delete_cache } => self.unpair(delete_cache).await,
            Command::SyncNow => {
                // The only command that overrides the backoff (`retry_attempt` and the busy count are kept).
                self.halted = false;
                self.retry_at = None;
                self.repair_at = None;
                if matches!(self.status.notice, Some(SyncNotice::TlsUntrusted { .. }))
                    && self.http.is_some()
                {
                    self.status.notice = None;
                    self.publish();
                }
                if matches!(self.status.notice, Some(SyncNotice::LocalDataNewer { .. })) {
                    // Newer local data stays refused until a restart with a newer build.
                    self.halted = true;
                }
                self.start_poll(Trigger::Strong);
            }
            Command::Focus => {
                // While a retry is scheduled, focus waits for it and does not use up its 30 s window.
                if !self.waiting() && self.timer.focus(Instant::now()) {
                    self.start_poll(Trigger::Weak);
                }
            }
            Command::Fetch { doc, pages } => {
                self.requested.insert(doc);
                if self.downloading(doc) {
                    self.fetch_again.insert(doc, pages);
                    return;
                }
                self.preempt_background(doc).await;
                self.start_fetch(doc, pages, false);
            }
            Command::Retry(doc) => {
                if self.downloading(doc) {
                    // A download of it runs: its outcome answers the retry.
                    return;
                }
                let Some(mirror) = self.mirror() else {
                    self.emit(SyncEvent::PayloadFailed(doc));
                    return;
                };
                self.preempt_background(doc).await;
                let payload = self.requested.contains(&doc);
                self.spawn(Job::Retry { doc }, async move {
                    // Cached blobs cost nothing: only what is missing or failed is fetched again.
                    let mut result = mirror.refetch(doc).await;
                    if result.is_ok() && payload {
                        result = mirror.fetch_payload(doc, &[]).await;
                    }
                    Done::Retry { doc, result }
                });
            }
            Command::Verify => {
                // One at a time: the running one's outcome answers this request too.
                if self.is_running(|job| job == Job::Verify) {
                    return;
                }
                // None while a pairing may change the device token, and none without an account that can sync: the
                // GUI's "Verify library" learns it ended either way (B6 review M1).
                let account = self.account_job();
                let Some((auth, mirror, key)) =
                    account.filter(|_| !self.is_running(|job| job == Job::Pair))
                else {
                    self.emit(SyncEvent::VerifyFailed);
                    return;
                };
                let origin = self.server.origin();
                self.spawn(Job::Verify, async move {
                    Done::Verify(checked(&auth, &origin, &key, mirror.verify_library()).await)
                });
            }
            Command::Schedule(schedule) => self.timer.set(schedule),
            Command::Shutdown => {}
        }
    }

    async fn pair(&mut self, code: String) {
        if self.is_running(|job| job == Job::Pair) {
            tracing::debug!("a pairing is already running; the new code is ignored");
            return;
        }
        let (Some(http), Some(auth)) = (self.http.clone(), self.auth.clone()) else {
            self.emit(SyncEvent::PairFailed(PairError::Other(0)));
            return;
        };
        // The pairing can replace the device token, so nothing may be reading under /sync with it meanwhile: the
        // running poll and verify stop (a stopped poll runs again afterwards, as a follow-up).
        if self.is_running(|job| job == Job::Poll) {
            self.poll_again = Some(Trigger::Strong);
        }
        self.cancel_jobs(|job| matches!(job, Job::Poll | Job::Verify))
            .await;
        let server = self.server.clone();
        self.spawn(Job::Pair, async move {
            Done::Pair(pair_flow(http, server, auth, code).await)
        });
    }

    fn notified(&mut self, event: NotifyEvent) {
        match event {
            // Spec §6.5: on reconnect, token refresh, root poll, mirror, even while a retry is scheduled (the
            // server is reachable again); its result reschedules or clears the retry like any poll.
            NotifyEvent::Connected { first: false } => self.start_poll(Trigger::Strong),
            NotifyEvent::Connected { first: true } | NotifyEvent::Disconnected => {}
            NotifyEvent::RemoteChanged => {
                self.emit(SyncEvent::RemoteChanged);
                self.start_poll(Trigger::Weak);
            }
        }
    }

    /// Reports `Paired(info)` once per run (pairing reports it every time).
    fn announce(&mut self, info: AccountInfo) {
        if !self.announced {
            self.announced = true;
            self.emit(SyncEvent::Paired(info));
        }
    }

    fn reset_retry(&mut self) {
        self.retry_attempt = 0;
        self.busy_streak = 0;
        self.retry_at = None;
        self.repair_at = None;
    }

    async fn finished(&mut self, done: Done) {
        match done {
            Done::Keyring(result) => {
                self.status.paired = match result {
                    Ok(paired) => paired,
                    Err(error) => {
                        tracing::warn!(%error, "the keyring could not be read: not paired");
                        false
                    }
                };
                self.publish();
                self.startup_done();
            }
            Done::Open { key, wiped, result } => self.opened(key, wiped, result).await,
            Done::Wipe(results) => self.wiped(results),
            Done::Pair(Ok(info)) => {
                self.status.paired = true;
                self.adopt(&info, AfterOpen::Paired(info.clone())).await;
            }
            Done::Pair(Err(PairFailure::Refused(error))) => {
                self.emit(SyncEvent::PairFailed(error));
            }
            Done::Pair(Err(PairFailure::Pending(error))) => {
                // The code was used and the new device token is in place: paired, the account follows with the first
                // user token (on the retry this schedules, or the next trigger), whose check switches to it if it is
                // not the open one.
                tracing::warn!(%error, "paired, but the first user token failed: the account is adopted later");
                self.status.paired = true;
                if self.status.notice == Some(SyncNotice::RePairNeeded) {
                    self.status.notice = None;
                }
                // The new token is tried with the retry, not after the old one's hour.
                self.repair_at = None;
                self.publish();
                self.poll_failed(error);
                if !self.waiting() && !self.halted {
                    self.schedule_retry(None);
                }
            }
            Done::Adopt(Ok(info)) => {
                self.adopt(&info, AfterOpen::Adopted(info.clone())).await;
            }
            Done::Adopt(Err(error)) => self.poll_failed(error),
            // The follow-up a trigger left meanwhile starts in `resume`.
            Done::Poll(result) => match result {
                Ok(Checked::Done(outcome, info)) => self.poll_succeeded(outcome, info),
                Ok(Checked::OtherAccount(info)) => self.switch_to(info).await,
                Err(error) => self.poll_failed(error),
            },
            Done::Fetch {
                doc,
                background,
                partial,
                result,
            } => {
                match result {
                    Ok(()) => {
                        self.emit(SyncEvent::PayloadReady(doc));
                        if partial {
                            // The rest of the document, at background priority, before any prefetch.
                            self.queue_background(doc, true);
                        }
                    }
                    Err(error) => self.download_failed(doc, error),
                }
                if !background {
                    self.fetch_follow_up(doc);
                }
                self.pump_background();
            }
            Done::Retry { doc, result } => {
                match result {
                    Ok(()) if self.requested.contains(&doc) => {
                        self.emit(SyncEvent::PayloadReady(doc));
                    }
                    Ok(()) => {}
                    Err(error) => self.download_failed(doc, error),
                }
                self.fetch_follow_up(doc);
            }
            Done::Verify(Ok(Checked::Done(report, _))) => self.emit(SyncEvent::Verified(report)),
            Done::Verify(Ok(Checked::OtherAccount(info))) => {
                self.emit(SyncEvent::VerifyFailed);
                self.switch_to(info).await;
            }
            Done::Verify(Err(error)) => {
                self.poll_failed(error);
                self.emit(SyncEvent::VerifyFailed);
            }
            Done::Lan(lan) => self.lan = lan,
        }
    }

    /// A job ended without a result: it panicked (a bug) or was aborted. What it held is released.
    fn job_lost(&mut self, job: Option<Job>, panicked: bool) {
        if panicked {
            tracing::error!(job = ?job, "a sync job panicked");
        }
        match job {
            Some(Job::Keyring) => {
                self.status.paired = false;
                self.publish();
                self.startup_done();
            }
            Some(Job::Open) => {
                self.opening = None;
                self.open_failed();
                self.startup_done();
            }
            Some(Job::Wipe) => self.schedule_wipes(),
            Some(Job::Pair) => self.emit(SyncEvent::PairFailed(PairError::Other(0))),
            // The follow-up a trigger left meanwhile starts in `resume`.
            Some(Job::Poll) => {}
            Some(job @ (Job::Fetch { doc, .. } | Job::Retry { doc })) => {
                self.emit(SyncEvent::PayloadFailed(doc));
                if !matches!(
                    job,
                    Job::Fetch {
                        background: true,
                        ..
                    }
                ) {
                    self.fetch_follow_up(doc);
                }
                self.pump_background();
            }
            Some(Job::Verify) => self.emit(SyncEvent::VerifyFailed),
            Some(Job::Adopt | Job::Lan) | None => {}
        }
    }

    /// The device token names another account than the open one: its catalogue replaces the open one (nothing was
    /// mirrored), then it is announced and polled.
    async fn switch_to(&mut self, info: AccountInfo) {
        tracing::warn!(
            "the device token names another account than the open library: switching to that account's library"
        );
        self.adopt(&info, AfterOpen::Adopted(info.clone())).await;
    }

    fn poll_succeeded(&mut self, outcome: MirrorOutcome, info: AccountInfo) {
        let came_back = self.offline_announced;
        self.status.connected = true;
        self.offline_announced = false;
        self.reset_retry();
        if matches!(
            self.status.notice,
            Some(
                SyncNotice::ServerBusy | SyncNotice::RePairNeeded | SyncNotice::TlsUntrusted { .. }
            )
        ) {
            self.status.notice = None;
        }
        match outcome {
            MirrorOutcome::EmptyAccount => self.status.notice = Some(SyncNotice::EmptyAccount),
            _ if self.status.notice == Some(SyncNotice::EmptyAccount) => {
                let has_docs = self
                    .catalogue()
                    .is_some_and(|snapshot| !snapshot.docs.is_empty());
                if has_docs {
                    self.status.notice = None;
                }
            }
            _ => {}
        }
        self.status.last_sync_ms = Some(now_ms());
        self.publish();
        if came_back {
            self.emit(SyncEvent::Online);
        }
        // B5 ends the notification task on a dead device token or a refused account; a poll that works again
        // brings it back.
        self.start_notifications();
        self.announce(info);
        let updated = matches!(outcome, MirrorOutcome::Updated { .. });
        self.emit(SyncEvent::MirrorDone(outcome));
        if updated && self.lan {
            if let Some(snapshot) = self.catalogue() {
                for doc in prefetch::plan(&snapshot, now_ms(), self.lan) {
                    self.queue_background(doc, false);
                }
            }
            self.pump_background();
        }
    }

    fn poll_failed(&mut self, error: SyncError) {
        match error {
            SyncError::Network => {
                self.busy_streak = 0;
                let delay = self.schedule_retry(None);
                tracing::info!(%error, retry_in_ms = millis(delay), "poll failed");
                if !self.offline_announced {
                    self.status.connected = false;
                    self.offline_announced = true;
                    self.publish();
                    self.emit(SyncEvent::Offline);
                }
            }
            SyncError::Tls { fingerprint_sha256 } => {
                // Only the user can accept a certificate: no automatic retry until Sync now or a new config.
                tracing::warn!("poll failed: the server's certificate is not trusted");
                self.status.notice = Some(SyncNotice::TlsUntrusted { fingerprint_sha256 });
                self.status.connected = false;
                self.halted = true;
                self.retry_at = None;
                self.repair_at = None;
                let announce = !self.offline_announced;
                self.offline_announced = true;
                self.publish();
                if announce {
                    self.emit(SyncEvent::Offline);
                }
            }
            SyncError::Unauthorized => {
                // S12: the device token is kept; "Re-pair needed", retried hourly.
                tracing::warn!("poll failed: the device token was refused");
                self.status.notice = Some(SyncNotice::RePairNeeded);
                self.retry_at = None;
                self.repair_at = Some(Instant::now() + REPAIR_RETRY);
                self.publish();
                self.emit(SyncEvent::AuthNeeded {
                    after_restart_hint: self.server.is_rmfakecloud() && self.account.is_some(),
                });
            }
            SyncError::Status(status) if status == 403 || status >= 500 => self.server_busy(&error),
            // At least the server's Retry-After (clamped to an hour by the transport).
            SyncError::TooManyRequests { .. } => self.server_busy(&error),
            SyncError::Sync10 => {
                tracing::warn!("poll refused: the account uses sync 1.0");
                self.status.notice = Some(SyncNotice::Sync10);
                self.halted = true;
                self.retry_at = None;
                self.repair_at = None;
                self.publish();
                self.emit(SyncEvent::Sync10Refused);
            }
            SyncError::NotPaired => {
                tracing::warn!("poll failed: no device token is stored");
                self.status.paired = false;
                self.retry_at = None;
                self.repair_at = None;
                self.publish();
            }
            // A root or index that does not verify: back off like a busy server, so RemoteChanged (up to once a
            // second) does not download a bad 64 MiB root index twice each time.
            SyncError::HashMismatch
            | SyncError::CrcMismatch
            | SyncError::TooLarge
            | SyncError::Format(_) => {
                self.busy_streak = 0;
                let delay = self.schedule_retry(None);
                tracing::warn!(%error, retry_in_ms = millis(delay), "poll failed on data that did not verify");
            }
            other => {
                tracing::warn!(error = %other, "poll failed; the next trigger retries");
            }
        }
    }

    async fn unpair(&mut self, delete_cache: bool) {
        self.stop_notifications();
        // Everything but the LAN check and other accounts' deletions: a pairing is cancelled too (the keyring item
        // goes next).
        let restart_keyring = self.is_running(|job| job == Job::Keyring);
        let was_starting = self.starting;
        let opening = self.opening.take();
        self.cancel_jobs(|job| !matches!(job, Job::Lan | Job::Wipe))
            .await;
        self.starting = false;
        self.after_open = None;
        self.poll_again = None;
        self.clear_background();
        self.requested.clear();
        self.fetch_again.clear();
        // The keyring first, through `Auth` (which forgets the tokens) or directly without one (an unusable CA file).
        // While it refuses, nothing else changes: still paired, and the user is told (B6 review M6).
        let deleted = match &self.auth {
            Some(auth) => auth.unpair().await,
            None => self
                .secrets
                .delete(&self.token_key)
                .await
                .map_err(SyncError::from),
        };
        if let Err(error) = deleted {
            tracing::error!(%error, "unpair: the keyring did not delete the device token; still paired");
            self.status.notice = Some(SyncNotice::UnpairFailed);
            self.publish();
            self.emit(SyncEvent::UnpairFailed);
            // Back to how it was: what the unpair stopped starts again.
            if let Some(key) = opening {
                self.start_open(key);
            }
            self.starting = was_starting;
            if restart_keyring {
                self.start_keyring();
            }
            if !self.starting && self.status.paired && self.account.is_some() && !self.halted {
                self.start_notifications();
            }
            return;
        }
        // The account to delete: the open one, else the one being opened, else the account file's (its catalogue
        // did not open).
        let mut wipe = None;
        if delete_cache {
            wipe = self
                .account
                .as_ref()
                .map(|account| account.key.clone())
                .or(opening);
            if wipe.is_none() {
                let file = self.account_file.clone();
                wipe = blocking(move || account::read(&file)).await.ok().flatten();
            }
        }
        // The deletion is on disk before anything is reported, so a restart finishes it.
        if let Some(key) = &wipe {
            let marker = account::wipe_marker(&self.paths, key);
            let marked = match blocking(move || account::write_marker(&marker)).await {
                Ok(()) => true,
                Err(error) => {
                    tracing::error!(%error, "unpair: the deletion could not be recorded; only this run finishes it");
                    false
                }
            };
            self.wipes.insert(
                key.clone(),
                Wiping {
                    since: Instant::now(),
                    marked,
                    failed: false,
                },
            );
        }
        let file = self.account_file.clone();
        if let Err(error) = blocking(move || account::remove(&file)).await {
            tracing::warn!(%error, "unpair: the account file was not removed");
        }
        self.release_account().await;
        // At once when nothing else holds the catalogue; otherwise in the background once the GUI has dropped its
        // handles, which it does on `Unpaired`.
        if let Some(key) = wipe {
            let (paths, marker) = (
                self.paths.account_dir(&key),
                account::wipe_marker(&self.paths, &key),
            );
            let result = try_wipe(paths, marker, false).await;
            self.wiped(vec![(key, result)]);
        }
        self.status = SyncStatusSnapshot {
            server_label: self.status.server_label.clone(),
            notice: self.wipe_notice(),
            ..SyncStatusSnapshot::default()
        };
        self.announced = false;
        self.halted = false;
        self.offline_announced = false;
        self.reset_retry();
        self.next_progress = None;
        self.publish();
        self.emit(SyncEvent::Unpaired);
    }

    /// One attempt at every requested deletion of an account that is neither open nor opening (an account being
    /// opened is deleted by its open first).
    fn start_wipes(&mut self) {
        if self.is_running(|job| job == Job::Wipe) {
            return;
        }
        let open = self.account.as_ref().map(|account| &account.key);
        let attempts: Vec<(AccountKey, AccountPaths, PathBuf, bool)> = self
            .wipes
            .iter()
            .filter(|(key, _)| Some(*key) != open && Some(*key) != self.opening.as_ref())
            .map(|(key, wiping)| {
                (
                    key.clone(),
                    self.paths.account_dir(key),
                    account::wipe_marker(&self.paths, key),
                    wiping.marked,
                )
            })
            .collect();
        if attempts.is_empty() {
            return;
        }
        self.spawn(Job::Wipe, async move {
            let mut results = Vec::with_capacity(attempts.len());
            for (key, paths, marker, marked) in attempts {
                let result = try_wipe(paths, marker, marked).await;
                results.push((key, result));
            }
            Done::Wipe(results)
        });
    }

    /// Records what deletion attempts did, updates the notice, and schedules the next attempt while any is left.
    fn wiped(&mut self, results: Vec<(AccountKey, Result<bool, SyncError>)>) {
        for (key, result) in results {
            match result {
                Ok(true) => {
                    self.wipes.remove(&key);
                }
                Ok(false) => {}
                Err(error) => {
                    tracing::error!(%error, "a requested deletion of an account's data failed; it is tried again");
                    if let Some(wiping) = self.wipes.get_mut(&key) {
                        wiping.failed = true;
                    }
                }
            }
        }
        let notice = self.wipe_notice();
        let shown = self.status.notice == Some(SyncNotice::CacheNotDeleted);
        if notice.is_some() && self.status.notice.is_none() || notice.is_none() && shown {
            self.status.notice = notice;
            self.publish();
        }
        self.schedule_wipes();
    }

    /// `CacheNotDeleted` while a requested deletion has failed or has waited longer than [`OPEN_WAIT`].
    fn wipe_notice(&self) -> Option<SyncNotice> {
        self.wipes
            .values()
            .any(|wiping| wiping.failed || wiping.since.elapsed() >= OPEN_WAIT)
            .then_some(SyncNotice::CacheNotDeleted)
    }

    /// The next attempt (backing off from 50 ms to 5 s), while any deletion is left and none runs.
    fn schedule_wipes(&mut self) {
        if self.wipes.is_empty() {
            self.wipe_at = None;
            self.wipe_delay = WIPE_RETRY_FIRST;
            return;
        }
        if self.wipe_at.is_none() && !self.is_running(|job| job == Job::Wipe) {
            self.wipe_at = Some(Instant::now() + self.wipe_delay);
            self.wipe_delay = (self.wipe_delay * 2).min(WIPE_RETRY_CAP);
        }
    }

    async fn shutdown(&mut self) {
        // The handle keeps the counts, not the client: its pooled connections close with the engine (B6 review M2).
        if let Some(http) = &self.http {
            self.shared.counts.store(Arc::new(http.log().counts()));
        }
        self.stop_notifications();
        self.jobs.shutdown().await;
        self.running.clear();
        self.deferred.clear();
        self.release_account().await;
        self.status.connected = false;
        self.status.fetching = None;
        self.status.downloads.clear();
        self.publish();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use arc_swap::{ArcSwap, ArcSwapOption};
    use pl_secrets::memory::MemoryStore;

    use crate::http::HttpConfig;
    use crate::notify::PollSchedule;

    /// An engine that is never run: its state machine is driven by calling its methods. The server is
    /// unreachable (port 9 on 127.0.0.1), so a job these tests start fails without leaving the machine.
    fn engine(
        rt: &tokio::runtime::Runtime,
        schedule: PollSchedule,
    ) -> (
        Engine,
        crossbeam_channel::Receiver<SyncEvent>,
        tempfile::TempDir,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let cfg = EngineConfig {
            server: ServerKind::rmfakecloud("http://127.0.0.1:9/").unwrap(),
            http: HttpConfig {
                user_agent: "Paperline/0.0.0 (Linux)".to_owned(),
                extra_ca_pem: None,
                timeout: Duration::from_secs(1),
            },
            paths: Paths::for_tests(dir.path()),
            secrets: Arc::new(MemoryStore::new()),
            device_id: Uuid::nil(),
            schedule,
            cpu: None,
        };
        let http = Some(Arc::new(Http::new_without_proxy(&cfg.http).unwrap()));
        let shared = Arc::new(Shared {
            status: ArcSwap::from_pointee(SyncStatusSnapshot::default()),
            local: ArcSwapOption::empty(),
            http: http.as_ref().map(Arc::downgrade).unwrap_or_default(),
            counts: ArcSwap::from_pointee(crate::http::MethodCounts::default()),
            dropping: std::sync::atomic::AtomicBool::new(false),
        });
        let (events_tx, events) = crossbeam_channel::bounded(256);
        let engine = Engine::new(cfg, http, shared, events_tx, rt.handle().clone());
        (engine, events, dir)
    }

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    }

    const MANUAL: PollSchedule = PollSchedule {
        interval: None,
        at_startup: false,
    };

    #[test]
    fn an_idle_engine_arms_only_the_interval_and_a_scheduled_retry() {
        // P22: while idle the only timers are the poll interval (none when manual) and a scheduled retry.
        let rt = runtime();
        let _guard = rt.enter();
        let (mut manual, _events, _dir) = engine(&rt, MANUAL);
        manual.status.paired = true;
        assert_eq!(manual.next_deadline(), None, "manual and idle: no timer");
        assert_eq!(manual.next_progress, None, "no progress tick while idle");
        let (mut timed, _events, _dir) = engine(
            &rt,
            PollSchedule {
                interval: Some(Duration::from_secs(300)),
                at_startup: false,
            },
        );
        assert_eq!(
            timed.next_deadline(),
            None,
            "unpaired: not even the interval"
        );
        timed.status.paired = true;
        let interval = timed.next_deadline().expect("the interval");
        timed.poll_failed(SyncError::Network);
        let retry = timed.retry_at.expect("a retry");
        assert_eq!(
            timed.next_deadline(),
            Some(retry),
            "while a retry is scheduled the interval waits"
        );
        assert!(retry < interval);
        timed.poll_failed(SyncError::Tls {
            fingerprint_sha256: "ab".to_owned(),
        });
        assert_eq!(
            timed.next_deadline(),
            None,
            "an untrusted certificate stops every timer until Sync now"
        );
    }

    #[test]
    fn the_progress_tick_runs_only_while_a_transfer_runs() {
        let rt = runtime();
        let _guard = rt.enter();
        let (mut engine, _events, _dir) = engine(&rt, MANUAL);
        engine.spawn(Job::Lan, std::future::pending());
        assert_eq!(engine.next_progress, None, "the LAN check moves no data");
        let doc = DocId(Uuid::nil());
        engine.spawn(
            Job::Fetch {
                doc,
                background: false,
            },
            std::future::pending(),
        );
        assert!(engine.next_progress.is_some(), "a download arms the tick");
        engine.progress_tick();
        assert!(engine.next_progress.is_some(), "and keeps it while it runs");
        rt.block_on(engine.cancel_jobs(Job::uses_account));
        engine.progress_tick();
        assert_eq!(
            engine.next_progress, None,
            "a tick after the last transfer was cancelled does not come back"
        );
        assert!(
            engine.is_running(|job| job == Job::Lan),
            "only the jobs asked for are cancelled"
        );
    }

    #[test]
    fn busy_answers_count_in_a_row_and_other_failures_break_the_run() {
        let rt = runtime();
        let _guard = rt.enter();
        let (mut engine, _events, _dir) = engine(&rt, MANUAL);
        engine.status.paired = true;
        engine.poll_failed(SyncError::Status(503));
        engine.poll_failed(SyncError::Status(403));
        engine.poll_failed(SyncError::Network);
        engine.poll_failed(SyncError::TooManyRequests {
            retry_after_s: None,
        });
        engine.poll_failed(SyncError::Status(502));
        assert_eq!(
            engine.status.notice, None,
            "two in a row since the network failure"
        );
        engine.poll_failed(SyncError::Status(500));
        assert_eq!(engine.status.notice, Some(SyncNotice::ServerBusy));
        assert_eq!(engine.retry_attempt, 6, "every failure backs off further");
        engine.poll_failed(SyncError::Status(404));
        assert_eq!(
            engine.retry_attempt, 6,
            "another status is not retried by the engine (the next trigger is)"
        );
    }

    #[test]
    fn a_429_retry_waits_at_least_its_retry_after() {
        let rt = runtime();
        let _guard = rt.enter();
        let (mut engine, _events, _dir) = engine(&rt, MANUAL);
        let before = Instant::now();
        engine.poll_failed(SyncError::TooManyRequests {
            retry_after_s: Some(120),
        });
        let at = engine.retry_at.expect("a retry");
        assert!(
            at >= before + Duration::from_secs(120),
            "the server's wait wins over 1 s"
        );
        engine.poll_failed(SyncError::TooManyRequests {
            retry_after_s: None,
        });
        let at = engine.retry_at.expect("a retry");
        assert!(
            at <= Instant::now() + Duration::from_secs(2),
            "no Retry-After: the engine's own backoff"
        );
    }

    #[test]
    fn an_untrusted_certificate_halts_until_sync_now() {
        let rt = runtime();
        let _guard = rt.enter();
        let (mut engine, events, _dir) = engine(&rt, MANUAL);
        engine.status.paired = true;
        engine.status.connected = true;
        engine.poll_failed(SyncError::Tls {
            fingerprint_sha256: "ab".to_owned(),
        });
        assert_eq!(
            engine.status.notice,
            Some(SyncNotice::TlsUntrusted {
                fingerprint_sha256: "ab".to_owned()
            })
        );
        assert!(engine.halted && !engine.status.connected && engine.retry_at.is_none());
        assert_eq!(events.try_recv(), Ok(SyncEvent::Offline));
        engine.poll_failed(SyncError::Tls {
            fingerprint_sha256: "ab".to_owned(),
        });
        assert!(events.try_recv().is_err(), "Offline is announced once");
        engine.start_poll(Trigger::Strong);
        assert!(
            engine.running.is_empty(),
            "halted: not even a strong trigger polls"
        );
        rt.block_on(engine.command(Command::SyncNow));
        assert!(!engine.halted);
        assert_eq!(engine.status.notice, None, "Sync now tries again");
        assert!(
            engine.is_running(|job| job == Job::Adopt),
            "and polls (no account is open, so it adopts one first)"
        );
    }

    #[test]
    fn a_refused_device_token_waits_an_hour_and_holds_back_weak_triggers() {
        let rt = runtime();
        let _guard = rt.enter();
        let (mut engine, events, _dir) = engine(&rt, MANUAL);
        engine.status.paired = true;
        let before = Instant::now();
        engine.poll_failed(SyncError::Unauthorized);
        assert_eq!(engine.status.notice, Some(SyncNotice::RePairNeeded));
        assert_eq!(
            events.try_recv(),
            Ok(SyncEvent::AuthNeeded {
                after_restart_hint: false
            }),
            "no account has worked here yet"
        );
        let at = engine.repair_at.expect("the hourly retry");
        assert!(at >= before + REPAIR_RETRY && at <= Instant::now() + REPAIR_RETRY);
        assert_eq!(engine.next_deadline(), Some(at));
        engine.start_poll(Trigger::Weak);
        rt.block_on(engine.command(Command::Focus));
        assert!(
            engine.running.is_empty(),
            "focus and RemoteChanged wait for the retry"
        );
        engine.notified(NotifyEvent::Connected { first: false });
        assert!(
            engine.is_running(|job| job == Job::Adopt),
            "a reconnect polls anyway (spec §6.5)"
        );
        assert_eq!(
            engine.repair_at,
            Some(at),
            "and leaves the retry to its result"
        );
    }

    #[test]
    fn a_sync_1_0_account_is_halted_and_refused_once_per_poll() {
        let rt = runtime();
        let _guard = rt.enter();
        let (mut engine, events, _dir) = engine(&rt, MANUAL);
        engine.status.paired = true;
        engine.poll_failed(SyncError::Sync10);
        assert!(engine.halted && engine.retry_at.is_none() && engine.repair_at.is_none());
        assert_eq!(engine.status.notice, Some(SyncNotice::Sync10));
        assert_eq!(events.try_recv(), Ok(SyncEvent::Sync10Refused));
        engine.notified(NotifyEvent::RemoteChanged);
        assert!(engine.running.is_empty());
    }

    #[test]
    fn pairing_errors_map_as_the_contract_says() {
        assert_eq!(pair_error(SyncError::Status(400)), PairError::CodeRejected);
        assert_eq!(pair_error(SyncError::Network), PairError::Unreachable);
        assert_eq!(
            pair_error(SyncError::Tls {
                fingerprint_sha256: "ab".to_owned()
            }),
            PairError::TlsUntrusted {
                fingerprint_sha256: "ab".to_owned()
            }
        );
        assert_eq!(pair_error(SyncError::Sync10), PairError::Sync10);
        assert_eq!(pair_error(SyncError::Status(502)), PairError::Other(502));
        assert_eq!(
            pair_error(SyncError::TooManyRequests {
                retry_after_s: Some(5)
            }),
            PairError::Other(429)
        );
        assert_eq!(pair_error(SyncError::Unauthorized), PairError::Other(401));
        assert_eq!(pair_error(SyncError::HashMismatch), PairError::Other(0));
    }
}
