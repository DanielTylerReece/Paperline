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
//! without an account file, the adoption of its account) follows once both are done. A read that fails keeps
//! `paired` false and raises `SyncNotice::KeyringUnreadable` (the cached library stays open); Sync now reads again,
//! and a read that answers, a pairing or a completed unpair lowers it. Until the keyring has answered, downloads and
//! a verify wait for the engine's read instead of reading it themselves (after a failed read they ask for the next
//! one), so one read answers them all and its answer is handled in one place ([`Engine::keyring_read`]). A failed read
//! is remembered for B3's 30 s: requests within it fail at once, so requests in a row show no unlock prompt each; Sync
//! now reads anyway.
//!
//! **Accounts.** A pairing whose first user token fails after the device token was stored is "paired, user
//! token pending" (B3): the engine adopts the account (one `Auth::account` call) on the next trigger,
//! as it does at startup for a device token without an account file. Before a poll or a verify reads anything
//! under `/sync`, it checks that the device token names the open account (`AccountKey::derive` of the token's
//! account): a re-pairing to another account, or a keyring that changed under the account file, switches to
//! that account's catalogue instead of mirroring one account into another, and announces that account with `Paired` as
//! a pairing does, also when its catalogue does not open (G182). A pairing stops the running poll, verify and
//! adoption, and polls and adoptions wait for it, so the device token cannot change under one and no report of the
//! old token's account comes while it runs. Opening an account's catalogue is a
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
use std::sync::atomic::Ordering;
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
use crate::auth::{AccountInfo, Auth, FAILED_REFRESH_MS, boottime_ms, within};
use crate::error::SyncError;
use crate::http::Http;
use crate::mirror::{Mirror, MirrorOutcome, VerifyReport, prefetch};
use crate::notify::{self, Notifications, NotifyEvent, PollTimer};
use crate::server::ServerKind;
use crate::transport::{CpuHandoff, HttpTransport, Transport};

mod download;
mod open;
mod unpair;

use download::{Again, Downloaded};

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
    /// The keyring read: at startup, and after a read failed on Sync now or for a download or a verify that waits for
    /// it (it can wait on a wallet's unlock prompt).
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
    /// Unpair's keyring delete (it can wait on a wallet's unlock prompt).
    Unpair,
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
        result: Result<Downloaded, SyncError>,
    },
    Retry {
        doc: DocId,
        result: Result<Downloaded, SyncError>,
    },
    Verify(Result<Checked<VerifyReport>, SyncError>),
    /// Whether the server is an rmfakecloud on the LAN (prefetch rule), resolved after startup.
    Lan(bool),
    /// Per account: deleted (`true`), still held elsewhere (`false`), or why not.
    Wipe(Vec<(AccountKey, Result<bool, SyncError>)>),
    /// Whether the keyring deleted the device token, and the device-token generation when the delete started.
    Unpair {
        deleted: Result<(), SyncError>,
        generation: Option<u64>,
    },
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
    /// The token's account (a device token without an account file, a pending pairing): reported once per run, and
    /// again when it is another account than the one last reported ([`Engine::announce`]).
    Adopted(AccountInfo),
    /// The account the device token names instead of the open one (an account switch): reported as an adoption is,
    /// and also when its catalogue does not open, as a pairing is (G182).
    Switched(AccountInfo),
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
    /// The keyring read (at startup, or the one after a failed read) or the account file's catalogue is still
    /// pending: polls wait.
    starting: bool,
    /// Requested deletions that have not completed, and when the next attempt runs.
    wipes: HashMap<AccountKey, Wiping>,
    wipe_at: Option<Instant>,
    wipe_delay: Duration,
    /// An unpair's keyring delete runs (with whether to delete the account's data): polls, adoption, the notification
    /// socket and a new pairing wait for its answer.
    unpairing: Option<bool>,
    /// A pairing asked for while an unpair ran: started once it answered.
    pair_waiting: Option<String>,
    /// The account whose data the pending unpair asked to delete, and whether its request wrote that wipe marker (a
    /// refusal removes only a marker it wrote).
    unpair_wipe: Option<(AccountKey, bool)>,
    /// The pending unpair was recorded by an earlier run: its keyring delete stands in for the startup keyring read.
    unpair_at_start: bool,
    /// A verify asked for before the keyring answered: it runs, or fails, once it has (B6f fix round 1).
    verify_waiting: bool,
    /// When the last keyring read failed (`clock`). For B3's [`FAILED_REFRESH_MS`] after it, a request that needs the
    /// device token fails at once instead of reading the keyring again, so a dismissed unlock prompt is not shown again
    /// for each request in a row; Sync now reads anyway, and a read that answers forgets it (B6f fix round 2).
    keyring_failed_at: Option<i64>,
    /// The background queue waited for the keyring's answer: it is started once the answer is known.
    background_waiting: bool,
    /// Milliseconds on `CLOCK_BOOTTIME` (monotonic, counting through suspend), as `Auth`'s token windows; tests inject
    /// theirs.
    clock: fn() -> i64,
    /// Every notice that applies; `status.notice` shows the one [`precedence`] puts first (B6 re-review m3).
    notices: Vec<SyncNotice>,
    /// The last unpair was asked to delete the account's data but nothing named the account (B6 re-review m4).
    unnamed_wipe: bool,
    /// The start found recorded deletions (`.wipe` markers): an unpair it finishes again has its deletion recorded
    /// even when no account names it any more (B6 re-review R5-m2).
    wipes_found_at_start: bool,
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
    /// The account (its id) `Paired` last reported in this run; `None` before one, after an unpair and once an account
    /// switch has closed the previous account.
    announced: Option<String>,
    /// An account switch closed a library, or stopped one still opening, in this run (cleared by an unpair): what
    /// follows the account on `Paired` may still show the previous account, so an adopted account whose library does
    /// not open is reported all the same (G182).
    switched: bool,
    /// Documents whose payload was requested this session (`retry` fetches it again).
    requested: HashSet<DocId>,
    /// A newer request for a document whose priority download runs: started when that one ends (the newest
    /// request's pages; cached blobs cost nothing), so one document never downloads twice at once (B6 review M4).
    fetch_again: HashMap<DocId, Again>,
    /// Documents waiting for a background download, in order, and the same set for lookups.
    background: VecDeque<DocId>,
    queued: HashSet<DocId>,
    next_progress: Option<Instant>,
    /// The status published in this step changed: one `Progress` goes at the step's end ([`Engine::end_step`]).
    progress_due: bool,
}

/// Which notice the one slot shows: first a keyring that could not be read, because without it the GUI cannot tell a
/// paired computer from one that is not (B6f); then what stops syncing, so the reason nothing syncs stays visible while
/// `halted` is set, behind only the keyring notice (which hides it until the keyring answers); then what the user has
/// to act on; then what only informs. A notice hidden by another shows again once that one clears (B6 re-review m3).
fn precedence(notice: &SyncNotice) -> u8 {
    match notice {
        SyncNotice::KeyringUnreadable => 0,
        SyncNotice::LocalDataNewer { .. } => 1,
        SyncNotice::TlsUntrusted { .. } => 2,
        SyncNotice::Sync10 => 3,
        SyncNotice::RePairNeeded => 4,
        SyncNotice::UnpairFailed => 5,
        SyncNotice::UnpairRecordStuck => 6,
        SyncNotice::CacheNotDeleted => 7,
        SyncNotice::LocalDataUnavailable => 8,
        SyncNotice::ServerBusy => 9,
        SyncNotice::EmptyAccount => 10,
    }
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
            unpairing: None,
            pair_waiting: None,
            unpair_wipe: None,
            unpair_at_start: false,
            verify_waiting: false,
            keyring_failed_at: None,
            background_waiting: false,
            clock: boottime_ms,
            notices: Vec::new(),
            unnamed_wipe: false,
            wipes_found_at_start: false,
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
            announced: None,
            switched: false,
            requested: HashSet::new(),
            fetch_again: HashMap::new(),
            background: VecDeque::new(),
            queued: HashSet::new(),
            next_progress: None,
            progress_due: false,
        }
    }

    /// Each step (the startup, a deferred result, one wake, the shutdown) ends with [`Engine::end_step`].
    pub(crate) async fn run(mut self, mut inbox: mpsc::Receiver<Command>) {
        self.startup().await;
        self.end_step();
        loop {
            if let Some(done) = self.deferred.pop_front() {
                self.finished(done).await;
                self.after_jobs_changed();
                self.end_step();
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
            self.end_step();
        }
        self.shutdown().await;
    }

    /// Raises `notice` (replacing one of its kind); the status then shows whichever applies first. Publishing is the
    /// caller's.
    fn raise(&mut self, notice: SyncNotice) {
        let kind = std::mem::discriminant(&notice);
        self.notices.retain(|n| std::mem::discriminant(n) != kind);
        self.notices.push(notice);
        self.show_notice();
    }

    /// Clears every notice `which` selects.
    fn lower(&mut self, which: impl Fn(&SyncNotice) -> bool) {
        self.notices.retain(|n| !which(n));
        self.show_notice();
    }

    fn has_notice(&self, which: impl Fn(&SyncNotice) -> bool) -> bool {
        self.notices.iter().any(which)
    }

    fn show_notice(&mut self) {
        self.status.notice = self.notices.iter().min_by_key(|n| precedence(n)).cloned();
    }

    /// Stores the status the GUI reads at once, so it is in place before any event sent after it. When it differs
    /// from the last one published, or is the engine's first, the step's end sends one `Progress`, so a GUI that reads
    /// the status again on each event sees every change, including those no other event reports (the keyring's
    /// answer, `NotPaired`, an unpair request, `ServerBusy`, a deletion's notice; G17). The same status again stores
    /// and sends nothing. Only the engine stores the status, so the last published one is the one compared.
    ///
    /// Until the first publish `shared.status` holds the placeholder `SyncEngine::start` stored; the first publish
    /// replaces it whatever its values (G17 fix round 1) and then sets `shared.answered` (G21), so a handle that reads
    /// `answered` and then the status gets this status or a later one, never the placeholder.
    fn publish(&mut self) {
        let mut status = self.status.clone();
        status.unpair_pending = self.unpairing.is_some();
        // Only the engine writes `answered`: a relaxed load reads its own last write.
        let answered = self.shared.answered.load(Ordering::Relaxed);
        if answered && **self.shared.status.load() == status {
            return;
        }
        self.shared.status.store(Arc::new(status));
        if !answered {
            // After the store (Release; `SyncHandle::answered` loads with Acquire).
            self.shared.answered.store(true, Ordering::Release);
        }
        self.progress_due = true;
    }

    /// The end of an engine step: one `Progress` when the step published a change, after the step's own events (G17
    /// fix round 1). So a GUI that keeps state from those events (offline, the restart hint, the account) has all of
    /// a change when it reads the status again, and a full queue drops this hint rather than an event that carries
    /// data.
    fn end_step(&mut self) {
        if std::mem::take(&mut self.progress_due) {
            self.emit(SyncEvent::Progress);
        }
    }

    fn emit(&self, event: SyncEvent) {
        match self.events.try_send(event) {
            Ok(()) => {}
            Err(crossbeam_channel::TrySendError::Full(_)) => tracing::debug!(
                "sync event dropped: the GUI is not draining (the status stays authoritative)"
            ),
            // Every receiver is gone: the handles were dropped, which is how the engine stops. Nobody to tell.
            Err(crossbeam_channel::TrySendError::Disconnected(_)) => {}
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
        match job {
            Some(Job::Verify) => self.emit(SyncEvent::VerifyFailed),
            // A request or a retry the GUI asked for ends with an event (a stopped prefetch does not).
            Some(
                Job::Fetch {
                    doc,
                    background: false,
                }
                | Job::Retry { doc },
            ) => self.emit(SyncEvent::PayloadFailed(doc)),
            // Overtaken by an unpair (B6 re-review m6).
            Some(Job::Pair) => self.emit(SyncEvent::PairFailed(PairError::Other(0))),
            _ => {}
        }
    }

    fn start_notifications(&mut self) {
        if self.notifications.is_some() || self.unpairing.is_some() {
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
        if self.polls_wait() {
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
        if self.unpairing.is_some() {
            // After the unpair's answer, if it was refused.
            self.poll_again = Some(Trigger::Strong);
            return;
        }
        if self.is_running(|job| job == Job::Pair) {
            // After the pairing (the startup can end during one): its report would answer for the pairing (G182).
            self.poll_again = Some(Trigger::Strong);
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

    /// A poll waits (as one follow-up) while the startup settles, a catalogue opens, a poll runs, a pairing may change
    /// the device token, or an unpair waits for the keyring.
    fn polls_wait(&self) -> bool {
        self.starting
            || self.opening.is_some()
            || self.unpairing.is_some()
            || self.is_running(|job| matches!(job, Job::Poll | Job::Pair))
    }

    /// Starts the follow-up poll a trigger left while the startup settled, a catalogue opened or a poll ran, once
    /// none of that is the case any more.
    fn resume(&mut self) {
        // An unpair queued behind a pairing starts once that ended.
        self.start_unpair_job();
        if self.poll_again.is_some()
            && !self.polls_wait()
            && let Some(trigger) = self.poll_again.take()
        {
            self.start_poll(trigger);
        }
        if self.keyring_unknown() {
            // Requests wait for the keyring's answer. After a failed read they ask for the next one once nothing else
            // decides first (an unpair waiting for the keyring, a pairing), or fail within the failed read's memory; a
            // failed read fails them, so this never loops.
            if !self.fetch_again.is_empty() || self.verify_waiting {
                if self.keyring_refused_recently() {
                    self.fail_keyring_waiters();
                } else {
                    self.read_keyring_again();
                }
            }
            return;
        }
        self.resume_downloads();
        self.resume_verify();
        // The background queue waited for the answer (a partial request's rest); a pairing holds it as before.
        if self.background_waiting && !self.is_running(|job| job == Job::Pair) {
            self.background_waiting = false;
            self.pump_background();
        }
    }

    /// Whether a device token is held is not known: a keyring read runs, or the last one failed (`KeyringUnreadable`).
    /// Requests that need the device token (downloads, a verify) wait for the engine's read meanwhile instead of reading
    /// the keyring themselves, so the status never says the keyring could not be read while one goes on with a token,
    /// and one read at a time answers them all (B6f fix round 1).
    fn keyring_unknown(&self) -> bool {
        self.has_notice(|n| *n == SyncNotice::KeyringUnreadable)
            || self.is_running(|job| job == Job::Keyring)
    }

    /// A request that needs the device token waits for the keyring's answer: it is not known yet, and an account that
    /// can sync is open. Without one the request fails at once, as it always has, and asks for no read.
    fn waits_for_keyring(&self) -> bool {
        self.keyring_unknown()
            && self.auth.is_some()
            && self
                .account
                .as_ref()
                .is_some_and(|account| account.mirror.is_some())
    }

    /// A request that needs the device token fails at once: the keyring could not be read less than
    /// [`FAILED_REFRESH_MS`] ago (B3's memory of a failed refresh), `KeyringUnreadable` shows, and neither a read nor a
    /// pairing that would decide runs. So requests in a row (an export, opening one document after another) show no
    /// unlock prompt each; Sync now reads anyway (B6f fix round 2).
    fn keyring_refused_recently(&self) -> bool {
        self.waits_for_keyring()
            && !self.is_running(|job| matches!(job, Job::Keyring | Job::Pair))
            && self
                .keyring_failed_at
                .is_some_and(|at| within(at, (self.clock)(), FAILED_REFRESH_MS))
    }

    /// Fails every request that waited for the keyring's answer: held downloads with `PayloadFailed`, a waiting verify
    /// with `VerifyFailed`. The background queue goes with them (it would read the keyring again for nothing; the next
    /// successful poll plans prefetch again, B6f fix round 3).
    fn fail_keyring_waiters(&mut self) {
        self.drop_held_downloads();
        if std::mem::take(&mut self.verify_waiting) {
            self.emit(SyncEvent::VerifyFailed);
        }
        self.clear_background();
        self.background_waiting = false;
    }

    /// Reads the keyring again while `KeyringUnreadable` shows (Sync now, or a request that waits for it), one read at a
    /// time; not while an unpair waits for the keyring (its answer decides) or a pairing runs (its outcome decides). The
    /// startup goes on from the answer ([`Engine::keyring_read`]).
    fn read_keyring_again(&mut self) {
        if self.has_notice(|n| *n == SyncNotice::KeyringUnreadable)
            && self.unpairing.is_none()
            && !self.is_running(|job| matches!(job, Job::Keyring | Job::Pair))
        {
            self.starting = true;
            self.start_keyring();
        }
    }

    /// A keyring read ended (at startup, on Sync now, or for a request that waited for it): the one place where whether
    /// a device token is held becomes known (B6f). `Some` is the answer: `paired` follows it and `KeyringUnreadable` goes
    /// (a read that finds no device token answers too). `None` is a read that failed or ended without an answer:
    /// `paired` stays false, `KeyringUnreadable` shows and the failure is remembered ([`FAILED_REFRESH_MS`]); an answer
    /// forgets it. Published first; then, without a device token, the requests that waited fail (unless a pairing, which
    /// decides, runs; a failed read is not tried again for them), and with one `resume` starts them. The startup goes on
    /// from it.
    fn keyring_read(&mut self, answer: Option<bool>) {
        match answer {
            Some(paired) => {
                self.status.paired = paired;
                self.keyring_failed_at = None;
                self.lower(|n| *n == SyncNotice::KeyringUnreadable);
            }
            None => {
                self.status.paired = false;
                self.keyring_failed_at = Some((self.clock)());
                self.raise(SyncNotice::KeyringUnreadable);
            }
        }
        self.publish();
        if !self.status.paired && !self.is_running(|job| job == Job::Pair) {
            self.fail_keyring_waiters();
        }
        self.startup_done();
    }

    /// A verify that waited for the keyring runs once it has answered (and no pairing runs).
    fn resume_verify(&mut self) {
        if self.verify_waiting && !self.is_running(|job| job == Job::Pair) {
            self.verify_waiting = false;
            self.start_verify();
        }
    }

    /// Verifies the open account's library, or reports that it cannot: none while a pairing may change the device
    /// token, and none without an account that can sync (the GUI's "Verify library" learns it ended either way, B6
    /// review M1).
    fn start_verify(&mut self) {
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

    /// Publishes `fetching` and `downloads` when they changed (the tick calls it at most every 100 ms); the step's end
    /// sends the one `Progress` for the change.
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
            && !self.has_notice(|n| *n == SyncNotice::ServerBusy)
        {
            self.raise(SyncNotice::ServerBusy);
            self.publish();
        }
    }

    async fn command(&mut self, command: Command) {
        match command {
            Command::Pair(code) => self.pair(code).await,
            Command::Unpair { delete_cache } => self.unpair(delete_cache).await,
            Command::SyncNow => {
                // The only command that overrides the backoff (`retry_attempt` and the busy count are kept), and the
                // memory of a failed keyring read: Sync now reads the keyring whenever it could not be read.
                self.keyring_failed_at = None;
                self.halted = false;
                self.retry_at = None;
                self.repair_at = None;
                if self.has_notice(|n| matches!(n, SyncNotice::TlsUntrusted { .. }))
                    && self.http.is_some()
                {
                    self.lower(|n| matches!(n, SyncNotice::TlsUntrusted { .. }));
                    self.publish();
                }
                if self.has_notice(|n| matches!(n, SyncNotice::LocalDataNewer { .. })) {
                    // Newer local data stays refused until a restart with a newer build.
                    self.halted = true;
                }
                if self.has_notice(|n| *n == SyncNotice::KeyringUnreadable)
                    && self.unpairing.is_none()
                    && !self.is_running(|job| job == Job::Pair)
                {
                    // The keyring could not be read: Sync now, an explicit request, reads it again (a locked wallet may
                    // show its unlock prompt; focus and the interval never read it). The startup goes on from the answer,
                    // with this request as its follow-up poll; a read that runs already (one at a time, for a download
                    // or a verify) answers it.
                    self.poll_again = Some(Trigger::Strong);
                    self.read_keyring_again();
                    return;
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
                if self.keyring_refused_recently() {
                    // The keyring failed less than 30 s ago: no read (and no unlock prompt) for each request in a row.
                    self.emit(SyncEvent::PayloadFailed(doc));
                    return;
                }
                // One priority download per document at a time, none while a pairing may change the token, and none
                // until the keyring has answered: it waits for the engine's read (asking for one after a failed read)
                // instead of reading the keyring itself (B6f fix round 1).
                if self.downloading(doc)
                    || self.is_running(|job| job == Job::Pair)
                    || self.waits_for_keyring()
                {
                    self.hold(doc, Again::Fetch(pages));
                    self.read_keyring_again();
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
                if self.keyring_refused_recently() {
                    self.emit(SyncEvent::PayloadFailed(doc));
                    return;
                }
                if self.is_running(|job| job == Job::Pair) || self.waits_for_keyring() {
                    self.hold(doc, Again::Retry);
                    self.read_keyring_again();
                    return;
                }
                self.preempt_background(doc).await;
                self.start_retry(doc);
            }
            Command::Verify => {
                // One at a time: the running (or waiting) one's outcome answers this request too.
                if self.is_running(|job| job == Job::Verify) || self.verify_waiting {
                    return;
                }
                if self.keyring_refused_recently() {
                    self.emit(SyncEvent::VerifyFailed);
                    return;
                }
                if self.waits_for_keyring() {
                    // It waits for the keyring's answer, as a download does (B6f fix round 1).
                    self.verify_waiting = true;
                    self.read_keyring_again();
                    return;
                }
                self.start_verify();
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
        // A record an unpair left that could not be cleared then (R5-m1) is cleared first, or the pairing is refused:
        // the next start would otherwise unpair the new pairing.
        if self.unpairing.is_none() && !self.clear_unpair_record().await {
            self.publish();
            self.emit(SyncEvent::PairFailed(PairError::Other(0)));
            return;
        }
        if self.unpairing.is_some() {
            // Paired after the unpair, whatever the keyring answers, not before it.
            self.pair_waiting = Some(code);
            return;
        }
        let (Some(http), Some(auth)) = (self.http.clone(), self.auth.clone()) else {
            self.emit(SyncEvent::PairFailed(PairError::Other(0)));
            return;
        };
        // The pairing can replace the device token, so nothing may be reading under /sync with it meanwhile: the
        // running poll, verify and downloads stop (a stopped poll runs again afterwards, as a follow-up; a stopped
        // request ends with `PayloadFailed`), and new ones wait for the pairing (B6 re-review m1). A running adoption
        // or switch stops too, whether it waits for its user token or for its catalogue: its report of the old token's
        // account would be taken for this pairing's answer (G182). If the pairing leaves the device token as it was,
        // the follow-up adopts again.
        let adopting = matches!(
            self.after_open,
            Some(AfterOpen::Adopted(_) | AfterOpen::Switched(_))
        );
        if adopting || self.is_running(|job| matches!(job, Job::Poll | Job::Adopt)) {
            self.poll_again = Some(Trigger::Strong);
        }
        self.cancel_jobs(|job| {
            matches!(
                job,
                Job::Poll | Job::Verify | Job::Fetch { .. } | Job::Retry { .. } | Job::Adopt
            ) || (adopting && job == Job::Open)
        })
        .await;
        if adopting {
            self.opening = None;
            self.after_open = None;
        }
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

    /// Reports `Paired(info)` unless `info`'s account is the one last reported in this run: once per run, and again for
    /// each other account the engine comes to follow (a switch, G182). A pairing reports it every time.
    fn announce(&mut self, info: AccountInfo) {
        if self.announced.as_deref() != Some(info.account_id.as_str()) {
            self.announced = Some(info.account_id.clone());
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
            Done::Keyring(Ok(paired)) => self.keyring_read(Some(paired)),
            Done::Keyring(Err(error)) => {
                // `%error` is fixed text (a D-Bus error by name only): no token, item or host.
                tracing::warn!(%error, "the keyring could not be read: pairing unknown until it is read");
                self.keyring_read(None);
            }
            Done::Open { key, wiped, result } => self.opened(key, wiped, result).await,
            Done::Wipe(results) => self.wiped(results),
            Done::Unpair {
                deleted,
                generation,
            } => self.unpair_answered(deleted, generation).await,
            Done::Pair(Ok(info)) => {
                self.status.paired = true;
                // The device token is stored: whether one is held is known (`adopt` publishes on its way to `Paired`).
                self.lower(|n| *n == SyncNotice::KeyringUnreadable);
                self.adopt(&info, AfterOpen::Paired(info.clone())).await;
            }
            Done::Pair(Err(PairFailure::Refused(error))) => {
                self.emit(SyncEvent::PairFailed(error));
                if !self.status.paired && !self.is_running(|job| job == Job::Keyring) {
                    // No device token is held: requests that waited through the pairing fail now, rather than run
                    // without one or start a keyring read nobody asked for (B6f fix round 2). A read that runs still
                    // decides for them.
                    self.fail_keyring_waiters();
                }
            }
            Done::Pair(Err(PairFailure::Pending(error))) => {
                // The code was used and the new device token is in place: paired, the account follows with the first
                // user token (on the retry this schedules, or the next trigger), whose check switches to it if it is
                // not the open one.
                tracing::warn!(%error, "paired, but the first user token failed: the account is adopted later");
                self.status.paired = true;
                self.lower(|n| {
                    matches!(n, SyncNotice::RePairNeeded | SyncNotice::KeyringUnreadable)
                });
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
                    Ok(Downloaded::Done) => {
                        self.emit(SyncEvent::PayloadReady(doc));
                        if partial {
                            // The rest of the document, at background priority, before any prefetch.
                            self.queue_background(doc, true);
                        }
                    }
                    Ok(Downloaded::OtherAccount(info)) => {
                        self.emit(SyncEvent::PayloadFailed(doc));
                        self.switch_to(info).await;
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
                    Ok(Downloaded::Done) if self.requested.contains(&doc) => {
                        self.emit(SyncEvent::PayloadReady(doc));
                    }
                    Ok(Downloaded::Done) => {}
                    Ok(Downloaded::OtherAccount(info)) => {
                        self.emit(SyncEvent::PayloadFailed(doc));
                        self.switch_to(info).await;
                    }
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
            // The read ended without an answer (a panic: `cancel_jobs` and Shutdown never come here): a failed read.
            Some(Job::Keyring) => self.keyring_read(None),
            Some(Job::Open) => {
                self.opening = None;
                self.open_failed();
                self.startup_done();
            }
            Some(Job::Wipe) => self.schedule_wipes(),
            // Handled as a refusal: nothing changed (a panic; Shutdown aborts without coming here).
            // Not an answer: the request stays recorded for the next start (Shutdown aborts without coming here).
            Some(Job::Unpair) => self.unpair_lost(),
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
    /// mirrored), then it is announced with `Paired`, as a pairing's account is, and polled. It is announced also when
    /// its catalogue does not open, so nothing that follows the account on `Paired` keeps the previous one (G182).
    async fn switch_to(&mut self, info: AccountInfo) {
        tracing::warn!(
            "the device token names another account than the open library: switching to that account's library"
        );
        self.adopt(&info, AfterOpen::Switched(info.clone())).await;
    }

    fn poll_succeeded(&mut self, outcome: MirrorOutcome, info: AccountInfo) {
        let came_back = self.offline_announced;
        self.status.connected = true;
        self.offline_announced = false;
        self.reset_retry();
        // A refused unpair was reported; once syncing works on, its notice no longer applies.
        self.lower(|n| {
            matches!(
                n,
                SyncNotice::ServerBusy
                    | SyncNotice::RePairNeeded
                    | SyncNotice::TlsUntrusted { .. }
                    | SyncNotice::UnpairFailed
            )
        });
        match outcome {
            MirrorOutcome::EmptyAccount => self.raise(SyncNotice::EmptyAccount),
            _ if self.has_notice(|n| *n == SyncNotice::EmptyAccount) => {
                let has_docs = self
                    .catalogue()
                    .is_some_and(|snapshot| !snapshot.docs.is_empty());
                if has_docs {
                    self.lower(|n| *n == SyncNotice::EmptyAccount);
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
                self.raise(SyncNotice::TlsUntrusted { fingerprint_sha256 });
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
                self.raise(SyncNotice::RePairNeeded);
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
                self.raise(SyncNotice::Sync10);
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

    async fn shutdown(&mut self) {
        // The handle keeps the counts, not the client: its pooled connections close with the engine (B6 review M2).
        if let Some(http) = &self.http {
            self.shared.counts.store(Arc::new(http.log().counts()));
        }
        // A keyring delete that finished but was not read yet is completed first, so the deletion it asked for is
        // recorded and the account file goes (B6 re-review R3-m1); every other result is dropped. Nothing it would
        // start (a deletion attempt, a waiting pairing) outlives the shutdown below; a recorded deletion is finished
        // by the next start.
        self.pair_waiting = None;
        let mut answered: Vec<Done> = self
            .deferred
            .drain(..)
            .filter(|done| matches!(done, Done::Unpair { .. }))
            .collect();
        while let Some(result) = self.jobs.try_join_next_with_id() {
            if let Ok((id, done)) = result {
                self.running.remove(&id);
                if matches!(done, Done::Unpair { .. }) {
                    answered.push(done);
                }
            }
        }
        for done in answered {
            if let Done::Unpair {
                deleted,
                generation,
            } = done
            {
                self.unpair_answered(deleted, generation).await;
            }
        }
        // After the answers: a refused unpair restarts the notification socket, which goes here.
        self.stop_notifications();
        self.jobs.shutdown().await;
        self.running.clear();
        self.deferred.clear();
        self.release_account().await;
        self.status.connected = false;
        self.status.fetching = None;
        self.status.downloads.clear();
        self.publish();
        self.end_step();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use arc_swap::{ArcSwap, ArcSwapOption};
    use pl_secrets::memory::MemoryStore;
    use pl_secrets::store::SecretError;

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
            answered: std::sync::atomic::AtomicBool::new(false),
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
        assert_eq!(
            wakes(&mut engine, &events),
            (1, vec![SyncEvent::Offline]),
            "the step's own event, then one Progress at its end (G17)"
        );
        engine.poll_failed(SyncError::Tls {
            fingerprint_sha256: "ab".to_owned(),
        });
        assert_eq!(
            wakes(&mut engine, &events),
            (0, vec![]),
            "Offline is announced once (and the status did not change)"
        );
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
            wakes(&mut engine, &events),
            (
                1,
                vec![SyncEvent::AuthNeeded {
                    after_restart_hint: false
                }]
            ),
            "no account has worked here yet; the step's own event, then one Progress at its end (G17)"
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
        assert_eq!(
            wakes(&mut engine, &events),
            (1, vec![SyncEvent::Sync10Refused]),
            "the step's own event, then one Progress at its end (G17)"
        );
        engine.notified(NotifyEvent::RemoteChanged);
        assert!(engine.running.is_empty());
    }

    #[test]
    fn notices_show_by_precedence_and_a_hidden_one_comes_back() {
        // B6 re-review m3: what stops syncing wins, and lowering it shows the next one again.
        let rt = runtime();
        let _guard = rt.enter();
        let (mut engine, _events, _dir) = engine(&rt, MANUAL);
        engine.raise(SyncNotice::EmptyAccount);
        engine.raise(SyncNotice::CacheNotDeleted);
        assert_eq!(engine.status.notice, Some(SyncNotice::CacheNotDeleted));
        engine.raise(SyncNotice::UnpairFailed);
        engine.raise(SyncNotice::TlsUntrusted {
            fingerprint_sha256: "ab".to_owned(),
        });
        assert!(matches!(
            engine.status.notice,
            Some(SyncNotice::TlsUntrusted { .. })
        ));
        engine.raise(SyncNotice::TlsUntrusted {
            fingerprint_sha256: "cd".to_owned(),
        });
        assert_eq!(engine.notices.len(), 4, "one of each kind");
        engine.lower(|n| matches!(n, SyncNotice::TlsUntrusted { .. }));
        assert_eq!(engine.status.notice, Some(SyncNotice::UnpairFailed));
        engine.lower(|n| matches!(n, SyncNotice::UnpairFailed | SyncNotice::CacheNotDeleted));
        assert_eq!(engine.status.notice, Some(SyncNotice::EmptyAccount));
        engine.lower(|_| true);
        assert_eq!(engine.status.notice, None);
    }

    #[test]
    fn a_finished_unpair_is_completed_before_shutdown_drops_the_jobs() {
        // B6 re-review R3-m1: the keyring delete finished, its result is still unread when Shutdown comes; the deletion
        // is recorded and the account file goes, so a later start finishes the unpair.
        let rt = runtime();
        let _guard = rt.enter();
        let (mut engine, events, _dir) = engine(&rt, MANUAL);
        let key = AccountKey::derive(&engine.server.origin(), "someone");
        account::write(&engine.account_file, &key).unwrap();
        engine.status.paired = true;
        rt.block_on(engine.unpair(true));
        assert!(engine.is_running(|job| matches!(job, Job::Unpair)));
        // The keyring delete has finished and its result is still unread: waited for on the runtime, not assumed done
        // within 50 ms (G9).
        let delete_finished = |engine: &Engine| {
            engine
                .running
                .values()
                .all(|(job, handle)| !matches!(job, Job::Unpair) || handle.is_finished())
        };
        rt.block_on(async {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
            while !delete_finished(&engine) {
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "the keyring delete finished"
                );
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        });
        assert!(
            engine.is_running(|job| matches!(job, Job::Unpair)),
            "its result is still unread"
        );
        rt.block_on(engine.shutdown());
        assert!(
            account::wipe_marker(&engine.paths, &key).exists(),
            "the deletion is recorded"
        );
        assert!(!engine.account_file.exists());
        assert!(
            !account::unpair_marker(&engine.paths, &engine.token_key.scope).exists(),
            "the unpair's own record went with it"
        );
        assert!(events.try_iter().any(|e| e == SyncEvent::Unpaired));
    }

    #[test]
    fn an_unpair_deletes_again_when_a_device_token_came_while_it_deleted() {
        // B6 re-review R3-I1, the backstop: `Unpaired` only once no device token installed during the delete is left.
        let rt = runtime();
        let _guard = rt.enter();
        let (mut engine, events, _dir) = engine(&rt, MANUAL);
        engine.status.paired = true;
        engine.unpairing = Some(false);
        let stale = engine
            .auth
            .as_ref()
            .map(|auth| auth.device_generation() + 1);
        rt.block_on(engine.unpair_answered(Ok(()), stale));
        assert!(engine.is_running(|job| job == Job::Unpair), "deleted again");
        assert!(engine.unpairing.is_some(), "the unpair is still pending");
        assert!(
            events.try_iter().all(|e| e != SyncEvent::Unpaired),
            "not reported yet"
        );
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

    // --- B6f: SyncNotice::KeyringUnreadable ---

    /// One notice of each kind.
    fn every_notice() -> Vec<SyncNotice> {
        vec![
            SyncNotice::ServerBusy,
            SyncNotice::RePairNeeded,
            SyncNotice::Sync10,
            SyncNotice::EmptyAccount,
            SyncNotice::TlsUntrusted {
                fingerprint_sha256: "ab".into(),
            },
            SyncNotice::CacheNotDeleted,
            SyncNotice::UnpairFailed,
            SyncNotice::UnpairRecordStuck,
            SyncNotice::LocalDataUnavailable,
            SyncNotice::LocalDataNewer {
                found: 3,
                supported: 2,
            },
            SyncNotice::KeyringUnreadable,
        ]
    }

    #[test]
    fn keyring_unreadable_outranks_every_other_notice() {
        // B6f: without it the GUI cannot tell a paired computer from one that is not, and E4 keeps the library only
        // while it is the notice shown, so no other notice may hide it.
        let rt = runtime();
        let _guard = rt.enter();
        let (mut engine, _events, _dir) = engine(&rt, MANUAL);
        let all = every_notice();
        for notice in &all {
            // No wildcard arm: a new notice does not compile here until it is listed here and in `every_notice`.
            match notice {
                SyncNotice::ServerBusy
                | SyncNotice::RePairNeeded
                | SyncNotice::Sync10
                | SyncNotice::EmptyAccount
                | SyncNotice::TlsUntrusted { .. }
                | SyncNotice::CacheNotDeleted
                | SyncNotice::UnpairFailed
                | SyncNotice::UnpairRecordStuck
                | SyncNotice::LocalDataUnavailable
                | SyncNotice::LocalDataNewer { .. }
                | SyncNotice::KeyringUnreadable => {}
            }
        }
        let kinds: HashSet<_> = all.iter().map(std::mem::discriminant).collect();
        assert_eq!(kinds.len(), 11, "one notice of each kind");
        let ranks: HashSet<u8> = all.iter().map(precedence).collect();
        assert_eq!(ranks.len(), 11, "no two kinds share a rank");
        let others: Vec<SyncNotice> = all
            .into_iter()
            .filter(|n| *n != SyncNotice::KeyringUnreadable)
            .collect();
        for notice in &others {
            assert!(
                precedence(&SyncNotice::KeyringUnreadable) < precedence(notice),
                "{notice:?} must rank below KeyringUnreadable"
            );
        }
        for notice in others {
            engine.raise(notice);
        }
        assert_eq!(
            engine.status.notice,
            Some(SyncNotice::LocalDataNewer {
                found: 3,
                supported: 2
            })
        );
        engine.raise(SyncNotice::KeyringUnreadable);
        assert_eq!(engine.status.notice, Some(SyncNotice::KeyringUnreadable));
        assert_eq!(engine.notices.len(), 11);
        engine.lower(|n| *n == SyncNotice::KeyringUnreadable);
        assert_eq!(
            engine.status.notice,
            Some(SyncNotice::LocalDataNewer {
                found: 3,
                supported: 2
            }),
            "the notice it hid shows again"
        );
    }

    #[test]
    fn a_failed_keyring_read_raises_keyring_unreadable_and_an_answer_lowers_it() {
        let rt = runtime();
        let _guard = rt.enter();
        let (mut engine, _events, _dir) = engine(&rt, MANUAL);
        // Paired as the account file says, until the keyring answers.
        engine.status.paired = true;
        let locked = || Done::Keyring(Err(SyncError::Secret(SecretError::Locked)));
        rt.block_on(engine.finished(locked()));
        let published = engine.shared.status.load_full();
        assert_eq!(published.notice, Some(SyncNotice::KeyringUnreadable));
        assert!(
            !published.paired,
            "pairing is not known: `paired` stays false"
        );
        rt.block_on(engine.finished(Done::Keyring(Err(SyncError::Secret(
            SecretError::Unavailable,
        )))));
        assert_eq!(
            engine.notices.len(),
            1,
            "raised once however often a read fails"
        );
        rt.block_on(engine.finished(Done::Keyring(Ok(true))));
        let published = engine.shared.status.load_full();
        assert_eq!(published.notice, None, "a read that answers lowers it");
        assert!(published.paired);
        rt.block_on(engine.finished(locked()));
        rt.block_on(engine.finished(Done::Keyring(Ok(false))));
        let published = engine.shared.status.load_full();
        assert_eq!(
            published.notice, None,
            "a read that finds no device token also answers"
        );
        assert!(!published.paired);
    }

    #[test]
    fn a_lost_keyring_read_raises_keyring_unreadable() {
        let rt = runtime();
        let _guard = rt.enter();
        let (mut engine, _events, _dir) = engine(&rt, MANUAL);
        engine.status.paired = true;
        engine.job_lost(Some(Job::Keyring), true);
        let published = engine.shared.status.load_full();
        assert_eq!(
            published.notice,
            Some(SyncNotice::KeyringUnreadable),
            "a read that ended without an answer is a failed read"
        );
        assert!(!published.paired);
    }

    #[test]
    fn sync_now_reads_the_keyring_again_only_after_a_failed_read() {
        let rt = runtime();
        let _guard = rt.enter();
        let (mut engine, _events, _dir) = engine(&rt, MANUAL);
        let reading = |engine: &Engine| engine.is_running(|job| job == Job::Keyring);
        rt.block_on(engine.command(Command::SyncNow));
        assert!(
            !reading(&engine),
            "no keyring notice: Sync now does not read the keyring"
        );
        engine.raise(SyncNotice::KeyringUnreadable);
        engine.unpairing = Some(false);
        rt.block_on(engine.command(Command::SyncNow));
        assert!(
            !reading(&engine),
            "an unpair waits for the keyring: its answer decides"
        );
        engine.unpairing = None;
        engine.spawn(Job::Pair, std::future::pending());
        rt.block_on(engine.command(Command::SyncNow));
        assert!(!reading(&engine), "a pairing runs: its outcome decides");
        rt.block_on(engine.cancel_jobs(|job| job == Job::Pair));
        rt.block_on(engine.command(Command::SyncNow));
        assert!(reading(&engine), "the keyring is read again");
        assert!(engine.starting, "the startup goes on from its answer");
        assert_eq!(
            engine.poll_again,
            Some(Trigger::Strong),
            "with this request as its follow-up poll"
        );
        let jobs = engine.running.len();
        rt.block_on(engine.command(Command::SyncNow));
        assert_eq!(engine.running.len(), jobs, "one read at a time");
    }

    #[test]
    fn a_pairing_that_stored_its_token_lowers_keyring_unreadable() {
        let rt = runtime();
        let _guard = rt.enter();
        let (mut engine, _events, _dir) = engine(&rt, MANUAL);
        engine.raise(SyncNotice::KeyringUnreadable);
        rt.block_on(engine.finished(Done::Pair(Err(PairFailure::Pending(SyncError::Network)))));
        assert!(
            engine.status.paired,
            "the device token was stored: paired, its user token pending"
        );
        assert!(
            !engine.has_notice(|n| *n == SyncNotice::KeyringUnreadable),
            "whether a device token is held is known again"
        );
    }

    // --- G182: an account switch is announced as a pairing is ---

    /// `SOMEONE`'s account info under another account id.
    fn account_named(id: &str) -> AccountInfo {
        AccountInfo {
            account_id: id.to_owned(),
            ..someone()
        }
    }

    /// Runs the engine's jobs as the loop does until no catalogue is opening, skipping jobs a test stopped
    /// (`forget_jobs`).
    fn run_opens(rt: &tokio::runtime::Runtime, engine: &mut Engine) {
        while engine.is_running(|job| job == Job::Open) {
            match rt.block_on(engine.jobs.join_next_with_id()) {
                Some(Ok((id, done))) => {
                    if engine.running.remove(&id).is_none() {
                        continue;
                    }
                    rt.block_on(engine.finished(done));
                    engine.after_jobs_changed();
                    engine.end_step();
                }
                Some(Err(_)) => {}
                None => panic!("a catalogue opens, but no job runs"),
            }
        }
    }

    /// Puts a file where `account`'s data directory goes, so its library cannot be opened.
    fn block(engine: &Engine, account: &str) {
        let blocked = engine
            .paths
            .account_dir(&AccountKey::derive(&engine.server.origin(), account))
            .data_dir;
        std::fs::create_dir_all(blocked.parent().unwrap()).unwrap();
        std::fs::write(&blocked, b"a file where the account's directory goes").unwrap();
    }

    /// The `Paired` events so far, by account id.
    fn paired_ids(events: &crossbeam_channel::Receiver<SyncEvent>) -> Vec<String> {
        answers(events)
            .into_iter()
            .filter_map(|event| match event {
                SyncEvent::Paired(info) => Some(info.account_id),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_switch_is_announced_when_its_library_does_not_open_and_each_later_account_once() {
        // G182: the device token names another account, so the switch happened; its library that did not open is a
        // notice, and `Paired` says so as it does for a pairing (B6 review M7). An adoption that follows announces
        // its account only when it is not the one last announced.
        let rt = runtime();
        let _guard = rt.enter();
        let (mut engine, events, _dir) = engine(&rt, MANUAL);
        with_account(&mut engine);
        engine.announce(someone());
        block(&engine, "other");
        let poll = Done::Poll(Ok(Checked::OtherAccount(account_named("other"))));
        rt.block_on(engine.finished(poll));
        run_opens(&rt, &mut engine);
        assert_eq!(paired_ids(&events), [SOMEONE, "other"]);
        assert!(engine.shared.local.load().is_none(), "no library is open");
        assert!(engine.has_notice(|n| *n == SyncNotice::LocalDataUnavailable));
        // The next trigger adopts the same account (its library still does not open): not announced again.
        rt.block_on(engine.finished(Done::Adopt(Ok(account_named("other")))));
        run_opens(&rt, &mut engine);
        assert_eq!(paired_ids(&events), Vec::<String>::new());
        // The token names a third account meanwhile: it is announced once its library is open.
        rt.block_on(engine.finished(Done::Adopt(Ok(account_named("third")))));
        run_opens(&rt, &mut engine);
        assert!(engine.shared.local.load().is_some());
        assert_eq!(paired_ids(&events), ["third"]);
    }

    #[test]
    fn a_pairing_stops_an_adoption_whose_library_is_opening() {
        // G182 round 3: an adoption past its token request (its catalogue opening) stops too, so its report cannot be
        // taken for the pairing's answer; the follow-up adopts again if the pairing leaves the device token as it was.
        let rt = runtime();
        let _guard = rt.enter();
        let (mut engine, events, _dir) = engine(&rt, MANUAL);
        engine.status.paired = true;
        rt.block_on(engine.finished(Done::Adopt(Ok(someone()))));
        assert!(
            engine.is_running(|job| job == Job::Open),
            "its library opens"
        );
        rt.block_on(engine.command(Command::Pair("abcdefgh".to_owned())));
        assert!(engine.is_running(|job| job == Job::Pair));
        assert!(!engine.is_running(|job| matches!(job, Job::Open | Job::Adopt)));
        assert!(engine.opening.is_none() && engine.after_open.is_none());
        assert_eq!(engine.poll_again, Some(Trigger::Strong));
        assert!(engine.shared.local.load().is_none());
        assert_eq!(paired_ids(&events), Vec::<String>::new());
    }

    #[test]
    fn a_switch_a_refused_pairing_stopped_is_announced_when_its_retry_does_not_open() {
        // G182 round 4 (review I1, probe P1): the switch closed someone's library; a pairing stopped the switch and was
        // refused; the follow-up adopts the token's account again, and its library still does not open. It is
        // announced all the same, or the previous account's name and library would stay shown.
        let rt = runtime();
        let _guard = rt.enter();
        let (mut engine, events, _dir) = engine(&rt, MANUAL);
        with_account(&mut engine);
        engine.announce(someone());
        block(&engine, "other");
        let poll = Done::Poll(Ok(Checked::OtherAccount(account_named("other"))));
        rt.block_on(engine.finished(poll));
        assert!(
            engine.is_running(|job| job == Job::Open),
            "the switch opens other's library"
        );
        assert!(
            engine.shared.local.load().is_none(),
            "someone's library is closed"
        );
        rt.block_on(engine.command(Command::Pair("abcdefgh".to_owned())));
        forget_jobs(&mut engine, |job| job == Job::Pair);
        let refused = Done::Pair(Err(PairFailure::Refused(PairError::CodeRejected)));
        rt.block_on(engine.finished(refused));
        engine.after_jobs_changed();
        assert!(
            engine.is_running(|job| job == Job::Adopt),
            "the follow-up adopts"
        );
        forget_jobs(&mut engine, |job| job == Job::Adopt);
        rt.block_on(engine.finished(Done::Adopt(Ok(account_named("other")))));
        run_opens(&rt, &mut engine);
        assert!(engine.has_notice(|n| *n == SyncNotice::LocalDataUnavailable));
        assert_eq!(paired_ids(&events), [SOMEONE, "other"]);
    }

    #[test]
    fn after_a_failed_switch_a_third_account_whose_library_does_not_open_is_announced() {
        // G182 round 4 (review M1, probe P2): `Paired(other)` was the last report; the token names a third account,
        // whose library does not open either.
        let rt = runtime();
        let _guard = rt.enter();
        let (mut engine, events, _dir) = engine(&rt, MANUAL);
        with_account(&mut engine);
        engine.announce(someone());
        block(&engine, "other");
        block(&engine, "third");
        let poll = Done::Poll(Ok(Checked::OtherAccount(account_named("other"))));
        rt.block_on(engine.finished(poll));
        run_opens(&rt, &mut engine);
        assert_eq!(paired_ids(&events), [SOMEONE, "other"]);
        rt.block_on(engine.finished(Done::Adopt(Ok(account_named("third")))));
        run_opens(&rt, &mut engine);
        assert!(engine.shared.local.load().is_none());
        assert_eq!(paired_ids(&events), ["third"]);
    }

    #[test]
    fn no_adoption_starts_while_a_pairing_runs_at_startup() {
        // G182 round 4 (review I2, probe P3): the startup waits for the keyring; a pairing is asked for meanwhile; the
        // keyring then answers with a device token and no account is open. The adoption waits for the pairing: its
        // report would answer for the pairing.
        let rt = runtime();
        let _guard = rt.enter();
        let (mut engine, events, _dir) = engine(&rt, MANUAL);
        engine.starting = true;
        engine.status.paired = true;
        engine.spawn(Job::Keyring, std::future::pending());
        rt.block_on(engine.command(Command::Pair("abcdefgh".to_owned())));
        assert!(engine.is_running(|job| job == Job::Pair));
        forget_jobs(&mut engine, |job| job == Job::Keyring);
        rt.block_on(engine.finished(Done::Keyring(Ok(true))));
        assert!(!engine.starting, "the startup is done");
        assert!(!engine.is_running(|job| job == Job::Adopt));
        assert_eq!(
            engine.poll_again,
            Some(Trigger::Strong),
            "it adopts after the pairing"
        );
        assert_eq!(paired_ids(&events), Vec::<String>::new());
    }

    // --- B6f fix rounds 1 and 2: requests and the keyring's answer ---

    thread_local! {
        /// The injected `CLOCK_BOOTTIME` (ms) of the engines on this thread (`with_account`).
        static NOW_MS: std::cell::Cell<i64> = const { std::cell::Cell::new(1_000_000) };
    }

    fn test_clock() -> i64 {
        NOW_MS.with(std::cell::Cell::get)
    }

    fn advance(ms: i64) {
        NOW_MS.with(|now| now.set(now.get() + ms));
    }

    const SOMEONE: &str = "someone";

    /// `engine` on the injected clock, with `SOMEONE`'s catalogue open (as the account file's is at startup) and paired
    /// as the account file says.
    fn with_account(engine: &mut Engine) {
        engine.clock = test_clock;
        let key = AccountKey::derive(&engine.server.origin(), SOMEONE);
        let account = engine.paths.account_dir(&key);
        let store = StoreHandle::open(&account).unwrap();
        let blobs = BlobCache::open(&account.blobs).unwrap();
        engine.install(key, store, blobs);
        engine.status.paired = true;
    }

    /// The account a pairing with `SOMEONE` reports.
    fn someone() -> AccountInfo {
        AccountInfo {
            account_id: SOMEONE.to_owned(),
            scopes: Vec::new(),
            sync15: true,
            level: None,
            expires_ms: i64::MAX,
        }
    }

    fn locked() -> Result<bool, SyncError> {
        Err(SyncError::Secret(SecretError::Locked))
    }

    /// Keyring reads running.
    fn reads(engine: &Engine) -> usize {
        engine
            .running
            .values()
            .filter(|(job, _)| *job == Job::Keyring)
            .count()
    }

    fn fetch(rt: &tokio::runtime::Runtime, engine: &mut Engine, doc: DocId) {
        rt.block_on(engine.command(Command::Fetch {
            doc,
            pages: Vec::new(),
        }));
    }

    /// Stops the running jobs `which` selects without a result (the tests deliver one with `finished`).
    fn forget_jobs(engine: &mut Engine, which: impl Fn(Job) -> bool) {
        engine.running.retain(|_, (job, handle)| {
            let keep = !which(*job);
            if !keep {
                handle.abort();
            }
            keep
        });
    }

    /// Ends the running keyring read with `result`, as the loop does.
    fn answer_keyring(
        rt: &tokio::runtime::Runtime,
        engine: &mut Engine,
        result: Result<bool, SyncError>,
    ) {
        assert_eq!(reads(engine), 1, "a keyring read runs");
        forget_jobs(engine, |job| job == Job::Keyring);
        rt.block_on(engine.finished(Done::Keyring(result)));
        engine.after_jobs_changed();
        engine.end_step();
    }

    /// Ends the running pairing with `outcome`, as the loop does.
    fn end_pairing(
        rt: &tokio::runtime::Runtime,
        engine: &mut Engine,
        outcome: Result<AccountInfo, PairFailure>,
    ) {
        forget_jobs(engine, |job| job == Job::Pair);
        rt.block_on(engine.finished(Done::Pair(outcome)));
        engine.after_jobs_changed();
        engine.end_step();
    }

    /// The next event other than `Progress`, as `try_recv` gives it. These tests follow requests and their answers;
    /// the `Progress` a published change sends (G17) is tested on its own below.
    fn next_answer(
        events: &crossbeam_channel::Receiver<SyncEvent>,
    ) -> Result<SyncEvent, crossbeam_channel::TryRecvError> {
        loop {
            match events.try_recv() {
                Ok(SyncEvent::Progress) => {}
                other => return other,
            }
        }
    }

    /// The events so far other than `Progress`, in order.
    fn answers(events: &crossbeam_channel::Receiver<SyncEvent>) -> Vec<SyncEvent> {
        events
            .try_iter()
            .filter(|event| *event != SyncEvent::Progress)
            .collect()
    }

    /// A download of `doc` and a verify are asked for and wait (nothing answered, nothing started for them).
    fn requests_wait(
        rt: &tokio::runtime::Runtime,
        engine: &mut Engine,
        events: &crossbeam_channel::Receiver<SyncEvent>,
        doc: DocId,
    ) {
        fetch(rt, engine, doc);
        rt.block_on(engine.command(Command::Verify));
        assert!(next_answer(events).is_err(), "nothing is answered yet");
        assert!(engine.fetch_again.contains_key(&doc) && engine.verify_waiting);
        assert!(!engine.is_running(|job| job.doc().is_some() || job == Job::Verify));
    }

    /// The events so far other than `Progress`: exactly `expected`, in any order.
    fn ended(events: &crossbeam_channel::Receiver<SyncEvent>, expected: &[SyncEvent]) {
        let ended = answers(events);
        assert_eq!(ended.len(), expected.len(), "{ended:?}");
        for event in expected {
            assert!(ended.contains(event), "{event:?} in {ended:?}");
        }
    }

    /// `KeyringUnreadable` from a failed startup read, its memory over (B3's 30 s).
    fn unreadable_long_ago(rt: &tokio::runtime::Runtime, engine: &mut Engine) {
        rt.block_on(engine.finished(Done::Keyring(locked())));
        engine.after_jobs_changed();
        assert_eq!(engine.status.notice, Some(SyncNotice::KeyringUnreadable));
        advance(FAILED_REFRESH_MS);
    }

    #[test]
    fn requests_wait_for_the_keyrings_answer_and_a_read_without_a_token_fails_them() {
        // B6f fix round 1: until the keyring has answered, a download, a retry and a verify wait for the engine's one
        // read instead of reading the keyring themselves. A read that fails, or finds no device token, fails them and
        // is not tried again for them.
        let rt = runtime();
        let _guard = rt.enter();
        let (mut engine, events, _dir) = engine(&rt, MANUAL);
        let (doc, other) = (DocId(Uuid::from_u128(1)), DocId(Uuid::from_u128(2)));
        let three = [
            SyncEvent::PayloadFailed(doc),
            SyncEvent::PayloadFailed(other),
            SyncEvent::VerifyFailed,
        ];
        // Without an account that can sync, a request fails at once, as it always has, and asks for no read.
        engine.raise(SyncNotice::KeyringUnreadable);
        fetch(&rt, &mut engine, doc);
        rt.block_on(engine.command(Command::Verify));
        assert_eq!(
            answers(&events),
            [SyncEvent::PayloadFailed(doc), SyncEvent::VerifyFailed]
        );
        assert!(engine.running.is_empty() && engine.fetch_again.is_empty());
        engine.lower(|_| true);
        // The account file's catalogue is open and the startup read runs: the requests wait for it.
        with_account(&mut engine);
        engine.starting = true;
        engine.spawn(Job::Keyring, std::future::pending());
        fetch(&rt, &mut engine, doc);
        rt.block_on(engine.command(Command::Retry(other)));
        rt.block_on(engine.command(Command::Verify));
        assert!(
            next_answer(&events).is_err(),
            "nothing is answered before the keyring is"
        );
        assert_eq!(engine.running.len(), 1, "only the keyring read runs");
        assert_eq!(engine.fetch_again.len(), 2, "both downloads wait");
        // It fails: they fail with it, and no read starts for them.
        answer_keyring(&rt, &mut engine, locked());
        ended(&events, &three);
        assert_eq!(engine.status.notice, Some(SyncNotice::KeyringUnreadable));
        assert!(engine.fetch_again.is_empty());
        assert!(
            engine.running.is_empty(),
            "a failed read is not tried again for them"
        );
        // Past the failed read's memory (see the next test), a request asks for the next read; the others, and Sync
        // now, wait for that one.
        advance(FAILED_REFRESH_MS);
        fetch(&rt, &mut engine, doc);
        rt.block_on(engine.command(Command::Verify));
        rt.block_on(engine.command(Command::Retry(other)));
        rt.block_on(engine.command(Command::SyncNow));
        assert_eq!(reads(&engine), 1, "one read answers them all");
        assert_eq!(engine.running.len(), 1);
        assert_eq!(
            engine.poll_again,
            Some(Trigger::Strong),
            "Sync now is answered by that read"
        );
        assert!(next_answer(&events).is_err());
        // It finds no device token: answered (the notice goes, not paired), and they fail.
        answer_keyring(&rt, &mut engine, Ok(false));
        ended(&events, &three);
        assert_eq!(engine.status.notice, None);
        assert!(!engine.status.paired);
        assert!(engine.running.is_empty() && engine.poll_again.is_none());
    }

    #[test]
    fn a_failed_read_is_remembered_for_30_s_and_only_sync_now_reads_within_it() {
        // B6f fix round 2 (re-review I1): after a failed read, requests in a row (an export of uncached documents,
        // opening one document after another) fail at once for B3's 30 s instead of each showing the unlock prompt
        // again; Sync now reads at once and forgets the failure; a read that answers forgets it too.
        let rt = runtime();
        let _guard = rt.enter();
        let (mut engine, events, _dir) = engine(&rt, MANUAL);
        with_account(&mut engine);
        let docs: Vec<DocId> = (0..6).map(|n| DocId(Uuid::from_u128(n))).collect();
        rt.block_on(engine.finished(Done::Keyring(locked())));
        engine.after_jobs_changed();
        for &doc in &docs[..5] {
            fetch(&rt, &mut engine, doc);
            assert_eq!(next_answer(&events), Ok(SyncEvent::PayloadFailed(doc)));
        }
        rt.block_on(engine.command(Command::Retry(docs[5])));
        assert_eq!(next_answer(&events), Ok(SyncEvent::PayloadFailed(docs[5])));
        rt.block_on(engine.command(Command::Verify));
        assert_eq!(next_answer(&events), Ok(SyncEvent::VerifyFailed));
        advance(FAILED_REFRESH_MS - 1);
        fetch(&rt, &mut engine, docs[0]);
        assert_eq!(next_answer(&events), Ok(SyncEvent::PayloadFailed(docs[0])));
        assert!(
            engine.running.is_empty() && engine.fetch_again.is_empty() && !engine.verify_waiting,
            "within 30 s nothing reads the keyring and nothing waits"
        );
        // From 30 s on, a request reads again; another shares that read.
        advance(1);
        fetch(&rt, &mut engine, docs[0]);
        fetch(&rt, &mut engine, docs[1]);
        assert_eq!(reads(&engine), 1);
        assert!(next_answer(&events).is_err(), "they wait for that read");
        // It fails too: they fail with it, and the memory starts again from its end.
        answer_keyring(&rt, &mut engine, locked());
        ended(
            &events,
            &[
                SyncEvent::PayloadFailed(docs[0]),
                SyncEvent::PayloadFailed(docs[1]),
            ],
        );
        fetch(&rt, &mut engine, docs[0]);
        assert_eq!(next_answer(&events), Ok(SyncEvent::PayloadFailed(docs[0])));
        assert_eq!(reads(&engine), 0);
        // Sync now reads at once whatever the memory says, and forgets it.
        rt.block_on(engine.command(Command::SyncNow));
        assert_eq!(reads(&engine), 1, "Sync now reads at once");
        assert_eq!(engine.keyring_failed_at, None);
        answer_keyring(&rt, &mut engine, locked());
        assert!(engine.keyring_failed_at.is_some(), "remembered again");
        // A read that answers forgets a failure.
        advance(FAILED_REFRESH_MS);
        fetch(&rt, &mut engine, docs[0]);
        answer_keyring(&rt, &mut engine, Ok(true));
        assert_eq!(engine.keyring_failed_at, None);
        assert_eq!(engine.status.notice, None);
        assert!(
            engine.is_running(|job| job
                == Job::Fetch {
                    doc: docs[0],
                    background: false
                }),
            "the request that asked for the read runs"
        );
    }

    #[test]
    fn a_follow_up_and_the_background_queue_wait_for_the_keyrings_answer() {
        // B6f fix round 2 (re-review m1): a recorded unpair stands in for the startup read, so downloads run; the
        // keyring refuses its delete, the unpair is cancelled and the keyring is read. Downloads that end meanwhile
        // start neither their follow-up nor the background queue until that read has answered.
        let rt = runtime();
        let _guard = rt.enter();
        let (mut engine, events, _dir) = engine(&rt, MANUAL);
        with_account(&mut engine);
        let (doc, other) = (DocId(Uuid::from_u128(1)), DocId(Uuid::from_u128(2)));
        engine.unpairing = Some(false);
        engine.unpair_at_start = true;
        for doc in [doc, other] {
            engine.spawn(
                Job::Fetch {
                    doc,
                    background: false,
                },
                std::future::pending(),
            );
        }
        // Another request for `other`: held until its download ends.
        fetch(&rt, &mut engine, other);
        assert!(engine.fetch_again.contains_key(&other));
        let generation = engine.auth.as_ref().map(|auth| auth.device_generation());
        rt.block_on(
            engine.unpair_answered(Err(SyncError::Secret(SecretError::Locked)), generation),
        );
        assert_eq!(reads(&engine), 1, "the refused unpair reads the keyring");
        assert!(events.try_iter().any(|e| e == SyncEvent::UnpairFailed));
        // `doc` ends with part of it fetched (its rest goes to the background queue), then `other` ends.
        forget_jobs(&mut engine, |job| job.doc().is_some());
        rt.block_on(engine.finished(Done::Fetch {
            doc,
            background: false,
            partial: true,
            result: Ok(Downloaded::Done),
        }));
        engine.after_jobs_changed();
        rt.block_on(engine.finished(Done::Fetch {
            doc: other,
            background: false,
            partial: false,
            result: Ok(Downloaded::Done),
        }));
        engine.after_jobs_changed();
        ended(
            &events,
            &[SyncEvent::PayloadReady(doc), SyncEvent::PayloadReady(other)],
        );
        assert!(
            !engine.is_running(|job| job.doc().is_some()),
            "no download starts while the keyring's answer is unknown"
        );
        assert!(engine.fetch_again.contains_key(&other) && engine.queued.contains(&doc));
        // It answers: the follow-up runs, and the background queue goes on.
        answer_keyring(&rt, &mut engine, Ok(true));
        assert!(engine.is_running(|job| job
            == Job::Fetch {
                doc: other,
                background: false
            }));
        assert!(engine.is_running(|job| job
            == Job::Fetch {
                doc,
                background: true
            }));
    }

    #[test]
    fn a_request_held_through_an_unpair_ends_with_it() {
        // B6f fix round 2 (re-review m3): while an unpair waits for the keyring, requests wait for its answer.
        for refused in [false, true] {
            let rt = runtime();
            let _guard = rt.enter();
            let (mut engine, events, _dir) = engine(&rt, MANUAL);
            with_account(&mut engine);
            let doc = DocId(Uuid::from_u128(1));
            unreadable_long_ago(&rt, &mut engine);
            rt.block_on(engine.unpair(false));
            requests_wait(&rt, &mut engine, &events, doc);
            assert_eq!(reads(&engine), 0, "the unpair's answer decides first");
            let generation = engine.auth.as_ref().map(|auth| auth.device_generation());
            forget_jobs(&mut engine, |job| job == Job::Unpair);
            if refused {
                // Refused: the unpair is cancelled; the requests ask for the keyring read and run with its answer.
                rt.block_on(
                    engine.unpair_answered(Err(SyncError::Secret(SecretError::Locked)), generation),
                );
                engine.after_jobs_changed();
                assert_eq!(answers(&events), [SyncEvent::UnpairFailed]);
                assert_eq!(reads(&engine), 1);
                answer_keyring(&rt, &mut engine, Ok(true));
                assert!(engine.is_running(|job| job
                    == Job::Fetch {
                        doc,
                        background: false
                    }));
                assert!(engine.is_running(|job| job == Job::Verify));
            } else {
                // Completed: the download fails with it, and the verify (no account any more) after it.
                rt.block_on(engine.unpair_answered(Ok(()), generation));
                engine.after_jobs_changed();
                assert_eq!(
                    answers(&events),
                    [
                        SyncEvent::PayloadFailed(doc),
                        SyncEvent::Unpaired,
                        SyncEvent::VerifyFailed
                    ]
                );
                assert!(engine.running.is_empty() && !engine.verify_waiting);
            }
        }
    }

    #[test]
    fn a_request_held_through_a_pairing_runs_or_fails_with_its_outcome() {
        // B6f fix round 2 (re-review m2, m3): a pairing decides for requests that wait for the keyring. One that stored
        // a device token runs them; a refused one, with no device token held, fails them, whether the keyring answered
        // "none" during it, failed during it, or was not read during it: they neither run without a token nor start a
        // read nobody asked for. A read still running when the pairing is refused decides for them instead.
        #[derive(Debug, Clone, Copy)]
        enum Case {
            Paired,
            Pending,
            RefusedUnread,
            RefusedAfterNoToken,
            RefusedAfterFailedRead,
            RefusedWhileReading,
        }
        for case in [
            Case::Paired,
            Case::Pending,
            Case::RefusedUnread,
            Case::RefusedAfterNoToken,
            Case::RefusedAfterFailedRead,
            Case::RefusedWhileReading,
        ] {
            let rt = runtime();
            let _guard = rt.enter();
            let (mut engine, events, _dir) = engine(&rt, MANUAL);
            with_account(&mut engine);
            let doc = DocId(Uuid::from_u128(1));
            unreadable_long_ago(&rt, &mut engine);
            match case {
                Case::RefusedAfterNoToken | Case::RefusedAfterFailedRead => {
                    // The requests ask for a read; the pairing starts while it runs.
                    requests_wait(&rt, &mut engine, &events, doc);
                    assert_eq!(reads(&engine), 1);
                    engine.spawn(Job::Pair, std::future::pending());
                    let answer = match case {
                        Case::RefusedAfterNoToken => Ok(false),
                        _ => locked(),
                    };
                    answer_keyring(&rt, &mut engine, answer);
                    assert!(
                        next_answer(&events).is_err(),
                        "{case:?}: the pairing decides for them"
                    );
                    assert!(engine.fetch_again.contains_key(&doc) && engine.verify_waiting);
                }
                Case::RefusedWhileReading => {
                    // The read waits on the unlock prompt; a pairing starts and is refused before it answers.
                    requests_wait(&rt, &mut engine, &events, doc);
                    engine.spawn(Job::Pair, std::future::pending());
                    end_pairing(
                        &rt,
                        &mut engine,
                        Err(PairFailure::Refused(PairError::CodeRejected)),
                    );
                    assert_eq!(
                        answers(&events),
                        [SyncEvent::PairFailed(PairError::CodeRejected)],
                        "the read that runs decides for them"
                    );
                    answer_keyring(&rt, &mut engine, Ok(true));
                    assert!(engine.is_running(|job| job
                        == Job::Fetch {
                            doc,
                            background: false
                        }));
                    assert!(engine.is_running(|job| job == Job::Verify));
                    continue;
                }
                _ => {
                    engine.spawn(Job::Pair, std::future::pending());
                    requests_wait(&rt, &mut engine, &events, doc);
                }
            }
            assert_eq!(reads(&engine), 0, "{case:?}: no read while a pairing runs");
            let outcome = match case {
                Case::Paired => Ok(someone()),
                Case::Pending => Err(PairFailure::Pending(SyncError::Network)),
                _ => Err(PairFailure::Refused(PairError::CodeRejected)),
            };
            end_pairing(&rt, &mut engine, outcome);
            match case {
                Case::Paired | Case::Pending => {
                    assert!(
                        engine.is_running(|job| job
                            == Job::Fetch {
                                doc,
                                background: false
                            }),
                        "{case:?}"
                    );
                    assert!(engine.is_running(|job| job == Job::Verify), "{case:?}");
                }
                _ => {
                    ended(
                        &events,
                        &[
                            SyncEvent::PairFailed(PairError::CodeRejected),
                            SyncEvent::PayloadFailed(doc),
                            SyncEvent::VerifyFailed,
                        ],
                    );
                    assert!(
                        engine.running.is_empty(),
                        "{case:?}: nothing runs unpaired and no read starts"
                    );
                    assert!(engine.fetch_again.is_empty() && !engine.verify_waiting);
                }
            }
        }
    }

    #[test]
    fn a_background_queue_that_waited_for_the_keyring_is_dropped_when_no_device_token_is_held() {
        // B6f fix round 3 (re-review 2 m1): the rest of a partial download, queued while the keyring's answer was
        // unknown, is dropped with the other waiters when no device token is held, so it reads the keyring no more
        // (the next successful poll plans prefetch again).
        #[derive(Debug, Clone, Copy)]
        enum Case {
            NoToken,
            FailedRead,
            RefusedPairingAfterNoToken,
        }
        for case in [
            Case::NoToken,
            Case::FailedRead,
            Case::RefusedPairingAfterNoToken,
        ] {
            let rt = runtime();
            let _guard = rt.enter();
            let (mut engine, events, _dir) = engine(&rt, MANUAL);
            with_account(&mut engine);
            let doc = DocId(Uuid::from_u128(1));
            // A recorded unpair stands in for the startup read, so a download runs; the keyring refuses the delete and
            // is read.
            engine.unpairing = Some(false);
            engine.unpair_at_start = true;
            engine.spawn(
                Job::Fetch {
                    doc,
                    background: false,
                },
                std::future::pending(),
            );
            let generation = engine.auth.as_ref().map(|auth| auth.device_generation());
            rt.block_on(
                engine.unpair_answered(Err(SyncError::Secret(SecretError::Locked)), generation),
            );
            assert_eq!(reads(&engine), 1);
            // The download ends with part of it fetched: its rest waits in the background queue.
            forget_jobs(&mut engine, |job| job.doc().is_some());
            rt.block_on(engine.finished(Done::Fetch {
                doc,
                background: false,
                partial: true,
                result: Ok(Downloaded::Done),
            }));
            engine.after_jobs_changed();
            assert!(engine.queued.contains(&doc) && engine.background_waiting);
            match case {
                Case::NoToken => answer_keyring(&rt, &mut engine, Ok(false)),
                Case::FailedRead => answer_keyring(&rt, &mut engine, locked()),
                Case::RefusedPairingAfterNoToken => {
                    engine.spawn(Job::Pair, std::future::pending());
                    answer_keyring(&rt, &mut engine, Ok(false));
                    assert!(
                        engine.queued.contains(&doc),
                        "{case:?}: the pairing decides first"
                    );
                    end_pairing(
                        &rt,
                        &mut engine,
                        Err(PairFailure::Refused(PairError::CodeRejected)),
                    );
                }
            }
            assert!(
                !engine.is_running(|job| job.doc().is_some()),
                "{case:?}: no background download runs (it would read the keyring again for nothing)"
            );
            assert!(
                engine.background.is_empty()
                    && engine.queued.is_empty()
                    && !engine.background_waiting,
                "{case:?}: the queue went with the other waiters"
            );
            drop(events);
        }
    }

    // --- G17: every published change wakes the GUI (E4's `SyncStatus` reads the status again on each event) ---

    /// Ends the step as the loop does, then drains the events so far: how many were `Progress`, and every other one.
    /// A `Progress` comes only after the step's other events (G17 fix round 1).
    fn wakes(
        engine: &mut Engine,
        events: &crossbeam_channel::Receiver<SyncEvent>,
    ) -> (usize, Vec<SyncEvent>) {
        engine.end_step();
        let all: Vec<SyncEvent> = events.try_iter().collect();
        let first = all
            .iter()
            .position(|event| *event == SyncEvent::Progress)
            .unwrap_or(all.len());
        assert!(
            all[first..]
                .iter()
                .all(|event| *event == SyncEvent::Progress),
            "Progress comes after the step's other events: {all:?}"
        );
        (all.len() - first, all[..first].to_vec())
    }

    /// Paired as the account file says (as the startup publishes it before the keyring answers), with no event left.
    fn paired_as_the_account_file_says(
        engine: &mut Engine,
        events: &crossbeam_channel::Receiver<SyncEvent>,
    ) {
        engine.status.paired = true;
        engine.publish();
        assert!(engine.shared.status.load().paired);
        drop(wakes(engine, events));
    }

    #[test]
    fn a_published_change_sends_one_progress_and_an_unchanged_publish_sends_none() {
        let rt = runtime();
        let _guard = rt.enter();
        let (mut engine, events, _dir) = engine(&rt, MANUAL);
        let placeholder = engine.shared.status.load_full();
        assert!(!engine.shared.answered.load(Ordering::Acquire));
        engine.publish();
        assert_eq!(
            wakes(&mut engine, &events),
            (1, vec![]),
            "the first publish counts, even with the placeholder's values"
        );
        let first = engine.shared.status.load_full();
        assert!(!Arc::ptr_eq(&placeholder, &first), "and replaces it");
        assert_eq!(*first, *placeholder);
        assert!(
            engine.shared.answered.load(Ordering::Acquire),
            "G21: the engine has answered"
        );
        engine.publish();
        assert_eq!(
            wakes(&mut engine, &events),
            (0, vec![]),
            "the same status again: nothing"
        );
        assert!(
            Arc::ptr_eq(&first, &engine.shared.status.load_full()),
            "and nothing stored"
        );
        engine.status.connected = true;
        engine.publish();
        engine.status.paired = true;
        engine.publish();
        assert_eq!(
            wakes(&mut engine, &events),
            (1, vec![]),
            "two changes in one step, one Progress at its end"
        );
        assert!(engine.shared.status.load().connected && engine.shared.status.load().paired);
        engine.publish();
        engine.publish_progress();
        assert_eq!(
            wakes(&mut engine, &events),
            (0, vec![]),
            "the same status again sends nothing"
        );
        engine.unpairing = Some(false);
        engine.publish();
        assert_eq!(
            wakes(&mut engine, &events),
            (1, vec![]),
            "`unpair_pending` is part of what is compared"
        );
        assert!(engine.shared.status.load().unpair_pending);
    }

    #[test]
    fn a_failed_keyring_read_wakes_the_gui() {
        // B6f's start-up banner: the account file said paired, then the keyring read fails.
        let rt = runtime();
        let _guard = rt.enter();
        let (mut engine, events, _dir) = engine(&rt, MANUAL);
        paired_as_the_account_file_says(&mut engine, &events);
        rt.block_on(engine.finished(Done::Keyring(locked())));
        assert_eq!(wakes(&mut engine, &events), (1, vec![]));
        let published = engine.shared.status.load_full();
        assert_eq!(published.notice, Some(SyncNotice::KeyringUnreadable));
        assert!(!published.paired);
        rt.block_on(engine.finished(Done::Keyring(Ok(true))));
        assert_eq!(
            wakes(&mut engine, &events),
            (1, vec![]),
            "a read that answers lowers the notice, also with an event"
        );
        let published = engine.shared.status.load_full();
        assert_eq!(published.notice, None);
        assert!(published.paired);
    }

    #[test]
    fn a_keyring_read_without_a_device_token_wakes_the_gui() {
        let rt = runtime();
        let _guard = rt.enter();
        let (mut engine, events, _dir) = engine(&rt, MANUAL);
        paired_as_the_account_file_says(&mut engine, &events);
        rt.block_on(engine.finished(Done::Keyring(Ok(false))));
        assert_eq!(wakes(&mut engine, &events), (1, vec![]));
        assert!(!engine.shared.status.load().paired);
    }

    #[test]
    fn a_poll_without_a_device_token_wakes_the_gui() {
        let rt = runtime();
        let _guard = rt.enter();
        let (mut engine, events, _dir) = engine(&rt, MANUAL);
        paired_as_the_account_file_says(&mut engine, &events);
        engine.poll_failed(SyncError::NotPaired);
        assert_eq!(wakes(&mut engine, &events), (1, vec![]));
        assert!(!engine.shared.status.load().paired);
    }

    #[test]
    fn an_unpair_request_wakes_the_gui() {
        let rt = runtime();
        let _guard = rt.enter();
        let (mut engine, events, _dir) = engine(&rt, MANUAL);
        paired_as_the_account_file_says(&mut engine, &events);
        rt.block_on(engine.unpair(false));
        assert_eq!(wakes(&mut engine, &events), (1, vec![]));
        assert!(engine.shared.status.load().unpair_pending);
    }

    #[test]
    fn an_unpair_recorded_by_an_earlier_run_wakes_the_gui_at_start() {
        let rt = runtime();
        let _guard = rt.enter();
        let (mut engine, events, _dir) = engine(&rt, MANUAL);
        let marker = account::unpair_marker(&engine.paths, &engine.token_key.scope);
        account::write_unpair_marker(&marker, false).unwrap();
        rt.block_on(engine.startup());
        assert_eq!(wakes(&mut engine, &events), (1, vec![]));
        assert!(engine.shared.status.load().unpair_pending);
    }

    #[test]
    fn a_deletion_that_does_not_complete_wakes_the_gui() {
        let rt = runtime();
        let _guard = rt.enter();
        let (mut engine, events, _dir) = engine(&rt, MANUAL);
        let key = AccountKey::derive(&engine.server.origin(), SOMEONE);
        engine.wipes.insert(
            key.clone(),
            Wiping {
                since: Instant::now(),
                marked: true,
                failed: false,
            },
        );
        engine.wiped(vec![(key.clone(), Ok(false))]);
        assert_eq!(
            wakes(&mut engine, &events),
            (0, vec![]),
            "held elsewhere for a moment: no notice, nothing changed"
        );
        // The GUI still holds the catalogue after `OPEN_WAIT`.
        engine.wipes.get_mut(&key).unwrap().since = Instant::now()
            .checked_sub(OPEN_WAIT)
            .expect("the monotonic clock runs longer than OPEN_WAIT");
        engine.wiped(vec![(key.clone(), Ok(false))]);
        assert_eq!(wakes(&mut engine, &events), (1, vec![]));
        assert_eq!(
            engine.shared.status.load().notice,
            Some(SyncNotice::CacheNotDeleted)
        );
        engine.wiped(vec![(key, Ok(true))]);
        assert_eq!(
            wakes(&mut engine, &events),
            (1, vec![]),
            "the deletion completed: the notice goes, also with an event"
        );
        assert_eq!(engine.shared.status.load().notice, None);
    }

    #[test]
    fn a_failed_deletion_wakes_the_gui() {
        let rt = runtime();
        let _guard = rt.enter();
        let (mut engine, events, _dir) = engine(&rt, MANUAL);
        let key = AccountKey::derive(&engine.server.origin(), SOMEONE);
        engine.wipes.insert(
            key.clone(),
            Wiping {
                since: Instant::now(),
                marked: true,
                failed: false,
            },
        );
        engine.wiped(vec![(
            key,
            Err(SyncError::Store(StoreError::Corrupt("a test deletion"))),
        )]);
        assert_eq!(wakes(&mut engine, &events), (1, vec![]));
        assert_eq!(
            engine.shared.status.load().notice,
            Some(SyncNotice::CacheNotDeleted)
        );
    }

    #[test]
    fn a_busy_server_wakes_the_gui_when_its_notice_shows() {
        // The 403/429/5xx arm of `poll_failed`.
        let rt = runtime();
        let _guard = rt.enter();
        let (mut engine, events, _dir) = engine(&rt, MANUAL);
        paired_as_the_account_file_says(&mut engine, &events);
        engine.poll_failed(SyncError::Status(503));
        engine.poll_failed(SyncError::TooManyRequests {
            retry_after_s: None,
        });
        assert_eq!(
            wakes(&mut engine, &events),
            (0, vec![]),
            "two busy answers change nothing shown"
        );
        engine.poll_failed(SyncError::Status(403));
        assert_eq!(wakes(&mut engine, &events), (1, vec![]));
        assert_eq!(
            engine.shared.status.load().notice,
            Some(SyncNotice::ServerBusy)
        );
        engine.poll_failed(SyncError::Status(500));
        assert_eq!(
            wakes(&mut engine, &events),
            (0, vec![]),
            "shown already: no new event"
        );
    }

    /// The account file's catalogue fails to open with `error`: what was sent, and the published notice.
    fn open_fails(error: StoreError) -> ((usize, Vec<SyncEvent>), Option<SyncNotice>) {
        let rt = runtime();
        let _guard = rt.enter();
        let (mut engine, events, _dir) = engine(&rt, MANUAL);
        paired_as_the_account_file_says(&mut engine, &events);
        let key = AccountKey::derive(&engine.server.origin(), SOMEONE);
        engine.opening = Some(key.clone());
        rt.block_on(engine.opened(key, false, Err(OpenError::Store(error))));
        (
            wakes(&mut engine, &events),
            engine.shared.status.load().notice.clone(),
        )
    }

    #[test]
    fn local_data_from_a_newer_paperline_wakes_the_gui() {
        assert_eq!(
            open_fails(StoreError::NewerSchema {
                found: 9,
                supported: 1,
            }),
            (
                (1, vec![]),
                Some(SyncNotice::LocalDataNewer {
                    found: 9,
                    supported: 1,
                })
            )
        );
    }

    #[test]
    fn local_data_that_cannot_be_opened_wakes_the_gui() {
        assert_eq!(
            open_fails(StoreError::Corrupt("a test catalogue")),
            ((1, vec![]), Some(SyncNotice::LocalDataUnavailable))
        );
    }

    #[test]
    fn an_unpaired_start_replaces_the_placeholder_and_wakes_the_gui() {
        // G17 fix round 1 (review Important 1): no account file, no device token. Every status this engine publishes
        // equals the placeholder `SyncEngine::start` stored, and still its first publish replaces it, sets `answered`
        // (G21: what E4's `EngineGate` waits for) and sends `Progress`.
        let rt = runtime();
        let _guard = rt.enter();
        let (mut engine, events, _dir) = engine(&rt, MANUAL);
        let placeholder = engine.shared.status.load_full();
        rt.block_on(engine.startup());
        assert_eq!(wakes(&mut engine, &events), (1, vec![]));
        let published = engine.shared.status.load_full();
        assert!(!Arc::ptr_eq(&placeholder, &published));
        assert_eq!(*published, *placeholder, "the same values");
        assert!(
            engine.shared.answered.load(Ordering::Acquire),
            "G21: answered"
        );
        answer_keyring(&rt, &mut engine, Ok(false));
        assert_eq!(
            wakes(&mut engine, &events),
            (0, vec![]),
            "no device token: nothing changed"
        );
        assert!(Arc::ptr_eq(&published, &engine.shared.status.load_full()));
        assert!(
            engine.shared.answered.load(Ordering::Acquire),
            "and stays answered"
        );
    }

    #[test]
    fn shutdown_sends_progress_when_it_changes_the_status() {
        // Review Minor 3: the final publish (not connected, no transfer) wakes the GUI when it changed something.
        let rt = runtime();
        let _guard = rt.enter();
        let (mut engine, events, _dir) = engine(&rt, MANUAL);
        engine.status.connected = true;
        engine.publish();
        drop(wakes(&mut engine, &events));
        rt.block_on(engine.shutdown());
        assert_eq!(wakes(&mut engine, &events), (1, vec![]));
        assert!(!engine.shared.status.load().connected);
        let (mut idle, events, _dir) = self::engine(&rt, MANUAL);
        idle.publish();
        drop(wakes(&mut idle, &events));
        rt.block_on(idle.shutdown());
        assert_eq!(
            wakes(&mut idle, &events),
            (0, vec![]),
            "nothing changed: nothing sent"
        );
    }

    /// The messages logged on this thread while [`Messages::capture`]'s guard lives.
    #[derive(Clone)]
    struct Messages(Arc<std::sync::Mutex<Vec<String>>>);

    impl Default for Messages {
        /// A new capture, made after the process-wide interest floor (G9, `crate::test_log`).
        fn default() -> Self {
            crate::test_log::install_interest_floor();
            Messages(Arc::default())
        }
    }

    impl Messages {
        fn capture(&self) -> tracing::subscriber::DefaultGuard {
            tracing::subscriber::set_default(self.clone())
        }

        fn count(&self, message: &str) -> usize {
            self.0
                .lock()
                .unwrap()
                .iter()
                .filter(|m| *m == message)
                .count()
        }
    }

    impl tracing::Subscriber for Messages {
        fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
            true
        }
        fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
            tracing::span::Id::from_u64(1)
        }
        fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
        fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
        fn event(&self, event: &tracing::Event<'_>) {
            let mut message = String::new();
            event.record(
                &mut |field: &tracing::field::Field, value: &dyn std::fmt::Debug| {
                    if field.name() == "message" {
                        message = format!("{value:?}");
                    }
                },
            );
            self.0.lock().unwrap().push(message);
        }
        fn enter(&self, _: &tracing::span::Id) {}
        fn exit(&self, _: &tracing::span::Id) {}
    }

    const STALLED: &str =
        "sync event dropped: the GUI is not draining (the status stays authoritative)";

    #[test]
    fn a_full_queue_logs_a_stalled_gui_and_a_stopping_engine_without_receivers_logs_nothing() {
        // Review Minor 2: the events channel is disconnected when every handle is gone, which is how the engine stops;
        // the shutdown's Progress then has nobody to go to, and that is not a GUI that stopped draining.
        let rt = runtime();
        let _guard = rt.enter();
        let messages = Messages::default();
        let _capture = messages.capture();
        let (mut engine, events, _dir) = engine(&rt, MANUAL);
        for _ in 0..256 {
            engine.emit(SyncEvent::Progress);
        }
        assert_eq!(messages.count(STALLED), 0, "the queue holds 256");
        engine.emit(SyncEvent::Progress);
        assert_eq!(
            messages.count(STALLED),
            1,
            "a full queue: the GUI is not draining"
        );
        drop(events);
        engine.status.connected = true;
        engine.publish();
        engine.end_step();
        rt.block_on(engine.shutdown());
        assert_eq!(
            messages.count(STALLED),
            1,
            "no receiver left: nothing claims the GUI stalled"
        );
    }
}
