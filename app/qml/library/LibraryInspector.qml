// SPDX-License-Identifier: AGPL-3.0-or-later
pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Layouts
import Paperline
import Paperline.Style
import Paperline.Bridge

// The library inspector (spec §4.3; the approved design, Final Library inspector): the selection (up to 50 items
// listed, tag coverage over at most 200) with its actions, or the current folder; the sync card at the bottom. The
// organise actions are present and disabled with Gates.library (spec §3, LIB-16); Export works (read-only). Names and
// tags come from the cloud, so they are plain text. Per-item work is bounded; selectionSummary() and detailsOf() are
// O(selected) and O(1) on the model's snapshot (E5).
Rectangle {
    id: inspector

    // How much of a large selection the inspector itemises (plan values).
    readonly property int listLimit: 50
    readonly property int tagLimit: 200
    readonly property int chipLimit: 24
    readonly property int folderTagLimit: 12
    // Bumped when the selection may have changed without selectionCount changing (a replaced selection keeps its
    // count): the model's row signals carry those changes.
    property int revision: 0
    readonly property var summary: inspector.readSummary(inspector.revision, LibraryModel.selectionCount)
    readonly property var documents: inspector.summary.filter(s => s.kind !== "folder")
    // Each document once: the Tags view can list a document and one of its pages.
    readonly property var documentIds: {
        const seen = {};
        const ids = [];
        for (const item of inspector.documents) {
            if (!seen[item.docId]) {
                seen[item.docId] = true;
                ids.push(item.docId);
            }
        }
        return ids;
    }
    readonly property bool trash: LibraryModel.view === "trash"
    readonly property string viewName: ({
            files: qsTr("Files"),
            favorites: qsTr("Favorites"),
            tags: qsTr("Tags"),
            trash: qsTr("Trash")
        })[LibraryModel.view] ?? ""
    // Tag coverage over at most 200 selected items (spec §4.3: chips on all items; dashed "· k of n" on some).
    readonly property var tagCoverage: {
        const counts = {};
        const items = inspector.summary.slice(0, inspector.tagLimit);
        const seen = {};
        let n = 0;
        for (const item of items) {
            if (seen[item.docId])
                continue;
            seen[item.docId] = true;
            n += 1;
            for (const tag of (LibraryModel.detailsOf(item.docId).tags || []))
                counts[tag] = (counts[tag] || 0) + 1;
        }
        return Object.keys(counts).sort().map(tag => ({
                    tag: tag,
                    count: counts[tag],
                    of: n
                }));
    }

    // The model as the target of the row-signal Connections below.
    readonly property var rowSignals: LibraryModel

    signal exportRequested(var docIds)

    // The selection summary; the arguments are what the binding re-reads it on (selectionCount, and `revision` for a
    // selection that changed without changing its count).
    function readSummary(revision: int, count: int): var {
        return LibraryModel.selectionSummary();
    }

    // After row signals: re-read the summary only when it differs (the rows, their names or kinds), so the thumbnails
    // arriving for the grid do not rebuild the selection list. O(selected).
    function refresh() {
        if (LibraryModel.selectionCount === 0 && inspector.summary.length === 0)
            return;
        const next = LibraryModel.selectionSummary();
        const shown = inspector.summary;
        let same = next.length === shown.length;
        for (let i = 0; same && i < next.length; ++i) {
            const a = next[i];
            const b = shown[i];
            same = a.docId === b.docId && a.pageId === b.pageId && a.name === b.name && a.kind === b.kind;
        }
        if (!same)
            inspector.revision += 1;
    }

    objectName: "libraryInspector"
    implicitWidth: Theme.inspectorWidth
    color: Theme.surface
    Accessible.role: Accessible.Pane
    Accessible.name: qsTr("Inspector")

    Connections {
        // LibraryModel's row signals (QAbstractItemModel's). Through a var: qmllint cannot follow the bridge type's
        // prototype chain to QObject (its QAbstractListModel base is not in the bridge module's imports).
        target: inspector.rowSignals

        function onDataChanged() {
            Qt.callLater(inspector.refresh);
        }
        function onModelReset() {
            Qt.callLater(inspector.refresh);
        }
        function onRowsInserted() {
            Qt.callLater(inspector.refresh);
        }
        function onRowsRemoved() {
            Qt.callLater(inspector.refresh);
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
        spacing: 18

        Flickable {
            id: scroller
            Layout.fillWidth: true
            Layout.fillHeight: true
            contentWidth: width
            contentHeight: content.implicitHeight
            clip: true
            boundsBehavior: Flickable.StopAtBounds

            Column {
                id: content
                width: scroller.width
                spacing: 18

                // The selection (spec §4.3 "Selection").
                Column {
                    objectName: "selectionSummary"
                    visible: LibraryModel.selectionCount > 0
                    width: parent.width
                    spacing: 18

                    Item {
                        width: parent.width
                        height: selectionHead.implicitHeight

                        Column {
                            id: selectionHead
                            width: parent.width - clearButton.width - 8
                            spacing: 4

                            Text {
                                text: qsTr("Selection")
                                textFormat: Text.PlainText
                                font: Theme.label
                                color: Theme.ink2
                            }
                            Text {
                                objectName: "selectionTitle"
                                width: parent.width
                                text: {
                                    const n = LibraryModel.selectionCount;
                                    const docs = inspector.documents.length;
                                    if (docs === inspector.summary.length)
                                        return qsTr("%n document(s)", "", n);
                                    if (docs === 0)
                                        return qsTr("%n folder(s)", "", n);
                                    return qsTr("%n item(s)", "", n);
                                }
                                textFormat: Text.PlainText
                                font: Theme.serif(21)
                                color: Theme.ink
                                elide: Text.ElideRight
                            }
                        }
                        PlButton {
                            id: clearButton
                            objectName: "clearSelection"
                            anchors.right: parent.right
                            anchors.top: parent.top
                            kind: "quiet"
                            iconName: "x"
                            size: 32
                            toolTipText: qsTr("Clear selection")
                            onClicked: LibraryModel.clearSelection()
                        }
                    }

                    Column {
                        width: parent.width
                        spacing: 6

                        Repeater {
                            model: inspector.summary.slice(0, inspector.listLimit)

                            delegate: Rectangle {
                                id: selected

                                required property var modelData
                                required property int index
                                readonly property bool folder: selected.modelData.kind === "folder"
                                readonly property string metaText: {
                                    if (selected.folder)
                                        return qsTr("Folder");
                                    const pages = qsTr("%n page(s)", "", LibraryModel.detailsOf(selected.modelData.docId).pageCount ?? 0);
                                    const kind = ({
                                            pdf: qsTr("PDF"),
                                            epub: qsTr("EPUB")
                                        })[selected.modelData.kind] ?? "";
                                    return kind !== "" ? qsTr("%1 · %2").arg(kind).arg(pages) : pages;
                                }

                                width: parent.width
                                height: Math.max(nameText.implicitHeight, metaLabel.implicitHeight) + 18
                                radius: Theme.radiusSmall
                                color: Theme.panel2
                                Accessible.role: Accessible.ListItem
                                Accessible.name: selected.modelData.name
                                Accessible.description: selected.metaText

                                Text {
                                    id: nameText
                                    objectName: "selectedName" + selected.index
                                    x: 10
                                    anchors.verticalCenter: parent.verticalCenter
                                    width: parent.width - 20 - metaLabel.implicitWidth - 8
                                    text: selected.modelData.name
                                    textFormat: Text.PlainText
                                    font: Theme.bodyMedium
                                    color: Theme.ink
                                    elide: Text.ElideRight
                                }
                                Text {
                                    id: metaLabel
                                    anchors.right: parent.right
                                    anchors.rightMargin: 10
                                    anchors.verticalCenter: parent.verticalCenter
                                    text: selected.metaText
                                    textFormat: Text.PlainText
                                    font: Theme.small
                                    color: Theme.ink2
                                }
                            }
                        }

                        Text {
                            objectName: "moreSelected"
                            visible: inspector.summary.length > inspector.listLimit
                            text: qsTr("and %n more", "", inspector.summary.length - inspector.listLimit)
                            textFormat: Text.PlainText
                            font: Theme.small
                            color: Theme.ink2
                        }
                    }

                    // The actions (spec §4.3; LIB-16: nothing here writes). Export is read-only and works.
                    Column {
                        width: parent.width
                        spacing: 6

                        Grid {
                            id: actions
                            width: parent.width
                            columns: 2
                            spacing: 6

                            readonly property real cell: (actions.width - actions.spacing) / 2

                            PlButton {
                                objectName: "action-move"
                                visible: !inspector.trash
                                width: actions.cell
                                kind: "action"
                                iconName: "folder-input"
                                text: qsTr("Move…")
                                enabled: false
                                disabledReason: Gates.library
                            }
                            PlButton {
                                objectName: "action-rename"
                                visible: !inspector.trash
                                width: actions.cell
                                kind: "action"
                                iconName: "pencil"
                                text: qsTr("Rename")
                                enabled: false
                                disabledReason: Gates.library
                            }
                            PlButton {
                                objectName: "action-favorite"
                                visible: !inspector.trash
                                width: actions.cell
                                kind: "action"
                                iconName: "star"
                                text: qsTr("Favorite")
                                enabled: false
                                disabledReason: Gates.library
                            }
                            PlButton {
                                objectName: "action-export"
                                visible: !inspector.trash
                                width: actions.cell
                                kind: "action"
                                iconName: "share"
                                text: qsTr("Export…")
                                shortcutText: SettingsModel.shortcut("export")
                                enabled: inspector.documentIds.length > 0
                                onClicked: inspector.exportRequested(inspector.documentIds)
                            }
                            PlButton {
                                objectName: "action-restore"
                                visible: inspector.trash
                                width: actions.cell
                                kind: "action"
                                iconName: "undo-2"
                                text: qsTr("Restore")
                                enabled: false
                                disabledReason: Gates.library
                            }
                            PlButton {
                                objectName: "action-purge"
                                visible: inspector.trash
                                width: actions.cell
                                kind: "action"
                                iconName: "trash-2"
                                text: qsTr("Delete permanently")
                                danger: true
                                enabled: false
                                disabledReason: Gates.library
                            }
                        }
                        PlButton {
                            objectName: "action-trash"
                            visible: !inspector.trash
                            width: parent.width
                            kind: "action"
                            iconName: "trash-2"
                            text: qsTr("Move to Trash")
                            danger: true
                            enabled: false
                            disabledReason: Gates.library
                        }
                        PlButton {
                            objectName: "action-emptyTrash"
                            visible: inspector.trash
                            width: parent.width
                            kind: "action"
                            iconName: "trash-2"
                            text: qsTr("Empty Trash")
                            danger: true
                            enabled: false
                            disabledReason: Gates.library
                        }
                    }

                    // Tags (TAG-07: shown as read; adding one is an organise action).
                    Column {
                        width: parent.width
                        spacing: 10

                        Text {
                            text: qsTr("Tags")
                            textFormat: Text.PlainText
                            font: Theme.label
                            color: Theme.ink2
                        }
                        Flow {
                            objectName: "tagCoverage"
                            width: parent.width
                            spacing: 6

                            Repeater {
                                model: inspector.tagCoverage.slice(0, inspector.chipLimit)

                                delegate: Chip {
                                    required property var modelData

                                    text: modelData.tag
                                    kind: modelData.count === modelData.of ? "tag" : "partial"
                                    suffix: modelData.count === modelData.of ? "" : qsTr("· %1 of %2").arg(modelData.count).arg(modelData.of)
                                }
                            }
                            Text {
                                visible: inspector.tagCoverage.length > inspector.chipLimit
                                height: 26
                                verticalAlignment: Text.AlignVCenter
                                text: qsTr("+%1").arg(inspector.tagCoverage.length - inspector.chipLimit)
                                textFormat: Text.PlainText
                                font: Theme.small
                                color: Theme.ink2
                            }
                        }
                        Text {
                            objectName: "tagLimitNote"
                            visible: inspector.summary.length > inspector.tagLimit
                            width: parent.width
                            wrapMode: Text.Wrap
                            text: qsTr("Tags are shown for the first 200 selected items")
                            textFormat: Text.PlainText
                            font: Theme.small
                            color: Theme.ink2
                        }
                        PlTextField {
                            objectName: "addTag"
                            property string disabledReason: Gates.library
                            width: parent.width
                            enabled: false
                            iconName: "tag"
                            placeholderText: qsTr("Add a tag")
                            Accessible.description: Gates.library
                        }
                    }
                }

                // The current folder or view (spec §4.3: item counts, total size, tags in use).
                Column {
                    objectName: "folderSummary"
                    visible: LibraryModel.selectionCount === 0
                    width: parent.width
                    spacing: 10

                    Text {
                        text: LibraryModel.view === "files" ? qsTr("This folder") : inspector.viewName
                        textFormat: Text.PlainText
                        font: Theme.label
                        color: Theme.ink2
                    }
                    Text {
                        objectName: "folderTitle"
                        width: parent.width
                        text: LibraryModel.view !== "files" ? inspector.viewName : (LibraryModel.breadcrumb.length > 0 ? LibraryModel.breadcrumb[LibraryModel.breadcrumb.length - 1] : qsTr("Library"))
                        textFormat: Text.PlainText
                        font: Theme.serif(21)
                        color: Theme.ink
                        wrapMode: Text.Wrap
                        maximumLineCount: 2
                        elide: Text.ElideRight
                    }
                    Column {
                        spacing: 2

                        Text {
                            objectName: "folderCount"
                            text: qsTr("%n folder(s)", "", LibraryModel.countFolders)
                            textFormat: Text.PlainText
                            font: Theme.body
                            color: Theme.ink2
                        }
                        Text {
                            objectName: "documentCount"
                            text: qsTr("%n document(s)", "", Math.max(0, LibraryModel.countAll - LibraryModel.countFolders))
                            textFormat: Text.PlainText
                            font: Theme.body
                            color: Theme.ink2
                        }
                        Text {
                            objectName: "folderTotal"
                            text: Gates.dataSize(LibraryModel.totalBytes)
                            textFormat: Text.PlainText
                            font: Theme.body
                            color: Theme.ink2
                        }
                    }

                    Text {
                        visible: LibraryModel.allTags.length > 0
                        topPadding: 8
                        text: qsTr("Tags in use")
                        textFormat: Text.PlainText
                        font: Theme.label
                        color: Theme.ink2
                    }
                    Flow {
                        objectName: "tagsInUse"
                        width: parent.width
                        spacing: 6

                        Repeater {
                            model: LibraryModel.allTags.slice(0, inspector.folderTagLimit)

                            delegate: Chip {
                                required property var modelData

                                text: modelData.name
                                kind: "tag"
                            }
                        }
                        Text {
                            visible: LibraryModel.allTags.length > inspector.folderTagLimit
                            height: 26
                            verticalAlignment: Text.AlignVCenter
                            text: qsTr("+%1").arg(LibraryModel.allTags.length - inspector.folderTagLimit)
                            textFormat: Text.PlainText
                            font: Theme.small
                            color: Theme.ink2
                        }
                    }
                }
            }
        }

        SyncCard {
            Layout.fillWidth: true
            Layout.preferredHeight: implicitHeight
        }
    }
}
