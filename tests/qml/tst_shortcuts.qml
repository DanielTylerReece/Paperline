// SPDX-License-Identifier: AGPL-3.0-or-later
import QtQuick
import QtTest
import Paperline.Bridge
import Paperline.TestSeams

// Single-letter tool keys are inactive while a text field has focus (spec §4.10).
TestCase {
    id: testCase
    name: "ShortcutGating"
    when: windowShown
    width: 300
    height: 120

    property int fired: 0

    TextInput {
        id: field
        width: 120
        height: 24
    }

    Item {
        id: canvasStandIn
        focus: true
        width: 120
        height: 24
        y: 40
    }

    Shortcut {
        sequences: testCase.sequencesFor("tool-select")
        enabled: !SettingsModel.requiresNoTextFocus("tool-select") || !testCase.hasCaret(testCase.Window.activeFocusItem)
        onActivated: testCase.fired++
    }

    // A text input (TextInput, TextEdit and the fields built on them) has a caret; the parameter is
    // untyped because cursorPosition is not on Item (PlShortcut's helper, E2).
    function hasCaret(item): bool {
        return item !== null && item !== undefined && item.cursorPosition !== undefined;
    }

    // The registry's key sequences as the list<var> that Shortcut.sequences holds.
    function sequencesFor(name: string): var {
        return Array.from(SettingsModel.shortcutSequences(name));
    }

    function init() {
        testCase.fired = 0;
    }

    function cleanup() {
        if (SettingsModel.language !== "")
            testCase.awaitSettledRefresh("");
        verify(Seams.settings("{}"));
    }

    // Waits for a refresh from the actor's snapshot: the settings seam stores `tag` as ui.language the
    // way another writer would, and the model shows it only through a refresh, which waits until
    // every write of the model's own is stored (and rebuilds the shortcut cache from the snapshot).
    function awaitSettledRefresh(tag: string) {
        verify(Seams.settings(JSON.stringify({
            store: {
                "ui.language": tag
            }
        })));
        tryCompare(SettingsModel, "language", tag);
    }

    function test_the_tool_key_is_bound_by_default() {
        compare(SettingsModel.shortcut("tool-select"), "V");
        compare(SettingsModel.shortcutSequences("tool-select"), ["V"]);
        verify(SettingsModel.requiresNoTextFocus("tool-select"));
        verify(!SettingsModel.requiresNoTextFocus("find"));
    }

    function test_v_does_nothing_while_typing() {
        field.forceActiveFocus();
        keyClick(Qt.Key_V);
        compare(testCase.fired, 0);
        compare(field.text, "v");
    }

    function test_v_selects_the_tool_on_the_canvas() {
        canvasStandIn.forceActiveFocus();
        keyClick(Qt.Key_V);
        compare(testCase.fired, 1);
    }

    function test_a_conflict_is_reported_and_not_stored() {
        compare(SettingsModel.setShortcut("search-palette", "Ctrl+F"), "find");
        compare(SettingsModel.shortcut("search-palette"), "Ctrl+K");
        compare(SettingsModel.conflictWith("tool-select", "T"), "tool-text");
    }

    function test_rebinding_emits_and_reset_restores() {
        const spy = createTemporaryObject(signalSpyComponent, testCase, {
            target: SettingsModel,
            signalName: "shortcutsChanged"
        });
        compare(SettingsModel.setShortcut("tool-select", "shift+v"), "");
        compare(SettingsModel.shortcut("tool-select"), "Shift+V");
        verify(spy.count >= 1);
        SettingsModel.resetShortcuts();
        compare(SettingsModel.shortcut("tool-select"), "V");
    }

    // The conflict check sees a binding given up earlier in the same frame, before the settings
    // actor has stored it.
    function test_a_binding_given_up_is_free_in_the_same_frame() {
        compare(SettingsModel.setShortcut("find", ""), "");
        compare(SettingsModel.shortcut("find"), "");
        compare(SettingsModel.shortcutSequences("find"), []);
        compare(SettingsModel.conflictWith("search-palette", "Ctrl+F"), "");
        compare(SettingsModel.setShortcut("search-palette", "Ctrl+F"), "");
        compare(SettingsModel.shortcutSequences("search-palette"), ["Ctrl+F"]);
        SettingsModel.resetShortcuts();
        compare(SettingsModel.shortcut("find"), "Ctrl+F");
        compare(SettingsModel.shortcut("search-palette"), "Ctrl+K");
    }

    // A binding that is not valid answers the action's own id ("Not a valid shortcut", E8).
    function test_an_invalid_binding_answers_its_own_id() {
        compare(SettingsModel.setShortcut("suspend-snap", "Ctrl+S"), "suspend-snap");
        compare(SettingsModel.setShortcut("undo", "Ctrl"), "undo");
        compare(SettingsModel.setShortcut("undo", "Ctrl+Z | ".repeat(40)), "undo");
        compare(SettingsModel.setShortcut("does-not-exist", "Ctrl+Q"), "does-not-exist");
        compare(SettingsModel.setShortcut("", "Ctrl+Q"), "?", "an empty id never reads as stored");
        compare(SettingsModel.shortcut("undo"), "Ctrl+Z");
        compare(SettingsModel.shortcut("does-not-exist"), "");
        compare(SettingsModel.shortcutSequences("does-not-exist"), []);
        compare(SettingsModel.conflictWith("does-not-exist", "Ctrl+F"), "");
        verify(!SettingsModel.requiresNoTextFocus("does-not-exist"));
    }

    // The settings actor stores the binding and the reset: a refresh from its snapshot (which the
    // model waits for) rebuilds the shortcut cache and shows them. Fails if nothing is stored,
    // because the refresh would then show the default (or the old binding).
    function test_a_rebinding_is_stored() {
        compare(SettingsModel.setShortcut("tool-draw", "shift+p"), "");
        testCase.awaitSettledRefresh("s1");
        compare(SettingsModel.shortcut("tool-draw"), "Shift+P");
        SettingsModel.resetShortcuts();
        testCase.awaitSettledRefresh("s2");
        compare(SettingsModel.shortcut("tool-draw"), "P");
    }

    function benchmark_shortcut_sequences() {
        SettingsModel.shortcutSequences("redo");
    }

    Component {
        id: signalSpyComponent
        SignalSpy {}
    }
}
