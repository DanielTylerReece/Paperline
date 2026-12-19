// SPDX-License-Identifier: AGPL-3.0-or-later
pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Templates as T
import Paperline
import Paperline.Style
import Paperline.Bridge

// Left tool tray (spec §4.4.2; the approved design, Final Editor tray: 248 px, surface, rule right border, padding
// 12/16/16, sections 16 apart, section labels in Theme.label). Read-only in M1: every tool, pen, colour, width and
// layout control is present and disabled with its edit class (spec §3, §4.4.7); the collapse button works.
// `tools` is [{id, icon, label, keys, reason}]; `toolsReason` is the class reason of pens, colours and widths.
Rectangle {
    id: tray

    property var tools: []
    property string toolsReason: ""
    // Bumped when a binding changes, so the shortcut texts follow a rebinding.
    property int keysRevision: 0

    signal collapseRequested

    // A pen tile: its icon over an 11 px label (the design's 56 px tiles, radius 10).
    component Tile: T.Button {
        id: tile

        property string iconName: ""
        property string accessibleName: ""
        property string disabledReason: ""

        implicitWidth: 56
        implicitHeight: 56
        hoverEnabled: true
        focusPolicy: Qt.StrongFocus
        opacity: tile.enabled ? 1 : Theme.disabledOpacity
        Accessible.role: Accessible.Button
        Accessible.name: tile.accessibleName !== "" ? tile.accessibleName : tile.text
        Accessible.description: tile.enabled ? "" : tile.disabledReason

        background: Rectangle {
            radius: Theme.radiusControl
            color: tile.hovered && tile.enabled ? Theme.panel2 : "transparent"
            border.width: 1
            border.color: Theme.rule

            PlButton.FocusRing {
                shown: tile.visualFocus
                baseRadius: Theme.radiusControl
            }
        }

        contentItem: Column {
            spacing: 4
            topPadding: 8

            Icon {
                anchors.horizontalCenter: parent.horizontalCenter
                iconName: tile.iconName
            }
            Text {
                width: tile.width - 4
                horizontalAlignment: Text.AlignHCenter
                text: tile.text
                textFormat: Text.PlainText
                font: Theme.railLabel
                color: Theme.ink2
                elide: Text.ElideRight
            }
        }
    }

    // A colour swatch (28 px circle with a rule border).
    component Swatch: T.Button {
        id: swatch

        property color swatchColor: Theme.ink
        property string disabledReason: ""

        implicitWidth: 28
        implicitHeight: 28
        focusPolicy: Qt.StrongFocus
        opacity: swatch.enabled ? 1 : Theme.disabledOpacity
        Accessible.role: Accessible.Button
        Accessible.name: swatch.text
        Accessible.description: swatch.enabled ? "" : swatch.disabledReason

        background: Rectangle {
            radius: width / 2
            color: swatch.swatchColor
            border.width: 1
            border.color: Theme.rule

            PlButton.FocusRing {
                shown: swatch.visualFocus
                baseRadius: 14
            }
        }
        contentItem: Item {}
    }

    // A pen width (a dot of `dot` px).
    component WidthDot: T.Button {
        id: widthDot

        property int dot: 8
        property string disabledReason: ""

        implicitWidth: 36
        implicitHeight: 36
        focusPolicy: Qt.StrongFocus
        opacity: widthDot.enabled ? 1 : Theme.disabledOpacity
        Accessible.role: Accessible.Button
        Accessible.name: widthDot.text
        Accessible.description: widthDot.enabled ? "" : widthDot.disabledReason

        background: Rectangle {
            radius: Theme.radiusControl
            color: "transparent"
            border.width: 1
            border.color: Theme.rule

            PlButton.FocusRing {
                shown: widthDot.visualFocus
                baseRadius: Theme.radiusControl
            }
        }
        contentItem: Item {
            Rectangle {
                anchors.centerIn: parent
                width: widthDot.dot
                height: widthDot.dot
                radius: widthDot.dot / 2
                color: Theme.ink
            }
        }
    }

    implicitWidth: Theme.trayWidth
    color: Theme.surface
    Accessible.role: Accessible.ToolBar
    Accessible.name: qsTr("Tools")

    Connections {
        target: SettingsModel

        function onShortcutsChanged() {
            tray.keysRevision += 1;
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
        contentHeight: column.implicitHeight + 28
        clip: true
        boundsBehavior: Flickable.StopAtBounds

        Column {
            id: column
            x: 16
            y: 12
            width: scroller.width - 32
            spacing: 16

            // The top line: "Tool" and the current tool, and the collapse button.
            Item {
                width: parent.width
                height: 36

                Row {
                    anchors.verticalCenter: parent.verticalCenter
                    spacing: 8

                    Text {
                        anchors.verticalCenter: parent.verticalCenter
                        text: qsTr("Tool")
                        textFormat: Text.PlainText
                        font: Theme.label
                        color: Theme.ink2
                    }
                    Text {
                        objectName: "currentTool"
                        anchors.verticalCenter: parent.verticalCenter
                        text: qsTr("Read-only")
                        textFormat: Text.PlainText
                        font: Theme.bodyMedium
                        color: Theme.ink
                        Accessible.role: Accessible.StaticText
                        Accessible.name: text
                    }
                }
                PlButton {
                    objectName: "collapseTray"
                    anchors.right: parent.right
                    anchors.verticalCenter: parent.verticalCenter
                    kind: "secondary"
                    size: 36
                    iconName: "panel-left-close"
                    toolTipText: qsTr("Collapse tool tray")
                    shortcutText: tray.keysRevision >= 0 ? SettingsModel.shortcut("toggle-tray") : ""
                    onClicked: tray.collapseRequested()
                }
            }

            // The tool row (6).
            Grid {
                columns: 6
                spacing: 2
                Accessible.role: Accessible.Grouping
                Accessible.name: qsTr("Tool")

                Repeater {
                    model: tray.tools

                    delegate: PlButton {
                        required property var modelData
                        objectName: "tool-" + modelData.id
                        width: (column.width - 10) / 6
                        kind: "quiet"
                        iconName: modelData.icon
                        toolTipText: modelData.label
                        shortcutText: modelData.keys
                        enabled: false
                        disabledReason: modelData.reason
                    }
                }
            }

            // Pens (DRAW-01: the ninth tile is Shader, the spec's addition to the mockup).
            Column {
                width: parent.width
                spacing: 8
                Accessible.role: Accessible.Grouping
                Accessible.name: qsTr("Pen")

                Text {
                    text: qsTr("Pen")
                    textFormat: Text.PlainText
                    font: Theme.label
                    color: Theme.ink2
                }
                Grid {
                    columns: 4
                    spacing: 4

                    Repeater {
                        model: [
                            {
                                id: "ballpoint",
                                icon: "pen",
                                text: qsTr("Ballpoint"),
                                name: qsTr("Ballpoint")
                            },
                            {
                                id: "fineliner",
                                icon: "pen-line",
                                text: qsTr("Fineliner"),
                                name: qsTr("Fineliner")
                            },
                            {
                                id: "marker",
                                icon: "pl-marker",
                                text: qsTr("Marker"),
                                name: qsTr("Marker")
                            },
                            {
                                id: "pencil",
                                icon: "pencil",
                                text: qsTr("Pencil"),
                                name: qsTr("Pencil")
                            },
                            {
                                id: "mechanical",
                                icon: "pl-mech-pencil",
                                text: qsTr("Mech. pencil"),
                                name: qsTr("Mechanical pencil")
                            },
                            {
                                id: "highlighter",
                                icon: "highlighter",
                                text: qsTr("Highlighter"),
                                name: qsTr("Highlighter")
                            },
                            {
                                id: "calligraphy",
                                icon: "pen-tool",
                                text: qsTr("Calligraphy"),
                                name: qsTr("Calligraphy")
                            },
                            {
                                id: "paintbrush",
                                icon: "brush",
                                text: qsTr("Paintbrush"),
                                name: qsTr("Paintbrush")
                            },
                            {
                                id: "shader",
                                icon: "spray-can",
                                text: qsTr("Shader"),
                                name: qsTr("Shader")
                            }
                        ]

                        delegate: Tile {
                            required property var modelData
                            objectName: "pen-" + modelData.id
                            width: (column.width - 12) / 4
                            iconName: modelData.icon
                            text: modelData.text
                            accessibleName: modelData.name
                            enabled: false
                            disabledReason: tray.toolsReason
                        }
                    }
                }
            }

            // Colour: the format's palette (§8.5). The highlighter colours appear only while Highlighter or Shader is
            // the tool, which never happens in M1.
            Column {
                width: parent.width
                spacing: 8
                Accessible.role: Accessible.Grouping
                Accessible.name: qsTr("Colour")

                Text {
                    text: qsTr("Colour")
                    textFormat: Text.PlainText
                    font: Theme.label
                    color: Theme.ink2
                }
                Flow {
                    width: parent.width
                    spacing: 8

                    Repeater {
                        model: Theme.penPalette

                        delegate: Swatch {
                            required property var modelData
                            objectName: "swatch-" + modelData.id
                            text: modelData.name
                            swatchColor: modelData.color
                            enabled: false
                            disabledReason: tray.toolsReason
                        }
                    }
                }
            }

            // Width: Fine / Medium / Thick and the pressure toggle.
            Column {
                width: parent.width
                spacing: 8
                Accessible.role: Accessible.Grouping
                Accessible.name: qsTr("Width")

                Row {
                    spacing: 8

                    Text {
                        text: qsTr("Width")
                        textFormat: Text.PlainText
                        font: Theme.label
                        color: Theme.ink2
                    }
                    Text {
                        text: qsTr("Medium")
                        textFormat: Text.PlainText
                        font: Theme.small
                        color: Theme.ink2
                    }
                }
                Row {
                    spacing: 6

                    Repeater {
                        model: [
                            {
                                id: "fine",
                                dot: 4,
                                text: qsTr("Fine")
                            },
                            {
                                id: "medium",
                                dot: 8,
                                text: qsTr("Medium")
                            },
                            {
                                id: "thick",
                                dot: 13,
                                text: qsTr("Thick")
                            }
                        ]

                        delegate: WidthDot {
                            required property var modelData
                            objectName: "width-" + modelData.id
                            dot: modelData.dot
                            text: modelData.text
                            enabled: false
                            disabledReason: tray.toolsReason
                        }
                    }
                    PlButton {
                        objectName: "width-pressure"
                        kind: "quiet"
                        size: 36
                        iconName: "pl-pressure"
                        toolTipText: qsTr("Pressure sensitivity")
                        enabled: false
                        disabledReason: tray.toolsReason
                    }
                }
            }

            // Layout: snap, grid, guides, rulers (view tools of the M4 editor, DRAW-06/08).
            Column {
                width: parent.width
                spacing: 8
                Accessible.role: Accessible.Grouping
                Accessible.name: qsTr("Layout")

                Text {
                    text: qsTr("Layout")
                    textFormat: Text.PlainText
                    font: Theme.label
                    color: Theme.ink2
                }
                Row {
                    spacing: 2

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
                            kind: "quiet"
                            iconName: modelData.icon
                            toolTipText: modelData.text
                            enabled: false
                            disabledReason: modelData.snap ? tray.toolsReason : Gates.layoutTools
                        }
                    }
                }
            }
        }
    }
}
