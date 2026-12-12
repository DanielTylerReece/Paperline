// SPDX-License-Identifier: AGPL-3.0-or-later
pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Templates as T
import Paperline
import Paperline.Style
import Paperline.Bridge

// The Studio icon rail (spec §4.3 item 1; §4.7 "the icon rail stays on the left"; the approved design, Final Library
// rail): app mark, Files, Favorites, Tags, Trash, a spacer, Settings and the sync ring with "n/m" while the library
// is fetched (M1 has no uploads, so the ring shows the mirror; offline shows the offline glyph). The owner handles
// navigate(); the ring's button runs Sync now.
Rectangle {
    id: rail

    property string current: "files"
    readonly property bool fetching: SyncStatus.fetchTotal > 0 && SyncStatus.fetchDone < SyncStatus.fetchTotal
    // Offline is the engine's word for it (SyncStatus's "offline" notice: an Offline event, not just "not connected
    // yet"), so the ring shows no offline glyph before the first poll or with manual sync (E4 fix round 1).
    readonly property bool offline: SyncStatus.notice === "offline"
    readonly property string syncLabel: rail.syncText(SyncStatus.paired, rail.offline, SyncStatus.fetchDone, SyncStatus.fetchTotal, SyncStatus.lastSync)

    signal navigate(string target)

    // The sync ring's accessible name and tooltip (a function, so tests can pass any state). Before the first poll of
    // this run (no last sync yet, not offline) nothing has been checked: "not synced yet", never "up to date".
    function syncText(paired: bool, offline: bool, done: int, total: int, lastSync: string): string {
        if (!paired)
            return qsTr("Sync: not paired");
        if (offline)
            return qsTr("Sync: offline");
        if (total > 0 && done < total)
            return qsTr("Sync: fetching %1 of %n document(s)", "", total).arg(done);
        return lastSync === "" ? qsTr("Sync: not synced yet") : qsTr("Sync: up to date, last sync %1").arg(lastSync);
    }

    component RailItem: T.Button {
        id: item

        required property string target
        required property string iconName
        readonly property bool active: rail.current === item.target
        readonly property color tone: item.active ? Theme.accent : (item.hovered ? Theme.ink : Theme.ink2)

        objectName: "rail-" + item.target
        width: 60
        height: 54
        hoverEnabled: true
        focusPolicy: Qt.StrongFocus
        onClicked: rail.navigate(item.target)
        Accessible.role: Accessible.Button
        Accessible.name: item.text
        Accessible.checkable: true
        Accessible.checked: item.active

        background: Rectangle {
            radius: Theme.radiusRail
            color: item.active ? Theme.accentSoft : (item.hovered ? Theme.panel2 : "transparent")

            PlButton.FocusRing {
                shown: item.visualFocus
                baseRadius: Theme.radiusRail
            }
        }

        contentItem: Column {
            topPadding: 8
            spacing: 3

            Icon {
                anchors.horizontalCenter: parent.horizontalCenter
                iconName: item.iconName
                color: item.tone
            }
            Text {
                anchors.horizontalCenter: parent.horizontalCenter
                text: item.text
                textFormat: Text.PlainText
                font: item.active ? Theme.railLabelActive : Theme.railLabel
                color: item.tone
            }
        }
    }

    implicitWidth: Theme.railWidth
    color: Theme.surface
    Accessible.role: Accessible.ToolBar
    Accessible.name: qsTr("Sections")

    Rectangle {
        anchors.right: parent.right
        width: 1
        height: parent.height
        color: Theme.rule
    }

    Column {
        anchors.horizontalCenter: parent.horizontalCenter
        y: 14
        spacing: 6

        Item {
            width: 60
            height: 44
            Accessible.role: Accessible.Graphic
            Accessible.name: qsTr("Paperline")

            Icon {
                anchors.horizontalCenter: parent.horizontalCenter
                iconName: "pl-mark-page"
                size: 30
                color: Theme.ink
            }
            Icon {
                anchors.horizontalCenter: parent.horizontalCenter
                iconName: "pl-mark-stroke"
                size: 30
                color: Theme.accent
            }
        }

        RailItem {
            target: "files"
            iconName: "folder"
            text: qsTr("Files")
        }
        RailItem {
            target: "favorites"
            iconName: "star"
            text: qsTr("Favorites")
        }
        RailItem {
            target: "tags"
            iconName: "tag"
            text: qsTr("Tags")
        }
        RailItem {
            target: "trash"
            iconName: "trash-2"
            text: qsTr("Trash")
        }
    }

    Column {
        anchors.horizontalCenter: parent.horizontalCenter
        anchors.bottom: parent.bottom
        anchors.bottomMargin: 14
        spacing: 6

        RailItem {
            target: "settings"
            iconName: "sliders-horizontal"
            text: qsTr("Settings")
        }

        T.Button {
            id: sync

            // Why the button is off while unpaired: Gates.reasonAt finds it for the screen's reason tooltip (a disabled
            // item gets no hover of its own).
            readonly property string disabledReason: qsTr("Sync starts once Paperline is paired with a server")

            objectName: "rail-sync"
            width: 60
            height: 54
            hoverEnabled: true
            focusPolicy: Qt.StrongFocus
            enabled: SyncStatus.paired
            onClicked: SyncStatus.syncNow()
            Accessible.role: Accessible.Button
            Accessible.name: rail.syncLabel
            Accessible.description: sync.enabled ? "" : sync.disabledReason

            background: Rectangle {
                radius: Theme.radiusRail
                color: sync.hovered ? Theme.panel2 : "transparent"

                PlButton.FocusRing {
                    shown: sync.visualFocus
                    baseRadius: Theme.radiusRail
                }
            }

            contentItem: Column {
                topPadding: 6
                spacing: 3

                ProgressRing {
                    anchors.horizontalCenter: parent.horizontalCenter
                    diameter: 28
                    value: rail.fetching ? SyncStatus.fetchDone / SyncStatus.fetchTotal : 0
                    offline: rail.offline
                    label: rail.syncLabel
                }
                Text {
                    anchors.horizontalCenter: parent.horizontalCenter
                    visible: rail.fetching
                    text: qsTr("%1/%2").arg(SyncStatus.fetchDone).arg(SyncStatus.fetchTotal)
                    textFormat: Text.PlainText
                    font: Theme.railLabel
                    color: Theme.ink
                }
            }

            PlToolTip {
                visible: sync.hovered
                text: rail.syncLabel
            }
        }
    }
}
