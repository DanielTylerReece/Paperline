// SPDX-License-Identifier: AGPL-3.0-or-later
//! The sync engine slot and the one "pl-sync-pump" thread (spec §5.5): fans `SyncEvent`s, store
//! availability and catalogue ticks out to the QObjects' notifiers, and replaces the engine when
//! the server settings change. Idle (P22): the pump blocks; it polls only for up to 10 s after an
//! engine starts, at 50 ms, until the account's store appears.
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use arc_swap::ArcSwapOption;
use crossbeam_channel::{Receiver, Sender};
use pl_secrets::store::SecretStore;
use pl_store::blobs::BlobCache;
use pl_store::catalogue::StoreHandle;
use pl_store::paths::{AccountPaths, Paths};
use pl_store::settings::Settings;
use pl_sync::engine::{EngineConfig, SyncEngine, SyncEvent, SyncHandle};
use pl_sync::error::SyncError;
use pl_sync::http::HttpConfig;
use pl_sync::notify::PollSchedule;
use pl_sync::server::ServerKind;

use super::settings_actor::SettingsHandle;
use super::{Core, SecretsSlot};

/// How long the pump polls for the account's store after an engine starts.
const PROBE_FOR: Duration = Duration::from_secs(10);
/// The poll period while it does.
const PROBE_EVERY: Duration = Duration::from_millis(50);
/// How long a restart waits for the settings actor to apply the writes enqueued before it.
const SETTINGS_BARRIER: Duration = Duration::from_secs(1);
/// HTTP connect and read timeout of the engine.
const HTTP_TIMEOUT: Duration = Duration::from_secs(30);
/// The largest `server.ca_path` file read: a CA bundle is a few KiB; a bigger file is refused
/// instead of being read into memory whole.
const MAX_CA_BYTES: u64 = 1 << 20;

/// A subscriber to every `SyncEvent`, called on the pump thread in subscription order.
pub(crate) type EventSub = Box<dyn Fn(&SyncEvent) + Send + Sync>;
/// A subscriber to the account's store (`None` while no account is open).
pub(crate) type StoreSub = Box<dyn Fn(Option<StoreHandle>) + Send + Sync>;
/// An event subscriber that ends itself: it is dropped once it returns `false` (a closed session).
pub(crate) type EventWhile = Box<dyn Fn(&SyncEvent) -> bool + Send + Sync>;
/// A store subscriber that ends itself: it is dropped once it returns `false`.
pub(crate) type StoreWhile = Box<dyn Fn(Option<StoreHandle>) -> bool + Send + Sync>;
/// A subscriber to catalogue snapshots (one call per published snapshot).
pub(crate) type TickSub = Box<dyn Fn() + Send + Sync>;

/// The seam's store, blob cache and account paths (`install_seam_store`).
type SeamStore = (StoreHandle, Arc<BlobCache>, AccountPaths);

enum PumpCmd {
    /// The engine was replaced (or removed): follow its events and probe for its store.
    Engine,
    /// The seam store was installed.
    #[cfg(any(test, feature = "test-seams"))]
    Store,
    /// Delivers an event as if the engine had sent it (unit tests: no engine runs there).
    #[cfg(test)]
    Event(SyncEvent),
    /// Stop the pump.
    Stop,
}

/// What the pump and the handle share.
struct HubShared {
    handle: ArcSwapOption<SyncHandle>,
    seam: ArcSwapOption<SeamStore>,
    events: Mutex<Vec<EventWhile>>,
    stores: Mutex<Vec<StoreWhile>>,
    ticks: Mutex<Vec<TickSub>>,
    has_store: AtomicBool,
}

impl HubShared {
    fn store(&self) -> Option<StoreHandle> {
        match self.seam.load_full() {
            Some(seam) => Some(seam.0.clone()),
            None => self.handle.load_full().and_then(|h| h.store()),
        }
    }
}

/// The settings an engine was started with. A restart with the same server and CA keeps the
/// running engine (a different schedule is applied to it), so the restart that follows the
/// keyring's answer (`Core::start`) and one deferred until then start one engine, not two, and a
/// schedule change (E3) never drops and reopens the account's store.
#[derive(PartialEq)]
struct EngineKey {
    server: ServerKind,
    extra_ca_pem: Option<Vec<u8>>,
    schedule: PollSchedule,
}

/// What a restart needs from the core, owned, so a restart deferred until the keyring answers can
/// run later on the background pool.
#[derive(Clone)]
struct EngineEnv {
    settings: SettingsHandle,
    rt: tokio::runtime::Handle,
    paths: Paths,
    device_id: uuid::Uuid,
    cpu: Arc<rayon::ThreadPool>,
    background: Arc<rayon::ThreadPool>,
}

impl EngineEnv {
    fn of(core: &Core) -> EngineEnv {
        EngineEnv {
            settings: core.settings.clone(),
            rt: core.rt.clone(),
            paths: core.paths.clone(),
            device_id: core.device_id,
            cpu: Arc::clone(&core.interactive),
            background: Arc::clone(&core.background),
        }
    }
}

/// The shared half of the hub, cloned into a deferred restart.
struct HubInner {
    shared: Arc<HubShared>,
    control: Sender<PumpCmd>,
    /// Serialises restarts; holds the settings of the running engine.
    running: Mutex<Option<EngineKey>>,
    /// Set by `shutdown`: a restart deferred until the keyring answers starts nothing afterwards.
    stopped: AtomicBool,
    /// Tests only: run once by the next restart between its first `stopped` check and its settings
    /// barrier, so a test can stop the hub at exactly that point.
    #[cfg(test)]
    before_barrier: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    /// Tests only: how many `replace_engine` calls have returned, by any path, so a test can wait
    /// until `Core::start`'s own restart (queued on the background pool once the keyring answers)
    /// is over before it writes server settings or installs `before_barrier` (G9).
    #[cfg(test)]
    finished: std::sync::atomic::AtomicUsize,
}

/// Tests only: counts a `replace_engine` call into `HubInner::finished` when it returns, whichever
/// way it returns.
#[cfg(test)]
struct Finished<'a>(&'a std::sync::atomic::AtomicUsize);

#[cfg(test)]
impl Drop for Finished<'_> {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

/// The engine slot, the subscriber lists and the pump thread.
pub(crate) struct SyncHub {
    inner: Arc<HubInner>,
    pump: Mutex<Option<JoinHandle<()>>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl SyncHub {
    /// Starts the pump; no engine yet (`restart` starts one).
    pub(crate) fn start() -> SyncHub {
        let shared = Arc::new(HubShared {
            handle: ArcSwapOption::empty(),
            seam: ArcSwapOption::empty(),
            events: Mutex::new(Vec::new()),
            stores: Mutex::new(Vec::new()),
            ticks: Mutex::new(Vec::new()),
            has_store: AtomicBool::new(false),
        });
        let (control, commands) = crossbeam_channel::bounded(16);
        let pumped = Arc::clone(&shared);
        let pump = std::thread::Builder::new()
            .name("pl-sync-pump".to_owned())
            .spawn(move || pump(&pumped, &commands))
            .ok();
        if pump.is_none() {
            tracing::warn!(
                "the sync pump thread could not start; sync events will not reach the window"
            );
        }
        SyncHub {
            inner: Arc::new(HubInner {
                shared,
                control,
                running: Mutex::new(None),
                stopped: AtomicBool::new(false),
                #[cfg(test)]
                before_barrier: Mutex::new(None),
                #[cfg(test)]
                finished: std::sync::atomic::AtomicUsize::new(0),
            }),
            pump: Mutex::new(pump),
        }
    }

    /// The running engine's handle (arc-swap load).
    #[allow(
        dead_code,
        reason = "used by SyncStatus and PairingController (Task E4) and LibraryModel (Task E5)"
    )]
    pub(crate) fn handle(&self) -> Option<SyncHandle> {
        self.inner.shared.handle.load_full().map(|h| (*h).clone())
    }

    /// The account's catalogue: the seam's if a test installed one, else the engine's.
    #[allow(
        dead_code,
        reason = "used by LibraryModel (Task E5), DocumentSession (Task E10) and ExportController (Task E15)"
    )]
    pub(crate) fn store(&self) -> Option<StoreHandle> {
        self.inner.shared.store()
    }

    /// The account's blob cache, in the same order as `store`.
    #[allow(
        dead_code,
        reason = "used by LibraryModel's thumbnails (Task E5), DocumentSession (Task E10) and ExportController (Task E15)"
    )]
    pub(crate) fn blobs(&self) -> Option<Arc<BlobCache>> {
        match self.inner.shared.seam.load_full() {
            Some(seam) => Some(Arc::clone(&seam.1)),
            None => self.inner.shared.handle.load_full().and_then(|h| h.blobs()),
        }
    }

    /// The account's file locations, in the same order as `store` (CR-E1-10).
    pub(crate) fn account_paths(&self) -> Option<AccountPaths> {
        match self.inner.shared.seam.load_full() {
            Some(seam) => Some(seam.2.clone()),
            None => self
                .inner
                .shared
                .handle
                .load_full()
                .and_then(|h| h.account_paths()),
        }
    }

    /// Calls `f` with every `SyncEvent` (pump thread).
    #[allow(
        dead_code,
        reason = "subscribed by SyncStatus and PairingController (Task E4)"
    )]
    pub(crate) fn on_event(&self, f: EventSub) {
        self.on_event_while(Box::new(move |event| {
            f(event);
            true
        }));
    }

    /// Calls `f` with every `SyncEvent` (pump thread) until it returns `false`; it is then dropped
    /// (a closed document session leaves nothing behind).
    pub(crate) fn on_event_while(&self, f: EventWhile) {
        lock(&self.inner.shared.events).push(f);
    }

    /// Calls `f` with the current store at once, then whenever the store appears, goes or the
    /// account changes (pump thread). `f` must not subscribe again from inside the call.
    pub(crate) fn on_store(&self, f: StoreSub) {
        self.on_store_while(Box::new(move |store| {
            f(store);
            true
        }));
    }

    /// `on_store` for a subscriber that ends itself: it is dropped once it returns `false` (also
    /// from the first call).
    pub(crate) fn on_store_while(&self, f: StoreWhile) {
        // Under the list's lock, so a refresh on the pump cannot slip between the first call and
        // the subscription (it would only repeat the current value, which subscribers accept).
        let mut stores = lock(&self.inner.shared.stores);
        if f(self.inner.shared.store()) {
            stores.push(f);
        }
    }

    /// Calls `f` once per published catalogue snapshot, and once whenever the store changes (pump
    /// thread).
    pub(crate) fn on_catalogue(&self, f: TickSub) {
        lock(&self.inner.shared.ticks).push(f);
    }

    /// Re-reads the server settings and starts, keeps, adjusts or stops the engine to match:
    /// - It sees every settings write enqueued before the call: it waits on the settings actor (a
    ///   save-free barrier, at most `SETTINGS_BARRIER`) before reading the settings, so a caller may
    ///   write the server settings and restart at once (E4's `set_server` and `trust_ca` do).
    /// - An unchanged server (kind, URLs, CA file) keeps the running engine; a change of only
    ///   `sync.interval_min` or `sync.at_startup` is applied to it with `SyncHandle::set_schedule`.
    ///   Any other change replaces the engine; no server configured (or a refused URL) stops it.
    /// - It blocks briefly (the barrier, the CA file, the HTTP client): call it from a pool, never
    ///   the GUI thread, and never from a settings listener (the barrier would wait for itself).
    /// - Before the keyring has answered, the restart is deferred to the moment it does.
    pub(crate) fn restart(&self, core: &Core) {
        self.restart_with(EngineEnv::of(core), &core.secrets);
    }

    /// `restart` with the core's parts given separately (so a test can pass a keyring slot that has
    /// not answered).
    fn restart_with(&self, env: EngineEnv, secrets: &SecretsSlot) {
        match secrets.get() {
            Some(store) => self.inner.replace_engine(&env, store),
            None => {
                let inner = Arc::clone(&self.inner);
                secrets.on_ready(Box::new(move |store| {
                    let background = Arc::clone(&env.background);
                    background.spawn(move || inner.replace_engine(&env, store));
                }));
            }
        }
    }

    /// Delivers `event` to the subscribers as if the engine had sent it (unit tests only: they run
    /// no engine).
    #[cfg(test)]
    pub(crate) fn inject_event(&self, event: SyncEvent) {
        let _ = self.inner.control.send(PumpCmd::Event(event));
    }

    /// Installs a synthetic store (test seams): it wins over the engine's.
    #[cfg(any(test, feature = "test-seams"))]
    pub(crate) fn install_seam_store(
        &self,
        store: StoreHandle,
        blobs: Arc<BlobCache>,
        paths: AccountPaths,
    ) {
        self.inner
            .shared
            .seam
            .store(Some(Arc::new((store, blobs, paths))));
        let _ = self.inner.control.send(PumpCmd::Store);
    }

    /// Stops the engine and the pump (shutdown, P23). Idempotent.
    pub(crate) fn shutdown(&self) {
        {
            let mut running = lock(&self.inner.running);
            self.inner.stopped.store(true, Ordering::SeqCst);
            if let Some(handle) = self.inner.shared.handle.swap(None) {
                handle.shutdown();
            }
            *running = None;
        }
        let _ = self.inner.control.send(PumpCmd::Stop);
        if let Some(pump) = lock(&self.pump).take() {
            let _ = pump.join();
        }
    }
}

impl HubInner {
    /// Starts, keeps, adjusts or stops the engine to match the settings (restart's body).
    fn replace_engine(&self, env: &EngineEnv, secrets: Arc<dyn SecretStore>) {
        #[cfg(test)]
        let _finished = Finished(&self.finished);
        if self.stopped.load(Ordering::SeqCst) {
            return;
        }
        // Before taking `running`, so `shutdown` never waits behind a barrier. Every restart waits
        // for its own barrier and then reads the snapshot under the lock, so the last one to take
        // the lock applies settings at least as new as any earlier restart saw. A barrier that fails
        // because shutdown stopped the hub (and then the settings actor) meanwhile is not worth a
        // warning: the `stopped` check below returns.
        #[cfg(test)]
        if let Some(hook) = lock(&self.before_barrier).take() {
            hook();
        }
        if !env.settings.barrier(SETTINGS_BARRIER) && !self.stopped.load(Ordering::SeqCst) {
            tracing::warn!(
                "sync restart: the settings actor did not answer; using the settings it has published"
            );
        }
        let mut running = lock(&self.running);
        if self.stopped.load(Ordering::SeqCst) {
            return;
        }
        let settings = env.settings.snapshot();
        let wanted = engine_settings(&settings);
        let current = self.shared.handle.load_full();
        if let (Some(handle), Some(want), Some(run)) = (&current, &wanted, running.as_mut())
            && run.server == want.server
            && run.extra_ca_pem == want.extra_ca_pem
        {
            if run.schedule == want.schedule {
                tracing::debug!("sync restart: the engine already runs with these settings");
            } else {
                handle.set_schedule(want.schedule);
                run.schedule = want.schedule;
                tracing::info!("sync schedule changed");
            }
            return;
        }
        let current = current.is_some();
        if let Some(old) = self.shared.handle.swap(None) {
            old.shutdown();
        }
        *running = None;
        if let Some(key) = wanted {
            let config = EngineConfig {
                server: key.server.clone(),
                http: HttpConfig {
                    user_agent: format!("Paperline/{}", env!("CARGO_PKG_VERSION")),
                    extra_ca_pem: key.extra_ca_pem.clone(),
                    timeout: HTTP_TIMEOUT,
                },
                paths: env.paths.clone(),
                secrets,
                device_id: env.device_id,
                schedule: key.schedule,
                cpu: Some(Arc::clone(&env.cpu)),
            };
            let handle = SyncEngine::start(&env.rt, config);
            self.shared.handle.store(Some(Arc::new(handle)));
            *running = Some(key);
            tracing::info!("sync engine started");
        } else if current {
            tracing::info!("sync engine stopped: no server is configured");
        } else {
            // No engine before or after: nothing for the pump to follow.
            return;
        }
        let _ = self.control.send(PumpCmd::Engine);
    }
}

/// The engine settings `settings` describe: `None` when no server is configured, its kind is
/// unknown, or its URL is refused (logged by kind, never the URL).
fn engine_settings(settings: &Settings) -> Option<EngineKey> {
    let server = match settings.get_str("server.kind").as_deref() {
        None | Some("") => return None,
        Some("rmfakecloud") => {
            ServerKind::rmfakecloud(&settings.get_str("server.url").unwrap_or_default())
        }
        Some("official") => {
            let (auth, sync) = (
                settings.get_str("server.auth_url"),
                settings.get_str("server.sync_url"),
            );
            ServerKind::official_with_overrides(auth.as_deref(), sync.as_deref())
        }
        Some(_) => {
            tracing::warn!("sync stays off: the configured server kind is unknown");
            return None;
        }
    };
    let server = match server {
        Ok(server) => server,
        Err(error) => {
            tracing::warn!(
                kind = sync_error_kind(&error),
                "sync stays off: the server URL was refused"
            );
            return None;
        }
    };
    let extra_ca_pem = settings
        .get_str("server.ca_path")
        .filter(|p| !p.is_empty())
        .and_then(|p| read_ca(std::path::Path::new(&p)));
    let minutes = settings.get_i64("sync.interval_min").unwrap_or(5);
    let interval = u64::try_from(minutes)
        .ok()
        .filter(|m| *m > 0)
        .map(|m| Duration::from_secs(60 * m));
    let schedule = PollSchedule {
        interval,
        at_startup: settings.get_bool("sync.at_startup").unwrap_or(true),
    };
    Some(EngineKey {
        server,
        extra_ca_pem,
        schedule,
    })
}

/// The user's CA file (at most `MAX_CA_BYTES`); `None`, logged without the path, when it cannot be
/// read: the engine then trusts the system roots only and reports an untrusted certificate.
fn read_ca(path: &std::path::Path) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    let read =
        std::fs::File::open(path).and_then(|f| f.take(MAX_CA_BYTES + 1).read_to_end(&mut bytes));
    match read {
        Ok(_) if bytes.len() as u64 > MAX_CA_BYTES => {
            tracing::warn!("the server CA file is larger than 1 MiB; it is not used");
            None
        }
        Ok(_) => Some(bytes),
        Err(error) => {
            tracing::warn!(kind = ?error.kind(), "the server CA file could not be read; it is not used");
            None
        }
    }
}

/// The variant name of a sync error, for logs (an error's text could carry server data).
fn sync_error_kind(error: &SyncError) -> &'static str {
    match error {
        SyncError::Network => "Network",
        SyncError::Tls { .. } => "Tls",
        SyncError::Status(_) => "Status",
        SyncError::TooManyRequests { .. } => "TooManyRequests",
        SyncError::Unauthorized => "Unauthorized",
        SyncError::HashMismatch => "HashMismatch",
        SyncError::CrcMismatch => "CrcMismatch",
        SyncError::TooLarge => "TooLarge",
        SyncError::WriteBlocked => "WriteBlocked",
        SyncError::Format(_) => "Format",
        SyncError::Store(_) => "Store",
        SyncError::Secret(_) => "Secret",
        SyncError::NotPaired => "NotPaired",
        SyncError::Sync10 => "Sync10",
    }
}

/// The pump's receivers and probe deadline.
struct PumpState {
    events: Receiver<SyncEvent>,
    ticks: Receiver<()>,
    probe_until: Option<Instant>,
    probe: Receiver<Instant>,
}

/// The pump thread: blocks on its channels; polls for the store only while probing.
fn pump(shared: &HubShared, commands: &Receiver<PumpCmd>) {
    let mut state = PumpState {
        events: crossbeam_channel::never(),
        ticks: crossbeam_channel::never(),
        probe_until: None,
        probe: crossbeam_channel::never(),
    };
    loop {
        crossbeam_channel::select! {
            recv(commands) -> cmd => match cmd {
                Ok(PumpCmd::Engine) => {
                    let handle = shared.handle.load_full();
                    state.events = handle.as_ref().map_or_else(crossbeam_channel::never, |h| h.events());
                    if handle.is_some() {
                        state.probe_until = Some(Instant::now() + PROBE_FOR);
                        state.probe = crossbeam_channel::tick(PROBE_EVERY);
                    }
                    // Forced: a new engine can bring another account's store (the ticks follow it).
                    refresh(shared, &mut state, true);
                }
                #[cfg(any(test, feature = "test-seams"))]
                Ok(PumpCmd::Store) => refresh(shared, &mut state, true),
                #[cfg(test)]
                Ok(PumpCmd::Event(event)) => deliver(shared, &mut state, &event),
                Ok(PumpCmd::Stop) | Err(_) => return,
            },
            recv(state.events) -> event => match event {
                Ok(event) => deliver(shared, &mut state, &event),
                Err(_) => state.events = crossbeam_channel::never(),
            },
            recv(state.ticks) -> tick => match tick {
                Ok(()) => {
                    for sub in lock(&shared.ticks).iter() {
                        sub();
                    }
                }
                Err(_) => state.ticks = crossbeam_channel::never(),
            },
            recv(state.probe) -> _ => refresh(shared, &mut state, false),
        }
    }
}

/// Hands an engine event to the event subscribers (dropping those that end themselves), then
/// refreshes the store after a pairing change, a finished mirror or a sync 1.0 refusal (a sync
/// 1.0 account's library can open with no poll after it, the engine being halted; G182).
fn deliver(shared: &HubShared, state: &mut PumpState, event: &SyncEvent) {
    lock(&shared.events).retain(|sub| sub(event));
    match event {
        SyncEvent::Paired(_) | SyncEvent::Unpaired => refresh(shared, state, true),
        SyncEvent::MirrorDone(_) | SyncEvent::Online | SyncEvent::Sync10Refused => {
            refresh(shared, state, false);
        }
        _ => {}
    }
}

/// Tells the store and catalogue subscribers when the store appeared, went, or (`force`) may have
/// changed account; ends the probe once a store is present or the probe time is over.
fn refresh(shared: &HubShared, state: &mut PumpState, force: bool) {
    let store = shared.store();
    let present = store.is_some();
    if force || present != shared.has_store.load(Ordering::SeqCst) {
        shared.has_store.store(present, Ordering::SeqCst);
        state.ticks = store
            .as_ref()
            .map_or_else(crossbeam_channel::never, StoreHandle::subscribe);
        lock(&shared.stores).retain(|sub| sub(store.clone()));
        // The first snapshot of a store is a tick too.
        for sub in lock(&shared.ticks).iter() {
            sub();
        }
    }
    if present
        || state
            .probe_until
            .is_some_and(|until| Instant::now() >= until)
    {
        state.probe_until = None;
        state.probe = crossbeam_channel::never();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_core::CoreConfig;
    use crate::logic::SettingsAccess;
    use pl_store::catalogue::{GenerationChange, RootRow};
    use pl_store::paths::AccountKey;
    use std::sync::atomic::AtomicUsize;

    fn wait_until(mut f: impl FnMut() -> bool) {
        let start = Instant::now();
        while !f() {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "condition not reached in 5 s"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn core(root: &std::path::Path) -> Arc<Core> {
        let font_dir = std::path::PathBuf::from("/nonexistent-paperline-fonts");
        Core::start(CoreConfig {
            root: Some(root.to_owned()),
            font_dir,
            memory_keyring: true,
        })
        .unwrap()
    }

    /// How many `replace_engine` calls have returned so far.
    fn finished(core: &Core) -> usize {
        core.sync.inner.finished.load(Ordering::SeqCst)
    }

    /// A core whose start-up restart has returned (G9). `Core::start` queues one restart on the
    /// background pool (one thread at nice 10 below 8 cores) once the keyring answers, and the slot
    /// answers before that restart has run, so waiting for the keyring is not enough: a late
    /// start-up restart could read a test's server settings and start an engine, or take a test's
    /// `before_barrier` hook. From here on only the test's own restarts run. The keyring has
    /// answered, so that restart went straight to `replace_engine`: it is the one call counted.
    fn settled_core(root: &std::path::Path) -> Arc<Core> {
        let core = core(root);
        wait_until(|| finished(&core) >= 1);
        assert_eq!(finished(&core), 1, "exactly one start-up restart");
        assert!(
            core.sync.handle().is_none(),
            "no server configured: it started nothing"
        );
        core
    }

    #[test]
    fn engine_settings_need_a_known_kind_and_an_accepted_url() {
        let mut s = Settings::default();
        assert!(engine_settings(&s).is_none(), "no server configured");
        s.set_str("server.kind", "carrier-pigeon");
        assert!(
            engine_settings(&s).is_none(),
            "an unknown kind reads as unset (A14 rule)"
        );
        s.set_str("server.kind", "rmfakecloud");
        s.set_str("server.url", "ftp://192.0.2.10/");
        assert!(engine_settings(&s).is_none(), "refused URL");
        s.set_str("server.url", "https://192.0.2.10/");
        let key = engine_settings(&s).unwrap();
        assert_eq!(
            key.schedule,
            PollSchedule {
                interval: Some(Duration::from_secs(300)),
                at_startup: true
            }
        );
        assert!(key.extra_ca_pem.is_none());
        s.set_i64("sync.interval_min", 0);
        s.set_bool("sync.at_startup", false);
        let key = engine_settings(&s).unwrap();
        assert_eq!(
            key.schedule,
            PollSchedule {
                interval: None,
                at_startup: false
            },
            "0 = manual"
        );
        s.set_str("server.kind", "official");
        assert!(
            engine_settings(&s).is_some(),
            "the official cloud needs no URL"
        );
    }

    #[test]
    fn the_ca_file_is_read_up_to_one_mib() {
        let dir = tempfile::tempdir().unwrap();
        let small = dir.path().join("ca.pem");
        std::fs::write(&small, b"-----BEGIN CERTIFICATE-----\n").unwrap();
        assert_eq!(
            read_ca(&small).as_deref(),
            Some(&b"-----BEGIN CERTIFICATE-----\n"[..])
        );
        let large = dir.path().join("large.pem");
        std::fs::write(&large, vec![b'A'; (MAX_CA_BYTES + 1) as usize]).unwrap();
        assert!(read_ca(&large).is_none());
        assert!(read_ca(&dir.path().join("missing.pem")).is_none());
        let mut s = Settings::default();
        s.set_str("server.kind", "rmfakecloud");
        s.set_str("server.url", "https://192.0.2.10/");
        s.set_str("server.ca_path", &small.display().to_string());
        assert!(engine_settings(&s).unwrap().extra_ca_pem.is_some());
    }

    #[test]
    fn a_restart_keeps_adjusts_replaces_or_stops_the_engine_as_the_settings_say() {
        let root = tempfile::tempdir().unwrap();
        // Settled, so each check below is about the test's own restart (a late start-up restart
        // could otherwise be the one that saw a change).
        let core = settled_core(root.path());
        let running = || core.sync.inner.shared.handle.load_full();
        let schedule = || lock(&core.sync.inner.running).as_ref().map(|k| k.schedule);
        // A closed loopback port; the engine is never paired, so it sends nothing.
        core.settings.set_str("server.kind", "rmfakecloud");
        core.settings.set_str("server.url", "http://127.0.0.1:9/");
        core.sync.restart(&core);
        let first = running().expect("a configured server starts an engine");
        core.sync.restart(&core);
        assert!(
            Arc::ptr_eq(&first, &running().unwrap()),
            "same settings: same engine"
        );
        core.settings.set_i64("sync.interval_min", 15);
        core.settings.set_bool("sync.at_startup", false);
        core.sync.restart(&core);
        assert!(
            Arc::ptr_eq(&first, &running().unwrap()),
            "a schedule change keeps the engine"
        );
        assert_eq!(
            schedule(),
            Some(PollSchedule {
                interval: Some(Duration::from_secs(900)),
                at_startup: false
            }),
            "and applies the new schedule"
        );
        core.settings.set_str("server.url", "http://127.0.0.1:7/");
        core.sync.restart(&core);
        assert!(
            !Arc::ptr_eq(&first, &running().unwrap()),
            "a changed server: a new engine"
        );
        core.settings.set_str("server.kind", "");
        core.sync.restart(&core);
        assert!(running().is_none(), "no server: no engine");
        core.settings.set_str("server.kind", "rmfakecloud");
        assert!(core.settings.barrier(Duration::from_secs(2)));
        core.sync.shutdown();
        core.sync.restart(&core);
        assert!(running().is_none(), "nothing starts after shutdown");
        assert_eq!(
            finished(&core),
            7,
            "the start-up restart and the test's six"
        );
        core.shutdown(Duration::from_millis(500));
    }

    #[test]
    fn a_restart_sees_the_settings_written_just_before_it() {
        let root = tempfile::tempdir().unwrap();
        // Settled: "the restart saw" means the test's restart, not a late start-up one.
        let core = settled_core(root.path());
        let running = || core.sync.inner.shared.handle.load_full();
        // No wait between the writes and the restart (E4's set_server and trust_ca do exactly this).
        core.settings.set_str("server.kind", "rmfakecloud");
        core.settings.set_str("server.url", "http://127.0.0.1:9/");
        core.sync.restart(&core);
        let first = running().expect("the restart saw the new server");
        core.settings.set_str("server.url", "http://127.0.0.1:7/");
        core.sync.restart(&core);
        assert!(
            !Arc::ptr_eq(&first, &running().unwrap()),
            "the restart saw the changed URL"
        );
        assert_eq!(
            finished(&core),
            3,
            "the start-up restart and the test's two"
        );
        core.shutdown(Duration::from_millis(500));
    }

    #[test]
    fn a_restart_before_the_keyring_answers_runs_when_it_does() {
        let root = tempfile::tempdir().unwrap();
        // Settled: the start-up restart saw no server and started nothing, so no engine below can
        // come from it (G9: a late one read these settings and started an engine with the core's
        // keyring). No settings write restarts the hub; only `Core::start`, pairing and tests do.
        let core = settled_core(root.path());
        core.settings.set_str("server.kind", "rmfakecloud");
        core.settings.set_str("server.url", "http://127.0.0.1:9/");
        // The restart path itself, with a keyring slot that has not answered yet. The deferral is
        // synchronous (`restart_with` registers with `SecretsSlot::on_ready`), so it is checked at
        // once, without waiting.
        let slot = SecretsSlot::default();
        core.sync.restart_with(EngineEnv::of(&core), &slot);
        assert_eq!(
            lock(&slot.waiting).len(),
            1,
            "the restart waits for the keyring"
        );
        assert_eq!(finished(&core), 1, "no restart has run");
        assert!(
            core.sync.handle().is_none(),
            "nothing starts before the keyring answers"
        );
        slot.set(Arc::new(pl_secrets::memory::MemoryStore::new()));
        assert!(
            lock(&slot.waiting).is_empty(),
            "the answer takes the waiter"
        );
        wait_until(|| finished(&core) == 2);
        assert!(
            core.sync.handle().is_some(),
            "the deferred restart started it"
        );
        core.shutdown(Duration::from_millis(500));
    }

    #[test]
    fn an_event_subscriber_that_returns_false_is_dropped() {
        let root = tempfile::tempdir().unwrap();
        let core = core(root.path());
        let base = lock(&core.sync.inner.shared.events).len();
        // Lives for two events.
        let twice = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&twice);
        core.sync.on_event_while(Box::new(move |_| {
            counted.fetch_add(1, Ordering::SeqCst) == 0
        }));
        // Ends at its first event.
        let once = Arc::new(AtomicUsize::new(0));
        let counted_once = Arc::clone(&once);
        core.sync.on_event_while(Box::new(move |_| {
            counted_once.fetch_add(1, Ordering::SeqCst);
            false
        }));
        // Positive control: one that stays.
        let kept = Arc::new(AtomicUsize::new(0));
        let counted_kept = Arc::clone(&kept);
        core.sync.on_event(Box::new(move |_| {
            counted_kept.fetch_add(1, Ordering::SeqCst);
        }));
        assert_eq!(lock(&core.sync.inner.shared.events).len(), base + 3);
        let doc = pl_format::ids::DocId(uuid::Uuid::from_u128(7));
        for _ in 0..3 {
            core.sync.inject_event(SyncEvent::PayloadReady(doc));
        }
        wait_until(|| kept.load(Ordering::SeqCst) == 3);
        assert_eq!(
            twice.load(Ordering::SeqCst),
            2,
            "dropped after it said false"
        );
        assert_eq!(
            once.load(Ordering::SeqCst),
            1,
            "dropped after its first event"
        );
        assert_eq!(
            lock(&core.sync.inner.shared.events).len(),
            base + 1,
            "only the kept one stays"
        );
        core.shutdown(Duration::from_millis(500));
    }

    #[test]
    fn a_subscriber_that_returns_false_is_dropped() {
        let root = tempfile::tempdir().unwrap();
        let core = core(root.path());
        let base = lock(&core.sync.inner.shared.stores).len();
        // Lives for two calls: the first at once (no store), the second for the seam store.
        let stores = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&stores);
        core.sync.on_store_while(Box::new(move |_| {
            counted.fetch_add(1, Ordering::SeqCst) == 0
        }));
        // Ends at once: never kept.
        let never = Arc::new(AtomicUsize::new(0));
        let counted_never = Arc::clone(&never);
        core.sync.on_store_while(Box::new(move |_| {
            counted_never.fetch_add(1, Ordering::SeqCst);
            false
        }));
        // Positive control: one that stays.
        let kept = Arc::new(AtomicUsize::new(0));
        let counted_kept = Arc::clone(&kept);
        core.sync.on_store(Box::new(move |_| {
            counted_kept.fetch_add(1, Ordering::SeqCst);
        }));
        let paths = core
            .paths
            .account_dir(&AccountKey::derive("seam://hub", "prune"));
        let store = StoreHandle::open(&paths).unwrap();
        let blobs = Arc::new(BlobCache::open(&paths.blobs).unwrap());
        for _ in 0..2 {
            core.sync.install_seam_store(
                store.clone(),
                Arc::clone(&blobs),
                core.sync.account_paths().unwrap_or_else(|| paths.clone()),
            );
        }
        wait_until(|| kept.load(Ordering::SeqCst) == 3);
        assert_eq!(
            stores.load(Ordering::SeqCst),
            2,
            "dropped after it said false"
        );
        assert_eq!(never.load(Ordering::SeqCst), 1, "only the first call");
        assert_eq!(
            lock(&core.sync.inner.shared.stores).len(),
            base + 1,
            "only the kept one stays"
        );
        core.shutdown(Duration::from_millis(500));
    }
    #[test]
    fn store_and_catalogue_subscribers_hear_a_new_store_and_each_snapshot() {
        let root = tempfile::tempdir().unwrap();
        let core = core(root.path());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let stores = Arc::clone(&seen);
        core.sync
            .on_store(Box::new(move |s| lock(&stores).push(s.is_some())));
        assert_eq!(
            *lock(&seen),
            vec![false],
            "called at once with the current store"
        );
        let ticks = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&ticks);
        core.sync.on_catalogue(Box::new(move || {
            counted.fetch_add(1, Ordering::SeqCst);
        }));
        let paths = core
            .paths
            .account_dir(&AccountKey::derive("seam://hub", "hub"));
        let store = StoreHandle::open(&paths).unwrap();
        let blobs = Arc::new(BlobCache::open(&paths.blobs).unwrap());
        core.sync.install_seam_store(store.clone(), blobs, paths);
        wait_until(|| *lock(&seen) == vec![false, true]);
        wait_until(|| ticks.load(Ordering::SeqCst) >= 1);
        let thumbs = core
            .thumbs
            .load_full()
            .expect("the core opens the account's thumbnailer");
        // A forced refresh with the same account (here: the same seam store again) keeps it.
        let (again, again_blobs) = (store.clone(), core.sync.blobs().unwrap());
        core.sync
            .install_seam_store(again, again_blobs, core.sync.account_paths().unwrap());
        wait_until(|| lock(&seen).len() == 3);
        assert!(
            Arc::ptr_eq(&thumbs, &core.thumbs.load_full().unwrap()),
            "same account: same thumbnailer"
        );
        let before = ticks.load(Ordering::SeqCst);
        let root_row = RootRow {
            hash: None,
            generation: 1,
            schema: 3,
            fetched_ms: 0,
        };
        store
            .apply_generation(GenerationChange {
                root: root_row,
                upserts: vec![],
                removed: vec![],
            })
            .unwrap();
        wait_until(|| ticks.load(Ordering::SeqCst) > before);
        drop(store);
        core.shutdown(Duration::from_millis(500));
    }

    #[test]
    fn a_store_that_appears_before_a_sync_1_0_refusal_reaches_store_subscribers() {
        // G182 round 5 (review R4-m2): a sync 1.0 account announced while its library did not open sends only
        // `Sync10Refused` when that library opens later, and no poll follows (the engine halts), so no `MirrorDone` or
        // `Online` comes. The refusal checks the store, as those do.
        let root = tempfile::tempdir().unwrap();
        let core = core(root.path());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let stores = Arc::clone(&seen);
        core.sync
            .on_store(Box::new(move |s| lock(&stores).push(s.is_some())));
        assert_eq!(*lock(&seen), vec![false]);
        let paths = core
            .paths
            .account_dir(&AccountKey::derive("seam://hub", "sync10"));
        let store = StoreHandle::open(&paths).unwrap();
        let blobs = Arc::new(BlobCache::open(&paths.blobs).unwrap());
        // The store appears with no refresh of its own, as an engine's library that opens between two events does.
        core.sync
            .inner
            .shared
            .seam
            .store(Some(Arc::new((store, blobs, paths))));
        core.sync.inject_event(SyncEvent::Sync10Refused);
        wait_until(|| *lock(&seen) == vec![false, true]);
        core.shutdown(Duration::from_millis(500));
    }

    /// A `MakeWriter` target collecting formatted events in memory.
    #[derive(Clone, Default)]
    struct Captured(Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for Captured {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            lock(&self.0).extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_restart_waiting_on_its_barrier_during_shutdown_logs_no_warning() {
        use tracing_subscriber::layer::SubscriberExt;
        let root = tempfile::tempdir().unwrap();
        // Settled (G9): a late start-up restart would take the hook below on the background pool,
        // stop the hub there, and leave the test's restart nothing to check.
        let core = settled_core(root.path());
        // Hold the settings actor, so a restart's barrier cannot be answered.
        let (started_tx, started) = crossbeam_channel::bounded(1);
        let (release, released) = crossbeam_channel::bounded::<()>(1);
        core.settings.update(move |_| {
            let _ = started_tx.send(());
            let _ = released.recv_timeout(Duration::from_secs(10));
        });
        started.recv_timeout(Duration::from_secs(5)).unwrap();
        let log = Captured::default();
        let writer = log.clone();
        let subscriber = tracing_subscriber::registry().with(
            tracing_subscriber::fmt::layer()
                .with_ansi(false)
                .with_writer(move || writer.clone()),
        );
        let text = || String::from_utf8(lock(&log.0).clone()).unwrap();
        tracing::subscriber::with_default(subscriber, || {
            // Positive control: a running hub's restart whose barrier times out (SETTINGS_BARRIER)
            // does warn, and this capture sees it.
            core.sync.restart(&core);
            assert!(
                text().contains("did not answer"),
                "a running hub's restart warns: {}",
                text()
            );
            lock(&log.0).clear();
            // Shutdown arrives after the restart's first `stopped` check and before its barrier,
            // which then times out: the window the warning came from. The hook runs on the
            // restart's thread at exactly that point, so nothing depends on timing. It records its
            // thread instead of asserting (a panic on a pool thread would abort the process).
            let stopping = Arc::clone(&core);
            let hook_thread = Arc::new(Mutex::new(None));
            let ran = Arc::clone(&hook_thread);
            *lock(&core.sync.inner.before_barrier) = Some(Box::new(move || {
                stopping.sync.shutdown();
                *lock(&ran) = Some(std::thread::current().id());
            }));
            core.sync.restart(&core);
            assert_eq!(
                *lock(&hook_thread),
                Some(std::thread::current().id()),
                "the test's restart reached its barrier with the hub running"
            );
        });
        assert_eq!(
            finished(&core),
            3,
            "the start-up restart and the test's two: no other restart ran"
        );
        release.send(()).unwrap();
        assert!(
            !text().contains("did not answer"),
            "a stopping hub's restart is silent: {}",
            text()
        );
        assert!(core.sync.handle().is_none(), "and starts nothing");
        core.shutdown(Duration::from_millis(500));
    }
}
