// SPDX-License-Identifier: AGPL-3.0-or-later
import QtQuick
import QtQuick.Templates as T
import Paperline.Style

// Modal dialog sheet (spec §4.2 "sheets use sheet", §4.9). Centred on its window, scrim behind, Escape closes, focus
// stays inside while open. buttons sit at the bottom right. A T.Dialog, not a bare T.Popup: Qt then gives the popup
// the Dialog role with `title` as its accessible name (an Accessible attached property is refused on a popup).
T.Dialog {
    id: sheet

    default property alias content: body.data
    property alias buttons: buttonRow.data

    parent: T.Overlay.overlay
    anchors.centerIn: parent
    width: Math.min(560, (parent ? parent.width : 608) - 48)
    // Templates size nothing themselves (a style does): the sheet is as high as its content.
    implicitHeight: sheet.contentHeight + sheet.topPadding + sheet.bottomPadding
    modal: true
    dim: true
    focus: true
    closePolicy: T.Popup.CloseOnEscape
    padding: 24

    T.Overlay.modal: Rectangle {
        color: Theme.scrim
    }

    enter: Transition {
        NumberAnimation {
            property: "opacity"
            from: 0
            to: 1
            duration: Theme.fadeMs
            easing.type: Easing.OutCubic
        }
    }

    exit: Transition {
        NumberAnimation {
            property: "opacity"
            from: 1
            to: 0
            duration: Theme.fadeMs
        }
    }

    background: Rectangle {
        color: Theme.sheet
        radius: Theme.radiusPanel
        border.width: 1
        border.color: Theme.rule
    }

    contentItem: Column {
        spacing: 16

        Text {
            objectName: "sheetTitle"
            width: parent.width
            text: sheet.title
            textFormat: Text.PlainText
            font: Theme.serif(22)
            color: Theme.ink
            wrapMode: Text.Wrap
            Accessible.role: Accessible.Heading
            Accessible.name: sheet.title
        }

        Column {
            id: body
            width: parent.width
            spacing: 12
        }

        Row {
            id: buttonRow
            anchors.right: parent.right
            spacing: 8
        }
    }
}
