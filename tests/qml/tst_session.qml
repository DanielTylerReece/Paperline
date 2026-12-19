// SPDX-License-Identifier: AGPL-3.0-or-later
import QtQuick
import QtTest
import Paperline
import Paperline.Bridge
import Paperline.TestSeams

// DocumentSession through WindowManager (Task E10): a seam library's notebook and PDF open in their
// own windows, page navigation, thumbnail URLs, the template toggle and find over a PDF. The seam
// PDFs carry "Paperline seam page <n>" on every page (app_core::seams::synthetic_pdf), so a find
// for "Paperline" has exactly one hit per page.
TestCase {
    id: testCase
    name: "DocumentSession"

    property string notebookId: ""
    property string pdfId: ""

    component RowItem: Item {
        required property string docId
        required property string kind
    }

    Repeater {
        id: rows
        model: LibraryModel
        delegate: RowItem {}
    }

    SignalSpy {
        id: pageSpy
        signalName: "pageChanged"
    }

    function rowAt(i: int): RowItem {
        return rows.itemAt(i) as RowItem;
    }

    // The first library row of `kind`, by document id ("" when there is none).
    function docOf(kind: string): string {
        for (let i = 0; i < rows.count; ++i) {
            if (rowAt(i).kind === kind)
                return rowAt(i).docId;
        }
        return "";
    }

    // Opens `docId` in its window and waits for its session to be ready.
    function openReady(docId: string): DocumentSession {
        WindowManager.openDocument(docId);
        const session = WindowManager.sessionFor(docId) as DocumentSession;
        verify(session !== null, "the window's session");
        tryCompare(session, "state", "ready", 20000);
        return session;
    }

    function initTestCase() {
        // Two notebooks and two PDFs at the library root (no folders, so nothing is filed away).
        verify(Seams.library(23, 2, 2, 0, 0));
        LibraryModel.view = "files";
        LibraryModel.openFolder("");
        LibraryModel.filter = "all";
        // The model refreshes asynchronously, and an earlier test file's library (no PDF at its root) is still shown until
        // it does: wait for this library's rows.
        tryVerify(() => !LibraryModel.loading && testCase.docOf("notebook") !== "" && testCase.docOf("pdf") !== "", 10000);
        testCase.notebookId = testCase.docOf("notebook");
        testCase.pdfId = testCase.docOf("pdf");
    }

    function cleanupTestCase() {
        WindowManager.closeAll();
        compare(WindowManager.openCount(), 0);
    }

    function test_a_notebook_opens_ready_with_its_pages() {
        const session = testCase.openReady(testCase.notebookId);
        verify(session.pageCount > 0);
        compare(session.docId, testCase.notebookId);
        compare(session.messageId, "");
        verify(session.title !== "");
        verify(session.sessionId > 0);
        compare(session.docInfo["type"], "Notebook");
        compare(session.pageInfo["number"], "1");
        verify(session.layers.length > 0, "the first page's layer rows");
        // A page with 64 ink layers or fewer has no "more layers" cue, and only the cue carries a count.
        verify(session.layers.every(row => row.kind !== "more" && row.count === 0));
        WindowManager.openDocument(testCase.notebookId);
        verify(WindowManager.sessionFor(testCase.notebookId) === session, "opening it again raises the same window");
    }

    function test_go_to_page() {
        const session = testCase.openReady(testCase.pdfId);
        verify(session.pageCount > 1, "the seam PDF has more than one page");
        session.goToPage(0);
        pageSpy.target = session;
        pageSpy.clear();
        session.goToPage(1);
        compare(session.currentPage, 1);
        compare(pageSpy.count, 1);
        tryVerify(() => session.pageInfo["number"] === "2", 10000);
        session.goToPage(session.pageCount + 10);
        compare(session.currentPage, session.pageCount - 1, "clamped to the last page");
        session.goToPage(-3);
        compare(session.currentPage, 0, "clamped to the first page");
    }

    function test_thumb_source_carries_the_revision() {
        const session = testCase.openReady(testCase.notebookId);
        verify(/^image:\/\/thumb\/[^/]+\/[^/]+\/256(\/[0-9]+)?$/.test(session.thumbSource(0)), session.thumbSource(0));
        compare(session.thumbSource(session.pageCount), "", "out of range");
        compare(session.thumbSource(-1), "");
        verify(session.thumbRevision >= 0);
    }

    function test_the_template_can_be_hidden() {
        const session = testCase.openReady(testCase.notebookId);
        session.setTemplateHidden(true);
        verify(session.templateHidden);
        tryVerify(() => session.pageInfo["templateHidden"] === "true", 10000);
        session.setTemplateHidden(false);
        verify(!session.templateHidden);
    }

    function test_find_counts_one_hit_per_pdf_page() {
        const session = testCase.openReady(testCase.pdfId);
        session.find("Paperline", false);
        compare(session.findText, "Paperline");
        verify(!session.findPageOnly);
        tryVerify(() => session.findCount === session.pageCount && session.findScanning === "", 20000);
        verify(!session.findTruncated);
        verify(session.findIndex >= 1);
        const before = session.findIndex;
        session.findNext();
        tryVerify(() => session.findIndex !== before, 10000);
        session.closeFind();
        tryCompare(session, "findCount", 0, 10000);
        compare(session.findText, "");
    }

    function test_the_session_message_texts_of_a_window_without_a_store() {
        // The texts DocumentSession's messageId maps to when no store comes (the same English as the Rust table).
        compare(Gates.session("notPaired"), "Paperline isn't paired with a server yet. Pair it in Settings to open documents.");
        compare(Gates.session("keyringLocked"), Gates.notice("keyringLocked"), "the text SyncStatus shows");
        compare(Gates.session("unreadable"), "Unable to view: this document could not be read");
    }

    function test_the_more_layers_cue_reads_as_a_plural() {
        // The Layers panel shows a `more` row's count with this text (English plural forms from the catalogue).
        compare(Gates.moreLayers(1), "1 more layer not listed");
        compare(Gates.moreLayers(36), "36 more layers not listed");
    }

    function benchmark_go_to_page() {
        const session = testCase.openReady(testCase.pdfId);
        session.goToPage(session.currentPage === 0 ? 1 : 0);
    }
}
