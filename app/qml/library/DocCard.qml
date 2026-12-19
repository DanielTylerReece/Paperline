// SPDX-License-Identifier: AGPL-3.0-or-later
import QtQuick
import Paperline
import Paperline.Style

// A library card (spec §4.3 grid, LIB-12; the approved design, Final Library card). Reads only its own row's roles
// through `model`; the screen turns the signals into model calls. Names come from the cloud, so every text that shows
// one is plain text (D3 review). Radii are Theme tokens (the nearest to the design's values; E2: none outside Theme).
Item {
    id: card

    // A document state's badge (LIB-12): text, icon, error look and the detail its tooltip and accessible description
    // give; null for a state without a badge. One mapping for the card and the list row (DocListRow uses it).
    component BadgeInfo: QtObject {
        id: badgeOf

        required property string state

        readonly property var info: {
            switch (badgeOf.state) {
            case "downloadFailed":
                return {
                    text: qsTr("Download failed"),
                    icon: "triangle-alert",
                    error: true,
                    detail: ""
                };
            case "quarantined":
                return {
                    text: qsTr("Unreadable"),
                    icon: "triangle-alert",
                    error: true,
                    detail: qsTr("This document could not be read; it is left unchanged")
                };
            case "newerFormat":
                return {
                    text: qsTr("Update Paperline to view"),
                    icon: "triangle-alert",
                    error: false,
                    detail: ""
                };
            case "archived":
                return {
                    text: qsTr("Archived"),
                    icon: "archive",
                    error: false,
                    detail: qsTr("Content not available: this document is archived in the cloud")
                };
            case "incomplete":
                return {
                    text: qsTr("Incomplete on server"),
                    icon: "triangle-alert",
                    error: true,
                    detail: ""
                };
            case "downloading":
                return {
                    text: qsTr("Downloading"),
                    icon: "",
                    error: false,
                    detail: ""
                };
            default:
                return null;
            }
        }
    }

    required property int index
    required property var model
    property real zoom: 1
    property bool current: false
    readonly property bool isFolder: card.model.kind === "folder"
    readonly property string kindLabel: ({
            folder: qsTr("FOLDER"),
            notebook: qsTr("NOTEBOOK"),
            pdf: qsTr("PDF"),
            epub: qsTr("EPUB")
        })[card.model.kind] ?? ""
    readonly property string metaText: card.isFolder ? qsTr("%n item(s)", "", card.model.itemCount) : (qsTr("%n page(s)", "", card.model.pageCount) + (card.model.modified > 0 ? " · " + Gates.relativeDate(card.model.modified) : ""))
    readonly property var badge: badgeInfo.info

    signal clicked(int row, int modifiers)
    signal doubleClicked(int row)
    signal contextRequested(int row, real x, real y)
    signal retryRequested(string docId)

    implicitWidth: Theme.cardMinWidth
    implicitHeight: frame.height
    Accessible.role: Accessible.ListItem
    Accessible.name: card.model.name
    Accessible.description: [card.kindLabel, card.metaText, card.badge ? card.badge.text : ""].filter(s => s !== "").join(", ")
    Accessible.selectable: true
    // The current item holds the keyboard focus in its view (LibraryScreen), and is announced as focused.
    Accessible.focusable: true
    Accessible.selected: card.model.selected

    // Clicks (LIB-09: replace, Ctrl toggles, Shift extends), right clicks and double clicks (LIB-13). Declared first,
    // so it lies beneath the content and the Retry button keeps its own clicks. A MouseArea, not a TapHandler: its
    // double click is the platform's (the system interval), which QtTest's synthetic sequence also produces.
    MouseArea {
        anchors.fill: parent
        acceptedButtons: Qt.LeftButton | Qt.RightButton
        onClicked: mouse => {
            if (mouse.button === Qt.RightButton)
                card.contextRequested(card.index, mouse.x, mouse.y);
            else
                card.clicked(card.index, mouse.modifiers);
        }
        onDoubleClicked: mouse => {
            if (mouse.button === Qt.LeftButton)
                card.doubleClicked(card.index);
        }
    }
    BadgeInfo {
        id: badgeInfo
        state: card.model.state
    }

    Rectangle {
        id: frame
        width: parent.width
        height: column.implicitHeight + 20
        radius: Theme.radiusCard
        color: Theme.surface
        border.width: 1
        border.color: Theme.rule

        Column {
            id: column
            x: 8
            y: 8
            width: parent.width - 16
            spacing: 8

            Rectangle {
                width: parent.width
                height: Math.round(Theme.cardWell * card.zoom)
                radius: Theme.radiusSmall
                color: Theme.panel2

                Icon {
                    objectName: "folderIcon"
                    anchors.centerIn: parent
                    visible: card.isFolder
                    iconName: "folder"
                    size: Math.round(54 * card.zoom)
                    color: Theme.accent
                }

                Item {
                    anchors.centerIn: parent
                    visible: !card.isFolder
                    height: Math.round(140 * card.zoom)
                    width: Math.round(height * 3 / 4)

                    Rectangle {
                        anchors.fill: parent
                        anchors.topMargin: 6
                        anchors.bottomMargin: -4
                        radius: Theme.radiusCheck
                        color: Theme.shadow
                        opacity: 0.35
                    }
                    Rectangle {
                        anchors.fill: parent
                        color: Theme.paper
                        border.width: 1
                        border.color: Theme.rule

                        Image {
                            objectName: "thumbnail"
                            anchors.fill: parent
                            anchors.margins: 1
                            source: card.isFolder ? "" : card.model.thumbSource
                            asynchronous: true
                            cache: true
                            // A rename or pin changes the document's index hash and so its thumbnail URL (E5): keep
                            // the old picture until the new one arrives.
                            retainWhileLoading: true
                            sourceSize.width: 256
                            fillMode: Image.PreserveAspectFit
                        }
                    }
                }

                Rectangle {
                    id: stateBadge
                    objectName: "stateBadge"
                    property alias text: badgeText.text
                    visible: card.badge !== null
                    anchors.left: parent.left
                    anchors.bottom: parent.bottom
                    anchors.margins: 8
                    width: badgeRow.implicitWidth + 16
                    height: 26
                    radius: Theme.radiusPill
                    color: Theme.sheet
                    border.width: 1
                    border.color: card.badge !== null && card.badge.error ? Theme.err : Theme.rule
                    Accessible.role: Accessible.StaticText
                    Accessible.name: stateBadge.text
                    Accessible.description: card.badge !== null ? card.badge.detail : ""

                    Row {
                        id: badgeRow
                        x: 8
                        anchors.verticalCenter: parent.verticalCenter
                        spacing: 6

                        ProgressRing {
                            anchors.verticalCenter: parent.verticalCenter
                            visible: card.model.state === "downloading"
                            diameter: 14
                            indeterminate: true
                            label: qsTr("Downloading")
                        }
                        Icon {
                            anchors.verticalCenter: parent.verticalCenter
                            visible: card.badge !== null && card.badge.icon !== ""
                            iconName: card.badge !== null ? card.badge.icon : ""
                            size: 14
                            color: card.badge !== null && card.badge.error ? Theme.err : Theme.ink2
                        }
                        Text {
                            id: badgeText
                            anchors.verticalCenter: parent.verticalCenter
                            text: card.badge !== null ? card.badge.text : ""
                            textFormat: Text.PlainText
                            font: Theme.smallMedium
                            color: card.badge !== null && card.badge.error ? Theme.err : Theme.ink
                        }
                        PlButton {
                            objectName: "retryButton"
                            anchors.verticalCenter: parent.verticalCenter
                            visible: card.model.state === "downloadFailed"
                            text: qsTr("Retry")
                            kind: "quiet"
                            size: 22
                            onClicked: card.retryRequested(card.model.docId)
                        }
                    }

                    HoverHandler {
                        id: badgeHover
                    }
                    PlToolTip {
                        visible: badgeHover.hovered && card.badge !== null && card.badge.detail !== ""
                        text: card.badge !== null ? card.badge.detail : ""
                    }
                }

                Rectangle {
                    objectName: "newBadge"
                    visible: card.model.isNew
                    anchors.right: parent.right
                    anchors.bottom: parent.bottom
                    anchors.margins: 8
                    width: newText.implicitWidth + 12
                    height: 20
                    radius: Theme.radiusPill
                    color: Theme.accent

                    Text {
                        id: newText
                        anchors.centerIn: parent
                        text: qsTr("NEW")
                        textFormat: Text.PlainText
                        font: Theme.badge
                        color: Theme.textOnAccent
                    }
                }
            }

            Text {
                objectName: "title"
                width: parent.width
                leftPadding: 4
                rightPadding: 4
                text: card.model.name
                textFormat: Text.PlainText
                font: Theme.serif(15)
                color: Theme.ink
                wrapMode: Text.Wrap
                maximumLineCount: 2
                elide: Text.ElideRight
            }

            Row {
                id: metaRow
                width: parent.width
                leftPadding: 4
                rightPadding: 4
                spacing: 8

                Text {
                    id: kindBadge
                    objectName: "kindBadge"
                    anchors.verticalCenter: parent.verticalCenter
                    leftPadding: 6
                    rightPadding: 6
                    topPadding: 1
                    bottomPadding: 1
                    text: card.kindLabel
                    textFormat: Text.PlainText
                    font: Theme.badge
                    color: Theme.ink

                    Rectangle {
                        z: -1
                        anchors.fill: parent
                        radius: Theme.radiusKey
                        color: Theme.panel2
                    }
                }
                Text {
                    objectName: "meta"
                    anchors.verticalCenter: parent.verticalCenter
                    // Within the card at its narrowest (a long locale date overran the frame; E16 goldens).
                    width: Math.min(implicitWidth, metaRow.width - metaRow.leftPadding - metaRow.rightPadding - kindBadge.width - metaRow.spacing)
                    text: card.metaText
                    textFormat: Text.PlainText
                    font: Theme.small
                    color: Theme.ink2
                    elide: Text.ElideRight
                }
            }
        }

        Rectangle {
            objectName: "selectionOutline"
            anchors.fill: parent
            anchors.margins: -1
            visible: card.model.selected
            radius: Theme.radiusCard
            color: "transparent"
            border.width: 2
            border.color: Theme.accent
        }
        Rectangle {
            objectName: "checkBadge"
            visible: card.model.selected
            x: 14
            y: 14
            width: 24
            height: 24
            radius: Theme.radiusKey
            color: Theme.accent

            Icon {
                anchors.centerIn: parent
                iconName: "check"
                size: 14
                color: Theme.textOnAccent
            }
        }
        Icon {
            objectName: "favoriteStar"
            anchors.top: parent.top
            anchors.right: parent.right
            anchors.margins: 16
            visible: card.model.pinned
            iconName: "pl-star-filled"
            size: 16
            color: Theme.ink
            accessibleName: qsTr("Favorite")
        }
        PlButton.FocusRing {
            shown: card.current
            baseRadius: Theme.radiusCard
        }
    }
}
