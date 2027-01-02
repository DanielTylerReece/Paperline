// SPDX-License-Identifier: AGPL-3.0-or-later
import QtQuick
import QtTest
import Paperline
import Paperline.Style
import Paperline.Bridge
import Paperline.TestSeams

// The library screen over a synthetic library (spec §4.3, LIB-01..16 in their M1 scope; Task E6). The seam library is
// pl_format::fixtures::library(31, {notebooks: 24, pdfs: 8, epubs: 4, folders: 3}): the root of the Files view holds
// 18 rows (2 folders, 13 notebooks, 2 EPUBs, a PDF), the Trash 3 documents, and the library 3 tags.
// A filter or view change can print "DelegateModel::cancel: index out range": Qt's item view cancels a pending
// asynchronous request for a cache-buffer row (the grid's one-row cacheBuffer) after the model has already shrunk
// (QQuickItemViewPrivate::clear). It is Qt-internal and harmless; only the view on screen is bound to the model (M2).
TestCase {
    id: testCase
    name: "LibraryScreen"
    when: windowShown
    // TestCase is invisible by default; its children must be visible to receive mouse events and childAt().
    visible: true
    width: 1100
    height: 800

    property var screen: null
    // A seam override replaces the previous one (it is not merged), so each one names every field it relies on.
    readonly property string online: '{"paired": true, "connected": true, "serverLabel": "Synthetic server", "serverKind": "rmfakecloud", "notice": "", "fetchDone": 0, "fetchTotal": 0, "cloudLimitWarning": false}'

    function initTestCase() {
        verify(Seams.library(31, 24, 8, 4, 3));
        verify(Seams.syncStatus(testCase.online));
        LibraryModel.view = "files";
        LibraryModel.openFolder("");
        tryVerify(() => LibraryModel.count >= 10 && !LibraryModel.loading, 10000);
    }

    function init() {
        LibraryModel.view = "files";
        LibraryModel.openFolder("");
        LibraryModel.filter = "all";
        LibraryModel.layoutMode = "grid";
        LibraryModel.selectedTags = [];
        LibraryModel.tagTab = "all";
        LibraryModel.clearSelection();
        LibraryModel.currentRow = -1;
        LibraryModel.zoomReset();
        tryVerify(() => LibraryModel.count >= 10, 10000);
        const component = Qt.createComponent("Paperline", "LibraryScreen", Component.PreferSynchronous);
        verify(component.status === Component.Ready, component.errorString());
        screen = component.createObject(testCase, {
            width: 1100,
            height: 800
        });
        verify(screen !== null);
        tryCompare(screen, "contentState", "grid");
        tryVerify(() => findChild(screen, "libraryGrid").itemAtIndex(0) !== null);
        waitForRendering(screen);
    }

    function cleanup() {
        if (screen !== null) {
            screen.destroy();
            screen = null;
        }
        // Document windows a test opened (Open), closed even when the test failed first: their focus would stop the
        // later tests' window shortcuts. No assertion here: a failed window clean-up must not hide the test's own result.
        if (WindowManager.openCount() > 0)
            WindowManager.closeAll();
        const window = testCase.Window.window;
        if (window && !window.active) {
            window.requestActivate();
            for (let i = 0; i < 40 && !window.active; ++i)
                wait(25);
        }
        // The destroyed screen's shortcuts must be gone before the next screen registers the same keys.
        wait(0);
        verify(Seams.syncStatus(testCase.online));
    }

    function cleanupTestCase() {
        LibraryModel.view = "files";
        LibraryModel.openFolder("");
        LibraryModel.filter = "all";
        LibraryModel.layoutMode = "grid";
        LibraryModel.selectedTags = [];
        LibraryModel.clearSelection();
        // Later test files see the real (unpaired) sync status again, and an empty library: a later file that waits for
        // rows of its own kind (tst_session waits for a PDF at the root) must not find this file's rows first.
        verify(Seams.syncStatus("{}"));
        verify(Seams.library(1, 0, 0, 0, 0));
        tryCompare(LibraryModel, "count", 0, 10000);
    }

    function grid(): var {
        return findChild(screen, "libraryGrid");
    }

    // The first row (from `from`) that is (folder) or is not (document) a folder; -1 when there is none. Scrolls back to
    // the top afterwards.
    function firstRow(folder: bool, from: int): int {
        const view = grid();
        let found = -1;
        for (let i = from || 0; i < LibraryModel.count && found < 0; ++i) {
            view.positionViewAtIndex(i, GridView.Contain);
            const item = view.itemAtIndex(i);
            if (item && (item.model.kind === "folder") === folder)
                found = i;
        }
        view.positionViewAtBeginning();
        return found;
    }

    // The card of `row`, scrolled into view (a click outside the viewport reaches nothing).
    function cardAt(row: int): var {
        const view = grid();
        view.positionViewAtIndex(row, GridView.Contain);
        return view.itemAtIndex(row);
    }

    function firstDocumentRow(): int {
        return firstRow(false, 0);
    }

    function test_a_screen_made_with_a_current_row_shows_it_in_a_sound_layout() {
        // Coming back from Settings makes a new screen while the model keeps its current row. The grid follows the
        // current row only once laid out, so it scrolls to it with its origin intact (no one-column layout first).
        const last = LibraryModel.count - 1;
        LibraryModel.currentRow = last;
        compare(LibraryModel.currentRow, last);
        screen.destroy();
        wait(0);
        const component = Qt.createComponent("Paperline", "LibraryScreen", Component.PreferSynchronous);
        screen = component.createObject(testCase, {
            width: 1100,
            height: 800
        });
        tryCompare(screen, "contentState", "grid");
        tryCompare(grid(), "currentIndex", last);
        compare(grid().originY, 0, "the origin is not shifted");
        tryVerify(() => grid().itemAtIndex(last) !== null, 5000, "the grid scrolled to the current card");
        const card = grid().itemAtIndex(last);
        // The view scrolls to its current item with an animation: wait for the settled position.
        tryVerify(() => card.y - grid().contentY >= 0 && card.y - grid().contentY + card.height <= grid().height + 1, 5000, "the current card is in view");
        compare(card.x, (last % grid().cols) * grid().cellWidth, "laid out in the full column count");
        grid().positionViewAtBeginning();
        tryVerify(() => grid().itemAtIndex(0) !== null);
    }

    // `item`'s rectangle in the screen's coordinates.
    function rectOf(item: Item): var {
        const p = item.mapToItem(screen, 0, 0);
        return {
            x: p.x,
            y: p.y,
            w: item.width,
            h: item.height
        };
    }

    function overlaps(a: var, b: var): bool {
        return a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h;
    }

    // The filter row and the header at the current size: nothing overlaps, the filter row is at most `lines` lines high
    // (a line is a chip line), and the breadcrumb keeps a usable width.
    function checkHeaderAndFilters(lines: int) {
        waitForRendering(screen);
        const row = findChild(screen, "filterRow");
        const left = findChild(screen, "filterLeft");
        const right = findChild(screen, "filterRight");
        const line = Theme.chipHeight + 2 * (Theme.focusWidth + Theme.focusOffset);
        verify(!overlaps(rectOf(left), rectOf(right)), "the chips and the sort controls do not overlap");
        verify(row.height <= lines * line + (lines - 1) * 8 + 28 + 4, "filter row height " + row.height);
        verify(rectOf(right).x + right.width <= rectOf(row).x + row.width, "the sort controls stay inside the row");
        verify(rectOf(left).x + left.width <= rectOf(row).x + row.width, "the chips stay inside the row");
        const tabs = findChild(screen, "tagTabs");
        if (tabs.visible) {
            verify(!overlaps(rectOf(tabs), rectOf(right)), "the tag tabs do not overlap the sort controls");
            const chips = findChild(screen, "tagChips");
            verify(chips.width >= 120, "the tag strip keeps room: " + chips.width);
            verify(!overlaps(rectOf(chips), rectOf(right)));
            verify(!overlaps(rectOf(chips), rectOf(tabs)));
        } else {
            verify(findChild(screen, "typeChips").height <= line, "the type chips are one line");
        }
        const crumbs = findChild(screen, "breadcrumb");
        const pill = findChild(screen, "searchPill");
        const main = findChild(screen, "splitMain");
        verify(crumbs.width >= 140, "the breadcrumb has room: " + crumbs.width);
        verify(rectOf(crumbs).x + crumbs.width <= rectOf(pill).x, "the breadcrumb ends before the search pill");
        verify(rectOf(pill).x + pill.width <= rectOf(main).x, "the search pill ends before New notebook");
        verify(pill.width <= 520);
        const grid = findChild(screen, "libraryGrid");
        verify(grid.height >= grid.cellHeight, "at least one row of cards shows: " + grid.height);
    }

    function test_the_header_and_filter_row_fit_the_minimum_window() {
        screen.width = Theme.minWindowWidth;
        screen.height = Theme.minWindowHeight;
        checkHeaderAndFilters(2);
        // The search pill is too narrow to read at this width: it shrinks to its icon, keeps its name and reason.
        const pill = findChild(screen, "searchPill");
        compare(pill.Accessible.name, "Search or jump to a document…");
        compare(pill.disabledReason, Gates.search);
        compare(pill.width, Theme.controlHeightLarge, "the pill is its icon");
        verify(!findChild(screen, "searchKeys").visible);
        // The type chips do not all fit: the strip shows that it scrolls.
        verify(findChild(screen, "typeChipsMore").visible);
        verify(!findChild(screen, "typeChipsBefore").visible);
        const strip = findChild(screen, "typeChips");
        strip.contentX = strip.contentWidth - strip.width;
        tryVerify(() => !findChild(screen, "typeChipsMore").visible && findChild(screen, "typeChipsBefore").visible);
        strip.contentX = 0;
        LibraryModel.view = "tags";
        tryVerify(() => findChild(screen, "tagTabs").visible);
        checkHeaderAndFilters(2);
        LibraryModel.view = "files";
        // Inside a folder: the current folder's crumb stays visible and elided within the breadcrumb.
        tryVerify(() => firstRow(true, 0) >= 0, 5000, "the Files rows are back");
        const folder = firstRow(true, 0);
        LibraryModel.openFolder(cardAt(folder).model.docId);
        tryCompare(LibraryModel.breadcrumb, "length", 1);
        checkHeaderAndFilters(2);
        const crumbs = findChild(screen, "breadcrumb");
        const current = findChild(crumbs, "crumb1");
        verify(current !== null && current.visible);
        verify(current.width >= 40, "the current crumb is readable: " + current.width);
        verify(rectOf(current).x + current.width <= rectOf(crumbs).x + crumbs.width + 0.5, "the current crumb ends inside the breadcrumb");
        verify(rectOf(current).x >= rectOf(crumbs).x, "the current crumb starts inside the breadcrumb");
    }

    function test_the_header_and_filter_row_at_a_wide_window() {
        screen.width = 1600;
        screen.height = 900;
        checkHeaderAndFilters(1);
        verify(!findChild(screen, "typeChipsMore").visible, "every type chip shows");
        const pill = findChild(screen, "searchPill");
        verify(pill.width >= 240, "the search pill is a pill: " + pill.width);
        verify(findChild(screen, "searchKeys").visible);
        LibraryModel.view = "tags";
        tryVerify(() => findChild(screen, "tagTabs").visible);
        checkHeaderAndFilters(1);
        LibraryModel.view = "files";
        tryVerify(() => firstRow(true, 0) >= 0, 5000, "the Files rows are back");
        const folder = firstRow(true, 0);
        LibraryModel.openFolder(cardAt(folder).model.docId);
        tryCompare(LibraryModel.breadcrumb, "length", 1);
        waitForRendering(screen);
        verify(findChild(findChild(screen, "breadcrumb"), "crumb0").visible, "there is room for the ancestors");
    }

    // Task E15: every Export entry of the library (context menu, inspector, both shortcuts) opens the export dialog
    // with the selected documents and its format.
    function test_every_export_entry_opens_the_export_dialog() {
        compare(screen.exportAvailable, true, "export is connected (E15)");
        const dialog = findChild(screen, "exportDialog");
        verify(dialog !== null, "the library holds the export dialog");
        const row = firstDocumentRow();
        const docId = cardAt(row).model.docId;
        // The context menu.
        mouseClick(cardAt(row), 20, 20, Qt.RightButton);
        const menu = findChild(screen, "contextMenu");
        tryCompare(menu, "opened", true);
        compare(menu.items[1].action, "export");
        verify(menu.items[1].enabled);
        compare(menu.items[1].reason, "");
        menu.triggered(1);
        menu.close();
        tryCompare(dialog, "opened", true);
        compare(dialog.docIds, [docId]);
        compare(dialog.format, "pdf");
        compare(dialog.pages, []);
        dialog.close();
        tryCompare(dialog, "visible", false);
        // The inspector's Export.
        tryVerify(() => findChild(screen, "action-export").visible);
        const action = findChild(screen, "action-export");
        verify(action.enabled);
        waitForRendering(screen);
        mouseClick(action);
        tryCompare(dialog, "opened", true);
        compare(dialog.docIds, [docId]);
        compare(dialog.format, "pdf");
        dialog.close();
        tryCompare(dialog, "visible", false);
        // Both shortcuts: Export (PDF) and Export as .rmdoc.
        grid().forceActiveFocus();
        keySequence(SettingsModel.shortcut("export"));
        tryCompare(dialog, "opened", true);
        compare(dialog.format, "pdf");
        dialog.close();
        tryCompare(dialog, "visible", false);
        grid().forceActiveFocus();
        keySequence(SettingsModel.shortcut("export-rmdoc"));
        tryCompare(dialog, "opened", true);
        compare(dialog.docIds, [docId]);
        compare(dialog.format, "rmdoc");
        dialog.close();
        tryCompare(dialog, "visible", false);
    }

    function test_export_says_why_when_a_host_turns_it_off() {
        // Never a hollow control: with exportAvailable off, every Export says why it waits.
        screen.exportAvailable = false;
        const spy = createTemporaryObject(spyComponent, testCase, {
            target: screen,
            signalName: "exportRequested"
        });
        const row = firstDocumentRow();
        mouseClick(cardAt(row), 20, 20, Qt.RightButton);
        const menu = findChild(screen, "contextMenu");
        tryCompare(menu, "opened", true);
        compare(menu.items[1].action, "export");
        verify(!menu.items[1].enabled);
        compare(menu.items[1].reason, Gates.exportUnavailable);
        menu.close();
        tryCompare(menu, "opened", false);
        tryVerify(() => findChild(screen, "action-export").visible);
        verify(!findChild(screen, "action-export").enabled);
        compare(findChild(screen, "action-export").disabledReason, Gates.exportUnavailable);
        grid().forceActiveFocus();
        keySequence(SettingsModel.shortcut("export"));
        keySequence(SettingsModel.shortcut("export-rmdoc"));
        compare(spy.count, 0);
        tryCompare(findChild(screen, "libraryToasts"), "count", 2);
        verify(!findChild(screen, "exportDialog").opened);
    }

    function test_the_inspector_reads_the_selection_only_when_it_changes() {
        // CR-E6-2: the inspector follows LibraryModel.selectionRevision, not every row signal (thumbnails, sync).
        const inspector = findChild(screen, "libraryInspector");
        const row = firstDocumentRow();
        LibraryModel.select(row, "replace");
        tryVerify(() => findChild(screen, "selectionSummary").visible);
        const revision = LibraryModel.selectionRevision;
        const reads = inspector.reads.summary;
        // A reorder, a zoom, a sync status change and the thumbnails arriving: no selection change.
        LibraryModel.descending = !LibraryModel.descending;
        verify(Seams.syncStatus('{"paired": true, "connected": true, "fetchDone": 1, "fetchTotal": 9}'));
        LibraryModel.zoomIn();
        wait(300);
        waitForRendering(screen);
        LibraryModel.descending = !LibraryModel.descending;
        LibraryModel.zoomReset();
        wait(300);
        compare(LibraryModel.selectionRevision, revision, "no selection change, no revision");
        compare(inspector.reads.summary, reads, "and no re-read");
        // A replaced selection of the same size is a change.
        LibraryModel.select(firstRow(false, row + 1), "replace");
        verify(LibraryModel.selectionRevision !== revision);
        tryVerify(() => inspector.reads.summary === reads + 1);
    }

    function test_a_selected_folder_lists_its_item_count() {
        const folder = firstRow(true, 0);
        const items = cardAt(folder).model.itemCount;
        verify(items > 0, "the folder holds items");
        LibraryModel.select(folder, "replace");
        tryVerify(() => findChild(screen, "selectionSummary").visible);
        compare(LibraryModel.selectionSummary()[0].itemCount, items);
        tryCompare(findChild(screen, "selectedMeta0"), "text", items === 1 ? "1 item" : items + " items");
    }

    function test_hidden_views_hold_no_delegates() {
        // M2: only the view on screen is bound to the model, so the hidden one makes no delegates (nor thumbnails).
        const list = findChild(screen, "libraryList");
        compare(list.count, 0);
        compare(grid().count, LibraryModel.count);
        LibraryModel.layoutMode = "list";
        tryCompare(screen, "contentState", "list");
        tryCompare(list, "count", LibraryModel.count);
        compare(grid().count, 0);
    }

    function test_open_on_one_selected_folder_enters_that_folder() {
        // M4: the selected folder, not the current row (which can be elsewhere after keyboard moves).
        const folder = firstRow(true, 0);
        const id = cardAt(folder).model.docId;
        LibraryModel.select(folder, "replace");
        LibraryModel.currentRow = firstDocumentRow();
        screen.openSelected();
        tryCompare(LibraryModel, "folderId", id);
    }

    function test_the_mouse_back_button_goes_up_one_folder() {
        // LIB-02.
        const folder = firstRow(true, 0);
        LibraryModel.openFolder(cardAt(folder).model.docId);
        tryVerify(() => LibraryModel.folderId !== "");
        const crumbs = findChild(screen, "breadcrumb");
        const p = crumbs.mapToItem(screen, crumbs.width / 2, 4);
        mouseClick(screen, p.x, p.y, Qt.BackButton);
        tryCompare(LibraryModel, "folderId", "");
    }

    function test_the_menu_key_and_shift_f10_open_the_context_menu() {
        const row = firstDocumentRow();
        cardAt(row);
        grid().forceActiveFocus();
        LibraryModel.currentRow = row;
        const menu = findChild(screen, "contextMenu");
        keyClick(Qt.Key_Menu);
        tryCompare(menu, "opened", true);
        compare(LibraryModel.selectionCount, 1, "the current row is selected");
        menu.close();
        tryCompare(menu, "opened", false);
        grid().forceActiveFocus();
        keyClick(Qt.Key_F10, Qt.ShiftModifier);
        tryCompare(menu, "opened", true);
        menu.close();
        tryCompare(menu, "opened", false);
        keyClick(Qt.Key_F10);
        verify(!menu.opened, "F10 alone is not the menu key");
    }

    function test_open_opens_document_windows_up_to_the_limit() {
        const before = WindowManager.openCount();
        screen.openLimit = 1;
        const first = firstDocumentRow();
        const second = firstRow(false, first + 1);
        LibraryModel.select(first, "replace");
        LibraryModel.select(second, "toggle");
        mouseClick(cardAt(second), 20, 20, Qt.RightButton);
        const menu = findChild(screen, "contextMenu");
        tryCompare(menu, "opened", true);
        compare(menu.items[0].action, "open");
        verify(menu.items[0].enabled);
        menu.triggered(0);
        menu.close();
        tryVerify(() => WindowManager.openCount() === before + 1, 5000, "one window, the limit");
        tryCompare(findChild(screen, "libraryToasts"), "count", 1, 1000, "the rest stayed closed, and the user is told");
        // cleanup() closes the window and gives this window the focus back, also when a check above failed.
    }

    function test_an_empty_account_points_to_the_pairing_details() {
        // ACC-03, live: a synced account with no documents.
        verify(Seams.library(1, 0, 0, 0, 0));
        tryCompare(LibraryModel, "emptyReason", "noDocuments", 10000);
        tryCompare(screen, "contentState", "empty");
        compare(findChild(screen, "emptyText").text, Gates.notice("emptyAccount"));
        verify(findChild(screen, "checkPairing").visible);
        // The library of the other tests again.
        verify(Seams.library(31, 24, 8, 4, 3));
        tryVerify(() => LibraryModel.count >= 10 && LibraryModel.emptyReason === "", 10000);
    }

    function test_entering_a_folder_or_view_resets_the_current_row() {
        // R2-M2: the old list's index means nothing in the new one; none rather than the first row (the first arrow
        // move lands on row 0).
        LibraryModel.currentRow = 5;
        tryCompare(grid(), "currentIndex", 5);
        const folder = firstRow(true, 0);
        LibraryModel.openFolder(cardAt(folder).model.docId);
        compare(LibraryModel.currentRow, -1, "a new folder");
        tryCompare(LibraryModel.breadcrumb, "length", 1);
        tryCompare(grid(), "currentIndex", -1);
        compare(grid().contentY, grid().originY, "the new folder shows from its top");
        grid().forceActiveFocus();
        keyClick(Qt.Key_Right);
        compare(LibraryModel.currentRow, 0, "the first arrow move lands on the first row");
        LibraryModel.openFolder("");
        LibraryModel.currentRow = 3;
        LibraryModel.view = "favorites";
        compare(LibraryModel.currentRow, -1, "a new view");
        LibraryModel.view = "files";
        LibraryModel.currentRow = 3;
        LibraryModel.filter = "notebooks";
        compare(LibraryModel.currentRow, -1, "a new filter");
        LibraryModel.filter = "all";
    }

    function test_the_keyboard_current_item_has_the_focus() {
        // M9: arrow moves give the current card the keyboard focus, so assistive technology announces it.
        grid().forceActiveFocus();
        LibraryModel.currentRow = 0;
        tryVerify(() => grid().itemAtIndex(0).activeFocus);
        keyClick(Qt.Key_Right);
        tryVerify(() => grid().itemAtIndex(1).activeFocus);
        verify(!grid().itemAtIndex(0).activeFocus);
        verify(grid().itemAtIndex(1).Accessible.focusable);
        verify(grid().activeFocus, "the grid still holds the keys");
        keyClick(Qt.Key_Right);
        compare(LibraryModel.currentRow, 2, "the keys still reach the grid");
        LibraryModel.layoutMode = "list";
        tryCompare(screen, "contentState", "list");
        const list = findChild(screen, "libraryList");
        tryVerify(() => list.itemAtIndex(2) !== null);
        list.forceActiveFocus();
        tryVerify(() => list.itemAtIndex(2).activeFocus);
        keyClick(Qt.Key_Down);
        tryVerify(() => list.itemAtIndex(3).activeFocus);
        verify(list.itemAtIndex(3).Accessible.focusable);
    }

    function test_type_chips_show_live_counts_and_filter() {
        const pdf = findChild(screen, "chip-pdf");
        compare(pdf.count, LibraryModel.countPdf);
        verify(LibraryModel.countPdf > 0, "the root holds a PDF");
        compare(findChild(screen, "chip-all").count, LibraryModel.countAll);
        compare(findChild(screen, "chip-notebooks").count, LibraryModel.countNotebooks);
        compare(findChild(screen, "chip-epub").count, LibraryModel.countEpub);
        compare(findChild(screen, "chip-folders").count, LibraryModel.countFolders);
        mouseClick(pdf);
        compare(LibraryModel.filter, "pdf");
        tryCompare(LibraryModel, "count", LibraryModel.countPdf);
        mouseClick(findChild(screen, "chip-all"));
        compare(LibraryModel.filter, "all");
    }

    function test_a_chip_stays_in_step_with_the_filter() {
        const pdf = findChild(screen, "chip-pdf");
        const all = findChild(screen, "chip-all");
        verify(all.checked);
        mouseClick(pdf);
        verify(pdf.checked);
        verify(!all.checked);
        mouseClick(pdf);
        compare(LibraryModel.filter, "pdf", "pressing the active chip keeps its filter");
        verify(pdf.checked, "and keeps the chip pressed");
        LibraryModel.filter = "all";
        verify(!pdf.checked);
        verify(all.checked);
        // A filter chip is a real checkable button, so the accessibility layer reads checkable and checked from the
        // button itself (QQuickAbstractButton) and they agree with what the chip shows.
        verify(pdf.checkable);
        verify(pdf.Accessible.checkable);
        compare(pdf.Accessible.checked, false);
        compare(all.Accessible.checked, true);
        mouseClick(pdf);
        mouseClick(pdf);
        verify(pdf.checked);
        compare(pdf.Accessible.checked, true);
    }

    function test_grid_and_list_layouts() {
        mouseClick(findChild(findChild(screen, "layoutToggle"), "segment1"));
        compare(LibraryModel.layoutMode, "list");
        tryCompare(screen, "contentState", "list");
        verify(findChild(screen, "libraryList").visible);
        verify(!findChild(screen, "libraryGrid").visible);
        const list = findChild(screen, "libraryList");
        tryVerify(() => list.itemAtIndex(0) !== null);
        compare(list.headerItem.objectName, "listHeader");
        LibraryModel.layoutMode = "grid";
        tryCompare(screen, "contentState", "grid");
    }

    function test_list_rows_select_and_move() {
        LibraryModel.layoutMode = "list";
        tryCompare(screen, "contentState", "list");
        const list = findChild(screen, "libraryList");
        tryVerify(() => list.itemAtIndex(1) !== null);
        waitForRendering(screen);
        mouseClick(list.itemAtIndex(1), 300, 20);
        compare(LibraryModel.selectionCount, 1);
        compare(LibraryModel.currentRow, 1);
        verify(list.activeFocus, "a click gives the list the keyboard");
        keyClick(Qt.Key_Down);
        compare(LibraryModel.currentRow, 2);
        keyClick(Qt.Key_Right);
        compare(LibraryModel.currentRow, 2, "Left and Right do nothing in the list");
    }

    function test_organise_actions_are_present_and_disabled_with_the_reason() {
        const main = findChild(screen, "splitMain");
        verify(!main.enabled);
        compare(main.disabledReason, Gates.library);
        const menu = findChild(screen, "splitMenu");
        compare(menu.items.length, 3);
        for (const item of menu.items)
            compare(item.enabled, false);
        compare(menu.note, Gates.library);
        LibraryModel.select(firstDocumentRow(), "replace");
        tryVerify(() => findChild(screen, "selectionSummary").visible);
        for (const id of ["move", "rename", "favorite", "trash"]) {
            const action = findChild(screen, "action-" + id);
            verify(action.visible, id);
            verify(!action.enabled, id);
            compare(action.disabledReason, Gates.library, id);
            compare(action.Accessible.description, Gates.library, id);
        }
        const exporting = findChild(screen, "action-export");
        verify(exporting.enabled, "export is read-only and works (E15)");
        screen.exportAvailable = false;
        verify(!exporting.enabled, "a host that cannot export turns it off");
        compare(exporting.disabledReason, Gates.exportUnavailable);
        const addTag = findChild(screen, "addTag");
        verify(!addTag.enabled);
        compare(addTag.disabledReason, Gates.library);
    }

    function test_trash_actions_are_present_and_disabled_with_the_reason() {
        LibraryModel.view = "trash";
        tryVerify(() => !findChild(screen, "action-move").visible);
        for (const id of ["restore", "purge", "emptyTrash"]) {
            const action = findChild(screen, "action-" + id);
            verify(!action.enabled, id);
            compare(action.disabledReason, Gates.library, id);
        }
        if (LibraryModel.count > 0) {
            LibraryModel.select(0, "replace");
            tryVerify(() => findChild(screen, "selectionSummary").visible);
            verify(findChild(screen, "action-restore").visible);
            verify(findChild(screen, "action-purge").visible);
            verify(findChild(screen, "action-emptyTrash").visible);
            verify(!findChild(screen, "action-move").visible);
        }
    }

    function test_the_screen_paints_its_own_background() {
        // R3-M1: the strips' edge fades blend into Theme.bg, so the screen draws Theme.bg itself, behind everything,
        // whatever the host window paints (a test window is white).
        const background = findChild(screen, "screenBackground");
        verify(background !== null);
        compare(background.color, Theme.bg);
        compare(background.width, screen.width);
        compare(background.height, screen.height);
        verify(background.z < 0, "behind the content");
        verify(background.visible);
        Theme.scheme = "dark";
        compare(background.color, Theme.bg, "and follows the scheme");
        Theme.scheme = "system";
        // The controls under the pointer are still found through it (Gates.reasonAt follows the child order).
        const pill = findChild(screen, "searchPill");
        const p = pill.mapToItem(screen, pill.width / 2, pill.height / 2);
        compare(Gates.reasonAt(screen, p.x, p.y), Gates.search);
    }

    function test_the_header_gives_each_part_its_own_room() {
        const crumbs = findChild(screen, "breadcrumb");
        const pill = findChild(screen, "searchPill");
        const main = findChild(screen, "splitMain");
        const crumbsEnd = crumbs.mapToItem(screen, crumbs.width, 0).x;
        const pillStart = pill.mapToItem(screen, 0, 0).x;
        const pillEnd = pill.mapToItem(screen, pill.width, 0).x;
        verify(crumbs.width >= 140, "the breadcrumb has room: " + crumbs.width);
        verify(crumbsEnd <= pillStart, "the breadcrumb ends before the pill");
        verify(pillEnd <= main.mapToItem(screen, 0, 0).x, "the pill ends before New notebook");
        verify(pill.width <= 520);
        const c0 = findChild(crumbs, "crumb0");
        const p = c0.mapToItem(screen, c0.width / 2, c0.height / 2);
        verify(itemsAt(p.x, p.y).indexOf(c0) >= 0, "a click on the first crumb reaches it");
        // The default window (1100 x 800): one filter line, and the whole search placeholder with its key cap.
        compare(screen.width, 1100);
        checkHeaderAndFilters(1);
        verify(!findChild(pill, "placeholder").truncated, "the placeholder is not cut: " + pill.width);
        verify(findChild(screen, "searchKeys").visible);
    }

    // The items under (x, y) of the screen, outermost first (as Gates.reasonAt walks them).
    function itemsAt(x: real, y: real): var {
        const chain = [];
        let item = screen;
        let px = x;
        let py = y;
        while (item) {
            const child = item.childAt(px, py);
            if (!child)
                break;
            const p = item.mapToItem(child, px, py);
            px = p.x;
            py = p.y;
            item = child;
            chain.push(item);
        }
        return chain;
    }

    function test_search_pill_is_disabled_with_the_m2_reason() {
        const pill = findChild(screen, "searchPill");
        verify(!pill.enabled);
        compare(pill.Accessible.description, Gates.search);
        const p = pill.mapToItem(screen, pill.width / 2, pill.height / 2);
        compare(Gates.reasonAt(screen, p.x, p.y), Gates.search);
        const main = findChild(screen, "splitMain");
        const q = main.mapToItem(screen, main.width / 2, main.height / 2);
        compare(Gates.reasonAt(screen, q.x, q.y), Gates.library);
        compare(findChild(screen, "searchKeys").keys, SettingsModel.shortcut("search-palette"));
    }

    function test_click_ctrl_and_shift_select() {
        const view = grid();
        mouseClick(cardAt(0), 20, 20);
        compare(LibraryModel.selectionCount, 1);
        compare(LibraryModel.currentRow, 0);
        mouseClick(cardAt(2), 20, 20, Qt.LeftButton, Qt.ControlModifier);
        compare(LibraryModel.selectionCount, 2);
        mouseClick(cardAt(4), 20, 20, Qt.LeftButton, Qt.ShiftModifier);
        verify(LibraryModel.selectionCount >= 3);
        tryVerify(() => findChild(screen, "selectionTitle").text.indexOf(String(LibraryModel.selectionCount)) === 0);
        verify(view.activeFocus, "a click gives the grid the keyboard");
    }

    function test_the_inspector_follows_a_replaced_selection() {
        // Replacing one selected card with another leaves selectionCount at 1; the inspector still follows.
        const first = firstDocumentRow();
        const second = firstRow(false, first + 1);
        verify(second > first);
        LibraryModel.select(first, "replace");
        tryVerify(() => findChild(screen, "selectionSummary").visible);
        const names = () => findChild(screen, "libraryInspector").summary.map(s => s.name);
        tryVerify(() => names().length === 1);
        const firstName = names()[0];
        LibraryModel.select(second, "replace");
        compare(LibraryModel.selectionCount, 1);
        tryVerify(() => names().length === 1 && names()[0] !== firstName);
        compare(findChild(screen, "selectedName0").text, names()[0]);
        compare(findChild(screen, "selectedName0").textFormat, Text.PlainText);
    }

    function test_arrow_keys_move_focus_without_selecting() {
        grid().forceActiveFocus();
        LibraryModel.currentRow = 0;
        keyClick(Qt.Key_Right);
        compare(LibraryModel.currentRow, 1);
        compare(LibraryModel.selectionCount, 0);
        verify(grid().itemAtIndex(1).current, "the current card shows the focus ring");
        keyClick(Qt.Key_Space);
        compare(LibraryModel.selectionCount, 1);
        keyClick(Qt.Key_Right, Qt.ShiftModifier);
        compare(LibraryModel.selectionCount, 2);
        keyClick(Qt.Key_A, Qt.ControlModifier);
        compare(LibraryModel.selectionCount, LibraryModel.count);
        keyClick(Qt.Key_Escape);
        compare(LibraryModel.selectionCount, 0);
        keyClick(Qt.Key_Delete);
        tryCompare(findChild(screen, "libraryToasts"), "count", 1, 1000, "Delete shows the gate instead of trashing");
        const before = LibraryModel.currentRow;
        keyClick(Qt.Key_Down);
        compare(LibraryModel.currentRow, Math.min(LibraryModel.count - 1, before + grid().cols));
        compare(LibraryModel.selectionCount, 0);
        keyClick(Qt.Key_End);
        compare(LibraryModel.currentRow, LibraryModel.count - 1);
        keyClick(Qt.Key_Home);
        compare(LibraryModel.currentRow, 0);
    }

    function test_organise_and_search_shortcuts_show_their_reason() {
        grid().forceActiveFocus();
        const toasts = findChild(screen, "libraryToasts");
        keyClick(Qt.Key_F2);
        tryCompare(toasts, "count", 1);
        keySequence(SettingsModel.shortcut("search-palette"));
        tryCompare(toasts, "count", 2);
        keySequence(SettingsModel.shortcut("new-notebook"));
        tryCompare(toasts, "count", 3);
    }

    function test_return_activates_a_document() {
        const spy = createTemporaryObject(spyComponent, testCase, {
            target: LibraryModel,
            signalName: "openDocument"
        });
        grid().forceActiveFocus();
        LibraryModel.currentRow = firstDocumentRow();
        keyClick(Qt.Key_Return);
        compare(spy.count, 1);
    }

    function test_double_click_opens_a_folder_and_the_breadcrumb_goes_back() {
        const row = firstRow(true, 0);
        verify(row >= 0, "the root holds a folder");
        const name = cardAt(row).model.name;
        mouseDoubleClickSequence(cardAt(row), 20, 20);
        tryVerify(() => LibraryModel.folderId !== "");
        tryCompare(LibraryModel.breadcrumb, "length", 1);
        compare(LibraryModel.breadcrumb[0], name);
        const crumbs = findChild(screen, "breadcrumb");
        tryVerify(() => findChild(crumbs, "crumb1") !== null);
        compare(findChild(crumbs, "crumbText1").text, name);
        compare(findChild(crumbs, "crumbText1").textFormat, Text.PlainText);
        compare(findChild(crumbs, "crumbText0").text, "Library");
        verify(findChild(screen, "backButton").visible);
        compare(findChild(screen, "folderTitle").text, name);
        waitForRendering(screen);
        mouseClick(findChild(crumbs, "crumb0"));
        tryCompare(LibraryModel, "folderId", "");
        tryCompare(findChild(screen, "folderTitle"), "text", "Library");
    }

    function test_context_menu_keeps_read_only_items_active() {
        const row = firstDocumentRow();
        mouseClick(cardAt(row), 20, 20, Qt.RightButton);
        const menu = findChild(screen, "contextMenu");
        tryCompare(menu, "opened", true);
        compare(menu.items[0].action, "open");
        verify(menu.items[0].enabled);
        compare(menu.items[1].action, "export");
        verify(menu.items[1].enabled);
        for (let i = 2; i < menu.items.length; ++i)
            verify(!menu.items[i].enabled, menu.items[i].action);
        compare(menu.note, Gates.library);
        compare(LibraryModel.selectionCount, 1, "a right click on an unselected card selects it");
        menu.close();
        tryCompare(menu, "opened", false);
    }

    function test_context_menu_on_an_unselected_card_replaces_the_selection() {
        const first = firstDocumentRow();
        const second = firstRow(false, first + 1);
        LibraryModel.select(first, "replace");
        mouseClick(cardAt(second), 20, 20, Qt.RightButton);
        const menu = findChild(screen, "contextMenu");
        tryCompare(menu, "opened", true);
        compare(LibraryModel.selectionCount, 1);
        verify(cardAt(second).model.selected);
        menu.close();
        tryCompare(menu, "opened", false);
        // A right click inside the selection keeps it whole.
        LibraryModel.select(first, "toggle");
        compare(LibraryModel.selectionCount, 2);
        mouseClick(cardAt(first), 20, 20, Qt.RightButton);
        tryCompare(menu, "opened", true);
        compare(LibraryModel.selectionCount, 2);
        menu.close();
        tryCompare(menu, "opened", false);
    }

    function test_context_menu_open_needs_something_to_open() {
        // Two folders: nothing to open in a window and nothing to export, and the menu says why.
        const first = firstRow(true, 0);
        const second = firstRow(true, first + 1);
        verify(second > first, "the root holds two folders");
        LibraryModel.select(first, "replace");
        LibraryModel.select(second, "toggle");
        mouseClick(cardAt(second), 20, 20, Qt.RightButton);
        const menu = findChild(screen, "contextMenu");
        tryCompare(menu, "opened", true);
        compare(LibraryModel.selectionCount, 2);
        verify(!menu.items[0].enabled);
        compare(menu.items[0].reason, "Select documents, or a single folder, to open");
        verify(!menu.items[1].enabled);
        compare(menu.items[1].reason, "Select one or more documents to export");
        menu.close();
        tryCompare(menu, "opened", false);
        // One folder opens (it is entered in place).
        LibraryModel.select(first, "replace");
        mouseClick(cardAt(first), 20, 20, Qt.RightButton);
        tryCompare(menu, "opened", true);
        verify(menu.items[0].enabled);
        menu.triggered(0);
        menu.close();
        tryVerify(() => LibraryModel.folderId !== "");
    }

    function test_context_menu_export_carries_the_selected_documents() {
        const spy = createTemporaryObject(spyComponent, testCase, {
            target: screen,
            signalName: "exportRequested"
        });
        const row = firstDocumentRow();
        mouseClick(cardAt(row), 20, 20, Qt.RightButton);
        const menu = findChild(screen, "contextMenu");
        tryCompare(menu, "opened", true);
        menu.triggered(1);
        compare(spy.count, 1);
        compare(spy.signalArguments[0][0].length, 1);
        compare(spy.signalArguments[0][1], "pdf");
        menu.close();
    }

    function test_export_of_folders_only_explains_itself() {
        const spy = createTemporaryObject(spyComponent, testCase, {
            target: screen,
            signalName: "exportRequested"
        });
        const folder = firstRow(true, 0);
        LibraryModel.select(folder, "replace");
        grid().forceActiveFocus();
        keySequence(SettingsModel.shortcut("export"));
        compare(spy.count, 0);
        tryCompare(findChild(screen, "libraryToasts"), "count", 1);
        LibraryModel.select(firstDocumentRow(), "toggle");
        keySequence(SettingsModel.shortcut("export-rmdoc"));
        compare(spy.count, 1);
        compare(spy.signalArguments[0][0].length, 1, "only the document is exported");
        compare(spy.signalArguments[0][1], "rmdoc");
    }

    function test_grid_zoom_keys() {
        grid().forceActiveFocus();
        keySequence("Ctrl++");
        fuzzyCompare(LibraryModel.gridZoom, 1.1, 1e-6);
        keySequence("Ctrl+-");
        fuzzyCompare(LibraryModel.gridZoom, 1.0, 1e-6);
        keySequence("Ctrl++");
        keySequence("Ctrl+0");
        fuzzyCompare(LibraryModel.gridZoom, 1.0, 1e-6);
    }

    function test_empty_view_texts() {
        LibraryModel.view = "tags";
        LibraryModel.selectedTags = ["paperline-test-no-such-tag"];
        tryCompare(screen, "contentState", "empty");
        compare(findChild(screen, "emptyText").text, "Nothing here matches this filter");
        verify(!findChild(screen, "checkPairing").visible);
    }

    function test_tag_chips_filter_the_tags_view() {
        LibraryModel.view = "tags";
        tryVerify(() => LibraryModel.allTags.length > 0);
        const chips = findChild(screen, "tagChips");
        verify(chips.visible);
        tryCompare(chips, "count", LibraryModel.allTags.length);
        const name = LibraryModel.allTags[0].name;
        waitForRendering(screen);
        const chip = () => chips.itemAtIndex(0);
        compare(chip().text, name);
        compare(chip().count, LibraryModel.allTags[0].count);
        mouseClick(chip());
        compare(LibraryModel.selectedTags, [name]);
        tryVerify(() => chip() !== null && chip().checked);
        waitForRendering(screen);
        mouseClick(chip());
        compare(LibraryModel.selectedTags, []);
        tryVerify(() => chip() !== null && !chip().checked);
        // Keyboard: the strip is one tab stop; Space toggles the current tag.
        chips.forceActiveFocus();
        chips.currentIndex = 0;
        tryVerify(() => chip().activeFocus, 1000, "the current tag chip has the keyboard focus (and assistive technology follows it)");
        keyClick(Qt.Key_Space);
        compare(LibraryModel.selectedTags, [name]);
        keyClick(Qt.Key_Space);
        compare(LibraryModel.selectedTags, []);
        // The tag counts land after a selection change (the model computes them off the GUI thread), and new counts
        // give the tabs new labels: their row is rebuilt, and its segments sit stacked at x 0 until the row's polish
        // lays them out (a click then hits "Documents" on top). Laid out first, then clicked (G75).
        waitForPolish(screen.Window.window);
        mouseClick(findChild(findChild(screen, "tagTabs"), "segment1"));
        compare(LibraryModel.tagTab, "pages");
    }

    function test_first_sync_shows_skeletons() {
        LibraryModel.view = "tags";
        LibraryModel.selectedTags = ["paperline-test-no-such-tag"];
        tryCompare(LibraryModel, "count", 0);
        verify(Seams.syncStatus('{"paired": true, "connected": true, "fetchDone": 2, "fetchTotal": 10}'));
        tryCompare(screen, "contentState", "skeleton");
        verify(findChild(screen, "skeletons").visible);
        verify(Seams.syncStatus('{"paired": true, "connected": true, "fetchDone": 10, "fetchTotal": 10}'));
        tryCompare(screen, "contentState", "empty");
    }

    function test_no_documents_points_to_the_pairing_details() {
        // ACC-03: the synced account is empty. The screen shows E4's text and a way to the pairing details.
        const spy = createTemporaryObject(spyComponent, testCase, {
            target: screen,
            signalName: "settingsRequested"
        });
        compare(screen.emptyTextFor("noDocuments", false), Gates.notice("emptyAccount"));
        compare(screen.emptyTextFor("emptyFolder", false), "This folder is empty");
        compare(screen.emptyTextFor("noFavorites", false), "Star documents to find them here");
        compare(screen.emptyTextFor("emptyTrash", false), "Trash is empty");
        compare(screen.emptyTextFor("noFilterMatches", false), "Nothing here matches this filter");
        compare(screen.emptyTextFor("noTags", false), "Tag documents or pages on your tablet to find them here");
        compare(screen.emptyTextFor("noTags", true), "Nothing here matches this filter");
        compare(screen.emptyTextFor("", false), "");
        const check = findChild(screen, "checkPairing");
        compare(check.text, "Check the pairing details");
        check.clicked();
        compare(spy.count, 1);
    }

    function test_offline_bar_and_sync10_banner() {
        verify(!findChild(screen, "offlineBar").visible);
        verify(Seams.syncStatus('{"paired": true, "connected": false}'));
        tryVerify(() => findChild(screen, "offlineBar").visible);
        compare(findChild(screen, "offlineText").text, "No connection to the sync server · showing your cached library");
        verify(!findChild(screen, "noticeBanner").visible, "offline is the bar, not a banner");
        verify(Seams.syncStatus('{"paired": true, "connected": true, "notice": "sync10"}'));
        tryVerify(() => findChild(screen, "noticeBanner").visible);
        verify(!findChild(screen, "offlineBar").visible);
        compare(findChild(screen, "noticeText").text, Gates.notice("sync10"));
        compare(findChild(screen, "noticeAction").text, "Sync now");
        // CA57: the keyring notice's action is Sync now too.
        verify(Seams.syncStatus('{"paired": true, "notice": "keyringLocked"}'));
        tryCompare(findChild(screen, "noticeText"), "text", Gates.notice("keyringLocked"));
        compare(findChild(screen, "noticeAction").text, "Sync now");
        verify(Seams.syncStatus('{"paired": true, "notice": "tlsUntrusted"}'));
        tryCompare(findChild(screen, "noticeText"), "text", Gates.notice("tlsUntrusted"));
        compare(findChild(screen, "noticeAction").text, "Open settings");
        const spy = createTemporaryObject(spyComponent, testCase, {
            target: screen,
            signalName: "settingsRequested"
        });
        findChild(screen, "noticeAction").clicked();
        compare(spy.count, 1);
        verify(Seams.syncStatus('{"paired": true, "notice": "serverBusy"}'));
        tryCompare(findChild(screen, "noticeText"), "text", Gates.notice("serverBusy"));
        verify(!findChild(screen, "noticeAction").visible, "a busy server needs no action");
        verify(Seams.syncStatus('{"paired": true, "notice": "emptyAccount"}'));
        tryVerify(() => !findChild(screen, "noticeBanner").visible);
    }

    function test_cloud_limit_warning() {
        verify(!findChild(screen, "cloudWarning").visible);
        verify(Seams.syncStatus('{"cloudLimitWarning": true}'));
        tryVerify(() => findChild(screen, "cloudWarning").visible);
        compare(findChild(screen, "cloudText").text, "Documents stop syncing after 50 days of inactivity");
        compare(findChild(screen, "cloudWarningDismiss").Accessible.name, "Dismiss");
    }

    function test_export_from_the_inspector_carries_the_selected_documents() {
        const spy = createTemporaryObject(spyComponent, testCase, {
            target: screen,
            signalName: "exportRequested"
        });
        LibraryModel.select(firstDocumentRow(), "replace");
        tryVerify(() => findChild(screen, "action-export").enabled);
        waitForRendering(screen);
        mouseClick(findChild(screen, "action-export"));
        compare(spy.count, 1);
        compare(spy.signalArguments[0][0].length, 1);
        compare(spy.signalArguments[0][1], "pdf");
    }

    function test_settings_from_the_rail() {
        const spy = createTemporaryObject(spyComponent, testCase, {
            target: screen,
            signalName: "settingsRequested"
        });
        mouseClick(findChild(screen, "rail-settings"));
        compare(spy.count, 1);
        mouseClick(findChild(screen, "rail-favorites"));
        compare(LibraryModel.view, "favorites");
        tryCompare(findChild(screen, "crumbText0"), "text", "Favorites");
    }

    function test_minimum_window_lays_out() {
        screen.width = Theme.minWindowWidth;
        screen.height = Theme.minWindowHeight;
        const view = grid();
        tryVerify(() => view.cellWidth >= Theme.cardMinWidth);
        verify(view.cols >= 1);
        verify(findChild(screen, "libraryInspector").width === Theme.inspectorWidth);
    }

    Component {
        id: spyComponent
        SignalSpy {}
    }

    // The benchmarks run in a test case of their own, without the asserting init() above: QtQuickTest repeats a
    // benchmark until it measures, so a failed init() would loop for ever instead of failing (CA66).
    TestCase {
        name: "LibraryScreenBenchmarks"
        when: windowShown

        // Its own library (the benchmarks may run before or after the outer case): a failed initTestCase skips the
        // benchmarks, it does not loop. The library is emptied again afterwards, as the outer case does.
        function initTestCase() {
            verify(Seams.library(31, 24, 8, 4, 3));
            verify(Seams.syncStatus(testCase.online));
            LibraryModel.view = "files";
            LibraryModel.openFolder("");
            LibraryModel.filter = "all";
            tryVerify(() => LibraryModel.count >= 10 && !LibraryModel.loading, 10000);
        }

        function cleanupTestCase() {
            verify(Seams.syncStatus("{}"));
            verify(Seams.library(1, 0, 0, 0, 0));
            tryCompare(LibraryModel, "count", 0, 10000);
        }

        function benchmark_LibraryScreen_filter_toggle() {
            LibraryModel.filter = "pdf";
            LibraryModel.filter = "all";
        }

        function benchmark_LibraryScreen_create() {
            const component = Qt.createComponent("Paperline", "LibraryScreen", Component.PreferSynchronous);
            const created = component.createObject(testCase, {
                width: 1100,
                height: 800
            });
            if (created)
                created.destroy();
        }
    }
}
