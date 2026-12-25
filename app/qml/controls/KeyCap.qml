// SPDX-License-Identifier: AGPL-3.0-or-later
import QtQuick
import Paperline.Style

// A key cap (spec §4.3 search pill "Ctrl K", §4.7 shortcut rows, §4.8 "↵"). Not announced on its own: the control
// that shows it carries the keys as its accessible description (spec §4.11).
Rectangle {
    id: cap

    property string keys: ""
    property bool inverted: false

    implicitWidth: label.implicitWidth + 12
    implicitHeight: 20
    radius: Theme.radiusKey
    color: cap.inverted ? "transparent" : Theme.bg
    border.width: 1
    border.color: cap.inverted ? Theme.bg : Theme.rule
    opacity: cap.inverted ? 0.8 : 1
    Accessible.ignored: true

    Rectangle {
        visible: !cap.inverted
        anchors.bottom: parent.bottom
        anchors.horizontalCenter: parent.horizontalCenter
        width: parent.width - 2 * cap.radius
        height: 1
        color: Theme.rule
    }

    Text {
        id: label
        anchors.centerIn: parent
        text: cap.keys
        textFormat: Text.PlainText
        font: Theme.keyCap
        color: cap.inverted ? Theme.bg : Theme.ink
    }
}
