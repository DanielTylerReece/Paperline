// SPDX-License-Identifier: AGPL-3.0-or-later
//! `SettingsModel` (contract C7 + CR-E1-5): the Settings screen's values, the settings-file notices
//! and the shortcut table. Thin shell over `logic::shortcuts` and the settings actor (Task E3 fills
//! the bodies; this declaration is final).
use core::pin::Pin;

use cxx_qt_lib::{QString, QStringList, QVariant};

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

/// Rust state behind `SettingsModel` (Task E3 adds private fields).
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
}

impl qobject::SettingsModel {
    fn set(self: Pin<&mut Self>, _key: &QString, _value: &QVariant) {}
    fn shortcut(&self, _action: &QString) -> QString {
        QString::default()
    }
    fn set_shortcut(self: Pin<&mut Self>, _action: &QString, _keys: &QString) -> QString {
        QString::default()
    }
    fn reset_shortcuts(self: Pin<&mut Self>) {}
    fn actions(&self) -> QStringList {
        QStringList::default()
    }
    fn action_label(&self, _action: &QString) -> QString {
        QString::default()
    }
    fn action_scope(&self, _action: &QString) -> QString {
        QString::default()
    }
    fn shortcut_sequences(&self, _action: &QString) -> QStringList {
        QStringList::default()
    }
    fn requires_no_text_focus(&self, _action: &QString) -> bool {
        false
    }
    fn conflict_with(&self, _action: &QString, _keys: &QString) -> QString {
        QString::default()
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

    /// Runs once, right after construction (the owner task fills it).
    fn initialize(self: Pin<&mut Self>, (): ()) {}
}
