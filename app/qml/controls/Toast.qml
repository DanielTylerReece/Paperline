// SPDX-License-Identifier: AGPL-3.0-or-later
import QtQuick
import Paperline.Style

// One toast (spec §4.2: bottom centre, at most one action button; errors persist and can be closed). A text longer than
// one line (a path, a reason) wraps instead of losing its end.
Rectangle {
    id: toast

    required property string text
    required property string actionText
    required property bool persistent
    required property bool error

    signal action
    signal dismissed

    implicitWidth: Math.min(560, row.implicitWidth + 32)
    implicitHeight: Math.max(44, label.implicitHeight + 24)
    radius: Theme.radiusRail
    color: Theme.ink
    Accessible.role: Accessible.AlertMessage
    Accessible.name: toast.text

    Row {
        id: row
        x: 16
        anchors.verticalCenter: parent.verticalCenter
        spacing: 12

        Icon {
            anchors.verticalCenter: parent.verticalCenter
            visible: toast.error
            iconName: "triangle-alert"
            color: Theme.bg
        }
        Text {
            id: label
            objectName: "toastText"
            anchors.verticalCenter: parent.verticalCenter
            width: Math.min(implicitWidth, 400)
            text: toast.text
            textFormat: Text.PlainText
            font: Theme.bodyMedium
            color: Theme.bg
            wrapMode: Text.Wrap
            maximumLineCount: 8
            elide: Text.ElideRight
        }
        PlButton {
            objectName: "toastAction"
            anchors.verticalCenter: parent.verticalCenter
            visible: toast.actionText !== ""
            text: toast.actionText
            kind: "quiet"
            inverse: true
            size: 32
            onClicked: toast.action()
        }
        PlButton {
            objectName: "toastClose"
            anchors.verticalCenter: parent.verticalCenter
            visible: toast.persistent
            iconName: "x"
            kind: "quiet"
            inverse: true
            size: 32
            toolTipText: qsTr("Dismiss")
            onClicked: toast.dismissed()
        }
    }
}
