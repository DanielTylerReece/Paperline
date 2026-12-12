// SPDX-License-Identifier: AGPL-3.0-or-later
pragma ComponentBehavior: Bound
import QtQuick
import Paperline
import Paperline.Style
import Paperline.Bridge

// Filter row (spec §4.3; LIB-01 type filters with live counts, LIB-10 sort, LIB-11 layout, TAG-04 tag tabs and the
// multi-tag filter). Every control writes LibraryModel; nothing here counts or sorts. The tag chips are a virtualised
// strip (one tab stop, arrow keys and Space), so a library with thousands of tags creates only the visible chips.
Item {
    id: filters

    readonly property bool tagsView: LibraryModel.view === "tags"
    readonly property var sortOptions: [
        {
            value: "name",
            text: qsTr("Name")
        },
        {
            value: "modified",
            text: qsTr("Last modified")
        },
        {
            value: "opened",
            text: qsTr("Last opened")
        },
        {
            value: "created",
            text: qsTr("Date created")
        },
        {
            value: "size",
            text: qsTr("File size")
        },
        {
            value: "pages",
            text: qsTr("Page count")
        }
    ].concat(LibraryModel.view === "trash" ? [
        {
            value: "removed",
            text: qsTr("Date removed")
        }
    ] : [])

    // TAG-04: several tags combine (a document or page must carry each).
    function toggleTag(name: string) {
        const tags = Array.from(LibraryModel.selectedTags);
        const at = tags.indexOf(name);
        if (at >= 0)
            tags.splice(at, 1);
        else
            tags.push(name);
        LibraryModel.selectedTags = tags;
    }

    implicitHeight: Math.max(leftGroup.implicitHeight, rightGroup.implicitHeight) + 28
    objectName: "filterRow"
    Accessible.role: Accessible.Grouping
    Accessible.name: qsTr("Filters")

    Flow {
        id: leftGroup
        x: 24
        y: 14
        width: Math.max(0, parent.width - rightGroup.width - 48 - 16)
        spacing: 8

        Flow {
            objectName: "typeChips"
            visible: !filters.tagsView
            width: leftGroup.width
            spacing: 8

            Repeater {
                model: [
                    {
                        value: "all",
                        text: qsTr("All"),
                        count: LibraryModel.countAll
                    },
                    {
                        value: "notebooks",
                        text: qsTr("Notebooks"),
                        count: LibraryModel.countNotebooks
                    },
                    {
                        value: "pdf",
                        text: qsTr("PDF"),
                        count: LibraryModel.countPdf
                    },
                    {
                        value: "epub",
                        text: qsTr("EPUB"),
                        count: LibraryModel.countEpub
                    },
                    {
                        value: "folders",
                        text: qsTr("Folders"),
                        count: LibraryModel.countFolders
                    }
                ]

                delegate: Chip {
                    required property var modelData

                    objectName: "chip-" + modelData.value
                    text: modelData.text
                    count: modelData.count
                    // The model decides what is pressed: a checkable button would flip itself on a click (and a
                    // second click on the active filter would show it released while it still applies).
                    checkable: false
                    checked: LibraryModel.filter === modelData.value
                    Accessible.checkable: true
                    onClicked: LibraryModel.filter = modelData.value
                }
            }
        }

        Segmented {
            id: tagTabs
            objectName: "tagTabs"
            visible: filters.tagsView
            tabs: true
            accessibleName: qsTr("Tag view")
            value: LibraryModel.tagTab
            options: [
                {
                    value: "all",
                    text: qsTr("All")
                },
                {
                    value: "pages",
                    text: qsTr("Pages (%1)").arg(LibraryModel.countTagPages)
                },
                {
                    value: "documents",
                    text: qsTr("Documents (%1)").arg(LibraryModel.countTagDocuments)
                }
            ]
            onActivated: value => LibraryModel.tagTab = value
        }

        ListView {
            id: tagStrip

            // Beside the tabs when there is room for a few chips, else on its own line.
            readonly property real besideTabs: leftGroup.width - tagTabs.implicitWidth - leftGroup.spacing

            objectName: "tagChips"
            visible: filters.tagsView
            width: tagStrip.besideTabs >= 160 ? tagStrip.besideTabs : leftGroup.width
            height: Theme.chipHeight + 2 * (Theme.focusWidth + Theme.focusOffset)
            orientation: ListView.Horizontal
            spacing: 8
            leftMargin: Theme.focusWidth + Theme.focusOffset
            rightMargin: Theme.focusWidth + Theme.focusOffset
            clip: true
            reuseItems: true
            boundsBehavior: Flickable.StopAtBounds
            activeFocusOnTab: true
            keyNavigationEnabled: true
            model: filters.tagsView ? LibraryModel.allTags : []
            Keys.onSpacePressed: event => {
                if (tagStrip.currentItem)
                    filters.toggleTag((tagStrip.currentItem as Chip).text);
                event.accepted = true;
            }
            Keys.onReturnPressed: event => {
                if (tagStrip.currentItem)
                    filters.toggleTag((tagStrip.currentItem as Chip).text);
                event.accepted = true;
            }
            Accessible.role: Accessible.List
            Accessible.name: qsTr("Tags")

            delegate: Chip {
                id: tagChip

                required property var modelData
                required property int index

                y: Theme.focusWidth + Theme.focusOffset
                text: tagChip.modelData.name
                count: tagChip.modelData.count
                checkable: false
                checked: LibraryModel.selectedTags.indexOf(tagChip.modelData.name) >= 0
                focusPolicy: Qt.NoFocus
                Accessible.checkable: true
                onClicked: {
                    tagStrip.currentIndex = tagChip.index;
                    filters.toggleTag(tagChip.modelData.name);
                }

                PlButton.FocusRing {
                    shown: tagStrip.activeFocus && tagStrip.currentIndex === tagChip.index
                    baseRadius: tagChip.height / 2
                }
            }
        }
    }

    Row {
        id: rightGroup
        anchors.right: parent.right
        anchors.rightMargin: 24
        y: 14
        spacing: 8

        PlSelect {
            objectName: "sortSelect"
            label: qsTr("Sort")
            size: 38
            options: filters.sortOptions
            value: LibraryModel.sortKey
            onActivated: value => LibraryModel.sortKey = value
        }
        PlButton {
            objectName: "sortDirection"
            kind: "quiet"
            size: 38
            iconName: LibraryModel.descending ? "arrow-down-wide-narrow" : "arrow-up-narrow-wide"
            toolTipText: LibraryModel.descending ? qsTr("Sort descending") : qsTr("Sort ascending")
            onClicked: LibraryModel.descending = !LibraryModel.descending
        }
        Segmented {
            objectName: "layoutToggle"
            segmentHeight: 34
            accessibleName: qsTr("View")
            value: LibraryModel.layoutMode
            options: [
                {
                    value: "grid",
                    iconName: "layout-grid",
                    toolTip: qsTr("Grid view")
                },
                {
                    value: "list",
                    iconName: "list",
                    toolTip: qsTr("List view")
                }
            ]
            onActivated: value => LibraryModel.layoutMode = value
        }
    }
}
