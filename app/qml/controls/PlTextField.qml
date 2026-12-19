// SPDX-License-Identifier: AGPL-3.0-or-later
import QtQuick
import QtQuick.Templates as T
import Paperline.Style

// Text field (the approved design's .in: 42 px, bg fill, rule border, accent border on focus). pill: the search pill
// and "Find a setting" (surface fill, fully rounded); iconName: a leading icon; invalid: err border. A password field
// sets echoMode itself and is cleared by its owner after use (spec §12.2).
T.TextField {
    id: field

    property string iconName: ""
    property bool pill: false
    property bool invalid: false
    property string accessibleName: ""

    implicitHeight: Theme.controlHeightLarge
    implicitWidth: 240
    leftPadding: field.iconName !== "" ? 12 + Theme.iconSize + 10 : 12
    rightPadding: 12
    font: Theme.body
    color: Theme.ink
    placeholderTextColor: Theme.ink2
    selectionColor: Theme.accentSoft
    selectedTextColor: Theme.ink
    verticalAlignment: TextInput.AlignVCenter
    opacity: field.enabled ? 1 : Theme.disabledOpacity
    Accessible.role: Accessible.EditableText
    Accessible.name: field.accessibleName !== "" ? field.accessibleName : field.placeholderText
    Accessible.passwordEdit: field.echoMode === TextInput.Password
    // Qt exposes no accessible name for a password edit (QQuickAccessibleAttached::name), so a password field states
    // its label as the description, as Qt's own TextField does with its placeholder.
    Accessible.description: field.echoMode === TextInput.Password ? (field.accessibleName !== "" ? field.accessibleName : field.placeholderText) : ""

    // T.TextField only holds placeholderText; a style draws it (as Qt's Basic style does, while the field is empty).
    Text {
        objectName: "placeholder"
        x: field.leftPadding
        y: field.topPadding
        width: field.width - field.leftPadding - field.rightPadding
        height: field.height - field.topPadding - field.bottomPadding
        visible: field.length === 0 && field.preeditText === ""
        text: field.placeholderText
        textFormat: Text.PlainText
        font: field.font
        color: field.placeholderTextColor
        verticalAlignment: Text.AlignVCenter
        elide: Text.ElideRight
        Accessible.ignored: true
    }

    background: Rectangle {
        radius: field.pill ? height / 2 : Theme.radiusControl
        color: field.pill ? Theme.surface : Theme.bg
        border.width: 1
        border.color: field.invalid ? Theme.err : (field.activeFocus ? Theme.accent : Theme.rule)

        Icon {
            x: 12
            anchors.verticalCenter: parent.verticalCenter
            visible: field.iconName !== ""
            iconName: field.iconName
            color: Theme.ink2
        }
    }
}
