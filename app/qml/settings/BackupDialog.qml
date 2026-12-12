// SPDX-License-Identifier: AGPL-3.0-or-later
pragma ComponentBehavior: Bound
import QtQuick
import Paperline
import Paperline.Style
import Paperline.Bridge

// Tablet backup (spec §4.9: destination, size estimate, progress, verification result; §13.1: a lost connection marks
// the backup incomplete, never verified, with Retry; DEV-03). Paperline only reads from the tablet (E9); the dialog says
// so and what the copy holds (CA40), and that the destination needs a POSIX file system (CA50). A backup needs a
// reachable tablet whose model was confirmed (E9, spec §11.3 step 2). Closing the dialog does not cancel a running
// backup (the Settings screen then reports its end).
Sheet {
    id: dialog

    readonly property string stage: DeviceController.backupState
    readonly property bool running: dialog.stage === "estimating" || dialog.stage === "running"
    readonly property real fraction: DeviceController.backupTotal > 0 ? Math.min(1, DeviceController.backupDone / DeviceController.backupTotal) : 0
    // The size estimate (E9: the total of a running backup before its first phase), kept while the phases run.
    property real estimate: 0
    // Why a backup cannot start now, or "" (E9: a reachable tablet, a confirmed model, no check running).
    readonly property string blockedReason: {
        if (DeviceController.ssh === "waiting")
            return qsTr("Wait until the tablet check or the backup has finished");
        if (DeviceController.ssh !== "reachable")
            return qsTr("Find the tablet and check SSH first");
        if (DeviceController.message === "notATablet")
            return Gates.device("notATablet", "");
        if (DeviceController.model === "")
            return qsTr("Find the tablet and check SSH first");
        return "";
    }

    function noteEstimate() {
        if (DeviceController.backupState === "estimating")
            dialog.estimate = 0;
        else if (DeviceController.backupState === "running" && DeviceController.backupPhase === "")
            dialog.estimate = DeviceController.backupTotal;
    }

    // A local path as a file URL (each path segment percent-encoded).
    function fileUrl(path: string): string {
        return "file://" + path.split("/").map(part => encodeURIComponent(part)).join("/");
    }

    objectName: "backupDialog"
    title: qsTr("Back up tablet")

    Component.onCompleted: dialog.noteEstimate()

    Connections {
        target: DeviceController

        function onBackupStateChanged() {
            dialog.noteEstimate();
        }
        function onBackupTotalChanged() {
            dialog.noteEstimate();
        }
        function onBackupPhaseChanged() {
            dialog.noteEstimate();
        }
    }

    Column {
        width: parent.width
        spacing: 4

        Text {
            text: qsTr("Destination")
            font: Theme.label
            color: Theme.ink2
        }
        Text {
            objectName: "backupDestination"
            width: parent.width
            text: DeviceController.backupPath !== "" ? DeviceController.backupPath : (SettingsModel.backupDir !== "" ? SettingsModel.backupDir : qsTr("the Paperline data folder"))
            textFormat: Text.PlainText
            font: Theme.body
            color: Theme.ink
            elide: Text.ElideMiddle
        }
    }

    // CA40 and the tablet-action rule: say that the backup only reads, and what the copy holds (D-1 = #6).
    Text {
        objectName: "backupReadsOnly"
        width: parent.width
        text: qsTr("Paperline only reads from the tablet; nothing on it is changed. The copy holds your notebooks and the tablet's settings in /etc, including the root password hash (/etc/shadow) and the SSH host keys; it is saved readable only by you.")
        font: Theme.small
        color: Theme.ink2
        wrapMode: Text.Wrap
        Accessible.role: Accessible.StaticText
        Accessible.name: text
    }

    // CA50 (D4 re-review; CA57): the destination must be a POSIX file system; say what FAT/exFAT breaks.
    Text {
        objectName: "backupPosixNote"
        width: parent.width
        text: qsTr("Backups need a destination on a Linux (POSIX) file system; on FAT/exFAT a name the file system rejects stops the backup and owner-only permissions cannot be kept.")
        font: Theme.small
        color: Theme.ink2
        wrapMode: Text.Wrap
        Accessible.role: Accessible.StaticText
        Accessible.name: text
    }

    Column {
        width: parent.width
        spacing: 8
        visible: dialog.running

        Row {
            spacing: 8

            ProgressRing {
                anchors.verticalCenter: parent.verticalCenter
                diameter: 16
                indeterminate: true
                label: phase.text
            }
            Text {
                id: phase
                objectName: "backupPhase"
                anchors.verticalCenter: parent.verticalCenter
                font: Theme.bodyMedium
                color: Theme.ink
                text: {
                    if (dialog.stage === "estimating")
                        return qsTr("Estimating the size…");
                    switch (DeviceController.backupPhase) {
                    case "hashing":
                        return qsTr("Reading checksums on the tablet");
                    case "verifying":
                        return qsTr("Verifying the copies");
                    default:
                        return qsTr("Copying files");
                    }
                }
            }
        }
        Item {
            objectName: "backupProgress"
            readonly property real value: dialog.fraction
            visible: dialog.stage === "running"
            width: parent.width
            height: 4
            Accessible.role: Accessible.ProgressBar
            Accessible.name: phase.text
            Accessible.description: qsTr("%1 percent").arg(Math.round(dialog.fraction * 100))

            Rectangle {
                anchors.fill: parent
                radius: 2
                color: Theme.rule
            }
            Rectangle {
                width: parent.width * dialog.fraction
                height: parent.height
                radius: 2
                color: Theme.accent
            }
        }
        Text {
            objectName: "backupEstimate"
            visible: dialog.stage === "running" && dialog.estimate > 0
            text: qsTr("About %1 to copy").arg(Gates.dataSize(dialog.estimate))
            font: Theme.small
            color: Theme.ink2
        }
        Text {
            objectName: "backupCount"
            visible: dialog.stage === "running" && DeviceController.backupPhase !== "" && DeviceController.backupTotal > 0
            text: qsTr("%1 of %2").arg(Gates.dataSize(DeviceController.backupDone)).arg(Gates.dataSize(DeviceController.backupTotal))
            font: Theme.small
            color: Theme.ink2
        }
    }

    Row {
        width: parent.width
        visible: ["verified", "failed", "incomplete"].indexOf(dialog.stage) >= 0
        spacing: 8

        Icon {
            readonly property bool verified: dialog.stage === "verified"

            anchors.verticalCenter: parent.verticalCenter
            iconName: verified ? "circle-check" : "triangle-alert"
            color: dialog.stage === "verified" ? Theme.ok : Theme.err
        }
        Text {
            id: result
            objectName: "backupResult"
            anchors.verticalCenter: parent.verticalCenter
            width: parent.width - Theme.iconSize - 8
            wrapMode: Text.Wrap
            font: Theme.bodyStrong
            color: dialog.stage === "verified" ? Theme.ok : Theme.err
            Accessible.role: Accessible.AlertMessage
            Accessible.name: result.text
            text: {
                if (dialog.stage === "verified")
                    return qsTr("Backup verified");
                if (dialog.stage === "incomplete")
                    return qsTr("Backup incomplete");
                const reason = Gates.device(DeviceController.message, "");
                return reason !== "" ? reason : Gates.device("backupFailed", "");
            }
        }
    }

    Text {
        // Why Start backup is off (a disabled button inside a sheet gets no reason tooltip).
        objectName: "backupBlocked"
        width: parent.width
        visible: !dialog.running && dialog.blockedReason !== ""
        text: dialog.blockedReason
        font: Theme.body
        color: Theme.ink2
        wrapMode: Text.Wrap
    }

    buttons: [
        PlButton {
            objectName: "closeBackup"
            text: qsTr("Close")
            onClicked: dialog.close()
        },
        PlButton {
            objectName: "showFolder"
            visible: dialog.stage === "verified" && DeviceController.backupPath !== ""
            text: qsTr("Show folder")
            onClicked: Qt.openUrlExternally(dialog.fileUrl(DeviceController.backupPath))
        },
        PlButton {
            objectName: "cancelBackup"
            visible: dialog.running
            danger: true
            text: qsTr("Cancel")
            onClicked: DeviceController.cancelBackup()
        },
        PlButton {
            objectName: "backupRetry"
            visible: !dialog.running
            kind: "primary"
            text: dialog.stage === "incomplete" ? qsTr("Retry") : (dialog.stage === "failed" ? qsTr("Try again") : qsTr("Start backup"))
            enabled: dialog.blockedReason === ""
            disabledReason: dialog.blockedReason
            onClicked: DeviceController.backup()
        }
    ]
}
