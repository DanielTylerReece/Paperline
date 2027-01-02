// SPDX-License-Identifier: AGPL-3.0-or-later
//! The settings actor: one thread ("pl-settings") owns `settings.toml` (spec §5.6). Readers take an
//! `arc-swap` snapshot (O(1), any thread); writers enqueue a closure and never wait (a map insert
//! under a lock held for nothing longer). The actor applies it to a copy, publishes the copy, tells
//! listeners, and saves 500 ms after the last change (at once on flush, and for a write that asks
//! whether it was saved). A file that could not be read is never overwritten until the user changes
//! a setting (A14 rule).
//!
//! **What waits is bounded, and the newest write of a key is kept (G29).** A write of one key
//! (`write_key`, and every `set_*`) replaces the one of the same key that still waits, so a burst
//! costs one change per key and its last value is the one stored. The newest write goes behind
//! every update queued before it: whatever the kinds, the last write of a key wins. Refused, with a
//! warning, are only: an update of several keys (`update`, `write`) while `MAX_UPDATES` of them
//! wait, a write of a further key while `MAX_KEYS` different ones wait, and any change once the
//! actor has stopped. `write_key` answers `false` for it, and a refused closure is dropped on its
//! caller's thread (what `WriteTracker::write` watches for).
//!
//! **A failed save** loses nothing while the app runs: the settings stay as they are and are saved
//! again every 500 ms until a save succeeds. `save_error` says so meanwhile.
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use arc_swap::ArcSwap;
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, TrySendError};
use pl_store::settings::Settings;

use crate::logic::{SavedFn, SettingsAccess, SettingsWrite};

/// Quiet time before a save.
pub(crate) const DEBOUNCE: Duration = Duration::from_millis(500);
/// Message id of the notice shown when `settings.toml` could not be read. E8 shows its text (plan
/// wording, OD-E1-1): "Your settings file could not be read. Paperline uses the defaults and leaves
/// the file unchanged until you change a setting; it is then kept as settings.toml.unreadable."
pub(crate) const LOAD_ERROR: &str = "settingsLoadError";
/// Message id of the notice shown while the last save failed. E8 shows "Paperline could not save
/// your settings: <reason>. Your changes apply until you quit." with the reason of `save_reason`.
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

type Update = SettingsWrite;

/// Most updates of several keys that may wait.
const MAX_UPDATES: usize = 256;
/// Most different keys whose newest write may wait.
const MAX_KEYS: usize = 1024;
/// Most callers that may wait for an answer (a barrier, a flush, a saved write).
const MAX_WAITERS: usize = 256;

/// A change that waits for the actor.
struct Step {
    apply: Update,
    /// Whether it arms saving over a file that could not be read: a change does, a value the app
    /// derives itself (the device id) does not (A14 rule).
    arms: bool,
}

/// A caller that waits for the actor; answered once every change queued before it is applied.
enum Waiter {
    /// Saves nothing.
    Barrier(Sender<()>),
    /// After pending changes were saved (or their save failed).
    Flush(Sender<()>),
    /// Like `Flush`, told whether the file holds every applied change.
    Saved(SavedFn),
}

/// What waits for the actor, which takes all of it at once.
#[derive(Default)]
struct Waiting {
    /// The changes, in the order they apply.
    steps: BTreeMap<u64, Step>,
    /// The place in `steps` of the one waiting write of each key.
    keys: HashMap<String, u64>,
    /// The next place in `steps`.
    next: u64,
    waiters: Vec<Waiter>,
    /// `stop` was called: what waits now is the last the actor takes.
    stop: bool,
    /// The actor has taken its last changes: nothing more is accepted.
    closed: bool,
}

impl Waiting {
    /// Why a change (of `key`, or of several keys) cannot be taken now.
    fn refusal(&self, key: Option<&str>) -> Option<&'static str> {
        if self.closed {
            return Some(STOPPED);
        }
        match key {
            Some(key) if self.keys.contains_key(key) => None,
            Some(_) => (self.keys.len() >= MAX_KEYS).then_some("too many different keys wait"),
            None => (self.steps.len() - self.keys.len() >= MAX_UPDATES)
                .then_some("the settings queue is full"),
        }
    }

    /// Queues `step` last, and answers the older write of `key` it replaces. Last, not in the old
    /// one's place: an update queued between the two may set the same key, and the newest wins.
    fn add(&mut self, key: Option<&str>, step: Step) -> Option<Step> {
        let place = self.next;
        self.next += 1;
        self.steps.insert(place, step);
        let key = key?;
        let older = match self.keys.get_mut(key) {
            Some(slot) => std::mem::replace(slot, place),
            None => {
                self.keys.insert(key.to_owned(), place);
                return None;
            }
        };
        self.steps.remove(&older)
    }
}

/// Why a change is refused once the actor is gone.
const STOPPED: &str = "the settings actor has stopped";

struct Shared {
    current: ArcSwap<Settings>,
    waiting: Mutex<Waiting>,
    listeners: Mutex<Vec<Box<dyn Fn() + Send + Sync>>>,
    saves: AtomicU64,
    /// The `save_reason` id while the last save failed; cleared by the next successful save.
    save_failed: Mutex<Option<&'static str>>,
}

/// Handle to the actor; cheap to clone.
#[derive(Clone)]
pub(crate) struct SettingsHandle {
    /// Wakes the actor; one waiting ring covers everything in `Shared::waiting`. The actor ends
    /// when every handle is gone.
    ring: Sender<()>,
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
            waiting: Mutex::new(Waiting::default()),
            listeners: Mutex::new(Vec::new()),
            saves: AtomicU64::new(0),
            save_failed: Mutex::new(None),
        });
        let (ring, rings) = crossbeam_channel::bounded(1);
        let actor = Arc::clone(&shared);
        let may_save = load_error.is_none();
        let thread = std::thread::Builder::new()
            .name("pl-settings".to_owned())
            .spawn(move || run(&rings, &actor, &path, may_save))
            .ok();
        SettingsHandle {
            ring,
            shared,
            load_error,
            thread: Arc::new(Mutex::new(thread)),
        }
    }

    /// The current settings (O(1)).
    pub(crate) fn snapshot(&self) -> Arc<Settings> {
        self.shared.current.load_full()
    }

    /// Applies `f`, a change of several keys, on the actor. Refused with a warning while
    /// `MAX_UPDATES` of them wait; a change of one key goes through `write_key`, which is not.
    pub(crate) fn update(&self, f: impl FnOnce(&mut Settings) + Send + 'static) {
        self.send(None, Box::new(f), true, None);
    }

    /// Applies a value the app derives itself (the device id) like `update`, but without arming a
    /// save over a settings file that could not be read: it is written with the user's first change
    /// (A14 rule). Over a readable (or missing) file it is saved like any update.
    pub(crate) fn seed(&self, f: impl FnOnce(&mut Settings) + Send + 'static) {
        self.send(None, Box::new(f), false, None);
    }

    /// Waits at most `timeout` until every update enqueued before this call is in `snapshot()`;
    /// saves nothing. `false` on timeout or when the actor is gone. Never call it on the actor
    /// thread (an `on_change` listener): it would wait for itself until `timeout`.
    pub(crate) fn barrier(&self, timeout: Duration) -> bool {
        self.ask(Waiter::Barrier, timeout)
    }

    /// Parks the actor inside a change of no setting until the returned sender sends or is
    /// dropped, or `max` has passed, and returns once it is parked: every change queued before is
    /// in `snapshot()`, every change queued after waits. Tests (and the QML seams, G95) make with it
    /// the order of a machine where the actor runs behind its writers. `None` when the change is
    /// refused (the actor stopped, or `MAX_UPDATES` wait) or not taken within `within`; the actor
    /// then goes on at once when it takes it. Never call it on the actor thread.
    #[cfg(any(test, feature = "test-seams"))]
    pub(crate) fn hold(&self, max: Duration, within: Duration) -> Option<Sender<()>> {
        let (parked, taken) = crossbeam_channel::bounded::<()>(1);
        let (release, released) = crossbeam_channel::bounded::<()>(1);
        self.update(move |_| {
            // Taken late, `taken` and `release` are gone: no wait.
            if parked.send(()).is_ok() {
                let _ = released.recv_timeout(max);
            }
        });
        taken.recv_timeout(within).ok()?;
        Some(release)
    }

    /// Queues a change for the actor; `false`, with a warning, when it is refused. Never waits.
    fn send(
        &self,
        key: Option<&str>,
        apply: Update,
        arms: bool,
        mut saved: Option<SavedFn>,
    ) -> bool {
        // What is replaced or refused is dropped after the lock: a closure's captures may run code.
        let mut step = Some(Step { apply, arms });
        let (refused, _replaced) = {
            let mut waiting = lock(&self.shared.waiting);
            match waiting.refusal(key).or_else(|| self.wake()) {
                Some(reason) => (Some(reason), None),
                None => {
                    if waiting.waiters.len() < MAX_WAITERS
                        && let Some(saved) = saved.take()
                    {
                        waiting.waiters.push(Waiter::Saved(saved));
                    }
                    (None, step.take().and_then(|step| waiting.add(key, step)))
                }
            }
        };
        if let Some(reason) = refused {
            tracing::warn!(reason, "settings update dropped");
        }
        refused.is_none()
    }

    /// Wakes the actor, or says that it is gone. Called with `Shared::waiting` locked, before
    /// anything is added to it: the actor looks only once the lock is free, and nothing is left
    /// with an actor that will not look.
    fn wake(&self) -> Option<&'static str> {
        matches!(self.ring.try_send(()), Err(TrySendError::Disconnected(()))).then_some(STOPPED)
    }

    /// Queues a waiter and waits at most `timeout` for its answer; `false` without one.
    fn ask(&self, waiter: impl FnOnce(Sender<()>) -> Waiter, timeout: Duration) -> bool {
        let (reply, done) = crossbeam_channel::bounded(1);
        let asked = {
            let mut waiting = lock(&self.shared.waiting);
            let ok =
                !waiting.closed && waiting.waiters.len() < MAX_WAITERS && self.wake().is_none();
            if ok {
                waiting.waiters.push(waiter(reply));
            }
            ok
        };
        asked && done.recv_timeout(timeout).is_ok()
    }

    /// Calls `f` (on the actor thread) after every applied update.
    pub(crate) fn on_change(&self, f: Box<dyn Fn() + Send + Sync>) {
        lock(&self.shared.listeners).push(f);
    }

    /// Saves pending changes and waits at most `timeout` (shutdown, P23). `true` once the actor has
    /// answered: the changes are saved, or their save failed (`save_error`).
    pub(crate) fn flush(&self, timeout: Duration) -> bool {
        self.ask(Waiter::Flush, timeout)
    }

    /// Stops the actor after it applied and saved everything queued before this call. It waits
    /// without a limit, for that last apply and save (and a save already running): the closures
    /// queued are short, the listeners never block, so only a write the kernel holds (a network
    /// file system that stopped answering) can make it wait long.
    pub(crate) fn stop(&self) {
        {
            let mut waiting = lock(&self.shared.waiting);
            waiting.stop = true;
            let _ = self.wake();
        }
        if let Some(t) = lock(&self.thread).take() {
            let _ = t.join();
        }
    }

    /// The load notice, when `settings.toml` could not be read.
    pub(crate) fn load_error(&self) -> Option<&'static str> {
        self.load_error
    }

    /// The `save_reason` id while the last save failed (listeners hear every change of it); the
    /// notice's message id is `SAVE_ERROR`.
    pub(crate) fn save_error(&self) -> Option<&'static str> {
        *lock(&self.shared.save_failed)
    }

    #[cfg(test)]
    fn saves(&self) -> u64 {
        self.shared.saves.load(Ordering::SeqCst)
    }

    /// Changes that wait for the actor.
    #[cfg(test)]
    fn waiting(&self) -> usize {
        lock(&self.shared.waiting).steps.len()
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn run(rings: &Receiver<()>, shared: &Shared, path: &std::path::Path, mut may_save: bool) {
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
        let gone = if dirty && may_save {
            match rings.recv_timeout(DEBOUNCE) {
                Ok(()) => false,
                Err(RecvTimeoutError::Timeout) => {
                    save(&mut dirty);
                    continue;
                }
                Err(RecvTimeoutError::Disconnected) => true,
            }
        } else {
            rings.recv().is_err()
        };
        let (steps, _keys, waiters, last) = {
            let mut waiting = lock(&shared.waiting);
            waiting.closed = waiting.stop || gone;
            (
                std::mem::take(&mut waiting.steps),
                std::mem::take(&mut waiting.keys),
                std::mem::take(&mut waiting.waiters),
                waiting.closed,
            )
        };
        for step in steps.into_values() {
            apply(shared, step.apply);
            dirty = true;
            may_save |= step.arms;
        }
        let (barriers, savers): (Vec<Waiter>, Vec<Waiter>) = waiters
            .into_iter()
            .partition(|waiter| matches!(waiter, Waiter::Barrier(_)));
        answer(barriers, !dirty);
        if dirty && may_save && (last || !savers.is_empty()) {
            save(&mut dirty);
        }
        answer(savers, !dirty);
        if last {
            return;
        }
    }
}

/// Answers `waiters`; `saved`: the file holds every applied change.
fn answer(waiters: Vec<Waiter>, saved: bool) {
    for waiter in waiters {
        match waiter {
            Waiter::Barrier(reply) | Waiter::Flush(reply) => {
                let _ = reply.send(());
            }
            Waiter::Saved(told) => told(saved),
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
        self.write_key(key, Box::new(move |s| s.set_str(&k, &v)), None);
    }
    fn set_bool(&self, key: &str, value: bool) {
        let k = key.to_owned();
        self.write_key(key, Box::new(move |s| s.set_bool(&k, value)), None);
    }
    fn set_i64(&self, key: &str, value: i64) {
        let k = key.to_owned();
        self.write_key(key, Box::new(move |s| s.set_i64(&k, value)), None);
    }
    fn shortcut(&self, action: &str) -> Option<String> {
        self.snapshot().shortcut(action)
    }
    fn set_shortcut(&self, action: &str, keys: Option<&str>) {
        let (a, k) = (action.to_owned(), keys.map(str::to_owned));
        self.write_key(
            &format!("shortcuts.{action}"),
            Box::new(move |s| s.set_shortcut(&a, k.as_deref())),
            None,
        );
    }
    fn read(&self, f: &mut dyn FnMut(&Settings)) {
        f(&self.snapshot())
    }
    fn write(&self, f: SettingsWrite) {
        self.update(f)
    }
    fn write_key(&self, key: &str, f: SettingsWrite, saved: Option<SavedFn>) -> bool {
        self.send(Some(key), f, true, saved)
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
        h.stop();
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
        h.stop();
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
        h.stop();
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
        h.stop();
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
        h.stop();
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
        h.stop();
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
        h.stop();
        assert!(
            !h.barrier(Duration::from_millis(100)),
            "a stopped actor answers no barrier"
        );
    }

    const WAIT: Duration = Duration::from_secs(5);

    /// Holds the actor inside an update (`SettingsHandle::hold`) until the returned sender sends or
    /// drops; returns once it is held, with nothing else waiting.
    fn park(h: &SettingsHandle) -> Sender<()> {
        h.hold(Duration::from_secs(20), WAIT)
            .expect("the actor is held")
    }

    /// G95: a hold keeps every later change waiting until it is let go; what came before is in.
    #[test]
    fn a_hold_keeps_later_changes_waiting_until_it_is_let_go() {
        let dir = tempfile::tempdir().unwrap();
        let h = SettingsHandle::start(dir.path().join("settings.toml"));
        h.set_str("ui.theme", "dark");
        let release = h.hold(Duration::from_secs(20), WAIT).expect("held");
        assert_eq!(
            h.get_str("ui.theme").as_deref(),
            Some("dark"),
            "queued before: in"
        );
        h.set_str("ui.theme", "light");
        assert!(
            !h.barrier(Duration::from_millis(200)),
            "held: the change waits"
        );
        assert_eq!(h.get_str("ui.theme").as_deref(), Some("dark"));
        drop(release);
        assert!(h.barrier(WAIT));
        assert_eq!(h.get_str("ui.theme").as_deref(), Some("light"));
        h.stop();
    }

    /// G95: a hold nobody lets go ends by itself at its limit (a test that failed while holding).
    #[test]
    fn a_hold_lets_the_actor_go_on_by_itself_at_its_limit() {
        let dir = tempfile::tempdir().unwrap();
        let h = SettingsHandle::start(dir.path().join("settings.toml"));
        let limit = Duration::from_millis(300);
        let start = Instant::now();
        let release = h.hold(limit, WAIT).expect("held");
        h.set_str("ui.theme", "dark");
        assert!(h.barrier(WAIT), "the actor went on, the release still kept");
        assert!(start.elapsed() >= limit, "not before the limit");
        assert_eq!(h.get_str("ui.theme").as_deref(), Some("dark"));
        drop(release);
        h.stop();
    }

    /// G95: a hold the actor takes after its caller stopped waiting parks nothing.
    #[test]
    fn a_hold_taken_too_late_does_not_park_the_actor() {
        let dir = tempfile::tempdir().unwrap();
        let h = SettingsHandle::start(dir.path().join("settings.toml"));
        let busy = park(&h);
        assert!(
            h.hold(Duration::from_secs(20), Duration::from_millis(100))
                .is_none(),
            "the actor is busy: not taken in time"
        );
        h.set_str("ui.theme", "dark");
        busy.send(()).unwrap();
        assert!(
            h.barrier(WAIT),
            "the late hold went on at once, not after its 20 s"
        );
        assert_eq!(h.get_str("ui.theme").as_deref(), Some("dark"));
        h.stop();
    }

    /// G95: a refused hold answers at once, without waiting for its `within`.
    #[test]
    fn a_refused_hold_answers_none_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let h = SettingsHandle::start(dir.path().join("settings.toml"));
        let busy = park(&h);
        for _ in 0..MAX_UPDATES {
            h.update(|_| {});
        }
        let start = Instant::now();
        assert!(
            h.hold(Duration::from_secs(20), WAIT).is_none(),
            "the update queue is full"
        );
        assert!(start.elapsed() < WAIT, "refused, not timed out");
        busy.send(()).unwrap();
        assert!(h.barrier(WAIT));
        h.stop();
        let start = Instant::now();
        assert!(
            h.hold(Duration::from_secs(20), WAIT).is_none(),
            "the actor stopped"
        );
        assert!(start.elapsed() < WAIT, "refused, not timed out");
    }

    /// What settings.toml holds for `key`.
    fn on_disk(path: &std::path::Path, key: &str) -> Option<String> {
        Settings::load(path).unwrap().get_str(key)
    }

    const PANELS: [&str; 2] = [
        "window.11111111-2222-4333-8444-555555555555.tray",
        "window.11111111-2222-4333-8444-555555555555.inspector",
    ];

    /// One turn of the focus shortcut as `EditorWindow.setPanels` saves it: both panel states.
    fn toggle(h: &SettingsHandle, focus: bool) {
        let (tray, inspector) = if focus {
            ("rail", "strip")
        } else {
            ("tray", "open")
        };
        h.set_str(PANELS[0], tray);
        h.set_str(PANELS[1], inspector);
    }

    /// E14 review R2-1: the shortcut held down while the settings are busy (a slow disk). The last
    /// state is the one stored, and what waits stays at one change per key.
    #[test]
    fn a_burst_of_panel_toggles_leaves_the_last_state_persisted() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.toml");
        let h = SettingsHandle::start(path.clone());
        let release = park(&h);
        let mut most = 0;
        for turn in 0..2_001 {
            toggle(&h, turn % 2 == 0);
            most = most.max(h.waiting());
        }
        release.send(()).unwrap();
        assert!(h.flush(WAIT));
        assert_eq!(h.get_str(PANELS[0]).as_deref(), Some("rail"));
        assert_eq!(on_disk(&path, PANELS[0]).as_deref(), Some("rail"));
        assert_eq!(on_disk(&path, PANELS[1]).as_deref(), Some("strip"));
        assert_eq!(most, PANELS.len(), "one change per key waits");
        // The same against an actor that keeps up, or not, as the machine has it.
        for turn in 0..2_000 {
            toggle(&h, turn % 2 == 0);
        }
        assert!(h.flush(WAIT));
        assert_eq!(on_disk(&path, PANELS[0]).as_deref(), Some("tray"));
        assert_eq!(on_disk(&path, PANELS[1]).as_deref(), Some("open"));
        h.stop();
    }

    #[test]
    fn a_keyed_write_is_taken_while_the_update_queue_is_full() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.toml");
        let h = SettingsHandle::start(path.clone());
        let release = park(&h);
        for _ in 0..1_000 {
            h.update(|_| {});
        }
        h.set_str("ui.theme", "dark");
        h.set_bool("sync.at_startup", false);
        h.set_i64("library.grid_zoom", 140);
        h.set_shortcut("find", Some("Ctrl+Shift+F"));
        release.send(()).unwrap();
        assert!(h.flush(WAIT));
        assert_eq!(h.get_str("ui.theme").as_deref(), Some("dark"));
        assert_eq!(h.get_bool("sync.at_startup"), Some(false));
        assert_eq!(h.get_i64("library.grid_zoom"), Some(140));
        assert_eq!(h.shortcut("find").as_deref(), Some("Ctrl+Shift+F"));
        assert_eq!(on_disk(&path, "ui.theme").as_deref(), Some("dark"));
        h.stop();
    }

    /// Changes of several keys keep their place in the order: the newest write of a key wins,
    /// whichever kind it is.
    #[test]
    fn the_newest_write_wins_across_keyed_writes_and_updates() {
        let dir = tempfile::tempdir().unwrap();
        let h = SettingsHandle::start(dir.path().join("settings.toml"));
        let release = park(&h);
        h.set_str("ui.theme", "dark");
        h.update(|s| s.set_str("ui.theme", "light"));
        h.set_str("library.layout", "list");
        h.update(|s| s.set_str("library.layout", "grid"));
        h.set_str("ui.theme", "dark");
        release.send(()).unwrap();
        assert!(h.barrier(WAIT));
        assert_eq!(
            h.get_str("ui.theme").as_deref(),
            Some("dark"),
            "written again after the update"
        );
        assert_eq!(
            h.get_str("library.layout").as_deref(),
            Some("grid"),
            "the update came last"
        );
        h.stop();
    }

    #[test]
    fn writes_of_too_many_different_keys_are_refused_not_dropped_in_silence() {
        let dir = tempfile::tempdir().unwrap();
        let h = SettingsHandle::start(dir.path().join("settings.toml"));
        let release = park(&h);
        let put = |key: &str, value: i64| {
            let k = key.to_owned();
            h.write_key(key, Box::new(move |s| s.set_i64(&k, value)), None)
        };
        for n in 0..MAX_KEYS {
            assert!(put(&format!("bound.k{n}"), 1), "key {n}");
        }
        assert!(!put("bound.one_more", 1), "refused, and the caller is told");
        assert!(put("bound.k0", 2), "a key that waits already is taken");
        assert_eq!(h.waiting(), MAX_KEYS);
        release.send(()).unwrap();
        assert!(h.barrier(WAIT));
        assert_eq!(h.get_i64("bound.k0"), Some(2));
        assert_eq!(h.get_i64("bound.one_more"), None);
        assert!(put("bound.one_more", 3), "taken once the queue has drained");
        assert!(h.barrier(WAIT));
        assert_eq!(h.get_i64("bound.one_more"), Some(3));
        h.stop();
    }

    /// Writes `theme` and returns where its saved answer arrives.
    fn saved_theme(h: &SettingsHandle, theme: &'static str) -> Receiver<bool> {
        let (tx, rx) = crossbeam_channel::bounded(1);
        assert!(h.write_key(
            "ui.theme",
            Box::new(move |s| s.set_str("ui.theme", theme)),
            Some(Box::new(move |saved| {
                let _ = tx.send(saved);
            })),
        ));
        rx
    }

    #[test]
    fn a_saved_answer_comes_once_the_file_holds_the_write() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.toml");
        let h = SettingsHandle::start(path.clone());
        assert_eq!(saved_theme(&h, "dark").recv_timeout(WAIT), Ok(true));
        assert_eq!(
            on_disk(&path, "ui.theme").as_deref(),
            Some("dark"),
            "in the file when the answer comes"
        );
        // Both callers hear it when a newer write of the key replaced the first one.
        let release = park(&h);
        let first = saved_theme(&h, "light");
        let second = saved_theme(&h, "system");
        release.send(()).unwrap();
        assert_eq!(second.recv_timeout(WAIT), Ok(true));
        assert_eq!(first.recv_timeout(WAIT), Ok(true));
        assert_eq!(on_disk(&path, "ui.theme").as_deref(), Some("system"));
        h.stop();
    }

    #[test]
    fn a_saved_answer_says_when_the_save_failed() {
        let dir = tempfile::tempdir().unwrap();
        // A regular file where the settings folder should be: the save fails even as root (CI).
        let blocker = dir.path().join("config");
        std::fs::write(&blocker, b"").unwrap();
        let path = blocker.join("settings.toml");
        let h = SettingsHandle::start(path.clone());
        assert_eq!(saved_theme(&h, "dark").recv_timeout(WAIT), Ok(false));
        assert_eq!(h.get_str("ui.theme").as_deref(), Some("dark"), "applied");
        std::fs::remove_file(&blocker).unwrap();
        std::fs::create_dir(&blocker).unwrap();
        assert_eq!(saved_theme(&h, "dark").recv_timeout(WAIT), Ok(true));
        assert_eq!(on_disk(&path, "ui.theme").as_deref(), Some("dark"));
        h.stop();
    }

    #[test]
    fn a_stopped_actor_refuses_a_write_and_drops_its_answer() {
        let dir = tempfile::tempdir().unwrap();
        let h = SettingsHandle::start(dir.path().join("settings.toml"));
        h.stop();
        let (tx, rx) = crossbeam_channel::bounded::<bool>(1);
        assert!(!h.write_key(
            "ui.theme",
            Box::new(|s| s.set_str("ui.theme", "dark")),
            Some(Box::new(move |saved| {
                let _ = tx.send(saved);
            })),
        ));
        assert!(rx.recv_timeout(WAIT).is_err(), "dropped, never `true`");
        assert!(!h.flush(Duration::from_millis(100)));
    }

    #[test]
    fn the_actor_saves_and_ends_when_its_last_handle_goes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.toml");
        let h = SettingsHandle::start(path.clone());
        let thread = lock(&h.thread).take().unwrap();
        h.set_str("ui.theme", "dark");
        drop(h);
        thread.join().unwrap();
        assert_eq!(on_disk(&path, "ui.theme").as_deref(), Some("dark"));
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
        h.stop();
    }
}
