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
// backup (the Settings screen then reports its end). While it runs, each phase has its own line, and the bar and the
// figures sit under the phase they measure (G45); files that changed while they were copied are checked and copied
// again in a phase of their own, and a backup that still did not verify says which kinds of file changed (G46).
Sheet {
    id: dialog

    readonly property string stage: DeviceController.backupState
    readonly property bool running: dialog.stage === "estimating" || dialog.stage === "running"
    readonly property real fraction: DeviceController.backupTotal > 0 ? Math.min(1, DeviceController.backupDone / DeviceController.backupTotal) : 0
    // The phases of a running backup, in order (E9's backupPhase ids); the last runs only when files changed, once per
    // retry pass: the tablet checks its files again ("rechecking"), then the files that changed are copied again
    // ("recopying"). Both show on the last line, whose figure the passes share (G46 fix round 1).
    readonly property var phases: ["hashing", "copying", "verifying", "recopying"]
    readonly property int phaseIndex: dialog.phases.indexOf(DeviceController.backupPhase === "rechecking" ? "recopying" : DeviceController.backupPhase)
    readonly property bool rechecking: DeviceController.backupPhase === "rechecking"
    // The size estimate (E9: the total of a running backup before its first phase), kept while the phases run.
    property real estimate: 0
    // Why a backup cannot start now, or "" when it can. The Settings screen binds it to the Tablet card's
    // backupReason, the one place E9's preconditions live (a reachable tablet, a confirmed model, nothing running);
    // a dialog nobody bound refuses to start.
    property string blockedReason: qsTr("Find the tablet and check SSH first")
    // How the last backup ended (the result line, and the screen's toast when the dialog is closed).
    readonly property string resultText: {
        if (dialog.stage === "verified")
            return qsTr("Backup verified");
        if (dialog.stage === "incomplete")
            return Gates.device("incomplete", "");
        const reason = Gates.device(DeviceController.message, "");
        return reason !== "" ? reason : Gates.device("backupFailed", "");
    }

    function noteEstimate() {
        if (DeviceController.backupState === "estimating")
            dialog.estimate = 0;
        else if (DeviceController.backupState === "running" && DeviceController.backupPhase === "")
            dialog.estimate = DeviceController.backupTotal;
    }

    function phaseName(phase: string): string {
        switch (phase) {
        case "hashing":
            return qsTr("Reading checksums on the tablet");
        case "copying":
            return qsTr("Copying files");
        case "verifying":
            return qsTr("Verifying the copies");
        case "recopying":
            return qsTr("Checking again and copying the files that changed");
        default:
            return "";
        }
    }

    // How far phase `index` is: "Done" before the current phase, its figure while it runs (checksums as a percentage,
    // the retry passes as their pass and a percentage of their one figure, the other phases in bytes), nothing before
    // it starts.
    function phaseStatus(index: int): string {
        if (index < dialog.phaseIndex)
            return qsTr("Done");
        if (index > dialog.phaseIndex)
            return "";
        if (dialog.phases[index] === "hashing")
            return qsTr("%1%").arg(Math.floor(dialog.fraction * 100));
        if (dialog.phases[index] === "recopying") {
            if (dialog.rechecking)
                return qsTr("Pass %1 of %2").arg(DeviceController.backupPass).arg(DeviceController.backupPasses);
            return qsTr("Pass %1 of %2: %3%").arg(DeviceController.backupPass).arg(DeviceController.backupPasses).arg(Math.floor(dialog.fraction * 100));
        }
        if (DeviceController.backupTotal <= 0)
            return "";
        return qsTr("%1 of %2").arg(Gates.dataSize(DeviceController.backupDone)).arg(Gates.dataSize(DeviceController.backupTotal));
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
        // Holds the phase lines, whose items the Repeater makes: a test finds them from here.
        objectName: "backupRunning"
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
                text: dialog.stage === "estimating" ? qsTr("Estimating the size…") : qsTr("Backing up the tablet")
                textFormat: Text.PlainText
            }
        }
        // One line per phase: its name and how far it is, with the bar under the phase that runs.
        Repeater {
            model: dialog.stage === "running" ? dialog.phases : []

            delegate: Column {
                id: step

                required property string modelData
                required property int index
                readonly property bool current: step.index === dialog.phaseIndex

                objectName: "backupStep_" + step.modelData
                // The retry phase shows only while it runs.
                visible: step.modelData !== "recopying" || step.current
                width: parent.width
                spacing: 4
                Accessible.role: Accessible.StaticText
                Accessible.name: stepName.text + " " + stepStatus.text

                Item {
                    width: parent.width
                    height: Math.max(stepName.implicitHeight, stepStatus.implicitHeight)

                    Text {
                        id: stepName
                        objectName: "stepName"
                        anchors.left: parent.left
                        anchors.right: stepStatus.left
                        anchors.rightMargin: 8
                        text: dialog.phaseName(step.modelData)
                        textFormat: Text.PlainText
                        elide: Text.ElideRight
                        font: step.current ? Theme.bodyMedium : Theme.body
                        color: step.index > dialog.phaseIndex ? Theme.ink2 : Theme.ink
                    }
                    Text {
                        id: stepStatus
                        objectName: "stepStatus"
                        anchors.right: parent.right
                        text: dialog.phaseStatus(step.index)
                        textFormat: Text.PlainText
                        font: Theme.small
                        color: Theme.ink2
                    }
                }
                Text {
                    // While a retry pass waits for the tablet: say what it is doing.
                    objectName: "stepDetail"
                    visible: step.current && step.modelData === "recopying" && dialog.rechecking
                    width: parent.width
                    text: qsTr("The tablet is checking its files again.")
                    font: Theme.small
                    color: Theme.ink2
                    wrapMode: Text.Wrap
                }
                Item {
                    objectName: "stepBar"
                    readonly property real value: dialog.fraction
                    visible: step.current
                    width: parent.width
                    height: 4
                    Accessible.role: Accessible.ProgressBar
                    Accessible.name: stepName.text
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
            }
        }
        Text {
            objectName: "backupEstimate"
            visible: dialog.stage === "running" && dialog.estimate > 0
            text: qsTr("About %1 to copy").arg(Gates.dataSize(dialog.estimate))
            textFormat: Text.PlainText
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
            text: dialog.resultText
            textFormat: Text.PlainText
        }
    }

    // G46: which kinds of file changed during a backup that did not verify, one line each.
    Column {
        objectName: "backupChanged"
        width: parent.width
        visible: !dialog.running && dialog.stage !== "verified" && DeviceController.backupChanged.length > 0
        spacing: 4

        Repeater {
            model: DeviceController.backupChanged

            delegate: Text {
                required property string modelData

                width: parent.width
                text: Gates.device(modelData, "")
                textFormat: Text.PlainText
                font: Theme.body
                color: Theme.ink2
                wrapMode: Text.Wrap
                Accessible.role: Accessible.StaticText
                Accessible.name: text
            }
        }
    }

    Text {
        // Why Start backup is off (a disabled button inside a sheet gets no reason tooltip).
        objectName: "backupBlocked"
        width: parent.width
        visible: !dialog.running && dialog.blockedReason !== ""
        text: dialog.blockedReason
        textFormat: Text.PlainText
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
