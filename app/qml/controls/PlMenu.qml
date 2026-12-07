// SPDX-License-Identifier: AGPL-3.0-or-later
pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Templates as T
import Paperline.Style

// Menu and context menu (spec §4.3 context menu, LIB-15; the select menus). Disabled items stay listed and readable;
// `note` explains why below them (one sentence for the whole menu, from Gates). Up/Down skip disabled items.
T.Popup {
    id: menu

    property var items: []
    property string note: ""
    property int menuWidth: 280

    signal triggered(int index)

    function move(from: int, delta: int) {
        const n = menu.items.length;
        for (let i = 1; i <= n; ++i) {
            const row = repeater.itemAt(((from + delta * i) % n + n) % n);
            if (row && row.enabled) {
                row.forceActiveFocus(Qt.TabFocusReason);
                return;
            }
        }
    }

    width: menu.menuWidth
    // Templates size nothing themselves (a style does): without this the popup is 0 px high, draws no background
    // and counts every press on it as outside.
    implicitHeight: menu.contentHeight + menu.topPadding + menu.bottomPadding
    padding: 6
    focus: true
    closePolicy: T.Popup.CloseOnEscape | T.Popup.CloseOnPressOutside
    onOpened: menu.move(-1, 1)

    background: Rectangle {
        color: Theme.sheet
        radius: Theme.radiusControl
        border.width: 1
        border.color: Theme.rule
    }

    // The popup itself cannot carry an Accessible attached property (Qt refuses it on a non-Item), so the content is
    // the PopupMenu inside the popup, as a ComboBox popup holds its list.
    contentItem: Column {
        Accessible.role: Accessible.PopupMenu
        spacing: 2

        Repeater {
            id: repeater
            model: menu.items

            delegate: T.Button {
                id: row

                required property var modelData
                required property int index

                objectName: "menuRow" + row.index
                width: menu.availableWidth
                height: 36
                text: row.modelData.text
                enabled: row.modelData.enabled !== false
                hoverEnabled: true
                focusPolicy: Qt.StrongFocus
                font: Theme.body
                opacity: row.enabled ? 1 : Theme.disabledOpacity
                onClicked: {
                    menu.close();
                    menu.triggered(row.index);
                }
                Keys.onUpPressed: menu.move(row.index, -1)
                Keys.onDownPressed: menu.move(row.index, 1)
                Keys.onReturnPressed: row.clicked()
                Keys.onEnterPressed: row.clicked()
                Accessible.role: Accessible.MenuItem
                Accessible.name: row.text
                Accessible.checkable: row.modelData.checked !== undefined
                Accessible.checked: row.modelData.checked === true

                background: Rectangle {
                    radius: Theme.radiusSmall
                    color: row.enabled && (row.hovered || row.activeFocus) ? Theme.panel2 : "transparent"
                }

                contentItem: Row {
                    leftPadding: 8
                    spacing: 8

                    Icon {
                        anchors.verticalCenter: parent.verticalCenter
                        iconName: "check"
                        opacity: row.modelData.checked === true ? 1 : 0
                        color: Theme.accent
                    }
                    Text {
                        anchors.verticalCenter: parent.verticalCenter
                        width: row.width - 8 - Theme.iconSize - 16 - shortcut.width - 8
                        text: row.text
                        textFormat: Text.PlainText
                        font: row.font
                        color: row.modelData.danger === true ? Theme.err : Theme.ink
                        elide: Text.ElideRight
                    }
                    Text {
                        id: shortcut
                        anchors.verticalCenter: parent.verticalCenter
                        text: row.modelData.shortcut ?? ""
                        textFormat: Text.PlainText
                        font: Theme.small
                        color: Theme.ink2
                    }
                }
            }
        }

        Text {
            visible: menu.note !== ""
            width: menu.availableWidth
            leftPadding: 8
            rightPadding: 8
            topPadding: 6
            bottomPadding: 4
            text: menu.note
            textFormat: Text.PlainText
            wrapMode: Text.Wrap
            font: Theme.small
            color: Theme.ink2
        }
    }
}
