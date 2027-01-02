// SPDX-License-Identifier: AGPL-3.0-or-later
pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Templates as T
import Paperline.Style

// Segmented control and tab bar (spec §4.1; the approved design's .seg groups: Grid/List, server type, inspector
// tabs). The owner writes `value` in onActivated; Left/Right move between segments.
Rectangle {
    id: seg

    property var options: []
    property string value: ""
    property bool tabs: false
    property bool fill: false
    property int segmentHeight: 36
    property string accessibleName: ""

    signal activated(string value)

    function step(from: int, delta: int) {
        const n = seg.options.length;
        if (n === 0)
            return;
        const next = ((from + delta) % n + n) % n;
        seg.activated(seg.options[next].value);
        const item = repeater.itemAt(next);
        if (item)
            item.forceActiveFocus(Qt.TabFocusReason);
    }

    implicitHeight: seg.segmentHeight + 4
    implicitWidth: row.implicitWidth + 4
    radius: Theme.radiusControl
    color: Theme.panel2
    Accessible.role: seg.tabs ? Accessible.PageTabList : Accessible.Grouping
    Accessible.name: seg.accessibleName

    Row {
        id: row
        x: 2
        y: 2
        spacing: 2

        Repeater {
            id: repeater
            // The options' COUNT, and each segment reads its option in place (G79): an owner that writes a new options
            // array for a new label (the library's tag counts) keeps every button, with its keyboard focus and hover,
            // and a click in the frame after the change lands on the button under the pointer. Only a new count
            // rebuilds the buttons.
            model: seg.options.length

            delegate: T.Button {
                id: segment

                required property int index
                // Empty for the moment an option is gone and its button not yet removed.
                readonly property var option: seg.options[segment.index] ?? ({})
                readonly property bool selected: segment.option.value === seg.value
                readonly property string tip: segment.option.toolTip ?? ""
                readonly property string glyph: segment.option.iconName ?? ""

                objectName: "segment" + segment.index
                width: seg.fill && seg.options.length > 0 ? (seg.width - 4 - 2 * (seg.options.length - 1)) / seg.options.length : implicitWidth
                height: seg.segmentHeight
                implicitWidth: Math.max(seg.segmentHeight, implicitContentWidth + 28)
                text: segment.option.text ?? ""
                hoverEnabled: true
                focusPolicy: segment.selected ? Qt.StrongFocus : Qt.NoFocus
                font: segment.selected ? Theme.bodyStrong : Theme.body
                onClicked: seg.activated(segment.option.value)
                Keys.onLeftPressed: seg.step(segment.index, -1)
                Keys.onRightPressed: seg.step(segment.index, 1)
                Accessible.role: seg.tabs ? Accessible.PageTab : Accessible.RadioButton
                Accessible.name: segment.text !== "" ? segment.text : segment.tip
                Accessible.checkable: true
                Accessible.checked: segment.selected

                background: Rectangle {
                    radius: Theme.radiusSmall
                    color: segment.selected ? Theme.surface : (segment.hovered ? Theme.accentSoft : "transparent")
                    border.width: segment.selected ? 1 : 0
                    border.color: Theme.rule

                    PlButton.FocusRing {
                        shown: segment.visualFocus
                        baseRadius: Theme.radiusSmall
                    }
                }

                contentItem: Item {
                    implicitWidth: inner.implicitWidth
                    implicitHeight: inner.implicitHeight

                    Row {
                        id: inner
                        anchors.centerIn: parent
                        spacing: 6

                        Icon {
                            anchors.verticalCenter: parent.verticalCenter
                            visible: segment.glyph !== ""
                            iconName: segment.glyph
                            color: segment.selected ? Theme.ink : Theme.ink2
                        }
                        Text {
                            anchors.verticalCenter: parent.verticalCenter
                            visible: segment.text !== ""
                            text: segment.text
                            textFormat: Text.PlainText
                            font: segment.font
                            color: segment.selected ? Theme.ink : Theme.ink2
                        }
                    }
                }

                PlToolTip {
                    visible: segment.hovered && segment.text === "" && segment.tip !== ""
                    text: segment.tip
                }
            }
        }
    }
}
