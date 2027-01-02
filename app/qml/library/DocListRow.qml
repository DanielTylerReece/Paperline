// SPDX-License-Identifier: AGPL-3.0-or-later
import QtQuick
import Paperline
import Paperline.Style

// A library list row (spec §4.3 list layout, LIB-11, LIB-12): name (with a folder's icon and the state badge), kind,
// pages or items, modified, size and tags. Tags, Size and Modified give way on narrow windows; the header (`Header`,
// used by LibraryScreen's ListView) follows the same rules. Reads only its own row's roles through `model`; names and
// tags come from the cloud, so they are plain text (D3 review).
Item {
    id: listed

    // The column geometry shared by the rows and the header: fixed columns, the name takes what is left.
    component ColumnWidths: QtObject {
        id: widths

        required property real width

        readonly property int padding: 12
        readonly property int spacing: 12
        readonly property int kind: 90
        readonly property int pages: 90
        readonly property int modified: 120
        readonly property int size: 90
        readonly property int tags: 160
        // Narrower lists drop Tags, then Size, then Modified, so the name stays readable (the list is 416 px wide at
        // the minimum window).
        readonly property bool showModified: widths.width >= 520
        readonly property bool showSize: widths.width >= 640
        readonly property bool showTags: widths.width >= 760
        readonly property real name: Math.max(0, widths.width - 2 * widths.padding - (widths.kind + widths.spacing) - (widths.pages + widths.spacing) - (widths.showModified ? widths.modified + widths.spacing : 0) - (widths.showSize ? widths.size + widths.spacing : 0) - (widths.showTags ? widths.tags + widths.spacing : 0))
        // The name column's text starts after the icon slot (18 px) and its gap (8 px).
        readonly property int nameIndent: Theme.iconSize + 8
    }

    // The list's column header (32 px, Theme.label), hidden by the same width rules as the rows.
    component Header: Rectangle {
        id: header

        objectName: "listHeader"
        implicitHeight: 32
        color: Theme.bg
        Accessible.role: Accessible.Row
        Accessible.name: qsTr("Columns")

        ColumnWidths {
            id: headerColumns
            width: header.width
        }

        Row {
            x: headerColumns.padding
            anchors.verticalCenter: parent.verticalCenter
            spacing: headerColumns.spacing

            Text {
                objectName: "headName"
                width: headerColumns.name
                leftPadding: headerColumns.nameIndent
                text: qsTr("Name")
                textFormat: Text.PlainText
                font: Theme.label
                color: Theme.ink2
                elide: Text.ElideRight
            }
            Text {
                objectName: "headKind"
                width: headerColumns.kind
                text: qsTr("Kind")
                textFormat: Text.PlainText
                font: Theme.label
                color: Theme.ink2
            }
            Text {
                objectName: "headPages"
                width: headerColumns.pages
                text: qsTr("Pages")
                textFormat: Text.PlainText
                font: Theme.label
                color: Theme.ink2
            }
            Text {
                objectName: "headModified"
                visible: headerColumns.showModified
                width: headerColumns.modified
                text: qsTr("Modified")
                textFormat: Text.PlainText
                font: Theme.label
                color: Theme.ink2
            }
            Text {
                objectName: "headSize"
                visible: headerColumns.showSize
                width: headerColumns.size
                text: qsTr("Size")
                textFormat: Text.PlainText
                font: Theme.label
                color: Theme.ink2
            }
            Text {
                objectName: "headTags"
                visible: headerColumns.showTags
                width: headerColumns.tags
                text: qsTr("Tags")
                textFormat: Text.PlainText
                font: Theme.label
                color: Theme.ink2
            }
        }

        Rectangle {
            anchors.bottom: parent.bottom
            width: parent.width
            height: 1
            color: Theme.rule
        }
    }

    required property int index
    required property var model
    property bool current: false
    readonly property bool isFolder: listed.model.kind === "folder"
    readonly property string kindLabel: ({
            folder: qsTr("FOLDER"),
            notebook: qsTr("NOTEBOOK"),
            pdf: qsTr("PDF"),
            epub: qsTr("EPUB")
        })[listed.model.kind] ?? ""
    readonly property string countText: listed.isFolder ? qsTr("%n item(s)", "", listed.model.itemCount) : qsTr("%n page(s)", "", listed.model.pageCount)
    readonly property var badge: badgeInfo.info

    signal clicked(int row, int modifiers)
    signal doubleClicked(int row)
    signal contextRequested(int row, real x, real y)
    signal retryRequested(string docId)

    implicitHeight: 40
    implicitWidth: 480
    Accessible.role: Accessible.ListItem
    Accessible.name: listed.model.name
    Accessible.description: [listed.kindLabel, listed.countText, Gates.relativeDate(listed.model.modified), listed.badge ? listed.badge.text : ""].filter(s => s !== "").join(", ")
    Accessible.selectable: true
    // The current item holds the keyboard focus in its view (LibraryScreen), and is announced as focused.
    Accessible.focusable: true
    Accessible.selected: listed.model.selected

    // Clicks (LIB-09: replace, Ctrl toggles, Shift extends), right clicks and double clicks (LIB-13). Declared first,
    // so it lies beneath the content and the Retry button keeps its own clicks. A MouseArea, not a TapHandler: its
    // double click is the platform's (the system interval), which QtTest's synthetic sequence also produces.
    MouseArea {
        anchors.fill: parent
        acceptedButtons: Qt.LeftButton | Qt.RightButton
        onClicked: mouse => {
            if (mouse.button === Qt.RightButton)
                listed.contextRequested(listed.index, mouse.x, mouse.y);
            else
                listed.clicked(listed.index, mouse.modifiers);
        }
        onDoubleClicked: mouse => {
            if (mouse.button === Qt.LeftButton)
                listed.doubleClicked(listed.index);
        }
    }
    DocCard.BadgeInfo {
        id: badgeInfo
        state: listed.model.state
    }

    ColumnWidths {
        id: columns
        width: listed.width
    }

    HoverHandler {
        id: hover
    }

    Rectangle {
        anchors.fill: parent
        radius: Theme.radiusSmall
        color: listed.model.selected ? Theme.accentSoft : (hover.hovered ? Theme.panel2 : "transparent")

        PlButton.FocusRing {
            shown: listed.current
            baseRadius: Theme.radiusSmall
        }
    }

    Row {
        x: columns.padding
        height: parent.height
        spacing: columns.spacing

        Item {
            objectName: "colName"
            width: columns.name
            height: parent.height
            clip: true

            Row {
                anchors.verticalCenter: parent.verticalCenter
                spacing: 8

                Item {
                    width: Theme.iconSize
                    height: Theme.iconSize
                    anchors.verticalCenter: parent.verticalCenter

                    Icon {
                        objectName: "rowIcon"
                        visible: listed.isFolder
                        iconName: "folder"
                        color: Theme.accent
                    }
                }
                Text {
                    objectName: "rowName"
                    anchors.verticalCenter: parent.verticalCenter
                    width: Math.min(implicitWidth, Math.max(0, columns.name - columns.nameIndent - (rowBadge.visible ? rowBadge.width + 8 : 0)))
                    text: listed.model.name
                    textFormat: Text.PlainText
                    font: Theme.bodyMedium
                    color: Theme.ink
                    elide: Text.ElideRight
                }
                Row {
                    id: rowBadge
                    objectName: "stateBadge"
                    property alias text: rowBadgeText.text
                    anchors.verticalCenter: parent.verticalCenter
                    visible: listed.badge !== null
                    spacing: 6
                    Accessible.role: Accessible.StaticText
                    Accessible.name: rowBadge.text
                    Accessible.description: listed.badge !== null ? listed.badge.detail : ""

                    Icon {
                        anchors.verticalCenter: parent.verticalCenter
                        visible: listed.badge !== null && listed.badge.icon !== ""
                        iconName: listed.badge !== null ? listed.badge.icon : ""
                        size: 14
                        color: listed.badge !== null && listed.badge.error ? Theme.err : Theme.ink2
                    }
                    Text {
                        id: rowBadgeText
                        anchors.verticalCenter: parent.verticalCenter
                        text: listed.badge !== null ? listed.badge.text : ""
                        textFormat: Text.PlainText
                        font: Theme.smallMedium
                        color: listed.badge !== null && listed.badge.error ? Theme.err : Theme.ink2
                    }
                    PlButton {
                        objectName: "retryButton"
                        anchors.verticalCenter: parent.verticalCenter
                        visible: listed.model.state === "downloadFailed"
                        text: qsTr("Retry")
                        kind: "quiet"
                        size: 22
                        onClicked: listed.retryRequested(listed.model.docId)
                    }

                    HoverHandler {
                        id: badgeHover
                    }
                    PlToolTip {
                        visible: badgeHover.hovered && listed.badge !== null && listed.badge.detail !== ""
                        text: listed.badge !== null ? listed.badge.detail : ""
                    }
                }
            }
        }
        Text {
            objectName: "colKind"
            anchors.verticalCenter: parent.verticalCenter
            width: columns.kind
            text: listed.kindLabel
            textFormat: Text.PlainText
            font: Theme.badge
            color: Theme.ink2
        }
        Text {
            objectName: "colPages"
            anchors.verticalCenter: parent.verticalCenter
            width: columns.pages
            text: listed.countText
            textFormat: Text.PlainText
            font: Theme.numeric
            color: Theme.ink2
            elide: Text.ElideRight
        }
        Text {
            objectName: "colModified"
            anchors.verticalCenter: parent.verticalCenter
            visible: columns.showModified
            width: columns.modified
            text: Gates.relativeDate(listed.model.modified)
            textFormat: Text.PlainText
            font: Theme.body
            color: Theme.ink2
            elide: Text.ElideRight
        }
        Text {
            objectName: "colSize"
            anchors.verticalCenter: parent.verticalCenter
            visible: columns.showSize
            width: columns.size
            text: Gates.dataSize(listed.model.sizeBytes)
            textFormat: Text.PlainText
            font: Theme.numeric
            color: Theme.ink2
            elide: Text.ElideRight
        }
        Text {
            objectName: "colTags"
            anchors.verticalCenter: parent.verticalCenter
            visible: columns.showTags
            width: columns.tags
            text: listed.model.tags.join(", ")
            textFormat: Text.PlainText
            font: Theme.body
            color: Theme.ink2
            elide: Text.ElideRight
        }
    }
}
