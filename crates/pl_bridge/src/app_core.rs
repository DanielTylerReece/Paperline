// SPDX-License-Identifier: AGPL-3.0-or-later
//! The process core (spec §5.5): starts and owns every thread, in an order that lets the cached
//! library show before any network (P1, P2). One core is installed per process (`install`); QObjects
//! reach it with [`current`]. Tests build their own with [`Core::start`].
// Task E1a: nothing outside this module's tests calls the core until `ffi_core` (E1b, Step 15)
// starts it from `main.cpp` and the bridge QObjects (E3-E13) use the rest; E1b narrows or removes
// this expectation (it fails the build once nothing is dead any more).
#![expect(
    dead_code,
    reason = "the core is wired to C++ by ffi_core in Task E1b and used by E3-E13"
)]
pub(crate) mod fonts;
pub(crate) mod logging;
pub(crate) mod pools;
pub(crate) mod render_router;
pub(crate) mod seams;
pub(crate) mod session_link;
pub(crate) mod settings_actor;
pub(crate) mod sync_hub;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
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
    /// True whenever `root` is `Some` (tests, seams, `--smoke`), so no test core ever talks to the
    /// host's keyring (a real KWallet on a developer machine): hermetic tests.
    pub memory_keyring: bool,
}

/// Why the core could not start.
#[derive(Debug)]
pub(crate) enum CoreError {
    Paths(pl_store::error::StoreError),
    Io(std::io::Error),
}

/// Work waiting for the keyring (`SecretsSlot::on_ready`).
pub(crate) type SecretsWaiter = Box<dyn FnOnce(Arc<dyn SecretStore>) + Send>;

/// The keyring, once `open_default` has answered (it is asynchronous, spec §12.2).
#[derive(Default)]
pub(crate) struct SecretsSlot {
    store: OnceLock<Arc<dyn SecretStore>>,
    waiting: Mutex<Vec<SecretsWaiter>>,
}

impl SecretsSlot {
    /// The keyring, if it has answered.
    pub(crate) fn get(&self) -> Option<Arc<dyn SecretStore>> {
        self.store.get().cloned()
    }
    /// Runs `f` now, or once the keyring answers.
    pub(crate) fn on_ready(&self, f: SecretsWaiter) {
        match self.get() {
            Some(s) => f(s),
            None => {
                if let Ok(mut w) = self.waiting.lock() {
                    w.push(f);
                }
            }
        }
    }
    fn set(&self, s: Arc<dyn SecretStore>) {
        let _ = self.store.set(Arc::clone(&s));
        let waiting = self
            .waiting
            .lock()
            .map(|mut w| std::mem::take(&mut *w))
            .unwrap_or_default();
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

impl SessionRegistry {
    /// A fresh session id (never 0).
    pub(crate) fn next_id(&self) -> u64 {
        self.next.fetch_add(1, Ordering::Relaxed) + 1
    }
    /// Registers a session's link.
    pub(crate) fn register(&self, id: u64, shared: &Arc<session_link::SessionLink>) {
        if let Ok(mut m) = self.map.lock() {
            m.insert(id, Arc::downgrade(shared));
        }
    }
    /// The link of `id`, if the session is alive.
    pub(crate) fn get(&self, id: u64) -> Option<Arc<session_link::SessionLink>> {
        self.map.lock().ok()?.get(&id)?.upgrade()
    }
    /// Forgets `id`.
    pub(crate) fn remove(&self, id: u64) {
        if let Ok(mut m) = self.map.lock() {
            m.remove(&id);
        }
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
    pub pens: Arc<PenRegistry>,
    pub fonts: Arc<FontSet>,
    pub font_dir: PathBuf,
    pub device_id: uuid::Uuid,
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
    /// sync engine, which opens the cached catalogue before any network (B6).
    pub(crate) fn start(cfg: CoreConfig) -> Result<Arc<Core>, CoreError> {
        let paths = match &cfg.root {
            Some(root) => Paths::for_tests(root),
            None => Paths::from_env().map_err(CoreError::Paths)?,
        };
        let log = logging::init(&paths.logs_dir()).map_err(CoreError::Io)?;
        let settings = SettingsHandle::start(paths.settings_file());
        let device_id = match settings
            .get_str("device.id")
            .and_then(|s| uuid::Uuid::parse_str(&s).ok())
        {
            Some(id) => id,
            None => {
                let id = uuid::Uuid::new_v4();
                settings.set_str("device.id", &id.hyphenated().to_string());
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
        core.sync.on_store(Box::new(move |_store| {
            if let Some(core) = weak.upgrade() {
                let thumbs = core
                    .sync
                    .account_paths()
                    .map(|p| Arc::new(Thumbnailer::new(p.thumbs, THUMB_BUDGET)));
                core.thumbs.store(thumbs);
            }
        }));
        let starter = Arc::clone(&core);
        let starter_memory_keyring = cfg.memory_keyring;
        core.rt.spawn(async move {
            let secrets: Arc<dyn pl_secrets::store::SecretStore> = if starter_memory_keyring {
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
    /// pool, runtime. Idempotent.
    pub(crate) fn shutdown(&self, budget: Duration) {
        self.sync.shutdown();
        self.settings.flush(budget / 2);
        self.settings.stop(budget / 4);
        self.render.shutdown();
        if let Some(rt) = self.runtime.lock().ok().and_then(|mut r| r.take()) {
            rt.shutdown_timeout(budget / 4);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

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
}
