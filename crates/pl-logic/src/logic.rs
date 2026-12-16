// SPDX-License-Identifier: AGPL-3.0-or-later
//! Behaviour behind the bridge QObjects, as plain Rust: every decision a QObject makes is a
//! function here, so it is tested with `cargo nextest` and benchmarked like any `pub fn`
//! (index "Benchmarks"). Nothing here touches Qt.
use std::sync::Mutex;

use pl_store::settings::Settings;

pub mod canvas;
pub mod device;
pub mod export;
pub mod find;
pub mod library;
pub mod pairing;
pub mod perf;
pub mod session;
pub mod shortcuts;
pub mod textstyle;
pub mod thumbs;

/// A change of the settings ([`SettingsAccess::write`], [`SettingsAccess::write_key`]).
pub type SettingsWrite = Box<dyn FnOnce(&mut Settings) + Send>;

/// Told whether the settings file holds a write ([`SettingsAccess::write_key`]).
pub type SavedFn = Box<dyn FnOnce(bool) + Send>;

/// Settings as `logic` types see them: the app's settings actor in production
/// (pl_bridge's `app_core::settings_actor::SettingsHandle`), [`MemorySettings`] in tests and
/// benches.
/// Getters apply the spec defaults (CA17); writes are fire-and-forget, except a
/// [`write_key`](Self::write_key) that asks whether it was saved.
pub trait SettingsAccess: Send + Sync {
    /// A string setting.
    fn get_str(&self, key: &str) -> Option<String>;
    /// A boolean setting.
    fn get_bool(&self, key: &str) -> Option<bool>;
    /// An integer setting.
    fn get_i64(&self, key: &str) -> Option<i64>;
    /// Stores a string setting.
    fn set_str(&self, key: &str, value: &str);
    /// Stores a boolean setting.
    fn set_bool(&self, key: &str, value: bool);
    /// Stores an integer setting.
    fn set_i64(&self, key: &str, value: i64);
    /// A shortcut override (`Some("")` = explicitly unbound, `None` = default).
    fn shortcut(&self, action: &str) -> Option<String>;
    /// Stores (`Some`) or removes (`None`) a shortcut override.
    fn set_shortcut(&self, action: &str, keys: Option<&str>);
    /// Runs `f` on the current settings, read-only (for helpers that take `&Settings`, e.g.
    /// `pl_device::ssh::info::load_cached`).
    fn read(&self, f: &mut dyn FnMut(&Settings));
    /// Applies `f` to the settings (for helpers that take `&mut Settings`, e.g. `save_cached`, and
    /// for a change of several keys that must land as one). The app's settings drop it, with a
    /// warning, when too many such changes wait; a change of one key goes through
    /// [`write_key`](Self::write_key) or a setter above, which are never dropped for that.
    fn write(&self, f: SettingsWrite);
    /// Applies `f`, which sets `key` and nothing else, as the newest write of `key`: an older one
    /// that still waits is dropped unrun, so however many writes wait, the newest of each key is
    /// kept. `false` when the write was not taken (the settings have stopped, or writes of too
    /// many different keys wait); `f` and `saved` are then dropped.
    ///
    /// With `saved` the settings file is saved at once, not after the usual quiet time:
    /// `saved(true)` once the file holds this write or a newer one of `key`, `saved(false)` when
    /// that save failed (the write still applies, and a later save may store it). `saved` runs on
    /// the settings' thread, or before this returns; it is dropped unanswered when the settings
    /// stop first or too many callers wait.
    fn write_key(&self, key: &str, f: SettingsWrite, saved: Option<SavedFn>) -> bool;
}

/// Settings held in memory: writes are visible at once. For tests and benches.
#[derive(Default)]
pub struct MemorySettings {
    inner: Mutex<Settings>,
}

impl MemorySettings {
    /// Empty settings (every getter returns its spec default).
    pub fn new() -> MemorySettings {
        MemorySettings::default()
    }

    fn with<R>(&self, f: impl FnOnce(&mut Settings) -> R) -> R {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        f(&mut guard)
    }
}

impl SettingsAccess for MemorySettings {
    fn get_str(&self, key: &str) -> Option<String> {
        self.with(|s| s.get_str(key))
    }
    fn get_bool(&self, key: &str) -> Option<bool> {
        self.with(|s| s.get_bool(key))
    }
    fn get_i64(&self, key: &str) -> Option<i64> {
        self.with(|s| s.get_i64(key))
    }
    fn set_str(&self, key: &str, value: &str) {
        self.with(|s| s.set_str(key, value));
    }
    fn set_bool(&self, key: &str, value: bool) {
        self.with(|s| s.set_bool(key, value));
    }
    fn set_i64(&self, key: &str, value: i64) {
        self.with(|s| s.set_i64(key, value));
    }
    fn shortcut(&self, action: &str) -> Option<String> {
        self.with(|s| s.shortcut(action))
    }
    fn set_shortcut(&self, action: &str, keys: Option<&str>) {
        self.with(|s| s.set_shortcut(action, keys));
    }
    fn read(&self, f: &mut dyn FnMut(&Settings)) {
        self.with(|s| f(s))
    }
    fn write(&self, f: SettingsWrite) {
        self.with(|s| f(s))
    }
    /// Applied at once. There is no file: the memory is all a restart of these settings reads, so
    /// the write counts as saved.
    fn write_key(&self, _key: &str, f: SettingsWrite, saved: Option<SavedFn>) -> bool {
        self.with(|s| f(s));
        if let Some(saved) = saved {
            saved(true);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_settings_read_their_own_writes_and_apply_defaults() {
        let s = MemorySettings::new();
        assert_eq!(s.get_i64("sync.interval_min"), Some(5), "A14 default");
        s.set_i64("sync.interval_min", 15);
        assert_eq!(s.get_i64("sync.interval_min"), Some(15));
        s.set_shortcut("find", Some("Ctrl+Shift+F"));
        assert_eq!(s.shortcut("find").as_deref(), Some("Ctrl+Shift+F"));
        let saved = std::sync::Arc::new(Mutex::new(None));
        let told = std::sync::Arc::clone(&saved);
        assert!(s.write_key(
            "ui.theme",
            Box::new(|s| s.set_str("ui.theme", "dark")),
            Some(Box::new(move |ok| *told.lock().unwrap() = Some(ok))),
        ));
        assert_eq!(s.get_str("ui.theme").as_deref(), Some("dark"));
        assert_eq!(*saved.lock().unwrap(), Some(true), "told before it returns");
    }
}
