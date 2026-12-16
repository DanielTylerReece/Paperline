// SPDX-License-Identifier: AGPL-3.0-or-later
import QtQuick
import QtQuick.Dialogs
import Paperline
import Paperline.Style
import Paperline.Bridge

// Step 2, the sync server (spec §4.8; ACC-10; §13.1): server type, URL with a live probe, and the probe's answers:
// unreachable, TLS untrusted (fingerprint and "Trust CA certificate…"), not an rmfakecloud, plain http. The server
// changes only through PairingController (E4 as built), and the probe and Continue act only on the server it shows,
// which must be the one this step shows (E8 review I1): a URL it refuses keeps "Choose a server first.".
Item {
    id: serverStep

    // The server type picked here before PairingController took it (Self-hosted before a URL exists).
    property string pickedKind: ""
    readonly property string kind: serverStep.pickedKind !== "" ? serverStep.pickedKind : (PairingController.serverKind === "official" ? "official" : "rmfakecloud")
    readonly property bool serverShown: serverStep.kind === "official" ? PairingController.serverKind === "official" : (PairingController.serverKind === "rmfakecloud" && PairingController.serverUrl !== "" && PairingController.serverUrl === urlField.text.trim())
    readonly property bool probeOk: PairingController.probeState === "ok"
    readonly property bool primaryEnabled: serverStep.serverShown && (serverStep.kind === "official" || serverStep.probeOk)
    // The probe line: the answer about the server shown, or why a typed address was refused.
    readonly property bool probeShown: serverStep.kind === "rmfakecloud" && PairingController.probeState !== "idle" && (serverStep.serverShown || PairingController.probeMessage === "noServer")
    // Why Continue is off (its disabled reason), or "".
    readonly property string blockedReason: {
        if (serverStep.primaryEnabled)
            return "";
        if (debounce.running || (serverStep.serverShown && PairingController.probeState === "probing"))
            return qsTr("Checking the server…");
        if (!serverStep.serverShown || PairingController.probeMessage === "")
            return Gates.pairing("noServer");
        return Gates.pairing(PairingController.probeMessage);
    }

    signal next
    signal back

    // What Return does.
    function accept() {
        if (serverStep.primaryEnabled)
            serverStep.next();
    }

    // The step is shown: the server it shows is probed once if it never was (a URL kept from an earlier first run).
    function enter() {
        if (serverStep.kind === "rmfakecloud" && serverStep.serverShown && PairingController.probeState === "idle")
            PairingController.probe();
    }

    // Hands the typed URL to PairingController and probes it once PairingController shows it. The same server is probed
    // again only after a failed probe, so leaving the field does not reach the network each time.
    function applyServer() {
        debounce.stop();
        const value = urlField.text.trim();
        if (serverStep.kind !== "rmfakecloud" || value === "")
            return;
        if (!(PairingController.serverKind === "rmfakecloud" && PairingController.serverUrl === value)) {
            PairingController.setServer("rmfakecloud", value);
            // Another spelling of the server shown changes nothing in PairingController, not even the "Choose a server
            // first." an address refused before it left: the field takes the spelling shown, and the server is chosen.
            if (PairingController.serverKind === "rmfakecloud" && serverStep.sameServer(value, PairingController.serverUrl))
                urlField.text = PairingController.serverUrl;
        }
        if (serverStep.serverShown && PairingController.probeState !== "ok" && PairingController.probeState !== "probing")
            PairingController.probe();
    }

    // Whether two addresses name the same server: scheme and host case, the default port and one trailing slash do not
    // matter, as in PairingController (pl-logic's same_server, on the parsed address). Anything else compares as typed,
    // so an address it refuses (credentials, a query) never equals the one it shows.
    function sameServer(a: string, b: string): bool {
        const plain = text => {
            const parts = /^(https?):\/\/([^\/?#]+)(.*)$/i.exec(text);
            if (!parts)
                return text;
            const scheme = parts[1].toLowerCase();
            const host = parts[2].toLowerCase().replace(scheme === "https" ? /:443$/ : /:80$/, "");
            return scheme + "://" + host + parts[3].replace(/\/$/, "");
        };
        return plain(a) === plain(b);
    }

    objectName: "stepServer"
    implicitHeight: column.implicitHeight + 16 + footer.height

    Connections {
        target: PairingController

        function onServerKindChanged() {
            serverStep.pickedKind = "";
        }
    }

    Column {
        id: column
        width: parent.width
        spacing: 16

        Text {
            width: parent.width
            text: qsTr("Connect to your sync server")
            font: Theme.serif(26)
            color: Theme.ink
            wrapMode: Text.Wrap
            Accessible.role: Accessible.Heading
            Accessible.name: text
        }

        Segmented {
            objectName: "serverType"
            width: parent.width
            fill: true
            segmentHeight: 38
            accessibleName: qsTr("Sync server type")
            value: serverStep.kind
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
                serverStep.pickedKind = value;
                if (value === "official") {
                    debounce.stop();
                    PairingController.setServer("official", "");
                } else {
                    serverStep.applyServer();
                }
            }
        }

        PlTextField {
            id: urlField
            objectName: "serverUrl"
            width: parent.width
            visible: serverStep.kind === "rmfakecloud"
            accessibleName: qsTr("Server URL")
            placeholderText: qsTr("Server URL, for example https://sync.example.com")
            inputMethodHints: Qt.ImhUrlCharactersOnly | Qt.ImhNoAutoUppercase
            text: PairingController.serverUrl
            // A live probe while typing (after a pause), at once when the field is left or Return is pressed (Return
            // then reaches first run, which continues when the server answered).
            onTextEdited: debounce.restart()
            onEditingFinished: serverStep.applyServer()
        }

        Timer {
            id: debounce
            interval: 600
            onTriggered: serverStep.applyServer()
        }

        Row {
            objectName: "probeStatus"
            width: parent.width
            visible: serverStep.probeShown
            spacing: 8

            ProgressRing {
                anchors.verticalCenter: parent.verticalCenter
                visible: PairingController.probeState === "probing"
                diameter: 16
                indeterminate: true
                label: probeMessage.text
            }
            Icon {
                anchors.verticalCenter: parent.verticalCenter
                visible: PairingController.probeState !== "probing"
                iconName: serverStep.probeOk ? "circle-check" : "triangle-alert"
                color: serverStep.probeOk ? Theme.ok : Theme.err
            }
            Text {
                id: probeMessage
                objectName: "probeMessage"
                width: parent.width - 16 - parent.spacing
                anchors.verticalCenter: parent.verticalCenter
                wrapMode: Text.Wrap
                textFormat: Text.PlainText
                font: Theme.bodyMedium
                color: PairingController.probeState === "ok" ? Theme.ok : (PairingController.probeState === "probing" ? Theme.ink2 : Theme.err)
                text: PairingController.probeState === "probing" ? qsTr("Checking the server…") : Gates.pairing(PairingController.probeMessage)
                Accessible.role: PairingController.probeState === "ok" || PairingController.probeState === "probing" ? Accessible.StaticText : Accessible.AlertMessage
                Accessible.name: text
            }
        }

        Column {
            // §13.1 TLS failure: the certificate's fingerprint and the offer to trust a CA (trusting it probes again).
            width: parent.width
            spacing: 8
            visible: serverStep.kind === "rmfakecloud" && serverStep.serverShown && PairingController.probeState === "tls"

            Text {
                objectName: "tlsFingerprint"
                width: parent.width
                visible: PairingController.tlsFingerprint !== ""
                text: PairingController.tlsFingerprint
                textFormat: Text.PlainText
                font: Theme.small
                color: Theme.ink2
                wrapMode: Text.WrapAnywhere
                Accessible.role: Accessible.StaticText
                Accessible.name: qsTr("Certificate fingerprint %1").arg(PairingController.tlsFingerprint)
            }
            PlButton {
                objectName: "trustCa"
                text: qsTr("Trust CA certificate…")
                onClicked: caDialog.open()
            }
        }

        Text {
            objectName: "plainHttpWarning"
            width: parent.width
            visible: serverStep.kind === "rmfakecloud" && serverStep.serverShown && PairingController.plainHttp
            text: Gates.pairing("plainHttp")
            font: Theme.bodyMedium
            color: Theme.err
            wrapMode: Text.Wrap
            Accessible.role: Accessible.AlertMessage
            Accessible.name: text
        }
    }

    Item {
        id: footer
        anchors.bottom: parent.bottom
        width: parent.width
        height: Theme.controlHeightLarge

        PlButton {
            objectName: "secondary"
            size: Theme.controlHeightLarge
            text: qsTr("Back")
            onClicked: serverStep.back()
        }
        PlButton {
            objectName: "primary"
            anchors.right: parent.right
            size: Theme.controlHeightLarge
            kind: "primary"
            text: qsTr("Continue")
            returnHint: true
            enabled: serverStep.primaryEnabled
            disabledReason: serverStep.blockedReason
            onClicked: serverStep.next()
        }
    }

    FileDialog {
        id: caDialog
        title: qsTr("Choose the CA certificate")
        nameFilters: [qsTr("Certificates (*.pem *.crt)"), qsTr("All files (*)")]
        onAccepted: PairingController.trustCa(Gates.localPath(caDialog.selectedFile))
    }
}
