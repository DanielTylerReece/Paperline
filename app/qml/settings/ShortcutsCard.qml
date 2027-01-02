// SPDX-License-Identifier: AGPL-3.0-or-later
pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Templates as T
import Paperline
import Paperline.Style
import Paperline.Bridge

// Keyboard shortcuts (spec §4.7, SET-07; §4.10's table, as Task E3 registers it): a two-column list of action and key
// cap; clicking a row captures a new binding; a refusal is shown inline and nothing is stored (OD-E3-1); Escape or
// leaving the row ends the capture; Reset all. SettingsModel answers a binding with "" (stored), another action's id
// (the keys are taken), or the action's own id or "?" (not a valid binding, E3 as built).
Card {
    id: card

    property string filter: ""
    property string capturingAction: ""
    property string conflict: ""
    property int revision: 0
    readonly property var actions: SettingsModel.actions()
    readonly property var labels: ({
            "new-notebook": qsTr("New notebook"),
            "new-folder": qsTr("New folder"),
            "quick-sheet": qsTr("Add quick sheet"),
            "import": qsTr("Import"),
            "italic": qsTr("Italic"),
            "export": qsTr("Export…"),
            "export-rmdoc": qsTr("Export as rM file"),
            "move": qsTr("Move"),
            "cut": qsTr("Cut"),
            "copy": qsTr("Copy"),
            "paste": qsTr("Paste"),
            "paste-plain": qsTr("Paste without formatting"),
            "undo": qsTr("Undo"),
            "redo": qsTr("Redo"),
            "select-all": qsTr("Select all"),
            "delete": qsTr("Delete selection"),
            "find": qsTr("Find"),
            "find-next": qsTr("Next hit"),
            "find-prev": qsTr("Previous hit"),
            "zoom-in": qsTr("Zoom in"),
            "zoom-out": qsTr("Zoom out"),
            "zoom-reset": qsTr("Reset zoom"),
            "fullscreen": qsTr("Fullscreen"),
            "page-prev": qsTr("Previous page"),
            "page-next": qsTr("Next page"),
            "page-first": qsTr("First page"),
            "page-last": qsTr("Last page"),
            "close": qsTr("Close window"),
            "leave-mode": qsTr("Leave the current mode"),
            "bold": qsTr("Bold"),
            "style-title": qsTr("Title"),
            "style-subheading": qsTr("Subheading"),
            "style-subheading2": qsTr("Subheading 2"),
            "style-body": qsTr("Body"),
            "style-bullets": qsTr("Bullets"),
            "style-numbered": qsTr("Numbered"),
            "style-checkboxes": qsTr("Checkboxes"),
            "search-palette": qsTr("Search palette"),
            "tool-select": qsTr("Select tool"),
            "tool-text": qsTr("Text tool"),
            "tool-draw": qsTr("Draw tool"),
            "tool-eraser": qsTr("Eraser"),
            "tool-area-erase": qsTr("Area erase"),
            "insert-image": qsTr("Insert image"),
            "transcribe": qsTr("Transcribe"),
            "toggle-tray": qsTr("Toggle tool tray"),
            "toggle-inspector": qsTr("Toggle inspector"),
            "toggle-focus": qsTr("Toggle focus state"),
            "group": qsTr("Group"),
            "ungroup": qsTr("Ungroup"),
            "rename": qsTr("Rename"),
            "suspend-snap": qsTr("Suspend snapping (hold)")
        })
    readonly property string query: card.filter.trim().toLowerCase()
    readonly property bool titleMatches: card.query !== "" && card.title.toLowerCase().indexOf(card.query) >= 0
    readonly property var shownActions: card.actions.filter(id => card.query === "" || card.titleMatches || card.label(id).toLowerCase().indexOf(card.query) >= 0)
    readonly property int visibleRows: card.shownActions.length
    readonly property bool matches: card.query === "" || card.titleMatches || card.visibleRows > 0

    // The translated label of an action id (an id the table above does not know shows as itself).
    function label(id: string): string {
        return card.labels[id] ?? id;
    }

    // Whether `event` is a modifier key alone (Ctrl, Alt, Shift, Meta): a hold action takes it, any other action waits
    // for the key that follows.
    function isModifier(event: KeyEvent): bool {
        return [Qt.Key_Control, Qt.Key_Alt, Qt.Key_Shift, Qt.Key_Meta].indexOf(event.key) >= 0;
    }

    // Qt's portable key text, in the order and spelling Task E3's normalize() uses (Ctrl+Alt+Shift+Meta, "PgUp"); a
    // modifier alone gives its own name (hold actions). "" for a key E3 has no name for (";", media keys…).
    function keyText(event: KeyEvent): string {
        const modifierKeys = {
            [Qt.Key_Control]: "Ctrl",
            [Qt.Key_Alt]: "Alt",
            [Qt.Key_Shift]: "Shift",
            [Qt.Key_Meta]: "Meta"
        };
        if (modifierKeys[event.key] !== undefined)
            return modifierKeys[event.key];
        const named = {
            [Qt.Key_PageUp]: "PgUp",
            [Qt.Key_PageDown]: "PgDown",
            [Qt.Key_Home]: "Home",
            [Qt.Key_End]: "End",
            [Qt.Key_Delete]: "Del",
            [Qt.Key_Insert]: "Ins",
            [Qt.Key_Backspace]: "Backspace",
            [Qt.Key_Return]: "Return",
            [Qt.Key_Enter]: "Return",
            [Qt.Key_Left]: "Left",
            [Qt.Key_Right]: "Right",
            [Qt.Key_Up]: "Up",
            [Qt.Key_Down]: "Down",
            [Qt.Key_Space]: "Space",
            [Qt.Key_Plus]: "+",
            [Qt.Key_Minus]: "-",
            [Qt.Key_Equal]: "=",
            [Qt.Key_Backslash]: "\\",
            [Qt.Key_Slash]: "/",
            [Qt.Key_Comma]: ",",
            [Qt.Key_Period]: "."
        };
        let key = named[event.key];
        if (key === undefined) {
            if (event.key >= Qt.Key_F1 && event.key <= Qt.Key_F24)
                key = "F" + (event.key - Qt.Key_F1 + 1);
            else if ((event.key >= Qt.Key_A && event.key <= Qt.Key_Z) || (event.key >= Qt.Key_0 && event.key <= Qt.Key_9))
                key = String.fromCharCode(event.key);
            else
                return "";
        }
        // A hold action takes a modifier alone (§4.10 "Suspend snapping (hold)"); a key there is refused by E3.
        const parts = [];
        if (event.modifiers & Qt.ControlModifier)
            parts.push("Ctrl");
        if (event.modifiers & Qt.AltModifier)
            parts.push("Alt");
        if ((event.modifiers & Qt.ShiftModifier) && key !== "+")
            parts.push("Shift");
        if (event.modifiers & Qt.MetaModifier)
            parts.push("Meta");
        parts.push(key);
        return parts.join("+");
    }

    // Stores `keys` for `action` and ends the capture, or keeps capturing with the refusal shown.
    function bind(action: string, keys: string) {
        const answer = SettingsModel.setShortcut(action, keys);
        if (answer === "") {
            card.conflict = "";
            card.capturingAction = "";
        } else if (answer === action || answer === "?") {
            card.conflict = qsTr("Not a valid shortcut");
        } else {
            card.conflict = qsTr("Already used by %1").arg(card.label(answer));
        }
    }

    function stopCapture() {
        card.capturingAction = "";
        card.conflict = "";
    }

    objectName: "shortcutsCard"
    title: qsTr("Keyboard shortcuts")
    iconName: "keyboard"
    headerRight: [
        PlButton {
            objectName: "resetShortcuts"
            size: 36
            text: qsTr("Reset all")
            onClicked: {
                SettingsModel.resetShortcuts();
                card.stopCapture();
            }
        }
    ]

    Connections {
        target: SettingsModel

        function onShortcutsChanged() {
            card.revision++;
        }
    }

    Text {
        objectName: "conflictText"
        width: parent.width
        visible: card.conflict !== ""
        text: card.conflict
        textFormat: Text.PlainText
        font: Theme.bodyMedium
        color: Theme.err
        wrapMode: Text.Wrap
        Accessible.role: Accessible.AlertMessage
        Accessible.name: text
    }

    Grid {
        id: grid
        width: parent.width
        columns: width >= 480 ? 2 : 1
        columnSpacing: 8
        rowSpacing: 8

        Repeater {
            model: card.shownActions

            delegate: T.Button {
                id: row

                required property string modelData
                readonly property bool capturing: card.capturingAction === row.modelData
                readonly property bool hold: row.modelData === "suspend-snap"
                // Re-read whenever the bindings change (revision counts shortcutsChanged).
                readonly property string keys: card.revision >= 0 ? SettingsModel.shortcut(row.modelData) : ""

                objectName: "shortcut-" + row.modelData
                width: (grid.width - (grid.columns - 1) * grid.columnSpacing) / grid.columns
                height: 44
                hoverEnabled: true
                focusPolicy: Qt.StrongFocus
                onClicked: {
                    card.capturingAction = row.modelData;
                    card.conflict = "";
                    row.forceActiveFocus();
                }
                // Leaving the row (Tab, a click elsewhere) ends its capture.
                onActiveFocusChanged: {
                    if (!row.activeFocus && row.capturing)
                        card.stopCapture();
                }
                Keys.priority: Keys.BeforeItem
                Keys.onPressed: event => {
                    if (!row.capturing)
                        return;
                    if (event.key === Qt.Key_Tab || event.key === Qt.Key_Backtab)
                        return;
                    if (event.key === Qt.Key_Escape && event.modifiers === Qt.NoModifier) {
                        card.stopCapture();
                    } else if (!card.isModifier(event) || row.hold) {
                        // A key with no name here is refused at once, never dropped silently (E8 review M12).
                        const keys = card.keyText(event);
                        if (keys === "")
                            card.conflict = qsTr("Not a valid shortcut");
                        else
                            card.bind(row.modelData, keys);
                    }
                    event.accepted = true;
                }
                Accessible.role: Accessible.Button
                Accessible.name: qsTr("%1: %2. Change").arg(card.label(row.modelData)).arg(row.keys !== "" ? row.keys : qsTr("Unbound"))
                Accessible.description: row.capturing ? qsTr("Press the new keys…") : ""

                background: Rectangle {
                    radius: Theme.radiusControl
                    color: (row.capturing || row.hovered) ? Theme.accentSoft : Theme.panel2
                    border.width: row.capturing ? 1.5 : 0
                    border.color: Theme.accent

                    PlButton.FocusRing {
                        shown: row.visualFocus
                        baseRadius: Theme.radiusControl
                    }
                }

                contentItem: Item {
                    Text {
                        anchors.left: parent.left
                        anchors.leftMargin: 12
                        anchors.verticalCenter: parent.verticalCenter
                        width: parent.width - capRow.width - 32
                        text: card.label(row.modelData)
                        textFormat: Text.PlainText
                        font: Theme.body
                        color: Theme.ink
                        elide: Text.ElideRight
                    }
                    Row {
                        id: capRow
                        anchors.right: parent.right
                        anchors.rightMargin: 12
                        anchors.verticalCenter: parent.verticalCenter
                        spacing: 6

                        Text {
                            anchors.verticalCenter: parent.verticalCenter
                            visible: row.capturing
                            text: qsTr("Press the new keys…")
                            font: Theme.small
                            color: Theme.accent
                        }
                        PlButton {
                            objectName: "clear-" + row.modelData
                            anchors.verticalCenter: parent.verticalCenter
                            visible: row.capturing
                            size: 28
                            kind: "quiet"
                            text: qsTr("Clear")
                            // A click here must not take focus from the row, which would end the capture first.
                            focusPolicy: Qt.NoFocus
                            onClicked: card.bind(row.modelData, "")
                        }
                        KeyCap {
                            anchors.verticalCenter: parent.verticalCenter
                            visible: !row.capturing
                            keys: row.keys !== "" ? row.keys : qsTr("Unbound")
                        }
                    }
                }
            }
        }
    }
}
