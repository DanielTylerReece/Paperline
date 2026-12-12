// SPDX-License-Identifier: AGPL-3.0-or-later
pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Layouts
import Paperline
import Paperline.Style
import Paperline.Bridge

// The editor inspector (spec §4.4.5; the approved design, Final Editor inspector: 300 px, surface, rule left border,
// padding 16/18, sections 20 apart): the collapse button and the Design / Page / Info tabs. Design holds Selection,
// Arrange and Text, every field and button present and disabled with its edit class (nothing can be selected in M1),
// and the Layers section; Page and Info are their own files. Spec §20 #15: the Text section has the paragraph-style
// select, Bold and Italic only (no font, size or alignment controls).
Rectangle {
    id: inspector

    property var layers: []
    property var pageInfo: ({})
    property var docInfo: ({})
    property var details: ({})
    property string serverLabel: ""
    property bool templateHidden: false
    property bool pdfPage: false
    // Whether export is connected (E15); until then Export page is disabled and says why.
    property bool exportAvailable: false
    property string tab: "design"
    // Bumped when a binding changes, so the shortcut texts follow a rebinding.
    property int keysRevision: 0
    // A document written by newer tablet software (VIEW-12): every edit control says so, as the tools do.
    property bool newerFormat: false
    readonly property string inkReason: inspector.newerFormat ? Gates.newerPage : Gates.ink
    // The text class reason of the Text section: on a PDF page the tablet's own rule (spec §4.4.7).
    readonly property string textReason: inspector.newerFormat ? Gates.newerPage : (inspector.pdfPage ? Gates.pdfText : Gates.text)

    signal collapseRequested
    signal layerToggled(int index, bool visible)
    signal templateToggled(bool hidden)
    signal exportPageRequested

    // A section label in Theme.label.
    component SectionLabel: Text {
        textFormat: Text.PlainText
        font: Theme.label
        color: Theme.ink2
    }

    implicitWidth: Theme.inspectorWidth
    color: Theme.surface
    Accessible.role: Accessible.Pane
    Accessible.name: qsTr("Inspector")

    Connections {
        target: SettingsModel

        function onShortcutsChanged() {
            inspector.keysRevision += 1;
        }
    }

    Rectangle {
        width: 1
        height: parent.height
        color: Theme.rule
    }

    ColumnLayout {
        anchors.fill: parent
        anchors.leftMargin: 18
        anchors.rightMargin: 18
        anchors.topMargin: 16
        anchors.bottomMargin: 16
        spacing: 16

        RowLayout {
            Layout.fillWidth: true
            spacing: 8

            PlButton {
                objectName: "collapseInspector"
                kind: "secondary"
                size: 36
                iconName: "panel-right-close"
                toolTipText: qsTr("Collapse inspector")
                shortcutText: inspector.keysRevision >= 0 ? SettingsModel.shortcut("toggle-inspector") : ""
                onClicked: inspector.collapseRequested()
            }
            Segmented {
                objectName: "inspectorTabs"
                Layout.fillWidth: true
                tabs: true
                fill: true
                accessibleName: qsTr("Inspector")
                value: inspector.tab
                options: [
                    {
                        value: "design",
                        text: qsTr("Design")
                    },
                    {
                        value: "page",
                        text: qsTr("Page")
                    },
                    {
                        value: "info",
                        text: qsTr("Info")
                    }
                ]
                onActivated: value => inspector.tab = value
            }
        }

        StackLayout {
            Layout.fillWidth: true
            Layout.fillHeight: true
            currentIndex: ["design", "page", "info"].indexOf(inspector.tab)

            Flickable {
                id: designScroller
                objectName: "designTab"
                contentWidth: width
                contentHeight: design.implicitHeight
                clip: true
                boundsBehavior: Flickable.StopAtBounds

                Column {
                    id: design
                    width: designScroller.width
                    spacing: 20

                    // Selection: nothing can be selected in M1.
                    Column {
                        width: parent.width
                        spacing: 8

                        SectionLabel {
                            text: qsTr("Selection")
                        }
                        Text {
                            objectName: "selectionCaption"
                            text: qsTr("Nothing selected")
                            textFormat: Text.PlainText
                            font: Theme.body
                            color: Theme.ink2
                        }
                        Grid {
                            width: parent.width
                            columns: 2
                            columnSpacing: 8
                            rowSpacing: 8

                            Repeater {
                                model: [
                                    {
                                        id: "X",
                                        letter: qsTr("X"),
                                        name: qsTr("X position, mm")
                                    },
                                    {
                                        id: "Y",
                                        letter: qsTr("Y"),
                                        name: qsTr("Y position, mm")
                                    },
                                    {
                                        id: "W",
                                        letter: qsTr("W"),
                                        name: qsTr("Width, mm")
                                    },
                                    {
                                        id: "H",
                                        letter: qsTr("H"),
                                        name: qsTr("Height, mm")
                                    },
                                    {
                                        id: "R",
                                        letter: qsTr("R"),
                                        name: qsTr("Rotation")
                                    },
                                    {
                                        id: "O",
                                        letter: qsTr("O"),
                                        name: qsTr("Opacity")
                                    }
                                ]

                                delegate: PlTextField {
                                    id: geometry

                                    required property var modelData
                                    property string disabledReason: inspector.inkReason

                                    objectName: "geometry-" + geometry.modelData.id
                                    width: (design.width - 8) / 2
                                    implicitHeight: 34
                                    font: Theme.numeric
                                    placeholderText: geometry.modelData.letter
                                    accessibleName: geometry.modelData.name
                                    enabled: false
                                    Accessible.description: geometry.disabledReason
                                }
                            }
                        }
                    }

                    // Arrange: relative to the selection bounds.
                    Column {
                        width: parent.width
                        spacing: 8

                        SectionLabel {
                            text: qsTr("Arrange")
                        }
                        Grid {
                            columns: 4
                            spacing: 2

                            Repeater {
                                model: [
                                    {
                                        icon: "align-start-vertical",
                                        text: qsTr("Align left edges")
                                    },
                                    {
                                        icon: "align-center-vertical",
                                        text: qsTr("Align centres horizontally")
                                    },
                                    {
                                        icon: "align-end-vertical",
                                        text: qsTr("Align right edges")
                                    },
                                    {
                                        icon: "align-start-horizontal",
                                        text: qsTr("Align top edges")
                                    },
                                    {
                                        icon: "align-center-horizontal",
                                        text: qsTr("Align middles")
                                    },
                                    {
                                        icon: "align-end-horizontal",
                                        text: qsTr("Align bottom edges")
                                    },
                                    {
                                        icon: "align-horizontal-space-around",
                                        text: qsTr("Distribute horizontally")
                                    },
                                    {
                                        icon: "align-vertical-space-around",
                                        text: qsTr("Distribute vertically")
                                    }
                                ]

                                delegate: PlButton {
                                    required property var modelData
                                    required property int index
                                    objectName: "arrange-" + index
                                    kind: "quiet"
                                    iconName: modelData.icon
                                    toolTipText: modelData.text
                                    enabled: false
                                    disabledReason: inspector.inkReason
                                }
                            }
                        }
                    }

                    // Text: the paragraph style (§8.9, §20 #15), Bold and Italic.
                    Column {
                        width: parent.width
                        spacing: 8

                        SectionLabel {
                            text: qsTr("Text")
                        }
                        PlSelect {
                            objectName: "styleSelect"
                            width: parent.width
                            enabled: false
                            disabledReason: inspector.textReason
                            label: qsTr("Paragraph style")
                            value: "body"
                            options: [
                                {
                                    value: "title",
                                    text: qsTr("Title")
                                },
                                {
                                    value: "subheading",
                                    text: qsTr("Subheading")
                                },
                                {
                                    value: "subheading2",
                                    text: qsTr("Subheading 2")
                                },
                                {
                                    value: "body",
                                    text: qsTr("Body")
                                },
                                {
                                    value: "bullets",
                                    text: qsTr("Bullets")
                                },
                                {
                                    value: "numbered",
                                    text: qsTr("Numbered")
                                },
                                {
                                    value: "checkboxes",
                                    text: qsTr("Checkboxes")
                                }
                            ]
                        }
                        Text {
                            objectName: "textCaption"
                            text: qsTr("No text selected")
                            textFormat: Text.PlainText
                            font: Theme.small
                            color: Theme.ink2
                        }
                        Row {
                            spacing: 2

                            PlButton {
                                objectName: "bold"
                                kind: "quiet"
                                iconName: "bold"
                                toolTipText: qsTr("Bold")
                                shortcutText: inspector.keysRevision >= 0 ? SettingsModel.shortcut("bold") : ""
                                enabled: false
                                disabledReason: inspector.textReason
                            }
                            PlButton {
                                objectName: "italic"
                                kind: "quiet"
                                iconName: "italic"
                                toolTipText: qsTr("Italic")
                                shortcutText: inspector.keysRevision >= 0 ? SettingsModel.shortcut("italic") : ""
                                enabled: false
                                disabledReason: inspector.textReason
                            }
                        }
                    }

                    LayersSection {
                        objectName: "layersSection"
                        width: parent.width
                        layers: inspector.layers
                        reason: inspector.newerFormat ? Gates.newerPage : Gates.layers
                        onLayerToggled: (index, visible) => inspector.layerToggled(index, visible)
                    }
                }
            }

            Flickable {
                id: pageScroller
                contentWidth: width
                contentHeight: pageTab.implicitHeight
                clip: true
                boundsBehavior: Flickable.StopAtBounds

                PageTab {
                    id: pageTab
                    objectName: "pageTab"
                    width: pageScroller.width
                    pageInfo: inspector.pageInfo
                    templateHidden: inspector.templateHidden
                    exportAvailable: inspector.exportAvailable
                    pagesReason: inspector.newerFormat ? Gates.newerPage : Gates.pages
                    onTemplateToggled: hidden => inspector.templateToggled(hidden)
                    onExportPageRequested: inspector.exportPageRequested()
                }
            }

            Flickable {
                id: infoScroller
                contentWidth: width
                contentHeight: infoTab.implicitHeight
                clip: true
                boundsBehavior: Flickable.StopAtBounds

                InfoTab {
                    id: infoTab
                    objectName: "infoTab"
                    width: infoScroller.width
                    docInfo: inspector.docInfo
                    details: inspector.details
                    serverLabel: inspector.serverLabel
                }
            }
        }
    }
}
