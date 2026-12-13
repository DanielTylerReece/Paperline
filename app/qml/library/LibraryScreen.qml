// SPDX-License-Identifier: AGPL-3.0-or-later
pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Layouts
import QtQuick.Templates as T
import QtQml.Models
import Paperline
import Paperline.Style
import Paperline.Bridge

// The library (spec §4.3; the approved design, Final Library screen): rail, header, filter row, grid or list,
// inspector. Read-only in M1: organise actions are present and disabled with Gates.library; Open and Export work.
// LibraryModel holds rows and selection; this file only binds, routes input and shows the §4.3 states. Both lists are
// the model itself, virtualised; nothing here iterates the rows.
Item {
    id: root

    readonly property bool fetching: SyncStatus.fetchTotal > 0 && SyncStatus.fetchDone < SyncStatus.fetchTotal
    // The engine's word for offline (E4: the "offline" notice follows an Offline event, so nothing shows before the
    // first poll or with manual sync), as the rail's sync ring has it.
    readonly property bool offline: SyncStatus.notice === "offline"
    readonly property string bannerId: ["sync10", "tlsUntrusted", "rePairNeeded", "rePairNeededRestart", "localDataNewer", "serverBusy", "keyringLocked", "noKeyring", "cacheNotDeleted", "unpairFailed", "unpairRecordStuck", "localDataUnavailable"].indexOf(SyncStatus.notice) >= 0 ? SyncStatus.notice : ""
    readonly property string contentState: {
        if (LibraryModel.count === 0 && root.fetching)
            return "skeleton";
        if (LibraryModel.loading)
            return "loading";
        if (LibraryModel.count === 0)
            return "empty";
        return LibraryModel.layoutMode === "list" ? "list" : "grid";
    }
    readonly property string emptyText: root.emptyTextFor(LibraryModel.emptyReason, LibraryModel.selectedTags.length > 0)
    readonly property bool listed: LibraryModel.layoutMode === "list"
    // The most document windows one Open command opens (plan value).
    property int openLimit: 10
    // Whether export is connected: E15 connected exportRequested to its dialog (below), so every Export control works.
    // A host that cannot export sets it false: every Export control is then disabled and says why (controller ruling,
    // E6 review M8: never a hollow control).
    property bool exportAvailable: true
    // The screen's toasts, as the export dialog takes them.
    readonly property alias toastHost: toasts
    // Where the list is. Entering another folder, view, filter, tag tab or tag selection starts with no current row
    // (none rather than the first row: the brief's keyboard rules land the first arrow move on row 0, and nothing in
    // the new list is focused or scrolled to the old list's index). A new screen keeps the model's current row, so
    // coming back from Settings shows the current card (controller ruling, E6 review round 2).
    readonly property string place: [LibraryModel.view, LibraryModel.folderId, LibraryModel.filter, LibraryModel.tagTab, JSON.stringify(Array.from(LibraryModel.selectedTags))].join("\n")
    // The place the current row belongs to. The binding's first evaluation also notifies (QML evaluates bindings after
    // it connects the handlers), so the first place is recorded, not treated as a move.
    property string placeSeen: ""

    signal settingsRequested
    signal exportRequested(var docIds, string format)

    // Export (Task E15): the inspector, the context menu and both shortcuts open the dialog for the selected documents.
    onExportRequested: (docIds, format) => exportDialog.openFor(docIds, [], format)
    onPlaceChanged: {
        if (root.placeSeen !== "" && root.place !== root.placeSeen)
            LibraryModel.currentRow = -1;
        root.placeSeen = root.place;
    }
    Component.onCompleted: root.placeSeen = root.place

    // The empty-state text for an E5 emptyReason (spec §4.3 States; ACC-03 for an empty account). E5 gives "noTags" both
    // when nothing is tagged and when nothing carries the selected tags; the second is a filter that matches nothing.
    function emptyTextFor(reason: string, tagsSelected: bool): string {
        switch (reason) {
        case "noDocuments":
            return Gates.notice("emptyAccount");
        case "emptyFolder":
            return qsTr("This folder is empty");
        case "noFilterMatches":
            return qsTr("Nothing here matches this filter");
        case "emptyTrash":
            return qsTr("Trash is empty");
        case "noFavorites":
            return qsTr("Star documents to find them here");
        case "noTags":
            return tagsSelected ? qsTr("Nothing here matches this filter") : qsTr("Tag documents or pages on your tablet to find them here");
        default:
            return "";
        }
    }

    // The selected documents, each once (the Tags view can list a document and one of its pages). O(selected).
    function selectedDocumentIds(): var {
        const seen = {};
        const ids = [];
        for (const item of LibraryModel.selectionSummary()) {
            if (item.kind !== "folder" && !seen[item.docId]) {
                seen[item.docId] = true;
                ids.push(item.docId);
            }
        }
        return ids;
    }

    function requestExport(format: string) {
        if (!root.exportAvailable) {
            toasts.show(Gates.exportUnavailable, "", false, false);
            return;
        }
        const ids = root.selectedDocumentIds();
        if (ids.length === 0)
            toasts.show(inspectorPanel.exportNeedsDocuments, "", false, false);
        else
            root.exportRequested(ids, format);
    }

    function gate() {
        toasts.show(Gates.library, "", false, false);
    }

    function columns(): int {
        return root.listed ? 1 : grid.cols;
    }

    function focusView() {
        if (root.listed)
            list.forceActiveFocus(Qt.MouseFocusReason);
        else
            grid.forceActiveFocus(Qt.MouseFocusReason);
    }

    function positionAt(row: int) {
        if (root.listed)
            list.positionViewAtIndex(row, ListView.Contain);
        else
            grid.positionViewAtIndex(row, GridView.Contain);
    }

    function itemAt(row: int): Item {
        return root.listed ? list.itemAtIndex(row) : grid.itemAtIndex(row);
    }

    // Whether `row` is selected, read from its delegate (the selected role), or null when the row has no delegate.
    function rowSelected(row: int): var {
        if (root.listed) {
            const listRow = list.itemAtIndex(row) as DocListRow;
            return listRow ? listRow.model.selected === true : null;
        }
        const card = grid.itemAtIndex(row) as DocCard;
        return card ? card.model.selected === true : null;
    }

    function moveCurrent(delta: int, extend: bool) {
        if (LibraryModel.count === 0)
            return;
        const from = LibraryModel.currentRow;
        // With no current row yet, the first move lands on the first row (End on the last).
        const next = from < 0 ? (delta >= LibraryModel.count ? LibraryModel.count - 1 : 0) : Math.max(0, Math.min(LibraryModel.count - 1, from + delta));
        LibraryModel.currentRow = next;
        if (extend)
            LibraryModel.select(next, "range");
        root.positionAt(next);
    }

    function clickRow(row: int, modifiers: int) {
        LibraryModel.select(row, (modifiers & Qt.ControlModifier) ? "toggle" : ((modifiers & Qt.ShiftModifier) ? "range" : "replace"));
        LibraryModel.currentRow = row;
        root.focusView();
    }

    function openContextMenu(row: int, x: real, y: real) {
        // LIB-15: Open in new window and Export are read-only and active; the rest are present and disabled. A right
        // click outside the selection selects that row, as file managers do.
        LibraryModel.currentRow = row;
        const selected = root.rowSelected(row);
        const inSelection = selected === null ? LibraryModel.selectionCount > 0 : selected;
        if (!inSelection)
            LibraryModel.select(row, "replace");
        const docs = root.selectedDocumentIds().length > 0;
        // Open opens the selected documents, or enters a single selected folder; a selection of several folders has
        // nothing to open.
        const openable = docs || LibraryModel.selectionCount === 1;
        contextMenu.items = [
            {
                action: "open",
                text: qsTr("Open in new window"),
                enabled: openable,
                reason: openable ? "" : qsTr("Select documents, or a single folder, to open")
            },
            {
                action: "export",
                text: qsTr("Export…"),
                enabled: root.exportAvailable && docs,
                reason: !root.exportAvailable ? Gates.exportUnavailable : (docs ? "" : inspectorPanel.exportNeedsDocuments),
                shortcut: SettingsModel.shortcut("export")
            },
            {
                action: "favorite",
                text: qsTr("Favorite"),
                enabled: false
            },
            {
                action: "rename",
                text: qsTr("Rename"),
                enabled: false,
                shortcut: SettingsModel.shortcut("rename")
            }
        ].concat(LibraryModel.view === "trash" ? [
            {
                action: "restore",
                text: qsTr("Restore"),
                enabled: false
            }
        ] : []).concat([
            {
                action: "cut",
                text: qsTr("Cut"),
                enabled: false,
                shortcut: SettingsModel.shortcut("cut")
            },
            {
                action: "copy",
                text: qsTr("Copy"),
                enabled: false,
                shortcut: SettingsModel.shortcut("copy")
            },
            {
                action: "tag",
                text: qsTr("Tag…"),
                enabled: false
            },
            {
                action: "trash",
                text: qsTr("Move to Trash"),
                enabled: false,
                danger: true,
                shortcut: SettingsModel.shortcut("delete")
            }
        ]);
        // The menu's margins keep it inside the window (a popup is pushed back in from an edge).
        contextMenu.x = x;
        contextMenu.y = y;
        contextMenu.open();
    }

    function openSelected() {
        const summary = LibraryModel.selectionSummary();
        if (summary.length === 1 && summary[0].kind === "folder") {
            // The selected folder itself (the current row can be elsewhere after keyboard moves).
            LibraryModel.openFolder(summary[0].docId);
            return;
        }
        // At most ten windows from one command (plan value): a large selection never floods the desktop, and the
        // user is told the rest stayed closed.
        const ids = root.selectedDocumentIds();
        for (const id of ids.slice(0, root.openLimit))
            WindowManager.openDocument(id);
        if (ids.length > root.openLimit)
            toasts.show(qsTr("Opened the first %n document(s)", "", root.openLimit), "", false, false);
    }

    function handleKey(event: KeyEvent) {
        const shift = (event.modifiers & Qt.ShiftModifier) !== 0;
        switch (event.key) {
        case Qt.Key_Left:
            if (root.listed)
                return;
            root.moveCurrent(-1, shift);
            break;
        case Qt.Key_Right:
            if (root.listed)
                return;
            root.moveCurrent(1, shift);
            break;
        case Qt.Key_Up:
            root.moveCurrent(-root.columns(), shift);
            break;
        case Qt.Key_Down:
            root.moveCurrent(root.columns(), shift);
            break;
        case Qt.Key_Home:
            root.moveCurrent(-LibraryModel.count, shift);
            break;
        case Qt.Key_End:
            root.moveCurrent(LibraryModel.count, shift);
            break;
        case Qt.Key_Space:
            if (LibraryModel.currentRow >= 0)
                LibraryModel.select(LibraryModel.currentRow, "toggle");
            break;
        case Qt.Key_Return:
        case Qt.Key_Enter:
            if (LibraryModel.currentRow >= 0)
                LibraryModel.activate(LibraryModel.currentRow);
            break;
        case Qt.Key_Escape:
            LibraryModel.clearSelection();
            break;
        case Qt.Key_F10:
            if (!shift)
                return;
            root.openContextMenuAtCurrent();
            break;
        case Qt.Key_Menu:
            root.openContextMenuAtCurrent();
            break;
        default:
            return;
        }
        event.accepted = true;
    }

    function openContextMenuAtCurrent() {
        if (LibraryModel.currentRow < 0)
            return;
        const item = root.itemAt(LibraryModel.currentRow);
        const p = item !== null ? item.mapToItem(root, 24, 24) : Qt.point(root.width / 2, root.height / 2);
        root.openContextMenu(LibraryModel.currentRow, p.x, p.y);
    }

    // The screen paints its own background (spec §4.1 bg) behind everything, so it looks the same in any host window
    // and the chip strips' edge fades blend into what is really behind them (E6 review R3-M1).
    Rectangle {
        objectName: "screenBackground"
        anchors.fill: parent
        z: -1
        color: Theme.bg
        Accessible.ignored: true
    }

    // Toasts are painted above the content (z) but come before it in the child order, so Gates.reasonAt (which follows
    // the child order) finds the controls under the pointer rather than this full-size layer.
    ToastHost {
        id: toasts
        objectName: "libraryToasts"
        z: 2
    }

    ExportDialog {
        id: exportDialog
        // Through the screen's alias: an id named like the dialog's property would shadow it.
        toasts: root.toastHost
    }

    RowLayout {
        anchors.fill: parent
        spacing: 0

        IconRail {
            Layout.fillHeight: true
            current: LibraryModel.view
            onNavigate: target => {
                if (target === "settings")
                    root.settingsRequested();
                else
                    LibraryModel.view = target;
            }
        }

        ColumnLayout {
            Layout.fillWidth: true
            Layout.fillHeight: true
            Layout.minimumWidth: 0
            spacing: 0

            // Header (spec §4.3; the approved design: padding 14/24, rule bottom border).
            Item {
                Layout.fillWidth: true
                implicitHeight: 70

                RowLayout {
                    id: headerRow

                    // The free width beside the New notebook button. The breadcrumb keeps its content width, at least
                    // crumbRoom; the search pill takes the rest up to the spec's 520 px (at least 140), or shrinks to its
                    // icon when a readable pill does not fit beside crumbRoom. Explicit, because Layout.preferredWidth is
                    // a size, not a stretch factor.
                    readonly property real free: headerRow.width - newButton.width - 2 * headerRow.spacing
                    readonly property int crumbRoom: 140
                    readonly property bool searchWide: headerRow.free - 140 >= headerRow.crumbRoom

                    anchors.fill: parent
                    anchors.leftMargin: 24
                    anchors.rightMargin: 24
                    spacing: 20

                    Row {
                        id: breadcrumb

                        // "Library / folder / …" in Files (names from the cloud, plain text), the view's name elsewhere.
                        readonly property var crumbs: LibraryModel.view !== "files" ? [
                            {
                                id: "",
                                name: ({
                                        favorites: qsTr("Favorites"),
                                        tags: qsTr("Tags"),
                                        trash: qsTr("Trash")
                                    })[LibraryModel.view] ?? ""
                            }
                        ] : [
                            {
                                id: "",
                                name: qsTr("Library")
                            }
                        ].concat(LibraryModel.breadcrumb.map((name, i) => ({
                                    id: LibraryModel.breadcrumbIds[i],
                                    name: name
                                })))
                        // Ancestors are elided at ancestorMax each and the current crumb takes the rest. When the
                        // ancestors leave the current crumb less than crumbMin, they give way: the current crumb (elided)
                        // and Back remain. O(depth), the depth bounded by E5 (64).
                        readonly property int ancestorMax: 120
                        readonly property int crumbMin: 80
                        readonly property real backWidth: backButton.visible ? backButton.width + breadcrumb.spacing : 0
                        readonly property real separatorWidth: Math.ceil(crumbFont.advanceWidth("/")) + 2 * breadcrumb.spacing
                        readonly property real ancestorsWidth: {
                            let w = 0;
                            for (let i = 0; i + 1 < breadcrumb.crumbs.length; ++i)
                                w += Math.min(breadcrumb.ancestorMax, Math.ceil(crumbFont.advanceWidth(breadcrumb.crumbs[i].name)) + 1) + breadcrumb.separatorWidth;
                            return w;
                        }
                        readonly property bool showAncestors: breadcrumb.width - breadcrumb.backWidth - breadcrumb.ancestorsWidth >= breadcrumb.crumbMin
                        readonly property real lastWidth: Math.max(0, breadcrumb.width - breadcrumb.backWidth - (breadcrumb.showAncestors ? breadcrumb.ancestorsWidth : 0))
                        // The width the whole breadcrumb needs, ancestors at their capped width (the search pill leaves it).
                        readonly property real naturalWidth: breadcrumb.backWidth + breadcrumb.ancestorsWidth + Math.ceil(crumbFont.advanceWidth(breadcrumb.crumbs[breadcrumb.crumbs.length - 1].name)) + 1

                        objectName: "breadcrumb"
                        Layout.fillWidth: true
                        Layout.preferredWidth: 0
                        Layout.minimumWidth: headerRow.crumbRoom
                        Layout.fillHeight: true
                        spacing: 8
                        clip: true
                        Accessible.role: Accessible.Grouping
                        Accessible.name: qsTr("Breadcrumb")

                        FontMetrics {
                            id: crumbFont
                            font: Theme.serif(22)
                        }

                        PlButton {
                            id: backButton
                            objectName: "backButton"
                            anchors.verticalCenter: parent.verticalCenter
                            visible: LibraryModel.view === "files" && LibraryModel.folderId !== ""
                            kind: "quiet"
                            iconName: "chevron-left"
                            size: 32
                            toolTipText: qsTr("Back")
                            onClicked: LibraryModel.back()
                        }
                        Repeater {
                            // Ancestors in ink2 and clickable, the current one in ink.
                            model: breadcrumb.crumbs

                            delegate: Row {
                                id: crumb

                                required property var modelData
                                required property int index
                                readonly property bool last: crumb.index === breadcrumb.crumbs.length - 1

                                anchors.verticalCenter: parent ? parent.verticalCenter : undefined
                                visible: crumb.last || breadcrumb.showAncestors
                                spacing: 8

                                Text {
                                    anchors.verticalCenter: parent.verticalCenter
                                    visible: crumb.index > 0 && breadcrumb.showAncestors
                                    text: "/"
                                    textFormat: Text.PlainText
                                    font: Theme.serif(22)
                                    color: Theme.ink2
                                    Accessible.ignored: true
                                }
                                T.Button {
                                    id: link

                                    objectName: "crumb" + crumb.index
                                    anchors.verticalCenter: parent.verticalCenter
                                    // A long folder name is elided rather than pushing the header apart.
                                    width: Math.min(implicitWidth, crumb.last ? breadcrumb.lastWidth : breadcrumb.ancestorMax)
                                    implicitWidth: implicitContentWidth + leftPadding + rightPadding
                                    implicitHeight: implicitContentHeight + topPadding + bottomPadding
                                    padding: 0
                                    enabled: !crumb.last
                                    text: crumb.modelData.name
                                    font: Theme.serif(22)
                                    hoverEnabled: true
                                    focusPolicy: Qt.StrongFocus
                                    onClicked: LibraryModel.openFolder(crumb.modelData.id)
                                    Accessible.role: crumb.last ? Accessible.StaticText : Accessible.Link
                                    Accessible.name: link.text
                                    contentItem: Text {
                                        objectName: "crumbText" + crumb.index
                                        text: link.text
                                        textFormat: Text.PlainText
                                        font: link.font
                                        color: crumb.last ? Theme.ink : (link.hovered ? Theme.ink : Theme.ink2)
                                        elide: Text.ElideRight
                                    }
                                    background: Item {
                                        PlButton.FocusRing {
                                            shown: link.visualFocus
                                            baseRadius: Theme.radiusCheck
                                        }
                                    }
                                }
                            }
                        }
                    }

                    PlTextField {
                        objectName: "searchPill"
                        property string disabledReason: Gates.search
                        Layout.preferredWidth: headerRow.searchWide ? Math.min(520, Math.max(140, headerRow.free - Math.max(headerRow.crumbRoom, breadcrumb.naturalWidth))) : Theme.controlHeightLarge
                        pill: true
                        iconName: "search"
                        enabled: false
                        // The key cap's 12 px margin and an 8 px gap before it.
                        rightPadding: headerRow.searchWide ? searchKeys.width + 20 : 0
                        placeholderText: headerRow.searchWide ? qsTr("Search or jump to a document…") : ""
                        accessibleName: qsTr("Search or jump to a document…")
                        Accessible.description: Gates.search

                        KeyCap {
                            id: searchKeys
                            objectName: "searchKeys"
                            anchors.right: parent.right
                            anchors.rightMargin: 12
                            anchors.verticalCenter: parent.verticalCenter
                            visible: headerRow.searchWide
                            keys: SettingsModel.shortcut("search-palette")
                        }
                    }

                    SplitButton {
                        id: newButton
                        Layout.alignment: Qt.AlignRight
                        text: qsTr("New notebook")
                        iconName: "plus"
                        primaryEnabled: false
                        disabledReason: Gates.library
                        menuLabel: qsTr("More: new folder, add quick sheet, upload")
                        menuNote: Gates.library
                        menuItems: [
                            {
                                text: qsTr("New folder"),
                                enabled: false,
                                shortcut: SettingsModel.shortcut("new-folder")
                            },
                            {
                                text: qsTr("Add quick sheet"),
                                enabled: false,
                                shortcut: SettingsModel.shortcut("quick-sheet")
                            },
                            {
                                text: qsTr("Upload PDF, EPUB or RMDOC…"),
                                enabled: false,
                                shortcut: SettingsModel.shortcut("import")
                            }
                        ]
                    }
                }

                Rectangle {
                    anchors.bottom: parent.bottom
                    width: parent.width
                    height: 1
                    color: Theme.rule
                }
            }

            // Offline (spec §4.3 state "Offline"; ACC-08). "· n changes waiting" is always 0 in M1 (OD-E6-1).
            Rectangle {
                objectName: "offlineBar"
                Layout.fillWidth: true
                visible: root.offline
                implicitHeight: 32
                color: Theme.panel2
                Accessible.role: Accessible.AlertMessage
                Accessible.name: offlineText.text

                Row {
                    x: 24
                    anchors.verticalCenter: parent.verticalCenter
                    spacing: 8

                    Icon {
                        anchors.verticalCenter: parent.verticalCenter
                        iconName: "wifi-off"
                        color: Theme.ink2
                        size: 16
                    }
                    Text {
                        id: offlineText
                        objectName: "offlineText"
                        anchors.verticalCenter: parent.verticalCenter
                        text: qsTr("No connection to the sync server · showing your cached library")
                        textFormat: Text.PlainText
                        font: Theme.small
                        color: Theme.ink2
                    }
                }
            }

            // Sync notices (spec §4.3 "Read-only server state", §13.1): one banner, the snapshot's one notice.
            Rectangle {
                objectName: "noticeBanner"
                Layout.fillWidth: true
                Layout.leftMargin: 24
                Layout.rightMargin: 24
                Layout.topMargin: 12
                visible: root.bannerId !== ""
                implicitHeight: bannerRow.implicitHeight + 20
                radius: Theme.radiusRail
                color: Theme.panel2
                border.width: 1
                border.color: Theme.err
                Accessible.role: Accessible.AlertMessage
                Accessible.name: noticeText.text

                RowLayout {
                    id: bannerRow
                    anchors.fill: parent
                    anchors.margins: 10
                    spacing: 10

                    Icon {
                        Layout.alignment: Qt.AlignTop
                        iconName: "triangle-alert"
                        color: Theme.err
                    }
                    Text {
                        id: noticeText
                        objectName: "noticeText"
                        Layout.fillWidth: true
                        text: Gates.notice(root.bannerId)
                        textFormat: Text.PlainText
                        wrapMode: Text.Wrap
                        font: Theme.body
                        color: Theme.ink
                    }
                    PlButton {
                        id: noticeAction

                        // keyringLocked: Sync now re-reads the keyring (B6f; CA57), as its notice text says.
                        readonly property bool syncs: root.bannerId === "sync10" || root.bannerId === "keyringLocked"

                        objectName: "noticeAction"
                        visible: noticeAction.text !== ""
                        size: 32
                        text: noticeAction.syncs ? qsTr("Sync now") : (["tlsUntrusted", "rePairNeeded", "rePairNeededRestart", "noKeyring", "cacheNotDeleted", "unpairFailed", "unpairRecordStuck", "localDataUnavailable"].indexOf(root.bannerId) >= 0 ? qsTr("Open settings") : "")
                        onClicked: {
                            if (noticeAction.syncs)
                                SyncStatus.syncNow();
                            else
                                root.settingsRequested();
                        }
                    }
                }
            }

            // LIB-14: official cloud accounts without Connect (E4 decides), dismissible.
            Rectangle {
                objectName: "cloudWarning"
                Layout.fillWidth: true
                Layout.leftMargin: 24
                Layout.rightMargin: 24
                Layout.topMargin: 12
                visible: SyncStatus.cloudLimitWarning
                implicitHeight: 44
                radius: Theme.radiusRail
                color: Theme.accentSoft
                Accessible.role: Accessible.AlertMessage
                Accessible.name: cloudText.text

                Text {
                    id: cloudText
                    objectName: "cloudText"
                    x: 14
                    anchors.verticalCenter: parent.verticalCenter
                    width: parent.width - 70
                    text: qsTr("Documents stop syncing after 50 days of inactivity")
                    textFormat: Text.PlainText
                    font: Theme.body
                    color: Theme.ink
                    elide: Text.ElideRight
                }
                PlButton {
                    objectName: "cloudWarningDismiss"
                    anchors.right: parent.right
                    anchors.rightMargin: 6
                    anchors.verticalCenter: parent.verticalCenter
                    kind: "quiet"
                    iconName: "x"
                    size: 32
                    toolTipText: qsTr("Dismiss")
                    onClicked: SyncStatus.dismissCloudLimitWarning()
                }
            }

            FilterRow {
                Layout.fillWidth: true
            }

            Item {
                Layout.fillWidth: true
                Layout.fillHeight: true

                Grid {
                    // First sync (spec §4.3): skeleton cards; they pulse unless motion is reduced.
                    objectName: "skeletons"
                    visible: root.contentState === "skeleton"
                    x: 24
                    y: 4
                    columns: grid.cols
                    spacing: Theme.gridGap
                    Accessible.role: Accessible.Grouping
                    Accessible.name: qsTr("Fetching library")

                    Repeater {
                        model: 12

                        delegate: Rectangle {
                            id: skeleton

                            width: grid.cellWidth - Theme.gridGap
                            height: grid.cellHeight - Theme.gridGap
                            radius: Theme.radiusCard
                            color: Theme.surface
                            border.width: 1
                            border.color: Theme.rule
                            Accessible.ignored: true

                            Rectangle {
                                x: 8
                                y: 8
                                width: parent.width - 16
                                height: Theme.cardWell * LibraryModel.gridZoom
                                radius: Theme.radiusSmall
                                color: Theme.panel2
                            }
                            SequentialAnimation on opacity {
                                running: !Theme.reducedMotion && root.contentState === "skeleton"
                                loops: Animation.Infinite
                                // Stopped mid-pulse (the first sync ended, or reduced motion was switched on): fully
                                // opaque again.
                                onStopped: skeleton.opacity = 1

                                NumberAnimation {
                                    to: 0.55
                                    duration: Theme.spinMs
                                }
                                NumberAnimation {
                                    to: 1
                                    duration: Theme.spinMs
                                }
                            }
                        }
                    }
                }

                Column {
                    anchors.centerIn: parent
                    width: Math.min(parent.width - 48, 520)
                    visible: root.contentState === "empty"
                    spacing: 12

                    Text {
                        objectName: "emptyText"
                        width: parent.width
                        text: root.emptyText
                        textFormat: Text.PlainText
                        wrapMode: Text.Wrap
                        font: Theme.serif(20)
                        color: Theme.ink2
                        horizontalAlignment: Text.AlignHCenter
                        Accessible.role: Accessible.StaticText
                        Accessible.name: root.emptyText
                    }
                    PlButton {
                        objectName: "checkPairing"
                        anchors.horizontalCenter: parent.horizontalCenter
                        visible: LibraryModel.emptyReason === "noDocuments"
                        kind: "quiet"
                        text: qsTr("Check the pairing details")
                        onClicked: root.settingsRequested()
                    }
                }

                // Each view's currentIndex follows LibraryModel.currentRow, so the view gives the current item the
                // keyboard focus and assistive technology announces each move (M9). It follows only once the view has
                // been laid out: a view that tracks a current row before it has its width (one column) keeps a
                // shifted origin after the relayout. The Binding re-applies after a model change, which resets an item
                // view's current index to 0.
                Binding {
                    target: grid
                    property: "currentIndex"
                    value: LibraryModel.currentRow
                    when: grid.laidOut && grid.model !== null
                    restoreMode: Binding.RestoreNone
                }
                Binding {
                    target: list
                    property: "currentIndex"
                    value: LibraryModel.currentRow
                    when: list.laidOut && list.model !== null
                    restoreMode: Binding.RestoreNone
                }

                GridView {
                    id: grid

                    property bool laidOut: false

                    function markLaidOut() {
                        grid.laidOut = true;
                    }

                    readonly property int cols: Math.max(1, Math.floor((width + Theme.gridGap) / (Theme.cardMinWidth * LibraryModel.gridZoom + Theme.gridGap)))

                    objectName: "libraryGrid"
                    anchors.fill: parent
                    anchors.leftMargin: 24
                    // cellWidth divides the width including one trailing gap, which this margin absorbs.
                    anchors.rightMargin: 24 - Theme.gridGap
                    anchors.topMargin: 4
                    anchors.bottomMargin: 28
                    visible: root.contentState === "grid"
                    clip: true
                    // Only the view on screen is bound, so the hidden one makes no delegates (nor thumbnail requests).
                    model: root.contentState === "grid" ? LibraryModel : null
                    onWidthChanged: {
                        if (grid.width > 0 && !grid.laidOut)
                            Qt.callLater(grid.markLaidOut);
                    }
                    reuseItems: true
                    cacheBuffer: cellHeight
                    cellWidth: Math.floor(width / cols)
                    cellHeight: Math.round(Theme.cardWell * LibraryModel.gridZoom) + 96 + Theme.gridGap
                    keyNavigationEnabled: false
                    activeFocusOnTab: true
                    Keys.onPressed: event => root.handleKey(event)
                    Accessible.role: Accessible.List
                    Accessible.name: qsTr("Documents")

                    delegate: DocCard {
                        id: card

                        width: grid.cellWidth - Theme.gridGap
                        zoom: LibraryModel.gridZoom
                        current: grid.activeFocus && card.index === LibraryModel.currentRow
                        onClicked: (row, modifiers) => root.clickRow(row, modifiers)
                        onDoubleClicked: row => LibraryModel.activate(row)
                        onContextRequested: (row, px, py) => {
                            const p = card.mapToItem(root, px, py);
                            root.openContextMenu(row, p.x, p.y);
                        }
                        onRetryRequested: docId => LibraryModel.retry(docId)
                    }
                }

                ListView {
                    id: list

                    property bool laidOut: false

                    function markLaidOut() {
                        list.laidOut = true;
                    }

                    objectName: "libraryList"
                    anchors.fill: parent
                    anchors.leftMargin: 24
                    anchors.rightMargin: 24
                    anchors.bottomMargin: 28
                    visible: root.contentState === "list"
                    clip: true
                    model: root.contentState === "list" ? LibraryModel : null
                    onWidthChanged: {
                        if (list.width > 0 && !list.laidOut)
                            Qt.callLater(list.markLaidOut);
                    }
                    reuseItems: true
                    cacheBuffer: 400
                    spacing: 2
                    keyNavigationEnabled: false
                    activeFocusOnTab: true
                    Keys.onPressed: event => root.handleKey(event)
                    Accessible.role: Accessible.List
                    Accessible.name: qsTr("Documents")
                    headerPositioning: ListView.OverlayHeader
                    header: DocListRow.Header {
                        width: list.width
                        z: 2
                    }

                    delegate: DocListRow {
                        id: listRow

                        width: list.width
                        current: list.activeFocus && listRow.index === LibraryModel.currentRow
                        onClicked: (row, modifiers) => root.clickRow(row, modifiers)
                        onDoubleClicked: row => LibraryModel.activate(row)
                        onContextRequested: (row, px, py) => {
                            const p = listRow.mapToItem(root, px, py);
                            root.openContextMenu(row, p.x, p.y);
                        }
                        onRetryRequested: docId => LibraryModel.retry(docId)
                    }
                }
            }
        }

        LibraryInspector {
            id: inspectorPanel
            Layout.preferredWidth: Theme.inspectorWidth
            Layout.minimumWidth: Theme.inspectorWidth
            Layout.maximumWidth: Theme.inspectorWidth
            Layout.fillHeight: true
            exportAvailable: root.exportAvailable
            onExportRequested: docIds => root.exportRequested(docIds, "pdf")
        }
    }

    PlMenu {
        id: contextMenu
        objectName: "contextMenu"
        margins: 8
        note: Gates.library
        onTriggered: index => {
            switch (contextMenu.items[index].action) {
            case "open":
                root.openSelected();
                break;
            case "export":
                root.requestExport("pdf");
                break;
            }
        }
    }

    TapHandler {
        // LIB-02: the mouse Back button goes up one folder.
        acceptedButtons: Qt.BackButton
        onTapped: LibraryModel.back()
    }

    PlShortcut {
        action: "select-all"
        host: root
        onActivated: LibraryModel.selectAll()
    }
    PlShortcut {
        action: "export"
        host: root
        onActivated: root.requestExport("pdf")
    }
    PlShortcut {
        action: "export-rmdoc"
        host: root
        onActivated: root.requestExport("rmdoc")
    }
    PlShortcut {
        action: "zoom-in"
        host: root
        onActivated: LibraryModel.zoomIn()
    }
    PlShortcut {
        action: "zoom-out"
        host: root
        onActivated: LibraryModel.zoomOut()
    }
    PlShortcut {
        action: "zoom-reset"
        host: root
        onActivated: LibraryModel.zoomReset()
    }
    PlShortcut {
        action: "fullscreen"
        host: root
        onActivated: {
            const w = root.Window.window;
            if (w)
                w.visibility = w.visibility === Window.FullScreen ? Window.Windowed : Window.FullScreen;
        }
    }
    Instantiator {
        // The organise actions of §4.10 exist and explain why they do nothing yet (LIB-03..09, TAG-05/06).
        model: ["new-notebook", "new-folder", "quick-sheet", "import", "move", "cut", "copy", "paste", "delete", "rename"]
        delegate: PlShortcut {
            required property string modelData
            action: modelData
            host: root
            onActivated: root.gate()
        }
    }
    Instantiator {
        model: ["find", "search-palette"]
        delegate: PlShortcut {
            required property string modelData
            action: modelData
            host: root
            onActivated: toasts.show(Gates.search, "", false, false)
        }
    }

    HoverHandler {
        id: reasonHover
    }

    PlToolTip {
        readonly property string reason: reasonHover.hovered ? Gates.reasonAt(root, reasonHover.point.position.x, reasonHover.point.position.y) : ""
        objectName: "reasonTip"
        x: reasonHover.point.position.x + 12
        y: reasonHover.point.position.y + 18
        visible: reason !== ""
        text: reason
    }
}
