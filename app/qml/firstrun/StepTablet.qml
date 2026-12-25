// SPDX-License-Identifier: AGPL-3.0-or-later
pragma ComponentBehavior: Bound
import QtQuick
import Paperline
import Paperline.Style
import Paperline.Bridge

// Step 4, find the tablet (spec §4.8; DEV-01 LAN scan only, §20 #22): the explainer of §4.7, the address field,
// Discover (and Stop: spec §11.3, cancel is always available), the note on what discovery asks of the network (CA44),
// and the status block with "Found by" and "SSH". Searching or a refused address disables Continue; Skip for now always
// leaves (and stops a running discovery). Everything this step does on the tablet is E9's: a discovery, or choosing one
// of the hosts it listed; both only read. The host key and the password are confirmed in Settings (E8): the SSH row
// says so. The tablet's model, address and SSH banner are shown as plain text.
Item {
    id: step

    // The last address typed here that the settings refused (shown as invalid until it changes; E3's rule, E8's way).
    property string refusedAddress: ""
    readonly property bool discovering: DeviceController.state === "discovering"
    readonly property bool found: DeviceController.state === "found"
    readonly property bool addressRefused: step.refusedAddress !== "" && address.text.trim() === step.refusedAddress
    readonly property bool primaryEnabled: !step.discovering && !step.addressRefused
    readonly property string foundByText: ({
            lanScan: qsTr("Local network scan"),
            manual: qsTr("Entered manually")
        })[DeviceController.foundBy] ?? qsTr("—")
    readonly property string sshText: ({
            notChecked: qsTr("not checked"),
            waiting: qsTr("waiting"),
            reachable: qsTr("reachable"),
            authNeeded: qsTr("authentication needed"),
            hostKeyUnknown: qsTr("confirm the host key in Settings"),
            hostKeyChanged: qsTr("host key changed: confirm it in Settings")
        })[DeviceController.ssh] ?? ""
    readonly property string statusText: {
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
    // E9's messages (through Gates.device), except discovery's own (the guidance below the status, the note under
    // Discover) and the host-key prompts, whose Confirm lives in Settings (the SSH row points there).
    readonly property bool messageShown: DeviceController.message !== "" && ["notFound", "discoverNote", "confirmHostKey", "hostKeyChanged"].indexOf(DeviceController.message) < 0
    readonly property string messageText: {
        if (!step.messageShown)
            return "";
        if (DeviceController.message === "passwordNeeded")
            return qsTr("Enter the tablet's SSH password in Settings.");
        return Gates.device(DeviceController.message, DeviceController.hostKeyFingerprint);
    }

    signal next
    signal back

    // What Return does.
    function accept() {
        if (step.primaryEnabled)
            step.next();
    }

    // Skip for now: leaves the step, stopping a discovery that runs (nothing scans once first run has moved on).
    function skip() {
        if (step.discovering)
            DeviceController.cancelDiscover();
        step.next();
    }

    objectName: "stepTablet"
    implicitHeight: column.implicitHeight + 16 + footer.height

    Column {
        id: column
        width: parent.width
        spacing: 16

        Text {
            width: parent.width
            text: qsTr("Find your tablet")
            font: Theme.serif(26)
            color: Theme.ink
            wrapMode: Text.Wrap
            Accessible.role: Accessible.Heading
            Accessible.name: text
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

            Row {
                width: parent.width
                spacing: 8

                PlTextField {
                    id: address
                    objectName: "tabletAddress"
                    width: parent.width - discover.width - parent.spacing - (cancelDiscover.visible ? cancelDiscover.width + parent.spacing : 0)
                    accessibleName: qsTr("Tablet address")
                    placeholderText: qsTr("IP or hostname · leave empty to discover")
                    inputMethodHints: Qt.ImhUrlCharactersOnly | Qt.ImhNoAutoUppercase
                    invalid: step.addressRefused
                    text: SettingsModel.tabletAddress
                    // Return also reaches first run, which continues unless the address was refused.
                    onEditingFinished: step.refusedAddress = Gates.storeTabletAddress(address.text)
                }
                PlButton {
                    id: discover
                    objectName: "discover"
                    size: Theme.controlHeightLarge
                    iconName: step.discovering ? "" : "radar"
                    enabled: !step.discovering
                    disabledReason: qsTr("Discovering")
                    text: step.discovering ? qsTr("Discovering") : (DeviceController.state === "found" ? qsTr("Discover again") : (DeviceController.state === "notFound" ? qsTr("Try again") : qsTr("Discover")))
                    onClicked: DeviceController.discover()
                }
                PlButton {
                    id: cancelDiscover
                    objectName: "cancelDiscover"
                    size: Theme.controlHeightLarge
                    visible: step.discovering
                    kind: "quiet"
                    text: qsTr("Stop")
                    onClicked: DeviceController.cancelDiscover()
                }
            }
            Text {
                objectName: "addressRefused"
                width: parent.width
                visible: step.addressRefused
                text: qsTr("Enter an IP address or a host name (letters, digits, dots and hyphens).")
                font: Theme.small
                color: Theme.err
                wrapMode: Text.Wrap
                Accessible.role: Accessible.AlertMessage
                Accessible.name: text
            }
        }

        Text {
            // CA44 (P2): what discovery asks of the network and the resolver, before the user presses Discover.
            objectName: "discoverNote"
            width: parent.width
            text: Gates.device("discoverNote", "")
            textFormat: Text.PlainText
            font: Theme.small
            color: Theme.ink2
            wrapMode: Text.Wrap
            Accessible.role: Accessible.StaticText
            Accessible.name: text
        }

        Rectangle {
            // The status block (§4.7, §4.8): searching / found / not found / choose, then "Found by" and "SSH".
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
                    spacing: 10
                    visible: statusLine.text !== ""

                    ProgressRing {
                        anchors.verticalCenter: parent.verticalCenter
                        visible: step.discovering
                        diameter: 16
                        indeterminate: true
                        label: statusLine.text
                    }
                    Icon {
                        anchors.verticalCenter: parent.verticalCenter
                        visible: DeviceController.state === "found" || DeviceController.state === "notFound"
                        iconName: step.found ? "circle-check" : "triangle-alert"
                        color: step.found ? Theme.ok : Theme.err
                    }
                    Text {
                        id: statusLine
                        objectName: "deviceStatus"
                        width: parent.width - 16 - parent.spacing
                        anchors.verticalCenter: parent.verticalCenter
                        text: step.statusText
                        textFormat: Text.PlainText
                        font: Theme.bodyStrong
                        color: DeviceController.state === "found" ? Theme.ok : (DeviceController.state === "notFound" ? Theme.err : Theme.ink)
                        wrapMode: Text.Wrap
                        Accessible.role: Accessible.StaticText
                        Accessible.name: text
                    }
                }
                Text {
                    objectName: "deviceGuidance"
                    width: parent.width
                    visible: DeviceController.state === "notFound"
                    text: Gates.device("notFound", "")
                    textFormat: Text.PlainText
                    font: Theme.body
                    color: Theme.ink2
                    wrapMode: Text.Wrap
                    Accessible.role: Accessible.StaticText
                    Accessible.name: text
                }
                Flickable {
                    // The hosts discovery listed (E9 keeps at most 64): at most three rows, scrolling inside the block.
                    // It is one focus ring larger than its rows on every side, so clipping cuts no ring.
                    id: candidates

                    readonly property int ring: Theme.focusOffset + Theme.focusWidth

                    objectName: "candidates"
                    x: -candidates.ring
                    width: parent.width + 2 * candidates.ring
                    height: Math.min(contentHeight, 3 * 36 + 2 * 8 + 2 * candidates.ring)
                    visible: DeviceController.state === "multiple"
                    contentWidth: width
                    contentHeight: hosts.implicitHeight + 2 * candidates.ring
                    clip: true
                    boundsBehavior: Flickable.StopAtBounds
                    interactive: contentHeight > height

                    Flow {
                        id: hosts
                        x: candidates.ring
                        y: candidates.ring
                        width: candidates.width - 2 * candidates.ring
                        spacing: 8

                        Repeater {
                            model: DeviceController.state === "multiple" ? DeviceController.candidates : []

                            delegate: PlButton {
                                id: host

                                required property var modelData
                                required property int index

                                objectName: "candidate" + host.index
                                size: 36
                                text: host.modelData.address
                                // The SSH banner the host answered with (plain text: PlToolTip).
                                toolTipText: host.modelData.banner
                                onClicked: DeviceController.choose(host.modelData.address)
                                // A host reached with Tab scrolls into view.
                                onActiveFocusChanged: {
                                    if (host.activeFocus)
                                        candidates.contentY = Math.max(0, Math.min(host.y, candidates.contentHeight - candidates.height));
                                }
                            }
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
                        text: step.foundByText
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
                        text: step.sshText
                        textFormat: Text.PlainText
                        font: Theme.body
                        color: Theme.ink
                    }
                }
            }
        }

        Text {
            objectName: "deviceMessage"
            width: parent.width
            visible: step.messageShown
            text: step.messageText
            textFormat: Text.PlainText
            font: Theme.bodyMedium
            color: DeviceController.message === "passwordNeeded" || DeviceController.message === "noAddress" ? Theme.ink : Theme.err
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
            text: qsTr("Skip for now")
            onClicked: step.skip()
        }
        PlButton {
            objectName: "primary"
            anchors.right: parent.right
            size: Theme.controlHeightLarge
            kind: "primary"
            text: qsTr("Continue")
            returnHint: true
            enabled: step.primaryEnabled
            disabledReason: step.discovering ? qsTr("Wait until discovery has finished") : (step.addressRefused ? qsTr("Enter an IP address or a host name (letters, digits, dots and hyphens).") : "")
            onClicked: step.next()
        }
    }
}
