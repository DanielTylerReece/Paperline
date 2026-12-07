// SPDX-License-Identifier: AGPL-3.0-or-later
//! The settings actor: one thread ("pl-settings") owns `settings.toml` (spec §5.6). Readers take an
//! `arc-swap` snapshot (O(1), any thread); writers enqueue a closure (O(1)). The actor applies it to
//! a copy, publishes the copy, tells listeners, and saves 500 ms after the last change (and on
//! flush). A file that could not be read is never overwritten until the user changes a setting
//! (A14 rule).
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use arc_swap::ArcSwap;
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, TrySendError};
use pl_store::settings::Settings;

use crate::logic::SettingsAccess;

/// Quiet time before a save.
pub(crate) const DEBOUNCE: Duration = Duration::from_millis(500);
/// Message id of the notice shown when `settings.toml` could not be read. E8 shows its text (plan
/// wording, OD-E1-1): "Your settings file could not be read. Paperline uses the defaults and leaves
/// the file unchanged until you change a setting; it is then kept as settings.toml.unreadable."
pub(crate) const LOAD_ERROR: &str = "settingsLoadError";
/// Message id of the notice shown while the last save failed. E8 shows "Paperline could not save
/// your settings: <reason>. Your changes apply until you quit." with the reason of `save_reason`.
#[allow(dead_code, reason = "SettingsModel.saveError (Task E3)")]
pub(crate) const SAVE_ERROR: &str = "settingsSaveError";

/// Why a save failed, as a reason id E8 turns into translatable text: `tooLarge` (A14 refuses a
/// file over 1 MiB), `tooManyCopies` (a 101st `.unreadable` copy), `diskFull`, `notWritable` (any
/// other I/O error: no hard links, a read-only or missing folder), `failed` (anything else). The two
/// `Corrupt` texts are A14's (`pl-store` settings.rs), verified verbatim against the merged code (2026-12-06).
pub(crate) fn save_reason(error: &pl_store::error::StoreError) -> &'static str {
    use pl_store::error::StoreError;
    match error {
        StoreError::Corrupt("settings would be larger than 1 MiB") => "tooLarge",
        StoreError::Corrupt("too many unreadable settings files are kept") => "tooManyCopies",
        StoreError::Io(e) if e.kind() == std::io::ErrorKind::StorageFull => "diskFull",
        StoreError::Io(_) => "notWritable",
        _ => "failed",
    }
}

type Update = Box<dyn FnOnce(&mut Settings) + Send>;

enum Cmd {
    /// A change: applied, saved after `DEBOUNCE`, and it arms saving over an unreadable file.
    Update(Update),
    /// A value the app derives itself (the device id): applied and saved with the next save, but it
    /// never arms saving, so an unreadable file is left alone until the user changes a setting.
    Seed(Update),
    /// Saves pending changes, then answers.
    Flush(Sender<()>),
    /// Answers once every earlier command was applied; saves nothing.
    Barrier(Sender<()>),
    Stop,
}

struct Shared {
    current: ArcSwap<Settings>,
    listeners: Mutex<Vec<Box<dyn Fn() + Send + Sync>>>,
    saves: AtomicU64,
    /// The `save_reason` id while the last save failed; cleared by the next successful save.
    save_failed: Mutex<Option<&'static str>>,
}

/// Handle to the actor; cheap to clone.
#[derive(Clone)]
pub(crate) struct SettingsHandle {
    tx: Sender<Cmd>,
    shared: Arc<Shared>,
    load_error: Option<&'static str>,
    thread: Arc<Mutex<Option<JoinHandle<()>>>>,
}

impl SettingsHandle {
    /// Loads `path` on the calling thread (startup; the file is small) and starts the actor.
    pub(crate) fn start(path: PathBuf) -> SettingsHandle {
        let (settings, load_error) = match Settings::load(&path) {
            Ok(s) => (s, None),
            Err(error) => {
                tracing::warn!(%error, "settings file could not be read; defaults in use");
                (Settings::default(), Some(LOAD_ERROR))
            }
        };
        let shared = Arc::new(Shared {
            current: ArcSwap::from_pointee(settings),
            listeners: Mutex::new(Vec::new()),
            saves: AtomicU64::new(0),
            save_failed: Mutex::new(None),
        });
        let (tx, rx) = crossbeam_channel::bounded(256);
        let actor = Arc::clone(&shared);
        let may_save = load_error.is_none();
        let thread = std::thread::Builder::new()
            .name("pl-settings".to_owned())
            .spawn(move || run(&rx, &actor, &path, may_save))
            .ok();
        SettingsHandle {
            tx,
            shared,
            load_error,
            thread: Arc::new(Mutex::new(thread)),
        }
    }

    /// The current settings (O(1)).
    pub(crate) fn snapshot(&self) -> Arc<Settings> {
        self.shared.current.load_full()
    }

    /// Applies `f` on the actor (O(1) here). A full queue drops the update with a warning.
    pub(crate) fn update(&self, f: impl FnOnce(&mut Settings) + Send + 'static) {
        self.send(Cmd::Update(Box::new(f)));
    }

    /// Applies a value the app derives itself (the device id) like `update`, but without arming a
    /// save over a settings file that could not be read: it is written with the user's first change
    /// (A14 rule). Over a readable (or missing) file it is saved like any update.
    pub(crate) fn seed(&self, f: impl FnOnce(&mut Settings) + Send + 'static) {
        self.send(Cmd::Seed(Box::new(f)));
    }

    /// Waits at most `timeout` until every update enqueued before this call is in `snapshot()`;
    /// saves nothing. `false` on timeout or when the actor is gone. Never call it on the actor
    /// thread (an `on_change` listener): it would wait for itself until `timeout`.
    pub(crate) fn barrier(&self, timeout: Duration) -> bool {
        let (reply, done) = crossbeam_channel::bounded(1);
        self.tx.send_timeout(Cmd::Barrier(reply), timeout).is_ok()
            && done.recv_timeout(timeout).is_ok()
    }

    fn send(&self, cmd: Cmd) {
        match self.tx.try_send(cmd) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => {
                tracing::warn!("settings update dropped: the settings queue is full")
            }
            Err(TrySendError::Disconnected(_)) => {
                tracing::warn!("settings update dropped: the settings actor has stopped")
            }
        }
    }

    /// Calls `f` (on the actor thread) after every applied update.
    #[allow(
        dead_code,
        reason = "SettingsModel and SyncStatus listen (Tasks E3, E4)"
    )]
    pub(crate) fn on_change(&self, f: Box<dyn Fn() + Send + Sync>) {
        lock(&self.shared.listeners).push(f);
    }

    /// Saves pending changes and waits at most `timeout` (shutdown, P23). `true` when saved or clean.
    pub(crate) fn flush(&self, timeout: Duration) -> bool {
        let (reply, done) = crossbeam_channel::bounded(1);
        self.tx.send_timeout(Cmd::Flush(reply), timeout).is_ok()
            && done.recv_timeout(timeout).is_ok()
    }

    /// Stops the actor after a final save.
    pub(crate) fn stop(&self, timeout: Duration) {
        let _ = self.tx.send_timeout(Cmd::Stop, timeout);
        if let Some(t) = lock(&self.thread).take() {
            let _ = t.join();
        }
    }

    /// The load notice, when `settings.toml` could not be read.
    #[allow(dead_code, reason = "SettingsModel.loadError (Task E3)")]
    pub(crate) fn load_error(&self) -> Option<&'static str> {
        self.load_error
    }

    /// The `save_reason` id while the last save failed (listeners hear every change of it); the
    /// notice's message id is `SAVE_ERROR`.
    #[allow(dead_code, reason = "SettingsModel.saveErrorReason (Task E3)")]
    pub(crate) fn save_error(&self) -> Option<&'static str> {
        *lock(&self.shared.save_failed)
    }

    #[cfg(test)]
    fn saves(&self) -> u64 {
        self.shared.saves.load(Ordering::SeqCst)
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn run(rx: &Receiver<Cmd>, shared: &Shared, path: &std::path::Path, mut may_save: bool) {
    let mut dirty = false;
    let save = |dirty: &mut bool| {
        let failed = match shared.current.load().save(path) {
            Ok(()) => {
                shared.saves.fetch_add(1, Ordering::SeqCst);
                *dirty = false;
                None
            }
            Err(error) => Some(save_reason(&error)),
        };
        let changed = std::mem::replace(&mut *lock(&shared.save_failed), failed) != failed;
        if changed {
            // A failed save stays dirty and is retried every DEBOUNCE; log only when the outcome changes, so a
            // lasting failure (a full disk) does not fill the log with the same line.
            match failed {
                Some(reason) => tracing::warn!(reason, "settings could not be saved"),
                None => tracing::info!("settings saved again"),
            }
            for listener in lock(&shared.listeners).iter() {
                listener();
            }
        }
    };
    loop {
        // Waits with a timeout only while a save is due; otherwise it blocks (no idle wake-ups, P22).
        let cmd = if dirty && may_save {
            match rx.recv_timeout(DEBOUNCE) {
                Ok(cmd) => cmd,
                Err(RecvTimeoutError::Timeout) => {
                    if may_save {
                        save(&mut dirty);
                    }
                    continue;
                }
                Err(RecvTimeoutError::Disconnected) => Cmd::Stop,
            }
        } else {
            rx.recv().unwrap_or(Cmd::Stop)
        };
        match cmd {
            Cmd::Update(f) => {
                apply(shared, f);
                dirty = true;
                may_save = true;
            }
            Cmd::Seed(f) => {
                apply(shared, f);
                dirty = true;
            }
            Cmd::Barrier(reply) => {
                let _ = reply.send(());
            }
            Cmd::Flush(reply) => {
                if dirty && may_save {
                    save(&mut dirty);
                }
                let _ = reply.send(());
            }
            Cmd::Stop => {
                if dirty && may_save {
                    save(&mut dirty);
                }
                return;
            }
        }
    }
}

/// Applies `f` to a copy of the current settings, publishes it and tells the listeners.
fn apply(shared: &Shared, f: Update) {
    let mut next = Settings::clone(&shared.current.load());
    f(&mut next);
    shared.current.store(Arc::new(next));
    for listener in lock(&shared.listeners).iter() {
        listener();
    }
}

impl SettingsAccess for SettingsHandle {
    fn get_str(&self, key: &str) -> Option<String> {
        self.snapshot().get_str(key)
    }
    fn get_bool(&self, key: &str) -> Option<bool> {
        self.snapshot().get_bool(key)
    }
    fn get_i64(&self, key: &str) -> Option<i64> {
        self.snapshot().get_i64(key)
    }
    fn set_str(&self, key: &str, value: &str) {
        let (k, v) = (key.to_owned(), value.to_owned());
        self.update(move |s| s.set_str(&k, &v));
    }
    fn set_bool(&self, key: &str, value: bool) {
        let k = key.to_owned();
        self.update(move |s| s.set_bool(&k, value));
    }
    fn set_i64(&self, key: &str, value: i64) {
        let k = key.to_owned();
        self.update(move |s| s.set_i64(&k, value));
    }
    fn shortcut(&self, action: &str) -> Option<String> {
        self.snapshot().shortcut(action)
    }
    fn set_shortcut(&self, action: &str, keys: Option<&str>) {
        let (a, k) = (action.to_owned(), keys.map(str::to_owned));
        self.update(move |s| s.set_shortcut(&a, k.as_deref()));
    }
    fn read(&self, f: &mut dyn FnMut(&Settings)) {
        f(&self.snapshot())
    }
    fn write(&self, f: Box<dyn FnOnce(&mut Settings) + Send>) {
        self.update(f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::time::Instant;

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

    #[test]
    fn a_write_reaches_the_snapshot_then_the_file_on_flush() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.toml");
        let h = SettingsHandle::start(path.clone());
        h.set_i64("sync.interval_min", 15);
        wait_until(|| h.get_i64("sync.interval_min") == Some(15));
        assert!(h.flush(Duration::from_secs(2)));
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .contains("interval_min = 15")
        );
        h.stop(Duration::from_secs(2));
    }

    #[test]
    fn a_burst_of_updates_is_saved_once() {
        let dir = tempfile::tempdir().unwrap();
        let h = SettingsHandle::start(dir.path().join("settings.toml"));
        for i in 0..100 {
            h.set_i64("library.grid_zoom", 100 + i);
        }
        assert!(h.flush(Duration::from_secs(2)));
        assert_eq!(h.saves(), 1);
        assert_eq!(h.get_i64("library.grid_zoom"), Some(199));
        h.stop(Duration::from_secs(2));
    }

    #[test]
    fn an_unreadable_file_is_kept_until_the_user_changes_a_setting() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.toml");
        std::fs::write(&path, b"not [[[ toml").unwrap();
        let h = SettingsHandle::start(path.clone());
        assert_eq!(h.load_error(), Some(LOAD_ERROR));
        assert!(h.flush(Duration::from_secs(2)));
        assert_eq!(std::fs::read(&path).unwrap(), b"not [[[ toml");
        h.set_str("ui.theme", "dark");
        wait_until(|| h.get_str("ui.theme").as_deref() == Some("dark"));
        assert!(h.flush(Duration::from_secs(2)));
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .contains("theme = \"dark\"")
        );
        h.stop(Duration::from_secs(2));
    }

    #[test]
    fn a_failed_save_is_reported_until_a_save_succeeds() {
        let dir = tempfile::tempdir().unwrap();
        // A regular file where the settings folder should be: the save fails even as root (CI).
        let blocker = dir.path().join("config");
        std::fs::write(&blocker, b"").unwrap();
        let h = SettingsHandle::start(blocker.join("settings.toml"));
        assert_eq!(h.save_error(), None);
        h.set_str("ui.theme", "dark");
        assert!(h.flush(Duration::from_secs(2)));
        assert_eq!(h.save_error(), Some("notWritable"));
        std::fs::remove_file(&blocker).unwrap();
        std::fs::create_dir(&blocker).unwrap();
        h.set_str("ui.theme", "light");
        assert!(h.flush(Duration::from_secs(2)));
        assert_eq!(h.save_error(), None, "a successful save clears it");
        h.stop(Duration::from_secs(2));
    }

    #[test]
    fn save_failures_map_to_reason_ids() {
        use pl_store::error::StoreError;
        assert_eq!(
            save_reason(&StoreError::Corrupt("settings would be larger than 1 MiB")),
            "tooLarge"
        );
        assert_eq!(
            save_reason(&StoreError::Corrupt(
                "too many unreadable settings files are kept"
            )),
            "tooManyCopies"
        );
        assert_eq!(
            save_reason(&StoreError::Io(std::io::ErrorKind::StorageFull.into())),
            "diskFull"
        );
        assert_eq!(
            save_reason(&StoreError::Io(std::io::ErrorKind::PermissionDenied.into())),
            "notWritable"
        );
        assert_eq!(save_reason(&StoreError::HashMismatch), "failed");
    }

    #[test]
    fn a_seed_over_an_unreadable_file_waits_for_the_users_first_change() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.toml");
        std::fs::write(&path, b"not [[[ toml").unwrap();
        let h = SettingsHandle::start(path.clone());
        h.seed(|s| s.set_str("device.id", "11111111-2222-4333-8444-555555555555"));
        assert!(h.barrier(Duration::from_secs(2)));
        assert!(
            h.get_str("device.id").is_some(),
            "a seed is visible at once"
        );
        assert!(h.flush(Duration::from_secs(2)));
        std::thread::sleep(DEBOUNCE * 2);
        assert_eq!(
            std::fs::read(&path).unwrap(),
            b"not [[[ toml",
            "a seed never arms a save"
        );
        assert_eq!(h.saves(), 0);
        h.set_str("ui.theme", "dark");
        assert!(h.flush(Duration::from_secs(2)));
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(
            saved.contains("theme = \"dark\"")
                && saved.contains("11111111-2222-4333-8444-555555555555"),
            "the seed is saved with the first change"
        );
        h.stop(Duration::from_secs(2));
    }

    #[test]
    fn a_seed_over_a_readable_file_is_saved_like_an_update() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.toml");
        let h = SettingsHandle::start(path.clone());
        h.seed(|s| s.set_str("device.id", "11111111-2222-4333-8444-555555555555"));
        assert!(h.flush(Duration::from_secs(2)));
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .contains("11111111-2222-4333-8444-555555555555")
        );
        h.stop(Duration::from_secs(2));
    }

    #[test]
    fn a_barrier_sees_every_earlier_write_and_saves_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.toml");
        let h = SettingsHandle::start(path.clone());
        for i in 0..200 {
            h.set_i64("library.grid_zoom", 100 + i);
            assert!(h.barrier(Duration::from_secs(2)));
            assert_eq!(
                h.get_i64("library.grid_zoom"),
                Some(100 + i),
                "no wait between the write and the read"
            );
        }
        assert_eq!(h.saves(), 0, "a barrier does not save");
        assert!(!path.exists());
        h.stop(Duration::from_secs(2));
        assert!(
            !h.barrier(Duration::from_millis(100)),
            "a stopped actor answers no barrier"
        );
    }

    #[test]
    fn listeners_hear_every_applied_update() {
        let dir = tempfile::tempdir().unwrap();
        let h = SettingsHandle::start(dir.path().join("settings.toml"));
        let heard = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&heard);
        h.on_change(Box::new(move || {
            seen.fetch_add(1, Ordering::SeqCst);
        }));
        h.set_bool("sync.at_startup", false);
        h.set_bool("ui.reopen_windows", false);
        wait_until(|| heard.load(Ordering::SeqCst) == 2);
        h.stop(Duration::from_secs(2));
    }
}
