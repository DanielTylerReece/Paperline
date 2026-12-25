// SPDX-License-Identifier: AGPL-3.0-or-later
pragma ComponentBehavior: Bound
import QtQuick
import Paperline.Style

// The one-time code (spec §4.7, §4.8; ACC-01): eight single-character boxes with a gap after the fourth, auto-advance
// and paste. One hidden TextInput holds the code, so paste and Backspace behave as in any field and assistive
// technology hears one field; the boxes only draw it. normalize is the screen's PairingController.normalizeCode
// (lower-case letters and digits, at most 8: the paste rule lives in Rust, CR-E1-4).
FocusScope {
    id: boxes

    property var normalize: function (text) {
        return text.toLowerCase();
    }
    property string accessibleName: qsTr("One-time code, 8 characters")
    readonly property string code: input.text
    readonly property bool complete: input.text.length === 8

    signal submitted

    function clear() {
        input.text = "";
    }

    implicitWidth: 8 * 40 + 7 * 6 + 8
    implicitHeight: 48

    TextInput {
        id: input
        width: 1
        height: 1
        opacity: 0
        focus: true
        inputMethodHints: Qt.ImhNoPredictiveText | Qt.ImhPreferLowercase | Qt.ImhNoAutoUppercase
        Accessible.role: Accessible.EditableText
        Accessible.name: boxes.accessibleName
        onTextChanged: {
            const normalised = boxes.normalize(input.text);
            if (normalised !== input.text)
                input.text = normalised;
            input.cursorPosition = input.text.length;
        }
        Keys.onReturnPressed: {
            if (boxes.complete)
                boxes.submitted();
        }
        Keys.onEnterPressed: {
            if (boxes.complete)
                boxes.submitted();
        }
    }

    Row {
        spacing: 6

        Repeater {
            model: 8

            delegate: Item {
                id: slot

                required property int index

                width: slot.index === 3 ? 48 : 40
                height: 48
                Accessible.ignored: true

                Rectangle {
                    width: 40
                    height: 48
                    radius: Theme.radiusControl
                    color: Theme.bg
                    border.width: 1
                    border.color: input.activeFocus && slot.index === Math.min(input.text.length, 7) ? Theme.accent : Theme.rule

                    Text {
                        anchors.centerIn: parent
                        text: input.text.charAt(slot.index)
                        textFormat: Text.PlainText
                        font: Theme.serif(19)
                        color: Theme.ink
                    }
                }

                TapHandler {
                    onTapped: input.forceActiveFocus()
                }
            }
        }
    }
}
