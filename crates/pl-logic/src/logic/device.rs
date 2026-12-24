// SPDX-License-Identifier: AGPL-3.0-or-later
//! The tablet behind `DeviceController` (Task E9): LAN discovery (DEV-01, spec §11.3), the SSH host
//! key, trusted on first use and confirmed again after every change (spec §11.2, index "Host key"),
//! the write-only SSH password (spec §12.2), the cached tablet information (§11.6) and the
//! read-only backup with its space estimate (§11.4, DEV-03). Error states follow spec §13.1.
//!
//! **Order.** Everything that reads or changes the SSH state (check, choose, an entered address,
//! accept or forget the key, set or remove the password, the start of a backup) runs in call order
//! on one lane: a task on the runtime that takes one command at a time from a bounded queue. A
//! check never sees half of an accept, and a password followed at once by Check signs in, in that
//! order: a password the tablet refused is sent once (the Check does not send it again, see "No
//! retry loop"), an accepted one signs in twice. Discovery and the backup copy run beside the
//! lane: Cancel must stop a scan at once, and a copy may take minutes while the user checks the
//! tablet again.
//!
//! The lane's queue is bounded; a command that does not fit is not run and the view says `busy`
//! (never a silent drop). A backup shows `estimating` and owns its cancel token from the call on,
//! until its end is shown: the end and the freed token are one step, so a Backup asked for as soon
//! as the end shows starts (G78).
//!
//! **No retry loop (spec §13.1).** A password the tablet refused is not sent again to the same
//! address and host key until the user gives a password again, removes it, or accepts a key.
//!
//! **Keyring failures.** A keyring that cannot be read is `keyringLocked`, never "no password". A
//! password the user removed (or whose key they forgot) that the keyring refused to delete stays
//! counted in `has_password`, is never read or sent, and is deleted at the next sign-in
//! (`keyringNotChanged` until then); a refused Forget keeps the key. The withdrawal is a settings
//! marker ([`WITHDRAWN_KEY`], host and key, no secret), so it survives a restart. A removed
//! password never becomes readable again silently: a marker goes only with a delete the system
//! keyring confirmed, or with a new password it stored for that key; with [`MAX_WITHDRAWN_HARD`]
//! markers waiting, a new removal is refused visibly (`withdrawalsFull`).
//!
//! **A marker speaks about the system keyring (G29).** A session whose keyring keeps nothing after
//! it (no Secret Service: memory) cannot reach the password a marker names. Its deletes clear no
//! marker, it tries no pending delete and shows no removal message, and a password given in it is
//! kept for the session even where a marker stands (the sign-in deletes before it reads).
//!
//! **A marker is recorded when the user asks, and counts until the file holds it (G29).** Remove and
//! Forget record it before their command is queued: the lane may wait minutes for an earlier
//! command's unlock prompt, and the app may be quit meanwhile. Until the lane reaches the command
//! nothing clears that marker, so a password an earlier command stores or deletes never takes the
//! request back. The settings answer whether the file holds the markers; until they say so, the
//! core's own copy is the one that counts, and it is sent again ([`MARKER_RESEND`], then every
//! [`MARKER_RESEND_SLOW`]). When the short waits are used up, the view says `withdrawalNotSaved`,
//! over every message but a key that waits for confirmation and a removal refused as full.
//!
//! **A newly confirmed key starts withdrawn (G29).** Accepting a key other than the confirmed one
//! records a marker for it first: what the keyring holds under it (left by settings that were lost,
//! by a move that failed or by a crash during a move) is deleted before a sign-in and never used,
//! unless a password is moved to it or given with it. A move that fails marks the old key's
//! password.
//!
//! **Pending deletes are tried again** at the end of every command in which the keyring worked, of
//! every Check and Backup that did not find it locked or gone, and at the start once the keyring
//! gave a password back (a locked keyring also answers a search that finds nothing, and its unlock
//! prompt would be nobody's action then): the oldest first, at most [`MAX_WITHDRAWN`] a time,
//! stopping at a locked keyring (each try may ask the user again). So what waits goes away once the
//! keyring accepts deletes, whichever key is confirmed by then. A delete that waits for an earlier
//! key is `oldPasswordKept`: Remove acts on the confirmed key, a Check helps.
//!
//! **Identity (spec §11.3 step 2).** A device whose model is not a known reMarkable is shown with
//! `notATablet` and never backed up (no estimate either).
//!
//! **Settings.** This core writes `tablet.address` (a chosen address) and `tablet.host_key_fp`
//! (accept and forget) and reads its own writes back before the settings show them (the app's
//! settings actor applies writes on its own thread). `tablet.address` also changes when the user
//! types it in Settings: the bridge calls [`DeviceCore::address_changed`] after every settings
//! change, and the core compares the setting with the value it last saw or wrote.
//!
//! **Privacy (spec §13.3).** Logs carry ids, enums and counts: never the address, a banner, a
//! fingerprint, a path or tablet output. `DeviceView`'s and `CandidateView`'s `Debug` leave the
//! same fields out. The password is a [`Secret`] from the first statement of
//! `DeviceController.setPassword` on and reaches only the keyring and the SSH sign-in.
use std::fmt;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::time::{Duration, Instant};

use pl_device::backup::{
    self, BackupPhase, BackupPlan, BackupProgress, BackupReceipt, BackupSet, BackupSummary,
    FileKind,
};
use pl_device::discover::{self, Candidate, DiscoveryConfig, FoundBy, Network};
use pl_device::error::DeviceError;
use pl_device::ssh::info::{load_cached, save_cached};
use pl_device::ssh::{SshConfig, SshSession, TabletInfo, TabletModel};
use pl_secrets::secret::{Secret, SecretKey, SecretKind};
use pl_secrets::store::{BoxFuture, SecretError, SecretStore};
use tokio::sync::{Notify, mpsc, watch};
use tokio_util::sync::CancellationToken;

use super::SettingsAccess;

/// Settings key of the tablet's address (CA55).
pub const ADDRESS_KEY: &str = "tablet.address";
/// Settings key of the confirmed host-key fingerprint (`SHA256:…`; empty: none confirmed).
pub const HOST_KEY_KEY: &str = "tablet.host_key_fp";
/// Settings key of the backup folder (empty: [`DeviceEnv::default_backup_dir`]; CA55).
pub const BACKUP_DIR_KEY: &str = "tablet.backup_dir";
/// Settings key of the withdrawal markers (fix round 2, controller ruling): `host fingerprint`
/// pairs separated by `;`, one per tablet key whose password the user asked to delete while the
/// keyring refused (or has not answered yet), or that was confirmed without a password moved or
/// given to it (G29). No secret is ever written here. While a marker names a key, the password
/// stored for it is never read for a sign-in, and the delete is retried (see the module's "Pending
/// deletes"); it survives a restart.
pub const WITHDRAWN_KEY: &str = "tablet.password_withdrawn";
/// Most discovered hosts kept: a scan of a wide subnet may report more SSH servers with the
/// tablet's banner than a list of choices should hold.
pub const MAX_CANDIDATES: usize = 64;
/// Most backup folders kept (newest first): pl-device's listing bound, so the list holds every
/// folder `list_backups` returns (G26).
pub const MAX_BACKUPS: usize = backup::LIST_MAX;

/// Longest stored fingerprint used (an `SHA256:` fingerprint has 50 characters); a longer one, or
/// one that is not printable ASCII, counts as none (the settings file is user-editable).
const MAX_FINGERPRINT_LEN: usize = 128;
/// Longest host name (RFC 1035).
const MAX_HOST_LEN: usize = 253;
/// Withdrawal markers kept before a new withdrawal retries the oldest one's delete: a marker is
/// removed only when its delete succeeded, never dropped while its password may still be in the
/// keyring. Also the most deletes one command retries.
const MAX_WITHDRAWN: usize = 8;
/// Most withdrawal markers held when the keyring keeps refusing deletes: past it a new withdrawal
/// is refused visibly (`withdrawalsFull`): the removal did not happen, and the user is told.
const MAX_WITHDRAWN_HARD: usize = 64;
/// How long the settings may take to say whether the file holds the markers; then they are sent
/// again (a disk that hangs).
const MARKER_ANSWER: Duration = Duration::from_secs(2);
/// The waits before markers the file does not hold are sent again. When the last of them did not
/// help either, the view says `withdrawalNotSaved`.
const MARKER_RESEND: [Duration; 4] = [
    Duration::from_millis(250),
    Duration::from_millis(500),
    Duration::from_secs(1),
    Duration::from_secs(2),
];
/// The wait between two sends after that, until the file holds the markers.
const MARKER_RESEND_SLOW: Duration = Duration::from_secs(10);
/// Longest backup folder setting used.
const MAX_DIR_LEN: usize = 4096;
/// Commands waiting for the lane. A command that finds the queue full is not run: the view says
/// so (message `busy`), and a backup asked for then ends `failed`.
pub const LANE_DEPTH: usize = 64;
/// Most `backupFinished` signals one drain sends ([`backup_signals`]): the counter moves by one
/// per finished backup, so only a hostile seam value could ask for more.
pub const MAX_FINISH_SIGNALS: u64 = 8;
/// Within one phase, backup progress replaces the view at most this often.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);

/// The message table (plan wording unless the plan cites the spec; `%1` = the fingerprint). E2's
/// `Gates.device` holds the same texts (`tst_device.qml` compares every id).
const MESSAGES: [(&str, &str); 25] = [
    ("noAddress", "Enter the tablet's address or press Discover."),
    (
        "notFound",
        "Wake the tablet and check it is on the same Wi-Fi, or enter its address.",
    ),
    ("unreachable", "The tablet did not answer on port 22."),
    ("confirmHostKey", "Confirm the tablet's SSH key: %1"),
    (
        "hostKeyChanged",
        "The tablet's SSH key changed. This happens after a tablet software update. Confirm the new key: %1",
    ),
    ("passwordNeeded", "Enter the tablet's SSH password."),
    ("authFailed", "Authentication failed"),
    ("incomplete", "Backup incomplete"),
    ("noSpace", "Not enough free space for the backup."),
    (
        "mismatch",
        "Some files changed during the backup. Leave the tablet idle and back up again.",
    ),
    ("backupFailed", "The backup failed."),
    (
        "refused",
        "The tablet refused a read; Paperline made no change.",
    ),
    (
        "notATablet",
        "The device at this address did not identify as a reMarkable tablet.",
    ),
    (
        "discoverNote",
        "Discovery scans your local network and asks your configured DNS resolver for the name remarkable; entering the tablet's address skips the lookup.",
    ),
    // E9 fix round 1 (plan wording; Gates.device holds the same texts).
    (
        "keyringLocked",
        "Paperline can't read the system keyring (it is locked or not available). Unlock the keyring, then check the tablet again.",
    ),
    (
        "keyringNotChanged",
        "Paperline could not change the password in the system keyring. Unlock the keyring and try again.",
    ),
    (
        "busy",
        "Paperline is still busy with the tablet. Try again in a moment.",
    ),
    // E9 fix round 3 (plan wording).
    (
        "withdrawalsFull",
        "Paperline could not remove the password: the system keyring refused, and too many earlier removals are still waiting. Unlock the keyring and try again.",
    ),
    // G29: a withdrawal the settings file does not hold, and one that waits for an earlier key.
    (
        "withdrawalNotSaved",
        "The system keyring refused to delete the tablet's password, and Paperline could not save the removal in its settings. Until you quit, Paperline does not use the password; after a restart it may use it again. Unlock the keyring, then check the tablet again.",
    ),
    (
        "oldPasswordKept",
        "Paperline could not delete the password stored for the tablet's previous SSH key: the system keyring refused. Paperline does not use that password. Unlock the keyring, then check the tablet again.",
    ),
    // G46: which kind of file changed during a backup that did not verify (`backup_changed`).
    (
        "changedDocuments",
        "Documents on the tablet changed during the backup.",
    ),
    (
        "changedSearchIndex",
        "The tablet's search index changed during the backup. The tablet updates it in the background after it is used.",
    ),
    (
        "changedSettings",
        "The tablet's settings changed during the backup.",
    ),
    (
        "changedOther",
        "Other files on the tablet changed during the backup.",
    ),
    // G39: the backup folder, or part of it, could not be read (`backups_message`, never `message`).
    (
        "backupsUnreadable",
        "Paperline could not read the backup folder, so backups may be missing from this list.",
    ),
];

/// Every message id, in table order. `tst_device.qml` mirrors this list and compares each text
/// with `Gates.device`. `discoverNote` is static text under Discover, never a state's message;
/// `backupsUnreadable` is the backup list's own (`DeviceView::backups_message`).
pub const MESSAGE_IDS: &[&str] = &[
    "noAddress",
    "notFound",
    "unreachable",
    "confirmHostKey",
    "hostKeyChanged",
    "passwordNeeded",
    "authFailed",
    "incomplete",
    "noSpace",
    "mismatch",
    "backupFailed",
    "refused",
    "notATablet",
    "discoverNote",
    "keyringLocked",
    "keyringNotChanged",
    "busy",
    "withdrawalsFull",
    "withdrawalNotSaved",
    "oldPasswordKept",
    "changedDocuments",
    "changedSearchIndex",
    "changedSettings",
    "changedOther",
    "backupsUnreadable",
];

/// The values of each view field that holds an id.
const STATES: [&str; 5] = ["idle", "discovering", "found", "notFound", "multiple"];
const FOUND_BY: [&str; 3] = ["", "lanScan", "manual"];
const SSH_STATES: [&str; 6] = [
    "notChecked",
    "waiting",
    "reachable",
    "authNeeded",
    "hostKeyUnknown",
    "hostKeyChanged",
];
const BACKUP_STATES: [&str; 6] = [
    "idle",
    "estimating",
    "running",
    "verified",
    "failed",
    "incomplete",
];
const BACKUP_PHASES: [&str; 6] = [
    "",
    "hashing",
    "copying",
    "verifying",
    "rechecking",
    "recopying",
];
/// The `changed…` message ids `backup_changed` may hold, in `FileKind` order.
const CHANGED_IDS: [&str; 4] = [
    "changedDocuments",
    "changedSearchIndex",
    "changedSettings",
    "changedOther",
];
/// The values `backups_message` may hold (G39).
const BACKUPS_MESSAGES: [&str; 2] = ["", "backupsUnreadable"];

/// What `DeviceController` shows. `Default` is the empty view; a [`DeviceCore`] starts from
/// `idle`, `notChecked` and `idle`. `Debug` leaves out the address, the banners, the fingerprints
/// and the paths (spec §13.3).
#[derive(Clone, PartialEq, Default)]
pub struct DeviceView {
    /// `idle`, `discovering`, `found`, `notFound` or `multiple` (discovery).
    pub state: &'static str,
    /// The hosts the last discovery found (at most [`MAX_CANDIDATES`]).
    pub candidates: Vec<CandidateView>,
    /// The tablet's address (`tablet.address` when it is a valid address).
    pub address: String,
    /// `""`, `lanScan` or `manual`: how the address was obtained.
    pub found_by: &'static str,
    /// `notChecked`, `waiting`, `reachable`, `authNeeded`, `hostKeyUnknown` or `hostKeyChanged`.
    pub ssh: &'static str,
    /// The confirmed fingerprint; while a key waits for confirmation, the one the tablet presented.
    pub host_key_fingerprint: String,
    /// The confirmed fingerprint while a changed key waits for confirmation, else `""`.
    pub previous_host_key_fingerprint: String,
    /// The tablet's model (its product name, or the cleaned model string of an unknown device).
    pub model: String,
    /// The tablet's software version.
    pub software: String,
    /// When the model and software were read (ms since the epoch).
    pub info_read_ms: Option<i64>,
    /// A password is in the keyring for the confirmed key, or kept until a key is accepted.
    pub has_password: bool,
    /// A message id of [`message_text`], or `""`.
    pub message: &'static str,
    /// `idle`, `estimating`, `running`, `verified`, `failed` or `incomplete`.
    pub backup_state: &'static str,
    /// `""`, `hashing`, `copying`, `verifying`, `rechecking` or `recopying` (a retry pass: the
    /// tablet hashes every file again, then the files that changed are copied again).
    pub backup_phase: &'static str,
    /// The retry pass shown, from 1 to `pl_device::backup::RETRY_PASSES`; 0 outside them. The
    /// retry passes share one `backup_done` / `backup_total` figure.
    pub backup_pass: u32,
    /// Bytes done in the current phase (the whole phase once a backup finished).
    pub backup_done: u64,
    /// Bytes the current phase covers.
    pub backup_total: u64,
    /// The folder of the backup that finished (verified or not), else `""`.
    pub backup_path: String,
    /// What kind of file changed during the backup that finished, one message id per kind
    /// (`changedDocuments`, `changedSearchIndex`, `changedSettings`, `changedOther`, in that
    /// order); empty while a backup runs and after one in which nothing changed.
    pub backup_changed: Vec<&'static str>,
    /// Every backup folder under the backup folder, newest first (at most [`MAX_BACKUPS`]).
    pub backups: Vec<BackupSummary>,
    /// The backup folder holds more backup folders than `backups` lists (more than
    /// [`MAX_BACKUPS`]): their total is a lower bound (G39).
    pub backups_cut: bool,
    /// `backupsUnreadable` when the backup folder, or part of it, could not be read, or the folder
    /// chosen in the settings is not there (`backups` may leave some out, and their total is a
    /// lower bound), else `""` (G39; a message id of [`message_text`]). A default folder not made
    /// yet is `""`: no backups.
    pub backups_message: &'static str,
    /// Backups that ended (`verified`, `failed` or `incomplete`, a refused start included) since
    /// the core started: `backupFinished` is emitted once per increment ([`backup_signals`]), so a
    /// backup that starts and ends between two drains, or the same failure twice, still signals.
    pub backups_finished: u64,
}

impl fmt::Debug for DeviceView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DeviceView")
            .field("state", &self.state)
            .field("candidates", &self.candidates.len())
            .field("address", &redacted(&self.address))
            .field("found_by", &self.found_by)
            .field("ssh", &self.ssh)
            .field(
                "host_key_fingerprint",
                &redacted(&self.host_key_fingerprint),
            )
            .field(
                "previous_host_key_fingerprint",
                &redacted(&self.previous_host_key_fingerprint),
            )
            .field("model", &self.model)
            .field("software", &self.software)
            .field("info_read_ms", &self.info_read_ms)
            .field("has_password", &self.has_password)
            .field("message", &self.message)
            .field("backup_state", &self.backup_state)
            .field("backup_phase", &self.backup_phase)
            .field("backup_pass", &self.backup_pass)
            .field("backup_done", &self.backup_done)
            .field("backup_total", &self.backup_total)
            .field("backup_path", &redacted(&self.backup_path))
            .field("backup_changed", &self.backup_changed)
            .field("backups", &self.backups.len())
            .field("backups_cut", &self.backups_cut)
            .field("backups_message", &self.backups_message)
            .field("backups_finished", &self.backups_finished)
            .finish()
    }
}

/// One host a discovery found. `Debug` leaves out the address and the banner.
#[derive(Clone, PartialEq, Default)]
pub struct CandidateView {
    /// Its address.
    pub address: String,
    /// The first line its SSH server sent.
    pub banner: String,
    /// `lanScan` or `manual`.
    pub found_by: &'static str,
}

impl fmt::Debug for CandidateView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CandidateView")
            .field("address", &redacted(&self.address))
            .field("banner", &redacted(&self.banner))
            .field("found_by", &self.found_by)
            .finish()
    }
}

/// `"<redacted>"` for a value that is set, `""` for an empty one (a `Debug` field).
fn redacted(value: &str) -> &'static str {
    if value.is_empty() { "" } else { "<redacted>" }
}

/// What a [`DeviceCore`] works with.
pub struct DeviceEnv {
    /// The settings (`tablet.address`, `tablet.host_key_fp`, `tablet.backup_dir`, the cached
    /// tablet information).
    pub settings: Arc<dyn SettingsAccess>,
    /// The keyring: one `SshPassword` secret per confirmed host key (scope = the fingerprint).
    pub secrets: Arc<dyn SecretStore>,
    /// The runtime every task of the core runs on.
    pub rt: tokio::runtime::Handle,
    /// Called after every change of the view (the bridge pokes its notifier).
    pub on_change: Box<dyn Fn() + Send + Sync>,
    /// `None`: the real LAN through `discover`; tests pass a `FakeNetwork`.
    pub network: Option<Arc<dyn Network>>,
    /// The tablet's SSH port: 22 in the app, `PAPERLINE_SEAM_SSH_PORT` in test-seams builds (CA34).
    pub ssh_port: u16,
    /// Where backups go when `tablet.backup_dir` is not set (`<XDG data>/paperline/tablet-backups`
    /// in the app, OD-E9-1).
    pub default_backup_dir: PathBuf,
    /// Discovery limits.
    pub discovery: DiscoveryConfig,
}

/// The tablet: its view, and the commands that change it. Every command returns at once (O(1)):
/// it queues a lane command, spawns one task on [`DeviceEnv::rt`] or cancels a token.
pub struct DeviceCore {
    env: DeviceEnv,
    view: Mutex<DeviceView>,
    /// A password given while no key is confirmed (stored when one is accepted), one the keyring
    /// did not take, or one given while the keyring keeps nothing after the session (memory: a
    /// marker there speaks about the system keyring and stays); the last two are used for this
    /// session. Never logged, never in the view.
    pending_password: Mutex<Option<Secret>>,
    /// The running discovery, if any.
    discover_cancel: Mutex<Option<CancellationToken>>,
    /// The running backup, if any (set from its start to its end).
    backup_cancel: Mutex<Option<CancellationToken>>,
    /// When backup progress last replaced the view.
    last_progress: Mutex<Instant>,
    /// The lane's queue.
    lane: mpsc::Sender<Op>,
    /// A `Check` waits in the lane's queue (it reads the newest inputs when it runs, so a second
    /// one is not queued).
    check_queued: AtomicBool,
    /// `tablet.address` as this core last saw or wrote it (set by the settings write itself, on
    /// the settings' own thread), for [`DeviceCore::address_changed`].
    known_address: Arc<Mutex<String>>,
    /// Bumped by every password change in the lane, so the start-up keyring read never overwrites
    /// a newer answer.
    password_epoch: AtomicU64,
    /// The withdrawal markers, shared by the lane, the calls that record a removal and the
    /// settings' answers.
    markers: Arc<MarkerState>,
    /// One send of the markers at a time, so the settings get the values in the order they were
    /// made.
    marker_send: Mutex<()>,
    /// This core's last `tablet.host_key_fp` write until the settings show it.
    fingerprint_written: Mutex<Option<String>>,
    /// The keyring has answered: it is open, so its `persistent()` is its own.
    keyring_open: AtomicBool,
    /// Bumped by every discovery start and cancel; a scan's result counts only for its own epoch.
    discover_epoch: AtomicU64,
    /// Bumped by every backup list request; only the newest listing is shown.
    backups_epoch: AtomicU64,
    /// The backup folder the newest list request reads, for [`DeviceCore::backup_dir_changed`].
    listed_root: Mutex<PathBuf>,
}

/// A lane command.
enum Op {
    Check,
    Choose {
        address: String,
        found_by: &'static str,
    },
    AddressChanged,
    AcceptHostKey {
        seen: String,
    },
    /// `pinned`: the key whose withdrawal was recorded when the user asked.
    ForgetHostKey {
        pinned: Option<String>,
    },
    SetPassword(Secret),
    /// `pinned`: as for `ForgetHostKey`.
    RemovePassword {
        pinned: Option<String>,
    },
    /// A backup asked for, with the cancel token `DeviceCore::backup` created.
    Backup(CancellationToken),
    /// The keyring answered the start-up read: what waits to be deleted is tried again.
    RetryWithdrawn,
}

impl Op {
    /// The command's name, for logs.
    fn name(&self) -> &'static str {
        match self {
            Op::Check => "check",
            Op::Choose { .. } => "choose",
            Op::AddressChanged => "addressChanged",
            Op::AcceptHostKey { .. } => "acceptHostKey",
            Op::ForgetHostKey { .. } => "forgetHostKey",
            Op::SetPassword(_) => "setPassword",
            Op::RemovePassword { .. } => "removePassword",
            Op::Backup(_) => "backup",
            Op::RetryWithdrawn => "retryWithdrawn",
        }
    }
}

/// What only the lane reads and writes.
#[derive(Default)]
struct Lane {
    /// The fingerprint the last check saw (what a key waiting for confirmation shows).
    presented: String,
    /// This core's last `tablet.address` write until the settings show it.
    address_written: Option<String>,
    /// Bumped whenever the password to send may have changed.
    password_gen: u64,
    /// The address, fingerprint and password generation of the last sign-in the tablet refused.
    refused: Option<(String, String, u64)>,
    /// What the keyring did in the command that runs.
    keyring: KeyringAnswers,
    /// The address and fingerprint of a device whose model the last information read did not
    /// know (`notATablet`): a backup there is refused without signing in (spec §11.3 step 2).
    unconfirmed: Option<(String, String)>,
}

/// What the keyring answered during one lane command (the retries of pending deletes aside).
#[derive(Default)]
struct KeyringAnswers {
    /// A read, a store or a delete worked.
    worked: bool,
    /// One found it locked (the user may just have dismissed its prompt) or not there.
    shut: bool,
}

impl KeyringAnswers {
    fn note<T>(&mut self, answer: &Result<T, SecretError>) {
        match answer {
            Ok(_) => self.worked = true,
            Err(error) => self.shut |= keyring_shut(error),
        }
    }
}

/// The withdrawal markers' state (G29): the lane follows it, the calls that record a removal
/// when the user asks change it too, and the settings answer on their own thread.
struct MarkerState {
    markers: Mutex<Markers>,
    /// Wakes the lane: an answer came, or markers were sent.
    wake: Notify,
}

/// What [`MarkerState`] holds. Never locked together with the view.
#[derive(Default)]
struct Markers {
    /// The markers while the settings file is not known to hold them: they count, not the setting.
    unsaved: Option<UnsavedMarkers>,
    /// The keys the markers in the settings file surely name: they are in the last value it was
    /// known to hold and in every one sent since (any of those may have reached it).
    surely_saved: Vec<String>,
    /// The short waits for a save were used up; until a save succeeds.
    save_failed: bool,
    /// The keys of the removals the user asked for that the lane has not reached yet, one per
    /// request: nothing clears their markers meanwhile.
    pinned: Vec<String>,
    /// Sends so far: an answer counts only for the newest one.
    sends: u64,
}

/// Withdrawal markers sent to the settings whose file is not known to hold them yet.
struct UnsavedMarkers {
    /// The value of `tablet.password_withdrawn`.
    value: String,
    /// How often a send of this value did not get it into the file.
    failed: usize,
    wait: MarkerWait,
}

/// What [`UnsavedMarkers`] wait for.
enum MarkerWait {
    /// The answer to send number `send`, at the latest until `until` (then it counts as not
    /// saved); `answer` once it came.
    Answer {
        send: u64,
        until: Instant,
        answer: Option<bool>,
    },
    /// The next send.
    Resend(Instant),
}

/// What the lane does about the markers now.
enum MarkerStep {
    /// Takes the answer to send number `.0`: `.1` is whether the file holds them (`false` also
    /// without an answer in time).
    Answered(u64, bool),
    /// Sends them again.
    Send,
}

impl MarkerState {
    /// The settings answered send number `send`: kept when it is still the one waited for.
    fn answered(&self, send: u64, saved: bool) {
        {
            let mut markers = lock(&self.markers);
            if let Some(MarkerWait::Answer {
                send: waited,
                answer,
                ..
            }) = markers.unsaved.as_mut().map(|unsaved| &mut unsaved.wait)
                && *waited == send
                && answer.is_none()
            {
                *answer = Some(saved);
            }
        }
        self.wake.notify_one();
    }

    /// When the lane looks at the markers next; `None`: nothing waits.
    fn due(&self) -> Option<Instant> {
        match &lock(&self.markers).unsaved.as_ref()?.wait {
            MarkerWait::Answer {
                answer: Some(_), ..
            } => Some(Instant::now()),
            MarkerWait::Answer { until, .. } => Some(*until),
            MarkerWait::Resend(at) => Some(*at),
        }
    }

    /// What is due now, if anything.
    fn step(&self) -> Option<MarkerStep> {
        let now = Instant::now();
        match &lock(&self.markers).unsaved.as_ref()?.wait {
            MarkerWait::Answer {
                send,
                answer: Some(saved),
                ..
            } => Some(MarkerStep::Answered(*send, *saved)),
            MarkerWait::Answer { send, until, .. } if *until <= now => {
                Some(MarkerStep::Answered(*send, false))
            }
            MarkerWait::Resend(at) if *at <= now => Some(MarkerStep::Send),
            MarkerWait::Answer { .. } | MarkerWait::Resend(_) => None,
        }
    }
}

/// The settings' answer to one send of the markers. Dropped without an answer (the write was
/// refused, or its answer dropped), it answers "not saved".
struct MarkerAnswer {
    state: Arc<MarkerState>,
    send: u64,
    told: bool,
}

impl MarkerAnswer {
    fn tell(mut self, saved: bool) {
        self.told = true;
        self.state.answered(self.send, saved);
    }
}

impl Drop for MarkerAnswer {
    fn drop(&mut self) {
        if !self.told {
            self.state.answered(self.send, false);
        }
    }
}

/// Takes `list` as the markers that count (`markers` locked); [`DeviceCore::send_markers`] then
/// sends them until the file holds them.
fn take_markers(markers: &mut Markers, list: &[(String, String)]) {
    markers
        .surely_saved
        .retain(|saved| list.iter().any(|(_, f)| f == saved));
    markers.unsaved = Some(UnsavedMarkers {
        value: format_withdrawn(list),
        failed: 0,
        wait: MarkerWait::Resend(Instant::now()),
    });
}

/// What the removals ask the view's message to say.
struct Removals {
    /// The confirmed key's password is withdrawn.
    here: bool,
    /// An earlier key's password is withdrawn.
    earlier: bool,
    /// A withdrawal the settings file may not hold, after the short waits for a save.
    not_saved: bool,
}

/// `message` once the removals are as `removals` says, `stored` being the view's `has_password`.
/// A removal message follows them; `withdrawalNotSaved` goes over every message but a key that
/// waits for confirmation (which shows the fingerprint to confirm) and `withdrawalsFull` (this
/// key's password is not withdrawn, which `withdrawalNotSaved` would claim); a removed password the
/// view still shows as stored never goes without its message (after a check of a sleeping tablet
/// or a discovery that found nothing, whose text the card shows from the discovery's state).
fn settled_message(message: &'static str, removals: &Removals, stored: bool) -> &'static str {
    // The confirmed key's removal: a password the user removed is still shown as stored, or the
    // check has just said that its delete was refused.
    let current = removals.here && (stored || message == "keyringNotChanged");
    let removal = if current {
        "keyringNotChanged"
    } else if removals.earlier {
        "oldPasswordKept"
    } else {
        ""
    };
    match message {
        "confirmHostKey" | "hostKeyChanged" | "withdrawalsFull" => message,
        _ if removals.not_saved => "withdrawalNotSaved",
        "withdrawalNotSaved" | "keyringNotChanged" | "oldPasswordKept" => removal,
        "" | "unreachable" | "notFound" if current => "keyringNotChanged",
        other => other,
    }
}

/// Sleeps until `at`; never wakes for `None`.
async fn sleep_until(at: Option<Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(tokio::time::Instant::from_std(at)).await,
        None => std::future::pending().await,
    }
}

/// How a check (or a backup's sign-in) ended.
enum Checked {
    NoAddress,
    Unreachable,
    KeyUnknown {
        presented: String,
    },
    KeyChanged {
        presented: String,
        stored: String,
    },
    NoPassword,
    AuthFailed,
    Reachable {
        info: TabletInfo,
        tablet: bool,
    },
    Refused,
    /// The keyring could not be read (locked, or no Secret Service).
    KeyringLocked,
    /// A password the user asked to delete is still in the keyring (the delete failed again).
    KeyringNotChanged,
}

/// Why a sign-in did not give a session.
enum SignInError {
    /// It ended with this outcome (shown as a check shows it).
    Failed(Checked),
    /// The backup asking for it was cancelled first.
    Cancelled,
}

/// The `ssh` state and the message of an outcome.
fn checked_ids(outcome: &Checked) -> (&'static str, &'static str) {
    match outcome {
        Checked::NoAddress => ("notChecked", "noAddress"),
        Checked::Unreachable => ("notChecked", "unreachable"),
        Checked::KeyUnknown { .. } => ("hostKeyUnknown", "confirmHostKey"),
        Checked::KeyChanged { .. } => ("hostKeyChanged", "hostKeyChanged"),
        Checked::NoPassword => ("authNeeded", "passwordNeeded"),
        Checked::AuthFailed => ("authNeeded", "authFailed"),
        Checked::Reachable { tablet: true, .. } => ("reachable", ""),
        // §11.3 step 2: identity is confirmed after authentication from the model (CA57).
        Checked::Reachable { tablet: false, .. } => ("reachable", "notATablet"),
        Checked::Refused => ("reachable", "refused"),
        Checked::KeyringLocked => ("notChecked", "keyringLocked"),
        Checked::KeyringNotChanged => ("notChecked", "keyringNotChanged"),
    }
}

/// Shows `outcome` in `view`; `stored` is the confirmed fingerprint. Only a key that waits for
/// confirmation shows the presented fingerprint; every other state shows the confirmed one.
fn show_checked(view: &mut DeviceView, outcome: Checked, stored: &str) {
    let (ssh, message) = checked_ids(&outcome);
    view.ssh = ssh;
    view.message = message;
    view.previous_host_key_fingerprint.clear();
    match outcome {
        Checked::KeyUnknown { presented } => view.host_key_fingerprint = presented,
        Checked::KeyChanged { presented, stored } => {
            view.host_key_fingerprint = presented;
            view.previous_host_key_fingerprint = stored;
        }
        Checked::Reachable { info, .. } => {
            stored.clone_into(&mut view.host_key_fingerprint);
            show_info(view, &info);
        }
        _ => stored.clone_into(&mut view.host_key_fingerprint),
    }
}

/// Shows the tablet's model, software and read time.
fn show_info(view: &mut DeviceView, info: &TabletInfo) {
    info.model.display_name().clone_into(&mut view.model);
    info.software.clone_into(&mut view.software);
    view.info_read_ms = Some(info.read_ms);
}

/// The backup state and message of a finished backup (spec §13.1, CA57).
fn backup_outcome(result: &Result<BackupReceipt, DeviceError>) -> (&'static str, &'static str) {
    match result {
        Ok(receipt) if receipt.verified => ("verified", ""),
        Ok(_) => ("failed", "mismatch"),
        // A cancel or a lost connection; what was copied is kept, marked incomplete.
        Err(DeviceError::Interrupted) => ("incomplete", "incomplete"),
        Err(DeviceError::NoSpace { .. }) => ("failed", "noSpace"),
        // D3: a refused command creates nothing.
        Err(DeviceError::Refused { .. }) => ("failed", "refused"),
        Err(_) => ("failed", "backupFailed"),
    }
}

/// A `DeviceError`'s variant name, for logs (never its text: a backup folder error names a path).
fn error_kind(error: &DeviceError) -> &'static str {
    match error {
        DeviceError::Unreachable => "unreachable",
        DeviceError::AuthFailed => "authFailed",
        DeviceError::HostKeyUnknown { .. } => "hostKeyUnknown",
        DeviceError::HostKeyChanged { .. } => "hostKeyChanged",
        DeviceError::NoSpace { .. } => "noSpace",
        DeviceError::Interrupted => "interrupted",
        DeviceError::Remote { .. } => "remote",
        DeviceError::Refused { .. } => "refused",
        DeviceError::Io(_) => "io",
    }
}

/// A `SecretError`'s variant name, for logs.
fn secret_kind(error: &SecretError) -> &'static str {
    match error {
        SecretError::Locked => "locked",
        SecretError::Unavailable => "unavailable",
        SecretError::Dbus(_) => "dbus",
    }
}

/// Whether `error` is about the keyring, not about one password in it: the next call would fail the
/// same way, or ask the user to unlock it once more.
fn keyring_shut(error: &SecretError) -> bool {
    matches!(error, SecretError::Locked | SecretError::Unavailable)
}

/// The phase id of a backup phase.
fn phase_id(phase: BackupPhase) -> &'static str {
    match phase {
        BackupPhase::Hashing => "hashing",
        BackupPhase::Copying => "copying",
        BackupPhase::Verifying => "verifying",
        BackupPhase::Rechecking => "rechecking",
        BackupPhase::Recopying => "recopying",
    }
}

/// The message id that names `kind` when files of that kind changed during a backup.
fn changed_id(kind: FileKind) -> &'static str {
    match kind {
        FileKind::Documents => "changedDocuments",
        FileKind::SearchIndex => "changedSearchIndex",
        FileKind::Settings => "changedSettings",
        FileKind::Other => "changedOther",
    }
}

/// The `changed…` message ids of a finished backup: one per kind of file that changed during it,
/// in `FileKind` order; none for a backup that ended without a receipt.
fn changed_ids(result: &Result<BackupReceipt, DeviceError>) -> Vec<&'static str> {
    let mut kinds = match result {
        Ok(receipt) => receipt.changed.clone(),
        Err(_) => Vec::new(),
    };
    kinds.sort_unstable();
    kinds.dedup();
    kinds.into_iter().map(changed_id).collect()
}

/// The keyring key of the password for the tablet with `fingerprint`.
fn password_key(fingerprint: &str) -> SecretKey {
    SecretKey {
        kind: SecretKind::SshPassword,
        scope: fingerprint.to_owned(),
    }
}

/// A copy of `secret` (zeroed on drop like the original).
fn copy_secret(secret: &Secret) -> Secret {
    Secret::new(secret.expose().to_vec())
}

/// `tablet.address` when it is a valid address, else `""`.
fn stored_address(settings: &dyn SettingsAccess) -> String {
    settings
        .get_str(ADDRESS_KEY)
        .filter(|a| valid_address(a))
        .unwrap_or_default()
}

/// `tablet.host_key_fp` when it is at most [`MAX_FINGERPRINT_LEN`] printable ASCII bytes, else
/// `""` (none confirmed: the next check asks for confirmation again).
fn stored_fingerprint(settings: &dyn SettingsAccess) -> String {
    settings
        .get_str(HOST_KEY_KEY)
        .filter(|f| f.len() <= MAX_FINGERPRINT_LEN && f.bytes().all(|b| b.is_ascii_graphic()))
        .unwrap_or_default()
}

/// Whether `dir` (`tablet.backup_dir`) can be the backup folder: an absolute path, no NUL, at
/// most [`MAX_DIR_LEN`] bytes.
fn usable_dir(dir: &str) -> bool {
    !dir.is_empty()
        && dir.len() <= MAX_DIR_LEN
        && !dir.contains('\0')
        && Path::new(dir).is_absolute()
}

/// Whether `fingerprint` can be a withdrawal marker's key: printable ASCII without `;`, at most
/// [`MAX_FINGERPRINT_LEN`] bytes.
fn marker_fingerprint(fingerprint: &str) -> bool {
    !fingerprint.is_empty()
        && fingerprint.len() <= MAX_FINGERPRINT_LEN
        && fingerprint
            .bytes()
            .all(|b| b.is_ascii_graphic() && b != b';')
}

/// The withdrawal markers held in `raw` (`tablet.password_withdrawn`): `host fingerprint` pairs
/// separated by `;` (the host may be empty). A pair that is not an address (or empty) and a
/// marker fingerprint is dropped (the settings file is user-editable); at most
/// [`MAX_WITHDRAWN_HARD`] are read.
fn parse_withdrawn(raw: &str) -> Vec<(String, String)> {
    raw.split(';')
        .filter_map(|entry| {
            let (host, fingerprint) = entry.split_once(' ')?;
            ((host.is_empty() || valid_address(host)) && marker_fingerprint(fingerprint))
                .then(|| (host.to_owned(), fingerprint.to_owned()))
        })
        .take(MAX_WITHDRAWN_HARD)
        .collect()
}

/// The keys the withdrawal markers in `raw` name.
fn marker_keys(raw: &str) -> Vec<String> {
    parse_withdrawn(raw).into_iter().map(|(_, f)| f).collect()
}

/// The settings value of `markers` (`parse_withdrawn`'s format).
fn format_withdrawn(markers: &[(String, String)]) -> String {
    markers
        .iter()
        .map(|(host, fingerprint)| format!("{host} {fingerprint}"))
        .collect::<Vec<_>>()
        .join(";")
}

/// A discovered host as the view shows it.
fn candidate_view(candidate: &Candidate) -> CandidateView {
    CandidateView {
        address: candidate.addr.to_string(),
        banner: candidate.banner.clone(),
        found_by: match candidate.via {
            FoundBy::LanScan => "lanScan",
            FoundBy::Manual => "manual",
        },
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl DeviceCore {
    /// A core over `env`. Its first view comes from the settings: the address, the confirmed
    /// fingerprint and the cached model and software (`load_cached`); then two tasks read whether
    /// the keyring holds a password for that fingerprint and list the backups. Nothing reaches the
    /// network until a command asks (Discover, Check, or the Tablet step of first run, E7).
    pub fn new(env: DeviceEnv) -> Arc<DeviceCore> {
        let address = stored_address(env.settings.as_ref());
        let fingerprint = stored_fingerprint(env.settings.as_ref());
        let mut cached = None;
        env.settings.read(&mut |s| cached = load_cached(s));
        let mut view = DeviceView {
            state: "idle",
            address: address.clone(),
            ssh: "notChecked",
            host_key_fingerprint: fingerprint.clone(),
            backup_state: "idle",
            ..DeviceView::default()
        };
        if let Some(info) = cached {
            show_info(&mut view, &info);
        }
        // A password withdrawn before the restart: still counted (the keyring may hold it) and
        // never read, and the view says the removal has not happened yet.
        let markers = env.settings.get_str(WITHDRAWN_KEY).unwrap_or_default();
        let withdrawn = !fingerprint.is_empty()
            && parse_withdrawn(&markers)
                .iter()
                .any(|(_, f)| *f == fingerprint);
        if withdrawn {
            view.has_password = true;
            view.message = "keyringNotChanged";
        }
        let (tx, rx) = mpsc::channel(LANE_DEPTH);
        // The core starts with what the settings read from the file.
        let marker_state = Arc::new(MarkerState {
            markers: Mutex::new(Markers {
                surely_saved: marker_keys(&markers),
                ..Markers::default()
            }),
            wake: Notify::new(),
        });
        let core = Arc::new(DeviceCore {
            env,
            view: Mutex::new(view),
            pending_password: Mutex::new(None),
            discover_cancel: Mutex::new(None),
            backup_cancel: Mutex::new(None),
            last_progress: Mutex::new(Instant::now()),
            lane: tx,
            check_queued: AtomicBool::new(false),
            known_address: Arc::new(Mutex::new(address)),
            password_epoch: AtomicU64::new(0),
            discover_epoch: AtomicU64::new(0),
            backups_epoch: AtomicU64::new(0),
            listed_root: Mutex::new(PathBuf::new()),
            markers: Arc::clone(&marker_state),
            marker_send: Mutex::new(()),
            fingerprint_written: Mutex::new(None),
            keyring_open: AtomicBool::new(false),
        });
        core.env.rt.spawn(run_lane(
            Arc::downgrade(&core),
            rx,
            Lane::default(),
            marker_state,
        ));
        if !withdrawn {
            core.load_has_password(fingerprint);
        }
        core.refresh_backups();
        core
    }

    /// A copy of the current view.
    pub fn view(&self) -> DeviceView {
        lock(&self.view).clone()
    }

    /// Scans the LAN (spec §11.3): `discovering`, then `notFound` (message `notFound`), `found`
    /// (one host: it is chosen and checked) or `multiple` (the user chooses). A discovery that is
    /// running is cancelled first.
    pub fn discover(self: &Arc<Self>) {
        let token = CancellationToken::new();
        let epoch = {
            let mut slot = lock(&self.discover_cancel);
            if let Some(old) = slot.replace(token.clone()) {
                old.cancel();
            }
            self.discover_epoch.fetch_add(1, Ordering::SeqCst) + 1
        };
        self.update(|v| {
            v.state = "discovering";
            v.candidates.clear();
            v.message = "";
        });
        self.settle_removal_message();
        tracing::info!(state = "discovering", "tablet discovery");
        let core = Arc::clone(self);
        self.env.rt.spawn(async move {
            let found = match core.env.network.clone() {
                Some(network) => discover::scan(network, &core.env.discovery, token).await,
                None => discover::discover(&core.env.discovery, token).await,
            };
            core.discovered(epoch, &found);
        });
    }

    /// Stops the running discovery and returns to `idle`; its result is dropped.
    pub fn cancel_discover(&self) {
        if self.stop_scan() {
            self.update(|v| {
                v.state = "idle";
                v.candidates.clear();
            });
            tracing::info!(state = "idle", "tablet discovery cancelled");
        }
    }

    /// Uses the tablet at `addr` (a discovered host, or any valid address) and checks it. An
    /// address [`valid_address`] refuses is ignored. A running discovery stops.
    pub fn choose(self: &Arc<Self>, addr: &str) {
        if !valid_address(addr) {
            tracing::warn!("tablet address ignored: not an address");
            return;
        }
        let found_by = lock(&self.view)
            .candidates
            .iter()
            .find(|c| c.address == addr)
            .map_or("manual", |c| c.found_by);
        self.stop_scan();
        self.send(Op::Choose {
            address: addr.to_owned(),
            found_by,
        });
    }

    /// The settings changed: when `tablet.address` differs from what this core last saw or wrote,
    /// the new address counts as entered manually and SSH goes back to not checked. The bridge
    /// calls it after every settings change (on the settings' own thread); without a change it
    /// returns at once.
    pub fn address_changed(self: &Arc<Self>) {
        let stored = stored_address(self.env.settings.as_ref());
        {
            let mut known = lock(&self.known_address);
            if *known == stored {
                return;
            }
            known.clone_from(&stored);
        }
        self.send(Op::AddressChanged);
    }

    /// Checks the tablet (spec §11.2, §13.1): the host key first (no password is sent before it
    /// is confirmed), then the password, then the model and software. A check that already waits
    /// covers this one.
    pub fn check(self: &Arc<Self>) {
        if self.check_queued.swap(true, Ordering::SeqCst) {
            return;
        }
        if !self.send(Op::Check) {
            self.check_queued.store(false, Ordering::SeqCst);
        }
    }

    /// Trusts the key `seen`, the fingerprint the user was shown (the bridge passes the
    /// `hostKeyFingerprint` property QML displays), while it waits for confirmation
    /// (`hostKeyUnknown` or `hostKeyChanged`): moves the password stored for the previous key to it,
    /// stores a password given while no key was confirmed, then checks. When the key waiting by
    /// the time the lane runs is not `seen` (a later check saw another key), nothing is trusted and
    /// the waiting key is shown again; in any other state it is ignored.
    pub fn accept_host_key(self: &Arc<Self>, seen: &str) {
        self.send(Op::AcceptHostKey {
            seen: seen.to_owned(),
        });
    }

    /// Forgets the confirmed key and the password stored for it; SSH goes back to not checked. The
    /// password's withdrawal is recorded at once (see the module's "A marker is recorded when the
    /// user asks").
    pub fn forget_host_key(self: &Arc<Self>) {
        let pinned = self.pin_removal();
        if !self.send(Op::ForgetHostKey {
            pinned: pinned.clone(),
        }) {
            self.unpin(pinned.as_deref());
        }
    }

    /// Stores the password for the confirmed key and checks; with no confirmed key it is kept in
    /// memory until one is accepted. Write-only: nothing reads it back.
    pub fn set_password(self: &Arc<Self>, password: Secret) {
        self.send(Op::SetPassword(password));
    }

    /// Deletes the stored password (and one kept in memory). Its withdrawal is recorded at once
    /// (see the module's "A marker is recorded when the user asks").
    pub fn remove_password(self: &Arc<Self>) {
        let pinned = self.pin_removal();
        if !self.send(Op::RemovePassword {
            pinned: pinned.clone(),
        }) {
            self.unpin(pinned.as_deref());
        }
    }

    /// Backs the tablet up (read-only on it, spec §11.4): needs `ssh = reachable` and no backup
    /// running, else it is ignored. Shows `estimating` at once (its cancel token exists from this
    /// call, so a cancel before the lane reaches the backup is honoured), then in the lane: the
    /// sign-in, the model check (spec §11.3 step 2: a device that did not identify as a tablet is
    /// refused with `notATablet`, before any estimate), the size estimate; `running` (hashing,
    /// copying, verifying), then `verified`, `failed` or `incomplete`; then the backups are listed
    /// again. Every end bumps `backups_finished`.
    pub fn backup(self: &Arc<Self>) {
        let token = {
            let view = lock(&self.view);
            let mut slot = lock(&self.backup_cancel);
            if view.ssh != "reachable" || slot.is_some() {
                tracing::info!(
                    ssh = view.ssh,
                    running = slot.is_some(),
                    "backup not started: the tablet is not reachable or a backup runs"
                );
                return;
            }
            let token = CancellationToken::new();
            *slot = Some(token.clone());
            token
        };
        self.update(|v| {
            v.backup_state = "estimating";
            v.backup_phase = "";
            v.backup_done = 0;
            v.backup_total = 0;
            v.backup_path.clear();
            v.backup_changed.clear();
            v.backup_pass = 0;
            v.message = "";
        });
        self.settle_removal_message();
        tracing::info!(backup = "estimating", "tablet backup");
        if !self.send(Op::Backup(token)) {
            self.end_backup("failed", "busy", None);
        }
    }

    /// Stops the backup asked for or running; it ends `incomplete` (what was copied stays, marked
    /// incomplete). A cancel before the sign-in has sent the password keeps it from being sent.
    pub fn cancel_backup(&self) {
        if let Some(token) = lock(&self.backup_cancel).as_ref() {
            token.cancel();
        }
    }

    /// Lists the backup folders again (a blocking directory read on the runtime's blocking pool),
    /// with whether the list was cut at [`MAX_BACKUPS`] and whether the folder could be read (G39).
    /// A folder chosen in the settings that is not there could not be read either: it existed when
    /// it was chosen, so it is on a drive that is not connected or was removed, and its backups
    /// may exist. The default folder is made by the first backup: before it, no backups.
    pub fn refresh_backups(self: &Arc<Self>) {
        self.list_backups(false);
    }

    /// The settings changed: when the backup folder (`tablet.backup_dir`, or the default when it
    /// is not set or not usable) is not the one the newest list request read, the backups are
    /// listed again (G39: the list under "Backup destination" is always of that folder). The bridge
    /// calls it after every settings change (on the settings' own thread); without a change it
    /// returns at once.
    pub fn backup_dir_changed(self: &Arc<Self>) {
        self.list_backups(true);
    }

    /// Requests a listing of the backup folder the settings name; with `only_if_moved`, only when
    /// that is not the folder the newest request read.
    fn list_backups(self: &Arc<Self>, only_if_moved: bool) {
        let (dest, chosen, epoch) = {
            // The settings are read and the epoch taken under one lock (G39 fix round 1), so the
            // newest request lists the folder the settings named last, and `backup_dir_changed`
            // compares with the folder of that request. A refresh that read the folder before a
            // concurrent change took the lock would otherwise get the newer epoch with the older
            // folder.
            let mut listed = lock(&self.listed_root);
            let (dest, chosen) = match self.chosen_backup_dir() {
                Some(dir) => (dir, true),
                None => (self.env.default_backup_dir.clone(), false),
            };
            if only_if_moved && *listed == dest {
                return;
            }
            listed.clone_from(&dest);
            let epoch = self.backups_epoch.fetch_add(1, Ordering::SeqCst) + 1;
            (dest, chosen, epoch)
        };
        let core = Arc::clone(self);
        self.env.rt.spawn(async move {
            // At most `MAX_BACKUPS` (= `backup::LIST_MAX`), the newest.
            let listed =
                tokio::task::spawn_blocking(move || backup::list_backup_folder(&dest)).await;
            let Ok(listing) = listed else {
                return;
            };
            let (count, cut, unreadable, missing) = (
                listing.backups.len(),
                listing.cut,
                listing.unreadable,
                listing.missing,
            );
            core.update(|v| {
                // Only the newest request's listing is shown.
                if core.backups_epoch.load(Ordering::SeqCst) == epoch {
                    v.backups = listing.backups;
                    v.backups_cut = listing.cut;
                    v.backups_message = if unreadable || (missing && chosen) {
                        "backupsUnreadable"
                    } else {
                        ""
                    };
                }
            });
            tracing::debug!(
                count,
                cut,
                unreadable,
                missing,
                chosen,
                "tablet backups listed"
            );
        });
    }

    /// Applies `f` to the view, then calls `on_change`.
    fn update(&self, f: impl FnOnce(&mut DeviceView)) {
        f(&mut lock(&self.view));
        (self.env.on_change)();
    }

    /// Queues a lane command. When the queue is full or the lane stopped the command is not run:
    /// the view's message becomes `busy` (a backup's caller ends it `failed`), with a warning, and
    /// `false` is returned. Never silent.
    fn send(&self, op: Op) -> bool {
        let dropped = match self.lane.try_send(op) {
            Ok(()) => return true,
            Err(mpsc::error::TrySendError::Full(op)) => {
                tracing::warn!(
                    command = op.name(),
                    "tablet command not run: too many waiting"
                );
                op
            }
            Err(mpsc::error::TrySendError::Closed(op)) => {
                tracing::warn!(
                    command = op.name(),
                    "tablet command not run: the lane stopped"
                );
                op
            }
        };
        // A dropped password is zeroed here (Secret), never kept.
        drop(dropped);
        self.update(|v| v.message = "busy");
        false
    }

    /// Cancels the running discovery, if any; `true` when one was running.
    fn stop_scan(&self) -> bool {
        let running = {
            let mut slot = lock(&self.discover_cancel);
            self.discover_epoch.fetch_add(1, Ordering::SeqCst);
            slot.take()
        };
        running.map(|token| token.cancel()).is_some()
    }

    /// A discovery ended: shows its result unless it was cancelled or replaced meanwhile.
    fn discovered(self: &Arc<Self>, epoch: u64, found: &[Candidate]) {
        {
            let mut slot = lock(&self.discover_cancel);
            if self.discover_epoch.load(Ordering::SeqCst) != epoch {
                return;
            }
            *slot = None;
        }
        let candidates: Vec<CandidateView> = found
            .iter()
            .take(MAX_CANDIDATES)
            .map(candidate_view)
            .collect();
        tracing::info!(
            found = found.len(),
            kept = candidates.len(),
            "tablet discovery finished"
        );
        if let [one] = candidates.as_slice() {
            let address = one.address.clone();
            self.update(|v| {
                v.state = "found";
                v.candidates = candidates;
                v.message = "";
            });
            self.send(Op::Choose {
                address,
                found_by: "lanScan",
            });
        } else if candidates.is_empty() {
            self.update(|v| {
                v.state = "notFound";
                v.candidates.clear();
                v.message = "notFound";
            });
        } else {
            self.update(|v| {
                v.state = "multiple";
                v.candidates = candidates;
                v.message = "";
            });
        }
        self.settle_removal_message();
    }

    /// The backup folder: `tablet.backup_dir` when usable, else the default.
    fn backup_root(&self) -> PathBuf {
        self.chosen_backup_dir()
            .unwrap_or_else(|| self.env.default_backup_dir.clone())
    }

    /// The backup folder the user chose: `tablet.backup_dir` when it is usable.
    fn chosen_backup_dir(&self) -> Option<PathBuf> {
        self.env
            .settings
            .get_str(BACKUP_DIR_KEY)
            .filter(|d| usable_dir(d))
            .map(PathBuf::from)
    }

    /// At start: whether the keyring holds a password for `fingerprint` (unless a password command
    /// answered first). When it gave one back it is unlocked, so pending deletes are tried again:
    /// a locked keyring also answers a search that finds nothing, and a delete there would show
    /// its unlock prompt with nobody having asked for anything.
    fn load_has_password(self: &Arc<Self>, fingerprint: String) {
        if fingerprint.is_empty() {
            return;
        }
        let epoch = self.password_epoch.load(Ordering::SeqCst);
        let core = Arc::clone(self);
        self.env.rt.spawn(async move {
            let has = match core.env.secrets.get(&password_key(&fingerprint)).await {
                Ok(found) => found.is_some(),
                Err(error) => {
                    tracing::warn!(kind = secret_kind(&error), "tablet password not readable");
                    return;
                }
            };
            core.keyring_open.store(true, Ordering::SeqCst);
            core.update(|v| {
                if core.password_epoch.load(Ordering::SeqCst) == epoch {
                    v.has_password = has;
                }
            });
            if has && !core.withdrawn().is_empty() {
                // Best effort: a queue that is full already runs commands that retry too.
                let _ = core.lane.try_send(Op::RetryWithdrawn);
            }
        });
    }

    /// Sets `has_password` for a password command (under the view's lock, so the start-up read
    /// cannot overwrite it).
    fn show_has_password(&self, has: bool) {
        self.update(|v| {
            self.password_epoch.fetch_add(1, Ordering::SeqCst);
            v.has_password = has;
        });
    }

    /// Runs one lane command, then tries pending deletes again if the keyring may take them (see
    /// the module's "Pending deletes"). The command's own result is shown first: a keyring that
    /// asks the user to unlock it can take minutes.
    async fn run(self: &Arc<Self>, lane: &mut Lane, op: Op) {
        lane.keyring = KeyringAnswers::default();
        let retries = matches!(
            op,
            Op::Check | Op::Choose { .. } | Op::Backup(_) | Op::RetryWithdrawn
        );
        match op {
            Op::Check => {
                self.check_queued.store(false, Ordering::SeqCst);
                self.do_check(lane).await;
            }
            Op::Choose { address, found_by } => {
                self.write_address(lane, &address);
                self.update(|v| {
                    v.address = address;
                    v.found_by = found_by;
                    v.state = "found";
                });
                self.do_check(lane).await;
            }
            Op::AddressChanged => self.adopt_address(lane),
            Op::AcceptHostKey { seen } => self.accept(lane, &seen).await,
            Op::ForgetHostKey { pinned } => self.forget(lane, pinned.as_deref()).await,
            Op::SetPassword(password) => self.store_password(lane, password).await,
            Op::RemovePassword { pinned } => self.drop_password(lane, pinned.as_deref()).await,
            Op::Backup(token) => self.start_backup(lane, token).await,
            Op::RetryWithdrawn => {}
        }
        self.settle_removal_message();
        if lane.keyring.worked || (retries && !lane.keyring.shut) {
            self.retry_withdrawn().await;
            self.settle_removal_message();
        }
    }

    /// The address to use: this core's own write until the settings show it, else the setting.
    /// A setting that changed without `address_changed` having been seen yet (it runs on the
    /// settings' thread) counts as entered manually.
    fn current_address(&self, lane: &mut Lane) -> String {
        let stored = stored_address(self.env.settings.as_ref());
        if lane.address_written.as_deref() == Some(stored.as_str()) {
            lane.address_written = None;
        }
        let address = lane.address_written.clone().unwrap_or(stored);
        let differs = lock(&self.view).address != address;
        if differs {
            self.update(|v| {
                v.address.clone_from(&address);
                v.found_by = if address.is_empty() { "" } else { "manual" };
            });
        }
        address
    }

    /// The confirmed fingerprint: this core's own write until the settings show it, else the
    /// setting.
    fn current_fingerprint(&self) -> String {
        let stored = stored_fingerprint(self.env.settings.as_ref());
        let mut written = lock(&self.fingerprint_written);
        if written.as_deref() == Some(stored.as_str()) {
            *written = None;
        }
        written.clone().unwrap_or(stored)
    }

    /// Writes `tablet.address`; the write itself records the value as seen, on the settings'
    /// thread, before the settings' change listeners run. So it must run: not a `write_key`, which
    /// an address typed in Settings meanwhile would replace unrun.
    fn write_address(&self, lane: &mut Lane, address: &str) {
        lane.address_written = Some(address.to_owned());
        let known = Arc::clone(&self.known_address);
        let value = address.to_owned();
        self.env.settings.write(Box::new(move |s| {
            s.set_str(ADDRESS_KEY, &value);
            *lock(&known) = value;
        }));
    }

    /// Writes `tablet.host_key_fp` (`""` forgets it): a write of that one key, which a full queue
    /// of other updates does not drop (a forgotten key must not be trusted again after a restart).
    fn write_fingerprint(&self, fingerprint: &str) {
        *lock(&self.fingerprint_written) = Some(fingerprint.to_owned());
        let value = fingerprint.to_owned();
        let written = self.env.settings.write_key(
            HOST_KEY_KEY,
            Box::new(move |s| s.set_str(HOST_KEY_KEY, &value)),
            None,
        );
        if !written {
            tracing::warn!(
                "tablet host key not saved: the settings refused it; it holds until quit"
            );
        }
    }

    /// An address entered in Settings: shown as manual, SSH back to not checked, discovery state
    /// back to idle (a running discovery stops: the entered address wins).
    fn adopt_address(&self, lane: &mut Lane) {
        lane.address_written = None;
        let address = stored_address(self.env.settings.as_ref());
        if lock(&self.view).address == address {
            return;
        }
        let fingerprint = self.current_fingerprint();
        self.stop_scan();
        self.update(|v| {
            v.found_by = if address.is_empty() { "" } else { "manual" };
            v.address = address;
            v.state = "idle";
            v.candidates.clear();
            v.ssh = "notChecked";
            v.message = "";
            v.host_key_fingerprint = fingerprint;
            v.previous_host_key_fingerprint.clear();
        });
        tracing::info!(
            found_by = "manual",
            ssh = "notChecked",
            "tablet address entered"
        );
    }

    /// The check (see [`DeviceCore::check`]).
    async fn do_check(&self, lane: &mut Lane) {
        let fingerprint = self.current_fingerprint();
        let address = self.current_address(lane);
        if address.is_empty() {
            self.show(Checked::NoAddress, &fingerprint);
            return;
        }
        self.update(|v| {
            v.ssh = "waiting";
            v.message = "";
        });
        let config = SshConfig {
            host: address.clone(),
            port: self.env.ssh_port,
            known_fingerprint: None,
        };
        let Ok(presented) = SshSession::peek_host_key(&config).await else {
            lane.presented.clear();
            self.show(Checked::Unreachable, &fingerprint);
            return;
        };
        lane.presented.clone_from(&presented);
        let outcome = if fingerprint.is_empty() {
            Checked::KeyUnknown { presented }
        } else if fingerprint != presented {
            // Never accepted silently (index "Host key"): the user confirms the new key.
            Checked::KeyChanged {
                presented,
                stored: fingerprint.clone(),
            }
        } else {
            // A check is never cancelled: its token never fires.
            let never = CancellationToken::new();
            match self.sign_in(lane, &address, &fingerprint, &never).await {
                Ok(session) => {
                    let info = session.info().await;
                    session.close().await;
                    self.read_outcome(lane, &address, &fingerprint, info)
                }
                Err(SignInError::Failed(outcome)) => outcome,
                Err(SignInError::Cancelled) => Checked::Unreachable,
            }
        };
        self.show(outcome, &fingerprint);
    }

    /// Shows a check's outcome and logs its ids.
    fn show(&self, outcome: Checked, stored: &str) {
        let (ssh, message) = checked_ids(&outcome);
        self.update(|v| show_checked(v, outcome, stored));
        tracing::info!(ssh, message, "tablet check");
    }

    /// Signs in at `address` with the key `fingerprint` confirmed and the password for it.
    /// - A password the user asked to delete (a withdrawal marker, [`WITHDRAWN_KEY`], saved or
    ///   not) is never read or sent: the delete is tried again first, and the sign-in stops with
    ///   `keyringNotChanged` if it fails again (unless a new password is kept in memory). With a
    ///   session keyring (memory) the delete takes only this session's copy and the marker stays;
    ///   a password given for the session is kept in memory and used.
    /// - A keyring that cannot be read stops it with `keyringLocked` (never "no password").
    /// - No retry loop (spec §13.1): a password refused at this address and key is not sent again.
    /// - `cancel` fired before the password goes out keeps it from being sent. Once `connect` has
    ///   started, a cancel drops the connection at once; D2's `connect` sends the password right
    ///   after the host key matched, so by then it may have gone out, and its answer is ignored.
    async fn sign_in(
        &self,
        lane: &mut Lane,
        address: &str,
        fingerprint: &str,
        cancel: &CancellationToken,
    ) -> Result<SshSession, SignInError> {
        if self.is_withdrawn(fingerprint) {
            match self.delete_password(lane, fingerprint).await {
                Ok(()) => {
                    let pending = lock(&self.pending_password).is_some();
                    self.show_has_password(pending);
                    tracing::info!("withdrawn tablet password deleted");
                }
                Err(error) => {
                    // A new password given since (kept in memory: the keyring did not take it
                    // either) may still be used; the withdrawn one is never read.
                    let pending = lock(&self.pending_password).is_some();
                    tracing::warn!(
                        kind = secret_kind(&error),
                        pending,
                        "withdrawn tablet password still not deleted; it is not used"
                    );
                    if !pending {
                        return Err(SignInError::Failed(Checked::KeyringNotChanged));
                    }
                }
            }
        }
        let password = match self.password_for(lane, fingerprint).await {
            Ok(Some(password)) => password,
            Ok(None) => return Err(SignInError::Failed(Checked::NoPassword)),
            Err(_) => return Err(SignInError::Failed(Checked::KeyringLocked)),
        };
        let attempt = (
            address.to_owned(),
            fingerprint.to_owned(),
            lane.password_gen,
        );
        if lane.refused.as_ref() == Some(&attempt) {
            return Err(SignInError::Failed(Checked::AuthFailed));
        }
        if cancel.is_cancelled() {
            return Err(SignInError::Cancelled);
        }
        let config = SshConfig {
            host: address.to_owned(),
            port: self.env.ssh_port,
            known_fingerprint: Some(fingerprint.to_owned()),
        };
        let connected = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(SignInError::Cancelled),
            connected = SshSession::connect(&config, &password) => connected,
        };
        match connected {
            Ok(session) => {
                lane.refused = None;
                Ok(session)
            }
            Err(DeviceError::AuthFailed) => {
                lane.refused = Some(attempt);
                Err(SignInError::Failed(Checked::AuthFailed))
            }
            Err(DeviceError::HostKeyChanged { expected, found }) => {
                // The key changed between the check's peek and this sign-in: the password was not
                // sent (D2 refuses before authenticating), and the user confirms the new key.
                lane.presented.clone_from(&found);
                Err(SignInError::Failed(Checked::KeyChanged {
                    presented: found,
                    stored: expected,
                }))
            }
            Err(DeviceError::HostKeyUnknown { fingerprint }) => {
                lane.presented.clone_from(&fingerprint);
                Err(SignInError::Failed(Checked::KeyUnknown {
                    presented: fingerprint,
                }))
            }
            Err(error) => {
                tracing::info!(kind = error_kind(&error), "tablet sign-in failed");
                Err(SignInError::Failed(Checked::Unreachable))
            }
        }
    }

    /// The password for `fingerprint`: the one kept in memory, else the keyring's (which also
    /// refreshes `has_password`). `Ok(None)` when there is none; the keyring's error when it
    /// cannot be read (`has_password` then stays as it was).
    async fn password_for(
        &self,
        lane: &mut Lane,
        fingerprint: &str,
    ) -> Result<Option<Secret>, SecretError> {
        let pending = lock(&self.pending_password).as_ref().map(copy_secret);
        if pending.is_some() {
            return Ok(pending);
        }
        match self.read_password(lane, fingerprint).await {
            Ok(found) => {
                self.show_has_password(found.is_some());
                Ok(found)
            }
            Err(error) => {
                tracing::warn!(kind = secret_kind(&error), "tablet password not readable");
                Err(error)
            }
        }
    }

    /// The outcome of the information read after a sign-in at `address` with `fingerprint`. A
    /// known model is cached (`save_cached`); an unknown one is shown but not cached, and a backup
    /// there is refused: the device is not confirmed as the tablet (§11.3 step 2).
    fn read_outcome(
        &self,
        lane: &mut Lane,
        address: &str,
        fingerprint: &str,
        info: Result<TabletInfo, DeviceError>,
    ) -> Checked {
        match info {
            Ok(info) => {
                let tablet = !matches!(info.model, TabletModel::Unknown(_));
                if tablet {
                    lane.unconfirmed = None;
                    let cached = info.clone();
                    self.env
                        .settings
                        .write(Box::new(move |s| save_cached(s, &cached)));
                } else {
                    lane.unconfirmed = Some((address.to_owned(), fingerprint.to_owned()));
                }
                Checked::Reachable { info, tablet }
            }
            Err(DeviceError::Refused { template }) => {
                // The sign-in worked; the tablet refused the read (D3, CA51). The template name
                // only, never tablet output.
                tracing::warn!(template, "the tablet refused a read");
                Checked::Refused
            }
            Err(error) => {
                tracing::info!(kind = error_kind(&error), "tablet information not read");
                Checked::Unreachable
            }
        }
    }

    /// Accepts the key the lane last saw, if it is exactly `seen`, the one the user was shown.
    async fn accept(self: &Arc<Self>, lane: &mut Lane, seen: &str) {
        let ssh = lock(&self.view).ssh;
        if !matches!(ssh, "hostKeyUnknown" | "hostKeyChanged") {
            tracing::info!(
                ssh,
                "host key accept ignored: no key waits for confirmation"
            );
            return;
        }
        if lane.presented.is_empty() || lane.presented != seen {
            // A later check saw another key than the one the user confirmed: nothing is trusted,
            // and the key waiting now is shown again for confirmation.
            let waiting = lane.presented.clone();
            self.update(|v| v.host_key_fingerprint = waiting);
            tracing::warn!(
                ssh,
                "host key accept ignored: the key shown is no longer the one waiting"
            );
            return;
        }
        let new = lane.presented.clone();
        let old = self.current_fingerprint();
        // The new key starts withdrawn (the module's "A newly confirmed key starts withdrawn"),
        // recorded before it is trusted: a password moved to it or given with it clears the
        // marker, anything else the keyring holds under it is deleted before a sign-in.
        if new != old && !self.record_withdrawal(&new) {
            tracing::warn!(
                max = MAX_WITHDRAWN_HARD,
                "the new tablet key is not marked: too many removals wait for the keyring"
            );
        }
        self.write_fingerprint(&new);
        lane.password_gen += 1;
        lane.refused = None;
        lane.unconfirmed = None;
        // A password the user asked to delete is never moved to the new key: its delete is tried
        // again now that its key is replaced (it might never be confirmed again).
        let mut old_kept = false;
        if !old.is_empty() && old != new {
            if self.is_withdrawn(&old) {
                match self.delete_password(lane, &old).await {
                    Ok(()) => tracing::info!("withdrawn password of the replaced key deleted"),
                    Err(error) => {
                        old_kept = true;
                        tracing::warn!(
                            kind = secret_kind(&error),
                            "withdrawn password of the replaced key still not deleted; its marker stays"
                        );
                    }
                }
            } else {
                self.move_password(lane, &old, &new).await;
            }
        }
        let pending = lock(&self.pending_password).is_some();
        if pending {
            self.store_pending(lane, &new).await;
        }
        tracing::info!(changed = !old.is_empty(), "host key accepted");
        self.update(|v| {
            v.host_key_fingerprint.clone_from(&new);
            v.previous_host_key_fingerprint.clear();
            v.ssh = "notChecked";
            // Not `keyringNotChanged`: Remove acts on the new key from now on.
            v.message = if old_kept { "oldPasswordKept" } else { "" };
            if old_kept {
                // The new key has no stored password (the withdrawn one is not moved).
                self.password_epoch.fetch_add(1, Ordering::SeqCst);
                v.has_password = pending;
            }
        });
        if old_kept {
            // The removal the user asked for has not happened: that stays on screen (no automatic
            // check replaces the message); the next Check proceeds as usual.
            return;
        }
        self.do_check(lane).await;
    }

    /// Moves the password stored for `old` to `new` (get, set, delete). A copy the keyring keeps
    /// under `old` is withdrawn: a later removal acts on `new`, and must not leave one readable. So
    /// is the password under `old` when the move fails (`new` then has none of it, and its own
    /// marker stays).
    async fn move_password(&self, lane: &mut Lane, old: &str, new: &str) {
        let found = match self.read_password(lane, old).await {
            Ok(Some(found)) => found,
            Ok(None) => return,
            Err(error) => {
                let recorded = self.record_withdrawal(old);
                tracing::warn!(
                    kind = secret_kind(&error),
                    recorded,
                    "tablet password not moved: not readable; it is not used"
                );
                return;
            }
        };
        if let Err(error) = self.write_password(lane, new, found).await {
            let recorded = self.record_withdrawal(old);
            tracing::warn!(
                kind = secret_kind(&error),
                recorded,
                "tablet password not moved: not stored; it is not used"
            );
            return;
        }
        if let Err(error) = self.delete_password(lane, old).await {
            let recorded = self.record_withdrawal(old);
            tracing::warn!(
                kind = secret_kind(&error),
                recorded,
                "old tablet password not deleted; it is not used"
            );
        }
    }

    /// Stores the password kept in memory for `fingerprint`; it stays in memory (for this session)
    /// when the keyring does not take it, or keeps nothing after the session (memory: a marker
    /// there speaks about the system keyring and stays, and the sign-in deletes before it reads).
    async fn store_pending(&self, lane: &mut Lane, fingerprint: &str) {
        let Some(copy) = lock(&self.pending_password).as_ref().map(copy_secret) else {
            return;
        };
        match self.write_password(lane, fingerprint, copy).await {
            Ok(()) if self.env.secrets.persistent() => *lock(&self.pending_password) = None,
            Ok(()) => tracing::info!("tablet password kept for this session"),
            Err(error) => tracing::warn!(
                kind = secret_kind(&error),
                "tablet password not stored; kept for this session"
            ),
        }
    }

    /// Reads the password the keyring holds for `fingerprint`.
    async fn read_password(
        &self,
        lane: &mut Lane,
        fingerprint: &str,
    ) -> Result<Option<Secret>, SecretError> {
        let found = self.env.secrets.get(&password_key(fingerprint)).await;
        self.note(lane, &found);
        found
    }

    /// Notes what the keyring answered in the command that runs.
    fn note<T>(&self, lane: &mut Lane, answer: &Result<T, SecretError>) {
        lane.keyring.note(answer);
        if answer.is_ok() {
            self.keyring_open.store(true, Ordering::SeqCst);
        }
    }

    /// Whether the keyring keeps nothing after this session (no Secret Service: memory). It cannot
    /// reach the system keyring the markers speak about.
    fn session_keyring(&self) -> bool {
        self.keyring_open.load(Ordering::SeqCst) && !self.env.secrets.persistent()
    }

    /// Stores `password` for `fingerprint`. In the system keyring it replaces a withdrawn one
    /// there, so the marker goes with it: a delete tried again later would take the new password.
    async fn write_password(
        &self,
        lane: &mut Lane,
        fingerprint: &str,
        password: Secret,
    ) -> Result<(), SecretError> {
        let stored = self
            .env
            .secrets
            .set(&password_key(fingerprint), password)
            .await;
        self.note(lane, &stored);
        if stored.is_ok() && self.env.secrets.persistent() {
            self.clear_withdrawn(&[fingerprint]);
        }
        stored
    }

    /// Deletes the password stored for `fingerprint`, and its marker with it when the system
    /// keyring deleted it (a session keyring never held the password a marker names).
    async fn delete_password(&self, lane: &mut Lane, fingerprint: &str) -> Result<(), SecretError> {
        let deleted = self.env.secrets.delete(&password_key(fingerprint)).await;
        self.note(lane, &deleted);
        if deleted.is_ok() && self.env.secrets.persistent() {
            self.clear_withdrawn(&[fingerprint]);
        }
        deleted
    }

    /// Tries the deletes that wait again (the module's "Pending deletes"); only in the system
    /// keyring (not one that is not open yet, nor a session keyring, which would delete a password
    /// given for the session and clear nothing).
    async fn retry_withdrawn(&self) {
        if !self.env.secrets.persistent() {
            return;
        }
        let mut waiting = self.withdrawn();
        waiting.truncate(MAX_WITHDRAWN);
        let mut deleted: Vec<&str> = Vec::new();
        for (_, fingerprint) in &waiting {
            match self.env.secrets.delete(&password_key(fingerprint)).await {
                Ok(()) => deleted.push(fingerprint),
                Err(error) => {
                    tracing::warn!(
                        kind = secret_kind(&error),
                        "a withdrawn tablet password still not deleted; its marker stays"
                    );
                    if keyring_shut(&error) {
                        break;
                    }
                }
            }
        }
        if deleted.is_empty() {
            return;
        }
        tracing::info!(count = deleted.len(), "withdrawn tablet passwords deleted");
        self.clear_withdrawn(&deleted);
        if deleted.contains(&self.current_fingerprint().as_str()) {
            let pending = lock(&self.pending_password).is_some();
            self.show_has_password(pending);
        }
    }

    /// Removes the password for `fingerprint`, as the user asked: the marker first, so that the
    /// removal holds even when the app is quit before the keyring answers, then the delete. A
    /// marker that cannot be recorded ([`MAX_WITHDRAWN_HARD`] others) is said at once: quitting
    /// during the keyring's unlock prompt would lose the removal. Without that marker a session
    /// keyring (memory, or one not open yet) cannot remove it at all: its delete never reaches the
    /// copy the system keyring may hold, which no marker would name, so the removal is refused
    /// (`withdrawalsFull`, the password stays). A refusal withdraws the password (see
    /// [`withdraw`](Self::withdraw)); `true` when it is gone.
    async fn remove_stored(&self, lane: &mut Lane, fingerprint: &str) -> bool {
        if !self.record_withdrawal(fingerprint) {
            if !self.env.secrets.persistent() {
                tracing::warn!(
                    max = MAX_WITHDRAWN_HARD,
                    "tablet password removal refused: too many removals waiting, and the system keyring is not open"
                );
                self.update(|v| {
                    self.password_epoch.fetch_add(1, Ordering::SeqCst);
                    v.has_password = true;
                    v.message = "withdrawalsFull";
                });
                return false;
            }
            self.update(|v| v.message = "withdrawalsFull");
        }
        match self.delete_password(lane, fingerprint).await {
            Ok(()) => true,
            Err(error) => {
                self.withdraw(fingerprint, &error).await;
                false
            }
        }
    }

    /// The keyring refused to delete the password for `fingerprint` that the user asked to delete:
    /// it is withdrawn (never sent; the delete is tried again later), `has_password` stays true
    /// (the keyring may still hold it), and the view says `keyringNotChanged`. From
    /// [`MAX_WITHDRAWN`] earlier markers on, the oldest one's delete is retried, unless the keyring
    /// was found locked or gone (another try would ask the user again), and only a successful
    /// delete in the system keyring removes it. When no further withdrawal can be recorded
    /// ([`MAX_WITHDRAWN_HARD`] markers whose deletes keep failing), the removal is refused visibly
    /// instead: `withdrawalsFull`, and the password stays as it was.
    async fn withdraw(&self, fingerprint: &str, error: &SecretError) {
        tracing::warn!(
            kind = secret_kind(error),
            "tablet password not deleted; it is not used until the delete succeeds"
        );
        let mut earlier = self.withdrawn();
        earlier.retain(|(_, f)| f != fingerprint);
        if earlier.len() >= MAX_WITHDRAWN
            && !keyring_shut(error)
            && self.env.secrets.persistent()
            && let Some((_, oldest)) = earlier.first()
        {
            match self.env.secrets.delete(&password_key(oldest)).await {
                Ok(()) => {
                    self.clear_withdrawn(&[oldest.as_str()]);
                    tracing::info!("an older withdrawn tablet password deleted");
                }
                Err(error) => tracing::warn!(
                    kind = secret_kind(&error),
                    count = earlier.len(),
                    "an older withdrawn tablet password still not deleted; its marker stays"
                ),
            }
        }
        let message = if self.record_withdrawal(fingerprint) {
            "keyringNotChanged"
        } else {
            tracing::warn!(
                max = MAX_WITHDRAWN_HARD,
                "tablet password withdrawal refused: too many removals waiting for the keyring"
            );
            "withdrawalsFull"
        };
        self.update(|v| {
            self.password_epoch.fetch_add(1, Ordering::SeqCst);
            v.has_password = true;
            v.message = message;
        });
    }

    /// The withdrawal markers: this core's own until the settings file holds them, else the
    /// setting.
    fn withdrawn(&self) -> Vec<(String, String)> {
        self.withdrawn_in(&lock(&self.markers.markers))
    }

    /// [`withdrawn`](Self::withdrawn) with the markers locked.
    fn withdrawn_in(&self, markers: &Markers) -> Vec<(String, String)> {
        match &markers.unsaved {
            Some(unsaved) => parse_withdrawn(&unsaved.value),
            None => parse_withdrawn(&self.env.settings.get_str(WITHDRAWN_KEY).unwrap_or_default()),
        }
    }

    /// Whether the password stored for `fingerprint` is withdrawn (whatever the host: the keyring
    /// keeps it per key, so the safe reading).
    fn is_withdrawn(&self, fingerprint: &str) -> bool {
        !fingerprint.is_empty() && self.withdrawn().iter().any(|(_, f)| f == fingerprint)
    }

    /// Records that the password for `fingerprint` is withdrawn (a marker it has already stays as
    /// it is); `false` with [`MAX_WITHDRAWN_HARD`] other markers.
    fn record_withdrawal(&self, fingerprint: &str) -> bool {
        let host = lock(&self.view).address.clone();
        {
            let mut markers = lock(&self.markers.markers);
            let mut list = self.withdrawn_in(&markers);
            if list.iter().any(|(_, f)| f == fingerprint) {
                return true;
            }
            if list.len() >= MAX_WITHDRAWN_HARD {
                return false;
            }
            list.push((host, fingerprint.to_owned()));
            take_markers(&mut markers, &list);
        }
        self.send_markers();
        true
    }

    /// Removes the markers of `fingerprints`: the system keyring deleted those passwords, or holds a
    /// new one. A marker of a removal the lane has not reached yet stays (see [`Markers::pinned`]).
    fn clear_withdrawn(&self, fingerprints: &[&str]) {
        let cleared = {
            let mut markers = lock(&self.markers.markers);
            let mut list = self.withdrawn_in(&markers);
            let before = list.len();
            list.retain(|(_, f)| !fingerprints.contains(&f.as_str()) || markers.pinned.contains(f));
            let cleared = list.len() != before;
            if cleared {
                take_markers(&mut markers, &list);
            }
            cleared
        };
        if cleared {
            self.send_markers();
            tracing::info!("tablet password withdrawal cleared");
        }
    }

    /// At the user's Remove or Forget: records the withdrawal of the confirmed key's password now,
    /// before the command waits for the lane, and pins it until the lane reaches the command. `None`
    /// when no key is confirmed, or the marker cannot be recorded (the lane then says so).
    fn pin_removal(&self) -> Option<String> {
        let fingerprint = self.current_fingerprint();
        if fingerprint.is_empty() {
            return None;
        }
        // Pinned first: a clear in the lane meanwhile never takes the new marker away.
        lock(&self.markers.markers).pinned.push(fingerprint.clone());
        if self.record_withdrawal(&fingerprint) {
            Some(fingerprint)
        } else {
            self.unpin(Some(&fingerprint));
            None
        }
    }

    /// The lane reached a command that pinned `pinned` (or the command was not queued).
    fn unpin(&self, pinned: Option<&str>) {
        let Some(pinned) = pinned else {
            return;
        };
        let mut markers = lock(&self.markers.markers);
        if let Some(at) = markers.pinned.iter().position(|f| f == pinned) {
            markers.pinned.remove(at);
        }
    }

    /// Sends the unsaved markers to the settings, which answer whether the file holds them; the
    /// lane follows the answer ([`follow_markers`](Self::follow_markers)).
    fn send_markers(&self) {
        let _one_at_a_time = lock(&self.marker_send);
        let (value, send) = {
            let mut markers = lock(&self.markers.markers);
            let Markers { unsaved, sends, .. } = &mut *markers;
            let Some(unsaved) = unsaved.as_mut() else {
                return;
            };
            *sends += 1;
            unsaved.wait = MarkerWait::Answer {
                send: *sends,
                until: Instant::now() + MARKER_ANSWER,
                answer: None,
            };
            (unsaved.value.clone(), *sends)
        };
        let answer = MarkerAnswer {
            state: Arc::clone(&self.markers),
            send,
            told: false,
        };
        // Refused, the write is dropped with `answer`, which then says "not saved".
        self.env.settings.write_key(
            WITHDRAWN_KEY,
            Box::new(move |s| s.set_str(WITHDRAWN_KEY, &value)),
            Some(Box::new(move |saved| answer.tell(saved))),
        );
        self.markers.wake.notify_one();
    }

    /// Does what the markers wait for when it is due: takes the settings' answer (or its absence),
    /// or sends them again.
    fn follow_markers(&self) {
        match self.markers.step() {
            Some(MarkerStep::Answered(send, saved)) => self.markers_answered(send, saved),
            Some(MarkerStep::Send) => self.send_markers(),
            None => {}
        }
    }

    /// The settings said whether the file holds the markers of send number `send` (an answer to an
    /// older send counts for nothing: newer markers were sent since). If not, they are sent again
    /// later; once the short waits are used up the view says so (`settle_removal_message`).
    fn markers_answered(&self, send: u64, saved: bool) {
        let mut markers = lock(&self.markers.markers);
        let Some(unsaved) = markers.unsaved.as_mut() else {
            return;
        };
        if !matches!(unsaved.wait, MarkerWait::Answer { send: waited, .. } if waited == send) {
            return;
        }
        // What was saved is what the settings show: read back, so nothing but these markers counts.
        let shown = self.env.settings.get_str(WITHDRAWN_KEY).unwrap_or_default();
        if saved && shown == unsaved.value {
            markers.surely_saved = marker_keys(&shown);
            markers.unsaved = None;
            markers.save_failed = false;
            return;
        }
        if unsaved.failed <= MARKER_RESEND.len() {
            tracing::warn!(
                failed = unsaved.failed + 1,
                "tablet password withdrawals not saved; they count in this session and are sent again"
            );
        }
        let wait = MARKER_RESEND
            .get(unsaved.failed)
            .copied()
            .unwrap_or(MARKER_RESEND_SLOW);
        unsaved.failed = unsaved.failed.saturating_add(1);
        unsaved.wait = MarkerWait::Resend(Instant::now() + wait);
        if unsaved.failed == MARKER_RESEND.len() + 1 {
            markers.save_failed = true;
        }
    }

    /// Keeps the view's message true about the removals once the markers, their save or the
    /// message changed ([`settled_message`]). It never takes the place of a key that waits for
    /// confirmation, and says nothing about the markers in a session keyring (memory), which cannot
    /// reach the system keyring they speak about.
    fn settle_removal_message(&self) {
        let current = self.current_fingerprint();
        let removals = if self.session_keyring() {
            Removals {
                here: false,
                earlier: false,
                not_saved: false,
            }
        } else {
            let markers = lock(&self.markers.markers);
            let list = self.withdrawn_in(&markers);
            // Only once this very value failed: one just sent may be saved a moment later.
            let failed = markers
                .unsaved
                .as_ref()
                .is_some_and(|unsaved| unsaved.failed > 0);
            Removals {
                here: !current.is_empty() && list.iter().any(|(_, f)| *f == current),
                earlier: list.iter().any(|(_, f)| *f != current),
                not_saved: markers.save_failed
                    && failed
                    && list.iter().any(|(_, f)| !markers.surely_saved.contains(f)),
            }
        };
        let (message, stored) = {
            let view = lock(&self.view);
            (view.message, view.has_password)
        };
        let settled = settled_message(message, &removals, stored);
        if settled != message {
            self.update(|v| {
                // Not over a message another task (a backup's end, a discovery) showed meanwhile.
                if v.message == message {
                    v.message = settled;
                }
            });
        }
    }

    /// Forgets the confirmed key and its password. The password is deleted first; when the
    /// keyring refuses, nothing is forgotten (the key stays) and the password is withdrawn.
    async fn forget(&self, lane: &mut Lane, pinned: Option<&str>) {
        self.unpin(pinned);
        let old = self.current_fingerprint();
        lane.password_gen += 1;
        lane.refused = None;
        *lock(&self.pending_password) = None;
        if !old.is_empty() && !self.remove_stored(lane, &old).await {
            return;
        }
        self.write_fingerprint("");
        lane.presented.clear();
        lane.unconfirmed = None;
        self.update(|v| {
            self.password_epoch.fetch_add(1, Ordering::SeqCst);
            v.has_password = false;
            v.host_key_fingerprint.clear();
            v.previous_host_key_fingerprint.clear();
            v.ssh = "notChecked";
            v.message = "";
        });
        tracing::info!(ssh = "notChecked", "host key forgotten");
    }

    /// Stores a password (see [`DeviceCore::set_password`]).
    async fn store_password(&self, lane: &mut Lane, password: Secret) {
        lane.password_gen += 1;
        lane.refused = None;
        *lock(&self.pending_password) = Some(password);
        self.show_has_password(true);
        let fingerprint = self.current_fingerprint();
        if fingerprint.is_empty() {
            tracing::info!("tablet password kept until a host key is accepted");
            return;
        }
        self.store_pending(lane, &fingerprint).await;
        self.do_check(lane).await;
    }

    /// Removes the password (see [`DeviceCore::remove_password`]). `has_password` becomes false
    /// only when the keyring deleted it; otherwise the password is withdrawn.
    async fn drop_password(&self, lane: &mut Lane, pinned: Option<&str>) {
        self.unpin(pinned);
        lane.password_gen += 1;
        lane.refused = None;
        *lock(&self.pending_password) = None;
        let fingerprint = self.current_fingerprint();
        if !fingerprint.is_empty() && !self.remove_stored(lane, &fingerprint).await {
            return;
        }
        tracing::info!("tablet password removed");
        self.update(|v| {
            self.password_epoch.fetch_add(1, Ordering::SeqCst);
            v.has_password = false;
            if v.message == "withdrawalsFull" {
                // An earlier try was refused; this one was not.
                v.message = "";
            }
        });
    }

    /// Runs a backup asked for by [`DeviceCore::backup`] (already `estimating`, `token` its
    /// cancel): sign-in, model check and estimate in the lane, the copy in a task of its own.
    async fn start_backup(self: &Arc<Self>, lane: &mut Lane, token: CancellationToken) {
        if token.is_cancelled() {
            // Cancelled before the lane reached it: nothing was sent or created.
            self.end_backup("incomplete", "incomplete", None);
            return;
        }
        let (ssh, message) = {
            let view = lock(&self.view);
            (view.ssh, view.message)
        };
        if ssh != "reachable" {
            // A command queued before this backup changed the tablet's state (its message says
            // why, e.g. authFailed after a re-check).
            tracing::info!(ssh, "backup not started: the tablet is no longer reachable");
            let message = if message.is_empty() {
                "backupFailed"
            } else {
                message
            };
            self.end_backup("failed", message, None);
            return;
        }
        let fingerprint = self.current_fingerprint();
        let address = self.current_address(lane);
        if lane
            .unconfirmed
            .as_ref()
            .is_some_and(|(a, f)| *a == address && *f == fingerprint)
        {
            // Spec §11.3 step 2: a device that did not identify as a reMarkable tablet is not
            // backed up, and no password is sent to it again for that.
            tracing::info!(
                backup = "failed",
                "backup refused: the device is not a tablet"
            );
            self.end_backup("failed", "notATablet", None);
            return;
        }
        let session = match self.sign_in(lane, &address, &fingerprint, &token).await {
            Ok(session) => session,
            Err(SignInError::Cancelled) => {
                self.end_backup("incomplete", "incomplete", None);
                return;
            }
            Err(SignInError::Failed(outcome)) => {
                // The sign-in's own state and message (as a check shows them); the backup fails.
                let (_, message) = checked_ids(&outcome);
                self.show(outcome, &fingerprint);
                self.end_backup("failed", message, None);
                return;
            }
        };
        // The model is read before anything else (no estimate, no folder) and must be known.
        let info = tokio::select! {
            biased;
            () = token.cancelled() => Err(DeviceError::Interrupted),
            info = session.info() => info,
        };
        match info {
            Ok(info) if matches!(info.model, TabletModel::Unknown(_)) => {
                session.close().await;
                lane.unconfirmed = Some((address, fingerprint.clone()));
                self.show(
                    Checked::Reachable {
                        info,
                        tablet: false,
                    },
                    &fingerprint,
                );
                tracing::info!(
                    backup = "failed",
                    "backup refused: the device is not a tablet"
                );
                self.end_backup("failed", "notATablet", None);
                return;
            }
            Ok(_) => {}
            Err(error) => {
                session.close().await;
                self.finish_backup(Err(error));
                return;
            }
        }
        let set = BackupSet::bundled();
        let estimate = tokio::select! {
            biased;
            () = token.cancelled() => Err(DeviceError::Interrupted),
            estimate = backup::estimate(&session, &set) => estimate,
        };
        let total = match estimate {
            Ok(total) => total,
            Err(error) => {
                session.close().await;
                self.finish_backup(Err(error));
                return;
            }
        };
        *lock(&self.last_progress) = Instant::now();
        self.update(|v| {
            v.backup_state = "running";
            v.backup_total = total;
        });
        tracing::info!(backup = "running", "tablet backup");
        let plan = BackupPlan {
            dest_root: self.backup_root(),
            set,
        };
        let core = Arc::clone(self);
        self.env.rt.spawn(async move {
            let progress = |p: BackupProgress| core.on_progress(p);
            let result = backup::backup(&session, &plan, &progress, token).await;
            session.close().await;
            core.finish_backup(result);
        });
    }

    /// Shows backup progress: a new phase at once, within a phase at most every
    /// [`PROGRESS_INTERVAL`].
    fn on_progress(&self, progress: BackupProgress) {
        let phase = phase_id(progress.phase);
        let now = Instant::now();
        let shown = {
            let mut view = lock(&self.view);
            let mut last = lock(&self.last_progress);
            let due = view.backup_phase != phase
                || view.backup_pass != progress.pass
                || now.saturating_duration_since(*last) >= PROGRESS_INTERVAL;
            if due && view.backup_state == "running" {
                *last = now;
                view.backup_phase = phase;
                view.backup_pass = progress.pass;
                view.backup_done = progress.done_bytes;
                view.backup_total = progress.total_bytes;
                true
            } else {
                false
            }
        };
        if shown {
            (self.env.on_change)();
        }
    }

    /// Ends the backup asked for: shows `state` and `message` (and the folder of a backup that has
    /// a receipt), counts it in `backups_finished` and frees its cancel slot in one step.
    fn end_backup(&self, state: &'static str, message: &'static str, path: Option<String>) {
        self.end_backup_with(state, message, path, Vec::new());
    }

    /// `end_backup`, also showing which kinds of file changed during the backup (`changed`).
    fn end_backup_with(
        &self,
        state: &'static str,
        message: &'static str,
        path: Option<String>,
        changed: Vec<&'static str>,
    ) {
        // The slot frees under the view lock that shows the end (G78), the order `backup` takes
        // them in. Whoever sees the end (on_change, or a view read) can start the next backup, and
        // that backup's `estimating` comes after this end, so this end never overwrites it.
        {
            let mut v = lock(&self.view);
            v.backup_state = state;
            v.message = message;
            v.backup_changed = changed;
            v.backup_pass = 0;
            if let Some(path) = path {
                v.backup_path = path;
                v.backup_done = v.backup_total;
            }
            v.backups_finished = v.backups_finished.saturating_add(1);
            lock(&self.backup_cancel).take();
        }
        (self.env.on_change)();
        self.settle_removal_message();
    }

    /// Shows how a backup ended, then lists the backups again.
    fn finish_backup(self: &Arc<Self>, result: Result<BackupReceipt, DeviceError>) {
        let (state, message) = backup_outcome(&result);
        let changed = changed_ids(&result);
        match &result {
            Ok(receipt) => tracing::info!(
                backup = state,
                mismatches = receipt.mismatches.len(),
                recopied = receipt.recopied,
                changed = ?changed,
                "tablet backup ended"
            ),
            Err(DeviceError::Refused { template }) => {
                tracing::warn!(backup = state, template, "tablet backup ended: refused");
            }
            Err(error) => {
                tracing::info!(
                    backup = state,
                    kind = error_kind(error),
                    "tablet backup ended"
                );
            }
        }
        let path = result
            .ok()
            .map(|receipt| receipt.path.to_string_lossy().into_owned());
        self.end_backup_with(state, message, path, changed);
        self.refresh_backups();
    }
}

/// The lane: runs one command at a time, in call order, until the core is gone; between commands it
/// follows the withdrawal markers until the settings file holds them.
async fn run_lane(
    core: Weak<DeviceCore>,
    mut rx: mpsc::Receiver<Op>,
    mut lane: Lane,
    markers: Arc<MarkerState>,
) {
    loop {
        let due = markers.due();
        let op = tokio::select! {
            biased;
            op = rx.recv() => match op {
                Some(op) => Some(op),
                None => break,
            },
            () = markers.wake.notified() => None,
            () = sleep_until(due) => None,
        };
        let Some(core) = core.upgrade() else {
            break;
        };
        if let Some(op) = op {
            core.run(&mut lane, op).await;
        }
        core.follow_markers();
        core.settle_removal_message();
    }
}

/// The English text of message `id` with `%1` replaced by `fingerprint` (`""` for an unknown id).
pub fn message_text(id: &str, fingerprint: &str) -> String {
    MESSAGES
        .iter()
        .find(|(known, _)| *known == id)
        .map_or_else(String::new, |(_, text)| text.replace("%1", fingerprint))
}

/// The table's own copy of `id`, if `id` is a message id.
fn message_id(id: &str) -> Option<&'static str> {
    MESSAGES
        .iter()
        .find(|(known, _)| *known == id)
        .map(|(known, _)| *known)
}

/// Whether `addr` can be the tablet's address: an IPv4 or IPv6 address, or a host name of 1 to 253
/// characters of `[A-Za-z0-9.-]` that does not start or end with `-` or `.`. Never a `user@`, a
/// port, a space or brackets.
pub fn valid_address(addr: &str) -> bool {
    if addr.parse::<IpAddr>().is_ok() {
        return true;
    }
    let bytes = addr.as_bytes();
    (1..=MAX_HOST_LEN).contains(&bytes.len())
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
        && !matches!(bytes.first(), Some(b'-' | b'.'))
        && !matches!(bytes.last(), Some(b'-' | b'.'))
}

/// The product name of the model `slug` (`rm2` → "reMarkable 2"; a backup folder's model), or the
/// slug itself when it names no known model.
pub fn model_name(slug: &str) -> String {
    [
        TabletModel::Rm1,
        TabletModel::Rm2,
        TabletModel::PaperPro,
        TabletModel::PaperProMove,
    ]
    .iter()
    .find(|model| model.slug() == slug)
    .map_or_else(|| slug.to_owned(), |model| model.display_name().to_owned())
}

/// How many `backupFinished` signals a drain sends: one per backup that ended since the counter
/// the properties show (`shown`), at most [`MAX_FINISH_SIGNALS`]. A counter that went back (the
/// test seam's override was replaced) sends none.
pub fn backup_signals(shown: u64, now: u64) -> u64 {
    now.saturating_sub(shown).min(MAX_FINISH_SIGNALS)
}

/// Applies the test seam's override (`Seams.device(json)`) to `view`: every field by its QML name,
/// each optional; unknown fields are ignored, and so is an id field whose value is not one of its
/// ids. `message` goes through the message table (an unknown id clears it). `candidates` is an
/// array of `{address, banner, foundBy}` (at most [`MAX_CANDIDATES`]). `backupsFinished` sets the
/// finished-backup counter (a test fires `backupFinished` by raising it). `backupChanged` is an
/// array of `changed…` message ids (others are dropped; kept in their table order); `backupPass`
/// a retry pass from 0 to `pl_device::backup::RETRY_PASSES` (others are ignored). `backups`,
/// `backupsCut` and `backupsMessage` set the backup list (`override_backup_list`, G39).
pub fn apply_override(view: &mut DeviceView, json: &serde_json::Value) {
    use serde_json::Value;
    let Some(fields) = json.as_object() else {
        return;
    };
    let text = |name: &str| fields.get(name).and_then(Value::as_str);
    let id = |name: &str, table: &[&'static str]| {
        text(name).and_then(|value| table.iter().find(|known| **known == value).copied())
    };
    if let Some(v) = id("state", &STATES) {
        view.state = v;
    }
    if let Some(v) = id("foundBy", &FOUND_BY) {
        view.found_by = v;
    }
    if let Some(v) = id("ssh", &SSH_STATES) {
        view.ssh = v;
    }
    if let Some(v) = id("backupState", &BACKUP_STATES) {
        view.backup_state = v;
    }
    if let Some(v) = id("backupPhase", &BACKUP_PHASES) {
        view.backup_phase = v;
    }
    if let Some(v) = text("message") {
        view.message = message_id(v).unwrap_or("");
    }
    for (name, slot) in [
        ("address", &mut view.address),
        ("hostKeyFingerprint", &mut view.host_key_fingerprint),
        (
            "previousHostKeyFingerprint",
            &mut view.previous_host_key_fingerprint,
        ),
        ("model", &mut view.model),
        ("software", &mut view.software),
        ("backupPath", &mut view.backup_path),
    ] {
        if let Some(v) = text(name) {
            v.clone_into(slot);
        }
    }
    if let Some(v) = fields.get("hasPassword").and_then(Value::as_bool) {
        view.has_password = v;
    }
    if let Some(v) = fields.get("backupDone").and_then(Value::as_u64) {
        view.backup_done = v;
    }
    if let Some(v) = fields.get("backupTotal").and_then(Value::as_u64) {
        view.backup_total = v;
    }
    if let Some(v) = fields.get("backupsFinished").and_then(Value::as_u64) {
        view.backups_finished = v;
    }
    if let Some(pass) = fields
        .get("backupPass")
        .and_then(Value::as_u64)
        .filter(|pass| *pass <= backup::RETRY_PASSES as u64)
    {
        view.backup_pass = u32::try_from(pass).unwrap_or(0);
    }
    if let Some(list) = fields.get("backupChanged").and_then(Value::as_array) {
        view.backup_changed = CHANGED_IDS
            .iter()
            .copied()
            .filter(|id| list.iter().any(|v| v.as_str() == Some(*id)))
            .collect();
    }
    match fields.get("infoReadMs") {
        Some(Value::Null) => view.info_read_ms = None,
        Some(v) => {
            if let Some(ms) = v.as_i64() {
                view.info_read_ms = Some(ms);
            }
        }
        None => {}
    }
    if let Some(list) = fields.get("candidates").and_then(Value::as_array) {
        view.candidates = list
            .iter()
            .take(MAX_CANDIDATES)
            .filter_map(Value::as_object)
            .map(|c| {
                let field = |name: &str| c.get(name).and_then(Value::as_str).unwrap_or_default();
                CandidateView {
                    address: field("address").to_owned(),
                    banner: field("banner").to_owned(),
                    found_by: FOUND_BY
                        .iter()
                        .find(|known| **known == field("foundBy"))
                        .copied()
                        .unwrap_or(""),
                }
            })
            .collect();
    }
    override_backup_list(view, fields);
}

/// The backup list's part of [`apply_override`] (G39): `backups` is an array of `{path, model,
/// taken, bytes, bytesApproximate, verified}` (the model as its slug, as a folder name holds it;
/// at most [`MAX_BACKUPS`]; entries that are not objects are dropped, missing fields are empty,
/// 0 or false), `backupsCut` a bool, `backupsMessage` `""` or `backupsUnreadable` (others are
/// ignored).
fn override_backup_list(
    view: &mut DeviceView,
    fields: &serde_json::Map<String, serde_json::Value>,
) {
    use serde_json::Value;
    if let Some(list) = fields.get("backups").and_then(Value::as_array) {
        view.backups = list
            .iter()
            .take(MAX_BACKUPS)
            .filter_map(Value::as_object)
            .map(|b| {
                let text = |name: &str| b.get(name).and_then(Value::as_str).unwrap_or_default();
                let flag = |name: &str| b.get(name).and_then(Value::as_bool).unwrap_or_default();
                BackupSummary {
                    path: PathBuf::from(text("path")),
                    model: text("model").to_owned(),
                    taken: text("taken").to_owned(),
                    bytes: b.get("bytes").and_then(Value::as_u64).unwrap_or_default(),
                    bytes_approximate: flag("bytesApproximate"),
                    verified: flag("verified"),
                }
            })
            .collect();
    }
    if let Some(v) = fields.get("backupsCut").and_then(Value::as_bool) {
        view.backups_cut = v;
    }
    if let Some(v) = fields
        .get("backupsMessage")
        .and_then(Value::as_str)
        .and_then(|value| {
            BACKUPS_MESSAGES
                .iter()
                .find(|known| **known == value)
                .copied()
        })
    {
        view.backups_message = v;
    }
}

/// Opens a [`PendingKeyring`] with the keyring the app opened (the app core's `SecretsWaiter`).
pub type KeyringOpener = Box<dyn FnOnce(Arc<dyn SecretStore>) + Send>;

/// A keyring that may not be open yet: every call waits until it is (the app opens the Secret
/// Service asynchronously, spec §12.2, and a keyring unlock prompt can take minutes). So one
/// [`DeviceCore`] serves the whole session and a password given before the keyring answered is
/// not lost. A call made after the app dropped the opener unanswered (shutdown) fails with
/// `SecretError::Unavailable`.
pub struct PendingKeyring {
    store: Arc<OnceLock<Arc<dyn SecretStore>>>,
    ready: watch::Receiver<bool>,
}

impl PendingKeyring {
    /// A pending keyring and the function that opens it (give it to the app core's keyring slot,
    /// `SecretsSlot::on_ready`).
    pub fn new() -> (PendingKeyring, KeyringOpener) {
        let store = Arc::new(OnceLock::new());
        let (tx, rx) = watch::channel(false);
        let slot = Arc::clone(&store);
        let open: KeyringOpener = Box::new(move |opened| {
            let _ = slot.set(opened);
            let _ = tx.send(true);
        });
        (PendingKeyring { store, ready: rx }, open)
    }

    /// The keyring, once open.
    async fn opened(&self) -> Result<&dyn SecretStore, SecretError> {
        if self.store.get().is_none() {
            let mut ready = self.ready.clone();
            // An error means the opener was dropped unanswered; `get` below then says so.
            let _ = ready.wait_for(|open| *open).await;
        }
        self.store
            .get()
            .map(|store| store.as_ref())
            .ok_or(SecretError::Unavailable)
    }
}

impl SecretStore for PendingKeyring {
    fn get<'a>(&'a self, key: &'a SecretKey) -> BoxFuture<'a, Result<Option<Secret>, SecretError>> {
        Box::pin(async move { self.opened().await?.get(key).await })
    }

    fn set<'a>(
        &'a self,
        key: &'a SecretKey,
        value: Secret,
    ) -> BoxFuture<'a, Result<(), SecretError>> {
        Box::pin(async move { self.opened().await?.set(key, value).await })
    }

    fn delete<'a>(&'a self, key: &'a SecretKey) -> BoxFuture<'a, Result<(), SecretError>> {
        Box::pin(async move { self.opened().await?.delete(key).await })
    }

    fn backend_name(&self) -> &str {
        self.store.get().map_or("", |store| store.backend_name())
    }

    fn persistent(&self) -> bool {
        self.store.get().is_some_and(|store| store.persistent())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pl_secrets::memory::MemoryStore;

    #[test]
    fn the_id_list_is_exactly_the_message_table() {
        let table: Vec<&str> = MESSAGES.iter().map(|(id, _)| *id).collect();
        assert_eq!(
            table, MESSAGE_IDS,
            "a new id goes into MESSAGE_IDS and tst_device.qml"
        );
        for id in MESSAGE_IDS {
            assert!(!message_text(id, "").is_empty(), "{id}");
            assert_eq!(message_id(id), Some(*id));
        }
        assert_eq!(message_id("notAnId"), None);
    }

    #[test]
    fn texts_are_the_plan_wording_with_the_fingerprint_filled_in() {
        assert_eq!(
            message_text("confirmHostKey", "SHA256:abc"),
            "Confirm the tablet's SSH key: SHA256:abc"
        );
        assert_eq!(
            message_text("hostKeyChanged", "SHA256:new"),
            "The tablet's SSH key changed. This happens after a tablet software update. Confirm the new key: SHA256:new"
        );
        assert_eq!(message_text("authFailed", "x"), "Authentication failed");
        assert_eq!(message_text("incomplete", ""), "Backup incomplete");
        assert_eq!(
            message_text("notFound", ""),
            "Wake the tablet and check it is on the same Wi-Fi, or enter its address."
        );
        assert_eq!(
            message_text("notATablet", ""),
            "The device at this address did not identify as a reMarkable tablet."
        );
        assert_eq!(
            message_text("discoverNote", ""),
            "Discovery scans your local network and asks your configured DNS resolver for the name remarkable; entering the tablet's address skips the lookup."
        );
        assert_eq!(
            message_text("keyringNotChanged", ""),
            "Paperline could not change the password in the system keyring. Unlock the keyring and try again."
        );
        assert_eq!(message_text("", "x"), "");
        assert_eq!(message_text("unknown", "x"), "");
    }

    #[test]
    fn addresses_are_ip_addresses_or_host_names() {
        for ok in [
            "192.0.2.40",
            "2001:db8::1",
            "::1",
            "remarkable",
            "remarkable.local",
            "tablet-2.example",
            "a",
        ] {
            assert!(valid_address(ok), "{ok}");
        }
        let longest = "a".repeat(MAX_HOST_LEN);
        assert!(valid_address(&longest));
        for bad in [
            "",
            "root@192.0.2.40",
            "192.0.2.40:22",
            "[2001:db8::1]",
            "2001:db8::1%eth0",
            "a b",
            " 192.0.2.40",
            "-tablet",
            "tablet-",
            ".tablet",
            "tablet.",
            "tablet_2",
            "tablet/x",
            "tablet\n",
            "tåblet",
        ] {
            assert!(!valid_address(bad), "{bad:?}");
        }
        assert!(!valid_address(&"a".repeat(MAX_HOST_LEN + 1)));
    }

    #[test]
    fn backup_results_map_to_states_and_messages() {
        let receipt = |verified: bool| BackupReceipt {
            path: PathBuf::from("/nonexistent/backup"),
            verified,
            files: 1,
            bytes: 1,
            mismatches: if verified {
                vec![]
            } else {
                vec!["x".to_owned()]
            },
            recopied: 0,
            changed: Vec::new(),
        };
        assert_eq!(backup_outcome(&Ok(receipt(true))), ("verified", ""));
        assert_eq!(backup_outcome(&Ok(receipt(false))), ("failed", "mismatch"));
        assert_eq!(
            backup_outcome(&Err(DeviceError::Interrupted)),
            ("incomplete", "incomplete")
        );
        assert_eq!(
            backup_outcome(&Err(DeviceError::NoSpace { need: 2, have: 1 })),
            ("failed", "noSpace")
        );
        assert_eq!(
            backup_outcome(&Err(DeviceError::Refused {
                template: "backup-size"
            })),
            ("failed", "refused")
        );
        for other in [
            DeviceError::Unreachable,
            DeviceError::AuthFailed,
            DeviceError::Remote {
                template: "x",
                exit: 1,
            },
            DeviceError::Io(std::io::Error::other("x")),
        ] {
            assert_eq!(backup_outcome(&Err(other)), ("failed", "backupFailed"));
        }
    }

    /// A finished backup names each kind of file that changed during it once, in `FileKind`
    /// order, with its own message; a backup that ended without a receipt names none. Every id
    /// is in the message table.
    #[test]
    fn the_kinds_of_file_that_changed_map_to_their_messages() {
        let receipt = |changed: Vec<FileKind>| {
            Ok(BackupReceipt {
                path: PathBuf::from("/nonexistent/backup"),
                verified: changed.is_empty(),
                files: 3,
                bytes: 3,
                mismatches: Vec::new(),
                recopied: 2,
                changed,
            })
        };
        assert!(changed_ids(&receipt(Vec::new())).is_empty());
        assert_eq!(
            changed_ids(&receipt(vec![FileKind::SearchIndex])),
            ["changedSearchIndex"]
        );
        assert_eq!(
            changed_ids(&receipt(vec![
                FileKind::Other,
                FileKind::Documents,
                FileKind::Settings,
                FileKind::Documents,
                FileKind::SearchIndex,
            ])),
            CHANGED_IDS
        );
        assert!(changed_ids(&Err(DeviceError::Interrupted)).is_empty());
        for id in CHANGED_IDS {
            assert!(MESSAGE_IDS.contains(&id), "{id}");
            assert!(!message_text(id, "").is_empty(), "{id}");
        }
        assert_eq!(phase_id(BackupPhase::Recopying), "recopying");
        assert_eq!(phase_id(BackupPhase::Rechecking), "rechecking");
        assert!(BACKUP_PHASES.contains(&"recopying") && BACKUP_PHASES.contains(&"rechecking"));
    }

    #[test]
    fn check_outcomes_map_to_ssh_states_and_messages() {
        let info = |model| TabletInfo {
            model,
            software: "3.0".to_owned(),
            read_ms: 5,
        };
        let mut view = DeviceView::default();
        show_checked(
            &mut view,
            Checked::KeyChanged {
                presented: "SHA256:new".to_owned(),
                stored: "SHA256:old".to_owned(),
            },
            "SHA256:old",
        );
        assert_eq!(
            (view.ssh, view.message),
            ("hostKeyChanged", "hostKeyChanged")
        );
        assert_eq!(view.host_key_fingerprint, "SHA256:new");
        assert_eq!(view.previous_host_key_fingerprint, "SHA256:old");
        show_checked(&mut view, Checked::Unreachable, "SHA256:old");
        assert_eq!((view.ssh, view.message), ("notChecked", "unreachable"));
        assert_eq!(
            view.host_key_fingerprint, "SHA256:old",
            "an unconfirmed key is shown only while it waits"
        );
        assert_eq!(view.previous_host_key_fingerprint, "");
        show_checked(
            &mut view,
            Checked::KeyUnknown {
                presented: "SHA256:first".to_owned(),
            },
            "",
        );
        assert_eq!(
            (view.ssh, view.message),
            ("hostKeyUnknown", "confirmHostKey")
        );
        assert_eq!(view.host_key_fingerprint, "SHA256:first");
        show_checked(&mut view, Checked::NoPassword, "SHA256:k");
        assert_eq!((view.ssh, view.message), ("authNeeded", "passwordNeeded"));
        show_checked(&mut view, Checked::AuthFailed, "SHA256:k");
        assert_eq!((view.ssh, view.message), ("authNeeded", "authFailed"));
        show_checked(&mut view, Checked::NoAddress, "SHA256:k");
        assert_eq!((view.ssh, view.message), ("notChecked", "noAddress"));
        show_checked(&mut view, Checked::KeyringLocked, "SHA256:k");
        assert_eq!((view.ssh, view.message), ("notChecked", "keyringLocked"));
        show_checked(&mut view, Checked::KeyringNotChanged, "SHA256:k");
        assert_eq!(
            (view.ssh, view.message),
            ("notChecked", "keyringNotChanged")
        );
        show_checked(&mut view, Checked::Refused, "SHA256:k");
        assert_eq!((view.ssh, view.message), ("reachable", "refused"));
        show_checked(
            &mut view,
            Checked::Reachable {
                info: info(TabletModel::Rm2),
                tablet: true,
            },
            "SHA256:k",
        );
        assert_eq!((view.ssh, view.message), ("reachable", ""));
        assert_eq!(
            (
                view.model.as_str(),
                view.software.as_str(),
                view.info_read_ms
            ),
            ("reMarkable 2", "3.0", Some(5))
        );
        assert_eq!(view.host_key_fingerprint, "SHA256:k");
        show_checked(
            &mut view,
            Checked::Reachable {
                info: info(TabletModel::Unknown("Board".to_owned())),
                tablet: false,
            },
            "SHA256:k",
        );
        assert_eq!((view.ssh, view.message), ("reachable", "notATablet"));
        assert_eq!(view.model, "Board");
    }

    #[test]
    fn withdrawal_markers_round_trip_and_stay_bounded() {
        let markers = vec![
            ("192.0.2.40".to_owned(), "SHA256:abc".to_owned()),
            (String::new(), "SHA256:def".to_owned()),
        ];
        let raw = format_withdrawn(&markers);
        assert_eq!(raw, "192.0.2.40 SHA256:abc; SHA256:def");
        assert_eq!(parse_withdrawn(&raw), markers);
        assert!(parse_withdrawn("").is_empty());
        assert_eq!(
            parse_withdrawn("root@x SHA256:a;192.0.2.1 bad key;192.0.2.1;192.0.2.1 SHA256:ok"),
            vec![("192.0.2.1".to_owned(), "SHA256:ok".to_owned())],
            "a hand-edited value keeps only well-formed markers"
        );
        let many = (0..80)
            .map(|n| format!("192.0.2.{n} SHA256:k{n}"))
            .collect::<Vec<_>>()
            .join(";");
        assert_eq!(parse_withdrawn(&many).len(), MAX_WITHDRAWN_HARD);
    }

    /// G29 fix round 1, Minor 1: what the removals do to the view's message.
    #[test]
    fn removal_messages_follow_the_markers() {
        let removals = |here, earlier, not_saved| Removals {
            here,
            earlier,
            not_saved,
        };
        // `withdrawalNotSaved` goes over every message but a key that waits for confirmation and a
        // removal refused as full (the R1-1 row below).
        for message in [
            "",
            "unreachable",
            "notFound",
            "authFailed",
            "keyringNotChanged",
            "busy",
        ] {
            assert_eq!(
                settled_message(message, &removals(false, false, true), false),
                "withdrawalNotSaved",
                "{message}"
            );
        }
        for message in ["confirmHostKey", "hostKeyChanged"] {
            assert_eq!(
                settled_message(message, &removals(true, true, true), true),
                message
            );
        }
        // A removed password still shown as stored keeps its message, also after a check of a
        // sleeping tablet; a message that asks the user for something else stays.
        let here = removals(true, false, false);
        assert_eq!(settled_message("", &here, true), "keyringNotChanged");
        assert_eq!(
            settled_message("unreachable", &here, true),
            "keyringNotChanged"
        );
        // R1-2: a discovery that found nothing shows its own text from `state` (TabletCard).
        assert_eq!(
            settled_message("notFound", &here, true),
            "keyringNotChanged"
        );
        assert_eq!(settled_message("authFailed", &here, true), "authFailed");
        assert_eq!(
            settled_message("withdrawalsFull", &here, true),
            "withdrawalsFull"
        );
        // R1-1: a removal refused as full stays said, even while another key's marker is unsaved:
        // this key's password is not withdrawn, and `withdrawalNotSaved` would say it is.
        assert_eq!(
            settled_message("withdrawalsFull", &removals(false, true, true), true),
            "withdrawalsFull"
        );
        // A newly confirmed key's marker whose delete was not tried yet shows no password as
        // stored, so it says nothing of its own; a refused delete of it does.
        assert_eq!(settled_message("", &here, false), "");
        assert_eq!(
            settled_message("keyringNotChanged", &here, false),
            "keyringNotChanged"
        );
        assert_eq!(
            settled_message("oldPasswordKept", &removals(true, true, false), false),
            "oldPasswordKept"
        );
        // Removal messages go with the removals.
        assert_eq!(
            settled_message("keyringNotChanged", &removals(false, true, false), true),
            "oldPasswordKept"
        );
        assert_eq!(
            settled_message("withdrawalNotSaved", &removals(false, false, false), false),
            ""
        );
        assert_eq!(
            settled_message("oldPasswordKept", &removals(false, false, false), false),
            ""
        );
    }

    #[test]
    fn one_signal_per_finished_backup() {
        assert_eq!(backup_signals(0, 0), 0);
        assert_eq!(
            backup_signals(0, 1),
            1,
            "a backup that ended between two drains"
        );
        assert_eq!(backup_signals(1, 2), 1, "the same failure again");
        assert_eq!(backup_signals(3, 5), 2);
        assert_eq!(backup_signals(5, 3), 0, "a counter that went back");
        assert_eq!(backup_signals(0, u64::MAX), MAX_FINISH_SIGNALS);
    }

    #[test]
    fn model_slugs_map_to_product_names() {
        for model in [
            TabletModel::Rm1,
            TabletModel::Rm2,
            TabletModel::PaperPro,
            TabletModel::PaperProMove,
        ] {
            assert_eq!(model_name(model.slug()), model.display_name());
        }
        assert_eq!(model_name("unknown"), "unknown");
        assert_eq!(model_name(""), "");
    }

    #[test]
    fn the_override_sets_each_field_it_names() {
        let mut view = DeviceView {
            state: "idle",
            ssh: "notChecked",
            backup_state: "idle",
            model: "reMarkable 2".to_owned(),
            ..DeviceView::default()
        };
        apply_override(
            &mut view,
            &serde_json::json!({
                "state": "multiple",
                "ssh": "hostKeyChanged",
                "foundBy": "lanScan",
                "address": "192.0.2.40",
                "hostKeyFingerprint": "SHA256:new",
                "previousHostKeyFingerprint": "SHA256:old",
                "software": "3.1",
                "hasPassword": true,
                "message": "hostKeyChanged",
                "backupState": "running",
                "backupPhase": "copying",
                "backupDone": 50,
                "backupTotal": 200,
                "backupsFinished": 3,
                "backupPath": "/nonexistent/b",
                "backupChanged": ["changedOther", "bogus", "changedSearchIndex", 3],
                "backupPass": 2,
                "infoReadMs": 7,
                "candidates": [
                    { "address": "192.0.2.40", "banner": "SSH-2.0-dropbear_2099.1", "foundBy": "lanScan" },
                    { "address": "192.0.2.41", "banner": "b", "foundBy": "nonsense" },
                    "not an object"
                ],
                "unknownField": 1
            }),
        );
        assert_eq!(
            (view.state, view.ssh, view.found_by, view.message),
            ("multiple", "hostKeyChanged", "lanScan", "hostKeyChanged")
        );
        assert_eq!(view.address, "192.0.2.40");
        assert_eq!(view.host_key_fingerprint, "SHA256:new");
        assert_eq!(view.previous_host_key_fingerprint, "SHA256:old");
        assert_eq!(view.model, "reMarkable 2", "a field not named stays");
        assert_eq!(view.software, "3.1");
        assert!(view.has_password);
        assert_eq!(
            (view.backup_state, view.backup_phase),
            ("running", "copying")
        );
        assert_eq!((view.backup_done, view.backup_total), (50, 200));
        assert_eq!(view.backups_finished, 3);
        assert_eq!(view.backup_path, "/nonexistent/b");
        assert_eq!(
            view.backup_changed,
            ["changedSearchIndex", "changedOther"],
            "only changed… ids, in table order"
        );
        assert_eq!(view.backup_pass, 2);
        apply_override(&mut view, &serde_json::json!({ "backupPass": 4 }));
        assert_eq!(view.backup_pass, 2, "a pass past the last is ignored");
        apply_override(&mut view, &serde_json::json!({ "backupPass": 0 }));
        assert_eq!(view.backup_pass, 0);
        assert_eq!(view.info_read_ms, Some(7));
        assert_eq!(view.candidates.len(), 2);
        assert_eq!(view.candidates[0].found_by, "lanScan");
        assert_eq!(view.candidates[1].found_by, "", "an unknown id is dropped");
        apply_override(
            &mut view,
            &serde_json::json!({ "state": "bogus", "ssh": "", "message": "bogus", "infoReadMs": null }),
        );
        assert_eq!(view.state, "multiple", "an unknown state is ignored");
        assert_eq!(view.ssh, "hostKeyChanged");
        assert_eq!(view.message, "", "an unknown message id clears the message");
        assert_eq!(view.info_read_ms, None);
        let many: Vec<serde_json::Value> = (0..MAX_CANDIDATES + 10)
            .map(|n| serde_json::json!({ "address": format!("192.0.2.{n}") }))
            .collect();
        apply_override(&mut view, &serde_json::json!({ "candidates": many }));
        assert_eq!(view.candidates.len(), MAX_CANDIDATES);
        apply_override(&mut view, &serde_json::json!([1, 2]));
        assert_eq!(
            view.candidates.len(),
            MAX_CANDIDATES,
            "not an object: ignored"
        );
    }

    /// G39: the seam's synthetic backup list (each entry a `BackupSummary` by its bridge key
    /// names, the model as its slug), whether it was cut, and the list's message.
    #[test]
    fn the_override_sets_the_backup_list() {
        let mut view = DeviceView::default();
        apply_override(
            &mut view,
            &serde_json::json!({
                "backups": [
                    { "path": "/nonexistent/rm2-20231114-221321", "model": "rm2", "taken": "2023-11-14T22:13:21Z",
                      "bytes": 42, "bytesApproximate": true, "verified": false },
                    { "path": "/nonexistent/rm2-20231114-221320", "model": "paper-pro", "taken": "2023-11-14T22:13:20Z",
                      "bytes": 7, "verified": true },
                    "not an object"
                ],
                "backupsCut": true,
                "backupsMessage": "backupsUnreadable"
            }),
        );
        assert_eq!(
            view.backups,
            [
                BackupSummary {
                    path: PathBuf::from("/nonexistent/rm2-20231114-221321"),
                    model: "rm2".to_owned(),
                    taken: "2023-11-14T22:13:21Z".to_owned(),
                    bytes: 42,
                    bytes_approximate: true,
                    verified: false,
                },
                BackupSummary {
                    path: PathBuf::from("/nonexistent/rm2-20231114-221320"),
                    model: "paper-pro".to_owned(),
                    taken: "2023-11-14T22:13:20Z".to_owned(),
                    bytes: 7,
                    bytes_approximate: false,
                    verified: true,
                },
            ]
        );
        assert!(view.backups_cut);
        assert_eq!(view.backups_message, "backupsUnreadable");
        apply_override(&mut view, &serde_json::json!({ "backupsMessage": "busy" }));
        assert_eq!(
            view.backups_message, "backupsUnreadable",
            "not one of the list's ids: ignored"
        );
        apply_override(
            &mut view,
            &serde_json::json!({ "backupsMessage": "", "backupsCut": false }),
        );
        assert_eq!((view.backups_message, view.backups_cut), ("", false));
        let many: Vec<serde_json::Value> = (0..MAX_BACKUPS + 10)
            .map(|n| serde_json::json!({ "path": format!("/nonexistent/{n}"), "bytes": n }))
            .collect();
        apply_override(&mut view, &serde_json::json!({ "backups": many }));
        assert_eq!(view.backups.len(), MAX_BACKUPS);
        apply_override(&mut view, &serde_json::json!({ "backups": [] }));
        assert!(view.backups.is_empty());
    }

    #[test]
    fn debug_output_carries_no_address_fingerprint_banner_or_path() {
        let view = DeviceView {
            address: "192.0.2.40".to_owned(),
            host_key_fingerprint: "SHA256:secretish".to_owned(),
            previous_host_key_fingerprint: "SHA256:older".to_owned(),
            backup_path: "/nonexistent/private-folder".to_owned(),
            candidates: vec![CandidateView {
                address: "192.0.2.41".to_owned(),
                banner: "SSH-2.0-dropbear_2099.1".to_owned(),
                found_by: "lanScan",
            }],
            ..DeviceView::default()
        };
        let text = format!("{view:?} {:?}", view.candidates[0]);
        for private in ["192.0.2", "SHA256", "private-folder", "dropbear"] {
            assert!(!text.contains(private), "{private} in {text}");
        }
        assert!(text.contains("lanScan"));
    }

    #[test]
    fn stored_values_are_used_only_when_valid() {
        let settings = crate::logic::MemorySettings::new();
        settings.set_str(ADDRESS_KEY, "192.0.2.40:22");
        assert_eq!(stored_address(&settings), "");
        settings.set_str(ADDRESS_KEY, "192.0.2.40");
        assert_eq!(stored_address(&settings), "192.0.2.40");
        settings.set_str(HOST_KEY_KEY, "SHA256:with space");
        assert_eq!(stored_fingerprint(&settings), "");
        settings.set_str(
            HOST_KEY_KEY,
            &format!("SHA256:{}", "a".repeat(MAX_FINGERPRINT_LEN)),
        );
        assert_eq!(stored_fingerprint(&settings), "");
        settings.set_str(HOST_KEY_KEY, "SHA256:abc+/=");
        assert_eq!(stored_fingerprint(&settings), "SHA256:abc+/=");
        assert!(usable_dir("/nonexistent/backups"));
        assert!(!usable_dir(""));
        assert!(!usable_dir("relative/backups"));
        assert!(!usable_dir("/nonexistent/a\0b"));
        assert!(!usable_dir(&format!("/{}", "a".repeat(MAX_DIR_LEN))));
    }

    #[test]
    fn a_candidate_keeps_how_it_was_found() {
        let found = Candidate {
            addr: "192.0.2.40".parse().unwrap(),
            banner: "SSH-2.0-dropbear_2099.1".to_owned(),
            via: FoundBy::LanScan,
        };
        let view = candidate_view(&found);
        assert_eq!(
            (view.address.as_str(), view.banner.as_str(), view.found_by),
            ("192.0.2.40", "SSH-2.0-dropbear_2099.1", "lanScan")
        );
        let typed = Candidate {
            via: FoundBy::Manual,
            ..found
        };
        assert_eq!(candidate_view(&typed).found_by, "manual");
    }

    fn rt() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    }

    #[test]
    fn a_pending_keyring_waits_until_it_is_open() {
        let rt = rt();
        let (keyring, open) = PendingKeyring::new();
        let keyring = Arc::new(keyring);
        assert_eq!(keyring.backend_name(), "");
        assert!(!keyring.persistent());
        let key = password_key("SHA256:k");
        let waiting = {
            let keyring = Arc::clone(&keyring);
            let key = key.clone();
            rt.spawn(async move { keyring.set(&key, Secret::new(b"pw".to_vec())).await })
        };
        rt.block_on(async {
            for _ in 0..10 {
                tokio::task::yield_now().await;
            }
        });
        assert!(!waiting.is_finished(), "the call waits for the keyring");
        let memory: Arc<dyn SecretStore> = Arc::new(MemoryStore::new());
        open(Arc::clone(&memory));
        rt.block_on(waiting).unwrap().unwrap();
        let read = rt.block_on(memory.get(&key)).unwrap().unwrap();
        assert_eq!(read.expose(), b"pw");
        assert_eq!(
            rt.block_on(keyring.get(&key)).unwrap().unwrap().expose(),
            b"pw"
        );
        rt.block_on(keyring.delete(&key)).unwrap();
        assert!(rt.block_on(memory.get(&key)).unwrap().is_none());
        assert_eq!(keyring.backend_name(), memory.backend_name());
        assert_eq!(keyring.persistent(), memory.persistent());
    }

    #[test]
    fn a_keyring_never_opened_is_unavailable() {
        let rt = rt();
        let (keyring, open) = PendingKeyring::new();
        drop(open);
        let key = password_key("SHA256:k");
        assert_eq!(
            rt.block_on(keyring.get(&key)).err(),
            Some(SecretError::Unavailable)
        );
    }
}
