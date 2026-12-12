// SPDX-License-Identifier: AGPL-3.0-or-later
pragma ComponentBehavior: Bound
import QtQuick
import Paperline
import Paperline.Style
import Paperline.Bridge

// Filter row (spec §4.3; LIB-01 type filters with live counts, LIB-10 sort, LIB-11 layout, TAG-04 tag tabs and the
// multi-tag filter). Every control writes LibraryModel; nothing here counts or sorts.
// Layout: the chips (or, in Tags, the tabs and the tag strip) sit on one line beside the sort and layout controls when a
// useful strip fits there (typeStripMin, or the tabs and tagStripMin); otherwise they take the whole first line and the
// sort and layout controls a second one. The chips never wrap: the type chips and the tag chips are single horizontal
// strips that scroll (wheel, drag, and the focused chip is kept in view), with a fade at an edge that has more. The tag
// strip is virtualised (one tab stop, arrow keys, Space), so a library with thousands of tags creates only the visible
// chips.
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
    // Room around a chip for its keyboard focus ring.
    readonly property int ring: Theme.focusWidth + Theme.focusOffset
    // The narrowest strips worth showing beside the sort controls (plan values): about three type chips, and about two
    // tag chips beside the tabs.
    readonly property int typeStripMin: 240
    readonly property int stripMin: 120
    readonly property real besideRight: filters.width - 48 - rightGroup.implicitWidth - 16
    // What the chips need on one line: the type strip (all chips, or typeStripMin of them), or the tabs and the
    // narrowest tag strip.
    readonly property real leftNeed: filters.tagsView ? tagTabs.implicitWidth + 8 + filters.stripMin : Math.min(typeRow.implicitWidth + 2 * filters.ring, filters.typeStripMin)
    readonly property bool twoLines: filters.leftNeed > filters.besideRight

    // The overflow cue of a strip: a fade into the background at an edge with more chips beyond it.
    component EdgeFade: Rectangle {
        id: fade

        required property Flickable strip
        required property bool leading

        x: fade.leading ? fade.strip.x : fade.strip.x + fade.strip.width - fade.width
        y: fade.strip.y
        z: 1
        width: 24
        height: fade.strip.height
        visible: fade.strip.visible && (fade.leading ? fade.strip.contentX > 1 : fade.strip.contentX + fade.strip.width < fade.strip.contentWidth - 1)
        Accessible.ignored: true
        gradient: Gradient {
            orientation: Gradient.Horizontal

            GradientStop {
                position: 0
                color: fade.leading ? Theme.bg : Qt.alpha(Theme.bg, 0)
            }
            GradientStop {
                position: 1
                color: fade.leading ? Qt.alpha(Theme.bg, 0) : Theme.bg
            }
        }
    }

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

    // Scrolls a horizontal strip so that `item` (one of its chips) is in view.
    function reveal(strip: Flickable, item: Item) {
        const x = item.mapToItem(strip.contentItem, 0, 0).x;
        const most = Math.max(0, strip.contentWidth - strip.width);
        if (x - filters.ring < strip.contentX)
            strip.contentX = Math.max(0, x - filters.ring);
        else if (x + item.width + filters.ring > strip.contentX + strip.width)
            strip.contentX = Math.min(most, x + item.width + filters.ring - strip.width);
    }

    // A vertical wheel turn scrolls a horizontal strip (mice have no horizontal wheel).
    function wheel(strip: Flickable, delta: real) {
        const most = Math.max(0, strip.contentWidth - strip.width);
        strip.contentX = Math.max(0, Math.min(most, strip.contentX - delta));
    }

    implicitHeight: filters.twoLines ? 14 + leftGroup.height + 8 + rightGroup.implicitHeight + 14 : Math.max(leftGroup.height, rightGroup.implicitHeight) + 28
    objectName: "filterRow"
    Accessible.role: Accessible.Grouping
    Accessible.name: qsTr("Filters")

    Item {
        id: leftGroup

        objectName: "filterLeft"
        x: 24
        y: filters.twoLines ? 14 : 14 + Math.max(0, (rightGroup.implicitHeight - leftGroup.height) / 2)
        width: Math.max(0, filters.twoLines ? filters.width - 48 : filters.besideRight)
        height: filters.tagsView ? tagLine.height : typeStrip.height

        Flickable {
            id: typeStrip

            objectName: "typeChips"
            visible: !filters.tagsView
            width: parent.width
            height: Theme.chipHeight + 2 * filters.ring
            contentWidth: typeRow.implicitWidth + 2 * filters.ring
            contentHeight: typeStrip.height
            flickableDirection: Flickable.HorizontalFlick
            boundsBehavior: Flickable.StopAtBounds
            clip: true

            // Vertical turns only: a touchpad's horizontal scroll is the strip's own.
            WheelHandler {
                orientation: Qt.Vertical
                onWheel: event => filters.wheel(typeStrip, event.angleDelta.y / 2)
            }

            Row {
                id: typeRow
                x: filters.ring
                y: filters.ring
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
                        id: typeChip

                        required property var modelData

                        objectName: "chip-" + typeChip.modelData.value
                        text: typeChip.modelData.text
                        count: typeChip.modelData.count
                        // A checkable button (so assistive technology reads checkable and checked from it), whose
                        // checked state the model decides: a click flips `checked` by itself, so the binding is put
                        // back after the click (a second click on the active chip keeps it pressed).
                        checked: LibraryModel.filter === typeChip.modelData.value
                        onClicked: {
                            LibraryModel.filter = typeChip.modelData.value;
                            typeChip.checked = Qt.binding(() => LibraryModel.filter === typeChip.modelData.value);
                        }
                        onActiveFocusChanged: {
                            if (typeChip.activeFocus)
                                filters.reveal(typeStrip, typeChip);
                        }
                    }
                }
            }
        }

        EdgeFade {
            objectName: "typeChipsMore"
            strip: typeStrip
            leading: false
        }
        EdgeFade {
            objectName: "typeChipsBefore"
            strip: typeStrip
            leading: true
        }

        Item {
            id: tagLine

            // The strip beside the tabs when it keeps its narrowest width there, else on its own line below them.
            readonly property bool beside: leftGroup.width - tagTabs.implicitWidth - 8 >= filters.stripMin

            visible: filters.tagsView
            width: parent.width
            height: tagLine.beside ? Math.max(tagTabs.implicitHeight, tagStrip.height) : tagTabs.implicitHeight + 8 + tagStrip.height

            Segmented {
                id: tagTabs
                objectName: "tagTabs"
                y: tagLine.beside ? (tagLine.height - tagTabs.implicitHeight) / 2 : 0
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

                objectName: "tagChips"
                x: tagLine.beside ? tagTabs.implicitWidth + 8 : 0
                y: tagLine.beside ? (tagLine.height - tagStrip.height) / 2 : tagTabs.implicitHeight + 8
                visible: filters.tagsView
                width: tagLine.beside ? tagLine.width - tagTabs.implicitWidth - 8 : tagLine.width
                height: Theme.chipHeight + 2 * filters.ring
                orientation: ListView.Horizontal
                spacing: 8
                leftMargin: filters.ring
                rightMargin: filters.ring
                clip: true
                reuseItems: true
                boundsBehavior: Flickable.StopAtBounds
                activeFocusOnTab: true
                keyNavigationEnabled: true
                model: filters.tagsView ? LibraryModel.allTags : []
                Keys.onSpacePressed: event => {
                    if (tagStrip.currentItem)
                        (tagStrip.currentItem as Chip).clicked();
                    event.accepted = true;
                }
                Keys.onReturnPressed: event => {
                    if (tagStrip.currentItem)
                        (tagStrip.currentItem as Chip).clicked();
                    event.accepted = true;
                }
                Accessible.role: Accessible.List
                Accessible.name: qsTr("Tags")

                // Vertical turns only: a touchpad's horizontal scroll is the strip's own.
                WheelHandler {
                    orientation: Qt.Vertical
                    onWheel: event => filters.wheel(tagStrip, event.angleDelta.y / 2)
                }

                delegate: Chip {
                    id: tagChip

                    required property var modelData
                    required property int index

                    y: filters.ring
                    text: tagChip.modelData.name
                    count: tagChip.modelData.count
                    // Checkable like the type chips; the selected tags decide `checked` (put back after a click). The
                    // strip holds the keyboard: the current chip has the focus (the view gives it), so assistive
                    // technology announces it, and the strip's own keys toggle it.
                    checked: LibraryModel.selectedTags.indexOf(tagChip.modelData.name) >= 0
                    focusPolicy: Qt.NoFocus
                    onClicked: {
                        tagStrip.currentIndex = tagChip.index;
                        filters.toggleTag(tagChip.modelData.name);
                        tagChip.checked = Qt.binding(() => LibraryModel.selectedTags.indexOf(tagChip.modelData.name) >= 0);
                    }

                    PlButton.FocusRing {
                        shown: tagStrip.activeFocus && tagStrip.currentIndex === tagChip.index
                        baseRadius: Theme.radiusPill
                    }
                }
            }

            EdgeFade {
                objectName: "tagChipsMore"
                strip: tagStrip
                leading: false
            }
            EdgeFade {
                strip: tagStrip
                leading: true
            }
        }
    }

    Row {
        id: rightGroup

        objectName: "filterRight"
        anchors.right: parent.right
        anchors.rightMargin: 24
        y: filters.twoLines ? leftGroup.y + leftGroup.height + 8 : 14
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
