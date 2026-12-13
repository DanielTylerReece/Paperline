// SPDX-License-Identifier: AGPL-3.0-or-later
import QtQuick
import QtTest
import Paperline
import Paperline.Style
import Paperline.Bridge

// The export dialog's choices and the arguments it hands to ExportController (spec §4.9; Task E15). The export itself
// is tested in Rust (crates/pl-logic/tests/export.rs).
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
        // Nothing waits for this password (no export runs): the answer is dropped and the prompt goes.
        tryCompare(dialog, "opened", true);
        findChild(dialog, "exportPassword").text = "not-kept";
        mouseClick(findChild(dialog, "submitPassword"));
        tryCompare(dialog, "opened", false);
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
        compare(dialog.finishText("textSkipped"), "Some typed text was left out because the window closed during the export");
        dialog.dest = "/nonexistent/out.pdf";
        compare(dialog.finishText("exported"), "Exported to /nonexistent/out.pdf");
        compare(dialog.finishText("bogus"), "Export failed");
    }

    function test_the_layout_pump_follows_the_export() {
        verify(!ExportController.running);
        const pump = findChild(dialog, "layoutPump");
        verify(pump !== null, "the dialog holds an ExportLayoutPump");
        verify(!pump.active, "idle while no export runs");
        compare(pump.pump(4), 0, "nothing waits");
    }

    Component {
        id: toastComponent
        ToastHost {}
    }

    Component {
        id: spyComponent
        SignalSpy {}
    }

    function benchmark_ExportDialog_open() {
        dialog.openFor([testCase.doc], [], "pdf");
        dialog.close();
    }
}
