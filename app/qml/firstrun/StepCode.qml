// SPDX-License-Identifier: AGPL-3.0-or-later
import QtQuick
import Paperline
import Paperline.Style
import Paperline.Bridge

// Step 3, the one-time code (spec §4.8; ACC-01): eight boxes (auto-advance, paste, lower-cased by
// PairingController.normalizeCode), Pair at eight characters, and the pairing's errors (a code the server did not
// accept, a sync 1.0 account, anything else). There is no next() here: first run moves on at PairingController.paired.
// A pairing can end in an error with the installation paired all the same: a sync 1.0 account, or a used code whose
// first user token failed. Back would lead nowhere then (the server is not edited while paired), so the error stays and
// Back becomes "Open library", where the notice and Sync now are.
Item {
    id: step

    readonly property bool pairing: PairingController.pairState === "pairing"
    readonly property bool primaryEnabled: codes.complete && !step.pairing
    // Paired without PairingController.paired: the step offers the library instead of Back.
    readonly property bool offersLibrary: SyncStatus.paired && !step.pairing

    signal next
    signal back
    signal openLibrary

    // What Return does: pairs when Pair is enabled.
    function accept() {
        if (step.primaryEnabled)
            PairingController.pair(codes.code);
    }

    // What the secondary button and Escape do.
    function leave() {
        if (step.offersLibrary)
            step.openLibrary();
        else
            step.back();
    }

    objectName: "stepCode"
    implicitHeight: column.implicitHeight + 16 + footer.height
    onVisibleChanged: {
        if (step.visible)
            codes.forceActiveFocus();
    }

    Connections {
        target: PairingController

        // A code works once: a later pairing (after unpairing) starts from empty boxes.
        function onPaired() {
            codes.clear();
        }
    }

    Column {
        id: column
        width: parent.width
        spacing: 16

        Text {
            width: parent.width
            text: Gates.pairing("codeIncomplete")
            textFormat: Text.PlainText
            font: Theme.serif(26)
            color: Theme.ink
            wrapMode: Text.Wrap
            Accessible.role: Accessible.Heading
            Accessible.name: text
        }
        Text {
            objectName: "codeHint"
            width: parent.width
            // OD-E7-1: the official cloud's codes come from the reMarkable account's device page.
            text: PairingController.serverKind === "official" ? qsTr("Create it on your reMarkable account's device page. It works once.") : qsTr("Create it on your sync server's device page. It works once.")
            textFormat: Text.PlainText
            font: Theme.body
            color: Theme.ink2
            wrapMode: Text.Wrap
            lineHeight: 1.55
        }
        CodeBoxes {
            id: codes
            objectName: "codeBoxes"
            normalize: text => PairingController.normalizeCode(text)
            onSubmitted: step.accept()
        }
        Text {
            objectName: "pairError"
            width: parent.width
            visible: ["codeRejected", "sync10", "error"].indexOf(PairingController.pairState) >= 0 && text !== ""
            text: {
                // E4's sync 1.0 text asks to press Sync now, which first run does not have.
                if (PairingController.pairMessage === "sync10")
                    return qsTr("This account uses sync 1.0, which Paperline does not support. Turn on sync 1.5 for it on the server, then open the library and choose Sync now there.");
                // E4's text says that pairing failed, which is untrue while paired.
                if (step.offersLibrary && PairingController.pairMessage === "pairError")
                    return qsTr("Paperline is paired with this server, but your account could not be loaded yet. Open the library to see the sync status.");
                return Gates.pairing(PairingController.pairMessage);
            }
            textFormat: Text.PlainText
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
            text: step.offersLibrary ? qsTr("Open library") : qsTr("Back")
            onClicked: step.leave()
        }
        Row {
            anchors.right: parent.right
            height: parent.height
            spacing: 10

            ProgressRing {
                anchors.verticalCenter: parent.verticalCenter
                visible: step.pairing
                diameter: 16
                indeterminate: true
                label: qsTr("Pairing…")
            }
            PlButton {
                objectName: "primary"
                anchors.verticalCenter: parent.verticalCenter
                size: Theme.controlHeightLarge
                kind: "primary"
                text: step.pairing ? qsTr("Pairing…") : qsTr("Pair")
                returnHint: true
                enabled: step.primaryEnabled
                disabledReason: step.pairing ? qsTr("Pairing…") : Gates.pairing("codeIncomplete")
                onClicked: step.accept()
            }
        }
    }
}
