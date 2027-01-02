// SPDX-License-Identifier: AGPL-3.0-or-later
import QtQuick
import QtQuick.Templates as T
import Paperline.Style

// Check box (spec §4.7 "At startup", §4.9 "Keep password protection").
T.CheckBox {
    id: box

    property string disabledReason: ""

    implicitHeight: 24
    implicitWidth: implicitIndicatorWidth + spacing + implicitContentWidth
    spacing: 8
    font: Theme.body
    hoverEnabled: true
    opacity: box.enabled ? 1 : Theme.disabledOpacity
    Accessible.role: Accessible.CheckBox
    Accessible.name: box.text
    Accessible.description: box.enabled ? "" : box.disabledReason

    indicator: Rectangle {
        x: 0
        y: (box.height - height) / 2
        implicitWidth: 16
        implicitHeight: 16
        radius: Theme.radiusCheck
        color: box.checked ? Theme.accent : Theme.bg
        border.width: 1
        border.color: box.checked ? Theme.accent : Theme.ink2

        Icon {
            anchors.centerIn: parent
            visible: box.checked
            iconName: "check"
            size: 12
            color: Theme.textOnAccent
        }

        PlButton.FocusRing {
            shown: box.visualFocus
            baseRadius: Theme.radiusCheck
        }
    }

    contentItem: Text {
        leftPadding: box.indicator.width + box.spacing
        verticalAlignment: Text.AlignVCenter
        text: box.text
        textFormat: Text.PlainText
        font: box.font
        color: Theme.ink
    }
}
