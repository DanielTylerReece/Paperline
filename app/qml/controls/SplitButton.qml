// SPDX-License-Identifier: AGPL-3.0-or-later
import QtQuick

// The library's split primary button (spec §4.3: "New notebook" plus a chevron menu). The chevron stays enabled when
// every menu item is disabled, so the menu can show why (menuNote).
Row {
    id: split

    property alias text: main.text
    property alias iconName: main.iconName
    property bool primaryEnabled: true
    property string disabledReason: ""
    property var menuItems: []
    property string menuNote: ""
    property string menuLabel: ""

    signal triggered
    signal menuTriggered(int index)

    spacing: 2

    PlButton {
        id: main
        objectName: "splitMain"
        kind: "primary"
        rightRadius: 0
        enabled: split.primaryEnabled
        disabledReason: split.disabledReason
        onClicked: split.triggered()
    }

    PlButton {
        id: chevron
        objectName: "splitChevron"
        kind: "primary"
        iconName: "chevron-down"
        leftRadius: 0
        width: 38
        toolTipText: split.menuLabel
        onClicked: menu.open()

        PlMenu {
            id: menu
            objectName: "splitMenu"
            x: chevron.width - menu.width
            y: chevron.height + 4
            items: split.menuItems
            note: split.menuNote
            onTriggered: index => split.menuTriggered(index)
        }
    }
}
