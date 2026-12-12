// SPDX-License-Identifier: AGPL-3.0-or-later
pragma ComponentBehavior: Bound
import QtQuick
import Paperline
import Paperline.Style

// The page overview (VIEW-06, spec §4.4.4 "An expand control turns the strip into the full page-overview grid"): a
// virtualised grid of every page over the desk, thumbnails `cellSize` wide (96-256 px, 32 a step), with the
// filmstrip's selection and context menu. A plain click goes to the page. Keyboard: the arrows move between pages,
// Return or Space go to one, the Menu key (or Shift+F10) opens its menu, Esc closes the overview.
Rectangle {
    id: overview

    property int pageCount: 0
    property int currentPage: 0
    property var thumbSource: function (page) {
        return "";
    }
    property int cellSize: 160
    // Whether export is connected (E15); until then Export pages is disabled and says why.
    property bool exportAvailable: false
    property var selectedPages: []
    property int anchorPage: -1
    readonly property int minCell: 96
    readonly property int maxCell: 256

    signal pageRequested(int page)
    signal exportPagesRequested(var pages)
    signal closeRequested

    // The filmstrip's rules: a plain click goes to the page and clears the selection; Ctrl toggles; Shift selects a
    // range from the last page clicked (the current page before any).
    function select(page: int, modifiers: int) {
        if (modifiers & Qt.ShiftModifier) {
            const anchor = overview.anchorPage >= 0 ? overview.anchorPage : overview.currentPage;
            const range = [];
            for (let i = Math.min(anchor, page); i <= Math.max(anchor, page); ++i)
                range.push(i);
            overview.selectedPages = range;
        } else if (modifiers & Qt.ControlModifier) {
            const pages = overview.selectedPages.slice();
            const at = pages.indexOf(page);
            if (at >= 0)
                pages.splice(at, 1);
            else
                pages.push(page);
            overview.selectedPages = pages.sort((a, b) => a - b);
            overview.anchorPage = page;
        } else {
            overview.selectedPages = [];
            overview.anchorPage = page;
            overview.pageRequested(page);
        }
    }

    function openMenu(page: int, x: real, y: real) {
        if (overview.selectedPages.indexOf(page) < 0)
            overview.selectedPages = [page];
        pageMenu.x = Math.max(0, Math.min(x, overview.width - pageMenu.width));
        pageMenu.y = Math.max(0, Math.min(y, overview.height - pageMenu.implicitHeight));
        pageMenu.open();
    }

    // The grid takes the keyboard (the overview opened).
    function focusGrid() {
        grid.forceActiveFocus(Qt.OtherFocusReason);
    }

    function zoom(steps: int) {
        overview.cellSize = Math.max(overview.minCell, Math.min(overview.maxCell, overview.cellSize + 32 * steps));
    }

    // Shows the current page's cell (once the grid holds the pages again after opening).
    function showCurrent() {
        if (!overview.visible)
            return;
        grid.currentIndex = overview.currentPage;
        grid.positionViewAtIndex(overview.currentPage, GridView.Contain);
    }

    // Closed, the overview holds no cell (E14 review M1): the window keeps one for every document, and its cells would
    // load thumbnails and follow every page change.
    onCurrentPageChanged: overview.showCurrent()
    onVisibleChanged: Qt.callLater(overview.showCurrent)
    color: Theme.desk
    Accessible.role: Accessible.Pane
    Accessible.name: qsTr("Page overview")

    Item {
        id: head
        x: 24
        y: 12
        width: parent.width - 48
        height: 44

        Text {
            anchors.verticalCenter: parent.verticalCenter
            text: qsTr("Page overview")
            textFormat: Text.PlainText
            font: Theme.serif(20)
            color: Theme.ink
            Accessible.role: Accessible.Heading
            Accessible.name: text
        }
        Row {
            anchors.right: parent.right
            anchors.verticalCenter: parent.verticalCenter
            spacing: 2

            PlButton {
                objectName: "overviewZoomOut"
                kind: "quiet"
                iconName: "zoom-out"
                toolTipText: qsTr("Zoom out")
                enabled: overview.cellSize > overview.minCell
                onClicked: overview.zoom(-1)
            }
            PlButton {
                objectName: "overviewZoomIn"
                kind: "quiet"
                iconName: "zoom-in"
                toolTipText: qsTr("Zoom in")
                enabled: overview.cellSize < overview.maxCell
                onClicked: overview.zoom(1)
            }
            PlButton {
                objectName: "overviewClose"
                kind: "quiet"
                iconName: "x"
                toolTipText: qsTr("Close")
                onClicked: overview.closeRequested()
            }
        }
    }

    GridView {
        id: grid
        objectName: "overviewGrid"
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: head.bottom
        anchors.bottom: parent.bottom
        anchors.leftMargin: 24
        anchors.rightMargin: 24
        anchors.topMargin: 8
        cellWidth: overview.cellSize + 16
        cellHeight: Math.round(overview.cellSize * 4 / 3) + 32
        clip: true
        reuseItems: true
        cacheBuffer: grid.cellHeight
        boundsBehavior: Flickable.StopAtBounds
        model: overview.visible ? overview.pageCount : 0
        currentIndex: overview.currentPage
        keyNavigationEnabled: true
        activeFocusOnTab: true
        Accessible.role: Accessible.List
        Accessible.name: qsTr("Pages")
        // Its keys are its own while window shortcuts use them too (the find bar's next, previous and close while it
        // shows; E14 review I1).
        Keys.onShortcutOverride: event => event.accepted = [Qt.Key_Return, Qt.Key_Enter, Qt.Key_Space, Qt.Key_Escape].includes(event.key)
        Keys.onPressed: event => {
            if ((event.key === Qt.Key_Return || event.key === Qt.Key_Enter || event.key === Qt.Key_Space) && grid.currentIndex >= 0)
                overview.select(grid.currentIndex, event.modifiers);
            else if (event.key === Qt.Key_Escape)
                overview.closeRequested();
            else if (event.key === Qt.Key_Menu || (event.key === Qt.Key_F10 && (event.modifiers & Qt.ShiftModifier))) {
                const item = grid.currentItem;
                const p = item ? item.mapToItem(overview, item.width / 2, item.height / 2) : Qt.point(grid.x, grid.y);
                overview.openMenu(grid.currentIndex, p.x, p.y);
            } else
                return;
            event.accepted = true;
        }

        delegate: Item {
            id: cell

            required property int index
            readonly property bool current: cell.index === overview.currentPage
            readonly property bool selected: overview.selectedPages.indexOf(cell.index) >= 0

            width: grid.cellWidth
            height: grid.cellHeight
            Accessible.role: Accessible.ListItem
            Accessible.name: qsTr("Page %1").arg(cell.index + 1)
            Accessible.selectable: true
            Accessible.selected: cell.selected

            Rectangle {
                id: paper
                x: 8
                width: overview.cellSize
                height: Math.round(overview.cellSize * 4 / 3)
                color: Theme.paper
                border.width: cell.current || cell.selected ? 2 : 1
                border.color: cell.current || cell.selected ? Theme.accent : Theme.rule

                Image {
                    anchors.fill: parent
                    anchors.margins: 2
                    source: overview.thumbSource(cell.index)
                    asynchronous: true
                    retainWhileLoading: true
                    sourceSize.width: 256
                    fillMode: Image.PreserveAspectFit
                }
                PlButton.FocusRing {
                    shown: cell.index === grid.currentIndex && grid.activeFocus
                    baseRadius: 0
                }
            }
            Text {
                anchors.top: paper.bottom
                anchors.topMargin: 6
                anchors.horizontalCenter: paper.horizontalCenter
                text: String(cell.index + 1)
                textFormat: Text.PlainText
                font: cell.current ? Theme.smallStrong : Theme.small
                color: cell.current ? Theme.accent : Theme.ink2
            }
            TapHandler {
                id: tap
                acceptedButtons: Qt.LeftButton | Qt.RightButton
                onTapped: (eventPoint, button) => {
                    if (button === Qt.RightButton) {
                        const p = cell.mapToItem(overview, eventPoint.position.x, eventPoint.position.y);
                        overview.openMenu(cell.index, p.x, p.y);
                    } else {
                        overview.select(cell.index, tap.point.modifiers);
                    }
                }
            }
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
                enabled: overview.exportAvailable,
                reason: overview.exportAvailable ? "" : Gates.exportUnavailable
            },
            {
                action: "delete",
                text: qsTr("Delete"),
                enabled: false,
                danger: true
            }
        ]
        onTriggered: index => {
            if (pageMenu.items[index].action === "export" && overview.exportAvailable)
                overview.exportPagesRequested(overview.selectedPages);
        }
    }
}
