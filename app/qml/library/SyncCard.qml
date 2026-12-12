// SPDX-License-Identifier: AGPL-3.0-or-later
import QtQuick
import QtQuick.Shapes
import Paperline
import Paperline.Style
import Paperline.Bridge

// The inspector's sync card (spec §4.3; the approved design, Final Library inspector): server name and kind, the first
// sync's progress ("Fetching library: n of m documents", §4.3 states) or the last full sync, and the upload drop zone,
// shown and disabled in M1 (imports are M3: Gates.library). The server label comes from settings, so it is plain text.
Rectangle {
    id: card

    readonly property bool fetching: SyncStatus.fetchTotal > 0 && SyncStatus.fetchDone < SyncStatus.fetchTotal

    objectName: "syncCard"
    implicitHeight: column.implicitHeight + 28
    radius: Theme.radiusRail
    color: Theme.panel2
    Accessible.role: Accessible.Grouping
    Accessible.name: qsTr("Sync")

    Column {
        id: column
        x: 14
        y: 14
        width: parent.width - 28
        spacing: 10

        Item {
            width: parent.width
            height: 22

            Row {
                spacing: 8
                anchors.verticalCenter: parent.verticalCenter

                Icon {
                    anchors.verticalCenter: parent.verticalCenter
                    iconName: "server"
                }
                Text {
                    objectName: "serverName"
                    anchors.verticalCenter: parent.verticalCenter
                    text: SyncStatus.serverLabel
                    textFormat: Text.PlainText
                    font: Theme.bodyStrong
                    color: Theme.ink
                    elide: Text.ElideRight
                    width: Math.min(implicitWidth, Math.max(0, column.width - Theme.iconSize - 8 - serverKind.implicitWidth - 12))
                }
            }
            Text {
                id: serverKind
                objectName: "serverKind"
                anchors.right: parent.right
                anchors.verticalCenter: parent.verticalCenter
                text: SyncStatus.serverKind === "official" ? qsTr("reMarkable cloud") : (SyncStatus.serverKind === "" ? "" : qsTr("rmfakecloud"))
                textFormat: Text.PlainText
                font: Theme.small
                color: Theme.ink2
            }
        }

        Rectangle {
            objectName: "fetchBar"
            visible: card.fetching
            width: parent.width
            height: 4
            radius: Theme.radiusPill
            color: Theme.rule
            Accessible.role: Accessible.ProgressBar
            Accessible.name: syncLine.text

            Rectangle {
                width: parent.width * (card.fetching ? SyncStatus.fetchDone / SyncStatus.fetchTotal : 0)
                height: parent.height
                radius: Theme.radiusPill
                color: Theme.accent
            }
        }

        Text {
            id: syncLine
            objectName: "syncLine"
            width: parent.width
            wrapMode: Text.Wrap
            textFormat: Text.PlainText
            font: Theme.small
            color: Theme.ink2
            text: {
                if (card.fetching)
                    return qsTr("Fetching library: %1 of %2 documents").arg(SyncStatus.fetchDone).arg(SyncStatus.fetchTotal);
                if (!SyncStatus.paired)
                    return qsTr("Not paired");
                return SyncStatus.lastSync !== "" ? qsTr("Last full sync %1").arg(SyncStatus.lastSync) : qsTr("Not synced yet");
            }
        }

        Item {
            id: drop
            objectName: "dropZone"
            property string disabledReason: Gates.library
            enabled: false
            width: parent.width
            height: 40
            Accessible.role: Accessible.StaticText
            Accessible.name: dropText.text
            Accessible.description: drop.disabledReason

            Shape {
                anchors.fill: parent

                ShapePath {
                    strokeColor: Theme.rule
                    strokeWidth: 1
                    strokeStyle: ShapePath.DashLine
                    dashPattern: [4, 3]
                    fillColor: "transparent"

                    PathSvg {
                        path: {
                            const w = drop.width, h = drop.height, r = Theme.radiusSmall;
                            return `M ${r + 0.5} 0.5 H ${w - r - 0.5} A ${r} ${r} 0 0 1 ${w - 0.5} ${r + 0.5} V ${h - r - 0.5} A ${r} ${r} 0 0 1 ${w - r - 0.5} ${h - 0.5} H ${r + 0.5} A ${r} ${r} 0 0 1 0.5 ${h - r - 0.5} V ${r + 0.5} A ${r} ${r} 0 0 1 ${r + 0.5} 0.5 Z`;
                        }
                    }
                }
            }
            Text {
                id: dropText
                anchors.centerIn: parent
                width: Math.min(implicitWidth, parent.width - 16)
                text: qsTr("Drop PDF, EPUB or RMDOC files to upload")
                textFormat: Text.PlainText
                font: Theme.small
                color: Theme.ink2
                elide: Text.ElideRight
                opacity: Theme.disabledOpacity
            }
        }
    }
}
