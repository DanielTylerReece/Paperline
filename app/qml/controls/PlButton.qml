// SPDX-License-Identifier: AGPL-3.0-or-later
import QtQuick
import QtQuick.Templates as T
import Paperline.Style

// The design system's button (spec §4.1; the approved design's .bt, .tb, .ib and .act buttons). kind: "primary" (ink
// fill), "secondary" (bg fill, rule border), "quiet" (no fill until hovered), "action" (panel2 fill, left-aligned:
// the library inspector). A checked checkable button shows the design's "on" look. A disabled button keeps its
// reason in disabledReason: it is the accessible description and Gates.reasonAt finds it under the pointer.
T.Button {
    id: control

    property string iconName: ""
    property string trailingIconName: ""
    property string kind: "secondary"
    property bool danger: false
    property bool inverse: false
    property int size: Theme.controlHeight
    property real leftRadius: Theme.radiusControl
    property real rightRadius: Theme.radiusControl
    property string toolTipText: ""
    property string shortcutText: ""
    property string disabledReason: ""
    property bool returnHint: false
    readonly property bool iconOnly: control.text === ""
    readonly property color foreground: control.danger ? Theme.err : ((control.kind === "primary" || control.inverse) ? Theme.bg : (control.checked ? Theme.accent : Theme.ink))

    // The keyboard focus ring (spec §4.1: 2 px accent, 2 px offset, keyboard focus only). Other controls use it as
    // PlButton.FocusRing inside their background.
    component FocusRing: Rectangle {
        required property bool shown
        required property real baseRadius

        x: -(Theme.focusOffset + Theme.focusWidth)
        y: -(Theme.focusOffset + Theme.focusWidth)
        width: parent ? parent.width + 2 * (Theme.focusOffset + Theme.focusWidth) : 0
        height: parent ? parent.height + 2 * (Theme.focusOffset + Theme.focusWidth) : 0
        radius: baseRadius + Theme.focusOffset + Theme.focusWidth
        color: "transparent"
        border.width: Theme.focusWidth
        border.color: Theme.accent
        visible: shown
    }

    implicitHeight: control.size
    implicitWidth: control.iconOnly ? control.size : Math.max(control.size, implicitContentWidth + leftPadding + rightPadding)
    leftPadding: control.iconOnly ? 0 : (control.kind === "action" ? 12 : 14)
    rightPadding: control.leftPadding
    topPadding: 0
    bottomPadding: 0
    hoverEnabled: true
    focusPolicy: Qt.StrongFocus
    opacity: control.enabled ? 1 : Theme.disabledOpacity
    font: control.kind === "primary" ? Theme.bodyStrong : Theme.bodyMedium

    Accessible.role: Accessible.Button
    Accessible.name: control.text !== "" ? control.text : control.toolTipText
    Accessible.description: control.enabled ? control.shortcutText : control.disabledReason
    Accessible.checkable: control.checkable
    Accessible.checked: control.checked

    background: Rectangle {
        implicitWidth: control.size
        implicitHeight: control.size
        topLeftRadius: control.leftRadius
        bottomLeftRadius: control.leftRadius
        topRightRadius: control.rightRadius
        bottomRightRadius: control.rightRadius
        color: {
            if (control.checked && control.kind !== "primary")
                return Theme.accentSoft;
            switch (control.kind) {
            case "primary":
                return Theme.ink;
            case "secondary":
                return control.hovered && control.enabled ? Theme.accentSoft : Theme.bg;
            case "action":
                return Theme.panel2;
            default:
                return control.hovered && control.enabled ? (control.inverse ? Theme.ink2 : Theme.panel2) : "transparent";
            }
        }
        border.width: (control.checked && control.kind !== "primary") ? 1.5 : ((control.kind === "secondary" || (control.kind === "action" && control.hovered)) ? 1 : 0)
        border.color: control.checked ? Theme.accent : (control.kind === "primary" ? Theme.ink : Theme.rule)

        FocusRing {
            shown: control.visualFocus
            baseRadius: Math.max(control.leftRadius, control.rightRadius)
        }
    }

    contentItem: Item {
        implicitWidth: row.implicitWidth
        implicitHeight: row.implicitHeight

        Row {
            id: row
            anchors.verticalCenter: parent.verticalCenter
            x: control.kind === "action" ? 0 : Math.round((parent.width - width) / 2)
            spacing: 8

            Icon {
                anchors.verticalCenter: parent.verticalCenter
                visible: control.iconName !== ""
                iconName: control.iconName
                color: control.foreground
            }
            Text {
                anchors.verticalCenter: parent.verticalCenter
                visible: !control.iconOnly
                text: control.text
                textFormat: Text.PlainText
                font: control.font
                color: control.foreground
                elide: Text.ElideRight
            }
            KeyCap {
                anchors.verticalCenter: parent.verticalCenter
                visible: control.returnHint
                keys: "↵"
                inverted: control.kind === "primary"
            }
            Icon {
                anchors.verticalCenter: parent.verticalCenter
                visible: control.trailingIconName !== ""
                iconName: control.trailingIconName
                color: control.kind === "primary" ? control.foreground : Theme.ink2
            }
        }
    }

    PlToolTip {
        visible: control.hovered && control.enabled && control.toolTipText !== ""
        text: control.shortcutText !== "" ? qsTr("%1 (%2)").arg(control.toolTipText).arg(control.shortcutText) : control.toolTipText
    }
}
