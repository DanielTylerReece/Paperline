// SPDX-License-Identifier: AGPL-3.0-or-later
import QtQuick
import Paperline
import Paperline.Style

// Step 1, welcome (spec §4.8; the approved design, Final Pairing): the app mark, "Paperline" and the tagline; the footer
// says "Open source · AGPL-3.0" and offers Set up. The footer sits at the bottom of whatever height the card gives.
Item {
    id: step

    readonly property bool primaryEnabled: true

    signal next
    signal back

    // What Return does.
    function accept() {
        step.next();
    }

    objectName: "stepWelcome"
    implicitHeight: column.implicitHeight + 16 + footer.height

    Column {
        id: column
        width: parent.width
        spacing: 16

        Item {
            // The app mark: the page in ink, the stroke in accent (as in the icon rail).
            width: 56
            height: 56
            Accessible.ignored: true

            Icon {
                iconName: "pl-mark-page"
                size: 56
                color: Theme.ink
            }
            Icon {
                iconName: "pl-mark-stroke"
                size: 56
                color: Theme.accent
            }
        }
        Text {
            width: parent.width
            text: qsTr("Paperline")
            font: Theme.serif(36)
            color: Theme.ink
            Accessible.role: Accessible.Heading
            Accessible.name: text
        }
        Text {
            width: parent.width
            text: qsTr("Notebooks, PDFs and EPUBs from your tablet, editable and searchable on your Linux desktop.")
            font: Theme.body
            color: Theme.ink2
            wrapMode: Text.Wrap
            lineHeight: 1.55
        }
    }

    Item {
        id: footer
        anchors.bottom: parent.bottom
        width: parent.width
        height: Theme.controlHeightLarge

        Text {
            anchors.verticalCenter: parent.verticalCenter
            text: qsTr("Open source · AGPL-3.0")
            font: Theme.small
            color: Theme.ink2
        }
        PlButton {
            objectName: "primary"
            anchors.right: parent.right
            size: Theme.controlHeightLarge
            kind: "primary"
            text: qsTr("Set up")
            returnHint: true
            onClicked: step.next()
        }
    }
}
