// SPDX-License-Identifier: AGPL-3.0-or-later
pragma ComponentBehavior: Bound
import QtQuick
import Paperline
import Paperline.Style
import Paperline.Bridge

// The tablet backups in the backup folder and their total size (spec §11.4 Retention: "Never deleted automatically;
// Settings shows the backups and their total size"; Task G39). Read-only: nothing here deletes or changes a backup.
// DeviceController.backups lists them newest first, at most pl-device's LIST_MAX (E9, G26); each row shows when the
// backup was taken (the card's time format, takenAt), the tablet model, whether it verified, its size, and Show folder
// (the open-folder action of the backup dialog). Sizes and the total go through Gates.backupSize: "at least" for a size
// the listing could count only in part (bytesApproximate), and for a total over such a size, over a list cut at its
// bound (backupsCut) or over a folder read only in part or not found (backupsMessage: a chosen folder that is not there,
// such as on a drive that is not connected, is not "No backups yet."). The list is read again off the GUI thread
// (E9) when it is created (Settings opens) and when a backup finishes; the core also reads it again by itself when the
// backup folder setting changes. Times, models and paths are shown as plain text. A Show folder button that Tab reaches
// below the rows shown scrolls its row into view.
Column {
    id: list

    readonly property var backups: DeviceController.backups
    // A double holds every byte count up to 2^53 exactly; a sum past that only rounds what is shown.
    readonly property real totalBytes: list.backups.reduce((sum, backup) => sum + backup.bytes, 0)
    readonly property bool totalApproximate: DeviceController.backupsCut || DeviceController.backupsMessage !== "" || list.backups.some(backup => backup.bytesApproximate)
    // Rows shown before the list scrolls, and the height of one.
    readonly property int shownRows: 5
    readonly property int rowHeight: 48

    objectName: "backupList"
    spacing: 8

    Component.onCompleted: DeviceController.refreshBackups()

    Connections {
        target: DeviceController

        function onBackupFinished(verified: bool, path: string) {
            DeviceController.refreshBackups();
        }
    }

    Item {
        width: parent.width
        height: Math.max(heading.implicitHeight, total.implicitHeight)

        Text {
            id: heading
            anchors.verticalCenter: parent.verticalCenter
            text: qsTr("Backups")
            font: Theme.label
            color: Theme.ink2
            Accessible.role: Accessible.Heading
            Accessible.name: heading.text
        }
        Text {
            id: total
            objectName: "backupsTotal"
            anchors.right: parent.right
            anchors.verticalCenter: parent.verticalCenter
            width: Math.min(implicitWidth, parent.width - heading.implicitWidth - 12)
            visible: list.backups.length > 0
            text: qsTr("Total %1").arg(Gates.backupSize(list.totalBytes, list.totalApproximate))
            textFormat: Text.PlainText
            font: Theme.bodyMedium
            color: Theme.ink
            elide: Text.ElideLeft
        }
    }

    Text {
        // The backup folder, or part of it, could not be read (E9 message id; one text per id in Gates.device).
        objectName: "backupsMessage"
        width: parent.width
        visible: DeviceController.backupsMessage !== ""
        text: Gates.device(DeviceController.backupsMessage, "")
        textFormat: Text.PlainText
        font: Theme.body
        color: Theme.err
        wrapMode: Text.Wrap
        Accessible.role: Accessible.AlertMessage
        Accessible.name: text
    }

    Text {
        objectName: "noBackups"
        width: parent.width
        visible: list.backups.length === 0 && DeviceController.backupsMessage === ""
        text: Gates.noBackups
        textFormat: Text.PlainText
        font: Theme.body
        color: Theme.ink2
        wrapMode: Text.Wrap
    }

    Rectangle {
        width: parent.width
        height: rows.height + 2
        visible: list.backups.length > 0
        radius: Theme.radiusRail
        color: Theme.panel2
        border.width: 1
        border.color: Theme.rule

        ListView {
            id: rows
            objectName: "backupRows"
            x: 1
            y: 1
            width: parent.width - 2
            height: Math.min(rows.count, list.shownRows) * list.rowHeight
            clip: true
            interactive: rows.count > list.shownRows
            boundsBehavior: Flickable.StopAtBounds
            model: list.backups
            Accessible.role: Accessible.List
            Accessible.name: heading.text

            delegate: Item {
                id: row

                required property var modelData
                required property int index
                readonly property string verifiedText: row.modelData.verified ? qsTr("Verified") : qsTr("Not verified")

                objectName: "backupRow-" + row.index
                width: ListView.view.width
                height: list.rowHeight
                Accessible.role: Accessible.ListItem
                // When it was taken, the model and whether it verified, and its size (the separator translated, as Chip's).
                Accessible.name: qsTr("%1, %2, %3").arg(taken.text).arg(details.text).arg(size.text)

                Rectangle {
                    visible: row.index > 0
                    width: parent.width
                    height: 1
                    color: Theme.rule
                }
                Column {
                    anchors.left: parent.left
                    anchors.leftMargin: 12
                    anchors.right: size.left
                    anchors.rightMargin: 8
                    anchors.verticalCenter: parent.verticalCenter
                    spacing: 2

                    Text {
                        id: taken
                        objectName: "backupTaken"
                        width: parent.width
                        text: row.modelData.takenAt
                        textFormat: Text.PlainText
                        font: Theme.bodyMedium
                        color: Theme.ink
                        elide: Text.ElideRight
                    }
                    Text {
                        id: details
                        objectName: "backupDetails"
                        width: parent.width
                        text: qsTr("%1 · %2").arg(row.modelData.model).arg(row.verifiedText)
                        textFormat: Text.PlainText
                        font: Theme.small
                        color: row.modelData.verified ? Theme.ink2 : Theme.err
                        elide: Text.ElideRight
                    }
                }
                Text {
                    id: size
                    objectName: "backupSize"
                    anchors.right: show.left
                    anchors.rightMargin: 8
                    anchors.verticalCenter: parent.verticalCenter
                    text: Gates.backupSize(row.modelData.bytes, row.modelData.bytesApproximate)
                    textFormat: Text.PlainText
                    font: Theme.body
                    color: Theme.ink
                }
                PlButton {
                    id: show
                    objectName: "showBackupFolder"
                    anchors.right: parent.right
                    anchors.rightMargin: 8
                    anchors.verticalCenter: parent.verticalCenter
                    size: 32
                    kind: "quiet"
                    iconName: "folder-open"
                    toolTipText: qsTr("Show folder")
                    Accessible.name: qsTr("Show the folder of the backup taken %1").arg(row.modelData.takenAt)
                    onClicked: Qt.openUrlExternally(Gates.fileUrl(row.modelData.path))
                    // Tab reaches the rows below the ones shown (the list's cache): the focused row scrolls into view.
                    onActiveFocusChanged: {
                        if (show.activeFocus)
                            rows.positionViewAtIndex(row.index, ListView.Contain);
                    }
                }
            }
        }
    }
}
