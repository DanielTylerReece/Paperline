// SPDX-License-Identifier: AGPL-3.0-or-later
import QtQuick

// A select (spec §4.3 Sort, §4.7 Sync every, language, page size; §4.4.4 template): the current option and a
// chevron; the options open in a PlMenu. The owner writes `value` in onActivated. A disabled option keeps its `reason`
// (the menu row's accessible description and the tooltip over it).
PlButton {
    id: select

    property var options: []
    property var value
    property string label: ""
    readonly property int currentIndex: {
        for (let i = 0; i < select.options.length; ++i) {
            if (select.options[i].value === select.value)
                return i;
        }
        return -1;
    }

    signal activated(var value)

    kind: "secondary"
    trailingIconName: "chevron-down"
    text: select.currentIndex >= 0 ? select.options[select.currentIndex].text : ""
    Accessible.role: Accessible.ComboBox
    Accessible.name: select.label !== "" ? qsTr("%1: %2").arg(select.label).arg(select.text) : select.text
    onClicked: menu.open()

    PlMenu {
        id: menu
        objectName: "selectMenu"
        y: select.height + 4
        menuWidth: Math.max(select.width, 200)
        items: select.options.map((option, i) => ({
                    text: option.text,
                    enabled: option.enabled !== false,
                    checked: i === select.currentIndex,
                    reason: option.reason ?? ""
                }))
        onTriggered: index => select.activated(select.options[index].value)
    }
}
