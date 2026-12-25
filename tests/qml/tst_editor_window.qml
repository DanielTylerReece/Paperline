// SPDX-License-Identifier: AGPL-3.0-or-later
pragma ComponentBehavior: Bound
import QtQuick
import QtTest
import Paperline
import Paperline.Style
import Paperline.Bridge
import Paperline.TestSeams

// The document window over a synthetic notebook (spec §4.4; Task E14). WindowManager opens it as the app does. The
// file installs its own seam library and empties it again at the end, so the order of the test files does not matter.
TestCase {
    id: testCase
    name: "EditorWindow"
    when: windowShown

    property var win: null
    property string docId: ""
    // The saved size and panel states of each document this file opened, as it found them the first time
    // (restoreWindows puts them back at the end; E14 review M7).
    property var saved: ({})

    component RowItem: Item {
        required property string docId
        required property string kind
        required property int pageCount
    }

    Repeater {
        id: rows
        model: LibraryModel
        delegate: RowItem {}
    }

    Component {
        id: spyComponent
        SignalSpy {}
    }

    // The texts of the toasts `host` shows now (ToastHost keeps them in its delegates).
    function toastTexts(host: Item): var {
        const out = [];
        const walk = item => {
            for (const child of item.children) {
                if (child.persistent !== undefined && child.actionText !== undefined)
                    out.push(child.text);
                walk(child);
            }
        };
        walk(host);
        return out;
    }

    // The notebook of the library with the most pages ("" while the library shows none).
    function longestNotebook(): string {
        let best = "";
        let pages = 0;
        for (let i = 0; i < rows.count; ++i) {
            const row = rows.itemAt(i) as RowItem;
            if (row && row.kind === "notebook" && row.pageCount > pages) {
                best = row.docId;
                pages = row.pageCount;
            }
        }
        return best;
    }

    // The first library row of `kind` ("" while the library shows none).
    function docOfKind(kind: string): string {
        for (let i = 0; i < rows.count; ++i) {
            const row = rows.itemAt(i) as RowItem;
            if (row && row.kind === kind)
                return row.docId;
        }
        return "";
    }

    // Opens `doc` ready and active at 1400 × 900; the first time, remembers its saved size and panel states.
    function openWindow(doc: string): var {
        WindowManager.openDocument(doc);
        tryVerify(() => WindowManager.windowFor(doc) !== null, 5000);
        const w = WindowManager.windowFor(doc);
        tryCompare(w.session, "state", "ready", 10000);
        if (testCase.saved[doc] === undefined) {
            testCase.saved[doc] = {
                width: w.width,
                height: w.height,
                tray: w.session.trayState,
                inspector: w.session.inspectorState
            };
        }
        // Every test starts at the same size (a window's size is saved and restored per document).
        w.width = 1400;
        w.height = 900;
        tryVerify(() => w.width === 1400 && w.height === 900, 5000);
        w.requestActivate();
        tryVerify(() => w.active, 5000);
        // The layouts place the canvas at the new size in the next frame.
        waitForRendering(w.contentItem);
        return w;
    }

    // Leaves the documents this file opened as it found them: a test process starts with no settings, so their window
    // size and panel states were never saved; the seam forgets what the tests saved (E14 review M7), checked by opening
    // each once more against what openWindow remembered.
    function restoreWindows() {
        WindowManager.closeAll();
        tryVerify(() => WindowManager.openCount() === 0, 5000);
        for (const doc in testCase.saved) {
            const was = testCase.saved[doc];
            verify(Seams.forgetWindow(doc), doc);
            WindowManager.openDocument(doc);
            tryVerify(() => WindowManager.windowFor(doc) !== null, 5000);
            const w = WindowManager.windowFor(doc);
            compare([w.width, w.height, w.session.trayState, w.session.inspectorState], [was.width, was.height, was.tray, was.inspector], doc);
            w.session.close();
            tryVerify(() => WindowManager.windowFor(doc) === null, 5000);
            // Closing saves the size again: forget it once more.
            verify(Seams.forgetWindow(doc), doc);
        }
        testCase.saved = {};
    }

    function initTestCase() {
        verify(Seams.library(41, 3, 1, 1, 0));
        LibraryModel.view = "files";
        LibraryModel.openFolder("");
        LibraryModel.filter = "all";
        tryVerify(() => !LibraryModel.loading && testCase.longestNotebook() !== "", 10000);
        testCase.docId = testCase.longestNotebook();
    }

    function init() {
        win = testCase.openWindow(testCase.docId);
    }

    function cleanup() {
        // A test that held the settings actor lets it go on, also when it failed while holding it (G95). Checked last,
        // so a settle that fails still leaves the window closed and forgotten for the next test.
        const settled = Seams.settleSettings();
        verify(Seams.sessionState(testCase.docId, ""));
        verify(Seams.canvas("{}"));
        SettingsModel.resetShortcuts();
        if (win !== null)
            win.session.close();
        tryVerify(() => WindowManager.windowFor(testCase.docId) === null, 5000);
        win = null;
        // The next test starts from a window state never saved, whatever this one chose.
        verify(Seams.forgetWindow(testCase.docId));
        verify(settled, "the settings took the test's saves");
    }

    function cleanupTestCase() {
        testCase.restoreWindows();
        if (testCase.docId !== "")
            verify(Seams.sessionState(testCase.docId, ""));
        verify(Seams.library(1, 0, 0, 0, 0));
        tryCompare(LibraryModel, "count", 0, 10000);
        // The test window takes the focus back: later files' window shortcuts need it.
        const window = testCase.Window.window;
        if (window) {
            window.requestActivate();
            tryVerify(() => window.active, 5000);
        }
    }

    function test_title_header_and_minimum_size() {
        compare(win.title, "Paperline — " + win.session.title);
        compare(findChild(win.contentItem, "pageStatus").text, "Page 1 of " + win.session.pageCount + " · Read-only");
        compare(findChild(win.contentItem, "documentTitle").text, win.session.title);
        compare(win.minimumWidth, Theme.minWindowWidth);
        compare(win.minimumHeight, Theme.minWindowHeight);
    }

    // CA39: a page past pl-render's ink budget shows the partial-page notice (E11 `pagePartial`; the canvas seam
    // stands in for a 24 MiB page). G58: so does a page with an image the canvas cannot draw. The test opens
    // longestNotebook(); pl_format gives only the library's first notebook an image page (its first page, an asset that
    // is neither PNG nor JPEG: the fixture's placeholder), and for this library's seed the longest notebook is that
    // one. So page 0 is partial, as its export is incomplete, and the next page is whole. If the first check below
    // fails, see first whether a fixture change made another notebook the longest.
    function test_partial_page_notice() {
        const notice = findChild(win.contentItem, "pagePartialText");
        verify(win.session.pageCount > 1);
        win.session.goToPage(0);
        tryCompare(win.session, "currentPage", 0);
        tryVerify(() => notice.visible, 5000, "page 0's image is not drawn (or the notebook opened has no image page)");
        win.session.goToPage(1);
        tryCompare(win.session, "currentPage", 1);
        tryVerify(() => !notice.visible, 5000, "page 1 is whole");
        verify(Seams.canvas('{"pagePartial": true}'));
        tryVerify(() => notice.visible, 3000);
        compare(notice.text, "Part of this page is not shown");
        verify(Seams.canvas('{"pagePartial": false}'));
        tryVerify(() => !notice.visible, 3000);
    }

    function test_canvas_bindings() {
        const canvas = findChild(win.contentItem, "canvas");
        compare(canvas.highlightColor, Theme.pageHighlight);
        compare(canvas.selectionColor, Theme.pageSelection);
        compare(canvas.paperInk, Theme.paperInk);
        compare(canvas.session, win.session);
        compare(canvas.Accessible.name, "Page 1 of " + win.session.pageCount);
        verify(canvas.activeFocus, "the page has the keyboard when the window opens");
        // The zoom group shows the canvas's zoom (1.0 = 100 %) and drives it.
        canvas.zoomReset();
        compare(findChild(win.contentItem, "zoomLabel").text, "100%");
        mouseClick(findChild(win.contentItem, "zoomIn"));
        verify(canvas.zoom > 1.0);
        compare(findChild(win.contentItem, "zoomLabel").text, Math.round(canvas.zoom * 100) + "%");
        mouseClick(findChild(win.contentItem, "fitButton"));
        // A popup is a child of the window, not of its content item.
        const menu = findChild(win, "fitMenu");
        tryCompare(menu, "opened", true);
        menu.triggered(1);
        compare(canvas.fitMode, "width");
        tryCompare(findChild(win.contentItem, "fitButton"), "text", "Fit width");
    }

    function test_responsive_defaults() {
        compare(win.panelDefaults(1200).tray, "tray");
        compare(win.panelDefaults(1200).inspector, "open");
        compare(win.panelDefaults(1000).tray, "tray");
        compare(win.panelDefaults(1000).inspector, "strip");
        compare(win.panelDefaults(900).tray, "rail");
        compare(win.panelDefaults(900).inspector, "strip");
        compare(win.panelDefaults(1100).inspector, "open");
        compare(win.panelDefaults(960).tray, "tray");
    }

    // Spec §4.1: the defaults follow the window's width until the user sets a panel explicitly (persisted per window,
    // then it overrides them); the window's restored size counts, not only its first one.
    function test_panels_follow_the_width_until_set() {
        win.panelsChosen = false;
        win.width = 900;
        tryVerify(() => win.trayMode === "rail" && win.inspectorMode === "strip", 2000);
        win.width = 1200;
        tryVerify(() => win.trayMode === "tray" && win.inspectorMode === "open", 2000);
        win.toggleInspector();
        verify(win.panelsChosen);
        compare(win.session.inspectorState, "strip");
        win.width = 900;
        tryCompare(win, "width", 900);
        compare([win.trayMode, win.inspectorMode], ["tray", "strip"], "an explicit choice is kept");
    }

    function test_panel_shortcuts_cycle_and_persist() {
        win.trayMode = "tray";
        win.inspectorMode = "open";
        findChild(win.contentItem, "canvas").forceActiveFocus();
        keySequence("Ctrl+\\");
        compare(win.trayMode, "rail");
        compare(win.session.trayState, "rail");
        verify(findChild(win.contentItem, "toolRail").visible);
        keySequence("Ctrl+Shift+\\");
        compare(win.panelState, "focus");
        verify(findChild(win.contentItem, "inspectorStrip").visible);
        keySequence("Ctrl+Shift+\\");
        compare(win.inspectorMode, "open");
        keySequence("Ctrl+Alt+\\");
        compare(win.panelState, "focus");
        keySequence("Ctrl+Alt+\\");
        compare(win.panelState, "rail", "focus toggles back to the previous state");
        compare(win.session.inspectorState, "open");
        // The collapsed panels finish collapsing (160 ms, OutCubic; none under reduced motion).
        tryVerify(() => !findChild(win.contentItem, "toolTray").visible, 2000);
        tryVerify(() => !findChild(win.contentItem, "inspectorStrip").visible, 2000);
        // The window's panels are persisted: a new window of the document opens with them, once the settings hold them
        // (G95: the settings actor applies the saves on its own thread).
        win.session.close();
        tryVerify(() => WindowManager.windowFor(testCase.docId) === null, 5000);
        win = null;
        verify(Seams.settleSettings(), "the settings took the panel states");
        init();
        compare([win.trayMode, win.inspectorMode], ["rail", "open"]);
        verify(win.panelsChosen);
        win.setPanels("tray", "open");
    }

    // G29: the focus shortcut held down repeats the toggle at key-repeat rate, and each turn saves both panel states.
    // The last one is what a new window of the document opens with. G95: the settings actor applies the saves on its
    // own thread, and a new window reads what it applied; on a loaded machine it is still behind when this call closes
    // and reopens the window, so the window reopens once the settings hold every save. The actor is held for the last
    // turn, so that order happens on every run.
    function test_held_focus_shortcut_keeps_the_last_state() {
        win.setPanels("tray", "open");
        findChild(win.contentItem, "canvas").forceActiveFocus();
        keySequence("Ctrl+Alt+\\");
        compare(win.panelState, "focus", "the shortcut is this toggle");
        for (let turn = 0; turn < 599; ++turn)
            win.toggleFocus();
        verify(Seams.holdSettings(), "the settings actor is held");
        verify(!Seams.holdSettings(), "one hold at a time");
        win.toggleFocus();
        compare([win.trayMode, win.inspectorMode], ["rail", "strip"]);
        win.session.close();
        tryVerify(() => WindowManager.windowFor(testCase.docId) === null, 5000);
        win = null;
        verify(Seams.settleSettings(), "the settings took every save");
        init();
        compare([win.session.trayState, win.session.inspectorState], ["rail", "strip"]);
        compare(win.panelState, "focus");
        win.setPanels("tray", "open");
    }

    function test_tray_rail_and_strip_buttons() {
        win.setPanels("tray", "open");
        // Each click waits for the panels to finish moving (a slot that is still opening is clipped).
        const settled = () => tryVerify(() => findChild(win.contentItem, "toolTray").visible !== findChild(win.contentItem, "toolRail").visible && findChild(win.contentItem, "editorInspector").visible !== findChild(win.contentItem, "inspectorStrip").visible, 2000);
        settled();
        mouseClick(findChild(win.contentItem, "collapseTray"));
        compare(win.trayMode, "rail");
        settled();
        mouseClick(findChild(win.contentItem, "expandTray"));
        compare(win.trayMode, "tray");
        settled();
        mouseClick(findChild(win.contentItem, "collapseInspector"));
        compare(win.inspectorMode, "strip");
        settled();
        const strip = findChild(win.contentItem, "inspectorStrip");
        compare(strip.Accessible.name, "Expand inspector");
        mouseClick(strip);
        compare(win.inspectorMode, "open");
        // The strip is keyboard-operable.
        win.setPanels("tray", "strip");
        strip.forceActiveFocus(Qt.TabFocusReason);
        keyClick(Qt.Key_Space);
        compare(win.inspectorMode, "open");
    }

    function test_tools_are_present_and_disabled() {
        win.trayMode = "tray";
        const select = findChild(win.contentItem, "tool-select");
        verify(!select.enabled);
        compare(select.disabledReason, Gates.ink);
        compare(findChild(win.contentItem, "tool-text").disabledReason, win.pdfPage ? Gates.pdfText : Gates.text);
        compare(findChild(win.contentItem, "tool-image").disabledReason, Gates.images);
        compare(select.shortcutText, SettingsModel.shortcut("tool-select"));
        compare(select.shortcutText, "V");
        // A tool key says why it does nothing (a toast), and the tooltip follows a rebinding.
        const toasts = findChild(win.contentItem, "editorToasts");
        const before = toasts.count;
        findChild(win.contentItem, "canvas").forceActiveFocus();
        keyClick(Qt.Key_V);
        tryCompare(toasts, "count", before + 1);
        compare(SettingsModel.setShortcut("tool-select", "Shift+V"), "");
        // The tool rows are made again from the new tools list.
        tryVerify(() => findChild(win.contentItem, "tool-select").shortcutText === "Shift+V");
    }

    function test_gated_actions_say_why() {
        const toasts = findChild(win.contentItem, "editorToasts");
        findChild(win.contentItem, "canvas").forceActiveFocus();
        let n = toasts.count;
        keySequence("Ctrl+Z");
        tryCompare(toasts, "count", n + 1);
        verify(testCase.toastTexts(toasts).indexOf(Gates.history) >= 0);
        keySequence("Ctrl+K");
        verify(testCase.toastTexts(toasts).indexOf(Gates.search) >= 0);
        keySequence("Ctrl+T");
        verify(testCase.toastTexts(toasts).indexOf(Gates.transcription) >= 0);
        // A host that turns export off: the header button is disabled with the reason, the keys say it.
        win.exportAvailable = false;
        const exportButton = findChild(win.contentItem, "export");
        verify(!exportButton.enabled);
        compare(exportButton.disabledReason, Gates.exportUnavailable);
        keySequence("Ctrl+E");
        verify(testCase.toastTexts(toasts).indexOf(Gates.exportUnavailable) >= 0);
        const requests = createTemporaryObject(spyComponent, testCase, {
            target: win,
            signalName: "exportRequested"
        });
        keySequence("Ctrl+Shift+E");
        compare(requests.count, 0, "nothing is asked while export is off");
        verify(!findChild(win.contentItem, "exportDialog").opened);
    }

    // Task E15: every Export entry of the document window (header, both shortcuts, filmstrip and overview menus, the
    // Page tab) is enabled and opens the export dialog with this document, its pages and its format.
    function test_every_export_entry_opens_the_export_dialog() {
        compare(win.exportAvailable, true, "export is connected (E15)");
        const dialog = findChild(win.contentItem, "exportDialog");
        verify(dialog !== null, "the window holds the export dialog");
        const expectOpen = (pages, format, what) => {
            tryCompare(dialog, "opened", true);
            compare(dialog.docIds, [testCase.docId], what);
            compare(dialog.pages, pages, what);
            compare(dialog.format, format, what);
            dialog.close();
            // Closed through its exit transition: the modal overlay no longer takes the input.
            tryCompare(dialog, "visible", false);
        };
        const header = findChild(win.contentItem, "export");
        verify(header.enabled);
        mouseClick(header);
        expectOpen([], "pdf", "the header's Export");
        findChild(win.contentItem, "canvas").forceActiveFocus();
        keySequence("Ctrl+E");
        expectOpen([], "pdf", "Ctrl+E");
        findChild(win.contentItem, "canvas").forceActiveFocus();
        keySequence("Ctrl+Shift+E");
        expectOpen([], "rmdoc", "Ctrl+Shift+E");
        // The filmstrip's "Export pages" exports its selection.
        const strip = findChild(win.contentItem, "filmstrip");
        strip.selectedPages = [0, 1];
        const stripMenu = findChild(strip, "pageMenu");
        const stripExport = stripMenu.items.findIndex(i => i.action === "export");
        verify(stripMenu.items[stripExport].enabled);
        stripMenu.triggered(stripExport);
        expectOpen([0, 1], "pdf", "the filmstrip's Export pages");
        // The overview's "Export pages" too.
        mouseClick(findChild(win.contentItem, "overviewToggle"));
        const overview = findChild(win.contentItem, "pageOverview");
        tryVerify(() => overview.visible);
        overview.selectedPages = [1];
        const overviewMenu = findChild(overview, "pageMenu");
        const overviewExport = overviewMenu.items.findIndex(i => i.action === "export");
        verify(overviewMenu.items[overviewExport].enabled);
        overviewMenu.triggered(overviewExport);
        expectOpen([1], "pdf", "the overview's Export pages");
        mouseClick(findChild(win.contentItem, "overviewToggle"));
        tryVerify(() => !overview.visible);
        // The Page tab's "Export page" exports the current page.
        const exportPage = findChild(win.contentItem, "exportPage");
        verify(exportPage.enabled);
        exportPage.clicked();
        expectOpen([win.session.currentPage], "pdf", "the Page tab's Export page");
    }

    function test_states_from_the_session_seam() {
        verify(Seams.sessionState(testCase.docId, '{"state": "downloading", "downloadDone": 1, "downloadTotal": 3}'));
        tryCompare(findChild(win.contentItem, "stateText"), "text", "Downloading 1 of 3 files");
        verify(findChild(win.contentItem, "stateOverlay").visible);
        verify(!findChild(win.contentItem, "canvas").visible);
        verify(!findChild(win.contentItem, "retryButton").visible);
        verify(Seams.sessionState(testCase.docId, '{"state": "loading"}'));
        tryCompare(findChild(win.contentItem, "stateText"), "text", "");
        verify(findChild(win.contentItem, "stateRing").visible);
        verify(Seams.sessionState(testCase.docId, '{"state": "epubPending", "docInfo": {"title": "Synthetic book", "authors": "A. Author"}}'));
        tryVerify(() => findChild(win.contentItem, "stateText").text.indexOf(Gates.session("epubPending")) === 0);
        compare(findChild(win.contentItem, "stateText").text, Gates.session("epubPending") + "\nSynthetic book · A. Author");
        compare(findChild(win.contentItem, "stateText").textFormat, Text.PlainText);
        verify(Seams.sessionState(testCase.docId, '{"state": "error", "messageId": "downloadFailed"}'));
        tryCompare(findChild(win.contentItem, "stateText"), "text", "Download failed");
        verify(findChild(win.contentItem, "retryButton").visible);
        // CA57: a download that failed while the keyring cannot be read names the keyring (E10); Retry stays offered.
        verify(Seams.sessionState(testCase.docId, '{"state": "error", "messageId": "keyringLocked"}'));
        tryCompare(findChild(win.contentItem, "stateText"), "text", Gates.session("keyringLocked"));
        verify(findChild(win.contentItem, "retryButton").visible);
        for (const id of ["unreadable", "incomplete", "archived", "newerFormat", "notPaired"]) {
            verify(Seams.sessionState(testCase.docId, '{"state": "error", "messageId": "' + id + '"}'));
            tryCompare(findChild(win.contentItem, "stateText"), "text", Gates.session(id));
            verify(!findChild(win.contentItem, "retryButton").visible, id);
        }
        verify(Seams.sessionState(testCase.docId, '{"state": "needsPassword"}'));
        tryCompare(findChild(win.contentItem, "passwordSheet"), "opened", true);
        verify(!findChild(win.contentItem, "stateOverlay").visible);
        verify(Seams.sessionState(testCase.docId, '{"state": "needsPassword", "messageId": "passwordRejected"}'));
        tryVerify(() => findChild(win.contentItem, "passwordError").visible);
        verify(Seams.sessionState(testCase.docId, '{"state": "ready", "docInfo": {"formatNote": "newerFormat"}}'));
        tryCompare(findChild(win.contentItem, "passwordSheet"), "opened", false);
        // The tool rows are made again from the new tools list: look them up again.
        tryVerify(() => findChild(win.contentItem, "tool-select").disabledReason === Gates.newerPage);
        // The inspector's edit controls say so too (VIEW-12).
        tryVerify(() => findChild(win.contentItem, "styleSelect").disabledReason === Gates.newerPage);
        compare(findChild(win.contentItem, "geometry-X").disabledReason, Gates.newerPage);
        compare(findChild(win.contentItem, "tool-text").disabledReason, Gates.newerPage);
        compare(findChild(win.contentItem, "tool-image").disabledReason, Gates.newerPage);
        compare(findChild(win.contentItem, "pen-ballpoint").disabledReason, Gates.newerPage);
        // Clearing the override shows the session as it is.
        verify(Seams.sessionState(testCase.docId, ""));
        tryVerify(() => findChild(win.contentItem, "tool-select").disabledReason === Gates.ink);
        verify(findChild(win.contentItem, "canvas").visible);
    }

    // §4.4.7: a page that could not be rendered says so on that page only (E11 sets `pageError` to the variant name).
    function test_no_page_error_while_the_page_renders() {
        compare(findChild(win.contentItem, "canvas").pageError, "");
        verify(!findChild(win.contentItem, "pageErrorText").visible);
    }

    function test_find_bar_opens_searches_and_closes() {
        findChild(win.contentItem, "canvas").forceActiveFocus();
        keySequence("Ctrl+F");
        const bar = findChild(win.contentItem, "findBar");
        verify(bar.visible);
        const field = findChild(bar, "findField");
        verify(field.activeFocus);
        field.text = "Paperline";
        tryCompare(win.session, "findText", "Paperline", 2000);
        keyClick(Qt.Key_Escape);
        verify(!bar.visible);
        compare(win.session.findText, "", "closing the bar ends the find");
        verify(findChild(win.contentItem, "canvas").activeFocus, "the page has the keyboard again");
        // Opening it again selects the last query, so typing replaces it.
        keySequence("Ctrl+F");
        verify(bar.visible);
        compare(field.selectedText, "Paperline");
        keyClick(Qt.Key_Escape);
    }

    function test_find_bar_follows_the_session() {
        win.openFind();
        verify(Seams.sessionState(testCase.docId, '{"findCount": 4, "findIndex": 2}'));
        tryCompare(findChild(win.contentItem, "findCount"), "text", "2 of 4");
        verify(Seams.sessionState(testCase.docId, '{"findCount": 4, "findIndex": 2, "scanPage": 3, "scanTotal": 10}'));
        tryCompare(findChild(win.contentItem, "findScanning"), "text", "Searching page 3 of 10");
        verify(Seams.sessionState(testCase.docId, '{"findCount": 4, "findIndex": 2, "findTruncated": true}'));
        tryVerify(() => findChild(win.contentItem, "findTruncated").visible);
        findChild(win.contentItem, "findClose").clicked();
        verify(!findChild(win.contentItem, "findBar").visible);
    }

    function test_filmstrip_and_overview_drive_the_page() {
        if (win.session.pageCount < 2)
            skip("the synthetic notebook has one page");
        const strip = findChild(win.contentItem, "strip");
        mouseClick(strip.itemAtIndex(1));
        tryCompare(win.session, "currentPage", 1);
        tryVerify(() => findChild(win.contentItem, "pageToast").visible, 2000);
        compare(findChild(win.contentItem, "pageToastText").text, "Page 2 of " + win.session.pageCount);
        compare(findChild(win.contentItem, "pageStatus").text, "Page 2 of " + win.session.pageCount + " · Read-only");
        // The transient page number goes again (VIEW-03).
        tryVerify(() => !findChild(win.contentItem, "pageToast").visible, 5000);
        mouseClick(findChild(win.contentItem, "overviewToggle"));
        const overview = findChild(win.contentItem, "pageOverview");
        verify(overview.visible);
        verify(!findChild(win.contentItem, "canvas").visible);
        const grid = findChild(overview, "overviewGrid");
        tryVerify(() => grid.itemAtIndex(0) !== null);
        mouseClick(grid.itemAtIndex(0));
        tryCompare(win.session, "currentPage", 0);
        verify(!overview.visible, "choosing a page closes the overview");
        verify(findChild(win.contentItem, "canvas").visible);
        // The thumbnails ask the session for their pages.
        compare(findChild(win.contentItem, "filmstrip").thumbSource(0), win.session.thumbSource(0));
    }

    function test_info_tab_shows_the_approximate_note_for_typed_text() {
        verify(Seams.sessionState(testCase.docId, '{"docInfo": {"type": "Notebook", "approximateTextLayout": "true"}}'));
        win.inspectorMode = "open";
        mouseClick(findChild(findChild(win.contentItem, "inspectorTabs"), "segment2"));
        tryVerify(() => findChild(win.contentItem, "approximateNote").visible);
        compare(findChild(win.contentItem, "server").text, SyncStatus.serverLabel);
    }

    function test_template_row_toggles_the_view_only_template() {
        verify(Seams.sessionState(testCase.docId, '{"layers": [{"kind": "layer", "name": "Layer 1", "visible": true, "toggleable": false}, {"kind": "template", "name": "", "visible": true, "toggleable": true}]}'));
        win.inspectorMode = "open";
        // The inspector slides in (Theme.panelMs): click once it is in place.
        tryCompare(findChild(win.contentItem, "editorInspector").parent, "width", Theme.inspectorWidth);
        mouseClick(findChild(findChild(win.contentItem, "inspectorTabs"), "segment0"));
        const before = win.session.templateHidden;
        tryVerify(() => findChild(win.contentItem, "layerEye1") !== null);
        // The new rows are placed in the next frame.
        waitForRendering(win.contentItem);
        mouseClick(findChild(win.contentItem, "layerEye1"));
        tryCompare(win.session, "templateHidden", !before);
        win.session.setTemplateHidden(before);
    }

    // VIEW-09: the canvas reports the link under the pointer (E13); the window shows where it goes.
    function test_link_preview_follows_the_canvas() {
        const canvas = findChild(win.contentItem, "canvas");
        const preview = findChild(win.contentItem, "linkPreview");
        verify(!preview.visible);
        canvas.linkHovered("page:4", Qt.rect(40, 50, 120, 16));
        verify(preview.visible);
        compare(findChild(preview, "linkText").text, "Go to page 4");
        const at = canvas.mapToItem(win.contentItem, 40, 50);
        compare(preview.anchorRect, Qt.rect(at.x, at.y, 120, 16));
        canvas.linkHovered("mailto:reader@example.org", Qt.rect(40, 50, 120, 16));
        compare(findChild(preview, "linkText").text, "mailto:reader@example.org");
        verify(findChild(preview, "linkHint").visible);
        canvas.linkHovered("", Qt.rect(0, 0, 0, 0));
        verify(!preview.visible);
    }

    // VIEW-04 pan lock (controller ruling for E14 review I2): a per-window toggle in the Fit menu, off by default and
    // not kept; while on, a pan or scroll stays in the column, a find hit beside it is still shown, and closing the
    // find brings the view back (E13, OD-E13-1).
    function test_lock_horizontal_scrolling() {
        const pdf = testCase.docOfKind("pdf");
        verify(pdf !== "", "the library's PDF (seam text near the top left of each page)");
        const w = testCase.openWindow(pdf);
        const canvas = findChild(w.contentItem, "canvas");
        verify(!w.panLock && !canvas.panLock, "off by default");
        const toggle = () => {
            mouseClick(findChild(w.contentItem, "fitButton"));
            const menu = findChild(w, "fitMenu");
            tryCompare(menu, "opened", true);
            menu.triggered(menu.items.findIndex(i => i.mode === "panLock"));
            menu.close();
            tryCompare(menu, "opened", false);
        };
        // The bottom right of the first page at twice the page width: the seam text is beside the view.
        canvas.fit("width");
        canvas.zoomAt(2.0, Qt.point(canvas.width / 2, canvas.height / 2));
        canvas.scrollBy(1e6, 1e6);
        waitForRendering(w.contentItem);
        toggle();
        verify(w.panLock);
        verify(canvas.panLock);
        const column = canvas.center.x;
        const top = canvas.center.y;
        mouseDrag(canvas, canvas.width / 2, canvas.height - 80, 160, 60);
        compare(canvas.center.x, column, "no horizontal pan while locked");
        verify(canvas.center.y !== top, "the vertical part still pans");
        // Find wins: the hit is shown beside the column, and closing the find returns the view to it.
        w.openFind();
        w.session.find("seam", true);
        tryCompare(w.session, "findIndex", 1, 10000);
        tryVerify(() => canvas.center.x < column - 1, 10000);
        w.closeFind();
        tryVerify(() => Math.abs(canvas.center.x - column) < 1e-6, 5000);
        // Unlocked, the same drag pans sideways.
        toggle();
        verify(!w.panLock && !canvas.panLock);
        mouseDrag(canvas, canvas.width / 2, canvas.height - 80, 160, 0);
        verify(canvas.center.x < column - 1, "pans sideways again");
        // Not kept: a new window of the document starts unlocked.
        toggle();
        w.session.close();
        tryVerify(() => WindowManager.windowFor(pdf) === null, 5000);
        const again = testCase.openWindow(pdf);
        verify(!again.panLock);
        again.session.close();
        tryVerify(() => WindowManager.windowFor(pdf) === null, 5000);
    }

    // The find bar's keys are window shortcuts while it shows; the overview's Return and Esc, and the edge strip's
    // Return, still go to them (E14 review I1). The keyboard never lands on a hidden item.
    function test_find_and_overview_open_together() {
        if (win.session.pageCount < 2)
            skip("the synthetic notebook has one page");
        const bar = findChild(win.contentItem, "findBar");
        const overview = findChild(win.contentItem, "pageOverview");
        const grid = findChild(overview, "overviewGrid");
        const focusShown = () => win.activeFocusItem !== null && win.activeFocusItem.visible;
        win.openFind();
        verify(bar.visible);
        // Return in the overview opens the page; the bar stays.
        mouseClick(findChild(win.contentItem, "overviewToggle"));
        verify(overview.visible);
        tryVerify(() => grid.activeFocus);
        grid.currentIndex = 1;
        keyClick(Qt.Key_Return);
        tryCompare(win.session, "currentPage", 1);
        verify(!overview.visible, "Return opened the page");
        verify(bar.visible, "and did not move to a hit");
        tryVerify(focusShown);
        // Esc closes the overview first, then (from the page) the bar.
        mouseClick(findChild(win.contentItem, "overviewToggle"));
        tryVerify(() => grid.activeFocus);
        keyClick(Qt.Key_Escape);
        verify(!overview.visible);
        verify(bar.visible);
        tryVerify(focusShown);
        // Closing the bar while the overview is open gives the overview the keyboard.
        mouseClick(findChild(win.contentItem, "overviewToggle"));
        win.openFind();
        verify(findChild(bar, "findField").activeFocus);
        keyClick(Qt.Key_Escape);
        verify(!bar.visible);
        verify(overview.visible);
        tryVerify(() => grid.activeFocus);
        keyClick(Qt.Key_Escape);
        verify(!overview.visible);
        tryVerify(focusShown);
        // The edge strip: Return expands the inspector while the bar shows.
        win.setPanels("tray", "strip");
        win.openFind();
        const strip = findChild(win.contentItem, "inspectorStrip");
        tryVerify(() => strip.visible && strip.width > 0);
        strip.forceActiveFocus(Qt.TabFocusReason);
        keyClick(Qt.Key_Return);
        compare(win.inspectorMode, "open");
        verify(bar.visible);
        tryVerify(() => !strip.visible, 2000);
        tryVerify(focusShown);
    }

    // The overview is made only when it opens: closed, it holds no cell and a page change moves nothing (M1).
    function test_closed_overview_makes_no_cells() {
        const grid = findChild(findChild(win.contentItem, "pageOverview"), "overviewGrid");
        compare(grid.count, 0);
        if (win.session.pageCount > 1)
            win.session.goToPage(1);
        waitForRendering(win.contentItem);
        compare(grid.count, 0);
        mouseClick(findChild(win.contentItem, "overviewToggle"));
        tryCompare(grid, "count", win.session.pageCount);
        win.closeOverview();
        tryCompare(grid, "count", 0);
    }

    // The window's text alternatives name the page (spec §4.11; E16 completes the canvas's).
    function test_accessible_names() {
        compare(findChild(win.contentItem, "filmstrip").Accessible.name, "Pages");
        compare(findChild(win.contentItem, "editorInspector").Accessible.name, "Inspector");
        compare(findChild(win.contentItem, "toolTray").Accessible.name, "Tools");
        compare(findChild(win.contentItem, "findBar").Accessible.name, "Find in document");
    }

    // The benchmarks run in a test case of their own, without the asserting init() above: QtQuickTest repeats a
    // benchmark until it measures, so a failed init() would loop for ever instead of failing.
    TestCase {
        id: bench
        name: "EditorWindowBenchmarks"
        when: windowShown

        property var win: null
        property string docId: ""

        // Its own library and window (the benchmarks may run before or after the outer case): a failed initTestCase
        // skips the benchmarks, it does not loop. The library is emptied again afterwards.
        function initTestCase() {
            verify(Seams.library(41, 3, 1, 1, 0));
            LibraryModel.view = "files";
            LibraryModel.openFolder("");
            LibraryModel.filter = "all";
            tryVerify(() => !LibraryModel.loading && testCase.longestNotebook() !== "", 10000);
            bench.docId = testCase.longestNotebook();
            bench.win = testCase.openWindow(bench.docId);
        }

        function cleanupTestCase() {
            bench.win = null;
            testCase.restoreWindows();
            verify(Seams.library(1, 0, 0, 0, 0));
            tryCompare(LibraryModel, "count", 0, 10000);
            const window = testCase.Window.window;
            if (window) {
                window.requestActivate();
                tryVerify(() => window.active, 5000);
            }
        }

        // Into the focus state and back through the window's panel modes, as toggleFocus() does, but saving nothing:
        // toggleFocus() persists both panel states (setPanels), and the settings' work would be timed with it (E14
        // review R2-1). test_held_focus_shortcut_keeps_the_last_state covers the saving.
        // Nothing here may throw (G28: a failing benchmark repeats for ever).
        function benchmark_EditorWindow_toggle_focus() {
            const w = bench.win;
            if (!w || typeof w.trayMode !== "string" || typeof w.inspectorMode !== "string")
                return;
            const tray = w.trayMode;
            const inspector = w.inspectorMode;
            const focus = w.panelState === "focus";
            w.trayMode = focus ? "tray" : "rail";
            w.inspectorMode = focus ? "open" : "strip";
            w.trayMode = tray;
            w.inspectorMode = inspector;
        }
    }
}
