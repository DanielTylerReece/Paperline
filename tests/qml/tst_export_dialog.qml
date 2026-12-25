// SPDX-License-Identifier: AGPL-3.0-or-later
pragma ComponentBehavior: Bound
import QtQuick
import QtTest
import Paperline
import Paperline.Style
import Paperline.Bridge
import Paperline.TestSeams
import QtCore

// The export dialog's choices and the arguments it hands to ExportController (spec §4.9; Task E15); then, in the
// ExportRuns case, whole exports through ExportController as the app's windows start and show them (E15 review I11).
// What the files hold is tested in Rust (crates/pl-logic/tests/export.rs, crates/pl-render/tests).
TestCase {
    id: testCase
    name: "ExportDialog"
    when: windowShown
    width: 900
    height: 700

    property var dialog: null
    readonly property string doc: "11111111-2222-4333-8444-555555555555"

    function init() {
        const component = Qt.createComponent("Paperline", "ExportDialog", Component.PreferSynchronous);
        verify(component.status === Component.Ready, component.errorString());
        dialog = component.createObject(testCase, {});
    }

    function cleanup() {
        dialog.close();
        dialog.destroy();
        dialog = null;
    }

    function test_one_pdf_defaults() {
        dialog.openFor([testCase.doc], [], "pdf");
        tryCompare(dialog, "opened", true);
        verify(findChild(dialog, "keepPassword").visible);
        verify(findChild(dialog, "keepPassword").checked);
        verify(!findChild(dialog, "dpiField").parent.visible);
        verify(!findChild(dialog, "startExport").enabled, "no destination yet");
        dialog.dest = "/nonexistent/out.pdf";
        verify(findChild(dialog, "startExport").enabled);
        const a = dialog.arguments();
        compare(a.docIds, [testCase.doc]);
        compare(a.format, "pdf");
        compare(a.pages, []);
        compare(a.dpi, 0);
        compare(a.keepPassword, true);
    }

    function test_png_has_a_dpi_defaulting_to_226() {
        dialog.openFor([testCase.doc], [], "png");
        verify(findChild(dialog, "dpiField").parent.visible);
        compare(findChild(dialog, "dpiField").text, "226");
        verify(!findChild(dialog, "keepPassword").visible);
        dialog.dest = "/nonexistent/page.png";
        compare(dialog.arguments().dpi, 226);
        findChild(dialog, "dpiField").text = "20";
        verify(!findChild(dialog, "startExport").enabled, "below 72 dpi is refused");
        compare(findChild(dialog, "startExport").disabledReason, "Choose a resolution from 72 to 600 dpi");
        findChild(dialog, "dpiField").text = "700";
        verify(!findChild(dialog, "startExport").enabled, "over 600 dpi is refused (CA41's raster cap, OD-E15-3)");
        verify(findChild(dialog, "dpiTooLarge").visible);
        compare(findChild(dialog, "dpiTooLarge").text, "That resolution is too large to export; choose 600 dpi or less.");
        findChild(dialog, "dpiField").text = "600";
        verify(findChild(dialog, "startExport").enabled);
        verify(!findChild(dialog, "dpiTooLarge").visible);
    }

    function test_selected_pages_are_a_scope() {
        dialog.openFor([testCase.doc], [2, 4, 5], "pdf");
        tryCompare(dialog, "opened", true);
        const scopeSelect = findChild(dialog, "scopeSelect");
        verify(scopeSelect.visible);
        compare(scopeSelect.value, "pages");
        dialog.dest = "/nonexistent/out.pdf";
        compare(dialog.arguments().pages, [2, 4, 5]);
        mouseClick(findChild(scopeSelect, "segment0"));
        compare(dialog.arguments().pages, []);
    }

    // E15 review I4: nothing the user chose for one export carries over to the next.
    function test_each_use_starts_afresh() {
        dialog.openFor([testCase.doc], [2, 4], "pdf");
        tryCompare(dialog, "opened", true);
        mouseClick(findChild(findChild(dialog, "scopeSelect"), "segment0"));
        mouseClick(findChild(dialog, "keepPassword"));
        dialog.dest = "/nonexistent/out.pdf";
        compare(dialog.arguments().pages, []);
        compare(dialog.arguments().keepPassword, false);
        findChild(dialog, "dpiField").text = "600";
        dialog.close();
        tryCompare(dialog, "visible", false);
        dialog.openFor([testCase.doc], [7, 8], "pdf");
        compare(findChild(dialog, "scopeSelect").value, "pages");
        compare(dialog.arguments().pages, [7, 8], "the pages asked for now, not the whole document");
        compare(dialog.arguments().keepPassword, true, "a protected document stays protected");
        compare(dialog.dest, "");
        dialog.openFor([testCase.doc], [], "png");
        compare(dialog.arguments().pages, []);
        compare(dialog.arguments().dpi, 226);
    }

    function test_several_documents_go_to_a_folder() {
        dialog.openFor([testCase.doc, "22222222-0000-4000-8000-000000000001"], [], "pdf");
        verify(!findChild(dialog, "scopeSelect").visible);
        compare(findChild(dialog, "destination").text, "Choose a folder for the 2 files");
        // A path from outside the app is plain text.
        compare(findChild(dialog, "destination").textFormat, Text.PlainText);
        dialog.dest = "/nonexistent/<b>folder</b>";
        compare(findChild(dialog, "destination").text, "/nonexistent/<b>folder</b>");
    }

    function test_rmdoc_has_no_page_scope_or_password_choice() {
        dialog.openFor([testCase.doc], [1], "rmdoc");
        verify(!findChild(dialog, "scopeSelect").visible);
        verify(!findChild(dialog, "keepPassword").visible);
    }

    function test_password_needed_shows_the_prompt() {
        dialog.openFor([testCase.doc], [], "pdf");
        ExportController.passwordNeeded(testCase.doc, "Synthetic protected PDF");
        tryVerify(() => findChild(dialog, "passwordRow").visible);
        verify(!findChild(dialog, "startExport").visible);
        compare(findChild(dialog, "exportPassword").echoMode, TextInput.Password);
        // Nothing waits for this password (no export runs): the answer is dropped, and the form the user had open is
        // back.
        tryCompare(dialog, "opened", true);
        // The prompt's row is laid out at the next polish: until then its Export button can sit where Cancel is.
        waitForPolish(findChild(dialog, "submitPassword").Window.window);
        findChild(dialog, "exportPassword").text = "not-kept";
        mouseClick(findChild(dialog, "submitPassword"));
        verify(!findChild(dialog, "passwordRow").visible);
        verify(findChild(dialog, "startExport").visible);
        compare(dialog.passwordDoc, "");
        compare(findChild(dialog, "exportPassword").text, "", "the field is cleared after use");
    }

    function test_a_closed_dialog_that_did_not_start_the_export_ignores_its_questions() {
        ExportController.passwordNeeded(testCase.doc, "Synthetic protected PDF");
        wait(0);
        verify(!dialog.opened);
        compare(dialog.passwordDoc, "");
    }

    // A request the controller refuses (here: no document) finishes at once; the starting dialog says why and shows
    // no progress toast.
    function test_a_refused_request_finishes_at_once_with_its_reason() {
        const toasts = createTemporaryObject(toastComponent, testCase);
        dialog.toasts = toasts;
        const finished = createTemporaryObject(spyComponent, testCase, {
            target: ExportController,
            signalName: "finished"
        });
        dialog.openFor([], [], "pdf");
        dialog.dest = "/nonexistent/out.pdf";
        dialog.startExport();
        compare(finished.count, 1);
        compare(finished.signalArguments[0][0], false);
        compare(finished.signalArguments[0][1], "failed");
        compare(ExportController.messageId, "failed");
        verify(!ExportController.running);
        verify(!dialog.owner);
        compare(toasts.count, 1, "the reason, and no progress toast");
        // A PNG resolution over 600 dpi has its own reason (CA57).
        dialog.openFor([testCase.doc], [], "png");
        dialog.dest = "/nonexistent/page.png";
        findChild(dialog, "dpiField").text = "650";
        dialog.startExport();
        compare(finished.count, 2);
        compare(finished.signalArguments[1][1], "dpiTooLarge");
        compare(ExportController.messageId, "dpiTooLarge");
    }

    // CA57: every finish id has its own text (dpiTooLarge, pageTooLarge, resourcesTooLarge and keyringLocked included); an unknown id reads "Export failed".
    function test_finish_texts() {
        compare(dialog.finishText("dpiTooLarge"), "That resolution is too large to export; choose 600 dpi or less.");
        compare(dialog.finishText("pageTooLarge"), "This page is too large to export at this resolution; choose a lower resolution.");
        compare(dialog.finishText("resourcesTooLarge"), "This document's PDF resources are too large to export.");
        compare(dialog.finishText("keyringLocked"), "Paperline can't read the system keyring (it is locked or not available), so sync is paused. Your library stays available. Unlock the keyring and choose Sync now.");
        compare(dialog.finishText("approximated"), "Exported. Some erasing was approximated or a page was drawn in part.");
        compare(dialog.finishText("passwordNotKept"), "This password cannot be kept on export: use a shorter one or export without protection.");
        compare(dialog.finishText("storeGone"), "Export stopped: this library was unpaired.");
        compare(dialog.finishText("textSkipped"), "Some typed text is missing: it could not be laid out in time. Export again to include it.");
        compare(dialog.finishText("incomplete"), "Some pages are missing an image or part of their text.");
        compare(dialog.finishText("templateLeftOut"), "The page template could not be drawn completely. Your own writing is all there.");
        compare(dialog.finishText("passwordNeeded"), "The protected document was left out: no password was given.");
        compare(dialog.finishText("wrongPassword"), "That password did not open the document.");
        compare(dialog.finishText("tooLarge"), "This document is too large to export at once. Export fewer pages.");
        compare(dialog.finishText("bogus"), "Export failed");
        compare(dialog.finishText("cannotWrite"), "Paperline could not write to " + ExportController.result.folder + ". Choose another folder.");
        compare(dialog.finishText("diskFull"), "There is not enough space in " + ExportController.result.folder + ".");
    }

    // The system's save dialog answers `file` (a path) to `dialog`, as it was typed or picked there.
    function choose(dialog: var, file: string) {
        const save = findChild(dialog, "saveDialog");
        verify(save !== null);
        save.selectedFile = "file://" + encodeURIComponent(file).replace(/%2F/g, "/");
        save.accepted();
    }

    // U1: what Qt Quick's own save dialog answers for a path typed into its name field.
    function test_a_typed_path_is_the_answer() {
        const home = DialogPath.local(StandardPaths.writableLocation(StandardPaths.HomeLocation));
        for (const [answer, folder, path] of [["/a/b/notes", "/a/b", "/a/b/notes"], ["/a/b//home/me/out/notes", "/a/b", "/home/me/out/notes"], ["/a/b//home/me/out/notes", "/a/b/", "/home/me/out/notes"], ["/a/b/~/out/notes", "/a/b", home + "/out/notes"], ["/a/b/~", "/a/b", home], ["/a/b/sub/notes", "/a/b", "/a/b/sub/notes"], ["/a/b/~notes", "/a/b", "/a/b/~notes"], ["/x/y/notes", "/a/b", "/x/y/notes"], ["/home/me/out/notes", "", "/home/me/out/notes"], ["/a b/100% #1?", "/a b", "/a b/100% #1?"]])
            compare(DialogPath.chosen(DialogPath.url(answer), DialogPath.url(folder)), path, answer);
        compare(DialogPath.local(DialogPath.url("/a b/100% #1?.pdf")), "/a b/100% #1?.pdf");
    }

    // E17: the DialogPath singleton's answer for a typed full path (both URL conversions and the split).
    function benchmark_DialogPath_chosen() {
        DialogPath.chosen(DialogPath.url("/a/b//home/me/out/notes"), DialogPath.url("/a/b"));
    }

    // U4: the choice to keep a password is shown only where there can be one.
    function test_keep_password_shows_for_documents_that_can_have_one() {
        dialog.openFor([testCase.doc], [], "pdf");
        verify(findChild(dialog, "keepPassword").visible, "an unknown document may be protected");
    }

    // R1, R6: the extension is added here, after every dot of the name, never by the dialog.
    function test_the_chosen_name_gets_its_extension() {
        for (const [format, typed, dest] of [["pdf", "notes", "notes.pdf"], ["pdf", "notes.pdf", "notes.pdf"], ["pdf", "Notes.PDF", "Notes.PDF"], ["pdf", "notes v1.2", "notes v1.2.pdf"], ["pdf", "a.png", "a.png.pdf"], ["pdf", "100% #1?.pdf", "100% #1?.pdf"], ["rmdoc", "notes v1.2", "notes v1.2.rmdoc"], ["png", "notes v1.2", "notes v1.2.png"], ["svg", "notes", "notes.svg"]]) {
            dialog.openFor([testCase.doc], [], format);
            testCase.choose(dialog, "/nonexistent/v1.0/" + typed);
            compare(dialog.dest, "/nonexistent/v1.0/" + dest, format);
        }
    }

    Component {
        id: toastComponent
        ToastHost {}
    }

    Component {
        id: spyComponent
        SignalSpy {}
    }

    // Whole exports, shown by the app's main window and document windows.
    TestCase {
        id: runs
        name: "ExportRuns"
        when: windowShown

        property var main: null
        property string protectedPdf: ""
        property string typedNotes: ""
        property string notebook: ""
        property string planner: ""
        property string folder: ""
        property SignalSpy finished: null
        readonly property string mine: "the user's own file"

        function initTestCase() {
            const ids = Seams.exportLibrary();
            compare(ids.length, 4, "the seam installed its library");
            [runs.protectedPdf, runs.typedNotes, runs.notebook, runs.planner] = ids;
            verify(Seams.syncStatus('{"paired": true, "connected": true, "serverLabel": "Synthetic server", "serverKind": "rmfakecloud", "notice": "", "fetchDone": 0, "fetchTotal": 0, "cloudLimitWarning": false}'));
            tryCompare(SyncStatus, "paired", true);
        }

        function cleanupTestCase() {
            verify(Seams.syncStatus("{}"));
            tryCompare(SyncStatus, "paired", false);
            verify(Seams.library(1, 0, 0, 0, 0));
            tryCompare(LibraryModel, "count", 0, 10000);
        }

        function init() {
            const component = Qt.createComponent("Paperline", "Main", Component.PreferSynchronous);
            verify(component.status === Component.Ready, component.errorString());
            runs.main = component.createObject(null, {});
            verify(runs.main !== null);
            compare(runs.main.route, "library");
            compare(runs.mainDialog(), null, "made with the first export, not with the window");
            runs.main.requestActivate();
            tryVerify(() => runs.main.active, 5000);
            runs.folder = Seams.tempDir();
            verify(runs.folder !== "");
            runs.finished = createTemporaryObject(spyComponent, runs, {
                target: ExportController,
                signalName: "finished"
            });
        }

        function cleanup() {
            // A failed test must not leave its export to the next one.
            ExportController.cancel();
            tryCompare(ExportController, "running", false, 10000);
            WindowManager.closeAll();
            if (runs.main !== null) {
                runs.main.destroy();
                runs.main = null;
            }
        }

        // The export dialog of the library screen, and Main's own (there from the first export on).
        function libraryDialog(): var {
            return findChild(findChild(runs.main.contentItem, "library"), "exportDialog");
        }
        function mainDialog(): var {
            return findChild(runs.main.contentItem, "exportHost").item;
        }

        function startIn(dialog: var, ids: var, format: string, dest: string) {
            dialog.openFor(ids, [], format);
            dialog.dest = dest;
            dialog.startExport();
            verify(ExportController.running, "the export started");
        }

        // Waits for the end of the export started last; its message id.
        function ending(count: int): string {
            tryCompare(runs.finished, "count", count, 30000);
            verify(!ExportController.running);
            compare(ExportController.host, 0, "no window shows an export that ended");
            return runs.finished.signalArguments[count - 1][1];
        }

        // The toasts `host` shows, and their texts.
        function toastsOf(host: Item): var {
            const out = [];
            const walk = item => {
                for (const child of item.children) {
                    if (child.persistent !== undefined && child.actionText !== undefined)
                        out.push(child);
                    walk(child);
                }
            };
            walk(host);
            return out;
        }
        function toastTexts(host: Item): var {
            return runs.toastsOf(host).map(toast => toast.text);
        }

        function give(dialog: var, password: string) {
            tryVerify(() => dialog.prompting && dialog.opened, 10000);
            // The prompt's row is laid out at the next polish: until then its Export button can sit where Cancel is
            // (a click there leaves the document out).
            waitForPolish(findChild(dialog, "submitPassword").Window.window);
            findChild(dialog, "exportPassword").text = password;
            mouseClick(findChild(dialog, "submitPassword"));
        }

        function test_every_format_is_written_and_the_toast_names_what_was_written() {
            const dialog = runs.libraryDialog();
            const toasts = findChild(runs.main.contentItem, "libraryToasts");
            let count = 0;
            for (const [format, magic, files, text] of [["pdf", "%PDF", ["notes.pdf"], "Exported to %1/notes.pdf"], ["rmdoc", "PK", ["notes.rmdoc"], "Exported to %1/notes.rmdoc"], ["png", "\u0089PNG", ["notes-001.png", "notes-002.png", "notes-003.png"], "Exported 3 files to %1"], ["svg", "<svg ", ["notes-001.svg", "notes-002.svg", "notes-003.svg"], "Exported 3 files to %1"]]) {
                const folder = Seams.tempDir();
                runs.startIn(dialog, [runs.notebook], format, folder + "/notes." + format);
                compare(runs.toastTexts(toasts).slice(-1), ["Exporting…"], format);
                // The next export is prepared while this one runs: its form never reaches this one's result (I3).
                dialog.openFor([runs.typedNotes], [], "pdf");
                dialog.dest = "/nonexistent/next.pdf";
                compare(runs.ending(++count), "exported", format);
                compare(Seams.files(folder), files, format);
                compare(Seams.readFile(folder + "/" + files[0], magic.length), magic, format);
                compare(runs.toastTexts(toasts).slice(-1), [text.arg(folder)], format);
                verify(runs.toastTexts(toasts).indexOf("Exporting…") < 0, "the progress toast went");
                dialog.close();
                tryCompare(dialog, "visible", false);
            }
        }

        // C1: the save dialog asked about notes.png, never about notes-001.png; nobody was asked about a folder.
        function test_files_nobody_was_asked_about_survive() {
            const dialog = runs.libraryDialog();
            verify(Seams.writeFile(runs.folder + "/notes-001.png", runs.mine));
            runs.startIn(dialog, [runs.notebook], "png", runs.folder + "/notes.png");
            compare(runs.ending(1), "exported");
            compare(Seams.files(runs.folder), ["notes (2)-001.png", "notes (2)-002.png", "notes (2)-003.png", "notes-001.png"]);
            compare(Seams.readFile(runs.folder + "/notes-001.png", 100), runs.mine);
            const folder = Seams.tempDir();
            runs.startIn(dialog, [runs.notebook, runs.typedNotes], "pdf", folder);
            compare(runs.ending(2), "exported");
            const first = Seams.files(folder);
            compare(first.length, 2);
            for (const name of first)
                verify(Seams.writeFile(folder + "/" + name, runs.mine));
            runs.startIn(dialog, [runs.notebook, runs.typedNotes], "pdf", folder);
            compare(runs.ending(3), "exported");
            compare(Seams.files(folder).length, 4, "two new files beside the two that were there");
            for (const name of first)
                compare(Seams.readFile(folder + "/" + name, 100), runs.mine, name);
        }

        // Opens the form of `dialog` for `ids` and answers its save dialog with `name` in the test's folder.
        function prepare(dialog: var, ids: var, format: string, name: string) {
            dialog.openFor(ids, [], format);
            testCase.choose(dialog, runs.folder + "/" + name);
        }

        function startPrepared(dialog: var) {
            dialog.startExport();
            verify(ExportController.running, "the export started");
        }

        // The system's save dialog of `dialog`, opened with its button: its name field.
        function openChooser(dialog: var): var {
            mouseClick(findChild(dialog, "chooseDestination"));
            const field = findChild(runs.main, "fileNameTextField");
            verify(field !== null, "Qt Quick's own save dialog");
            tryVerify(() => field.visible, 5000);
            return field;
        }

        // Types `text` into the save dialog's name field and presses Save; a question to replace a file is answered yes.
        function typeAndSave(field: var, text: string) {
            field.forceActiveFocus();
            field.selectAll();
            field.remove(0, field.length);
            field.insert(0, text);
            field.editingFinished();
            runs.press(field, "Save");
            const yes = runs.buttonOf(field, "Yes");
            if (yes !== null && yes.visible)
                yes.clicked();
        }

        // The button `text` of the window `item` is in, or null.
        function buttonOf(item: var, text: string): var {
            let top = item;
            while (top.parent)
                top = top.parent;
            let found = null;
            const walk = i => {
                for (const child of i.children) {
                    if (found === null && child.clicked !== undefined && child.visible && (child.text ?? "").replace("&", "") === text)
                        found = child;
                    walk(child);
                }
            };
            walk(top);
            return found;
        }
        function press(item: var, text: string) {
            const button = runs.buttonOf(item, text);
            verify(button !== null, text);
            button.clicked();
        }

        // U1: a full path typed into Qt Quick's own save dialog is used as it was typed, and it was never asked about.
        function test_a_path_typed_into_the_save_dialog_is_used() {
            const dialog = runs.libraryDialog();
            const out = Seams.tempDir();
            verify(Seams.writeFile(out + "/typed.pdf", runs.mine));
            dialog.openFor([runs.notebook], [], "pdf");
            runs.typeAndSave(runs.openChooser(dialog), out + "/typed");
            tryCompare(dialog, "dest", out + "/typed.pdf");
            dialog.startExport();
            compare(runs.ending(1), "exported");
            compare(Seams.files(out), ["typed (2).pdf", "typed.pdf"]);
            compare(Seams.readFile(out + "/typed.pdf", 100), runs.mine, "the dialog asked about another name");
        }

        // U2: the save dialog suggests the document's name, in the folder of the last export, else in Documents. (Qt
        // Quick's own dialog shows a suggested name only when that file exists; Save with its name field left empty takes
        // the suggestion.)
        function test_the_save_dialog_suggests_a_name_and_a_folder() {
            const dialog = runs.libraryDialog();
            const save = findChild(dialog, "saveDialog");
            const documents = DialogPath.local(StandardPaths.writableLocation(StandardPaths.DocumentsLocation));
            const start = ExportController.lastFolder() !== "" ? ExportController.lastFolder() : documents;
            const name = LibraryModel.detailsOf(runs.notebook).name;
            verify(name !== "");
            dialog.openFor([runs.notebook], [], "png");
            runs.openChooser(dialog);
            compare(DialogPath.local(save.selectedFile), start + "/" + name + ".png");
            compare(DialogPath.local(save.currentFolder), start);
            save.close();
            // After an export the dialog starts where it wrote.
            runs.startIn(dialog, [runs.notebook], "svg", runs.folder + "/n.svg");
            compare(runs.ending(1), "exported");
            // The export queues its folder for the settings actor, which applies it on its own thread (G95).
            verify(Seams.settleSettings(), "the settings took the export's folder");
            compare(ExportController.lastFolder(), runs.folder);
            dialog.openFor([runs.typedNotes], [], "pdf");
            const field = runs.openChooser(dialog);
            const typed = runs.folder + "/" + LibraryModel.detailsOf(runs.typedNotes).name + ".pdf";
            compare(DialogPath.local(save.selectedFile), typed);
            compare(DialogPath.local(save.currentFolder), runs.folder);
            runs.press(field, "Save");
            tryCompare(dialog, "dest", typed);
            // Chosen once, the dialog opens on that choice again.
            runs.openChooser(dialog);
            compare(DialogPath.local(save.selectedFile), typed);
            save.close();
            // Several documents: the folder dialog starts there too.
            dialog.openFor([runs.notebook, runs.typedNotes], [], "pdf");
            mouseClick(findChild(dialog, "chooseDestination"));
            compare(DialogPath.local(findChild(dialog, "folderDialog").currentFolder), runs.folder);
            findChild(dialog, "folderDialog").close();
        }

        // U3: a folder that cannot be written says so.
        function test_a_folder_that_cannot_be_written_says_so() {
            const dialog = runs.libraryDialog();
            runs.startIn(dialog, [runs.notebook], "pdf", runs.folder + "/gone/x.pdf");
            compare(runs.ending(1), "cannotWrite");
            compare(runs.toastTexts(findChild(runs.main.contentItem, "libraryToasts")), ["Paperline could not write to " + runs.folder + "/gone. Choose another folder."]);
        }

        // U4: a notebook has no password to keep; a PDF may.
        function test_keep_password_shows_only_for_pdf_documents() {
            const dialog = runs.libraryDialog();
            dialog.openFor([runs.notebook], [], "pdf");
            verify(!findChild(dialog, "keepPassword").visible);
            dialog.openFor([runs.notebook, runs.protectedPdf], [], "pdf");
            verify(findChild(dialog, "keepPassword").visible);
            dialog.openFor([runs.protectedPdf], [], "pdf");
            verify(findChild(dialog, "keepPassword").visible);
            dialog.close();
        }

        // I3: beside a document that failed, a template left out is not worth a word, and the failure is said.
        function test_a_failure_is_never_hidden_behind_a_template() {
            const dialog = runs.libraryDialog();
            runs.startIn(dialog, [runs.planner, testCase.doc], "pdf", runs.folder);
            compare(runs.ending(1), "failed");
            compare(ExportController.result.shortfall, "templateLeftOut");
            compare(runs.toastTexts(findChild(runs.main.contentItem, "libraryToasts")), ["Exported 1 of 2 documents to " + runs.folder + "\nExport failed"]);
        }

        // M2: a yes another window got after this one chose the name, before there was a file, is not this export's.
        function test_a_yes_given_later_in_another_window_does_not_count() {
            WindowManager.openDocument(runs.notebook);
            const w = WindowManager.windowFor(runs.notebook);
            tryVerify(() => w.visible, 5000);
            const dialog = runs.libraryDialog();
            runs.prepare(dialog, [runs.notebook], "pdf", "n.pdf");
            verify(Seams.writeFile(runs.folder + "/n.pdf", runs.mine));
            runs.prepare(findChild(w.contentItem, "exportDialog"), [runs.notebook], "pdf", "n.pdf");
            runs.startPrepared(dialog);
            compare(runs.ending(1), "exported");
            compare(Seams.readFile(runs.folder + "/n.pdf", 100), runs.mine);
            compare(Seams.files(runs.folder), ["n (2).pdf", "n.pdf"]);
        }

        // R1: the dialog's yes is for the very file it asked about, and only when it asked about this name.
        function test_a_file_that_came_after_the_choice_survives() {
            const dialog = runs.libraryDialog();
            let count = 0;
            for (const format of ["pdf", "rmdoc"]) {
                const name = "late." + format;
                runs.prepare(dialog, [runs.notebook], format, name);
                verify(Seams.writeFile(runs.folder + "/" + name, runs.mine));
                runs.startPrepared(dialog);
                compare(runs.ending(++count), "exported", format);
                compare(Seams.readFile(runs.folder + "/" + name, 100), runs.mine, format);
                compare(ExportController.result.place, runs.folder + "/late (2)." + format);
            }
            compare(Seams.files(runs.folder), ["late (2).pdf", "late (2).rmdoc", "late.pdf", "late.rmdoc"]);
        }

        function test_a_name_the_dialog_did_not_ask_about_is_not_replaced() {
            const dialog = runs.libraryDialog();
            let count = 0;
            for (const format of ["pdf", "rmdoc"]) {
                verify(Seams.writeFile(runs.folder + "/notes." + format, runs.mine));
                // The dialog asked about "notes", which does not exist.
                runs.prepare(dialog, [runs.notebook], format, "notes");
                compare(dialog.dest, runs.folder + "/notes." + format);
                runs.startPrepared(dialog);
                compare(runs.ending(++count), "exported", format);
                compare(Seams.readFile(runs.folder + "/notes." + format, 100), runs.mine, format);
            }
            compare(Seams.files(runs.folder), ["notes (2).pdf", "notes (2).rmdoc", "notes.pdf", "notes.rmdoc"]);
        }

        function test_the_file_the_dialog_asked_about_is_replaced() {
            const dialog = runs.libraryDialog();
            let count = 0;
            for (const [format, magic] of [["pdf", "%PDF"], ["rmdoc", "PK"]]) {
                const name = "notes v1.2." + format;
                verify(Seams.writeFile(runs.folder + "/" + name, runs.mine));
                runs.prepare(dialog, [runs.notebook], format, name);
                runs.startPrepared(dialog);
                compare(runs.ending(++count), "exported", format);
                compare(Seams.readFile(runs.folder + "/" + name, magic.length), magic, format);
            }
            compare(Seams.files(runs.folder), ["notes v1.2.pdf", "notes v1.2.rmdoc"]);
        }

        // Two exports to one name, the second prepared while the first runs: the yes was for the user's old file, not for
        // what the first export wrote since.
        function test_a_yes_does_not_reach_the_file_another_export_wrote_since() {
            const dialog = runs.libraryDialog();
            verify(Seams.writeFile(runs.folder + "/notes.pdf", runs.mine));
            runs.prepare(dialog, [runs.protectedPdf], "pdf", "notes.pdf");
            runs.startPrepared(dialog);
            runs.prepare(dialog, [runs.notebook], "pdf", "notes.pdf");
            runs.give(dialog, "open-sesame");
            compare(runs.ending(1), "exported");
            compare(Seams.files(runs.folder), ["notes.pdf"]);
            const first = Seams.readFile(runs.folder + "/notes.pdf", 1000000);
            verify(first.startsWith("%PDF"));
            runs.startPrepared(dialog);
            compare(runs.ending(2), "exported");
            compare(Seams.files(runs.folder), ["notes (2).pdf", "notes.pdf"]);
            verify(Seams.readFile(runs.folder + "/notes.pdf", 1000000) === first, "the first export's file stays");
        }

        // A yes given in one window is not another window's: that one was never asked.
        function test_a_yes_in_another_window_does_not_count() {
            WindowManager.openDocument(runs.notebook);
            const w = WindowManager.windowFor(runs.notebook);
            tryVerify(() => w.visible, 5000);
            const other = findChild(w.contentItem, "exportDialog");
            verify(Seams.writeFile(runs.folder + "/notes.pdf", runs.mine));
            runs.prepare(other, [runs.notebook], "pdf", "notes.pdf");
            const dialog = runs.libraryDialog();
            runs.prepare(dialog, [runs.notebook], "pdf", "notes");
            runs.prepare(other, [runs.notebook], "pdf", "notes.pdf");
            runs.startPrepared(dialog);
            compare(runs.ending(1), "exported");
            compare(Seams.readFile(runs.folder + "/notes.pdf", 100), runs.mine);
            compare(Seams.files(runs.folder), ["notes (2).pdf", "notes.pdf"]);
        }

        // R6: a dot in the name of a page set.
        function test_a_page_set_keeps_the_dots_of_its_name() {
            const dialog = runs.libraryDialog();
            runs.prepare(dialog, [runs.notebook], "png", "notes v1.2");
            runs.startPrepared(dialog);
            compare(runs.ending(1), "exported");
            compare(Seams.files(runs.folder), ["notes v1.2-001.png", "notes v1.2-002.png", "notes v1.2-003.png"]);
        }

        // I1: the pump is Main's, so typed text is laid out whatever the library or a window does.
        function test_typed_text_is_laid_out_by_the_main_windows_pump() {
            const pump = findChild(runs.main, "layoutPump");
            verify(pump !== null, "Main holds the ExportLayoutPump");
            verify(!pump.active, "idle while no export runs");
            runs.startIn(runs.libraryDialog(), [runs.typedNotes], "pdf", runs.folder + "/typed.pdf");
            verify(pump.active);
            compare(runs.ending(1), "exported");
            compare(pump.laidOut, 2, "both typed pages");
            verify(!pump.active);
        }

        // I1: Settings replaces the library screen while its export waits for a password and has typed text to come.
        function test_settings_mid_export_keeps_progress_question_typed_text_and_result() {
            runs.startIn(runs.libraryDialog(), [runs.protectedPdf, runs.typedNotes], "pdf", runs.folder);
            tryVerify(() => runs.libraryDialog().prompting, 10000);
            runs.main.route = "settings";
            const host = runs.mainDialog();
            const toasts = findChild(runs.main.contentItem, "mainToasts");
            tryVerify(() => host.owner, 5000);
            compare(runs.toastTexts(toasts), ["Exporting…"]);
            verify(host.prompting, "the open question came along");
            runs.give(host, "open-sesame");
            compare(runs.ending(1), "exported", "typed text included");
            compare(Seams.files(runs.folder).length, 2);
            compare(runs.toastTexts(toasts), ["Exported 2 files to " + runs.folder]);
            runs.main.route = "library";
            tryVerify(() => findChild(runs.main.contentItem, "library") !== null);
            verify(!runs.libraryDialog().prompting);
        }

        // I1: Cancel works from the toast that took over.
        function test_cancel_after_the_screen_changed() {
            runs.startIn(runs.libraryDialog(), [runs.protectedPdf], "pdf", runs.folder + "/x.pdf");
            runs.main.route = "settings";
            const host = runs.mainDialog();
            const toasts = findChild(runs.main.contentItem, "mainToasts");
            tryVerify(() => host.owner && host.prompting, 10000);
            findChild(toasts, "toastAction").clicked();
            compare(runs.ending(1), "cancelled");
            compare(Seams.files(runs.folder), []);
            compare(runs.toastTexts(toasts), ["Export cancelled"]);
            tryCompare(host, "visible", false);
            // The flag was that export's own: the next one runs (M5).
            runs.startIn(host, [runs.notebook], "pdf", runs.folder + "/x.pdf");
            compare(runs.ending(2), "exported");
        }

        // I1: the document window that started the export closes.
        function test_a_closed_document_window_hands_its_export_to_the_main_window() {
            WindowManager.openDocument(runs.notebook);
            const w = WindowManager.windowFor(runs.notebook);
            verify(w !== null);
            tryVerify(() => w.visible, 5000);
            const dialog = findChild(w.contentItem, "exportDialog");
            runs.startIn(dialog, [runs.protectedPdf, runs.typedNotes], "pdf", runs.folder);
            tryVerify(() => dialog.prompting, 10000);
            verify(dialog.owner);
            compare(runs.toastTexts(findChild(w.contentItem, "editorToasts")), ["Exporting…"]);
            w.close();
            const toasts = findChild(runs.main.contentItem, "libraryToasts");
            tryVerify(() => runs.libraryDialog().owner || runs.mainDialog().owner, 5000);
            const host = runs.libraryDialog().owner ? runs.libraryDialog() : runs.mainDialog();
            runs.give(host, "open-sesame");
            compare(runs.ending(1), "exported");
            const shown = runs.toastTexts(toasts).concat(runs.toastTexts(findChild(runs.main.contentItem, "mainToasts")));
            compare(shown, ["Exported 2 files to " + runs.folder]);
        }

        // I1: the main window is closed (hidden) while a document window is still open.
        function test_a_hidden_main_window_hands_its_export_to_a_document_window() {
            WindowManager.openDocument(runs.notebook);
            const w = WindowManager.windowFor(runs.notebook);
            tryVerify(() => w.visible, 5000);
            runs.startIn(runs.libraryDialog(), [runs.protectedPdf], "pdf", runs.folder + "/x.pdf");
            tryVerify(() => runs.libraryDialog().prompting, 10000);
            runs.main.visible = false;
            const dialog = findChild(w.contentItem, "exportDialog");
            tryVerify(() => dialog.owner && dialog.prompting, 5000);
            tryCompare(runs.libraryDialog(), "visible", false);
            runs.give(dialog, "open-sesame");
            compare(runs.ending(1), "exported");
            compare(runs.toastTexts(findChild(w.contentItem, "editorToasts")), ["Exported to " + runs.folder + "/x.pdf"]);
        }

        // M2, M6: the field has the keyboard, and a wrong password says so.
        function test_the_prompt_takes_the_keyboard_and_a_wrong_password_says_so() {
            const dialog = runs.libraryDialog();
            runs.startIn(dialog, [runs.protectedPdf], "pdf", runs.folder + "/x.pdf");
            tryVerify(() => dialog.prompting && dialog.opened, 10000);
            const field = findChild(dialog, "exportPassword");
            tryCompare(field, "activeFocus", true);
            for (const key of "not-it")
                keyClick(key);
            compare(field.text, "not-it");
            keyClick(Qt.Key_Return);
            compare(runs.ending(1), "wrongPassword");
            compare(field.text, "", "nothing typed is kept");
            compare(Seams.files(runs.folder), []);
            compare(runs.toastTexts(findChild(runs.main.contentItem, "libraryToasts")), ["That password did not open the document."]);
            runs.startIn(dialog, [runs.protectedPdf], "pdf", runs.folder + "/x.pdf");
            runs.give(dialog, "open-sesame");
            compare(runs.ending(2), "exported");
            compare(Seams.files(runs.folder), ["x.pdf"]);
        }

        // I5: Escape leaves the protected document out at once; M7: the rest is written, and the toast counts it.
        function test_escape_leaves_the_document_out_and_the_others_are_written() {
            const dialog = runs.libraryDialog();
            runs.startIn(dialog, [runs.protectedPdf, runs.notebook], "pdf", runs.folder);
            tryVerify(() => dialog.prompting && dialog.opened, 10000);
            findChild(dialog, "exportPassword").text = "half-typed";
            keyClick(Qt.Key_Escape);
            tryCompare(dialog, "visible", false);
            compare(runs.ending(1), "passwordNeeded");
            compare(findChild(dialog, "exportPassword").text, "");
            compare(Seams.files(runs.folder).length, 1);
            compare(runs.toastTexts(findChild(runs.main.contentItem, "libraryToasts")), ["Exported 1 of 2 documents to " + runs.folder + "\nThe protected document was left out: no password was given."]);
            dialog.openFor([runs.notebook], [], "pdf");
            verify(!dialog.prompting, "the form, not an old question");
            dialog.close();
        }

        // R7: the only document is left out: that is what was asked for, not a failure.
        function test_leaving_out_the_only_document_is_no_failure() {
            const dialog = runs.libraryDialog();
            runs.startIn(dialog, [runs.protectedPdf], "pdf", runs.folder + "/x.pdf");
            tryVerify(() => dialog.prompting && dialog.opened, 10000);
            waitForPolish(findChild(dialog, "cancelExport").Window.window);
            mouseClick(findChild(dialog, "cancelExport"));
            compare(runs.ending(1), "passwordNeeded");
            compare(Seams.files(runs.folder), []);
            const toasts = runs.toastsOf(findChild(runs.main.contentItem, "libraryToasts"));
            compare(toasts.map(toast => toast.text), ["The protected document was left out: no password was given."]);
            verify(!toasts[0].persistent && !toasts[0].error, "a normal toast");
        }

        // R3: a missing background is said, in a toast that goes by itself, with the place of the files.
        function test_a_template_left_out_is_said_in_a_normal_toast() {
            const dialog = runs.libraryDialog();
            const host = findChild(runs.main.contentItem, "libraryToasts");
            const left = "\nThe page template could not be drawn completely. Your own writing is all there.";
            runs.startIn(dialog, [runs.planner], "pdf", runs.folder + "/x.pdf");
            compare(runs.ending(1), "templateLeftOut");
            runs.startIn(dialog, [runs.notebook, runs.planner], "pdf", runs.folder);
            compare(runs.ending(2), "templateLeftOut", "of several documents the strongest result");
            const toasts = runs.toastsOf(host);
            compare(toasts.map(toast => toast.text), ["Exported to " + runs.folder + "/x.pdf" + left, "Exported 2 files to " + runs.folder + left]);
            for (const toast of toasts)
                verify(!toast.persistent && !toast.error);
            // Beside a document left out on purpose, both are said.
            runs.startIn(dialog, [runs.planner, runs.protectedPdf], "svg", runs.folder);
            tryVerify(() => dialog.prompting && dialog.opened, 10000);
            waitForPolish(findChild(dialog, "cancelExport").Window.window);
            mouseClick(findChild(dialog, "cancelExport"));
            compare(runs.ending(3), "passwordNeeded");
            compare(ExportController.result.shortfall, "templateLeftOut");
            compare(runs.toastTexts(host).slice(-1), ["Exported 1 of 2 documents to " + runs.folder + "\nThe protected document was left out: no password was given." + left]);
        }

        // Two questions in a row: the second one comes while the first prompt still fades out.
        function test_the_next_question_is_asked_while_the_last_prompt_closes() {
            const dialog = runs.libraryDialog();
            runs.startIn(dialog, [runs.protectedPdf, runs.protectedPdf, runs.protectedPdf], "pdf", runs.folder);
            runs.give(dialog, "open-sesame");
            tryVerify(() => dialog.passwordDoc !== "", 10000, "asked for the second one");
            tryVerify(() => dialog.prompting && dialog.opened, 5000);
            compare(findChild(dialog, "exportPassword").text, "");
            dialog.close();
            tryVerify(() => dialog.passwordDoc !== "", 10000, "asked for the third one");
            wait(2 * Theme.fadeMs);
            verify(dialog.prompting && dialog.opened, "the prompt stays, whatever the last one's closing still does");
            runs.give(dialog, "open-sesame");
            compare(runs.ending(1), "passwordNeeded");
            compare(Seams.files(runs.folder).length, 2);
        }

        // I5: a form the user had open comes back after the question.
        function test_a_question_returns_to_the_open_form() {
            const dialog = runs.libraryDialog();
            runs.startIn(dialog, [runs.protectedPdf], "pdf", runs.folder + "/x.pdf");
            dialog.openFor([runs.notebook], [], "svg");
            dialog.dest = "/nonexistent/next.svg";
            tryVerify(() => dialog.prompting, 10000);
            runs.give(dialog, "open-sesame");
            compare(runs.ending(1), "exported");
            verify(dialog.visible);
            verify(!dialog.prompting);
            compare(dialog.format, "svg");
            compare(dialog.dest, "/nonexistent/next.svg");
        }
    }

    // Apart from the tests above: a benchmark and its init() and cleanup() never assert (binding rule; review M1).
    TestCase {
        name: "ExportDialogBenchmarks"
        when: windowShown

        property var bench: null

        function initTestCase() {
            const component = Qt.createComponent("Paperline", "ExportDialog", Component.PreferSynchronous);
            verify(component.status === Component.Ready, component.errorString());
            bench = component.createObject(testCase, {});
            verify(bench !== null);
        }

        function cleanupTestCase() {
            if (bench !== null)
                bench.destroy();
            bench = null;
        }

        function benchmark_ExportDialog_open() {
            bench.openFor([testCase.doc], [], "pdf");
            bench.close();
        }
    }
}
