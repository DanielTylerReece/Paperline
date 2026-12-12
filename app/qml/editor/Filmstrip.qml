// SPDX-License-Identifier: AGPL-3.0-or-later
pragma ComponentBehavior: Bound
import QtQuick
import Paperline
import Paperline.Style

// Filmstrip (spec §4.4.4): a virtualised horizontal strip of 48×64 thumbnails with numbers; the current page has a
// 2 px accent ring and a bold accent number; Shift/Ctrl select pages for Export pages (EXP-04); page operations and
// the template select are present and disabled (pages class), and so is every context-menu entry but Export pages.
// Only visible thumbnails exist, so a 2,400-page document costs what a short one costs. Keyboard: Left/Right,
// Home/End go to a page, the Menu key (or Shift+F10) opens the context menu.
Rectangle {
    id: strip

    property int pageCount: 0
    property int currentPage: 0
    property var thumbSource: function (page) {
        return "";
    }
    property string pageKind: "note"
    property string templateName: ""
    // Whether export is connected: E15 sets it when it connects the export dialog. Until then Export pages is disabled
    // and says why (never a hollow control).
    property bool exportAvailable: false
    property var selectedPages: []
    property int anchorPage: -1
    // Narrow (a 1100 px window with the tray and the inspector open leaves the strip about 550 px): the page
    // operations and the template select move into one menu, so the thumbnails keep their room.
    readonly property bool compact: strip.width < 760
    // The page operations (spec §4.4.4), present and disabled with the pages class.
    readonly property var pageOperations: [
        {
            id: "add",
            icon: "file-plus",
            text: qsTr("Add page after")
        },
        {
            id: "duplicate",
            icon: "copy",
            text: qsTr("Duplicate page")
        },
        {
            id: "earlier",
            icon: "arrow-left",
            text: qsTr("Move page earlier")
        },
        {
            id: "later",
            icon: "arrow-right",
            text: qsTr("Move page later")
        },
        {
            id: "delete",
            icon: "trash-2",
            text: qsTr("Delete page")
        }
    ]
    readonly property string templateText: strip.pageKind !== "note" ? qsTr("Template: PDF page") : qsTr("Template: %1").arg(strip.templateLabel(strip.templateName))

    signal pageRequested(int page)
    signal exportPagesRequested(var pages)
    signal overviewRequested

    // A plain click goes to the page and clears the selection; Ctrl toggles a page in the selection; Shift selects
    // the range from the last page clicked (the current page before any).
    function select(page: int, modifiers: int) {
        if (modifiers & Qt.ShiftModifier) {
            const anchor = strip.anchorPage >= 0 ? strip.anchorPage : strip.currentPage;
            const range = [];
            for (let i = Math.min(anchor, page); i <= Math.max(anchor, page); ++i)
                range.push(i);
            strip.selectedPages = range;
        } else if (modifiers & Qt.ControlModifier) {
            const pages = strip.selectedPages.slice();
            const at = pages.indexOf(page);
            if (at >= 0)
                pages.splice(at, 1);
            else
                pages.push(page);
            strip.selectedPages = pages.sort((a, b) => a - b);
            strip.anchorPage = page;
        } else {
            strip.selectedPages = [];
            strip.anchorPage = page;
            strip.pageRequested(page);
        }
    }

    // The context menu of `page` at (x, y) in the strip: a page outside the selection becomes the selection.
    function openMenu(page: int, x: real, y: real) {
        if (strip.selectedPages.indexOf(page) < 0)
            strip.selectedPages = [page];
        pageMenu.x = Math.max(0, Math.min(x, strip.width - pageMenu.width));
        pageMenu.y = y - pageMenu.implicitHeight - 4;
        pageMenu.open();
    }

    // A template name as the filmstrip shows it: "Blank" without one, "Methods template" for a Methods reference
    // (`<uuid>:p`, CA24).
    function templateLabel(name: string): string {
        if (name === "")
            return qsTr("Blank");
        if (/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}:p$/.test(name))
            return qsTr("Methods template");
        return name;
    }

    onCurrentPageChanged: list.positionViewAtIndex(strip.currentPage, ListView.Contain)
    implicitHeight: 104
    color: Theme.surface
    Accessible.role: Accessible.Grouping
    Accessible.name: qsTr("Pages")

    Rectangle {
        width: parent.width
        height: 1
        color: Theme.rule
    }

    ListView {
        id: list
        objectName: "strip"
        x: 16
        y: 12
        width: Math.max(0, parent.width - 32 - actions.width - 20)
        height: 82
        orientation: ListView.Horizontal
        spacing: 10
        clip: true
        reuseItems: true
        cacheBuffer: 116
        boundsBehavior: Flickable.StopAtBounds
        model: strip.pageCount
        activeFocusOnTab: true
        Accessible.role: Accessible.List
        Accessible.name: qsTr("Pages")
        Keys.onPressed: event => {
            const last = strip.pageCount - 1;
            if (event.key === Qt.Key_Right && strip.currentPage < last)
                strip.pageRequested(strip.currentPage + 1);
            else if (event.key === Qt.Key_Left && strip.currentPage > 0)
                strip.pageRequested(strip.currentPage - 1);
            else if (event.key === Qt.Key_Home && last >= 0)
                strip.pageRequested(0);
            else if (event.key === Qt.Key_End && last >= 0)
                strip.pageRequested(last);
            else if (event.key === Qt.Key_Menu || (event.key === Qt.Key_F10 && (event.modifiers & Qt.ShiftModifier))) {
                const item = list.itemAtIndex(strip.currentPage);
                const p = item ? item.mapToItem(strip, 0, 0) : Qt.point(list.x, list.y);
                strip.openMenu(strip.currentPage, p.x, p.y);
            } else
                return;
            event.accepted = true;
        }

        delegate: Item {
            id: thumb

            required property int index
            readonly property bool current: thumb.index === strip.currentPage
            readonly property bool selected: strip.selectedPages.indexOf(thumb.index) >= 0

            width: 48
            height: 82
            Accessible.role: Accessible.ListItem
            Accessible.name: qsTr("Page %1").arg(thumb.index + 1)
            Accessible.selectable: true
            Accessible.selected: thumb.selected

            Rectangle {
                width: 48
                height: 64
                color: Theme.paper
                border.width: thumb.current || thumb.selected ? 2 : 1
                border.color: thumb.current || thumb.selected ? Theme.accent : Theme.rule

                Image {
                    anchors.fill: parent
                    anchors.margins: 2
                    source: strip.thumbSource(thumb.index)
                    asynchronous: true
                    retainWhileLoading: true
                    sourceSize.width: 128
                    fillMode: Image.PreserveAspectFit
                }
                PlButton.FocusRing {
                    shown: thumb.current && list.activeFocus
                    baseRadius: 0
                }
            }
            Text {
                y: 68
                anchors.horizontalCenter: parent.horizontalCenter
                text: String(thumb.index + 1)
                textFormat: Text.PlainText
                font: thumb.current ? Theme.smallStrong : Theme.small
                color: thumb.current ? Theme.accent : Theme.ink2
            }
            TapHandler {
                id: tap
                acceptedButtons: Qt.LeftButton | Qt.RightButton
                onTapped: (eventPoint, button) => {
                    if (button === Qt.RightButton) {
                        const p = thumb.mapToItem(strip, eventPoint.position.x, eventPoint.position.y);
                        strip.openMenu(thumb.index, p.x, p.y);
                    } else {
                        strip.select(thumb.index, tap.point.modifiers);
                    }
                }
            }
        }
    }

    Row {
        id: actions
        anchors.right: parent.right
        anchors.rightMargin: 16
        anchors.verticalCenter: parent.verticalCenter
        spacing: 2

        Repeater {
            model: strip.pageOperations

            delegate: PlButton {
                required property var modelData
                objectName: "pageAction-" + modelData.id
                anchors.verticalCenter: parent ? parent.verticalCenter : undefined
                visible: !strip.compact
                kind: "quiet"
                iconName: modelData.icon
                toolTipText: modelData.text
                enabled: false
                disabledReason: Gates.pages
            }
        }
        PlSelect {
            objectName: "templateSelect"
            anchors.verticalCenter: parent.verticalCenter
            visible: !strip.compact
            enabled: false
            disabledReason: Gates.pages
            label: qsTr("Page template")
            value: "current"
            options: [
                {
                    value: "current",
                    text: strip.templateText
                }
            ]
        }
        PlButton {
            id: operations
            objectName: "pageOperations"
            anchors.verticalCenter: parent.verticalCenter
            visible: strip.compact
            kind: "quiet"
            iconName: "file-plus"
            toolTipText: qsTr("Page actions")
            Accessible.role: Accessible.ButtonMenu
            onClicked: operationsMenu.open()

            PlMenu {
                id: operationsMenu
                objectName: "pageOperationsMenu"
                y: -operationsMenu.implicitHeight - 4
                note: Gates.pages
                items: strip.pageOperations.map(o => ({
                            text: o.text,
                            enabled: false
                        })).concat([
                    {
                        text: strip.templateText,
                        enabled: false
                    }
                ])
            }
        }
        PlButton {
            objectName: "overviewToggle"
            anchors.verticalCenter: parent.verticalCenter
            kind: "quiet"
            iconName: "layout-grid"
            toolTipText: qsTr("Page overview")
            onClicked: strip.overviewRequested()
        }
    }

    PlMenu {
        id: pageMenu
        objectName: "pageMenu"
        note: Gates.pages
        items: [
            {
                action: "cut",
                text: qsTr("Cut"),
                enabled: false
            },
            {
                action: "copy",
                text: qsTr("Copy"),
                enabled: false
            },
            {
                action: "paste",
                text: qsTr("Paste"),
                enabled: false
            },
            {
                action: "tag",
                text: qsTr("Tag page"),
                enabled: false
            },
            {
                action: "export",
                text: qsTr("Export pages"),
                enabled: strip.exportAvailable,
                reason: strip.exportAvailable ? "" : Gates.exportUnavailable
            },
            {
                action: "delete",
                text: qsTr("Delete"),
                enabled: false,
                danger: true
            }
        ]
        onTriggered: index => {
            if (pageMenu.items[index].action === "export" && strip.exportAvailable)
                strip.exportPagesRequested(strip.selectedPages);
        }
    }
}
