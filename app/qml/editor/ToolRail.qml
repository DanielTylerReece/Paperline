// SPDX-License-Identifier: AGPL-3.0-or-later
pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Templates as T
import Paperline
import Paperline.Style
import Paperline.Bridge

// The collapsed tool tray (spec §4.4.2 "Collapsed: slim rail (68 px)"; the approved design, Final Editor rail): the
// expand button, the six tools as icons, the current colour as a ringed 22 px swatch and the width dot, and the four
// layout toggles, separated by short rules. Read-only in M1: everything but the expand button is disabled with its
// edit class (the swatch and the dot open no popover).
Rectangle {
    id: rail

    property var tools: []
    property string toolsReason: ""
    // Bumped when a binding changes, so the shortcut texts follow a rebinding.
    property int keysRevision: 0

    signal expandRequested

    component Separator: Rectangle {
        anchors.horizontalCenter: parent ? parent.horizontalCenter : undefined
        width: 28
        height: 1
        color: Theme.rule
    }

    implicitWidth: Theme.slimRailWidth
    color: Theme.surface
    Accessible.role: Accessible.ToolBar
    Accessible.name: qsTr("Tools")

    Connections {
        target: SettingsModel

        function onShortcutsChanged() {
            rail.keysRevision += 1;
        }
    }

    Rectangle {
        anchors.right: parent.right
        width: 1
        height: parent.height
        color: Theme.rule
    }

    Flickable {
        id: scroller
        anchors.fill: parent
        anchors.rightMargin: 1
        contentWidth: width
        contentHeight: column.implicitHeight + 24
        clip: true
        boundsBehavior: Flickable.StopAtBounds

        Column {
            id: column
            y: 12
            width: scroller.width
            spacing: 2

            PlButton {
                objectName: "expandTray"
                anchors.horizontalCenter: parent.horizontalCenter
                kind: "quiet"
                iconName: "panel-left-open"
                toolTipText: qsTr("Expand tool tray")
                shortcutText: rail.keysRevision >= 0 ? SettingsModel.shortcut("toggle-tray") : ""
                onClicked: rail.expandRequested()
            }
            Item {
                width: parent.width
                height: 9

                Separator {
                    anchors.verticalCenter: parent.verticalCenter
                }
            }
            Repeater {
                model: rail.tools

                delegate: PlButton {
                    required property var modelData
                    objectName: "tool-" + modelData.id
                    anchors.horizontalCenter: parent ? parent.horizontalCenter : undefined
                    kind: "quiet"
                    iconName: modelData.icon
                    toolTipText: modelData.label
                    shortcutText: modelData.keys
                    enabled: false
                    disabledReason: modelData.reason
                }
            }
            Item {
                width: parent.width
                height: 9

                Separator {
                    anchors.verticalCenter: parent.verticalCenter
                }
            }
            // The current colour (black, the first of the format's palette) ringed in accent.
            T.Button {
                id: swatch

                readonly property string disabledReason: rail.toolsReason

                objectName: "railSwatch"
                anchors.horizontalCenter: parent.horizontalCenter
                implicitWidth: 40
                implicitHeight: 34
                enabled: false
                opacity: swatch.enabled ? 1 : Theme.disabledOpacity
                Accessible.role: Accessible.Button
                Accessible.name: qsTr("Colour: %1").arg(Theme.penPalette[0].name)
                Accessible.description: swatch.enabled ? "" : swatch.disabledReason

                background: Item {
                    Rectangle {
                        anchors.centerIn: parent
                        width: 28
                        height: 28
                        radius: 14
                        color: "transparent"
                        border.width: 2
                        border.color: Theme.accent
                    }
                    Rectangle {
                        anchors.centerIn: parent
                        width: 22
                        height: 22
                        radius: 11
                        color: Theme.penPalette[0].color
                        border.width: 1
                        border.color: Theme.rule
                    }
                }
                contentItem: Item {}
            }
            // The current width (Medium, the 8 px dot).
            T.Button {
                id: widthDot

                readonly property string disabledReason: rail.toolsReason

                objectName: "railWidth"
                anchors.horizontalCenter: parent.horizontalCenter
                implicitWidth: 40
                implicitHeight: 28
                enabled: false
                opacity: widthDot.enabled ? 1 : Theme.disabledOpacity
                Accessible.role: Accessible.Button
                Accessible.name: qsTr("Width: %1").arg(qsTr("Medium"))
                Accessible.description: widthDot.enabled ? "" : widthDot.disabledReason

                background: Item {
                    Rectangle {
                        anchors.centerIn: parent
                        width: 8
                        height: 8
                        radius: 4
                        color: Theme.ink
                    }
                }
                contentItem: Item {}
            }
            Item {
                width: parent.width
                height: 9

                Separator {
                    anchors.verticalCenter: parent.verticalCenter
                }
            }
            Repeater {
                model: [
                    {
                        id: "snap",
                        icon: "magnet",
                        text: qsTr("Snap to objects and grid"),
                        snap: true
                    },
                    {
                        id: "grid",
                        icon: "grid-3x3",
                        text: qsTr("Show grid"),
                        snap: false
                    },
                    {
                        id: "guides",
                        icon: "pl-guides",
                        text: qsTr("Show guides"),
                        snap: false
                    },
                    {
                        id: "rulers",
                        icon: "ruler",
                        text: qsTr("Show rulers"),
                        snap: false
                    }
                ]

                delegate: PlButton {
                    required property var modelData
                    objectName: "layout-" + modelData.id
                    anchors.horizontalCenter: parent ? parent.horizontalCenter : undefined
                    kind: "quiet"
                    iconName: modelData.icon
                    toolTipText: modelData.text
                    enabled: false
                    disabledReason: modelData.snap ? rail.toolsReason : Gates.layoutTools
                }
            }
        }
    }
}
