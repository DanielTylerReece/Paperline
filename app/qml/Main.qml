// SPDX-License-Identifier: AGPL-3.0-or-later
import QtQuick
import Paperline
import Paperline.Style
import Paperline.Bridge

Window {
    id: root

    width: 1100
    height: 800
    minimumWidth: 840
    minimumHeight: 800
    visible: true
    title: qsTr("Paperline")
    color: Theme.bg

    Rectangle {
        id: desk
        objectName: "desk"
        anchors.fill: parent
        anchors.margins: 24
        radius: 14
        color: Theme.desk

        Rectangle {
            id: page
            objectName: "page"
            anchors.centerIn: parent
            // Largest 3:4 page that leaves 24 px of desk on every side.
            height: Math.min(parent.height - 48, (parent.width - 48) * 4 / 3)
            width: height * 3 / 4 // a reMarkable 2 page is 1404 x 1872 px
            color: Theme.paper
            border.color: Theme.rule

            PageCanvas {
                id: canvas
                objectName: "canvas"
                anchors.fill: parent
            }
        }
    }

    Text {
        objectName: "versionLabel"
        anchors.right: parent.right
        anchors.bottom: parent.bottom
        anchors.margins: 8
        text: qsTr("Paperline %1").arg(AppInfo.version)
        color: Theme.ink2
        font.pixelSize: 11
    }
}
