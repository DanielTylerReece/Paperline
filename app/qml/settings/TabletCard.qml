// SPDX-License-Identifier: AGPL-3.0-or-later
pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Dialogs
import Paperline
import Paperline.Style
import Paperline.Bridge

// Tablet connection (spec §4.7; DEV-01..03; the index rule "Host key"; the approved design, Final Settings, Tablet card).
// Reads DeviceController; everything it does on the tablet is a read (E9). The password field is write-only (spec
// §12.2): it never shows a stored password, and it clears itself the moment its text is handed over. Back up opens
// the backup dialog; Reconnect is M1-disabled. Backup, Forget host key and Remove password wait while a check or a
// backup runs, and a backup needs a reachable tablet whose model was confirmed (E9, spec §11.3 step 2). Every string
// the tablet reports (model, software, banner, fingerprints) and the backup folder are shown as plain text. Under Back
// up, BackupList shows the backups in the backup folder with their total size (spec §11.4, G39).
Card {
    id: card

    property string filter: ""
    property bool replacingPassword: false
    // The last address typed here that the settings refused (shown as invalid until it changes).
    property string refusedAddress: ""
    readonly property bool titleMatches: card.filter.trim() !== "" && card.title.toLowerCase().indexOf(card.filter.trim().toLowerCase()) >= 0
    readonly property bool matches: card.shows([qsTr("Tablet address"), qsTr("Discover"), qsTr("Check tablet"), qsTr("SSH password"), qsTr("Host key"), qsTr("Backup destination"), qsTr("New notebook page size"), qsTr("Back up tablet"), qsTr("Reconnect to sync server"), qsTr("Backups")])
    readonly property string sshText: ({
            notChecked: qsTr("not checked"),
            waiting: qsTr("waiting"),
            reachable: qsTr("reachable"),
            authNeeded: qsTr("authentication needed"),
            hostKeyUnknown: qsTr("confirm the host key"),
            hostKeyChanged: qsTr("host key changed")
        })[DeviceController.ssh] ?? ""
    // A check or a backup is running (E9: no Backup, Forget or Remove meanwhile).
    readonly property bool busy: DeviceController.ssh === "waiting" || DeviceController.backupState === "estimating" || DeviceController.backupState === "running"
    readonly property string busyReason: qsTr("Wait until the tablet check or the backup has finished")
    // Why Back up is off, or "" when it can start (E9: a reachable tablet whose model was confirmed, nothing running).
    readonly property string backupReason: {
        if (card.busy)
            return card.busyReason;
        if (DeviceController.ssh !== "reachable")
            return qsTr("Find the tablet and check SSH first");
        if (DeviceController.message === "notATablet")
            return Gates.device("notATablet", "");
        if (DeviceController.model === "")
            return qsTr("Find the tablet and check SSH first");
        return "";
    }
    // Device messages shown elsewhere in the card: the host-key prompts, discovery's not-found guidance and note.
    readonly property bool messageShown: DeviceController.message !== "" && ["confirmHostKey", "hostKeyChanged", "notFound", "discoverNote"].indexOf(DeviceController.message) < 0

    signal backupRequested

    // "Find a setting" (§4.7): a row shows when the filter is empty, names one of its words, or names the card.
    function shows(words: var): bool {
        const q = card.filter.trim().toLowerCase();
        return q === "" || card.titleMatches || words.some(w => w.toLowerCase().indexOf(q) >= 0);
    }

    function savePassword() {
        if (password.text === "")
            return;
        DeviceController.setPassword(password.text);
        password.text = "";
        card.replacingPassword = false;
    }

    objectName: "tabletCard"
    title: qsTr("Tablet connection")
    iconName: "tablet"

    Connections {
        target: DeviceController

        // The changed-key sheet is open exactly while a changed key waits: a new check or a forgotten key closes
        // it, so it never describes a state that no longer holds (E8 review M5).
        function onSshChanged() {
            if (DeviceController.ssh === "hostKeyChanged")
                hostKeySheet.open();
            else
                hostKeySheet.close();
        }
    }

    Component.onCompleted: {
        if (DeviceController.ssh === "hostKeyChanged")
            hostKeySheet.open();
    }

    Text {
        width: parent.width
        text: qsTr("Reached over Wi-Fi for tablet backups, and to reconnect the tablet to your sync server after a tablet software update.")
        font: Theme.body
        color: Theme.ink2
        wrapMode: Text.Wrap
        lineHeight: 1.55
    }

    Column {
        width: parent.width
        spacing: 6
        visible: card.shows([qsTr("Tablet address"), qsTr("Discover")])

        Row {
            width: parent.width
            spacing: 8

            PlTextField {
                id: address
                objectName: "tabletAddress"
                width: parent.width - discover.width - cancelDiscover.width - (cancelDiscover.visible ? 16 : 8)
                accessibleName: qsTr("Tablet address")
                placeholderText: qsTr("IP or hostname · leave empty to discover")
                invalid: card.refusedAddress !== "" && address.text.trim() === card.refusedAddress
                text: SettingsModel.tabletAddress
                onEditingFinished: card.refusedAddress = Gates.storeTabletAddress(address.text)
            }
            PlButton {
                id: discover
                objectName: "discover"
                iconName: discover.enabled ? "radar" : ""
                enabled: DeviceController.state !== "discovering"
                disabledReason: qsTr("Discovering")
                text: DeviceController.state === "discovering" ? qsTr("Discovering") : qsTr("Discover")
                onClicked: DeviceController.discover()
            }
            PlButton {
                id: cancelDiscover
                objectName: "cancelDiscover"
                width: visible ? implicitWidth : 0
                visible: DeviceController.state === "discovering"
                kind: "quiet"
                text: qsTr("Stop")
                onClicked: DeviceController.cancelDiscover()
            }
        }
        Text {
            objectName: "addressRefused"
            width: parent.width
            visible: address.invalid
            text: qsTr("Enter an IP address or a host name (letters, digits, dots and hyphens).")
            font: Theme.small
            color: Theme.err
            wrapMode: Text.Wrap
        }
    }

    Text {
        // CA44 (P2): what discovery asks of the network and the resolver; a manual address skips the lookup.
        objectName: "discoverNote"
        width: parent.width
        visible: card.shows([qsTr("Tablet address"), qsTr("Discover")])
        text: Gates.device("discoverNote", "")
        textFormat: Text.PlainText
        font: Theme.small
        color: Theme.ink2
        wrapMode: Text.Wrap
        Accessible.role: Accessible.StaticText
        Accessible.name: text
    }

    Rectangle {
        // The status block (§4.7): found / searching / not found / choose, then "Found by" and "SSH", the model and
        // software read over SSH, and Check.
        width: parent.width
        implicitHeight: status.implicitHeight + 28
        radius: Theme.radiusRail
        color: Theme.panel2
        border.width: 1
        border.color: DeviceController.state === "found" ? Theme.ok : (DeviceController.state === "notFound" ? Theme.err : Theme.rule)

        Column {
            id: status
            x: 14
            y: 14
            width: parent.width - 28
            spacing: 10

            Row {
                width: parent.width
                spacing: 8
                visible: deviceStatus.text !== ""

                ProgressRing {
                    anchors.verticalCenter: parent.verticalCenter
                    visible: DeviceController.state === "discovering"
                    diameter: 16
                    indeterminate: true
                    label: deviceStatus.text
                }
                Text {
                    id: deviceStatus
                    objectName: "deviceStatus"
                    width: parent.width - 24
                    textFormat: Text.PlainText
                    font: Theme.bodyStrong
                    color: DeviceController.state === "found" ? Theme.ok : (DeviceController.state === "notFound" ? Theme.err : Theme.ink)
                    wrapMode: Text.Wrap
                    text: {
                        switch (DeviceController.state) {
                        case "discovering":
                            return qsTr("Searching the local network…");
                        case "found":
                            return qsTr("Found %1 at %2").arg(DeviceController.model !== "" ? DeviceController.model : qsTr("a tablet")).arg(DeviceController.address);
                        case "notFound":
                            return qsTr("Not found");
                        case "multiple":
                            return qsTr("Choose your tablet");
                        default:
                            return "";
                        }
                    }
                }
            }
            Text {
                objectName: "notFoundText"
                width: parent.width
                visible: DeviceController.state === "notFound"
                text: Gates.device("notFound", "")
                textFormat: Text.PlainText
                font: Theme.body
                color: Theme.ink2
                wrapMode: Text.Wrap
            }
            Flow {
                width: parent.width
                spacing: 8
                visible: DeviceController.state === "multiple"

                Repeater {
                    model: DeviceController.state === "multiple" ? DeviceController.candidates : []

                    delegate: PlButton {
                        required property var modelData
                        required property int index

                        objectName: "candidate-" + index
                        size: 36
                        text: modelData.address
                        // The SSH banner the host answered with (plain text: PlToolTip).
                        toolTipText: modelData.banner
                        onClicked: DeviceController.choose(modelData.address)
                    }
                }
            }
            Grid {
                columns: 2
                columnSpacing: 14
                rowSpacing: 6

                Text {
                    text: qsTr("Found by")
                    font: Theme.body
                    color: Theme.ink2
                }
                Text {
                    objectName: "foundBy"
                    text: ({
                            lanScan: qsTr("Local network scan"),
                            manual: qsTr("Entered manually")
                        })[DeviceController.foundBy] ?? qsTr("—")
                    textFormat: Text.PlainText
                    font: Theme.body
                    color: Theme.ink
                }
                Text {
                    text: qsTr("SSH")
                    font: Theme.body
                    color: Theme.ink2
                }
                Text {
                    objectName: "sshState"
                    text: card.sshText
                    textFormat: Text.PlainText
                    font: Theme.body
                    color: Theme.ink
                }
            }
            Text {
                // §11.6: the tablet's model and software, read over SSH, with when they were read.
                objectName: "deviceInfo"
                width: parent.width
                visible: DeviceController.model !== "" && DeviceController.software !== ""
                text: qsTr("%1 · software %2 · read %3").arg(DeviceController.model).arg(DeviceController.software).arg(DeviceController.infoReadAt)
                textFormat: Text.PlainText
                font: Theme.small
                color: Theme.ink2
                wrapMode: Text.Wrap
            }
            PlButton {
                // Signs in and reads the model and software (E9 check): after an address was entered, a key was
                // forgotten or the tablet was away. Discovery checks a single tablet it finds by itself.
                objectName: "checkTablet"
                size: 36
                text: qsTr("Check tablet")
                enabled: !card.busy && DeviceController.state !== "discovering"
                disabledReason: card.busy ? card.busyReason : qsTr("Wait until discovery has finished")
                onClicked: DeviceController.check()
            }
        }
    }

    Text {
        // What the last tablet action answered (E9's message ids, through Gates.device): keyring failures, a full
        // command queue, a refused read, a device that is not a tablet, sign-in problems. The host-key prompts and
        // discovery's guidance have their own place above.
        objectName: "deviceMessage"
        width: parent.width
        visible: card.messageShown
        text: card.messageShown ? Gates.device(DeviceController.message, DeviceController.hostKeyFingerprint) : ""
        textFormat: Text.PlainText
        font: Theme.bodyMedium
        color: ["noAddress", "passwordNeeded"].indexOf(DeviceController.message) >= 0 ? Theme.ink : Theme.err
        wrapMode: Text.Wrap
        Accessible.role: Accessible.AlertMessage
        Accessible.name: text
    }

    Column {
        // Host key (index rule "Host key"; §13.1 mismatch): confirm a new key, re-confirm a changed one, forget.
        width: parent.width
        spacing: 8
        visible: card.shows([qsTr("Host key")]) && (DeviceController.hostKeyFingerprint !== "" || DeviceController.ssh === "hostKeyChanged")

        Text {
            id: hostKeyMessage
            objectName: "hostKeyMessage"
            width: parent.width
            visible: DeviceController.ssh === "hostKeyUnknown"
            text: Gates.device("confirmHostKey", DeviceController.hostKeyFingerprint)
            textFormat: Text.PlainText
            font: Theme.body
            color: Theme.ink
            // Words stay whole; only a fingerprint too long for a line breaks inside (E16 goldens).
            wrapMode: Text.Wrap
        }
        PlButton {
            objectName: "trustKey"
            visible: DeviceController.ssh === "hostKeyUnknown"
            kind: "primary"
            text: qsTr("Trust this key")
            onClicked: DeviceController.acceptHostKey()
        }
        PlButton {
            objectName: "reviewKey"
            visible: DeviceController.ssh === "hostKeyChanged"
            danger: true
            text: qsTr("Review the changed key")
            onClicked: hostKeySheet.open()
        }
        Row {
            width: parent.width
            visible: DeviceController.ssh !== "hostKeyUnknown" && DeviceController.ssh !== "hostKeyChanged"
            spacing: 10

            Text {
                id: hostKeyLabel
                anchors.verticalCenter: parent.verticalCenter
                text: qsTr("Host key")
                font: Theme.label
                color: Theme.ink2
            }
            Text {
                objectName: "hostKeyFingerprint"
                anchors.verticalCenter: parent.verticalCenter
                width: Math.max(0, Math.min(implicitWidth, parent.width - hostKeyLabel.width - forgetKey.width - 20))
                text: DeviceController.hostKeyFingerprint
                textFormat: Text.PlainText
                font: Theme.small
                color: Theme.ink
                elide: Text.ElideMiddle
            }
            PlButton {
                id: forgetKey
                objectName: "forgetKey"
                anchors.verticalCenter: parent.verticalCenter
                size: 36
                text: qsTr("Forget host key")
                enabled: !card.busy
                disabledReason: card.busyReason
                onClicked: DeviceController.forgetHostKey()
            }
        }
    }

    Column {
        // The SSH password: write-only (§4.7, §12.2). Stored passwords are never shown, not even masked.
        width: parent.width
        spacing: 6
        visible: card.shows([qsTr("SSH password")])

        Text {
            text: qsTr("SSH password")
            font: Theme.label
            color: Theme.ink2
        }
        Row {
            objectName: "passwordStored"
            visible: DeviceController.hasPassword && !card.replacingPassword
            spacing: 8

            Icon {
                anchors.verticalCenter: parent.verticalCenter
                iconName: "lock"
                color: Theme.ink2
            }
            Text {
                objectName: "keyringName"
                anchors.verticalCenter: parent.verticalCenter
                text: qsTr("Stored in %1").arg(SyncStatus.keyringBackend !== "" ? SyncStatus.keyringBackend : qsTr("the keyring"))
                textFormat: Text.PlainText
                font: Theme.body
                color: Theme.ink
            }
            PlButton {
                objectName: "replacePassword"
                anchors.verticalCenter: parent.verticalCenter
                size: 36
                text: qsTr("Replace")
                onClicked: {
                    card.replacingPassword = true;
                    password.forceActiveFocus();
                }
            }
            PlButton {
                objectName: "removePassword"
                anchors.verticalCenter: parent.verticalCenter
                size: 36
                danger: true
                text: qsTr("Remove")
                enabled: !card.busy
                disabledReason: card.busyReason
                onClicked: DeviceController.removePassword()
            }
        }
        Row {
            visible: !DeviceController.hasPassword || card.replacingPassword
            width: parent.width
            spacing: 8
            // Write-only: typed text never waits in a field that is no longer shown (E8 review M6).
            onVisibleChanged: {
                if (!visible)
                    password.text = "";
            }

            PlTextField {
                id: password
                objectName: "passwordField"
                width: parent.width - save.width - cancelReplace.width - (cancelReplace.visible ? 16 : 8)
                echoMode: TextInput.Password
                accessibleName: qsTr("SSH password")
                placeholderText: qsTr("SSH password")
                onAccepted: card.savePassword()
            }
            PlButton {
                id: save
                objectName: "savePassword"
                text: qsTr("Save")
                onClicked: card.savePassword()
            }
            PlButton {
                id: cancelReplace
                width: visible ? implicitWidth : 0
                visible: card.replacingPassword
                kind: "quiet"
                text: qsTr("Cancel")
                onClicked: {
                    password.text = "";
                    card.replacingPassword = false;
                }
            }
        }
    }

    Row {
        width: parent.width
        spacing: 8
        visible: card.shows([qsTr("Backup destination")])

        Column {
            width: parent.width - choose.width - 8
            spacing: 4

            Text {
                text: qsTr("Backup destination")
                font: Theme.label
                color: Theme.ink2
            }
            Text {
                objectName: "backupDir"
                width: parent.width
                text: SettingsModel.backupDir !== "" ? SettingsModel.backupDir : qsTr("the Paperline data folder")
                textFormat: Text.PlainText
                font: Theme.body
                color: Theme.ink
                elide: Text.ElideMiddle
            }
        }
        PlButton {
            id: choose
            objectName: "chooseBackupDir"
            anchors.verticalCenter: parent.verticalCenter
            text: qsTr("Choose…")
            onClicked: folderDialog.open()
        }
    }

    Column {
        width: parent.width
        spacing: 6
        visible: card.shows([qsTr("New notebook page size")])

        Text {
            text: qsTr("New notebook page size")
            font: Theme.label
            color: Theme.ink2
        }
        PlSelect {
            objectName: "pageSize"
            label: qsTr("New notebook page size")
            // SET-03: with no size chosen, the detected tablet's (DeviceController.defaultPageSize, from pl-device).
            value: SettingsModel.pageSize !== "" ? SettingsModel.pageSize : DeviceController.defaultPageSize
            options: [
                {
                    value: "rm2",
                    text: qsTr("reMarkable 1/2 (1404×1872)")
                },
                {
                    value: "rmpp",
                    text: qsTr("Paper Pro (1620×2160)")
                },
                {
                    value: "rmppm",
                    text: qsTr("Paper Pro Move (954×1696)")
                }
            ]
            onActivated: value => SettingsModel.set("notebook.page_size", value)
        }
        Text {
            // Nothing reads the size in M1 (controller ruling, E8 review M11): the select says so.
            objectName: "pageSizeNote"
            width: parent.width
            text: Gates.newNotebooks
            textFormat: Text.PlainText
            font: Theme.small
            color: Theme.ink2
            wrapMode: Text.Wrap
        }
    }

    Row {
        spacing: 8
        visible: card.shows([qsTr("Back up tablet"), qsTr("Reconnect to sync server")])

        PlButton {
            objectName: "backupButton"
            text: qsTr("Back up tablet")
            enabled: card.backupReason === ""
            disabledReason: card.backupReason
            onClicked: card.backupRequested()
        }
        PlButton {
            objectName: "reconnectButton"
            text: qsTr("Reconnect to sync server")
            enabled: false
            disabledReason: Gates.proxyRepair
        }
    }

    BackupList {
        // Spec §11.4: the backups in the backup folder and their total size (G39), under the action that makes them.
        width: parent.width
        visible: card.shows([qsTr("Backups")])
    }

    Sheet {
        id: hostKeySheet
        objectName: "hostKeySheet"
        title: qsTr("The tablet's SSH key changed")

        Text {
            objectName: "hostKeyText"
            width: parent.width
            wrapMode: Text.Wrap
            textFormat: Text.PlainText
            font: Theme.body
            color: Theme.ink
            text: Gates.device("hostKeyChanged", DeviceController.hostKeyFingerprint)
        }
        Grid {
            columns: 2
            columnSpacing: 14
            rowSpacing: 6

            Text {
                text: qsTr("Previous key")
                font: Theme.label
                color: Theme.ink2
            }
            Text {
                objectName: "previousKey"
                text: DeviceController.previousHostKeyFingerprint
                textFormat: Text.PlainText
                font: Theme.small
                color: Theme.ink
            }
            Text {
                text: qsTr("New key")
                font: Theme.label
                color: Theme.ink2
            }
            Text {
                objectName: "newKey"
                text: DeviceController.hostKeyFingerprint
                textFormat: Text.PlainText
                font: Theme.small
                color: Theme.ink
            }
        }

        buttons: [
            PlButton {
                objectName: "keepRefusing"
                text: qsTr("Keep refusing")
                onClicked: hostKeySheet.close()
            },
            PlButton {
                objectName: "trustNewKey"
                kind: "primary"
                text: qsTr("Trust the new key")
                onClicked: {
                    DeviceController.acceptHostKey();
                    hostKeySheet.close();
                }
            }
        ]
    }

    FolderDialog {
        id: folderDialog
        title: qsTr("Choose the backup folder")
        onAccepted: SettingsModel.set("tablet.backup_dir", DialogPath.chosen(folderDialog.selectedFolder, folderDialog.currentFolder))
    }
}
