// SPDX-License-Identifier: AGPL-3.0-or-later
pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Dialogs
import Paperline
import Paperline.Style
import Paperline.Bridge

// Account & sync (spec §4.7; ACC-04..07, ACC-10; the approved design, Final Settings, Account card). Reads SyncStatus
// and PairingController. The server type, URL and CA change only through PairingController (setServer, trustCa: it
// orders those writes with the engine restart, E4 as built), and only while unpaired; the schedule rows write
// SettingsModel. Verify library reports its result as a toast through `toast`; nothing is sent (ACC-07).
Card {
    id: card

    property string filter: ""
    // The server type the user picked here before PairingController took it (Self-hosted with no URL yet).
    property string pickedKind: ""
    property bool advancedOpen: false
    readonly property bool paired: SyncStatus.paired
    readonly property string kind: card.pickedKind !== "" ? card.pickedKind : (PairingController.serverKind === "official" ? "official" : "rmfakecloud")
    readonly property bool titleMatches: card.filter.trim() !== "" && card.title.toLowerCase().indexOf(card.filter.trim().toLowerCase()) >= 0
    readonly property bool matches: card.shows([qsTr("Self-hosted"), qsTr("Official reMarkable cloud"), qsTr("Server URL"), qsTr("Advanced"), qsTr("Custom CA certificate"), qsTr("Root write schema"), qsTr("Sync now"), qsTr("Unpair"), qsTr("Pair with a one-time code"), qsTr("Sync every"), qsTr("At startup"), qsTr("Verify library")])
    // The server PairingController shows is the one this card shows (the typed URL, or the official cloud). The probe
    // and Pair act on PairingController's server, so neither runs for a URL it refused (E8 review I1).
    readonly property bool serverShown: card.kind === "official" ? PairingController.serverKind === "official" : (PairingController.serverKind === "rmfakecloud" && PairingController.serverUrl !== "" && PairingController.serverUrl === url.text.trim())
    readonly property bool showsNotice: SyncStatus.notice !== "" && SyncStatus.notice !== "offline"
    readonly property string unpairPendingText: qsTr("Unpairing… it finishes when the keyring answers, or at the next start")

    signal toast(string text)

    // "Find a setting" (§4.7): a row shows when the filter is empty, names one of its words, or names the card.
    function shows(words: var): bool {
        const q = card.filter.trim().toLowerCase();
        return q === "" || card.titleMatches || words.some(w => w.toLowerCase().indexOf(q) >= 0);
    }

    // The toast for SyncStatus.verified (ACC-07). E4 answers (-1, 0, 0) when the check could not run: that is a
    // failure, never "-1 documents"; while the keyring cannot be read it points to Sync now (CA57).
    function verifiedText(docs: int, missing: int, corrupt: int): string {
        if (docs < 0)
            return SyncStatus.notice === "keyringLocked" ? qsTr("The check could not run: Paperline can't read the system keyring. Unlock the keyring and choose Sync now.") : qsTr("The check could not run.");
        return qsTr("Library verified: %1 documents, %2 missing, %3 unreadable").arg(docs).arg(missing).arg(corrupt);
    }

    // A local path from a dialog's file URL.
    function localPath(fileUrl: url): string {
        return decodeURIComponent(fileUrl.toString().replace(/^file:\/\//, ""));
    }

    objectName: "accountCard"
    title: qsTr("Account & sync")
    iconName: "cloud"

    Connections {
        target: SyncStatus

        function onVerified(docs: int, missing: int, corrupt: int) {
            card.toast(card.verifiedText(docs, missing, corrupt));
        }
    }

    Connections {
        target: PairingController

        function onServerKindChanged() {
            card.pickedKind = "";
        }
        function onPaired() {
            codes.clear();
        }
    }

    Segmented {
        objectName: "serverType"
        property string disabledReason: qsTr("Unpair to change the server")
        width: parent.width
        visible: card.shows([qsTr("Self-hosted"), qsTr("Official reMarkable cloud")])
        fill: true
        enabled: !card.paired
        opacity: enabled ? 1 : Theme.disabledOpacity
        accessibleName: qsTr("Sync server type")
        value: card.kind
        options: [
            {
                value: "rmfakecloud",
                text: qsTr("Self-hosted")
            },
            {
                value: "official",
                text: qsTr("Official reMarkable cloud")
            }
        ]
        onActivated: value => {
            card.pickedKind = value;
            if (value === "official")
                PairingController.setServer("official", "");
            else if (url.text.trim() !== "")
                PairingController.setServer("rmfakecloud", url.text.trim());
        }
    }

    Column {
        width: parent.width
        spacing: 6
        visible: card.kind !== "official" && card.shows([qsTr("Server URL")])

        Text {
            text: qsTr("Server URL")
            font: Theme.label
            color: Theme.ink2
        }
        PlTextField {
            id: url
            objectName: "serverUrl"
            property string disabledReason: qsTr("Unpair to change the server")
            width: parent.width
            enabled: !card.paired
            accessibleName: qsTr("Server URL")
            placeholderText: qsTr("https://rmfakecloud.example")
            text: PairingController.serverUrl
            // A new server is handed to PairingController and probed once it shows it; a URL it refuses keeps the
            // previous server, which is not probed (its answer would read as this URL's): the refusal stays shown.
            // The same server is probed again only after a failed probe, so leaving the field does not reach the
            // network each time.
            onEditingFinished: {
                const value = url.text.trim();
                if (value === "")
                    return;
                const same = value === PairingController.serverUrl && PairingController.serverKind === "rmfakecloud";
                if (!same)
                    PairingController.setServer("rmfakecloud", value);
                const shown = PairingController.serverKind === "rmfakecloud" && PairingController.serverUrl === value;
                if (shown && (!same || (PairingController.probeState !== "ok" && PairingController.probeState !== "probing")))
                    PairingController.probe();
            }
        }
        Text {
            width: parent.width
            visible: PairingController.plainHttp && card.kind !== "official"
            text: Gates.pairing("plainHttp")
            font: Theme.bodyMedium
            color: Theme.err
            wrapMode: Text.Wrap
        }
    }

    // The probe's answer and why a CA file was refused (E4: both arrive as PairingController.probeMessage ids).
    Column {
        width: parent.width
        spacing: 4
        visible: PairingController.probeMessage !== ""

        Text {
            objectName: "probeText"
            width: parent.width
            text: Gates.pairing(PairingController.probeMessage)
            textFormat: Text.PlainText
            font: Theme.body
            color: PairingController.probeMessage === "probeOk" ? Theme.ok : Theme.err
            wrapMode: Text.Wrap
            Accessible.role: Accessible.StaticText
            Accessible.name: text
        }
        Text {
            width: parent.width
            visible: PairingController.tlsFingerprint !== ""
            text: PairingController.tlsFingerprint
            textFormat: Text.PlainText
            font: Theme.small
            color: Theme.ink2
            wrapMode: Text.WrapAnywhere
        }
    }

    Column {
        width: parent.width
        spacing: 12
        visible: card.shows([qsTr("Advanced"), qsTr("Custom CA certificate"), qsTr("Root write schema")])

        PlButton {
            objectName: "advanced"
            kind: "quiet"
            text: qsTr("Advanced")
            trailingIconName: card.advancedOpen ? "chevron-up" : "chevron-down"
            Accessible.expandable: true
            Accessible.expanded: card.advancedOpen
            onClicked: card.advancedOpen = !card.advancedOpen
        }

        Column {
            objectName: "advancedRows"
            width: parent.width
            spacing: 12
            visible: card.advancedOpen

            Row {
                // The CA is the self-hosted server's (the official cloud uses the system's trust).
                width: parent.width
                spacing: 8
                visible: card.kind !== "official"

                Column {
                    width: parent.width - chooseCa.width - 8
                    spacing: 4

                    Text {
                        text: qsTr("Custom CA certificate")
                        font: Theme.label
                        color: Theme.ink2
                    }
                    Text {
                        objectName: "caFingerprint"
                        width: parent.width
                        text: PairingController.caFingerprint !== "" ? PairingController.caFingerprint : qsTr("None")
                        textFormat: Text.PlainText
                        font: Theme.small
                        color: Theme.ink
                        wrapMode: Text.WrapAnywhere
                    }
                }
                PlButton {
                    id: chooseCa
                    objectName: "chooseCa"
                    anchors.verticalCenter: parent.verticalCenter
                    text: qsTr("Choose…")
                    // Trusting a CA restarts the engine with it and probes; it does not unpair (E4 as built), so it
                    // is offered while paired too, like "Trust CA certificate…" for an untrusted server (E8 review M10).
                    onClicked: caDialog.open()
                }
            }

            Row {
                spacing: 12

                Text {
                    anchors.verticalCenter: parent.verticalCenter
                    text: qsTr("Root write schema")
                    font: Theme.label
                    color: Theme.ink2
                }
                PlSelect {
                    objectName: "writeSchema"
                    label: qsTr("Root write schema")
                    // §4.7 / §6.3.1: v3 on rmfakecloud, v4 on the official cloud; M1 writes nothing (M3).
                    value: SyncStatus.serverKind === "official" ? "v4" : "v3"
                    options: [
                        {
                            value: "v3",
                            text: qsTr("v3")
                        },
                        {
                            value: "v4",
                            text: qsTr("v4")
                        }
                    ]
                    enabled: false
                    disabledReason: Gates.writeSchema
                }
            }
        }
    }

    Rectangle {
        // The status row (the approved design's status row): dot, Connected / Offline / Not paired, the server and
        // last sync, Sync now.
        width: parent.width
        implicitHeight: statusRow.implicitHeight + 24
        radius: Theme.radiusRail
        color: Theme.panel2
        visible: card.shows([qsTr("Sync now")])

        Row {
            id: statusRow
            x: 12
            y: 12
            width: parent.width - 24
            spacing: 10

            Rectangle {
                objectName: "statusDot"
                anchors.verticalCenter: parent.verticalCenter
                width: 8
                height: 8
                radius: 4
                color: card.showsNotice ? Theme.err : (SyncStatus.connected ? Theme.ok : Theme.ink2)
            }
            Column {
                anchors.verticalCenter: parent.verticalCenter
                width: parent.width - 8 - syncNow.width - 20
                spacing: 2

                Text {
                    objectName: "statusLabel"
                    text: !SyncStatus.paired ? qsTr("Not paired") : (SyncStatus.connected ? qsTr("Connected") : qsTr("Offline"))
                    font: Theme.bodyStrong
                    color: Theme.ink
                }
                Text {
                    objectName: "statusDetail"
                    width: parent.width
                    text: {
                        if (SyncStatus.lastSync === "")
                            return SyncStatus.serverKind === "official" ? qsTr("reMarkable cloud") : qsTr("rmfakecloud");
                        return SyncStatus.serverKind === "official" ? qsTr("reMarkable cloud · last sync %1").arg(SyncStatus.lastSync) : qsTr("rmfakecloud · last sync %1").arg(SyncStatus.lastSync);
                    }
                    textFormat: Text.PlainText
                    font: Theme.body
                    color: Theme.ink2
                    elide: Text.ElideRight
                }
            }
            PlButton {
                id: syncNow
                objectName: "syncNow"
                anchors.verticalCenter: parent.verticalCenter
                size: 36
                iconName: "refresh-cw"
                text: qsTr("Sync now")
                enabled: card.paired
                disabledReason: qsTr("Sync starts once Paperline is paired with a server")
                onClicked: SyncStatus.syncNow()
            }
        }
    }

    Column {
        // A notice other than offline (§13.1; CA39: B6's cacheNotDeleted, unpairFailed, unpairRecordStuck and
        // localDataUnavailable are shown too). An untrusted certificate shows its fingerprint and a way to trust it.
        width: parent.width
        spacing: 8
        visible: card.showsNotice

        Text {
            objectName: "noticeText"
            width: parent.width
            text: card.showsNotice ? Gates.notice(SyncStatus.notice) : ""
            textFormat: Text.PlainText
            font: Theme.bodyMedium
            color: Theme.err
            wrapMode: Text.Wrap
            Accessible.role: Accessible.AlertMessage
            Accessible.name: text
        }
        Text {
            objectName: "tlsFingerprint"
            width: parent.width
            visible: SyncStatus.notice === "tlsUntrusted" && SyncStatus.tlsFingerprint !== ""
            text: SyncStatus.tlsFingerprint
            textFormat: Text.PlainText
            font: Theme.small
            color: Theme.ink2
            wrapMode: Text.WrapAnywhere
        }
        PlButton {
            objectName: "trustCa"
            visible: SyncStatus.notice === "tlsUntrusted"
            text: qsTr("Trust CA certificate…")
            onClicked: caDialog.open()
        }
    }

    Row {
        // CA39: an unpair waits for the keyring (or the next start) and says so.
        objectName: "unpairPending"
        width: parent.width
        spacing: 8
        visible: SyncStatus.unpairPending

        ProgressRing {
            anchors.verticalCenter: parent.verticalCenter
            diameter: 16
            indeterminate: true
            label: card.unpairPendingText
        }
        Text {
            anchors.verticalCenter: parent.verticalCenter
            width: parent.width - 24
            text: card.unpairPendingText
            font: Theme.body
            color: Theme.ink2
            wrapMode: Text.Wrap
        }
    }

    Row {
        // The paired account (ACC-04): name, when it was last seen, Unpair.
        width: parent.width
        spacing: 10
        visible: card.paired && card.shows([qsTr("Unpair")])

        Icon {
            anchors.verticalCenter: parent.verticalCenter
            iconName: "tablet"
            color: Theme.ink2
        }
        Column {
            anchors.verticalCenter: parent.verticalCenter
            width: parent.width - Theme.iconSize - unpair.width - 20
            spacing: 2

            Text {
                objectName: "accountName"
                width: parent.width
                text: SyncStatus.accountName
                textFormat: Text.PlainText
                font: Theme.bodyStrong
                color: Theme.ink
                elide: Text.ElideRight
            }
            Text {
                objectName: "accountSeen"
                text: SyncStatus.lastSync !== "" ? qsTr("paired · seen %1").arg(SyncStatus.lastSync) : qsTr("paired")
                textFormat: Text.PlainText
                font: Theme.body
                color: Theme.ink2
            }
        }
        PlButton {
            id: unpair
            objectName: "unpair"
            anchors.verticalCenter: parent.verticalCenter
            size: 36
            danger: true
            text: qsTr("Unpair")
            enabled: !SyncStatus.unpairPending
            disabledReason: card.unpairPendingText
            onClicked: unpairSheet.open()
        }
    }

    Column {
        // Pairing (§4.7; ACC-01): while unpaired, or when the server asks for a new pairing.
        objectName: "pairSection"
        width: parent.width
        spacing: 8
        visible: (!card.paired || SyncStatus.notice === "rePairNeeded" || SyncStatus.notice === "rePairNeededRestart") && card.shows([qsTr("Pair with a one-time code"), qsTr("Pair")])

        Text {
            text: qsTr("Pair with a one-time code")
            font: Theme.label
            color: Theme.ink2
        }
        Row {
            spacing: 12

            CodeBoxes {
                id: codes
                anchors.verticalCenter: parent.verticalCenter
                normalize: text => PairingController.normalizeCode(text)
                onSubmitted: {
                    if (pairButton.enabled)
                        pairButton.clicked();
                }
            }
            PlButton {
                id: pairButton
                objectName: "pairButton"
                anchors.verticalCenter: parent.verticalCenter
                kind: "primary"
                text: qsTr("Pair")
                enabled: card.serverShown && codes.complete && PairingController.pairState !== "pairing"
                disabledReason: !card.serverShown ? Gates.pairing("noServer") : (PairingController.pairState === "pairing" ? qsTr("Pairing…") : Gates.pairing("codeIncomplete"))
                onClicked: PairingController.pair(codes.code)
            }
            ProgressRing {
                anchors.verticalCenter: parent.verticalCenter
                visible: PairingController.pairState === "pairing"
                diameter: 16
                indeterminate: true
                label: qsTr("Pairing…")
            }
        }
        Text {
            width: parent.width
            text: qsTr("Create the 8-character code on your sync server's device page")
            font: Theme.small
            color: Theme.ink2
            wrapMode: Text.Wrap
        }
        Text {
            objectName: "pairMessage"
            width: parent.width
            visible: text !== ""
            text: Gates.pairing(PairingController.pairMessage)
            textFormat: Text.PlainText
            font: Theme.bodyMedium
            color: Theme.err
            wrapMode: Text.Wrap
            Accessible.role: Accessible.AlertMessage
            Accessible.name: text
        }
    }

    Row {
        // The schedule (§4.7, §6.6).
        width: parent.width
        spacing: 16
        visible: card.shows([qsTr("Sync every"), qsTr("At startup")])

        Text {
            anchors.verticalCenter: parent.verticalCenter
            text: qsTr("Sync every")
            font: Theme.label
            color: Theme.ink2
        }
        PlSelect {
            objectName: "syncEvery"
            anchors.verticalCenter: parent.verticalCenter
            label: qsTr("Sync every")
            value: SettingsModel.syncIntervalMin
            options: [
                {
                    value: 5,
                    text: qsTr("5 minutes")
                },
                {
                    value: 15,
                    text: qsTr("15 minutes")
                },
                {
                    value: 0,
                    text: qsTr("Manual only")
                }
            ]
            onActivated: value => SettingsModel.set("sync.interval_min", value)
        }
        PlCheckBox {
            id: atStartup
            objectName: "atStartup"
            anchors.verticalCenter: parent.verticalCenter
            text: qsTr("At startup")
            checked: SettingsModel.syncAtStartup
            onToggled: {
                SettingsModel.set("sync.at_startup", atStartup.checked);
                // A click sets `checked` itself; bind it to the setting again so later changes still show.
                atStartup.checked = Qt.binding(() => SettingsModel.syncAtStartup);
            }
        }
    }

    PlButton {
        objectName: "verifyLibrary"
        visible: card.shows([qsTr("Verify library")])
        text: qsTr("Verify library")
        enabled: card.paired
        disabledReason: qsTr("Sync starts once Paperline is paired with a server")
        onClicked: SyncStatus.verifyLibrary()
    }

    Text {
        // Where the tokens are kept (§12.2): the keyring backend's name, or that none could keep them.
        objectName: "keyringText"
        width: parent.width
        visible: text !== ""
        text: SyncStatus.keyringPersistent ? (SyncStatus.keyringBackend !== "" ? qsTr("Tokens are stored in %1").arg(SyncStatus.keyringBackend) : "") : Gates.notice("noKeyring")
        textFormat: Text.PlainText
        font: Theme.small
        color: Theme.ink2
        wrapMode: Text.Wrap
    }

    Sheet {
        id: unpairSheet
        objectName: "unpairSheet"
        title: qsTr("Unpair from this server?")

        Text {
            objectName: "unpairText"
            width: parent.width
            wrapMode: Text.Wrap
            font: Theme.body
            color: Theme.ink
            text: qsTr("Unpairing removes this server's documents from Paperline. They stay on the server and on your tablet.")
        }

        buttons: [
            PlButton {
                objectName: "cancel"
                text: qsTr("Cancel")
                onClicked: unpairSheet.close()
            },
            PlButton {
                objectName: "confirmUnpair"
                kind: "primary"
                danger: true
                text: qsTr("Unpair")
                onClicked: {
                    SyncStatus.unpair(true);
                    unpairSheet.close();
                }
            }
        ]
    }

    FileDialog {
        id: caDialog
        title: qsTr("Choose the CA certificate")
        nameFilters: [qsTr("Certificates (*.pem *.crt)"), qsTr("All files (*)")]
        onAccepted: PairingController.trustCa(card.localPath(caDialog.selectedFile))
    }
}
