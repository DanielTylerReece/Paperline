// SPDX-License-Identifier: AGPL-3.0-or-later
import QtQuick
import QtQuick.Shapes
import QtQuick.Templates as T
import Paperline.Style

// Filter chip and tag chips (spec §4.3; the approved design's .chip). filter: a pill with a count, pressed = ink fill
// and bg text; tag: accentSoft fill and accent text; partial: dashed rule border, for a tag on only some of the
// selected items ("· k of n" in suffix).
T.Button {
    id: chip

    property int count: -1
    property string kind: "filter"
    property string suffix: ""
    readonly property color foreground: chip.kind === "filter" ? (chip.checked ? Theme.bg : Theme.ink2) : (chip.kind === "tag" ? Theme.accent : Theme.ink2)

    implicitHeight: chip.kind === "filter" ? Theme.chipHeight : 26
    implicitWidth: implicitContentWidth + leftPadding + rightPadding
    leftPadding: chip.kind === "filter" ? 14 : 10
    rightPadding: chip.leftPadding
    checkable: chip.kind === "filter"
    hoverEnabled: true
    focusPolicy: chip.kind === "filter" ? Qt.StrongFocus : Qt.NoFocus
    font: chip.kind === "tag" ? Theme.bodyMedium : Theme.body
    opacity: chip.enabled ? 1 : Theme.disabledOpacity

    Accessible.role: chip.kind === "filter" ? Accessible.Button : Accessible.StaticText
    Accessible.name: chip.count >= 0 ? qsTr("%1, %2").arg(chip.text).arg(chip.count) : (chip.suffix !== "" ? chip.text + " " + chip.suffix : chip.text)
    Accessible.checkable: chip.checkable
    Accessible.checked: chip.checked

    background: Item {
        Rectangle {
            anchors.fill: parent
            visible: chip.kind !== "partial"
            radius: height / 2
            color: chip.kind === "tag" ? Theme.accentSoft : (chip.checked ? Theme.ink : (chip.hovered ? Theme.panel2 : "transparent"))
            border.width: chip.kind === "filter" ? 1 : 0
            border.color: chip.checked ? Theme.ink : Theme.rule
        }

        Shape {
            anchors.fill: parent
            visible: chip.kind === "partial"

            ShapePath {
                strokeColor: Theme.rule
                strokeWidth: 1
                strokeStyle: ShapePath.DashLine
                dashPattern: [4, 3]
                fillColor: "transparent"

                PathSvg {
                    path: {
                        const w = chip.width - 1, h = chip.height - 1, r = h / 2;
                        return `M ${0.5 + r} 0.5 H ${w + 0.5 - r} A ${r} ${r} 0 0 1 ${w + 0.5 - r} ${h + 0.5} H ${0.5 + r} A ${r} ${r} 0 0 1 ${0.5 + r} 0.5 Z`;
                    }
                }
            }
        }

        PlButton.FocusRing {
            shown: chip.visualFocus
            baseRadius: chip.height / 2
        }
    }

    contentItem: Row {
        spacing: 6

        Text {
            anchors.verticalCenter: parent.verticalCenter
            text: chip.text
            textFormat: Text.PlainText
            font: chip.font
            color: chip.foreground
        }
        Text {
            anchors.verticalCenter: parent.verticalCenter
            visible: chip.count >= 0
            text: String(chip.count)
            textFormat: Text.PlainText
            font: Theme.numeric
            color: chip.foreground
        }
        Text {
            anchors.verticalCenter: parent.verticalCenter
            visible: chip.suffix !== ""
            text: chip.suffix
            textFormat: Text.PlainText
            font: chip.font
            color: chip.foreground
        }
    }
}
