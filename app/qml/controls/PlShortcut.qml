// SPDX-License-Identifier: AGPL-3.0-or-later
import QtQuick
import Paperline.Bridge

// One rebindable shortcut (SET-07): its keys come from the registry and follow rebinding at once. Tool keys are
// inactive while a text field or caret has focus (spec §4.10; Task E3's rule: requiresNoTextFocus). host is any item
// of the window, for the focus check.
Shortcut {
    id: shortcut

    required property string action
    required property Item host
    property bool active: true
    readonly property bool textFocus: shortcut.host !== null && shortcut.hasCaret(shortcut.host.Window.activeFocusItem)
    property Connections refresh: Connections {
        target: SettingsModel

        function onShortcutsChanged() {
            shortcut.sequences = shortcut.sequencesFor(shortcut.action);
        }
    }

    // A text input (TextInput, TextEdit and the fields built on them) has a caret; the parameter is untyped because
    // cursorPosition is not on Item.
    function hasCaret(item): bool {
        return item !== null && item !== undefined && item.cursorPosition !== undefined;
    }

    // The registry's key sequences as the list<var> that Shortcut.sequences holds.
    function sequencesFor(name: string): var {
        return Array.from(SettingsModel.shortcutSequences(name));
    }

    sequences: shortcut.sequencesFor(shortcut.action)
    enabled: shortcut.active && (!SettingsModel.requiresNoTextFocus(shortcut.action) || !shortcut.textFocus)
}
