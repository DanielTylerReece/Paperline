// SPDX-License-Identifier: AGPL-3.0-or-later
//! Server choice, probe, pairing and sync-status mapping behind `PairingController` and
//! `SyncStatus` (Task E4). The bridge objects only forward here: every decision (what a probe or a
//! pairing outcome shows, which notice wins, when the engine's status replaces the last known
//! pairing, what the settings hold) is a function of this module.
//!
//! **Message ids.** Rust hands QML stable ids; [`message_text`] is the one English table of this
//! task, and QML shows each id through `qsTr` (E2's `Gates`).
use std::fs::{DirBuilder, File, OpenOptions, Permissions};
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use crossbeam_channel::Receiver;
use pl_store::settings::Settings;
use pl_sync::auth::{AccountInfo, Auth, ProbeResult};
use pl_sync::engine::{PairError, SyncEvent, SyncNotice, SyncStatusSnapshot};
use pl_sync::error::SyncError;
use pl_sync::http::{Http, HttpConfig, validate_ca_pem};
use pl_sync::server::{ServerKind, cloud_limit_warning};

use super::shortcuts::MAX_SETTING_BYTES;

/// `server.kind`: `rmfakecloud` or `official`.
pub const KIND_KEY: &str = "server.kind";
/// `server.url`: the self-hosted server's address.
pub const URL_KEY: &str = "server.url";
/// `server.ca_path`: a user CA file trusted besides the system roots.
pub const CA_PATH_KEY: &str = "server.ca_path";
/// `server.auth_url`: the official cloud's token host override (tests and staging).
pub const AUTH_URL_KEY: &str = "server.auth_url";
/// `server.sync_url`: the official cloud's sync host override.
pub const SYNC_URL_KEY: &str = "server.sync_url";
/// `sync.paired`: the last known pairing state, for the first frame before the engine answers
/// (CR-E1-11).
pub const PAIRED_KEY: &str = "sync.paired";
/// `library.cloud_warning_dismissed`: LIB-14's warning was dismissed (CR-E1-11).
pub const WARNING_DISMISSED_KEY: &str = "library.cloud_warning_dismissed";

/// A code's length.
const CODE_LEN: usize = 8;
/// The most UTF-16 units of typed or pasted text the bridge reads for a code; the rest is never
/// copied.
pub const MAX_CODE_INPUT: usize = 256;
/// The largest CA file `trustCa` reads (a CA certificate is about 1-2 KiB).
pub const MAX_TRUSTED_CA_BYTES: u64 = 64 << 10;
/// The largest `server.ca_path` file read for a probe or a fingerprint: the bound the sync hub
/// reads it with, so the probe and the engine trust the same file.
pub const MAX_CA_FILE_BYTES: u64 = 1 << 20;
/// The probe's connect and read timeout.
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// Why a server choice was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerChoiceError {
    /// A self-hosted server without an address.
    Empty,
    /// An unknown kind, or an address pl-sync refuses (not http(s), credentials, a query, too long).
    Rejected,
}

/// A server the user chose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerChoice {
    /// `"rmfakecloud"` or `"official"`.
    pub kind: &'static str,
    /// The address as entered, trimmed; empty for the official cloud.
    pub url: String,
    /// Tokens and documents would travel unencrypted (an `http://` address).
    pub plain_http: bool,
}

/// The code as the server expects it: ASCII letters and digits only, lower-cased, at most 8
/// (spec §4.7 "input is lowercased", §4.8 paste fills all boxes).
pub fn normalize_code(text: &str) -> String {
    text.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .take(CODE_LEN)
        .collect()
}

/// Whether `code` is a complete code: exactly 8 lower-case ASCII letters or digits.
pub fn code_complete(code: &str) -> bool {
    code.len() == CODE_LEN
        && code
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

/// Checks the user's server choice: `"rmfakecloud"` needs an address pl-sync accepts
/// (`ServerKind::rmfakecloud`: http or https, no credentials, query or fragment) of at most
/// `MAX_SETTING_BYTES` (it is stored); `"official"` takes no address.
pub fn choose_server(kind: &str, url: &str) -> Result<ServerChoice, ServerChoiceError> {
    match kind {
        "official" => Ok(official()),
        "rmfakecloud" => {
            let url = url.trim();
            if url.is_empty() {
                return Err(ServerChoiceError::Empty);
            }
            if url.len() > MAX_SETTING_BYTES {
                return Err(ServerChoiceError::Rejected);
            }
            let server = ServerKind::rmfakecloud(url).map_err(|_| ServerChoiceError::Rejected)?;
            Ok(ServerChoice {
                kind: "rmfakecloud",
                url: url.to_owned(),
                plain_http: matches!(&server, ServerKind::RmFakeCloud { base, .. } if base.scheme() == "http"),
            })
        }
        _ => Err(ServerChoiceError::Rejected),
    }
}

fn official() -> ServerChoice {
    ServerChoice {
        kind: "official",
        url: String::new(),
        plain_http: false,
    }
}

/// The server the settings name, as `PairingController` shows it at start: the official cloud when
/// `server.kind` says so, else rmfakecloud (the first-run default) with the stored address. An
/// address pl-sync refuses (a hand-edited file) is shown as stored, so the user can correct it, but
/// never past `MAX_SETTING_BYTES`.
pub fn stored_server(kind: Option<&str>, url: Option<&str>) -> ServerChoice {
    if kind == Some("official") {
        return official();
    }
    let url = url.filter(|u| u.len() <= MAX_SETTING_BYTES).unwrap_or("");
    choose_server("rmfakecloud", url).unwrap_or_else(|_| ServerChoice {
        kind: "rmfakecloud",
        url: url.trim().to_owned(),
        plain_http: false,
    })
}

/// Whether `settings` already name `choice` (then nothing is written and the engine is kept).
pub fn server_unchanged(settings: &Settings, choice: &ServerChoice) -> bool {
    settings.get_str(KIND_KEY).as_deref() == Some(choice.kind)
        && (choice.kind == "official"
            || settings.get_str(URL_KEY).as_deref() == Some(choice.url.as_str()))
}

/// Stores `choice`: `server.kind`, and `server.url` for a self-hosted server. Choosing the official
/// cloud leaves `server.url` and the official host overrides as they are.
pub fn apply_server(settings: &mut Settings, choice: &ServerChoice) {
    settings.set_str(KIND_KEY, choice.kind);
    if choice.kind == "rmfakecloud" {
        settings.set_str(URL_KEY, &choice.url);
    }
}

/// The server the settings configure, read as the sync hub reads them to start an engine: `None`
/// when no server is set or its address is refused.
pub fn configured_server(settings: &Settings) -> Option<ServerKind> {
    match settings.get_str(KIND_KEY).as_deref() {
        Some("rmfakecloud") => {
            ServerKind::rmfakecloud(&settings.get_str(URL_KEY).unwrap_or_default()).ok()
        }
        Some("official") => ServerKind::official_with_overrides(
            settings.get_str(AUTH_URL_KEY).as_deref(),
            settings.get_str(SYNC_URL_KEY).as_deref(),
        )
        .ok(),
        _ => None,
    }
}

/// `(probeState, message id, tls fingerprint)` for a probe's outcome. `Auth::probe` answers a busy
/// server (429) or a failing one (5xx, e.g. a proxy whose rmfakecloud is down) with an error to
/// retry later, not with "not rmfakecloud": it reads as unreachable ("check that the server is
/// running").
pub fn probe_view(result: &Result<ProbeResult, SyncError>) -> (&'static str, &'static str, String) {
    match result {
        Ok(probe) if probe.is_rmfakecloud => ("ok", "probeOk", String::new()),
        Err(SyncError::Tls { fingerprint_sha256 }) => {
            ("tls", "probeTls", fingerprint_sha256.clone())
        }
        Err(SyncError::Network | SyncError::TooManyRequests { .. }) => {
            ("unreachable", "probeUnreachable", String::new())
        }
        Err(SyncError::Status(status)) if (500..=599).contains(status) => {
            ("unreachable", "probeUnreachable", String::new())
        }
        Ok(_) | Err(_) => ("notRmfakecloud", "probeNotRmfakecloud", String::new()),
    }
}

/// Probes `choice` with the product HTTP client (system roots plus `extra_ca_pem`, the system
/// proxy settings): rmfakecloud's `GET /health`; the official cloud is not probed. A CA file the
/// client refuses reads as an untrusted certificate with no fingerprint, as the engine reports it.
/// The client is built on the blocking pool (it reads the system's certificates).
pub async fn probe_server(
    choice: &ServerChoice,
    extra_ca_pem: Option<Vec<u8>>,
) -> (&'static str, &'static str, String) {
    if choice.kind == "official" {
        return ("ok", "", String::new());
    }
    let config = HttpConfig {
        user_agent: format!("Paperline/{}", env!("CARGO_PKG_VERSION")),
        extra_ca_pem,
        timeout: PROBE_TIMEOUT,
    };
    match tokio::task::spawn_blocking(move || Http::new(&config)).await {
        Ok(Ok(http)) => probe_with(&http, choice).await,
        Ok(Err(_)) => ("tls", "probeTls", String::new()),
        // The blocking task panicked or the runtime is shutting down.
        Err(_) => ("unreachable", "probeUnreachable", String::new()),
    }
}

/// [`probe_server`] with a given client (tests pass `Http::new_without_proxy`, so they reach only
/// the loopback servers they started).
pub async fn probe_with(
    http: &Http,
    choice: &ServerChoice,
) -> (&'static str, &'static str, String) {
    if choice.kind == "official" {
        return ("ok", "", String::new());
    }
    match ServerKind::rmfakecloud(&choice.url) {
        Ok(server) => probe_view(&Auth::probe(http, &server).await),
        Err(_) => ("unreachable", "noServer", String::new()),
    }
}

/// `(pairState, message id)` for a failed pairing.
pub fn pair_view(event: &PairError) -> (&'static str, &'static str) {
    match event {
        PairError::CodeRejected => ("codeRejected", "codeRejected"),
        PairError::Sync10 => ("sync10", "sync10"),
        PairError::Unreachable => ("error", "probeUnreachable"),
        PairError::TlsUntrusted { .. } => ("error", "probeTls"),
        PairError::NotRmFakeCloud => ("error", "probeNotRmfakecloud"),
        PairError::Other(_) => ("error", "pairError"),
    }
}

/// What a sync event says about a pairing `PairingController` asked for: `Paired` succeeded,
/// `PairFailed` and `Sync10Refused` failed; every other event is not about it.
pub fn pair_event(event: &SyncEvent) -> Option<(&'static str, &'static str)> {
    match event {
        SyncEvent::Paired(_) => Some(("paired", "")),
        SyncEvent::PairFailed(error) => Some(pair_view(error)),
        SyncEvent::Sync10Refused => Some(("sync10", "sync10")),
        _ => None,
    }
}

/// The notice id for the status line. The snapshot carries one notice (pl-sync picks it; B6f
/// gives `KeyringUnreadable` the top precedence); without one, a paired app whose server is not
/// reachable is offline.
pub fn notice_id(notice: Option<&SyncNotice>, connected: bool, paired: bool) -> &'static str {
    match notice {
        Some(SyncNotice::KeyringUnreadable) => "keyringLocked",
        Some(SyncNotice::LocalDataNewer { .. }) => "localDataNewer",
        Some(SyncNotice::TlsUntrusted { .. }) => "tlsUntrusted",
        Some(SyncNotice::RePairNeeded) => "rePairNeeded",
        Some(SyncNotice::CacheNotDeleted) => "cacheNotDeleted",
        Some(SyncNotice::UnpairFailed) => "unpairFailed",
        Some(SyncNotice::UnpairRecordStuck) => "unpairRecordStuck",
        Some(SyncNotice::LocalDataUnavailable) => "localDataUnavailable",
        Some(SyncNotice::Sync10) => "sync10",
        Some(SyncNotice::ServerBusy) => "serverBusy",
        Some(SyncNotice::EmptyAccount) => "emptyAccount",
        None if paired && !connected => "offline",
        None => "",
    }
}

/// Every message id of this task and its English text ("spec" ones verbatim, the rest plan
/// wording, OD-E1-1). `keyringLocked` is E2's `Gates.notice` text exactly (CA57).
const MESSAGES: &[(&str, &str)] = &[
    ("probeOk", "Server answered: rmfakecloud"),
    (
        "probeUnreachable",
        "No answer from the server. Check the address and that the server is running.",
    ),
    ("probeTls", "The server's certificate is not trusted"),
    (
        "probeNotRmfakecloud",
        "This server did not answer like rmfakecloud.",
    ),
    ("plainHttp", "Tokens and documents travel unencrypted"),
    ("codeIncomplete", "Enter the 8-character code"),
    (
        "codeRejected",
        "Code not accepted. Codes expire after 5 minutes and work once",
    ),
    (
        "sync10",
        "This account uses sync 1.0, which Paperline cannot read. Turn on sync 1.5 for it on the server, then press Sync now.",
    ),
    ("noServer", "Choose a server first."),
    ("pairError", "Pairing failed (server answered %1)."),
    ("offline", "Offline"),
    ("serverBusy", "Server busy, retrying"),
    ("rePairNeeded", "Re-pair needed"),
    (
        "rePairNeededRestart",
        "Re-pair needed: the server's signing key changed. If rmfakecloud was restarted without JWT_SECRET_KEY set, every device has to pair again.",
    ),
    ("tlsUntrusted", "The server's certificate is not trusted"),
    (
        "emptyAccount",
        "No documents yet: has your tablet synced to this server?",
    ),
    (
        "localDataNewer",
        "This library was written by a newer Paperline. Update Paperline to open it.",
    ),
    (
        "keyringLocked",
        "Paperline can't read the system keyring (it is locked or not available), so sync is paused. Your library stays available. Unlock the keyring and choose Sync now.",
    ),
    (
        "noKeyring",
        "No keyring available: you will be asked again next time",
    ),
    (
        "cacheNotDeleted",
        "The documents of the unpaired account could not be deleted yet",
    ),
    (
        "unpairFailed",
        "Unpairing failed: the keyring did not delete the device token",
    ),
    (
        "unpairRecordStuck",
        "The record of an unpair could not be cleared from this computer",
    ),
    (
        "localDataUnavailable",
        "The library on this computer could not be opened. A library on a network file system (NFS) is not supported.",
    ),
];

/// The table's own copy of `id`, if `id` is a message id.
fn message_id(id: &str) -> Option<&'static str> {
    MESSAGES
        .iter()
        .find(|(known, _)| *known == id)
        .map(|(known, _)| *known)
}

/// The English text of a message id ("" for "" and for an unknown id).
pub fn message_text(id: &str) -> &'static str {
    MESSAGES
        .iter()
        .find(|(known, _)| *known == id)
        .map_or("", |(_, text)| text)
}

/// What `SyncStatus` shows. `Debug` leaves out the server label, the account name and the
/// certificate fingerprint (spec §13.3: logs carry no private data).
#[derive(Clone, PartialEq, Default)]
pub struct StatusView {
    /// Paired (or, until the engine answers, and while the keyring cannot be read, the last known
    /// pairing).
    pub paired: bool,
    /// The last poll reached the server.
    pub connected: bool,
    /// Host and port, or "reMarkable cloud".
    pub server_label: String,
    /// `"rmfakecloud"`, `"official"` or "" (no server configured).
    pub server_kind: String,
    /// Last successful poll (ms since the epoch).
    pub last_sync_ms: Option<i64>,
    /// Documents fetched by the running mirror.
    pub fetch_done: i32,
    /// Documents the running mirror fetches.
    pub fetch_total: i32,
    /// A message id ([`message_text`]) or "".
    pub notice: &'static str,
    /// The rejected certificate's SHA-256 while the notice is `tlsUntrusted`.
    pub tls_fingerprint: String,
    /// The account behind the pairing.
    pub account_name: String,
    /// The keyring's name ("" until it answers).
    pub keyring_backend: String,
    /// The keyring keeps secrets after exit (true until it answers).
    pub keyring_persistent: bool,
    /// LIB-14's warning shows.
    pub cloud_limit_warning: bool,
    /// An unpair was asked for and has not finished (B6).
    pub unpair_pending: bool,
}

impl std::fmt::Debug for StatusView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StatusView")
            .field("paired", &self.paired)
            .field("connected", &self.connected)
            .field("server_label", &"<redacted>")
            .field("server_kind", &self.server_kind)
            .field("last_sync_ms", &self.last_sync_ms)
            .field("fetch_done", &self.fetch_done)
            .field("fetch_total", &self.fetch_total)
            .field("notice", &self.notice)
            .field("tls_fingerprint", &"<redacted>")
            .field("account_name", &"<redacted>")
            .field("keyring_backend", &self.keyring_backend)
            .field("keyring_persistent", &self.keyring_persistent)
            .field("cloud_limit_warning", &self.cloud_limit_warning)
            .field("unpair_pending", &self.unpair_pending)
            .finish()
    }
}

/// What the view needs besides the engine's snapshot.
#[derive(Debug, Clone, Default)]
pub struct StatusInputs {
    /// `sync.paired`: the last known pairing state.
    pub cached_paired: bool,
    /// The account of the last `Paired` event.
    pub account: Option<AccountInfo>,
    /// The keyring's name and persistence, once it answered.
    pub keyring: Option<(String, bool)>,
    /// The configured server ([`configured_server`]).
    pub server: Option<ServerKind>,
    /// `library.cloud_warning_dismissed`.
    pub warning_dismissed: bool,
    /// The engine reported `Offline` and has not been reachable since (`Online` or a finished
    /// poll). Before its first poll an engine is not offline, only not connected yet.
    pub offline: bool,
    /// The last `AuthNeeded` named rmfakecloud's signing-key cause (`after_restart_hint`).
    pub restart_hint: bool,
}

/// The view of the engine's `snapshot` (`None` until the engine answers). While the snapshot's
/// notice is `KeyringUnreadable`, pairing is not known, so the last known pairing stands (B6f): the
/// library stays, with the keyring notice.
pub fn status_view(snapshot: Option<&SyncStatusSnapshot>, inputs: &StatusInputs) -> StatusView {
    let mut view = StatusView {
        paired: inputs.cached_paired,
        ..StatusView::default()
    };
    if let Some(s) = snapshot {
        let keyring_unreadable = s.notice == Some(SyncNotice::KeyringUnreadable);
        view.paired = s.paired || (keyring_unreadable && inputs.cached_paired);
        view.connected = s.connected;
        view.server_label.clone_from(&s.server_label);
        view.last_sync_ms = s.last_sync_ms;
        let (done, total) = s.fetching.unwrap_or((0, 0));
        view.fetch_done = saturating_i32(done);
        view.fetch_total = saturating_i32(total);
        if let Some(SyncNotice::TlsUntrusted { fingerprint_sha256 }) = &s.notice {
            view.tls_fingerprint.clone_from(fingerprint_sha256);
        }
        view.unpair_pending = s.unpair_pending;
        let reachable = s.connected || !inputs.offline;
        view.notice = match notice_id(s.notice.as_ref(), reachable, view.paired) {
            "rePairNeeded" if inputs.restart_hint => "rePairNeededRestart",
            id => id,
        };
    }
    view.server_kind = match &inputs.server {
        Some(ServerKind::RmFakeCloud { .. }) => "rmfakecloud".to_owned(),
        Some(ServerKind::Official { .. }) => "official".to_owned(),
        None => String::new(),
    };
    if let Some(account) = &inputs.account {
        view.account_name.clone_from(&account.account_id);
    }
    match &inputs.keyring {
        Some((name, persistent)) => {
            view.keyring_backend.clone_from(name);
            view.keyring_persistent = *persistent;
        }
        None => view.keyring_persistent = true,
    }
    view.cloud_limit_warning = !inputs.warning_dismissed
        && matches!((&inputs.server, &inputs.account), (Some(server), Some(account)) if cloud_limit_warning(server, account));
    view
}

fn saturating_i32(n: u32) -> i32 {
    i32::try_from(n).unwrap_or(i32::MAX)
}

/// A sync event as `SyncStatus` keeps it (the shell turns each event into this on the sync pump, so
/// a verify report's hash lists never reach the GUI thread).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StatusEvent {
    /// Paired, or the account behind the stored pairing.
    Paired(AccountInfo),
    /// Unpaired.
    Unpaired,
    /// The device token was refused.
    AuthNeeded {
        /// rmfakecloud's signing key changed (`JWT_SECRET_KEY`).
        after_restart_hint: bool,
    },
    /// "Verify library" finished: `verified(docs, missing, corrupt)`; `docs` is -1 when the check
    /// could not run (`VerifyFailed`; E8 says so).
    Verified {
        /// Documents checked, or -1.
        docs: i32,
        /// Required blobs absent.
        missing: i32,
        /// Blobs that no longer match their hash.
        corrupt: i32,
    },
    /// The server became unreachable.
    Offline,
    /// The server was reached (`Online`, or a poll that finished).
    Online,
    /// Nothing the view keeps (the status is read again all the same).
    Other,
}

/// Reduces a sync event to what `SyncStatus` keeps.
pub fn status_event(event: &SyncEvent) -> StatusEvent {
    match event {
        SyncEvent::Paired(info) => StatusEvent::Paired(info.clone()),
        SyncEvent::Unpaired => StatusEvent::Unpaired,
        SyncEvent::AuthNeeded { after_restart_hint } => StatusEvent::AuthNeeded {
            after_restart_hint: *after_restart_hint,
        },
        SyncEvent::Verified(report) => StatusEvent::Verified {
            docs: saturating_i32(report.docs),
            missing: i32::try_from(report.missing.len()).unwrap_or(i32::MAX),
            corrupt: i32::try_from(report.corrupt.len()).unwrap_or(i32::MAX),
        },
        SyncEvent::VerifyFailed => StatusEvent::Verified {
            docs: -1,
            missing: 0,
            corrupt: 0,
        },
        SyncEvent::Offline => StatusEvent::Offline,
        SyncEvent::Online | SyncEvent::MirrorDone(_) => StatusEvent::Online,
        SyncEvent::PairFailed(_)
        | SyncEvent::UnpairFailed
        | SyncEvent::RemoteChanged
        | SyncEvent::Sync10Refused
        | SyncEvent::PayloadReady(_)
        | SyncEvent::PayloadFailed(_)
        | SyncEvent::Progress => StatusEvent::Other,
    }
}

/// Folds `event` into `inputs`; returns the `verified` signal's arguments for a finished verify.
pub fn apply_status_event(
    inputs: &mut StatusInputs,
    event: StatusEvent,
) -> Option<(i32, i32, i32)> {
    match event {
        StatusEvent::Paired(account) => {
            inputs.account = Some(account);
            inputs.restart_hint = false;
        }
        StatusEvent::Unpaired => {
            inputs.account = None;
            inputs.restart_hint = false;
        }
        StatusEvent::AuthNeeded { after_restart_hint } => inputs.restart_hint = after_restart_hint,
        StatusEvent::Verified {
            docs,
            missing,
            corrupt,
        } => return Some((docs, missing, corrupt)),
        StatusEvent::Offline => inputs.offline = true,
        StatusEvent::Online => inputs.offline = false,
        StatusEvent::Other => {}
    }
    None
}

/// Forgets what the previous engine reported (its account, offline state and restart hint) when
/// another engine runs or none does.
pub fn forget_engine(inputs: &mut StatusInputs) {
    inputs.account = None;
    inputs.offline = false;
    inputs.restart_hint = false;
}

/// The `sync.paired` value to store after the engine answered with `snapshot`: its pairing, when it
/// differs from `cached`. Nothing while no engine answered, and nothing while the keyring cannot be
/// read (pairing is then not known; B6f: the shell never writes `false` for it).
pub fn cached_paired_update(snapshot: Option<&SyncStatusSnapshot>, cached: bool) -> Option<bool> {
    let s = snapshot?;
    (s.notice != Some(SyncNotice::KeyringUnreadable) && s.paired != cached).then_some(s.paired)
}

/// Tells an engine's own status from the placeholder it starts with: `SyncEngine::start` creates
/// its status before the engine has read anything (`paired` false), and the engine publishes the
/// account file's pairing, then the keyring's, moments later (B6). Until a new engine publishes,
/// [`EngineGate::observe`] answers `None`, so the view keeps the last known pairing (P1: no flash of
/// first run). Engines are told apart by their event channel.
#[derive(Debug, Default)]
pub struct EngineGate {
    /// The event channel of the engine last observed.
    events: Option<Receiver<SyncEvent>>,
    /// That engine's status when first observed, while it may still be the placeholder
    /// (`first_status`).
    first: Option<Arc<SyncStatusSnapshot>>,
}

impl EngineGate {
    /// A gate that has seen no engine.
    pub fn new() -> EngineGate {
        EngineGate::default()
    }

    /// Observes the running engine (`None`: none runs). Returns the status to show (`None` until
    /// the engine has published its own) and whether the engine differs from the last call's.
    pub fn observe(
        &mut self,
        engine: Option<(&Receiver<SyncEvent>, &Arc<SyncStatusSnapshot>)>,
    ) -> (Option<Arc<SyncStatusSnapshot>>, bool) {
        let Some((events, status)) = engine else {
            self.first = None;
            return (None, self.events.take().is_some());
        };
        let new = !self
            .events
            .as_ref()
            .is_some_and(|known| known.same_channel(events));
        if new {
            self.events = Some(events.clone());
            // A status that is not the placeholder's shape was published already.
            self.first = placeholder(status).then(|| Arc::clone(status));
        }
        if let Some(first) = &self.first {
            if Arc::ptr_eq(first, status) {
                return (None, new);
            }
            self.first = None;
        }
        (Some(Arc::clone(status)), new)
    }
}

/// Whether `status` has the shape of the status `SyncEngine::start` creates (everything default but
/// the server label).
fn placeholder(status: &SyncStatusSnapshot) -> bool {
    *status
        == SyncStatusSnapshot {
            server_label: status.server_label.clone(),
            ..SyncStatusSnapshot::default()
        }
}

/// Applies the test seam's override (`Seams.syncStatus(json)`): every field is optional, unknown
/// fields are ignored. `notice` goes through the id table (an unknown id clears the notice); an
/// override that names `paired` or `connected` but no notice recomputes a derived one ("" or
/// "offline") from them.
pub fn apply_override(view: &mut StatusView, json: &serde_json::Value) {
    use serde_json::Value;
    let Some(fields) = json.as_object() else {
        return;
    };
    let flag = |name: &str| fields.get(name).and_then(Value::as_bool);
    let text = |name: &str| fields.get(name).and_then(Value::as_str);
    let int = |name: &str| {
        fields.get(name).and_then(Value::as_i64).map(|n| {
            i32::try_from(n.clamp(i64::from(i32::MIN), i64::from(i32::MAX))).unwrap_or_default()
        })
    };
    if let Some(v) = flag("paired") {
        view.paired = v;
    }
    if let Some(v) = flag("connected") {
        view.connected = v;
    }
    for (name, slot) in [
        ("serverLabel", &mut view.server_label),
        ("serverKind", &mut view.server_kind),
        ("tlsFingerprint", &mut view.tls_fingerprint),
        ("accountName", &mut view.account_name),
        ("keyringBackend", &mut view.keyring_backend),
    ] {
        if let Some(v) = text(name) {
            v.clone_into(slot);
        }
    }
    match fields.get("lastSyncMs") {
        Some(Value::Null) => view.last_sync_ms = None,
        Some(v) => {
            if let Some(ms) = v.as_i64() {
                view.last_sync_ms = Some(ms);
            }
        }
        None => {}
    }
    if let Some(v) = int("fetchDone") {
        view.fetch_done = v;
    }
    if let Some(v) = int("fetchTotal") {
        view.fetch_total = v;
    }
    if let Some(v) = flag("keyringPersistent") {
        view.keyring_persistent = v;
    }
    if let Some(v) = flag("cloudLimitWarning") {
        view.cloud_limit_warning = v;
    }
    if let Some(v) = flag("unpairPending") {
        view.unpair_pending = v;
    }
    match text("notice") {
        Some(id) => view.notice = message_id(id).unwrap_or(""),
        None if (fields.contains_key("paired") || fields.contains_key("connected"))
            && matches!(view.notice, "" | "offline") =>
        {
            view.notice = notice_id(None, view.connected, view.paired);
        }
        None => {}
    }
}

/// Why a CA file could not be read.
enum ReadError {
    /// Larger than the bound.
    TooLarge,
    /// Missing, not a regular file, or unreadable.
    Unreadable,
}

/// The bytes of the regular file at `path`, at most `max`. Anything but a regular file (a FIFO
/// would block the reader forever, a device never ends) is refused before it is opened.
fn read_bounded(path: &Path, max: u64) -> Result<Vec<u8>, ReadError> {
    let is_file = std::fs::metadata(path)
        .map(|m| m.is_file())
        .unwrap_or(false);
    if !is_file {
        return Err(ReadError::Unreadable);
    }
    let file = File::open(path).map_err(|_| ReadError::Unreadable)?;
    if !file.metadata().is_ok_and(|m| m.is_file()) {
        return Err(ReadError::Unreadable);
    }
    let mut bytes = Vec::new();
    file.take(max.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|_| ReadError::Unreadable)?;
    if bytes.len() as u64 > max {
        return Err(ReadError::TooLarge);
    }
    Ok(bytes)
}

/// The configured CA file's bytes (at most `MAX_CA_FILE_BYTES`) for a probe; `None` when it cannot
/// be read, as the engine then trusts the system roots only.
pub fn ca_bytes(path: &Path) -> Option<Vec<u8>> {
    read_bounded(path, MAX_CA_FILE_BYTES).ok()
}

/// The SHA-256 fingerprint of the configured CA file's first certificate (spec §4.7 "custom CA
/// certificate (with fingerprint)"); an error kind (`caUnreadable`, `caTooLarge`, `caInvalid`) for
/// the log otherwise.
pub fn ca_fingerprint(path: &Path) -> Result<String, &'static str> {
    let pem = read_bounded(path, MAX_CA_FILE_BYTES).map_err(read_error_kind)?;
    validate_ca_pem(&pem).map_err(|_| "caInvalid")
}

fn read_error_kind(error: ReadError) -> &'static str {
    match error {
        ReadError::TooLarge => "caTooLarge",
        ReadError::Unreadable => "caUnreadable",
    }
}

/// Trusts the CA file at `source`: reads it (at most `MAX_TRUSTED_CA_BYTES`, `caTooLarge`
/// otherwise), checks it as the HTTP client will (`validate_ca_pem`, `caInvalid`) and keeps a copy
/// as `<ca_dir>/<fingerprint>.pem` (directory 0700, file 0600; `caNotStored` when that fails).
/// Returns the fingerprint and the copy's path. A copy with that name and the same bytes is kept as
/// it is; one with other bytes (another bundle that starts with the same certificate) is replaced
/// atomically. Errors are kinds for the log, never a path.
pub fn trust_ca_file(source: &Path, ca_dir: &Path) -> Result<(String, PathBuf), &'static str> {
    let pem = read_bounded(source, MAX_TRUSTED_CA_BYTES).map_err(read_error_kind)?;
    let fingerprint = validate_ca_pem(&pem).map_err(|_| "caInvalid")?;
    let stored = store_ca(ca_dir, &fingerprint, &pem).map_err(|_| "caNotStored")?;
    Ok((fingerprint, stored))
}

/// Writes `pem` as `<dir>/<fingerprint>.pem` (see [`trust_ca_file`]).
fn store_ca(dir: &Path, fingerprint: &str, pem: &[u8]) -> std::io::Result<PathBuf> {
    use std::io::{Error, ErrorKind};
    let hex = fingerprint.len() == 64
        && fingerprint
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    if !hex {
        return Err(Error::from(ErrorKind::InvalidInput));
    }
    DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    // The directory itself, never a symbolic link to one elsewhere.
    if !std::fs::symlink_metadata(dir)?.is_dir() {
        return Err(Error::from(ErrorKind::InvalidInput));
    }
    std::fs::set_permissions(dir, Permissions::from_mode(0o700))?;
    let target = dir.join(format!("{fingerprint}.pem"));
    match std::fs::symlink_metadata(&target) {
        Ok(meta) if meta.is_file() => {
            if read_bounded(&target, MAX_TRUSTED_CA_BYTES).is_ok_and(|kept| kept == pem) {
                return Ok(target);
            }
        }
        // A link or a directory where the copy goes is not ours to replace.
        Ok(_) => return Err(Error::from(ErrorKind::InvalidInput)),
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let temporary = dir.join(format!(".{fingerprint}.pem.tmp"));
    // A leftover of an interrupted copy (the directory is this app's own).
    let _ = std::fs::remove_file(&temporary);
    let written = write_then_rename(dir, &temporary, &target, pem);
    if written.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    written.map(|()| target)
}

/// Writes `bytes` to the new file `temporary` (0600), syncs it, renames it to `target` and syncs
/// `dir`, so a crash leaves either the old copy or the new one.
fn write_then_rename(
    dir: &Path,
    temporary: &Path,
    target: &Path,
    bytes: &[u8],
) -> std::io::Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(temporary)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    std::fs::rename(temporary, target)?;
    File::open(dir)?.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;
    use pl_sync::engine::{PairError, SyncNotice, SyncStatusSnapshot};
    use pl_sync::error::SyncError;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn codes_are_lowercased_filtered_and_capped() {
        assert_eq!(normalize_code(" AbCd-EfGh9 "), "abcdefgh");
        assert_eq!(normalize_code("ab cd"), "abcd");
        assert!(code_complete("abcdefgh"));
        assert!(!code_complete("abcdefg"));
        assert!(!code_complete("ABCDEFGH"), "complete means normalised");
    }

    #[test]
    fn server_choice_flags_plain_http_and_refuses_bad_urls() {
        let c = choose_server("rmfakecloud", "http://sync.example.test:3000").unwrap();
        assert!(c.plain_http);
        assert_eq!(c.kind, "rmfakecloud");
        assert!(
            !choose_server("rmfakecloud", "https://sync.example.test")
                .unwrap()
                .plain_http
        );
        assert_eq!(
            choose_server("rmfakecloud", "").unwrap_err(),
            ServerChoiceError::Empty
        );
        assert_eq!(
            choose_server("rmfakecloud", "https://user:pw@sync.example.test").unwrap_err(),
            ServerChoiceError::Rejected,
            "no credentials in URLs (CR-B6)"
        );
        assert!(choose_server("official", "").is_ok());
        assert_eq!(
            choose_server("gopher", "x").unwrap_err(),
            ServerChoiceError::Rejected
        );
    }

    #[test]
    fn probe_results_map_to_states_and_messages() {
        assert_eq!(
            probe_view(&Ok(ProbeResult {
                is_rmfakecloud: true
            }))
            .0,
            "ok"
        );
        assert_eq!(
            probe_view(&Ok(ProbeResult {
                is_rmfakecloud: false
            })),
            ("notRmfakecloud", "probeNotRmfakecloud", String::new())
        );
        assert_eq!(
            probe_view(&Err(SyncError::Network)),
            ("unreachable", "probeUnreachable", String::new())
        );
        let tls = probe_view(&Err(SyncError::Tls {
            fingerprint_sha256: "ab12".into(),
        }));
        assert_eq!(tls, ("tls", "probeTls", "ab12".to_owned()));
        assert_eq!(probe_view(&Err(SyncError::Status(404))).0, "notRmfakecloud");
    }

    #[test]
    fn pair_errors_map_to_states() {
        assert_eq!(
            pair_view(&PairError::CodeRejected),
            ("codeRejected", "codeRejected")
        );
        assert_eq!(pair_view(&PairError::Sync10), ("sync10", "sync10"));
        assert_eq!(
            pair_view(&PairError::Unreachable),
            ("error", "probeUnreachable")
        );
        assert_eq!(
            pair_view(&PairError::TlsUntrusted {
                fingerprint_sha256: "x".into()
            }),
            ("error", "probeTls")
        );
        assert_eq!(
            pair_view(&PairError::NotRmFakeCloud),
            ("error", "probeNotRmfakecloud")
        );
        assert_eq!(pair_view(&PairError::Other(500)), ("error", "pairError"));
    }

    #[test]
    fn notices_follow_their_priority() {
        assert_eq!(
            notice_id(Some(&SyncNotice::EmptyAccount), true, true),
            "emptyAccount"
        );
        assert_eq!(
            notice_id(
                Some(&SyncNotice::LocalDataNewer {
                    found: 3,
                    supported: 2
                }),
                false,
                true
            ),
            "localDataNewer"
        );
        assert_eq!(notice_id(None, false, true), "offline");
        assert_eq!(
            notice_id(None, false, false),
            "",
            "an unpaired app is not offline"
        );
        assert_eq!(
            notice_id(Some(&SyncNotice::ServerBusy), false, true),
            "serverBusy"
        );
        assert_eq!(
            notice_id(Some(&SyncNotice::KeyringUnreadable), false, true),
            "keyringLocked"
        );
        assert_eq!(
            notice_id(Some(&SyncNotice::CacheNotDeleted), true, false),
            "cacheNotDeleted"
        );
        assert_eq!(
            notice_id(Some(&SyncNotice::UnpairFailed), true, true),
            "unpairFailed"
        );
        assert_eq!(
            notice_id(Some(&SyncNotice::UnpairRecordStuck), true, false),
            "unpairRecordStuck"
        );
        assert_eq!(
            notice_id(Some(&SyncNotice::LocalDataUnavailable), false, true),
            "localDataUnavailable"
        );
        assert!(
            message_text("localDataUnavailable").contains("(NFS)"),
            "CA17"
        );
        for id in [
            "probeOk",
            "codeRejected",
            "emptyAccount",
            "noKeyring",
            "rePairNeededRestart",
            "cacheNotDeleted",
            "unpairFailed",
            "unpairRecordStuck",
            "keyringLocked",
        ] {
            assert!(!message_text(id).is_empty(), "{id}");
        }
        assert_eq!(
            message_text("codeRejected"),
            "Code not accepted. Codes expire after 5 minutes and work once"
        );
    }

    #[test]
    fn the_view_uses_the_cached_pairing_until_the_engine_answers() {
        let inputs = StatusInputs {
            cached_paired: true,
            ..StatusInputs::default()
        };
        assert!(
            status_view(None, &inputs).paired,
            "first frame: the library, not first run (P1)"
        );
        let snap = SyncStatusSnapshot {
            paired: false,
            ..SyncStatusSnapshot::default()
        };
        assert!(
            !status_view(Some(&snap), &inputs).paired,
            "the engine's answer wins"
        );
    }

    #[test]
    fn a_keyring_read_error_keeps_the_library_and_says_so() {
        let inputs = StatusInputs {
            cached_paired: true,
            ..StatusInputs::default()
        };
        let snap = SyncStatusSnapshot {
            paired: false,
            notice: Some(SyncNotice::KeyringUnreadable),
            unpair_pending: true,
            ..SyncStatusSnapshot::default()
        };
        let v = status_view(Some(&snap), &inputs);
        assert!(v.paired, "a keyring read error is not 'not paired' (B6f)");
        assert_eq!(v.notice, "keyringLocked");
        assert!(v.unpair_pending, "B6's flag reaches the view");
    }

    #[test]
    fn the_view_carries_progress_account_and_keyring() {
        let snap = SyncStatusSnapshot {
            paired: true,
            connected: true,
            server_label: "sync.example.test:3000".into(),
            last_sync_ms: Some(1_700_000_000_000),
            fetching: Some((3, 10)),
            ..SyncStatusSnapshot::default()
        };
        let account = AccountInfo {
            account_id: "reader".into(),
            scopes: vec![],
            sync15: true,
            level: None,
            expires_ms: 0,
        };
        let inputs = StatusInputs {
            account: Some(account),
            keyring: Some(("KWallet".into(), true)),
            ..StatusInputs::default()
        };
        let v = status_view(Some(&snap), &inputs);
        assert_eq!((v.fetch_done, v.fetch_total), (3, 10));
        assert_eq!(v.account_name, "reader");
        assert_eq!(v.keyring_backend, "KWallet");
        assert_eq!(v.server_label, "sync.example.test:3000");
        assert_eq!(v.notice, "");
    }

    #[test]
    fn an_override_replaces_only_the_fields_it_names() {
        let mut v = StatusView {
            connected: true,
            server_label: "a".into(),
            ..StatusView::default()
        };
        apply_override(
            &mut v,
            &serde_json::json!({ "paired": true, "notice": "emptyAccount", "fetchTotal": 9 }),
        );
        assert!(v.paired && v.connected);
        assert_eq!(
            (v.notice, v.fetch_total, v.server_label.as_str()),
            ("emptyAccount", 9, "a")
        );
        apply_override(&mut v, &serde_json::json!({ "notice": "not-an-id" }));
        assert_eq!(v.notice, "", "unknown notice ids clear the notice");
    }

    // --- Beyond the brief's mapping tests: the decisions the two bridge objects delegate here. ---

    /// A synthetic CA certificate (CN "Paperline test CA", generated for these tests; its private
    /// key was discarded), so the CA tests need neither the system's roots nor openssl.
    const TEST_CA_PEM: &str = "-----BEGIN CERTIFICATE-----
MIIBfjCCASSgAwIBAgIUbCnjVLHNUut6AVCVjExNT70O3B0wCgYIKoZIzj0EAwIw
HDEaMBgGA1UEAwwRUGFwZXJsaW5lIHRlc3QgQ0EwIBcNMjYxMjExMTMxNDU2WhgP
MjEyNjExMTcxMzE0NTZaMBwxGjAYBgNVBAMMEVBhcGVybGluZSB0ZXN0IENBMFkw
EwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEWkrr1PspBrtQ+b8lvw2Gjc/ZNFMER9SZ
hbI6tSyglOlaYjmmxsamGsoJt9IdoTXy8xF1VBHSE1be/9Z3CaCqY6NCMEAwHQYD
VR0OBBYEFDUCCzAUNiAo4s/o1Q6UiwmXGGLqMA8GA1UdEwEB/wQFMAMBAf8wDgYD
VR0PAQH/BAQDAgEGMAoGCCqGSM49BAMCA0gAMEUCICwNrj6AXFkD2/uu1f4MEIls
WE3KpX+Q3UWh+3lUpm4JAiEA59FkSeNgOe9VQuqGKbxqE5CbZx14IhkrmAje+GgD
bjQ=
-----END CERTIFICATE-----
";
    /// Its SHA-256 (`openssl x509 -fingerprint -sha256`, lower-cased, without colons).
    const TEST_CA_FINGERPRINT: &str =
        "19bced8d4f80202e9b0a5462958251272f06733bc76e89aef0789e2ad8f6e80e";

    fn account(level: Option<&str>) -> AccountInfo {
        AccountInfo {
            account_id: "reader".into(),
            scopes: vec![],
            sync15: true,
            level: level.map(str::to_owned),
            expires_ms: 0,
        }
    }

    fn mode(path: &Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn a_pasted_code_keeps_only_ascii_letters_and_digits() {
        assert_eq!(
            normalize_code("é1ａb2-C3\u{200b}d4e5f6"),
            "1b2c3d4e",
            "no fold of other scripts"
        );
        assert_eq!(normalize_code(""), "");
        assert!(!code_complete("abcdefg!"));
        assert!(!code_complete("abcdefghi"));
        assert!(code_complete("0a1b2c3d"));
    }

    #[test]
    fn a_choice_keeps_the_trimmed_address_and_reads_the_scheme_case_blind() {
        let c = choose_server("rmfakecloud", "  HTTP://192.0.2.10:3000/base ").unwrap();
        assert_eq!(c.url, "HTTP://192.0.2.10:3000/base");
        assert!(c.plain_http, "the parsed scheme, not the text's case");
        assert_eq!(
            choose_server("official", "https://ignored.example.test").unwrap(),
            ServerChoice {
                kind: "official",
                url: String::new(),
                plain_http: false
            }
        );
        assert_eq!(
            choose_server("rmfakecloud", "   ").unwrap_err(),
            ServerChoiceError::Empty
        );
        assert_eq!(
            choose_server("rmfakecloud", "ftp://192.0.2.10").unwrap_err(),
            ServerChoiceError::Rejected
        );
        assert_eq!(
            choose_server("Official", "").unwrap_err(),
            ServerChoiceError::Rejected,
            "kinds are exact"
        );
        let long = format!("https://example.test/{}", "a".repeat(MAX_SETTING_BYTES));
        assert_eq!(
            choose_server("rmfakecloud", &long).unwrap_err(),
            ServerChoiceError::Rejected,
            "an address the settings could not hold"
        );
    }

    #[test]
    fn the_stored_server_is_shown_as_stored() {
        assert_eq!(stored_server(None, None).kind, "rmfakecloud", "first run");
        assert_eq!(
            stored_server(Some("official"), Some("http://x.test")),
            official()
        );
        let c = stored_server(Some("rmfakecloud"), Some("http://192.0.2.10:3000"));
        assert_eq!(
            (c.url.as_str(), c.plain_http),
            ("http://192.0.2.10:3000", true)
        );
        let refused = stored_server(Some("rmfakecloud"), Some("https://user:pw@example.test"));
        assert_eq!(
            refused.url, "https://user:pw@example.test",
            "shown so the user can correct it"
        );
        assert!(!refused.plain_http);
        let long = "h".repeat(MAX_SETTING_BYTES + 1);
        assert_eq!(stored_server(None, Some(&long)).url, "");
    }

    #[test]
    fn a_server_choice_is_one_write_that_keeps_the_official_overrides() {
        let mut s = Settings::default();
        let rm = choose_server("rmfakecloud", "https://192.0.2.10/").unwrap();
        assert!(!server_unchanged(&s, &rm));
        apply_server(&mut s, &rm);
        assert!(server_unchanged(&s, &rm));
        assert_eq!(s.get_str(URL_KEY).as_deref(), Some("https://192.0.2.10/"));
        s.set_str(AUTH_URL_KEY, "http://127.0.0.1:9");
        let official = choose_server("official", "").unwrap();
        assert!(!server_unchanged(&s, &official));
        apply_server(&mut s, &official);
        assert!(server_unchanged(&s, &official));
        assert_eq!(s.get_str(KIND_KEY).as_deref(), Some("official"));
        assert_eq!(
            s.get_str(URL_KEY).as_deref(),
            Some("https://192.0.2.10/"),
            "untouched"
        );
        assert_eq!(
            s.get_str(AUTH_URL_KEY).as_deref(),
            Some("http://127.0.0.1:9")
        );
        let other = choose_server("rmfakecloud", "https://198.51.100.7/").unwrap();
        assert!(!server_unchanged(&s, &other));
    }

    #[test]
    fn the_configured_server_is_read_as_the_hub_reads_it() {
        let mut s = Settings::default();
        assert!(configured_server(&s).is_none());
        s.set_str(KIND_KEY, "rmfakecloud");
        assert!(configured_server(&s).is_none(), "no address");
        s.set_str(URL_KEY, "https://192.0.2.10:3000");
        assert!(matches!(
            configured_server(&s),
            Some(ServerKind::RmFakeCloud { .. })
        ));
        s.set_str(URL_KEY, "https://user:pw@192.0.2.10");
        assert!(configured_server(&s).is_none(), "refused address");
        s.set_str(KIND_KEY, "official");
        assert!(matches!(
            configured_server(&s),
            Some(ServerKind::Official { .. })
        ));
        s.set_str(KIND_KEY, "carrier-pigeon");
        assert!(
            configured_server(&s).is_none(),
            "unknown kind reads as unset"
        );
    }

    #[test]
    fn a_busy_or_failing_server_reads_as_unreachable() {
        for error in [
            SyncError::Status(502),
            SyncError::Status(503),
            SyncError::TooManyRequests {
                retry_after_s: Some(30),
            },
        ] {
            assert_eq!(
                probe_view(&Err(error)),
                ("unreachable", "probeUnreachable", String::new())
            );
        }
        assert_eq!(probe_view(&Err(SyncError::TooLarge)).0, "notRmfakecloud");
        assert_eq!(probe_view(&Err(SyncError::Status(401))).0, "notRmfakecloud");
    }

    #[test]
    fn only_pairing_events_reach_the_pairing_controller() {
        assert_eq!(
            pair_event(&SyncEvent::Paired(account(None))),
            Some(("paired", ""))
        );
        assert_eq!(
            pair_event(&SyncEvent::PairFailed(PairError::CodeRejected)),
            Some(("codeRejected", "codeRejected"))
        );
        assert_eq!(
            pair_event(&SyncEvent::Sync10Refused),
            Some(("sync10", "sync10"))
        );
        for other in [
            SyncEvent::Unpaired,
            SyncEvent::Offline,
            SyncEvent::Progress,
            SyncEvent::VerifyFailed,
        ] {
            assert_eq!(pair_event(&other), None);
        }
    }

    #[test]
    fn every_id_this_module_hands_out_has_a_text() {
        let notices = [
            SyncNotice::ServerBusy,
            SyncNotice::RePairNeeded,
            SyncNotice::Sync10,
            SyncNotice::EmptyAccount,
            SyncNotice::TlsUntrusted {
                fingerprint_sha256: String::new(),
            },
            SyncNotice::CacheNotDeleted,
            SyncNotice::UnpairFailed,
            SyncNotice::UnpairRecordStuck,
            SyncNotice::LocalDataUnavailable,
            SyncNotice::LocalDataNewer {
                found: 9,
                supported: 3,
            },
            SyncNotice::KeyringUnreadable,
        ];
        let mut ids: Vec<&str> = notices
            .iter()
            .map(|n| notice_id(Some(n), true, true))
            .collect();
        ids.extend([
            "offline",
            "rePairNeededRestart",
            "noServer",
            "codeIncomplete",
            "plainHttp",
        ]);
        for e in [
            PairError::CodeRejected,
            PairError::Unreachable,
            PairError::TlsUntrusted {
                fingerprint_sha256: String::new(),
            },
            PairError::NotRmFakeCloud,
            PairError::Sync10,
            PairError::Other(0),
        ] {
            ids.push(pair_view(&e).1);
        }
        for r in [
            Ok(ProbeResult {
                is_rmfakecloud: true,
            }),
            Ok(ProbeResult {
                is_rmfakecloud: false,
            }),
            Err(SyncError::Network),
            Err(SyncError::Tls {
                fingerprint_sha256: String::new(),
            }),
        ] {
            ids.push(probe_view(&r).1);
        }
        for id in ids {
            assert!(!message_text(id).is_empty(), "{id}");
        }
        assert_eq!(message_text(""), "");
        assert_eq!(message_text("nope"), "");
        assert_eq!(
            message_text("keyringLocked"),
            "Paperline can't read the system keyring (it is locked or not available), so sync is paused. Your library stays available. Unlock the keyring and choose Sync now.",
            "CA57: E2's Gates text"
        );
        assert_eq!(
            message_text("emptyAccount"),
            "No documents yet: has your tablet synced to this server?"
        );
    }

    #[test]
    fn offline_shows_once_the_engine_said_so_not_before_its_first_poll() {
        let snap = SyncStatusSnapshot {
            paired: true,
            ..SyncStatusSnapshot::default()
        };
        let mut inputs = StatusInputs::default();
        assert_eq!(
            status_view(Some(&snap), &inputs).notice,
            "",
            "not connected yet is not offline (manual sync, or the first poll still running)"
        );
        assert_eq!(apply_status_event(&mut inputs, StatusEvent::Offline), None);
        assert_eq!(status_view(Some(&snap), &inputs).notice, "offline");
        let connected = SyncStatusSnapshot {
            connected: true,
            ..snap.clone()
        };
        assert_eq!(status_view(Some(&connected), &inputs).notice, "");
        apply_status_event(&mut inputs, StatusEvent::Online);
        assert_eq!(status_view(Some(&snap), &inputs).notice, "");
        assert_eq!(
            status_view(None, &inputs).notice,
            "",
            "no notice before the engine answers"
        );
    }

    #[test]
    fn a_restart_hint_names_the_signing_key() {
        let snap = SyncStatusSnapshot {
            paired: true,
            notice: Some(SyncNotice::RePairNeeded),
            ..SyncStatusSnapshot::default()
        };
        let mut inputs = StatusInputs::default();
        assert_eq!(status_view(Some(&snap), &inputs).notice, "rePairNeeded");
        apply_status_event(
            &mut inputs,
            StatusEvent::AuthNeeded {
                after_restart_hint: true,
            },
        );
        assert_eq!(
            status_view(Some(&snap), &inputs).notice,
            "rePairNeededRestart"
        );
        apply_status_event(&mut inputs, StatusEvent::Paired(account(None)));
        assert_eq!(
            status_view(Some(&snap), &inputs).notice,
            "rePairNeeded",
            "a new pairing clears the hint"
        );
    }

    #[test]
    fn sync_events_fold_into_the_inputs() {
        let mut inputs = StatusInputs::default();
        let report = pl_sync::mirror::VerifyReport {
            docs: 12,
            blobs_checked: 40,
            missing: vec![pl_format::ids::Hash::of(b"a")],
            corrupt: vec![],
        };
        let verified = status_event(&SyncEvent::Verified(report));
        assert_eq!(apply_status_event(&mut inputs, verified), Some((12, 1, 0)));
        assert_eq!(
            apply_status_event(&mut inputs, status_event(&SyncEvent::VerifyFailed)),
            Some((-1, 0, 0)),
            "E8 says the check could not run"
        );
        apply_status_event(&mut inputs, status_event(&SyncEvent::Paired(account(None))));
        assert_eq!(
            inputs.account.as_ref().map(|a| a.account_id.as_str()),
            Some("reader")
        );
        apply_status_event(&mut inputs, status_event(&SyncEvent::Offline));
        assert!(inputs.offline);
        apply_status_event(
            &mut inputs,
            status_event(&SyncEvent::MirrorDone(
                pl_sync::mirror::MirrorOutcome::Unchanged,
            )),
        );
        assert!(!inputs.offline, "a finished poll reached the server");
        apply_status_event(&mut inputs, status_event(&SyncEvent::Unpaired));
        assert!(inputs.account.is_none());
        for other in [
            SyncEvent::Progress,
            SyncEvent::RemoteChanged,
            SyncEvent::UnpairFailed,
            SyncEvent::PairFailed(PairError::Other(0)),
        ] {
            assert_eq!(status_event(&other), StatusEvent::Other);
        }
        inputs.account = Some(account(None));
        inputs.offline = true;
        inputs.restart_hint = true;
        inputs.cached_paired = true;
        forget_engine(&mut inputs);
        assert!(inputs.account.is_none() && !inputs.offline && !inputs.restart_hint);
        assert!(
            inputs.cached_paired,
            "the last known pairing is the settings'"
        );
    }

    #[test]
    fn the_cached_pairing_follows_the_engine_but_never_a_keyring_error() {
        let paired = SyncStatusSnapshot {
            paired: true,
            ..SyncStatusSnapshot::default()
        };
        let unpaired = SyncStatusSnapshot::default();
        let unreadable = SyncStatusSnapshot {
            notice: Some(SyncNotice::KeyringUnreadable),
            ..SyncStatusSnapshot::default()
        };
        assert_eq!(cached_paired_update(None, true), None, "no answer yet");
        assert_eq!(cached_paired_update(Some(&paired), false), Some(true));
        assert_eq!(cached_paired_update(Some(&paired), true), None, "unchanged");
        assert_eq!(cached_paired_update(Some(&unpaired), true), Some(false));
        assert_eq!(
            cached_paired_update(Some(&unreadable), true),
            None,
            "B6f: never false for it"
        );
    }

    #[test]
    fn a_new_engine_is_held_back_until_it_publishes() {
        let (_tx, events) = crossbeam_channel::bounded::<SyncEvent>(1);
        let mut gate = EngineGate::new();
        assert_eq!(gate.observe(None), (None, false));
        let placeholder = Arc::new(SyncStatusSnapshot {
            server_label: "192.0.2.10:3000".into(),
            ..SyncStatusSnapshot::default()
        });
        assert_eq!(gate.observe(Some((&events, &placeholder))), (None, true));
        assert_eq!(gate.observe(Some((&events, &placeholder))), (None, false));
        let published = Arc::new(SyncStatusSnapshot {
            server_label: "192.0.2.10:3000".into(),
            ..SyncStatusSnapshot::default()
        });
        let (shown, new) = gate.observe(Some((&events, &published)));
        assert!(!new);
        assert!(
            shown.is_some_and(|s| Arc::ptr_eq(&s, &published)),
            "a publish, even with the placeholder's values"
        );
        let (shown, _) = gate.observe(Some((&events, &placeholder)));
        assert!(shown.is_some(), "answered once: every later status shows");
        // Another engine whose first status seen was published already (it says paired).
        let (_tx2, other) = crossbeam_channel::bounded::<SyncEvent>(1);
        let answered = Arc::new(SyncStatusSnapshot {
            paired: true,
            ..SyncStatusSnapshot::default()
        });
        let (shown, new) = gate.observe(Some((&other, &answered)));
        assert!(new && shown.is_some());
        assert_eq!(gate.observe(None), (None, true), "the engine went away");
    }

    #[test]
    fn the_cloud_limit_warning_needs_the_official_cloud_a_level_and_no_dismissal() {
        let snap = SyncStatusSnapshot {
            paired: true,
            connected: true,
            ..SyncStatusSnapshot::default()
        };
        let mut inputs = StatusInputs {
            account: Some(account(Some("free"))),
            server: ServerKind::official_with_overrides(None, None).ok(),
            ..StatusInputs::default()
        };
        let v = status_view(Some(&snap), &inputs);
        assert!(v.cloud_limit_warning);
        assert_eq!(v.server_kind, "official");
        inputs.warning_dismissed = true;
        assert!(!status_view(Some(&snap), &inputs).cloud_limit_warning);
        inputs.warning_dismissed = false;
        inputs.account = Some(account(Some("connect")));
        assert!(
            !status_view(Some(&snap), &inputs).cloud_limit_warning,
            "Connect"
        );
        inputs.server = ServerKind::rmfakecloud("https://192.0.2.10").ok();
        inputs.account = Some(account(Some("free")));
        let v = status_view(Some(&snap), &inputs);
        assert!(!v.cloud_limit_warning, "rmfakecloud has no cloud limit");
        assert_eq!(v.server_kind, "rmfakecloud");
    }

    #[test]
    fn the_view_shows_the_keyring_and_a_rejected_certificate() {
        let snap = SyncStatusSnapshot {
            paired: true,
            fetching: Some((u32::MAX, u32::MAX)),
            notice: Some(SyncNotice::TlsUntrusted {
                fingerprint_sha256: "ab".repeat(32),
            }),
            ..SyncStatusSnapshot::default()
        };
        let v = status_view(Some(&snap), &StatusInputs::default());
        assert_eq!(v.notice, "tlsUntrusted");
        assert_eq!(v.tls_fingerprint, "ab".repeat(32));
        assert_eq!(
            (v.fetch_done, v.fetch_total),
            (i32::MAX, i32::MAX),
            "saturated"
        );
        assert!(
            v.keyring_persistent && v.keyring_backend.is_empty(),
            "until the keyring answers"
        );
        let inputs = StatusInputs {
            keyring: Some(("memory (not saved)".into(), false)),
            ..StatusInputs::default()
        };
        assert!(!status_view(None, &inputs).keyring_persistent);
        let shown = format!("{v:?}");
        assert!(
            !shown.contains("abab"),
            "Debug leaves out the fingerprint: {shown}"
        );
    }

    #[test]
    fn an_override_of_the_pairing_recomputes_a_derived_notice() {
        let mut v = StatusView::default();
        apply_override(
            &mut v,
            &serde_json::json!({ "paired": true, "connected": false }),
        );
        assert_eq!(v.notice, "offline");
        apply_override(&mut v, &serde_json::json!({ "paired": false }));
        assert_eq!(v.notice, "");
        apply_override(&mut v, &serde_json::json!({ "notice": "keyringLocked" }));
        apply_override(&mut v, &serde_json::json!({ "paired": true }));
        assert_eq!(v.notice, "keyringLocked", "a named notice is kept");
        apply_override(
            &mut v,
            &serde_json::json!({
                "serverLabel": "192.0.2.10:3000", "serverKind": "rmfakecloud", "tlsFingerprint": "cd",
                "accountName": "reader", "keyringBackend": "KWallet", "lastSyncMs": 1_700_000_000_000_i64,
                "fetchDone": 3, "fetchTotal": 99_999_999_999_i64, "keyringPersistent": false,
                "cloudLimitWarning": true, "unpairPending": true, "unknown": 1
            }),
        );
        assert_eq!(
            (
                v.server_label.as_str(),
                v.server_kind.as_str(),
                v.tls_fingerprint.as_str()
            ),
            ("192.0.2.10:3000", "rmfakecloud", "cd")
        );
        assert_eq!(
            (v.account_name.as_str(), v.keyring_backend.as_str()),
            ("reader", "KWallet")
        );
        assert_eq!(v.last_sync_ms, Some(1_700_000_000_000));
        assert_eq!((v.fetch_done, v.fetch_total), (3, i32::MAX));
        assert!(!v.keyring_persistent && v.cloud_limit_warning && v.unpair_pending);
        apply_override(&mut v, &serde_json::json!({ "lastSyncMs": null }));
        assert_eq!(v.last_sync_ms, None);
        let before = v.clone();
        apply_override(&mut v, &serde_json::json!([1, 2]));
        assert_eq!(v, before, "not an object: nothing");
    }

    #[test]
    fn a_trusted_ca_is_kept_private_under_its_fingerprint() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("picked.crt");
        std::fs::write(&source, TEST_CA_PEM).unwrap();
        let ca_dir = dir.path().join("config").join("ca");
        let (fingerprint, stored) = trust_ca_file(&source, &ca_dir).unwrap();
        assert_eq!(fingerprint, TEST_CA_FINGERPRINT);
        assert_eq!(stored, ca_dir.join(format!("{TEST_CA_FINGERPRINT}.pem")));
        assert_eq!(std::fs::read(&stored).unwrap(), TEST_CA_PEM.as_bytes());
        assert_eq!(mode(&ca_dir), 0o700);
        assert_eq!(mode(&stored), 0o600);
        assert_eq!(
            trust_ca_file(&source, &ca_dir).unwrap(),
            (fingerprint.clone(), stored.clone()),
            "the same certificate again"
        );
        // A bundle that starts with the same certificate replaces the copy.
        let bundle = format!("{TEST_CA_PEM}{TEST_CA_PEM}");
        std::fs::write(&source, &bundle).unwrap();
        assert_eq!(trust_ca_file(&source, &ca_dir).unwrap().1, stored);
        assert_eq!(std::fs::read(&stored).unwrap(), bundle.as_bytes());
        let names: Vec<_> = std::fs::read_dir(&ca_dir)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names.len(), 1, "no temporary file left: {names:?}");
        assert_eq!(ca_fingerprint(&stored).as_deref(), Ok(TEST_CA_FINGERPRINT));
        assert_eq!(ca_bytes(&stored).as_deref(), Some(bundle.as_bytes()));
    }

    #[test]
    fn a_ca_that_cannot_be_trusted_says_why_without_a_path() {
        let dir = tempfile::tempdir().unwrap();
        let ca_dir = dir.path().join("ca");
        let missing = dir.path().join("missing.pem");
        assert_eq!(trust_ca_file(&missing, &ca_dir), Err("caUnreadable"));
        assert_eq!(
            trust_ca_file(dir.path(), &ca_dir),
            Err("caUnreadable"),
            "a directory"
        );
        let large = dir.path().join("large.pem");
        std::fs::write(&large, vec![b'A'; (MAX_TRUSTED_CA_BYTES + 1) as usize]).unwrap();
        assert_eq!(trust_ca_file(&large, &ca_dir), Err("caTooLarge"));
        let text = dir.path().join("text.pem");
        std::fs::write(&text, "not a certificate").unwrap();
        assert_eq!(trust_ca_file(&text, &ca_dir), Err("caInvalid"));
        assert!(!ca_dir.exists(), "nothing stored for a refused file");
        assert_eq!(ca_fingerprint(&missing), Err("caUnreadable"));
        assert_eq!(ca_fingerprint(&text), Err("caInvalid"));
        assert!(ca_bytes(&missing).is_none());
        let huge = dir.path().join("huge.pem");
        std::fs::write(&huge, vec![b'A'; (MAX_CA_FILE_BYTES + 1) as usize]).unwrap();
        assert!(ca_bytes(&huge).is_none(), "over the engine's bound");
        assert_eq!(ca_fingerprint(&huge), Err("caTooLarge"));
    }

    #[test]
    fn a_fifo_is_refused_before_it_is_opened() {
        let dir = tempfile::tempdir().unwrap();
        let fifo = dir.path().join("pipe.pem");
        let made = std::process::Command::new("mkfifo").arg(&fifo).status();
        if !made.is_ok_and(|s| s.success()) {
            eprintln!("skipped: mkfifo is not available");
            return;
        }
        // Opening a FIFO for reading blocks until a writer appears: this returns only because the
        // FIFO is never opened.
        assert_eq!(
            trust_ca_file(&fifo, &dir.path().join("ca")),
            Err("caUnreadable")
        );
        assert!(ca_bytes(&fifo).is_none());
    }

    #[test]
    fn a_link_where_the_copy_goes_is_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("picked.pem");
        std::fs::write(&source, TEST_CA_PEM).unwrap();
        let elsewhere = dir.path().join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        let ca_dir = dir.path().join("ca");
        std::os::unix::fs::symlink(&elsewhere, &ca_dir).unwrap();
        assert_eq!(
            trust_ca_file(&source, &ca_dir),
            Err("caNotStored"),
            "a linked directory"
        );
        assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0);
        let real = dir.path().join("real");
        std::fs::create_dir(&real).unwrap();
        let target = real.join(format!("{TEST_CA_FINGERPRINT}.pem"));
        let victim = dir.path().join("victim");
        std::fs::write(&victim, b"keep").unwrap();
        std::os::unix::fs::symlink(&victim, &target).unwrap();
        assert_eq!(
            trust_ca_file(&source, &real),
            Err("caNotStored"),
            "a linked copy"
        );
        assert_eq!(std::fs::read(&victim).unwrap(), b"keep");
    }
}
