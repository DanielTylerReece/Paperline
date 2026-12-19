// SPDX-License-Identifier: AGPL-3.0-or-later
import QtQuick
import QtTest
import Paperline.Bridge
import Paperline.TestSeams

// LibraryModel against the seam library (Task E5). The library is
// pl_format::fixtures::library(11, {notebooks: 5, pdfs: 2, epubs: 1, folders: 2}); its generator
// puts each document in the trash (5 %), at the root (40 %) or in a folder (55 %), and nests the
// second folder in the first. For seed 11 that gives: at the root, the first folder and two
// notebooks; in the first folder, the second folder, a notebook, a PDF and the EPUB; in the second
// folder, two notebooks and the other PDF.
TestCase {
    id: testCase
    name: "LibraryModel"

    readonly property string uuidPattern: "^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$"

    component RowItem: Item {
        required property string docId
        required property string kind
        required property string thumbSource
        required property bool selected
    }

    Repeater {
        id: rows
        model: LibraryModel
        delegate: RowItem {}
    }

    SignalSpy {
        id: openSpy
        target: LibraryModel
        signalName: "openDocument"
    }

    function rowAt(i: int): RowItem {
        return rows.itemAt(i) as RowItem;
    }

    // The first row whose kind is (folder) or is not (document) "folder"; -1 when there is none.
    function firstRow(folder: bool): int {
        for (let i = 0; i < rows.count; ++i) {
            if ((rowAt(i).kind === "folder") === folder)
                return i;
        }
        return -1;
    }

    function initTestCase() {
        verify(Seams.library(11, 5, 2, 1, 2));
        tryVerify(() => LibraryModel.count === 3 && !LibraryModel.loading, 10000);
    }

    // Every test starts at the root of the Files view, unfiltered, newest first, nothing selected.
    function init() {
        LibraryModel.view = "files";
        LibraryModel.openFolder("");
        LibraryModel.filter = "all";
        LibraryModel.sortKey = "modified";
        LibraryModel.descending = true;
        LibraryModel.clearSelection();
        LibraryModel.zoomReset();
        openSpy.clear();
        tryCompare(LibraryModel, "count", 3, 10000);
        tryCompare(rows, "count", 3, 10000);
    }

    function test_counts_are_live() {
        compare(LibraryModel.countNotebooks, 2);
        compare(LibraryModel.countPdf, 0);
        compare(LibraryModel.countEpub, 0);
        compare(LibraryModel.countFolders, 1);
        compare(LibraryModel.countAll, LibraryModel.count);
        compare(LibraryModel.emptyReason, "");
        LibraryModel.openFolder(rowAt(firstRow(true)).docId);
        tryCompare(LibraryModel, "countAll", 4, 10000);
        compare(LibraryModel.countNotebooks, 1);
        compare(LibraryModel.countPdf, 1);
        compare(LibraryModel.countEpub, 1);
        compare(LibraryModel.countFolders, 1);
        compare(LibraryModel.count, 4);
        compare(LibraryModel.breadcrumb.length, 1);
        compare(LibraryModel.breadcrumbIds.length, 1);
        compare(LibraryModel.folderId, LibraryModel.breadcrumbIds[0]);
        LibraryModel.back();
        tryCompare(LibraryModel, "count", 3, 10000);
        compare(LibraryModel.folderId, "");
        compare(LibraryModel.breadcrumb.length, 0);
    }

    function test_filter_and_reset() {
        LibraryModel.filter = "notebooks";
        tryCompare(LibraryModel, "count", 2, 10000);
        compare(LibraryModel.countAll, 3, "the counts ignore the filter");
        LibraryModel.filter = "folders";
        tryCompare(LibraryModel, "count", 1, 10000);
        LibraryModel.filter = "pdf";
        tryCompare(LibraryModel, "count", 0, 10000);
        compare(LibraryModel.emptyReason, "noFilterMatches");
        LibraryModel.filter = "nonsense";
        compare(LibraryModel.filter, "pdf", "an unknown filter is ignored");
        LibraryModel.filter = "all";
        tryCompare(LibraryModel, "count", 3, 10000);
        compare(LibraryModel.emptyReason, "");
    }

    function test_sort_persists_per_view() {
        LibraryModel.sortKey = "name";
        LibraryModel.view = "trash";
        compare(LibraryModel.sortKey, "removed");
        LibraryModel.view = "files";
        compare(LibraryModel.sortKey, "name");
        LibraryModel.sortKey = "removed";
        compare(LibraryModel.sortKey, "name", "removed sorts the trash only");
    }

    function test_selection() {
        LibraryModel.select(0, "replace");
        LibraryModel.select(2, "range");
        compare(LibraryModel.selectionCount, 3);
        compare(LibraryModel.selectionSummary().length, 3);
        verify(rowAt(1).selected, "the delegates see the selected role");
        LibraryModel.select(1, "toggle");
        compare(LibraryModel.selectionCount, 2);
        verify(!rowAt(1).selected);
        LibraryModel.clearSelection();
        compare(LibraryModel.selectionCount, 0);
        verify(!rowAt(0).selected);
    }

    function test_activate_a_document_emits_open_document() {
        const row = firstRow(false);
        verify(row >= 0, "the root holds a document");
        LibraryModel.activate(row);
        compare(openSpy.count, 1);
        const id = openSpy.signalArguments[0][0];
        verify(new RegExp(testCase.uuidPattern).test(id), id);
        compare(id, rowAt(row).docId);
        LibraryModel.activate(firstRow(true));
        compare(openSpy.count, 1, "a folder opens, it is not a document");
        tryCompare(LibraryModel, "count", 4, 10000);
        verify(LibraryModel.folderId !== "");
    }

    function test_grid_zoom_steps_and_clamps() {
        LibraryModel.zoomIn();
        compare(LibraryModel.gridZoom, 1.1);
        LibraryModel.zoomReset();
        compare(LibraryModel.gridZoom, 1.0);
        for (let i = 0; i < 20; ++i)
            LibraryModel.zoomOut();
        compare(LibraryModel.gridZoom, 0.5);
        LibraryModel.gridZoom = 7;
        compare(LibraryModel.gridZoom, 2.0);
    }

    function test_thumb_source_uses_the_grammar() {
        const document = firstRow(false);
        verify(document >= 0, "the seam library has 8 documents");
        const source = rowAt(document).thumbSource;
        verify(source.indexOf("image://thumb/") === 0, source);
        verify(/\/cover\/256(\/[0-9]+)?$/.test(source), source);
        const folder = firstRow(true);
        verify(folder >= 0);
        compare(rowAt(folder).thumbSource, "");
    }

    function benchmark_filter_toggle() {
        LibraryModel.filter = "notebooks";
        LibraryModel.filter = "all";
        compare(LibraryModel.filter, "all");
    }
}
