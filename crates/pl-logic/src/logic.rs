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

/// Settings as `logic` types see them: the app's settings actor in production
/// (pl_bridge's `app_core::settings_actor::SettingsHandle`), [`MemorySettings`] in tests and
/// benches.
/// Getters apply the spec defaults (CA17); writes are fire-and-forget.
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
    /// Applies `f` to the settings (for helpers that take `&mut Settings`, e.g. `save_cached`).
    fn write(&self, f: Box<dyn FnOnce(&mut Settings) + Send>);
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
    fn write(&self, f: Box<dyn FnOnce(&mut Settings) + Send>) {
        self.with(|s| f(s))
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
    }
}
