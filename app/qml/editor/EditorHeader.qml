// SPDX-License-Identifier: AGPL-3.0-or-later
import QtQuick
import Paperline
import Paperline.Style
import Paperline.Bridge

// Editor header (spec §4.4.1; the approved design, Final Editor header: padding 8/16, rule bottom border, title Source
// Serif 20/600): Back labelled with the parent folder, the title and "Page x of y · <sync state>" (always "Read-only"
// in M1: no edit class applies), Undo and Redo (disabled), the zoom group with Fit, Transcribe page (disabled: M2) and
// Export. The left group gives way first: the title elides, the page status stays whole; at narrow widths Transcribe
// shows its icon only, so the three groups never overlap at the minimum window width.
Rectangle {
    id: header

    property string title: ""
    property string parentName: ""
    property int currentPage: 0
    property int pageCount: 0
    property int zoomPercent: 100
    property string fitMode: "page"
    // Whether export is connected: E15 sets it when it connects the export dialog. Until then Export is disabled and
    // says why (never a hollow control).
    property bool exportAvailable: false
    // VIEW-04 pan lock, offered under the Fit entries (it pairs with Fit width when reading a column; controller
    // ruling for E14 review I2): the window holds the state, per window and not kept.
    property bool panLock: false
    readonly property string fitLabel: ({
            width: qsTr("Fit width"),
            height: qsTr("Fit height")
        })[header.fitMode] ?? qsTr("Fit page")
    // Bumped when a binding changes, so the shortcut texts follow a rebinding.
    property int keysRevision: 0
    readonly property string backLabel: header.parentName !== "" ? header.parentName : qsTr("Library")
    // Below 1000 px Fit and Transcribe page show their icons only (their words stay the tooltip and accessible name),
    // so the right group fits the minimum window width.
    readonly property bool narrow: header.width < 1000

    signal backRequested
    signal zoomInRequested
    signal zoomOutRequested
    signal fitRequested(string mode)
    signal exportRequested
    signal panLockToggled(bool on)

    implicitHeight: 56
    color: Theme.bg
    Accessible.role: Accessible.ToolBar
    Accessible.name: header.title

    Connections {
        target: SettingsModel

        function onShortcutsChanged() {
            header.keysRevision += 1;
        }
    }

    // Back's label, cut to 160 px (a folder name from the cloud can be long), and its width.
    TextMetrics {
        id: backElided
        font: Theme.bodyMedium
        text: header.backLabel
        elide: Text.ElideRight
        elideWidth: 160
    }
    TextMetrics {
        id: backShown
        font: Theme.bodyMedium
        text: backElided.elidedText
    }

    Rectangle {
        anchors.bottom: parent.bottom
        width: parent.width
        height: 1
        color: Theme.rule
    }

    // Three groups, 16 px from the edges and from each other: the right group as wide as its content, Undo and Redo
    // in the middle of the header while they fit there (else just left of the right group), the left group in what
    // is left.
    Item {
        id: layout
        anchors.fill: parent
        anchors.leftMargin: 16
        anchors.rightMargin: 16

        // Left: Back, the title (elided first) and the page status.
        Item {
            id: leftGroup

            // Room for Back and the title once the page status has its whole width.
            readonly property real room: leftGroup.width - status.implicitWidth - 20
            // Back keeps its label while the title still gets 80 px; else it shows its icon (the label stays its
            // tooltip and accessible name).
            readonly property bool backLabelled: leftGroup.room - (28 + Theme.iconSize + 8 + Math.ceil(backShown.advanceWidth)) >= 80

            objectName: "headerLeft"
            width: Math.max(0, history.x - 16)
            height: parent.height
            clip: true

            Row {
                anchors.verticalCenter: parent.verticalCenter
                spacing: 10

                PlButton {
                    id: back
                    objectName: "backButton"
                    anchors.verticalCenter: parent.verticalCenter
                    kind: "quiet"
                    iconName: "chevron-left"
                    text: leftGroup.backLabelled ? backElided.elidedText : ""
                    toolTipText: header.backLabel
                    onClicked: header.backRequested()
                }
                Text {
                    objectName: "documentTitle"
                    anchors.verticalCenter: parent.verticalCenter
                    width: Math.max(0, Math.min(implicitWidth, 360, leftGroup.room - back.width))
                    visible: width > 0
                    text: header.title
                    textFormat: Text.PlainText
                    font: Theme.serif(20)
                    color: Theme.ink
                    elide: Text.ElideRight
                    Accessible.role: Accessible.Heading
                    Accessible.name: header.title
                }
                Text {
                    id: status
                    objectName: "pageStatus"
                    anchors.verticalCenter: parent.verticalCenter
                    // No page number before the pages are known (downloading, a password, an error): never "Page 1 of 0".
                    text: header.pageCount > 0 ? qsTr("Page %1 of %2 · %3").arg(header.currentPage + 1).arg(header.pageCount).arg(qsTr("Read-only")) : qsTr("Read-only")
                    textFormat: Text.PlainText
                    font: Theme.body
                    color: Theme.ink2
                    Accessible.role: Accessible.StaticText
                    Accessible.name: text
                }
            }
        }

        Row {
            id: history
            objectName: "headerHistory"
            x: Math.max(0, Math.min((header.width - history.width) / 2 - 16, rightGroup.x - 16 - history.width))
            anchors.verticalCenter: parent.verticalCenter
            spacing: 2
            Accessible.role: Accessible.Grouping
            Accessible.name: qsTr("History")

            PlButton {
                objectName: "undo"
                kind: "quiet"
                iconName: "undo-2"
                toolTipText: qsTr("Undo")
                shortcutText: header.keysRevision >= 0 ? SettingsModel.shortcut("undo") : ""
                enabled: false
                disabledReason: Gates.history
            }
            PlButton {
                objectName: "redo"
                kind: "quiet"
                iconName: "redo-2"
                toolTipText: qsTr("Redo")
                shortcutText: header.keysRevision >= 0 ? SettingsModel.shortcut("redo") : ""
                enabled: false
                disabledReason: Gates.history
            }
        }

        // Right, as wide as its content needs: the zoom group, Transcribe page and Export.
        Item {
            id: rightGroup
            objectName: "headerRight"
            anchors.right: parent.right
            width: rightRow.implicitWidth
            height: parent.height

            Row {
                id: rightRow
                anchors.right: parent.right
                anchors.verticalCenter: parent.verticalCenter
                spacing: 6

                Rectangle {
                    anchors.verticalCenter: parent.verticalCenter
                    width: zoomRow.width
                    height: Theme.controlHeight
                    radius: Theme.radiusControl
                    color: "transparent"
                    border.width: 1
                    border.color: Theme.rule
                    Accessible.role: Accessible.Grouping
                    Accessible.name: qsTr("Zoom")

                    Row {
                        id: zoomRow

                        PlButton {
                            objectName: "zoomOut"
                            kind: "quiet"
                            iconName: "zoom-out"
                            toolTipText: qsTr("Zoom out")
                            shortcutText: header.keysRevision >= 0 ? SettingsModel.shortcut("zoom-out") : ""
                            onClicked: header.zoomOutRequested()
                        }
                        Text {
                            objectName: "zoomLabel"
                            width: 52
                            height: Theme.controlHeight
                            horizontalAlignment: Text.AlignHCenter
                            verticalAlignment: Text.AlignVCenter
                            text: qsTr("%1%").arg(header.zoomPercent)
                            textFormat: Text.PlainText
                            font: Theme.numeric
                            color: Theme.ink
                            Accessible.role: Accessible.StaticText
                            Accessible.name: text
                        }
                        PlButton {
                            objectName: "zoomIn"
                            kind: "quiet"
                            iconName: "zoom-in"
                            toolTipText: qsTr("Zoom in")
                            shortcutText: header.keysRevision >= 0 ? SettingsModel.shortcut("zoom-in") : ""
                            onClicked: header.zoomInRequested()
                        }
                        PlButton {
                            id: fit
                            objectName: "fitButton"
                            kind: "quiet"
                            iconName: "maximize"
                            trailingIconName: "chevron-down"
                            text: header.narrow ? "" : header.fitLabel
                            toolTipText: header.fitLabel
                            Accessible.role: Accessible.ButtonMenu
                            onClicked: fitMenu.open()

                            PlMenu {
                                id: fitMenu
                                objectName: "fitMenu"
                                y: fit.height + 4
                                menuWidth: 240
                                items: [
                                    {
                                        mode: "page",
                                        text: qsTr("Fit page"),
                                        checked: header.fitMode === "page"
                                    },
                                    {
                                        mode: "width",
                                        text: qsTr("Fit width"),
                                        checked: header.fitMode === "width"
                                    },
                                    {
                                        mode: "height",
                                        text: qsTr("Fit height"),
                                        checked: header.fitMode === "height"
                                    },
                                    {
                                        mode: "panLock",
                                        text: qsTr("Lock horizontal scrolling"),
                                        checked: header.panLock
                                    }
                                ]
                                onTriggered: index => {
                                    const mode = fitMenu.items[index].mode;
                                    if (mode === "panLock")
                                        header.panLockToggled(!header.panLock);
                                    else
                                        header.fitRequested(mode);
                                }
                            }
                        }
                    }
                }
                PlButton {
                    objectName: "transcribe"
                    anchors.verticalCenter: parent.verticalCenter
                    iconName: "scan-text"
                    text: header.narrow ? "" : qsTr("Transcribe page")
                    toolTipText: qsTr("Transcribe page")
                    enabled: false
                    disabledReason: Gates.transcription
                }
                PlButton {
                    objectName: "export"
                    anchors.verticalCenter: parent.verticalCenter
                    kind: "quiet"
                    iconName: "share"
                    toolTipText: qsTr("Export")
                    shortcutText: header.keysRevision >= 0 ? SettingsModel.shortcut("export") : ""
                    enabled: header.exportAvailable
                    disabledReason: Gates.exportUnavailable
                    onClicked: header.exportRequested()
                }
            }
        }
    }
}
