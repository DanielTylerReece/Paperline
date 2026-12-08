// SPDX-License-Identifier: AGPL-3.0-or-later
//! `SettingsModel` (contract C7 + CR-E1-5): the Settings screen's values, the settings-file notices
//! and the shortcut table. Thin shell over `logic::shortcuts` and the settings actor (Task E3).
//!
//! Writes are optimistic: `set`, `setShortcut` and `resetShortcuts` change the property or the
//! shortcut cache at once and enqueue the write on the settings actor. `drain_gui` refreshes from
//! the actor's snapshot only once every write of this object is in it (`WriteTracker`), so a
//! refresh never shows an older value between a write and the actor applying it.
use core::pin::Pin;
use std::collections::HashMap;

use cxx_qt::{CxxQtType, Threading};
use cxx_qt_lib::{QMetaTypeType, QString, QStringList, QVariant};
use pl_store::settings::Settings;

use crate::app_core::settings_actor::{SAVE_ERROR, SettingsHandle};
use crate::app_core::{self, seams};
use crate::logic::SettingsAccess;
use crate::logic::shortcuts::{
    self, ACTIONS, Action, MAX_KEYS_LEN, MAX_SETTING_BYTES, Registry, SettingValue, WriteTracker,
};
use crate::notify::GuiNotifier;

// The parent type of the constructor below (cxx-qt declares it in the bridge; its constructor
// declaration is expanded in this module).
use qobject::QObject;

#[cxx_qt::bridge]
pub mod qobject {
    unsafe extern "C++" {
        include!("cxx-qt-lib/qstring.h");
        /// Qt's string type.
        type QString = cxx_qt_lib::QString;
        include!("cxx-qt-lib/qstringlist.h");
        /// Qt's string list.
        type QStringList = cxx_qt_lib::QStringList;
        include!("cxx-qt-lib/qvariant.h");
        /// Qt's variant.
        type QVariant = cxx_qt_lib::QVariant;
    }

    unsafe extern "C++Qt" {
        include!("paperline/instance_singleton.h");
        /// `paperline::bridge::SettingsModelBase`: a QObject with Q_OBJECT, derived from
        /// `paperline::InstanceSingleton<SettingsModel>`.
        #[qobject]
        #[namespace = "paperline::bridge"]
        type SettingsModelBase;
    }

    #[namespace = "paperline::bridge"]
    extern "RustQt" {
        #[qobject]
        #[qml_element]
        #[qml_singleton]
        #[base = SettingsModelBase]
        #[qproperty(QString, theme, READ, NOTIFY)]
        #[qproperty(QString, language, READ, NOTIFY)]
        #[qproperty(i32, sync_interval_min, cxx_name = "syncIntervalMin", READ, NOTIFY)]
        #[qproperty(bool, sync_at_startup, cxx_name = "syncAtStartup", READ, NOTIFY)]
        #[qproperty(QString, tablet_address, cxx_name = "tabletAddress", READ, NOTIFY)]
        #[qproperty(QString, backup_dir, cxx_name = "backupDir", READ, NOTIFY)]
        #[qproperty(QString, page_size, cxx_name = "pageSize", READ, NOTIFY)]
        #[qproperty(bool, reopen_windows, cxx_name = "reopenWindows", READ, NOTIFY)]
        // Message ids (CA47): `loadError` is `settingsLoadError` or "", `saveError` is
        // `settingsSaveError` or "", `saveErrorReason` the `save_reason` id; E8 shows the texts.
        #[qproperty(QString, load_error, cxx_name = "loadError", READ, NOTIFY)]
        #[qproperty(QString, save_error, cxx_name = "saveError", READ, NOTIFY)]
        #[qproperty(QString, save_error_reason, cxx_name = "saveErrorReason", READ, NOTIFY)]
        type SettingsModel = super::SettingsModelRust;

        /// Writes one setting (`key` as in `settings.toml`).
        #[qinvokable]
        fn set(self: Pin<&mut SettingsModel>, key: &QString, value: &QVariant);
        /// The key sequence bound to `action` ("" when unbound).
        #[qinvokable]
        fn shortcut(self: &SettingsModel, action: &QString) -> QString;
        /// Binds `keys` to `action`; answers "" or the message id of a refusal.
        #[qinvokable]
        #[cxx_name = "setShortcut"]
        fn set_shortcut(self: Pin<&mut SettingsModel>, action: &QString, keys: &QString)
        -> QString;
        /// Restores every default binding.
        #[qinvokable]
        #[cxx_name = "resetShortcuts"]
        fn reset_shortcuts(self: Pin<&mut SettingsModel>);
        /// Every action id, in display order.
        #[qinvokable]
        fn actions(self: &SettingsModel) -> QStringList;
        /// The label id of `action`.
        #[qinvokable]
        #[cxx_name = "actionLabel"]
        fn action_label(self: &SettingsModel, action: &QString) -> QString;
        /// Where `action` applies (library, editor or both).
        #[qinvokable]
        #[cxx_name = "actionScope"]
        fn action_scope(self: &SettingsModel, action: &QString) -> QString;
        /// Every key sequence of `action` (for `Shortcut.sequences`).
        #[qinvokable]
        #[cxx_name = "shortcutSequences"]
        fn shortcut_sequences(self: &SettingsModel, action: &QString) -> QStringList;
        /// Whether `action` must stay inert while a text field has focus.
        #[qinvokable]
        #[cxx_name = "requiresNoTextFocus"]
        fn requires_no_text_focus(self: &SettingsModel, action: &QString) -> bool;
        /// The action that already uses `keys` in `action`'s scope ("" when none).
        #[qinvokable]
        #[cxx_name = "conflictWith"]
        fn conflict_with(self: &SettingsModel, action: &QString, keys: &QString) -> QString;
        /// A binding changed.
        #[qsignal]
        #[cxx_name = "shortcutsChanged"]
        fn shortcuts_changed(self: Pin<&mut SettingsModel>);
    }

    impl cxx_qt::Threading for SettingsModel {}
    // The one constructor takes the parent (BridgeInstances passes nullptr). Not
    // `impl cxx_qt::Initialize` (a default constructor): Qt 6.12 builds a default-constructible
    // QML singleton with `new T` and never calls the inherited `InstanceSingleton::create`.
    impl cxx_qt::Constructor<(*mut QObject,), BaseArguments = (*mut QObject,)> for SettingsModel {}
}

/// Rust state behind `SettingsModel`.
#[derive(Default)]
pub struct SettingsModelRust {
    theme: QString,
    language: QString,
    sync_interval_min: i32,
    sync_at_startup: bool,
    tablet_address: QString,
    backup_dir: QString,
    page_size: QString,
    reopen_windows: bool,
    load_error: QString,
    save_error: QString,
    save_error_reason: QString,
    /// Wakes `drain_gui` when the settings or the settings test seam change.
    notifier: Option<GuiNotifier<()>>,
    /// Effective keys by action id, the GUI-side cache: it holds this object's own rebinding before
    /// the settings actor applies it, so the conflict checks see it too.
    shortcuts: HashMap<&'static str, String>,
    /// This object's writes that are not in the settings snapshot yet.
    writes: WriteTracker,
    /// The last value `set` wrote per key while `writes` is not settled (at most the eight keys of
    /// Task E3's table); cleared once it is.
    pending: HashMap<String, SettingValue>,
}

/// A property's storage in `SettingsModelRust`.
type Field<T> = fn(&mut SettingsModelRust) -> &mut T;
/// A property's NOTIFY signal.
type Changed = fn(Pin<&mut qobject::SettingsModel>);

impl qobject::SettingsModel {
    /// Writes one setting of Task E3's table (`shortcuts::setting_allowed`); anything else is
    /// refused and logged with the key's length only. The property changes at once.
    fn set(mut self: Pin<&mut Self>, key: &QString, value: &QVariant) {
        let Some(core) = app_core::current() else {
            tracing::warn!("SettingsModel: no core, setting ignored");
            return;
        };
        let key_len = qstring_len(key);
        if key_len > MAX_SETTING_BYTES {
            tracing::warn!(key_len, "refused setting");
            return;
        }
        let key = String::from(key);
        let Some(value) = setting_value(value).filter(|v| shortcuts::setting_allowed(&key, v))
        else {
            tracing::warn!(key_len = key.len(), "refused setting");
            return;
        };
        self.as_mut().apply_local(&key, &value);
        // A value this object wrote last, or that the settings hold, is not written again: nothing
        // would change, over an unreadable settings.toml it would arm a save, and a burst of the
        // same write (QML's benchmark loop) would fill the actor's queue.
        if self.writes.settled() {
            self.as_mut().rust_mut().pending.clear();
        }
        if !shortcuts::setting_unchanged(&core.settings, self.pending.get(&key), &key, &value) {
            self.as_mut()
                .rust_mut()
                .pending
                .insert(key.clone(), value.clone());
            let stored = key.clone();
            let write: Box<dyn FnOnce(&mut Settings) + Send> = match value {
                SettingValue::Str(text) => Box::new(move |s| s.set_str(&stored, &text)),
                SettingValue::Int(number) => Box::new(move |s| s.set_i64(&stored, number)),
                SettingValue::Bool(flag) => Box::new(move |s| s.set_bool(&stored, flag)),
            };
            core.settings.write(self.writes.track(write));
            if matches!(key.as_str(), "sync.interval_min" | "sync.at_startup")
                && let Some(handle) = core.sync.handle()
            {
                handle.set_schedule(shortcuts::poll_schedule(
                    i64::from(self.sync_interval_min),
                    self.sync_at_startup,
                ));
            }
        }
        // A write the actor's full queue dropped is settled at once; this drain then shows the
        // stored value again.
        self.poke();
    }

    /// The keys bound to `action` ("" when unbound or unknown).
    fn shortcut(&self, action: &QString) -> QString {
        self.cached(action)
            .map_or_else(QString::default, |keys| QString::from(keys.as_str()))
    }

    /// Binds `keys` to `action`. Answers "" when stored, the conflicting action's id, or
    /// `action` itself when the binding is not valid (a hold action needs one modifier, other
    /// actions a key; at most `MAX_KEYS_LEN` bytes) or the action is unknown.
    fn set_shortcut(mut self: Pin<&mut Self>, action: &QString, keys: &QString) -> QString {
        let (Some(a), Some(core)) = (action_of(action), app_core::current()) else {
            return action.clone();
        };
        if qstring_len(keys) > MAX_KEYS_LEN {
            return QString::from(a.id);
        }
        let keys = String::from(keys);
        let result = Registry::new(&self.view(&core.settings)).set(a.id, &keys);
        match result {
            Ok(normal) => {
                self.as_mut().rust_mut().shortcuts.insert(a.id, normal);
                self.as_mut().shortcuts_changed();
                self.poke();
                QString::default()
            }
            Err(other) => QString::from(other),
        }
    }

    /// Restores every default binding.
    fn reset_shortcuts(mut self: Pin<&mut Self>) {
        let Some(core) = app_core::current() else {
            return;
        };
        Registry::new(&self.view(&core.settings)).reset_all();
        self.as_mut().rust_mut().shortcuts = ACTIONS
            .iter()
            .map(|a| (a.id, shortcuts::normalize(a.default)))
            .collect();
        self.as_mut().shortcuts_changed();
        self.poke();
    }

    /// Every action id, in display order.
    fn actions(&self) -> QStringList {
        ACTIONS.iter().map(|a| QString::from(a.id)).collect()
    }

    /// The English label of `action` (QML translates it keyed on the id, E8).
    fn action_label(&self, action: &QString) -> QString {
        action_of(action).map_or_else(QString::default, |a| QString::from(a.label))
    }

    /// The scope id of `action` (`Scope::as_str`).
    fn action_scope(&self, action: &QString) -> QString {
        action_of(action).map_or_else(QString::default, |a| QString::from(a.scope.as_str()))
    }

    /// Every key sequence bound to `action`, for `Shortcut.sequences`.
    fn shortcut_sequences(&self, action: &QString) -> QStringList {
        self.cached(action)
            .map_or_else(QStringList::default, |keys| {
                shortcuts::sequences(keys)
                    .iter()
                    .map(|s| QString::from(s.as_str()))
                    .collect()
            })
    }

    /// Whether `action` is a tool key, inactive while a text field has focus (spec §4.10).
    fn requires_no_text_focus(&self, action: &QString) -> bool {
        action_of(action).is_some_and(|a| a.tool_key)
    }

    /// The action that already uses `keys` where `action` applies ("" when none); stores nothing.
    fn conflict_with(&self, action: &QString, keys: &QString) -> QString {
        let (Some(a), Some(core)) = (action_of(action), app_core::current()) else {
            return QString::default();
        };
        if qstring_len(keys) > MAX_KEYS_LEN {
            return QString::default();
        }
        let keys = String::from(keys);
        Registry::new(&self.view(&core.settings))
            .conflict(a.id, &keys)
            .map_or_else(QString::default, QString::from)
    }

    /// Applies what changed since the last frame (queued by the notifier's waker; `initialize`
    /// runs it once).
    fn drain_gui(mut self: Pin<&mut Self>) {
        let mut woken = Vec::new();
        if let Some(notifier) = self.notifier.as_ref() {
            notifier.drain_into(&mut woken);
        }
        let Some(core) = app_core::current() else {
            return;
        };
        if self.writes.settled() {
            let s = core.settings.snapshot();
            let text = |key: &str| QString::from(s.get_str(key).unwrap_or_default().as_str());
            let interval = i32::try_from(s.get_i64("sync.interval_min").unwrap_or_default())
                .unwrap_or_default();
            self.as_mut()
                .put(text("ui.theme"), |r| &mut r.theme, Self::theme_changed);
            self.as_mut().put(
                text("ui.language"),
                |r| &mut r.language,
                Self::language_changed,
            );
            self.as_mut().put(
                interval,
                |r| &mut r.sync_interval_min,
                Self::sync_interval_min_changed,
            );
            self.as_mut().put(
                s.get_bool("sync.at_startup").unwrap_or_default(),
                |r| &mut r.sync_at_startup,
                Self::sync_at_startup_changed,
            );
            self.as_mut().put(
                text("tablet.address"),
                |r| &mut r.tablet_address,
                Self::tablet_address_changed,
            );
            self.as_mut().put(
                text("tablet.backup_dir"),
                |r| &mut r.backup_dir,
                Self::backup_dir_changed,
            );
            self.as_mut().put(
                text("notebook.page_size"),
                |r| &mut r.page_size,
                Self::page_size_changed,
            );
            self.as_mut().put(
                s.get_bool("ui.reopen_windows").unwrap_or_default(),
                |r| &mut r.reopen_windows,
                Self::reopen_windows_changed,
            );
            self.as_mut().refresh_shortcuts(&core.settings);
        }
        let reason = core.settings.save_error();
        let mut load = QString::from(core.settings.load_error().unwrap_or_default());
        let mut save = QString::from(if reason.is_some() { SAVE_ERROR } else { "" });
        let mut save_reason = QString::from(reason.unwrap_or_default());
        if let Some(seam) = seams::settings_override() {
            let field = |name: &str| seam.get(name).and_then(|v| v.as_str()).map(QString::from);
            load = field("loadError").unwrap_or(load);
            save = field("saveError").unwrap_or(save);
            save_reason = field("saveErrorReason").unwrap_or(save_reason);
        }
        self.as_mut()
            .put(load, |r| &mut r.load_error, Self::load_error_changed);
        self.as_mut()
            .put(save, |r| &mut r.save_error, Self::save_error_changed);
        self.as_mut().put(
            save_reason,
            |r| &mut r.save_error_reason,
            Self::save_error_reason_changed,
        );
    }

    /// Rebuilds the shortcut cache from the settings; emits `shortcutsChanged` if a binding moved.
    fn refresh_shortcuts(mut self: Pin<&mut Self>, settings: &SettingsHandle) {
        let registry = Registry::new(settings);
        let mut changed = false;
        for a in ACTIONS {
            let keys = registry.keys(a.id);
            if self.shortcuts.get(a.id) != Some(&keys) {
                self.as_mut().rust_mut().shortcuts.insert(a.id, keys);
                changed = true;
            }
        }
        if changed {
            self.shortcuts_changed();
        }
    }

    /// Puts an accepted value into its property at once (`set`).
    fn apply_local(self: Pin<&mut Self>, key: &str, value: &SettingValue) {
        match (key, value) {
            ("sync.interval_min", SettingValue::Int(m)) => self.put(
                i32::try_from(*m).unwrap_or_default(),
                |r| &mut r.sync_interval_min,
                Self::sync_interval_min_changed,
            ),
            ("sync.at_startup", SettingValue::Bool(b)) => {
                self.put(
                    *b,
                    |r| &mut r.sync_at_startup,
                    Self::sync_at_startup_changed,
                );
            }
            ("ui.reopen_windows", SettingValue::Bool(b)) => {
                self.put(*b, |r| &mut r.reopen_windows, Self::reopen_windows_changed);
            }
            (_, SettingValue::Str(s)) => {
                let (field, changed): (Field<QString>, Changed) = match key {
                    "ui.theme" => (|r| &mut r.theme, Self::theme_changed),
                    "ui.language" => (|r| &mut r.language, Self::language_changed),
                    "tablet.address" => (|r| &mut r.tablet_address, Self::tablet_address_changed),
                    "tablet.backup_dir" => (|r| &mut r.backup_dir, Self::backup_dir_changed),
                    "notebook.page_size" => (|r| &mut r.page_size, Self::page_size_changed),
                    _ => return,
                };
                self.put(QString::from(s.as_str()), field, changed);
            }
            // `setting_allowed` accepts no other key and type.
            _ => {}
        }
    }

    /// Stores `value` in a property and emits its signal when it changed.
    fn put<T: PartialEq>(mut self: Pin<&mut Self>, value: T, field: Field<T>, changed: Changed) {
        let differs = {
            let mut rust = self.as_mut().rust_mut();
            let slot = field(&mut rust);
            if *slot == value {
                false
            } else {
                *slot = value;
                true
            }
        };
        if differs {
            changed(self);
        }
    }

    /// The cached keys of `action`.
    fn cached(&self, action: &QString) -> Option<&String> {
        self.shortcuts.get(action_of(action)?.id)
    }

    /// The settings as the registry sees them from this object (see [`View`]).
    fn view<'a>(&'a self, settings: &'a SettingsHandle) -> View<'a> {
        View {
            settings,
            shortcuts: &self.shortcuts,
            writes: &self.writes,
        }
    }

    /// Queues a `drain_gui`.
    fn poke(&self) {
        if let Some(notifier) = self.notifier.as_ref() {
            notifier.sender().poke();
        }
    }
}

/// A `QString`'s length in UTF-16 units: never more than its UTF-8 length, so a string longer than
/// a byte limit is refused before it is copied.
fn qstring_len(s: &QString) -> usize {
    usize::try_from(s.len()).unwrap_or_default()
}

/// The action named by a QML string (bounded before it is copied).
fn action_of(action: &QString) -> Option<&'static Action> {
    if qstring_len(action) > MAX_KEYS_LEN {
        return None;
    }
    shortcuts::action(&String::from(action))
}

/// The QML value by its own type: no conversion between types (a string is never read as a
/// number or a flag); a string over `MAX_SETTING_BYTES` is refused before it is copied.
fn setting_value(value: &QVariant) -> Option<SettingValue> {
    match value.type_id() {
        QMetaTypeType::Bool => value.value::<bool>().map(SettingValue::Bool),
        QMetaTypeType::Int | QMetaTypeType::UInt | QMetaTypeType::LongLong => {
            value.value::<i64>().map(SettingValue::Int)
        }
        QMetaTypeType::Double | QMetaTypeType::Float => value
            .value::<f64>()
            .and_then(shortcuts::whole_number)
            .map(SettingValue::Int),
        QMetaTypeType::QString => value
            .value::<QString>()
            .filter(|s| qstring_len(s) <= MAX_SETTING_BYTES)
            .map(|s| SettingValue::Str(String::from(&s))),
        _ => None,
    }
}

/// The settings as `SettingsModel`'s registry sees them: shortcut overrides from the GUI-side cache
/// (which holds this object's rebinding before the actor applies it), everything else from the
/// snapshot; every write goes through the object's `WriteTracker`.
struct View<'a> {
    settings: &'a SettingsHandle,
    shortcuts: &'a HashMap<&'static str, String>,
    writes: &'a WriteTracker,
}

impl SettingsAccess for View<'_> {
    fn get_str(&self, key: &str) -> Option<String> {
        self.settings.get_str(key)
    }
    fn get_bool(&self, key: &str) -> Option<bool> {
        self.settings.get_bool(key)
    }
    fn get_i64(&self, key: &str) -> Option<i64> {
        self.settings.get_i64(key)
    }
    fn set_str(&self, key: &str, value: &str) {
        let (k, v) = (key.to_owned(), value.to_owned());
        self.write(Box::new(move |s| s.set_str(&k, &v)));
    }
    fn set_bool(&self, key: &str, value: bool) {
        let k = key.to_owned();
        self.write(Box::new(move |s| s.set_bool(&k, value)));
    }
    fn set_i64(&self, key: &str, value: i64) {
        let k = key.to_owned();
        self.write(Box::new(move |s| s.set_i64(&k, value)));
    }
    fn shortcut(&self, action: &str) -> Option<String> {
        self.shortcuts
            .get(action)
            .cloned()
            .or_else(|| self.settings.shortcut(action))
    }
    fn set_shortcut(&self, action: &str, keys: Option<&str>) {
        let (a, k) = (action.to_owned(), keys.map(str::to_owned));
        self.write(Box::new(move |s| s.set_shortcut(&a, k.as_deref())));
    }
    fn read(&self, f: &mut dyn FnMut(&Settings)) {
        self.settings.read(f);
    }
    fn write(&self, f: Box<dyn FnOnce(&mut Settings) + Send>) {
        self.settings.write(self.writes.track(f));
    }
}

impl cxx_qt::Constructor<(*mut QObject,)> for qobject::SettingsModel {
    type NewArguments = ();
    type BaseArguments = (*mut QObject,);
    type InitializeArguments = ();

    fn route_arguments(
        parent: (*mut QObject,),
    ) -> (
        Self::NewArguments,
        Self::BaseArguments,
        Self::InitializeArguments,
    ) {
        ((), parent, ())
    }

    fn new((): ()) -> SettingsModelRust {
        SettingsModelRust::default()
    }

    /// Runs once, right after construction: wires the notifier to the settings actor and the
    /// settings test seam, then loads every value.
    fn initialize(mut self: Pin<&mut Self>, (): ()) {
        let Some(core) = app_core::current() else {
            tracing::error!("SettingsModel: no core");
            return;
        };
        let thread = self.qt_thread();
        let notifier = GuiNotifier::new(Box::new(move || {
            thread.queue(|object| object.drain_gui()).is_ok()
        }));
        let on_settings = notifier.sender();
        let writes = self.writes.clone();
        core.settings.on_change(Box::new(move || {
            // On the settings actor, after the update is in the snapshot.
            writes.publish();
            on_settings.poke();
        }));
        let on_seam = notifier.sender();
        seams::on_override(Box::new(move || on_seam.poke()));
        self.as_mut().rust_mut().notifier = Some(notifier);
        self.drain_gui();
    }
}
