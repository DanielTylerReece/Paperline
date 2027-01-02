// SPDX-License-Identifier: AGPL-3.0-or-later
import QtQuick
import Paperline
import Paperline.Style
import Paperline.Bridge

// Step 5, paired (spec §4.8): "Paired with <account>" and the checklist: the server (connected or not), the first
// sync's progress, the tablet over Wi-Fi ("<address> · SSH reachable", what is left to do for a tablet found but not
// signed in to yet, or "not found, set it later in Settings"); Open library ends first run. The account, the server
// label and the tablet's address are shown as plain text.
Item {
    id: step

    readonly property bool primaryEnabled: true
    readonly property bool tabletReachable: DeviceController.address !== "" && DeviceController.ssh === "reachable" && DeviceController.message !== "notATablet"
    readonly property string syncDetail: {
        if (SyncStatus.fetchTotal > 0 && SyncStatus.fetchDone < SyncStatus.fetchTotal)
            return qsTr("%1 of %2 documents").arg(SyncStatus.fetchDone).arg(SyncStatus.fetchTotal);
        // The engine counts only while it fetches. Without a count the sync has not run yet or is finished, which reads
        // as in the library's sync card; never "0 documents".
        if (SyncStatus.fetchTotal <= 0)
            return SyncStatus.lastSync !== "" ? qsTr("Last full sync %1").arg(SyncStatus.lastSync) : qsTr("not synced yet");
        return qsTr("%n document(s)", "", SyncStatus.fetchTotal);
    }
    readonly property string tabletDetail: {
        const address = DeviceController.address;
        if (address === "")
            return qsTr("not found, set it later in Settings");
        if (DeviceController.ssh === "reachable")
            return DeviceController.message === "notATablet" ? qsTr("%1 · not a reMarkable tablet").arg(address) : qsTr("%1 · SSH reachable").arg(address);
        switch (DeviceController.ssh) {
        case "waiting":
            return qsTr("%1 · SSH waiting").arg(address);
        case "authNeeded":
            return qsTr("%1 · SSH authentication needed").arg(address);
        case "hostKeyUnknown":
            return qsTr("%1 · confirm the host key in Settings").arg(address);
        case "hostKeyChanged":
            return qsTr("%1 · host key changed: confirm it in Settings").arg(address);
        default:
            return qsTr("%1 · SSH not checked").arg(address);
        }
    }

    signal next
    signal back

    // What Return does.
    function accept() {
        step.next();
    }

    // One checklist row (the approved design's li: 12/14 padding, radius 12, panel2, an 8 px dot, the label filling,
    // the detail right-aligned in ink2).
    component Check: Rectangle {
        id: check

        property color dot: Theme.ink2
        property string label: ""
        property string detail: ""

        implicitHeight: Math.max(labelText.implicitHeight, detailText.implicitHeight) + 24
        radius: Theme.radiusRail
        color: Theme.panel2
        Accessible.role: Accessible.StaticText
        Accessible.name: qsTr("%1, %2").arg(check.label).arg(check.detail)

        Rectangle {
            x: 14
            anchors.verticalCenter: parent.verticalCenter
            width: 8
            height: 8
            radius: 4
            color: check.dot
        }
        Text {
            id: labelText
            objectName: "checkLabel"
            x: 14 + 8 + 12
            width: Math.max(0, check.width - labelText.x - 14 - detailText.width - 12)
            anchors.verticalCenter: parent.verticalCenter
            text: check.label
            textFormat: Text.PlainText
            font: Theme.body
            color: Theme.ink
            elide: Text.ElideRight
            Accessible.ignored: true
        }
        Text {
            id: detailText
            objectName: "checkDetail"
            anchors.right: parent.right
            anchors.rightMargin: 14
            anchors.verticalCenter: parent.verticalCenter
            width: Math.min(implicitWidth, (check.width - 14 - 8 - 12 - 14) * 0.6)
            horizontalAlignment: Text.AlignRight
            text: check.detail
            textFormat: Text.PlainText
            font: Theme.body
            color: Theme.ink2
            elide: Text.ElideMiddle
            Accessible.ignored: true
        }
    }

    objectName: "stepPaired"
    implicitHeight: column.implicitHeight + 16 + footer.height

    Column {
        id: column
        width: parent.width
        spacing: 16

        Text {
            objectName: "pairedTitle"
            width: parent.width
            text: qsTr("Paired with %1").arg(SyncStatus.accountName !== "" ? SyncStatus.accountName : SyncStatus.serverLabel)
            textFormat: Text.PlainText
            font: Theme.serif(26)
            color: Theme.ink
            wrapMode: Text.Wrap
            Accessible.role: Accessible.Heading
            Accessible.name: text
        }

        Column {
            width: parent.width
            spacing: 6

            Check {
                objectName: "checkServer"
                width: parent.width
                dot: SyncStatus.connected ? Theme.ok : Theme.ink2
                label: SyncStatus.serverLabel !== "" ? SyncStatus.serverLabel : qsTr("Sync server")
                detail: SyncStatus.connected ? qsTr("connected") : qsTr("not connected")
            }
            Check {
                objectName: "checkSync"
                width: parent.width
                dot: Theme.accent
                label: qsTr("First sync")
                detail: step.syncDetail
            }
            Check {
                objectName: "checkTablet"
                width: parent.width
                dot: step.tabletReachable ? Theme.ok : Theme.ink2
                label: qsTr("Tablet over Wi-Fi")
                detail: step.tabletDetail
            }
        }
    }

    Item {
        id: footer
        anchors.bottom: parent.bottom
        width: parent.width
        height: Theme.controlHeightLarge

        PlButton {
            objectName: "primary"
            anchors.right: parent.right
            size: Theme.controlHeightLarge
            kind: "primary"
            text: qsTr("Open library")
            returnHint: true
            onClicked: step.next()
        }
    }
}
