// SPDX-License-Identifier: AGPL-3.0-or-later
//! The process core (spec §5.5): starts and owns every thread, in an order that lets the cached
//! library show before any network (P1, P2). One core is installed per process (`install`); QObjects
//! reach it with [`current`]. Tests build their own with [`Core::start`].
//!
//! Items that only later tasks call carry an item-level `allow(dead_code)` naming their user (the
//! QObjects of E3-E15). It is `allow`, not `expect`: those tasks may not edit this file, so an
//! expectation that becomes unfulfilled there could not be removed.
pub(crate) mod fonts;
pub(crate) mod logging;
pub(crate) mod perf;
pub(crate) mod pools;
pub(crate) mod render_router;
pub(crate) mod seams;
pub(crate) mod session_link;
pub(crate) mod settings_actor;
pub(crate) mod sync_hub;

use std::collections::HashMap;
use std::os::unix::fs::DirBuilderExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::time::Duration;

use arc_swap::ArcSwapOption;
use pl_render::pens::PenRegistry;
use pl_render::thumbs::{THUMB_BUDGET, Thumbnailer};
use pl_render::vector::FontSet;
use pl_secrets::store::SecretStore;
use pl_store::paths::Paths;

use self::render_router::RenderPoolHandle;
use self::settings_actor::SettingsHandle;
use self::sync_hub::SyncHub;
use crate::logic::SettingsAccess;

/// What `core_start` was given.
pub(crate) struct CoreConfig {
    /// `Some(dir)`: XDG directories under `dir` (tests, `--smoke`); `None`: the real XDG directories.
    pub root: Option<PathBuf>,
    /// The bundled fonts directory (resolved by `main.cpp`).
    pub font_dir: PathBuf,
    /// Use `pl_secrets::memory::MemoryStore` instead of the host's Secret Service (`open_default`).
    /// `Core::start` also uses it whenever `root` is `Some` (tests, seams, `--smoke`), whatever this
    /// says, so no test core ever talks to the host's keyring (a real KWallet on a developer
    /// machine): hermetic tests.
    pub memory_keyring: bool,
}

/// Why the core could not start.
#[derive(Debug)]
pub(crate) enum CoreError {
    Paths(pl_store::error::StoreError),
    Io(std::io::Error),
}

impl CoreError {
    /// The kind of failure, for `core_start`'s message: variant and error-kind names only, never a
    /// path or text from outside the app (spec §13.3).
    pub(crate) fn kind(&self) -> String {
        use pl_store::error::StoreError;
        match self {
            CoreError::Paths(StoreError::Io(e)) | CoreError::Io(e) => format!("io: {:?}", e.kind()),
            CoreError::Paths(StoreError::Sqlite(_)) => "store: sqlite".to_owned(),
            CoreError::Paths(StoreError::Corrupt(_)) => "store: corrupt".to_owned(),
            CoreError::Paths(StoreError::NewerSchema { .. }) => "store: newer schema".to_owned(),
            CoreError::Paths(StoreError::HashMismatch) => "store: hash mismatch".to_owned(),
            CoreError::Paths(StoreError::Format(_)) => "store: format".to_owned(),
        }
    }
}

/// Work waiting for the keyring (`SecretsSlot::on_ready`).
pub(crate) type SecretsWaiter = Box<dyn FnOnce(Arc<dyn SecretStore>) + Send>;

/// The keyring, once `open_default` has answered (it is asynchronous, spec §12.2).
#[derive(Default)]
pub(crate) struct SecretsSlot {
    store: OnceLock<Arc<dyn SecretStore>>,
    waiting: Mutex<Vec<SecretsWaiter>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl SecretsSlot {
    /// The keyring, if it has answered.
    pub(crate) fn get(&self) -> Option<Arc<dyn SecretStore>> {
        self.store.get().cloned()
    }
    /// Runs `f` now, or once the keyring answers; exactly once either way. The check happens under
    /// the waiting list's lock, and `set` stores the keyring before it takes that lock, so a
    /// registration that races the keyring's answer is either taken by `set` or sees the keyring.
    pub(crate) fn on_ready(&self, f: SecretsWaiter) {
        let mut waiting = lock(&self.waiting);
        match self.store.get().cloned() {
            Some(s) => {
                drop(waiting);
                f(s);
            }
            None => waiting.push(f),
        }
    }
    fn set(&self, s: Arc<dyn SecretStore>) {
        let _ = self.store.set(Arc::clone(&s));
        let waiting = std::mem::take(&mut *lock(&self.waiting));
        for f in waiting {
            f(Arc::clone(&s));
        }
    }
}

/// Session links by session id (E10 registers, `canvas_backend_for` looks up).
#[derive(Default)]
pub(crate) struct SessionRegistry {
    map: Mutex<HashMap<u64, Weak<session_link::SessionLink>>>,
    next: AtomicU64,
}

#[allow(
    dead_code,
    reason = "used by DocumentSession (Task E10), CanvasBackend (Task E11) and the seams' install_session (test-seams)"
)]
impl SessionRegistry {
    /// A fresh session id (never 0).
    pub(crate) fn next_id(&self) -> u64 {
        self.next.fetch_add(1, Ordering::Relaxed) + 1
    }
    /// Registers a session's link.
    pub(crate) fn register(&self, id: u64, shared: &Arc<session_link::SessionLink>) {
        lock(&self.map).insert(id, Arc::downgrade(shared));
    }
    /// The link of `id`, if the session is alive.
    pub(crate) fn get(&self, id: u64) -> Option<Arc<session_link::SessionLink>> {
        lock(&self.map).get(&id)?.upgrade()
    }
    /// Forgets `id`.
    pub(crate) fn remove(&self, id: u64) {
        lock(&self.map).remove(&id);
    }
    /// The link of a live session showing document `doc`, if a window has it open (the export
    /// reuses its PDF Info and its password, CR-E15-2). O(open sessions).
    pub(crate) fn by_doc(
        &self,
        doc: pl_format::ids::DocId,
    ) -> Option<Arc<session_link::SessionLink>> {
        lock(&self.map)
            .values()
            .filter_map(Weak::upgrade)
            .find(|link| link.doc == doc)
    }
}

/// Everything that lives for the whole process.
pub(crate) struct Core {
    pub paths: Paths,
    pub settings: SettingsHandle,
    pub rt: tokio::runtime::Handle,
    pub interactive: Arc<rayon::ThreadPool>,
    pub background: Arc<rayon::ThreadPool>,
    pub render: RenderPoolHandle,
    pub sync: SyncHub,
    pub secrets: SecretsSlot,
    #[allow(
        dead_code,
        reason = "read by the thumbnailer (Task E5), the canvas ink job (Task E11) and the export (Task E15)"
    )]
    pub pens: Arc<PenRegistry>,
    #[allow(dead_code, reason = "read by the export (Task E15)")]
    pub fonts: Arc<FontSet>,
    pub font_dir: PathBuf,
    pub device_id: uuid::Uuid,
    #[allow(
        dead_code,
        reason = "DocumentSession registers (Task E10), canvas_backend_for looks up (Task E11); the seams' install_session uses it in test-seams builds"
    )]
    pub sessions: SessionRegistry,
    pub thumbs: ArcSwapOption<Thumbnailer>,
    runtime: Mutex<Option<tokio::runtime::Runtime>>,
    _log: Option<logging::LogGuard>,
}

static INSTALLED: ArcSwapOption<Core> = ArcSwapOption::const_empty();

/// The installed core (O(1)); `None` before `core_start` or after `core_shutdown`.
pub(crate) fn current() -> Option<Arc<Core>> {
    INSTALLED.load_full()
}

/// Installs `core` as the process core.
pub(crate) fn install(core: Arc<Core>) {
    INSTALLED.store(Some(core));
}

/// Uninstalls and returns the process core.
pub(crate) fn take() -> Option<Arc<Core>> {
    INSTALLED.swap(None)
}

impl Core {
    /// Starts the core. Order: paths, logging, settings, device id, pools, render pool, fonts and
    /// pens, the sync hub; then, on the runtime, the keyring and (if a server is configured) the
    /// sync engine, which opens the cached catalogue before any network (B6). A log directory that
    /// cannot be opened (a read-only state directory) does not stop the app: logs then go to stderr.
    /// A `root` (`--data-root`) is created if missing, with any missing parent, mode 0700 like every
    /// private directory of the app (pl-store's `fsutil::private_dir` rule); an existing one is the
    /// user's and is left as it is. One that is not a directory fails the start.
    pub(crate) fn start(cfg: CoreConfig) -> Result<Arc<Core>, CoreError> {
        let paths = match &cfg.root {
            Some(root) => {
                std::fs::DirBuilder::new()
                    .recursive(true)
                    .mode(0o700)
                    .create(root)
                    .map_err(CoreError::Io)?;
                Paths::for_tests(root)
            }
            None => Paths::from_env().map_err(CoreError::Paths)?,
        };
        let log = match logging::init(&paths.logs_dir()) {
            Ok(guard) => guard,
            Err(error) => {
                logging::init_stderr_only();
                tracing::warn!(kind = ?error.kind(), "the log directory could not be opened; logging to stderr only");
                None
            }
        };
        let settings = SettingsHandle::start(paths.settings_file());
        let device_id = match settings
            .get_str("device.id")
            .and_then(|s| uuid::Uuid::parse_str(&s).ok())
        {
            Some(id) => id,
            None => {
                let id = uuid::Uuid::new_v4();
                let text = id.hyphenated().to_string();
                // A seed, not a user change: over an unreadable settings.toml it is saved with the
                // user's first change, never on its own (A14 rule; the notice E8 shows says so).
                settings.seed(move |s| s.set_str("device.id", &text));
                id
            }
        };
        let pools = pools::start().map_err(CoreError::Io)?;
        let render = RenderPoolHandle::start(pools.sizes.mupdf);
        let fonts = Arc::new(fonts::font_set(&cfg.font_dir));
        let core = Arc::new(Core {
            paths,
            settings,
            rt: pools.rt.handle().clone(),
            interactive: pools.interactive,
            background: pools.background,
            render,
            sync: SyncHub::start(),
            secrets: SecretsSlot::default(),
            pens: Arc::new(PenRegistry::builtin()),
            fonts,
            font_dir: cfg.font_dir,
            device_id,
            sessions: SessionRegistry::default(),
            thumbs: ArcSwapOption::const_empty(),
            runtime: Mutex::new(Some(pools.rt)),
            _log: log,
        });
        let weak = Arc::downgrade(&core);
        // The open account's thumbnailer, rebuilt only when the account's thumbnail directory
        // changes: a rebuild drops the 32 MiB memory cache and starts another disk pass, and the hub
        // repeats the store to its subscribers on every forced refresh.
        let thumbs_dir: Mutex<Option<PathBuf>> = Mutex::new(None);
        core.sync.on_store(Box::new(move |_store| {
            let Some(core) = weak.upgrade() else { return };
            let dir = core.sync.account_paths().map(|p| p.thumbs);
            let mut last = lock(&thumbs_dir);
            if *last == dir && dir.is_some() == core.thumbs.load().is_some() {
                return;
            }
            core.thumbs.store(
                dir.clone()
                    .map(|d| Arc::new(Thumbnailer::new(d, THUMB_BUDGET))),
            );
            *last = dir;
        }));
        let starter = Arc::clone(&core);
        let memory_keyring = cfg.memory_keyring || cfg.root.is_some();
        core.rt.spawn(async move {
            let secrets: Arc<dyn pl_secrets::store::SecretStore> = if memory_keyring {
                Arc::new(pl_secrets::memory::MemoryStore::new())
            } else {
                pl_secrets::store::open_default().await
            };
            tracing::info!(
                backend = secrets.backend_name(),
                persistent = secrets.persistent(),
                "keyring ready"
            );
            starter.secrets.set(secrets);
            let hub_core = Arc::clone(&starter);
            starter
                .background
                .spawn(move || hub_core.sync.restart(&hub_core));
        });
        Ok(core)
    }

    /// Stops everything within about `budget` (P23: 500 ms): engine, pump, settings save, render
    /// pool, runtime. Idempotent. One step has no limit of its own: `SettingsHandle::stop` waits for
    /// the actor's last apply and save, which ends at once unless the kernel holds the write (a
    /// network home folder that stopped answering); the exit then waits for it, as a save would.
    /// First, before anything stops, the engine's transport counts go to the log (F-CR9: the end-to-end tests read
    /// them; counts only).
    pub(crate) fn shutdown(&self, budget: Duration) {
        if let Some(handle) = self.sync.handle() {
            let c = handle.transport_counts();
            tracing::info!(
                get = c.get,
                post_token = c.post_token,
                ws_upgrade = c.ws_upgrade,
                other = c.other,
                "transport counts at shutdown"
            );
        }
        self.sync.shutdown();
        self.settings.flush(budget / 2);
        self.settings.stop();
        self.render.shutdown();
        if let Some(rt) = lock(&self.runtime).take() {
            rt.shutdown_timeout(budget / 4);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn a_missing_data_root_is_created_private_and_an_existing_parent_is_left_alone() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().join("existing");
        std::fs::create_dir(&parent).unwrap();
        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o755)).unwrap();
        let root = parent.join("a").join("b").join("root");
        // The usual desktop umask, under which a plain create_dir_all makes 0755 directories.
        // SAFETY: umask(2) cannot fail and only sets the process's file creation mask; the previous
        // mask is restored right after the start (nextest runs each test in a process of its own).
        let previous = unsafe { libc::umask(0o022) };
        let started = Core::start(CoreConfig {
            root: Some(root.clone()),
            font_dir: std::path::PathBuf::from("/nonexistent-paperline-fonts"),
            memory_keyring: true,
        });
        // SAFETY: as above.
        unsafe { libc::umask(previous) };
        let core = started.unwrap();
        // Octal text, so a failure reads as a mode.
        let mode = |p: &std::path::Path| {
            format!(
                "{:o}",
                std::fs::metadata(p).unwrap().permissions().mode() & 0o777
            )
        };
        assert_eq!(mode(&parent), "755", "an existing parent is the user's");
        for level in [parent.join("a"), parent.join("a").join("b"), root] {
            assert_eq!(mode(&level), "700", "{level:?}");
        }
        core.shutdown(Duration::from_millis(500));
    }

    #[test]
    fn a_start_error_names_its_kind_and_nothing_else() {
        let io = CoreError::Io(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "/srv/example/private",
        ));
        assert_eq!(io.kind(), "io: PermissionDenied");
        let paths = CoreError::Paths(pl_store::error::StoreError::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "/srv/example/private",
        )));
        assert_eq!(paths.kind(), "io: NotFound");
        let corrupt = CoreError::Paths(pl_store::error::StoreError::Corrupt("a check"));
        assert_eq!(corrupt.kind(), "store: corrupt");
    }

    #[test]
    fn an_unconfigured_core_starts_offline_persists_its_device_id_and_stops_quickly() {
        let root = tempfile::tempdir().unwrap();
        let font_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts");
        let core = Core::start(CoreConfig {
            root: Some(root.path().to_owned()),
            font_dir,
            memory_keyring: true,
        })
        .unwrap();
        assert!(
            core.sync.handle().is_none(),
            "no server configured: no engine, no network"
        );
        assert!(core.sync.store().is_none());
        assert_eq!(core.fonts.files.len(), fonts::FACES.len());
        assert!(core.settings.flush(Duration::from_secs(2)));
        let saved = std::fs::read_to_string(core.paths.settings_file()).unwrap();
        assert!(saved.contains(&core.device_id.hyphenated().to_string()));
        assert!(core.paths.logs_dir().join(logging::LOG_FILE).exists());
        let start = Instant::now();
        core.shutdown(Duration::from_millis(500));
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "shutdown took {:?}",
            start.elapsed()
        );
    }

    #[test]
    fn a_core_under_a_test_root_never_uses_the_hosts_keyring() {
        let root = tempfile::tempdir().unwrap();
        let font_dir = std::path::PathBuf::from("/nonexistent-paperline-fonts");
        // memory_keyring false, but a root is given: the memory store is used all the same.
        let core = Core::start(CoreConfig {
            root: Some(root.path().to_owned()),
            font_dir,
            memory_keyring: false,
        })
        .unwrap();
        let start = Instant::now();
        while core.secrets.get().is_none() {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "the keyring never answered"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        let secrets = core.secrets.get().unwrap();
        assert_eq!(
            secrets.backend_name(),
            pl_secrets::memory::MemoryStore::new().backend_name()
        );
        assert!(!secrets.persistent());
        core.shutdown(Duration::from_millis(500));
    }

    #[test]
    fn a_log_directory_that_cannot_be_opened_does_not_stop_the_core() {
        let root = tempfile::tempdir().unwrap();
        // A regular file where the state directory should be: the log directory cannot be created.
        std::fs::write(root.path().join("state"), b"").unwrap();
        let font_dir = std::path::PathBuf::from("/nonexistent-paperline-fonts");
        let core = Core::start(CoreConfig {
            root: Some(root.path().to_owned()),
            font_dir,
            memory_keyring: true,
        })
        .expect("logs fall back to stderr");
        assert!(core.settings.flush(Duration::from_secs(2)));
        core.shutdown(Duration::from_millis(500));
    }

    #[test]
    fn a_callback_registered_while_the_keyring_answers_runs_exactly_once() {
        for round in 0..10_000 {
            let slot = Arc::new(SecretsSlot::default());
            let runs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let start = Arc::new(std::sync::Barrier::new(2));
            let (setter_slot, setter_start) = (Arc::clone(&slot), Arc::clone(&start));
            let setter = std::thread::spawn(move || {
                setter_start.wait();
                setter_slot.set(Arc::new(pl_secrets::memory::MemoryStore::new()));
            });
            let counted = Arc::clone(&runs);
            start.wait();
            slot.on_ready(Box::new(move |_| {
                counted.fetch_add(1, Ordering::SeqCst);
            }));
            setter.join().unwrap();
            assert_eq!(runs.load(Ordering::SeqCst), 1, "round {round}");
        }
    }

    #[test]
    fn an_unreadable_settings_file_is_left_alone_at_start_and_shutdown() {
        let root = tempfile::tempdir().unwrap();
        let paths = Paths::for_tests(root.path());
        std::fs::create_dir_all(&paths.config).unwrap();
        std::fs::write(paths.settings_file(), b"not [[[ toml").unwrap();
        let font_dir = std::path::PathBuf::from("/nonexistent-paperline-fonts");
        let core = Core::start(CoreConfig {
            root: Some(root.path().to_owned()),
            font_dir,
            memory_keyring: true,
        })
        .unwrap();
        assert_eq!(core.settings.load_error(), Some(settings_actor::LOAD_ERROR));
        assert!(core.settings.flush(Duration::from_secs(2)));
        std::thread::sleep(Duration::from_secs(2));
        let names = || {
            std::fs::read_dir(&paths.config)
                .unwrap()
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            std::fs::read(paths.settings_file()).unwrap(),
            b"not [[[ toml",
            "untouched after start"
        );
        assert_eq!(
            names(),
            vec!["settings.toml".to_owned()],
            "no .unreadable copy"
        );
        core.shutdown(Duration::from_millis(500));
        assert_eq!(
            std::fs::read(paths.settings_file()).unwrap(),
            b"not [[[ toml",
            "untouched after shutdown"
        );
        assert_eq!(names(), vec!["settings.toml".to_owned()]);
    }

    #[test]
    fn a_restarted_core_keeps_its_device_id() {
        let root = tempfile::tempdir().unwrap();
        let font_dir = std::path::PathBuf::from("/nonexistent-paperline-fonts");
        let first = Core::start(CoreConfig {
            root: Some(root.path().to_owned()),
            font_dir: font_dir.clone(),
            memory_keyring: true,
        })
        .unwrap();
        let id = first.device_id;
        first.shutdown(Duration::from_millis(500));
        let second = Core::start(CoreConfig {
            root: Some(root.path().to_owned()),
            font_dir,
            memory_keyring: true,
        })
        .unwrap();
        assert_eq!(second.device_id, id);
        second.shutdown(Duration::from_millis(500));
    }

    /// A `MakeWriter` over a shared buffer, for a scoped subscriber.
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

    /// The events with message `message` that `f` logs on this thread, as the log's JSON objects.
    fn events_of(message: &str, f: impl FnOnce()) -> Vec<serde_json::Value> {
        use tracing_subscriber::layer::SubscriberExt;
        let captured = Captured::default();
        let writer = captured.clone();
        let layer = tracing_subscriber::fmt::layer()
            .json()
            .with_ansi(false)
            .with_writer(move || writer.clone());
        tracing::subscriber::with_default(tracing_subscriber::Registry::default().with(layer), f);
        let text = String::from_utf8(lock(&captured.0).clone()).unwrap();
        text.lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .filter(|event| event["fields"]["message"] == message)
            .collect()
    }

    fn started_core(root: &std::path::Path) -> Arc<Core> {
        let core = Core::start(CoreConfig {
            root: Some(root.to_owned()),
            font_dir: std::path::PathBuf::from("/nonexistent-paperline-fonts"),
            memory_keyring: true,
        })
        .unwrap();
        let start = Instant::now();
        while core.secrets.get().is_none() {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "the keyring never answered"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        core
    }

    #[test]
    fn shutdown_logs_the_engines_transport_counts_once_and_nothing_else() {
        let root = tempfile::tempdir().unwrap();
        let core = started_core(root.path());
        // A closed loopback port; the engine is never paired, so it sends nothing (as sync_hub's tests do).
        core.settings.set_str("server.kind", "rmfakecloud");
        core.settings.set_str("server.url", "http://127.0.0.1:9/");
        core.sync.restart(&core);
        assert!(
            core.sync.handle().is_some(),
            "a configured server starts an engine"
        );
        let events = events_of("transport counts at shutdown", || {
            core.shutdown(Duration::from_millis(500));
            core.shutdown(Duration::from_millis(500)); // idempotent: the engine is gone
        });
        assert_eq!(events.len(), 1, "{events:?}");
        let event = &events[0];
        assert_eq!(event["level"], "INFO");
        for field in ["get", "post_token", "ws_upgrade", "other"] {
            assert_eq!(event["fields"][field], 0, "{field}: {event}");
        }
        assert_eq!(
            event["fields"].as_object().map(serde_json::Map::len),
            Some(5),
            "the message and the four counts only: {event}"
        );
    }

    #[test]
    fn a_core_that_never_ran_an_engine_logs_no_transport_counts() {
        let root = tempfile::tempdir().unwrap();
        let core = started_core(root.path());
        assert!(core.sync.handle().is_none());
        let events = events_of("transport counts at shutdown", || {
            core.shutdown(Duration::from_millis(500));
        });
        assert!(events.is_empty(), "{events:?}");
    }
}
