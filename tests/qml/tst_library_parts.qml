// SPDX-License-Identifier: AGPL-3.0-or-later
import QtQuick
import QtTest
import Paperline
import Paperline.Style
import Paperline.Bridge
import Paperline.TestSeams

// The library's parts with synthetic values (spec §4.3 card states and badges, LIB-12; Task E6).
TestCase {
    id: testCase
    name: "LibraryParts"
    when: windowShown
    // TestCase is invisible by default; its children must be visible to receive mouse events and childAt().
    visible: true
    width: 1100
    height: 800

    property var made: []

    // Creates a part without asserting (benchmark_* functions must not assert: a failing check there loops forever).
    function create(type: string, props: var): var {
        const component = Qt.createComponent("Paperline", type, Component.PreferSynchronous);
        return component.status === Component.Ready ? component.createObject(testCase, props || {}) : null;
    }

    function make(type: string, props: var): var {
        const component = Qt.createComponent("Paperline", type, Component.PreferSynchronous);
        verify(component.status === Component.Ready, type + ": " + component.errorString());
        const object = component.createObject(testCase, props || {});
        verify(object !== null, type);
        testCase.made.push(object);
        return object;
    }

    function row(overrides: var): var {
        const base = {
            docId: "11111111-2222-4333-8444-555555555555",
            name: "Synthetic notebook",
            kind: "notebook",
            fileType: "notebook",
            pageCount: 3,
            modified: Date.now(),
            sizeBytes: 2048,
            tags: [],
            pinned: false,
            state: "ready",
            isNew: false,
            selected: false,
            thumbSource: "",
            itemCount: 0,
            pageId: "",
            pageNumber: 0
        };
        for (const key in overrides)
            base[key] = overrides[key];
        return base;
    }

    function cleanup() {
        for (const object of testCase.made) {
            if (object)
                object.destroy();
        }
        testCase.made = [];
        Theme.scheme = "system";
        LibraryModel.view = "files";
        wait(0);
    }

    function cleanupTestCase() {
        // Later test files see the real sync status again.
        verify(Seams.syncStatus("{}"));
    }

    function test_card_meta_and_kind_badge() {
        const card = make("DocCard", {
            index: 0,
            model: row({}),
            zoom: 1
        });
        compare(findChild(card, "kindBadge").text, "NOTEBOOK");
        verify(findChild(card, "meta").text.indexOf("3 pages") === 0);
        verify(findChild(card, "meta").text.indexOf("Today") > 0);
        const folder = make("DocCard", {
            index: 1,
            model: row({
                kind: "folder",
                fileType: "",
                itemCount: 1
            }),
            zoom: 1
        });
        compare(findChild(folder, "kindBadge").text, "FOLDER");
        compare(findChild(folder, "meta").text, "1 item");
        verify(findChild(folder, "folderIcon").visible);
        compare(findChild(folder, "thumbnail").source.toString(), "", "a folder asks for no thumbnail");
        const single = make("DocCard", {
            index: 2,
            model: row({
                pageCount: 1,
                modified: 0
            }),
            zoom: 1
        });
        compare(findChild(single, "meta").text, "1 page", "no date without a modification time");
        // E16 goldens: on the narrowest card a long date stays inside the card (elided), never past its frame.
        const narrow = make("DocCard", {
            index: 3,
            model: row({
                modified: new Date(2025, 11, 28, 12).getTime()
            }),
            zoom: 1,
            width: Theme.cardMinWidth
        });
        const meta = findChild(narrow, "meta");
        verify(meta.mapToItem(narrow, meta.width, 0).x <= narrow.width, "meta ends at " + meta.mapToItem(narrow, meta.width, 0).x);
        compare(meta.elide, Text.ElideRight);
    }

    function test_card_names_are_plain_text() {
        // D3 review: a name from the cloud never renders as rich text (nor fetches an <img>).
        const card = make("DocCard", {
            index: 0,
            model: row({
                name: "<b>Bold</b> <img src=\"https://example.test/x.png\">"
            }),
            zoom: 1
        });
        const title = findChild(card, "title");
        compare(title.textFormat, Text.PlainText);
        compare(title.text, "<b>Bold</b> <img src=\"https://example.test/x.png\">");
        compare(card.Accessible.name, "<b>Bold</b> <img src=\"https://example.test/x.png\">");
    }

    function test_card_thumbnail_keeps_the_old_picture_while_a_new_url_loads() {
        // E5 review M7: a rename or pin changes the index hash, so the URL changes; the card keeps its picture.
        const card = make("DocCard", {
            index: 0,
            model: row({
                // Any loadable URL: the card binds it unchanged (the thumbnail provider needs a paired account).
                thumbSource: "qrc:/qt/qml/Paperline/Style/icons/folder.svg"
            }),
            zoom: 1
        });
        const image = findChild(card, "thumbnail");
        compare(image.source.toString(), "qrc:/qt/qml/Paperline/Style/icons/folder.svg");
        verify(image.retainWhileLoading);
        verify(image.asynchronous);
        compare(image.sourceSize.width, 256);
    }

    function test_card_selection_outline_and_favourite_star() {
        Theme.scheme = "light";
        const card = make("DocCard", {
            index: 0,
            model: row({
                selected: true,
                pinned: true
            }),
            zoom: 1
        });
        verify(findChild(card, "selectionOutline").visible);
        compare(findChild(card, "selectionOutline").border.color, Theme.accent);
        verify(findChild(card, "checkBadge").visible);
        verify(findChild(card, "favoriteStar").visible);
        verify(card.Accessible.selected);
        const plain = make("DocCard", {
            index: 1,
            model: row({}),
            zoom: 1
        });
        verify(!findChild(plain, "selectionOutline").visible);
        verify(!findChild(plain, "checkBadge").visible);
        verify(!findChild(plain, "favoriteStar").visible);
        verify(!plain.Accessible.selected);
    }

    function test_card_badges_for_every_document_state() {
        const expected = {
            downloadFailed: "Download failed",
            quarantined: "Unreadable",
            newerFormat: "Update Paperline to view",
            archived: "Archived",
            incomplete: "Incomplete on server",
            downloading: "Downloading",
            ready: "",
            metadataOnly: ""
        };
        for (const state in expected) {
            const card = make("DocCard", {
                index: 0,
                model: row({
                    state: state
                }),
                zoom: 1
            });
            const badge = findChild(card, "stateBadge");
            compare(badge.visible, expected[state] !== "", state);
            if (expected[state] !== "")
                compare(badge.text, expected[state], state);
            compare(findChild(card, "retryButton").visible, state === "downloadFailed", state);
        }
        const failed = make("DocCard", {
            index: 0,
            model: row({
                state: "downloadFailed"
            }),
            zoom: 1
        });
        const spy = createTemporaryObject(spyComponent, testCase, {
            target: failed,
            signalName: "retryRequested"
        });
        waitForRendering(failed);
        mouseClick(findChild(failed, "retryButton"));
        compare(spy.count, 1);
        compare(spy.signalArguments[0][0], "11111111-2222-4333-8444-555555555555");
        const quarantined = make("DocCard", {
            index: 0,
            model: row({
                state: "quarantined"
            }),
            zoom: 1
        });
        compare(findChild(quarantined, "stateBadge").Accessible.description, "This document could not be read; it is left unchanged");
        const fresh = make("DocCard", {
            index: 0,
            model: row({
                isNew: true
            }),
            zoom: 1
        });
        verify(findChild(fresh, "newBadge").visible);
        compare(fresh.Accessible.description, "NOTEBOOK, " + findChild(fresh, "meta").text);
    }

    function test_card_reports_clicks_with_modifiers() {
        const card = make("DocCard", {
            index: 4,
            model: row({}),
            zoom: 1
        });
        const spy = createTemporaryObject(spyComponent, testCase, {
            target: card,
            signalName: "clicked"
        });
        mouseClick(card, 20, 20, Qt.LeftButton, Qt.ControlModifier);
        compare(spy.count, 1);
        compare(spy.signalArguments[0][0], 4);
        compare(spy.signalArguments[0][1], Qt.ControlModifier);
        const context = createTemporaryObject(spyComponent, testCase, {
            target: card,
            signalName: "contextRequested"
        });
        mouseClick(card, 20, 20, Qt.RightButton);
        compare(context.count, 1);
        compare(context.signalArguments[0][0], 4);
        compare(spy.count, 1, "a right click is not a selection click");
    }

    function test_card_reports_double_clicks() {
        // A card of its own: taps on another card just before would count towards its tap count.
        const card = make("DocCard", {
            index: 7,
            model: row({}),
            zoom: 1
        });
        const doubled = createTemporaryObject(spyComponent, testCase, {
            target: card,
            signalName: "doubleClicked"
        });
        mouseDoubleClickSequence(card, 20, 20);
        compare(doubled.count, 1);
        compare(doubled.signalArguments[0][0], 7);
    }

    function test_list_row_columns_follow_the_width() {
        const wide = make("DocListRow", {
            index: 0,
            model: row({
                tags: ["work"]
            }),
            width: 900
        });
        verify(findChild(wide, "colTags").visible);
        verify(findChild(wide, "colSize").visible);
        compare(findChild(wide, "colTags").text, "work");
        compare(findChild(wide, "colPages").text, "3 pages");
        compare(findChild(wide, "colKind").text, "NOTEBOOK");
        compare(findChild(wide, "colModified").text, "Today");
        compare(findChild(wide, "colSize").text, Gates.dataSize(2048));
        const narrow = make("DocListRow", {
            index: 0,
            model: row({}),
            width: 480
        });
        verify(!findChild(narrow, "colTags").visible);
        verify(!findChild(narrow, "colSize").visible);
        verify(findChild(narrow, "colName").visible);
        verify(findChild(narrow, "colName").width > 0);
        // The list at the minimum window (840 px: 416 px wide): Modified gives way too, so names stay readable.
        const minimum = make("DocListRow", {
            index: 0,
            model: row({}),
            width: 416
        });
        verify(!findChild(minimum, "colModified").visible);
        verify(findChild(minimum, "colKind").visible);
        verify(findChild(minimum, "colPages").visible);
        verify(findChild(minimum, "colName").width >= 150, "a readable name column: " + findChild(minimum, "colName").width);
        verify(findChild(wide, "colModified").visible);
        const header = createTemporaryObject(headerComponent, testCase, {
            width: 480
        });
        verify(header !== null);
        verify(!findChild(header, "headTags").visible);
        verify(!findChild(header, "headSize").visible);
        compare(findChild(header, "headName").text, "Name");
        header.width = 900;
        verify(findChild(header, "headTags").visible);
        verify(findChild(header, "headSize").visible);
        verify(findChild(header, "headModified").visible);
        header.width = 416;
        verify(!findChild(header, "headModified").visible);
    }

    function test_list_row_names_tags_and_badges() {
        const listed = make("DocListRow", {
            index: 2,
            model: row({
                name: "<i>Synthetic</i>",
                tags: ["<b>a</b>", "b"],
                state: "downloadFailed",
                selected: true
            }),
            width: 900
        });
        compare(findChild(listed, "rowName").textFormat, Text.PlainText);
        compare(findChild(listed, "rowName").text, "<i>Synthetic</i>");
        compare(findChild(listed, "colTags").textFormat, Text.PlainText);
        compare(findChild(listed, "colTags").text, "<b>a</b>, b");
        compare(findChild(listed, "stateBadge").text, "Download failed");
        verify(findChild(listed, "retryButton").visible);
        verify(listed.Accessible.selected);
        const spy = createTemporaryObject(spyComponent, testCase, {
            target: listed,
            signalName: "clicked"
        });
        // In the Modified column (x 494..614 at this width), away from the name's Retry button.
        mouseClick(listed, 560, 20, Qt.LeftButton, Qt.ShiftModifier);
        compare(spy.signalArguments[0][0], 2);
        compare(spy.signalArguments[0][1], Qt.ShiftModifier);
        const folder = make("DocListRow", {
            index: 0,
            model: row({
                kind: "folder",
                itemCount: 3
            }),
            width: 900
        });
        compare(findChild(folder, "colPages").text, "3 items");
        verify(findChild(folder, "rowIcon").visible);
        verify(!findChild(listed, "rowIcon").visible);
    }

    function test_sync_card_shows_fetch_progress_then_last_sync() {
        verify(Seams.syncStatus('{"paired": true, "connected": true, "serverLabel": "Synthetic server", "serverKind": "rmfakecloud", "fetchDone": 2, "fetchTotal": 5}'));
        const card = make("SyncCard", {
            width: 280
        });
        tryCompare(findChild(card, "syncLine"), "text", "Fetching library: 2 of 5 documents");
        compare(findChild(card, "serverName").text, "Synthetic server");
        compare(findChild(card, "serverName").textFormat, Text.PlainText);
        compare(findChild(card, "serverKind").text, "rmfakecloud");
        verify(findChild(card, "fetchBar").visible);
        verify(Seams.syncStatus('{"paired": true, "serverKind": "rmfakecloud", "fetchDone": 5, "fetchTotal": 5, "lastSyncMs": 0}'));
        tryVerify(() => findChild(card, "syncLine").text.indexOf("Fetching") < 0);
        verify(!findChild(card, "fetchBar").visible);
        verify(Seams.syncStatus('{"paired": true, "serverKind": "official"}'));
        tryCompare(findChild(card, "serverKind"), "text", "reMarkable cloud");
        compare(findChild(card, "syncLine").text, "Not synced yet");
        verify(Seams.syncStatus('{"paired": false}'));
        tryCompare(findChild(card, "syncLine"), "text", "Not paired");
        const drop = findChild(card, "dropZone");
        verify(!drop.enabled);
        compare(drop.disabledReason, Gates.library);
        compare(drop.Accessible.description, Gates.library);
    }

    function test_filter_row_switches_to_tag_tabs_in_the_tags_view() {
        LibraryModel.view = "files";
        const filters = make("FilterRow", {
            width: 760
        });
        verify(findChild(filters, "typeChips").visible);
        verify(!findChild(filters, "tagTabs").visible);
        verify(!findChild(filters, "tagChips").visible);
        LibraryModel.view = "tags";
        verify(!findChild(filters, "typeChips").visible);
        verify(findChild(filters, "tagTabs").visible);
        verify(findChild(filters, "tagChips").visible);
        LibraryModel.view = "files";
    }

    function test_filter_row_sort_keys_follow_the_view() {
        LibraryModel.view = "files";
        const filters = make("FilterRow", {
            width: 760
        });
        const values = () => filters.sortOptions.map(o => o.value);
        compare(values(), ["name", "modified", "opened", "created", "size", "pages"]);
        LibraryModel.view = "trash";
        compare(values().indexOf("removed"), 6, "Date removed only in Trash");
        compare(filters.sortOptions[6].text, "Date removed");
        LibraryModel.view = "files";
    }

    function test_inspector_without_selection_describes_the_folder() {
        LibraryModel.clearSelection();
        const inspector = make("LibraryInspector", {
            width: 300,
            height: 700
        });
        verify(findChild(inspector, "folderSummary").visible);
        verify(!findChild(inspector, "selectionSummary").visible);
        verify(findChild(inspector, "syncCard").visible);
        compare(findChild(inspector, "folderTitle").textFormat, Text.PlainText);
        compare(findChild(inspector, "folderTotal").text, Gates.dataSize(LibraryModel.totalBytes));
    }

    Component {
        id: spyComponent
        SignalSpy {}
    }

    Component {
        id: headerComponent
        DocListRow.Header {}
    }

    function benchmark_DocCard_create() {
        const card = create("DocCard", {
            index: 0,
            model: row({}),
            zoom: 1
        });
        if (card)
            card.destroy();
    }
    function benchmark_DocListRow_create() {
        const listed = create("DocListRow", {
            index: 0,
            model: row({}),
            width: 900
        });
        if (listed)
            listed.destroy();
    }
    function benchmark_SyncCard_create() {
        const card = create("SyncCard", {
            width: 280
        });
        if (card)
            card.destroy();
    }
    function benchmark_FilterRow_create() {
        const filters = create("FilterRow", {
            width: 760
        });
        if (filters)
            filters.destroy();
    }
    function benchmark_LibraryInspector_create() {
        const inspector = create("LibraryInspector", {
            width: 300,
            height: 700
        });
        if (inspector)
            inspector.destroy();
    }
}
