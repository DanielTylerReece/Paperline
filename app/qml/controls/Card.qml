// SPDX-License-Identifier: AGPL-3.0-or-later
import QtQuick
import Paperline.Style

// Settings card (spec §4.7: surface, 16 px radius, 20 px padding; the approved design's .card and .ch title in Source
// Serif 20/600 with an icon). headerRight holds buttons placed at the title row's right (Reset all, the keyring note).
Rectangle {
    id: card

    property string title: ""
    property string iconName: ""
    default property alias content: body.data
    property alias headerRight: headerRightSlot.data

    implicitWidth: Theme.settingsColumnMin
    implicitHeight: column.implicitHeight + 40
    radius: Theme.radiusPanel
    color: Theme.surface
    border.width: 1
    border.color: Theme.rule
    Accessible.role: Accessible.Grouping
    Accessible.name: card.title

    Column {
        id: column
        x: 20
        y: 20
        width: parent.width - 40
        spacing: 16

        Item {
            width: parent.width
            height: Math.max(titleRow.implicitHeight, headerRightSlot.implicitHeight)

            Row {
                id: titleRow
                anchors.verticalCenter: parent.verticalCenter
                spacing: 10

                Icon {
                    anchors.verticalCenter: parent.verticalCenter
                    visible: card.iconName !== ""
                    iconName: card.iconName
                }
                Text {
                    anchors.verticalCenter: parent.verticalCenter
                    text: card.title
                    textFormat: Text.PlainText
                    font: Theme.serif(20)
                    color: Theme.ink
                    Accessible.role: Accessible.Heading
                    Accessible.name: card.title
                }
            }

            Row {
                id: headerRightSlot
                anchors.right: parent.right
                anchors.verticalCenter: parent.verticalCenter
                spacing: 8
            }
        }

        Column {
            id: body
            width: parent.width
            spacing: 16
        }
    }
}
