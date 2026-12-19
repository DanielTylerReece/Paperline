// SPDX-License-Identifier: AGPL-3.0-or-later
import QtQuick
import QtTest
import Paperline
import Paperline.Style
import Paperline.Bridge

// The document window's parts with synthetic values (spec §4.4, §4.6.2, §4.9; the index rule "Scale"; Task E14).
TestCase {
    id: testCase
    name: "EditorParts"
    when: windowShown
    // TestCase is invisible by default; its children must be visible to receive mouse events and childAt().
    visible: true
    width: 1400
    height: 900

    property var made: []
    // A test rebound a shortcut: cleanup restores the defaults even when the test failed first.
    property bool rebound: false

    readonly property var tools: [
        {
            id: "select",
            icon: "mouse-pointer-2",
            label: "Select",
            keys: "V",
            reason: Gates.ink
        },
        {
            id: "text",
            icon: "type",
            label: "Text",
            keys: "T",
            reason: Gates.text
        },
        {
            id: "draw",
            icon: "pen-line",
            label: "Draw",
            keys: "P",
            reason: Gates.ink
        },
        {
            id: "eraser",
            icon: "eraser",
            label: "Eraser",
            keys: "E",
            reason: Gates.ink
        },
        {
            id: "areaErase",
            icon: "pl-area-erase",
            label: "Area erase",
            keys: "Shift+E",
            reason: Gates.ink
        },
        {
            id: "image",
            icon: "image",
            label: "Insert image",
            keys: "Ctrl+Shift+I",
            reason: Gates.images
        }
    ]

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

    // No assertion here: it also runs after every benchmark.
    function cleanup() {
        for (const object of testCase.made) {
            if (object)
                object.destroy();
        }
        testCase.made = [];
        if (testCase.rebound) {
            SettingsModel.resetShortcuts();
            testCase.rebound = false;
        }
        wait(0);
    }

    function test_filmstrip_virtualises_a_2400_page_document() {
        const strip = make("Filmstrip", {
            width: 1000,
            pageCount: 2400,
            currentPage: 0,
            thumbSource: page => "",
            pageKind: "note",
            templateName: ""
        });
        const list = findChild(strip, "strip");
        compare(list.count, 2400);
        verify(list.contentItem.children.length < 80, "only visible thumbnails exist: " + list.contentItem.children.length);
        strip.currentPage = 2399;
        tryVerify(() => list.itemAtIndex(2399) !== null && list.itemAtIndex(2399).current, 2000);
        verify(list.contentItem.children.length < 80);
        for (const id of ["add", "duplicate", "earlier", "later", "delete"]) {
            const action = findChild(strip, "pageAction-" + id);
            verify(!action.enabled, id);
            compare(action.disabledReason, Gates.pages, id);
        }
        verify(!findChild(strip, "templateSelect").enabled);
        compare(findChild(strip, "templateSelect").disabledReason, Gates.pages);
        compare(findChild(strip, "templateSelect").text, "Template: Blank");
        const spy = createTemporaryObject(spyComponent, testCase, {
            target: strip,
            signalName: "pageRequested"
        });
        mouseClick(list.itemAtIndex(2399));
        compare(spy.signalArguments[0][0], 2399);
    }

    function test_filmstrip_selection_exports_pages() {
        const strip = make("Filmstrip", {
            width: 1000,
            pageCount: 12,
            currentPage: 0,
            thumbSource: page => "",
            pageKind: "pdf",
            templateName: "",
            exportAvailable: true
        });
        const list = findChild(strip, "strip");
        mouseClick(list.itemAtIndex(1), 10, 10, Qt.LeftButton, Qt.ControlModifier);
        mouseClick(list.itemAtIndex(3), 10, 10, Qt.LeftButton, Qt.ShiftModifier);
        compare(strip.selectedPages, [1, 2, 3]);
        compare(findChild(strip, "templateSelect").text, "Template: PDF page");
        const spy = createTemporaryObject(spyComponent, testCase, {
            target: strip,
            signalName: "exportPagesRequested"
        });
        mouseClick(list.itemAtIndex(2), 10, 10, Qt.RightButton);
        const menu = findChild(strip, "pageMenu");
        tryCompare(menu, "opened", true);
        const exportIndex = menu.items.findIndex(i => i.action === "export");
        verify(menu.items[exportIndex].enabled);
        for (const item of menu.items.filter(i => i.action !== "export"))
            verify(!item.enabled, item.action);
        compare(menu.note, Gates.pages);
        menu.triggered(exportIndex);
        compare(spy.signalArguments[0][0], [1, 2, 3]);
        menu.close();
        // A plain click clears the selection; a right click outside it selects that page alone.
        mouseClick(list.itemAtIndex(5));
        compare(strip.selectedPages, []);
        mouseClick(list.itemAtIndex(4), 10, 10, Qt.RightButton);
        tryCompare(menu, "opened", true);
        compare(strip.selectedPages, [4]);
        menu.close();
    }

    // Until E15 connects the export dialog, Export pages says why it waits (never a hollow control).
    function test_filmstrip_export_waits_for_the_export_dialog() {
        const strip = make("Filmstrip", {
            width: 1000,
            pageCount: 3,
            currentPage: 0,
            thumbSource: page => ""
        });
        const list = findChild(strip, "strip");
        mouseClick(list.itemAtIndex(1), 10, 10, Qt.RightButton);
        const menu = findChild(strip, "pageMenu");
        tryCompare(menu, "opened", true);
        const exportItem = menu.items.find(i => i.action === "export");
        verify(!exportItem.enabled);
        compare(exportItem.reason, Gates.exportUnavailable);
        compare(Gates.exportUnavailable, "Export is not available yet.");
        menu.close();
    }

    // A narrow strip keeps its thumbnails: the page operations and the template select move into one menu, still
    // present and disabled with the pages class.
    function test_filmstrip_compact() {
        const strip = make("Filmstrip", {
            width: 560,
            pageCount: 40,
            currentPage: 0,
            thumbSource: page => "",
            pageKind: "note",
            templateName: "0b4bd1d6-5f2b-4b6b-9b1f-7d1c2b3a4e5f:p"
        });
        verify(strip.compact);
        const list = findChild(strip, "strip");
        verify(list.width >= 5 * 58, "five thumbnails fit: " + list.width);
        verify(!findChild(strip, "templateSelect").visible);
        verify(!findChild(strip, "pageAction-add").visible);
        const operations = findChild(strip, "pageOperations");
        verify(operations.visible && operations.enabled);
        compare(operations.iconName, "list", "not the Add page icon");
        verify(operations.iconName !== findChild(strip, "pageAction-add").iconName);
        compare(operations.Accessible.name, "Page actions");
        mouseClick(operations);
        const menu = findChild(strip, "pageOperationsMenu");
        tryCompare(menu, "opened", true);
        compare(menu.items.map(i => i.text), ["Add page after", "Duplicate page", "Move page earlier", "Move page later", "Delete page", "Template: Methods template"]);
        verify(menu.items.every(i => i.enabled === false));
        compare(menu.note, Gates.pages);
        menu.close();
        strip.width = 1000;
        verify(!strip.compact);
        verify(findChild(strip, "templateSelect").visible);
        verify(!operations.visible);
    }

    function test_filmstrip_keyboard() {
        const strip = make("Filmstrip", {
            width: 1000,
            pageCount: 12,
            currentPage: 4,
            thumbSource: page => ""
        });
        const list = findChild(strip, "strip");
        const spy = createTemporaryObject(spyComponent, testCase, {
            target: strip,
            signalName: "pageRequested"
        });
        list.forceActiveFocus(Qt.TabFocusReason);
        keyClick(Qt.Key_Right);
        compare(spy.signalArguments[0][0], 5);
        keyClick(Qt.Key_Left);
        compare(spy.signalArguments[1][0], 3);
        keyClick(Qt.Key_End);
        compare(spy.signalArguments[2][0], 11);
        keyClick(Qt.Key_Home);
        compare(spy.signalArguments[3][0], 0);
        keyClick(Qt.Key_Menu);
        tryCompare(findChild(strip, "pageMenu"), "opened", true);
        compare(strip.selectedPages, [4]);
        findChild(strip, "pageMenu").close();
    }

    function test_page_overview_virtualises_and_zooms() {
        const overview = make("PageOverview", {
            width: 900,
            height: 700,
            pageCount: 2400,
            currentPage: 5,
            thumbSource: page => ""
        });
        const grid = findChild(overview, "overviewGrid");
        compare(grid.count, 2400);
        verify(grid.contentItem.children.length < 200, "only visible cells exist: " + grid.contentItem.children.length);
        const before = grid.cellWidth;
        mouseClick(findChild(overview, "overviewZoomIn"));
        verify(grid.cellWidth > before);
        for (let i = 0; i < 10; ++i)
            mouseClick(findChild(overview, "overviewZoomIn"));
        compare(overview.cellSize, 256);
        verify(!findChild(overview, "overviewZoomIn").enabled);
        for (let i = 0; i < 10; ++i)
            mouseClick(findChild(overview, "overviewZoomOut"));
        compare(overview.cellSize, 96);
        verify(!findChild(overview, "overviewZoomOut").enabled);
        overview.currentPage = 2399;
        tryVerify(() => grid.itemAtIndex(2399) !== null, 2000);
        verify(grid.contentItem.children.length < 200);
        const pages = createTemporaryObject(spyComponent, testCase, {
            target: overview,
            signalName: "pageRequested"
        });
        mouseClick(grid.itemAtIndex(2399));
        compare(pages.signalArguments[0][0], 2399);
        const closed = createTemporaryObject(spyComponent, testCase, {
            target: overview,
            signalName: "closeRequested"
        });
        mouseClick(findChild(overview, "overviewClose"));
        compare(closed.count, 1);
    }

    // A closed overview (the window keeps one for every document) makes no cells and loads no thumbnail; it fills in
    // when it opens, at the current page (E14 review M1).
    function test_page_overview_closed_makes_no_cells() {
        const overview = make("PageOverview", {
            width: 900,
            height: 700,
            visible: false,
            pageCount: 2400,
            currentPage: 0,
            thumbSource: page => ""
        });
        const grid = findChild(overview, "overviewGrid");
        waitForRendering(testCase);
        compare(grid.count, 0);
        compare(testCase.cells(grid), 0, "no cell while closed");
        overview.currentPage = 1800;
        waitForRendering(testCase);
        compare(testCase.cells(grid), 0, "a page change makes none either");
        compare(grid.contentY, 0, "and moves nothing");
        overview.visible = true;
        tryCompare(grid, "count", 2400);
        tryVerify(() => grid.itemAtIndex(1800) !== null, 2000);
        verify(testCase.cells(grid) > 0 && testCase.cells(grid) < 200);
        overview.visible = false;
        tryCompare(grid, "count", 0);
    }

    // The overview's keys are its own while a window shortcut (the find bar's next/previous/close) uses the same ones
    // (E14 review I1).
    function test_page_overview_keys_win_over_window_shortcuts() {
        const overview = make("PageOverview", {
            width: 900,
            height: 700,
            pageCount: 12,
            currentPage: 3,
            thumbSource: page => ""
        });
        const shortcuts = createTemporaryObject(windowShortcuts, testCase);
        const pages = createTemporaryObject(spyComponent, testCase, {
            target: overview,
            signalName: "pageRequested"
        });
        const closed = createTemporaryObject(spyComponent, testCase, {
            target: overview,
            signalName: "closeRequested"
        });
        overview.focusGrid();
        keyClick(Qt.Key_Right);
        keyClick(Qt.Key_Return);
        compare(pages.signalArguments[0][0], 4, "Return opens the page");
        keyClick(Qt.Key_Escape);
        compare(closed.count, 1, "Esc closes the overview");
        compare(shortcuts.fired, 0, "no window shortcut took either key");
    }

    function test_header_lock_horizontal_scrolling() {
        const header = make("EditorHeader", {
            width: 1200,
            title: "Synthetic PDF",
            pageCount: 3,
            panLock: false
        });
        const spy = createTemporaryObject(spyComponent, testCase, {
            target: header,
            signalName: "panLockToggled"
        });
        mouseClick(findChild(header, "fitButton"));
        const menu = findChild(header, "fitMenu");
        tryCompare(menu, "opened", true);
        const at = menu.items.findIndex(i => i.mode === "panLock");
        verify(at >= 0, "the Fit menu holds the lock");
        compare(menu.items[at].text, "Lock horizontal scrolling");
        compare(menu.items[at].checked, false);
        // A checkable entry whose whole label shows.
        const row = findChild(menu.contentItem, "menuRow" + at);
        compare(row.Accessible.checkable, true);
        waitForRendering(row);
        verify(!row.contentItem.children[1].truncated, "the label fits the menu");
        menu.triggered(at);
        compare(spy.signalArguments[0][0], true);
        header.panLock = true;
        compare(menu.items[at].checked, true);
        menu.triggered(at);
        compare(spy.signalArguments[1][0], false);
        // The Fit entries still fit.
        const fit = createTemporaryObject(spyComponent, testCase, {
            target: header,
            signalName: "fitRequested"
        });
        menu.triggered(menu.items.findIndex(i => i.mode === "width"));
        compare(fit.signalArguments[0][0], "width");
        compare(spy.count, 2);
        menu.close();
    }

    // A document written by newer tablet software: every edit control of the inspector says so, as the tools do
    // (VIEW-12; E14 review M3).
    function test_inspector_says_newer_format() {
        const inspector = make("EditorInspector", {
            width: 300,
            height: 800,
            newerFormat: true,
            layers: [
                {
                    kind: "layer",
                    name: "Layer 1",
                    visible: true,
                    toggleable: false,
                    count: 0
                }
            ],
            pageInfo: {
                number: "1",
                pageId: "abcdef12-0000-4000-8000-000000000001",
                kind: "note",
                template: "Blank",
                size: "1404 × 1872",
                sizeMm: "157.8 × 210.4 mm",
                tags: ""
            },
            docInfo: {},
            details: {},
            serverLabel: "",
            templateHidden: false,
            pdfPage: true
        });
        waitForRendering(inspector);
        for (const name of ["geometry-X", "geometry-O", "arrange-0", "styleSelect", "bold", "italic", "addLayer", "layerEye0", "templateSelect", "duplicatePage", "deletePage"])
            compare(findChild(inspector, name).disabledReason, Gates.newerPage, name);
        inspector.newerFormat = false;
        compare(findChild(inspector, "styleSelect").disabledReason, Gates.pdfText, "the PDF page's own rule");
        compare(findChild(inspector, "geometry-X").disabledReason, Gates.ink);
        compare(findChild(inspector, "addLayer").disabledReason, Gates.layers);
        compare(findChild(inspector, "duplicatePage").disabledReason, Gates.pages);
    }

    // One label for a page's template, shared by the filmstrip and the Page tab (E14 review M4).
    function test_template_label() {
        compare(Gates.templateLabel(""), "Blank");
        compare(Gates.templateLabel("0b4bd1d6-5f2b-4b6b-9b1f-7d1c2b3a4e5f:p"), "Methods template");
        compare(Gates.templateLabel("P Lines medium"), "P Lines medium");
        compare(Gates.templateLabel("0B4BD1D6-5F2B-4B6B-9B1F-7D1C2B3A4E5F:p"), "0B4BD1D6-5F2B-4B6B-9B1F-7D1C2B3A4E5F:p", "only the lower-case UUID form");
    }

    function test_page_overview_selection_exports_pages() {
        const overview = make("PageOverview", {
            width: 900,
            height: 700,
            pageCount: 12,
            currentPage: 0,
            thumbSource: page => "",
            exportAvailable: true
        });
        const grid = findChild(overview, "overviewGrid");
        mouseClick(grid.itemAtIndex(2), 10, 10, Qt.LeftButton, Qt.ControlModifier);
        mouseClick(grid.itemAtIndex(4), 10, 10, Qt.LeftButton, Qt.ShiftModifier);
        compare(overview.selectedPages, [2, 3, 4]);
        mouseClick(grid.itemAtIndex(3), 10, 10, Qt.LeftButton, Qt.ControlModifier);
        compare(overview.selectedPages, [2, 4]);
        const spy = createTemporaryObject(spyComponent, testCase, {
            target: overview,
            signalName: "exportPagesRequested"
        });
        mouseClick(grid.itemAtIndex(4), 10, 10, Qt.RightButton);
        const menu = findChild(overview, "pageMenu");
        tryCompare(menu, "opened", true);
        menu.triggered(menu.items.findIndex(i => i.action === "export"));
        compare(spy.signalArguments[0][0], [2, 4]);
        menu.close();
    }

    function test_layers_section_rows() {
        const layers = make("LayersSection", {
            width: 280,
            layers: [
                {
                    kind: "layer",
                    name: "Layer 1",
                    visible: true,
                    toggleable: false,
                    count: 0
                },
                {
                    kind: "text",
                    name: "",
                    visible: true,
                    toggleable: true,
                    count: 0
                },
                {
                    kind: "template",
                    name: "",
                    visible: false,
                    toggleable: true,
                    count: 0
                },
                {
                    kind: "pdf",
                    name: "",
                    visible: true,
                    toggleable: false,
                    count: 0
                },
                {
                    kind: "more",
                    name: "",
                    visible: true,
                    toggleable: false,
                    count: 3
                }
            ]
        });
        compare(findChild(layers, "layerName0").text, "Layer 1");
        compare(findChild(layers, "layerName0").textFormat, Text.PlainText);
        compare(findChild(layers, "layerName1").text, "Typed text");
        compare(findChild(layers, "layerName2").text, "Template");
        compare(findChild(layers, "layerName3").text, "PDF page");
        compare(findChild(layers, "layerName4").text, Gates.moreLayers(3));
        verify(findChild(layers, "layerEye4") === null, "the more-layers cue has no eye");
        const realEye = findChild(layers, "layerEye0");
        verify(!realEye.enabled);
        compare(realEye.disabledReason, Gates.layers);
        const pdfLock = findChild(layers, "layerEye3");
        verify(!pdfLock.enabled);
        compare(pdfLock.iconName, "lock");
        compare(pdfLock.disabledReason, "The PDF page cannot be hidden in this version");
        compare(findChild(layers, "layerEye2").iconName, "eye-off");
        compare(findChild(layers, "layerEye2").toolTipText, "Show Template");
        compare(findChild(layers, "layerEye1").toolTipText, "Hide Typed text");
        const spy = createTemporaryObject(spyComponent, testCase, {
            target: layers,
            signalName: "layerToggled"
        });
        mouseClick(findChild(layers, "layerEye1"));
        compare(spy.signalArguments[0][0], 1);
        compare(spy.signalArguments[0][1], false);
        mouseClick(findChild(layers, "layerEye2"));
        compare(spy.signalArguments[1][0], 2);
        compare(spy.signalArguments[1][1], true);
        const add = findChild(layers, "addLayer");
        verify(!add.enabled);
        compare(add.disabledReason, Gates.layers);
        // A layer name from the file is shown as it is, never as rich text.
        layers.layers = [
            {
                kind: "layer",
                name: "<b>x</b>",
                visible: true,
                toggleable: false,
                count: 0
            }
        ];
        compare(findChild(layers, "layerName0").text, "<b>x</b>");
        compare(findChild(layers, "layerName0").textFormat, Text.PlainText);
    }

    function test_page_tab_rows() {
        const tab = make("PageTab", {
            width: 280,
            templateHidden: false,
            pageInfo: {
                number: "3",
                pageId: "abcdef12-0000-4000-8000-000000000003",
                kind: "note",
                template: "P Lines medium",
                templateHidden: "false",
                size: "1404 × 1872",
                sizeMm: "157.8 × 210.4 mm",
                tags: "draft, review"
            }
        });
        compare(findChild(tab, "pageNumber").text, "3 · abcdef12");
        compare(findChild(tab, "paperSize").text, "1404 × 1872 · 157.8 × 210.4 mm");
        verify(!findChild(tab, "templateSelect").enabled);
        compare(findChild(tab, "templateSelect").disabledReason, Gates.pages);
        compare(findChild(tab, "templateSelect").text, "P Lines medium");
        compare(findChild(tab, "transcription").text, "Not transcribed");
        compare(findChild(tab, "pageTag0").text, "draft");
        compare(findChild(tab, "pageTag1").text, "review");
        for (const id of ["duplicatePage", "deletePage"]) {
            verify(!findChild(tab, id).enabled, id);
            compare(findChild(tab, id).disabledReason, Gates.pages, id);
        }
        const spy = createTemporaryObject(spyComponent, testCase, {
            target: tab,
            signalName: "templateToggled"
        });
        verify(findChild(tab, "showTemplate").visible);
        mouseClick(findChild(tab, "showTemplate"));
        compare(spy.signalArguments[0][0], true);
        // Until E15 connects the export dialog, Export page says why it waits.
        verify(!findChild(tab, "exportPage").enabled);
        compare(findChild(tab, "exportPage").disabledReason, Gates.exportUnavailable);
        tab.exportAvailable = true;
        verify(findChild(tab, "exportPage").enabled);
        const exported = createTemporaryObject(spyComponent, testCase, {
            target: tab,
            signalName: "exportPageRequested"
        });
        mouseClick(findChild(tab, "exportPage"));
        compare(exported.count, 1);
        // A PDF page: "PDF page", and no template to show or hide.
        tab.pageInfo = {
            number: "1",
            pageId: "abcdef12-0000-4000-8000-000000000001",
            kind: "pdf",
            pdfPage: "1",
            template: "",
            size: "1922 × 2487",
            sizeMm: "216.0 × 279.5 mm",
            tags: ""
        };
        compare(findChild(tab, "templateSelect").text, "PDF page");
        verify(!findChild(tab, "showTemplate").visible);
        // A note page without a template.
        tab.pageInfo = Object.assign({}, tab.pageInfo, {
            kind: "note",
            template: ""
        });
        compare(findChild(tab, "templateSelect").text, "Blank");
        verify(!findChild(tab, "showTemplate").visible);
    }

    function test_info_tab_and_the_approximate_layout_note() {
        const info = make("InfoTab", {
            width: 280,
            serverLabel: "Synthetic server",
            details: {
                location: "Projects",
                pinned: true,
                inTrash: false
            },
            docInfo: {
                name: "Synthetic notebook",
                type: "Notebook",
                pages: "4",
                sizeBytes: "4096",
                created: "0",
                modified: "0",
                lastOpened: "0",
                tags: "",
                approximateTextLayout: "true",
                formatNote: "",
                archived: "false",
                formatVersion: "2",
                title: "",
                authors: ""
            }
        });
        compare(findChild(info, "kind").text, "Notebook");
        compare(findChild(info, "pages").text, "4");
        compare(findChild(info, "size").text, Gates.dataSize(4096));
        compare(findChild(info, "location").text, "Library / Projects");
        compare(findChild(info, "favourite").text, "Yes");
        compare(findChild(info, "syncState").text, "Read-only · no pending changes");
        compare(findChild(info, "server").text, "Synthetic server");
        compare(findChild(info, "formatVersion").text, "2");
        verify(!findChild(info, "epubTitle").visible);
        verify(!findChild(info, "newerFormat").visible);
        verify(findChild(info, "approximateNote").visible);
        info.docInfo = Object.assign({}, info.docInfo, {
            approximateTextLayout: "false"
        });
        verify(!findChild(info, "approximateNote").visible);
        // An EPUB names its title and authors; a document by newer tablet software says so (VIEW-12).
        info.docInfo = Object.assign({}, info.docInfo, {
            type: "EPUB",
            title: "Synthetic Book",
            authors: "A. Writer, B. Writer",
            formatNote: "newerFormat"
        });
        compare(findChild(info, "kind").text, "EPUB");
        verify(findChild(info, "epubTitle").visible);
        compare(findChild(info, "epubTitle").text, "Synthetic Book");
        compare(findChild(info, "epubAuthors").text, "A. Writer, B. Writer");
        verify(findChild(info, "newerFormat").visible);
        compare(findChild(info, "newerFormat").text, Gates.session("newerFormat"));
        info.details = {
            location: "",
            pinned: false,
            inTrash: false
        };
        compare(findChild(info, "location").text, "Library");
        compare(findChild(info, "favourite").text, "No");
        info.details = {
            location: "",
            pinned: false,
            inTrash: true
        };
        compare(findChild(info, "location").text, "Trash");
        // Outside strings are plain text.
        for (const name of ["kind", "location", "server", "epubTitle", "epubAuthors", "tags", "formatVersion"])
            compare(findChild(info, name).textFormat, Text.PlainText, name);
    }

    function test_find_bar_counts_scanning_and_keys() {
        const bar = make("FindBar", {
            width: 900,
            findCount: 4,
            findIndex: 2,
            scanning: ""
        });
        compare(findChild(bar, "findCount").text, "2 of 4");
        verify(!findChild(bar, "findTruncated").visible);
        bar.truncated = true;
        compare(findChild(bar, "findTruncated").text, "More matches than shown");
        verify(findChild(bar, "findTruncated").visible);
        bar.truncated = false;
        bar.scanning = "Searching page 3 of 10";
        verify(findChild(bar, "findScanning").visible);
        const field = findChild(bar, "findField");
        field.forceActiveFocus();
        const next = createTemporaryObject(spyComponent, testCase, {
            target: bar,
            signalName: "next"
        });
        const previous = createTemporaryObject(spyComponent, testCase, {
            target: bar,
            signalName: "previous"
        });
        const closed = createTemporaryObject(spyComponent, testCase, {
            target: bar,
            signalName: "closed"
        });
        keyClick(Qt.Key_Return);
        compare(next.count, 1);
        keyClick(Qt.Key_Return, Qt.ShiftModifier);
        compare(previous.count, 1);
        bar.findCount = 0;
        bar.scanning = "";
        field.text = "nothing";
        compare(findChild(bar, "findCount").text, "", "nothing is said while the query waits to be searched");
        tryCompare(findChild(bar, "findCount"), "text", "No matches", 2000);
        keyClick(Qt.Key_Escape);
        compare(closed.count, 1);
        // The key texts are the registry's (rebindable, SET-07), and follow a rebinding.
        compare(findChild(bar, "findNext").shortcutText, SettingsModel.shortcut("find-next"));
        compare(findChild(bar, "findPrevious").shortcutText, SettingsModel.shortcut("find-prev"));
        testCase.rebound = true;
        compare(SettingsModel.setShortcut("find-next", "F3"), "");
        compare(findChild(bar, "findNext").shortcutText, "F3");
        keyClick(Qt.Key_F3);
        compare(next.count, 2);
        keyClick(Qt.Key_Return);
        compare(next.count, 2, "Return no longer goes to the next hit");
        SettingsModel.resetShortcuts();
        // Hidden, the bar's keys do nothing.
        bar.visible = false;
        keyClick(Qt.Key_Return);
        compare(next.count, 2);
    }

    function test_find_bar_debounces_search() {
        const bar = make("FindBar", {
            width: 900,
            findCount: 0,
            findIndex: 0,
            scanning: ""
        });
        const spy = createTemporaryObject(spyComponent, testCase, {
            target: bar,
            signalName: "search"
        });
        const field = findChild(bar, "findField");
        field.text = "Pap";
        field.text = "Paperline";
        tryCompare(spy, "count", 1, 2000);
        compare(spy.signalArguments[0][0], "Paperline");
        compare(spy.signalArguments[0][1], false);
        mouseClick(findChild(bar, "pageOnly"));
        tryCompare(spy, "count", 2, 2000);
        compare(spy.signalArguments[1][1], true);
        verify(bar.pageOnly);
        compare(bar.query, "Paperline");
    }

    function test_password_sheet_clears_its_field_and_reports_rejection() {
        const sheet = make("PasswordSheet", {
            documentTitle: "Synthetic protected PDF",
            rejected: false
        });
        sheet.open();
        tryCompare(sheet, "opened", true);
        compare(findChild(sheet, "passwordPrompt").text, "Enter password to open Synthetic protected PDF");
        compare(findChild(sheet, "passwordPrompt").textFormat, Text.PlainText);
        verify(!findChild(sheet, "passwordError").visible);
        const spy = createTemporaryObject(spyComponent, testCase, {
            target: sheet,
            signalName: "submitted"
        });
        const field = findChild(sheet, "passwordField");
        compare(field.echoMode, TextInput.Password);
        // An empty password is not submitted.
        mouseClick(findChild(sheet, "openButton"));
        compare(spy.count, 0);
        field.text = "open-sesame";
        mouseClick(findChild(sheet, "openButton"));
        compare(spy.signalArguments[0][0], "open-sesame");
        compare(field.text, "");
        sheet.rejected = true;
        verify(findChild(sheet, "passwordError").visible);
        compare(findChild(sheet, "passwordError").text, Gates.session("passwordRejected"));
        // Escape does not dismiss it (a protected PDF shows nothing without its password); Cancel does.
        field.forceActiveFocus();
        keyClick(Qt.Key_Escape);
        verify(sheet.opened);
        const cancelled = createTemporaryObject(spyComponent, testCase, {
            target: sheet,
            signalName: "cancelled"
        });
        mouseClick(findChild(sheet, "cancelButton"));
        compare(cancelled.count, 1);
        tryCompare(sheet, "opened", false);
    }

    function test_link_preview_for_pages_and_urls() {
        const preview = make("LinkPreview", {
            target: "page:5",
            anchorRect: Qt.rect(100, 100, 40, 12)
        });
        compare(findChild(preview, "linkText").text, "Go to page 5");
        verify(!findChild(preview, "linkHint").visible);
        // Under the link.
        verify(preview.y >= 112);
        preview.target = "https://example.org/notes";
        compare(findChild(preview, "linkText").text, "https://example.org/notes");
        compare(findChild(preview, "linkText").textFormat, Text.PlainText);
        verify(findChild(preview, "linkHint").visible);
        compare(findChild(preview, "linkHint").text, "Opens in your browser");
        // Near the bottom of its parent: above the link.
        preview.anchorRect = Qt.rect(100, testCase.height - 20, 40, 12);
        verify(preview.y + preview.height <= testCase.height - 20);
        preview.target = "";
        verify(!preview.visible);
    }

    function test_tray_and_rail_show_every_tool_disabled_with_its_class() {
        const tray = make("ToolTray", {
            height: 800,
            tools: testCase.tools,
            toolsReason: Gates.ink
        });
        for (const tool of testCase.tools) {
            const button = findChild(tray, "tool-" + tool.id);
            verify(!button.enabled, tool.id);
            compare(button.disabledReason, tool.reason, tool.id);
            compare(button.toolTipText, tool.label, tool.id);
        }
        for (const pen of ["ballpoint", "fineliner", "marker", "pencil", "mechanical", "highlighter", "calligraphy", "paintbrush", "shader"]) {
            verify(!findChild(tray, "pen-" + pen).enabled, pen);
            compare(findChild(tray, "pen-" + pen).disabledReason, Gates.ink, pen);
        }
        compare(findChild(tray, "pen-shader").text, "Shader");
        compare(findChild(tray, "pen-mechanical").Accessible.name, "Mechanical pencil");
        for (const swatch of Theme.penPalette) {
            verify(!findChild(tray, "swatch-" + swatch.id).enabled, swatch.id);
            compare(findChild(tray, "swatch-" + swatch.id).Accessible.name, swatch.name);
        }
        for (const width of ["fine", "medium", "thick", "pressure"])
            verify(!findChild(tray, "width-" + width).enabled, width);
        compare(findChild(tray, "currentTool").text, "Read-only");
        verify(!findChild(tray, "layout-snap").enabled);
        compare(findChild(tray, "layout-snap").disabledReason, Gates.ink);
        for (const id of ["grid", "guides", "rulers"]) {
            verify(!findChild(tray, "layout-" + id).enabled, id);
            compare(findChild(tray, "layout-" + id).disabledReason, Gates.layoutTools, id);
        }
        const collapse = createTemporaryObject(spyComponent, testCase, {
            target: tray,
            signalName: "collapseRequested"
        });
        mouseClick(findChild(tray, "collapseTray"));
        compare(collapse.count, 1);
        const rail = make("ToolRail", {
            height: 800,
            tools: testCase.tools,
            toolsReason: Gates.ink
        });
        for (const tool of testCase.tools) {
            verify(!findChild(rail, "tool-" + tool.id).enabled, tool.id);
            compare(findChild(rail, "tool-" + tool.id).disabledReason, tool.reason, tool.id);
        }
        verify(findChild(rail, "railSwatch") !== null);
        verify(!findChild(rail, "railSwatch").enabled);
        compare(findChild(rail, "railSwatch").Accessible.name, "Colour: Black");
        verify(!findChild(rail, "railWidth").enabled);
        compare(findChild(rail, "layout-grid").disabledReason, Gates.layoutTools);
        verify(findChild(rail, "expandTray").enabled);
        const expand = createTemporaryObject(spyComponent, testCase, {
            target: rail,
            signalName: "expandRequested"
        });
        mouseClick(findChild(rail, "expandTray"));
        compare(expand.count, 1);
    }

    function test_header_status_and_controls() {
        const header = make("EditorHeader", {
            width: 1200,
            title: "Synthetic notebook",
            parentName: "",
            currentPage: 2,
            pageCount: 12,
            zoomPercent: 100,
            fitMode: "page"
        });
        compare(findChild(header, "pageStatus").text, "Page 3 of 12 · Read-only");
        // Before the pages are known (downloading, a password, an error) there is no "Page 1 of 0" (E16 goldens).
        header.pageCount = 0;
        compare(findChild(header, "pageStatus").text, "Read-only");
        header.pageCount = 12;
        compare(findChild(header, "backButton").text, "Library");
        header.parentName = "Projects";
        compare(findChild(header, "backButton").text, "Projects");
        compare(findChild(header, "documentTitle").textFormat, Text.PlainText);
        compare(findChild(header, "zoomLabel").text, "100%");
        compare(findChild(header, "fitButton").text, "Fit page");
        header.fitMode = "width";
        compare(findChild(header, "fitButton").text, "Fit width");
        header.fitMode = "none";
        compare(findChild(header, "fitButton").text, "Fit page");
        for (const id of ["undo", "redo"]) {
            verify(!findChild(header, id).enabled);
            compare(findChild(header, id).disabledReason, Gates.history);
        }
        verify(!findChild(header, "transcribe").enabled);
        compare(findChild(header, "transcribe").disabledReason, Gates.transcription);
        // Until E15 connects the export dialog, Export says why it waits.
        verify(!findChild(header, "export").enabled);
        compare(findChild(header, "export").disabledReason, Gates.exportUnavailable);
        header.exportAvailable = true;
        const spy = createTemporaryObject(spyComponent, testCase, {
            target: header,
            signalName: "exportRequested"
        });
        mouseClick(findChild(header, "export"));
        compare(spy.count, 1);
        const zoomIn = createTemporaryObject(spyComponent, testCase, {
            target: header,
            signalName: "zoomInRequested"
        });
        const zoomOut = createTemporaryObject(spyComponent, testCase, {
            target: header,
            signalName: "zoomOutRequested"
        });
        const back = createTemporaryObject(spyComponent, testCase, {
            target: header,
            signalName: "backRequested"
        });
        mouseClick(findChild(header, "zoomIn"));
        mouseClick(findChild(header, "zoomOut"));
        mouseClick(findChild(header, "backButton"));
        compare([zoomIn.count, zoomOut.count, back.count], [1, 1, 1]);
        const fit = createTemporaryObject(spyComponent, testCase, {
            target: header,
            signalName: "fitRequested"
        });
        mouseClick(findChild(header, "fitButton"));
        const menu = findChild(header, "fitMenu");
        tryCompare(menu, "opened", true);
        menu.triggered(2);
        compare(fit.signalArguments[0][0], "height");
    }

    // At the minimum window width the header's three groups do not overlap and the page status stays whole.
    function test_header_fits_the_minimum_window() {
        const header = make("EditorHeader", {
            width: Theme.minWindowWidth,
            title: "A synthetic notebook with a long title that has to be cut",
            parentName: "A folder with a long name",
            currentPage: 1199,
            pageCount: 2400,
            zoomPercent: 800,
            fitMode: "height"
        });
        waitForRendering(header);
        const left = findChild(header, "headerLeft");
        const history = findChild(header, "headerHistory");
        const right = findChild(header, "headerRight");
        const status = findChild(header, "pageStatus");
        verify(left.x + left.width <= history.x + 0.5, "left " + (left.x + left.width) + " history " + history.x);
        verify(history.x + history.width <= right.x + 0.5, "history " + (history.x + history.width) + " right " + right.x);
        verify(right.x + right.width <= header.width + 0.5);
        const end = status.mapToItem(header, status.width, 0).x;
        const leftEnd = left.mapToItem(header, left.width, 0).x;
        verify(end <= leftEnd + 0.5, "the page status is not cut: " + end + " > " + leftEnd);
        compare(status.width, status.implicitWidth);
        // Fit and Transcribe page keep their words as tooltip and accessible name.
        compare(findChild(header, "fitButton").text, "");
        compare(findChild(header, "fitButton").Accessible.name, "Fit height");
        compare(findChild(header, "transcribe").Accessible.name, "Transcribe page");
        // At 1400 px the history group sits in the middle.
        header.width = 1400;
        waitForRendering(header);
        compare(findChild(header, "fitButton").text, "Fit height");
        const centre = history.mapToItem(header, history.width / 2, 0).x;
        verify(Math.abs(centre - header.width / 2) < 2, "centred: " + centre);
    }

    function test_inspector_tabs_and_disabled_design_controls() {
        const inspector = make("EditorInspector", {
            width: 300,
            height: 800,
            layers: [],
            pageInfo: {},
            docInfo: {},
            details: {},
            serverLabel: "",
            templateHidden: false,
            pdfPage: false
        });
        // Its layouts place the tabs in the first frame.
        waitForRendering(inspector);
        verify(findChild(inspector, "designTab").visible);
        compare(findChild(inspector, "selectionCaption").text, "Nothing selected");
        const names = {
            X: "X position, mm",
            Y: "Y position, mm",
            W: "Width, mm",
            H: "Height, mm",
            R: "Rotation",
            O: "Opacity"
        };
        for (const field of ["X", "Y", "W", "H", "R", "O"]) {
            const box = findChild(inspector, "geometry-" + field);
            verify(!box.enabled, field);
            compare(box.Accessible.name, names[field], field);
            compare(box.disabledReason, Gates.ink, field);
        }
        for (let i = 0; i < 8; ++i) {
            verify(!findChild(inspector, "arrange-" + i).enabled, i);
            compare(findChild(inspector, "arrange-" + i).disabledReason, Gates.ink, i);
        }
        compare(findChild(inspector, "arrange-0").toolTipText, "Align left edges");
        compare(findChild(inspector, "arrange-7").toolTipText, "Distribute vertically");
        verify(!findChild(inspector, "styleSelect").enabled);
        compare(findChild(inspector, "styleSelect").disabledReason, Gates.text);
        compare(findChild(inspector, "styleSelect").text, "Body");
        compare(findChild(inspector, "styleSelect").options.map(o => o.text), ["Title", "Subheading", "Subheading 2", "Body", "Bullets", "Numbered", "Checkboxes"]);
        compare(findChild(inspector, "textCaption").text, "No text selected");
        for (const id of ["bold", "italic"]) {
            verify(!findChild(inspector, id).enabled, id);
            compare(findChild(inspector, id).disabledReason, Gates.text, id);
        }
        verify(findChild(inspector, "layersSection") !== null);
        // StackLayout shows its current page in its next layout pass.
        mouseClick(findChild(findChild(inspector, "inspectorTabs"), "segment1"));
        tryVerify(() => findChild(inspector, "pageTab").visible);
        mouseClick(findChild(findChild(inspector, "inspectorTabs"), "segment2"));
        tryVerify(() => findChild(inspector, "infoTab").visible);
        verify(!findChild(inspector, "designTab").visible);
        const spy = createTemporaryObject(spyComponent, testCase, {
            target: inspector,
            signalName: "collapseRequested"
        });
        mouseClick(findChild(inspector, "collapseInspector"));
        compare(spy.count, 1);
    }

    function test_inspector_forwards_the_tabs_signals() {
        const inspector = make("EditorInspector", {
            width: 300,
            height: 800,
            layers: [
                {
                    kind: "text",
                    name: "",
                    visible: true,
                    toggleable: true,
                    count: 0
                }
            ],
            pageInfo: {
                number: "1",
                pageId: "abcdef12-0000-4000-8000-000000000001",
                kind: "note",
                template: "Blank",
                size: "1404 × 1872",
                sizeMm: "157.8 × 210.4 mm",
                tags: ""
            },
            docInfo: {},
            details: {},
            serverLabel: "",
            templateHidden: true,
            pdfPage: false,
            exportAvailable: true
        });
        const layerSpy = createTemporaryObject(spyComponent, testCase, {
            target: inspector,
            signalName: "layerToggled"
        });
        waitForRendering(inspector);
        mouseClick(findChild(inspector, "layerEye0"));
        compare(layerSpy.signalArguments[0][0], 0);
        compare(layerSpy.signalArguments[0][1], false);
        mouseClick(findChild(findChild(inspector, "inspectorTabs"), "segment1"));
        tryVerify(() => findChild(inspector, "pageTab").visible);
        const templateSpy = createTemporaryObject(spyComponent, testCase, {
            target: inspector,
            signalName: "templateToggled"
        });
        verify(!findChild(inspector, "showTemplate").checked, "the template is hidden");
        mouseClick(findChild(inspector, "showTemplate"));
        compare(templateSpy.signalArguments[0][0], false);
        const exportSpy = createTemporaryObject(spyComponent, testCase, {
            target: inspector,
            signalName: "exportPageRequested"
        });
        mouseClick(findChild(inspector, "exportPage"));
        compare(exportSpy.count, 1);
    }

    Component {
        id: spyComponent
        SignalSpy {}
    }

    // Window shortcuts on the overview's keys, as the find bar has while it shows.
    Component {
        id: windowShortcuts

        Item {
            id: host

            property int fired: 0

            Shortcut {
                sequences: ["Return", "Enter", "Esc"]
                onActivated: host.fired += 1
                onActivatedAmbiguously: host.fired += 1
            }
        }
    }

    // The delegates a view made (its content item's children with an index).
    function cells(view: var): int {
        let n = 0;
        for (const child of view.contentItem.children) {
            if (child.index !== undefined)
                n += 1;
        }
        return n;
    }

    function benchmark_EditorHeader_create() {
        const o = create("EditorHeader", {
            width: 1200,
            title: "A",
            pageCount: 1
        });
        if (o)
            o.destroy();
    }
    function benchmark_ToolTray_create() {
        const o = create("ToolTray", {
            height: 800,
            tools: testCase.tools,
            toolsReason: Gates.ink
        });
        if (o)
            o.destroy();
    }
    function benchmark_ToolRail_create() {
        const o = create("ToolRail", {
            height: 800,
            tools: testCase.tools,
            toolsReason: Gates.ink
        });
        if (o)
            o.destroy();
    }
    function benchmark_Filmstrip_scroll_2400() {
        const strip = create("Filmstrip", {
            width: 1000,
            pageCount: 2400,
            currentPage: 0,
            thumbSource: page => ""
        });
        // Nothing here may throw (G28): an assignment to a missing property would.
        if (strip && "currentPage" in strip) {
            strip.currentPage = 2399;
            strip.currentPage = 0;
        }
        if (strip)
            strip.destroy();
    }
    function benchmark_PageOverview_create() {
        const o = create("PageOverview", {
            width: 900,
            height: 700,
            pageCount: 2400,
            thumbSource: page => ""
        });
        if (o)
            o.destroy();
    }
    function benchmark_EditorInspector_create() {
        const o = create("EditorInspector", {
            width: 300,
            height: 800
        });
        if (o)
            o.destroy();
    }
    function benchmark_LayersSection_create() {
        const o = create("LayersSection", {
            width: 280,
            layers: [
                {
                    kind: "layer",
                    name: "Layer 1",
                    visible: true,
                    toggleable: false,
                    count: 0
                }
            ]
        });
        if (o)
            o.destroy();
    }
    function benchmark_PageTab_create() {
        const o = create("PageTab", {
            width: 280,
            pageInfo: {}
        });
        if (o)
            o.destroy();
    }
    function benchmark_InfoTab_create() {
        const o = create("InfoTab", {
            width: 280,
            docInfo: {},
            details: {}
        });
        if (o)
            o.destroy();
    }
    function benchmark_FindBar_create() {
        const o = create("FindBar", {
            width: 900
        });
        if (o)
            o.destroy();
    }
    function benchmark_PasswordSheet_create() {
        const o = create("PasswordSheet", {
            documentTitle: "A"
        });
        if (o)
            o.destroy();
    }
    function benchmark_LinkPreview_create() {
        const o = create("LinkPreview", {
            target: "page:1"
        });
        if (o)
            o.destroy();
    }
}
