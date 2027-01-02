// SPDX-License-Identifier: AGPL-3.0-or-later
import QtQuick
import Paperline
import Paperline.Style
import Paperline.Bridge

// In-document find (spec §4.6.2; VIEW-15): query field, "Page only", previous/next, "n of m", and "Searching page x of
// y" while the session scans. Typing searches after 250 ms of quiet. Next, previous and close are the rebindable
// find-next, find-prev and leave-mode actions (spec §4.10, SET-07), active while the bar is shown: the canvas keeps
// leave-mode only while it has a selection or is fullscreen (E13), so Esc also closes the bar from the canvas.
Rectangle {
    id: bar

    property int findCount: 0
    property int findIndex: 0
    property string scanning: ""
    // A page had more matches than the session keeps (C4 round 2, E10 `findTruncated`).
    property bool truncated: false
    readonly property string query: field.text
    readonly property bool pageOnly: pageOnlyChip.checked
    // Bumped when a binding changes, so the shortcut texts follow a rebinding.
    property int keysRevision: 0

    signal search(string text, bool pageOnly)
    signal next
    signal previous
    signal closed

    function focusField() {
        field.forceActiveFocus(Qt.ShortcutFocusReason);
        field.selectAll();
    }

    implicitHeight: 52
    color: Theme.surface
    Accessible.role: Accessible.ToolBar
    Accessible.name: qsTr("Find in document")

    Connections {
        target: SettingsModel

        function onShortcutsChanged() {
            bar.keysRevision += 1;
        }
    }

    Rectangle {
        anchors.bottom: parent.bottom
        width: parent.width
        height: 1
        color: Theme.rule
    }

    Timer {
        id: debounce
        interval: 250
        onTriggered: bar.search(field.text, pageOnlyChip.checked)
    }

    PlShortcut {
        action: "find-next"
        host: bar
        active: bar.visible
        onActivated: bar.next()
    }
    PlShortcut {
        action: "find-prev"
        host: bar
        active: bar.visible
        onActivated: bar.previous()
    }
    PlShortcut {
        action: "leave-mode"
        host: bar
        active: bar.visible
        onActivated: bar.closed()
    }

    Row {
        x: 16
        anchors.verticalCenter: parent.verticalCenter
        spacing: 8

        PlTextField {
            id: field
            objectName: "findField"
            width: Math.min(320, Math.max(160, bar.width - 560))
            implicitHeight: 36
            iconName: "search"
            placeholderText: qsTr("Find in document")
            onTextChanged: debounce.restart()
        }
        Chip {
            id: pageOnlyChip
            objectName: "pageOnly"
            anchors.verticalCenter: parent.verticalCenter
            text: qsTr("Page only")
            onToggled: {
                debounce.stop();
                bar.search(field.text, pageOnlyChip.checked);
            }
        }
        PlButton {
            objectName: "findPrevious"
            anchors.verticalCenter: parent.verticalCenter
            kind: "quiet"
            size: 36
            iconName: "chevron-up"
            toolTipText: qsTr("Previous hit")
            shortcutText: bar.keysRevision >= 0 ? SettingsModel.shortcut("find-prev") : ""
            enabled: bar.findCount > 0
            onClicked: bar.previous()
        }
        PlButton {
            objectName: "findNext"
            anchors.verticalCenter: parent.verticalCenter
            kind: "quiet"
            size: 36
            iconName: "chevron-down"
            toolTipText: qsTr("Next hit")
            shortcutText: bar.keysRevision >= 0 ? SettingsModel.shortcut("find-next") : ""
            enabled: bar.findCount > 0
            onClicked: bar.next()
        }
        Text {
            objectName: "findCount"
            anchors.verticalCenter: parent.verticalCenter
            // "No matches" only for a query that was searched (not while typing) once the scan is over.
            text: bar.findCount > 0 ? qsTr("%1 of %2").arg(bar.findIndex).arg(bar.findCount) : (field.text !== "" && bar.scanning === "" && !debounce.running ? qsTr("No matches") : "")
            textFormat: Text.PlainText
            font: Theme.numeric
            color: Theme.ink2
            Accessible.role: Accessible.StaticText
            Accessible.name: text
        }
        Text {
            objectName: "findScanning"
            anchors.verticalCenter: parent.verticalCenter
            visible: bar.scanning !== ""
            text: bar.scanning
            textFormat: Text.PlainText
            font: Theme.small
            color: Theme.ink2
            Accessible.role: Accessible.StaticText
            Accessible.name: text
        }
        Text {
            objectName: "findTruncated"
            anchors.verticalCenter: parent.verticalCenter
            visible: bar.truncated && bar.findCount > 0
            text: qsTr("More matches than shown")
            textFormat: Text.PlainText
            font: Theme.small
            color: Theme.ink2
            Accessible.role: Accessible.StaticText
            Accessible.name: text
        }
    }

    PlButton {
        objectName: "findClose"
        anchors.right: parent.right
        anchors.rightMargin: 12
        anchors.verticalCenter: parent.verticalCenter
        kind: "quiet"
        size: 36
        iconName: "x"
        toolTipText: qsTr("Close")
        shortcutText: bar.keysRevision >= 0 ? SettingsModel.shortcut("leave-mode") : ""
        onClicked: bar.closed()
    }
}
