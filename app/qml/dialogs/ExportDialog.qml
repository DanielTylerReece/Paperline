// SPDX-License-Identifier: AGPL-3.0-or-later
// The portal dialogs (Components below) use ids of this file.
pragma ComponentBehavior: Bound
import QtCore
import QtQuick
import QtQuick.Dialogs
import Paperline
import Paperline.Style
import Paperline.Bridge

// Export (spec §4.9; EXP-01..05; §8.10): format PDF / PNG / SVG / RMDOC, scope (document or selected pages),
// destination (a file for one document, a folder for several; PNG and SVG write one file per page beside the
// chosen name), "Keep password protection", PNG DPI (default 226, at most 600: OD-E15-3). Progress is a toast with
// Cancel; the dialog can close while the export runs.
//
// Who shows a running export (E15 review I1): the library, every document window and Main each hold one of these
// dialogs. The one that starts an export claims it and is its `owner`: it shows the progress toast, the password prompt
// and the result. An export outlives the window that started it, so an owner whose window or screen goes gives the
// claim back, and any other dialog on screen takes it over, with a question still open. Main's dialog is there until the
// app quits. (Main also holds the ExportLayoutPump, which lays out typed text for every export.)
Sheet {
    id: dialog

    property ToastHost toasts: null
    property var docIds: []
    property var pages: []
    property string format: "pdf"
    // The scope chosen: "document" or "pages".
    property string pageScope: "document"
    property string dest: ""
    // This dialog's yes to replacing the file at `dest` (ExportController.fileChosen), 0 without one.
    property int yes: 0
    // A selected document can have a password (a PDF): the choice to keep it is shown (fix round 3, U4).
    property bool mayBeProtected: true
    property int progressToast: 0
    // The document whose password the prompt asks for ("" once it is answered).
    property string passwordDoc: ""
    property string passwordName: ""
    // The dialog shows the password prompt instead of the form (until it has closed, so it does not change its look
    // while it fades).
    property bool prompting: false
    // The user has the form open: it comes back after a prompt.
    property bool formOpen: false
    // This dialog's claim on the running export (ExportController.claim), 0 without one.
    property int ticket: 0
    readonly property bool owner: dialog.ticket !== 0 && ExportController.host === dialog.ticket
    // Whether a toast shown here can be seen.
    readonly property bool onScreen: dialog.toasts !== null && dialog.toasts.Window.window !== null && dialog.toasts.Window.window.visible
    property bool gone: false
    readonly property bool several: dialog.docIds.length > 1
    // The save and folder dialogs of the last "Choose…": `fileDialog` and `folderDialog`, or with the XDG desktop portal
    // ones of their own (G54, dialogFor).
    property FileDialog saveDialog: fileDialog
    property FolderDialog folderChooser: folderDialog

    // Opens the form with nothing left over from its last use (E15 review I4), a desktop dialog still up included: its
    // answer reaches no form (G54 review M5).
    function openFor(docIds: var, pages: var, format: string) {
        dialog.abandonDialogs();
        dialog.docIds = docIds;
        dialog.pages = pages;
        dialog.pageScope = pages.length > 0 ? "pages" : "document";
        dialog.format = format;
        dialog.dest = "";
        dialog.yes = 0;
        dialog.mayBeProtected = dialog.protectable(docIds);
        keep.checked = true;
        dpi.text = "226";
        dialog.formOpen = true;
        // An open question is answered first; the form follows.
        if (dialog.passwordDoc !== "")
            return;
        dialog.prompting = false;
        dialog.open();
    }

    // Whether one of `docIds` can be protected by a password: anything but a notebook or an EPUB, a document the library
    // does not know included. A selection too large to look at shows the choice.
    function protectable(docIds: var): bool {
        return docIds.length > 500 || docIds.some(id => !["notebook", "epub"].includes(LibraryModel.detailsOf(id).fileType ?? ""));
    }

    // Where a save or folder dialog starts: the folder of the last export, else the Documents folder (fix round 3, U2).
    function startFolder(): string {
        const last = ExportController.lastFolder();
        return last !== "" ? last : DialogPath.local(StandardPaths.writableLocation(StandardPaths.DocumentsLocation));
    }

    // Opens the save dialog (one document) or the folder dialog: at the destination already chosen, else in the start
    // folder, the save dialog with the document's name.
    function chooseDestination() {
        // Pressed again while this form's dialog is up (a double click, or a click beside the desktop's dialog): that
        // dialog answers, and none opens beside it (G54 review I1).
        if (dialog.saveDialog.visible || dialog.folderChooser.visible)
            return;
        if (dialog.several) {
            const chooser = dialog.dialogFor(folderDialog, portalFolderDialog) as FolderDialog;
            dialog.folderChooser = chooser;
            chooser.currentFolder = DialogPath.url(dialog.dest !== "" ? dialog.dest : dialog.startFolder());
            chooser.open();
            return;
        }
        const file = dialog.dest !== "" ? dialog.dest : dialog.startFolder() + "/" + ExportController.suggestedName(dialog.docIds[0] ?? "", dialog.format);
        const save = dialog.dialogFor(fileDialog, portalSaveDialog) as FileDialog;
        dialog.saveDialog = save;
        save.currentFolder = DialogPath.url(file.slice(0, file.lastIndexOf("/")) || "/");
        save.selectedFile = DialogPath.url(file);
        save.open();
    }

    // The dialog for this opening (G54): Qt Quick's own `own`, or through the XDG desktop portal a new one made from
    // `portal`. A new one each time, because Qt 6.12's portal dialog keeps every name its FileDialog was given and
    // suggests the first (QXdgDesktopPortalFileDialog::selectFile appends, SaveFile sends the first as current_name), so a
    // second export from one window suggested the first one's name. Qt Quick's own stays one: Qt 6.12 never deletes its
    // popup (QQuickPlatformFileDialog), so a new one would leave the last one in the window each time.
    function dialogFor(own: QtObject, portal: Component): QtObject {
        dialog.abandonDialogs();
        return FileDialogPortal.inUse() ? portal.createObject(dialog.contentItem) : own;
    }

    // The portal dialogs of the last opening go, with any answer still to come (G54 review M5). The desktop's dialog of
    // one still up stays on screen: Qt 6.12's portal dialog cannot close it.
    function abandonDialogs() {
        if (dialog.saveDialog !== null && dialog.saveDialog !== fileDialog)
            dialog.saveDialog.destroy();
        if (dialog.folderChooser !== null && dialog.folderChooser !== folderDialog)
            dialog.folderChooser.destroy();
        dialog.saveDialog = fileDialog;
        dialog.folderChooser = folderDialog;
    }

    // The save dialog answered: `answer` while it showed `folder`. A path typed into its name field is the answer, and
    // the dialog asked its "replace?" question about another name (U1).
    function choose(answer: url, folder: url) {
        const path = DialogPath.chosen(answer, folder);
        dialog.chooseFile(path, path === DialogPath.local(answer));
    }

    // `file` is the destination; `asked`: the save dialog asked about this very name before it named a file that
    // exists. The extension is added here, not by Qt (no defaultSuffix): Qt adds it to the answer after the desktop's
    // dialog asked its question about the name without it, and leaves it out for a name with a dot. When it is added
    // here, or a folder's path gets the document's name, nobody was asked about the final name, so no file of that name
    // is replaced (E15 re-review R1, R6).
    function chooseFile(file: string, asked: bool) {
        let path = file;
        if (path.endsWith("/")) {
            path += ExportController.suggestedName(dialog.docIds[0] ?? "", dialog.format);
            asked = false;
        }
        const extension = "." + dialog.format;
        const whole = path.toLowerCase().endsWith(extension);
        dialog.dest = whole ? path : path + extension;
        dialog.yes = ExportController.fileChosen(dialog.dest, asked && whole);
    }

    function arguments(): var {
        return {
            docIds: dialog.docIds,
            format: dialog.format,
            pages: dialog.pageScope === "pages" ? dialog.pages : [],
            dest: dialog.dest,
            dpi: dialog.format === "png" ? Number(dpi.text) : 0,
            keepPassword: dialog.format === "pdf" && keep.checked
        };
    }

    function startExport() {
        if (ExportController.running)
            return;
        const a = dialog.arguments();
        dialog.ticket = ExportController.claim();
        // Only this dialog's own yes may replace a file; it is used up (M2).
        ExportController.mayReplace(dialog.yes);
        dialog.yes = 0;
        // A request the controller refuses finishes at once (onFinished below shows why).
        ExportController.start(a.docIds, a.format, a.pages, a.dest, a.dpi, a.keepPassword);
        if (dialog.owner && ExportController.running)
            dialog.showProgress();
        dialog.close();
    }

    function showProgress() {
        if (dialog.toasts)
            dialog.progressToast = dialog.toasts.show(qsTr("Exporting…"), qsTr("Cancel"), true, false);
    }

    function dismissProgress() {
        if (dialog.toasts && dialog.progressToast !== 0)
            dialog.toasts.dismiss(dialog.progressToast);
        dialog.progressToast = 0;
    }

    // Shows the running export here when no other window does.
    function takeOver() {
        if (dialog.gone || !dialog.onScreen || !ExportController.running || ExportController.host !== 0)
            return;
        dialog.ticket = ExportController.claim();
        dialog.showProgress();
        if (ExportController.waitingDoc !== "")
            dialog.ask(ExportController.waitingDoc, ExportController.waitingName);
    }

    // This window or screen goes: the export runs on and another dialog shows it, an open question included.
    function handOver() {
        if (!dialog.owner)
            return;
        const ticket = dialog.ticket;
        dialog.ticket = 0;
        if (!dialog.gone) {
            dialog.dropPrompt();
            dialog.dismissProgress();
        }
        ExportController.release(ticket);
    }

    // The finish message ids of E15's `message_text` as catalogue text (SET-02); an unknown id reads "Export failed".
    function finishText(message: string): string {
        const text = ({
                exported: dialog.placeText() !== "" ? dialog.placeText() : qsTr("Exported"),
                cancelled: qsTr("Export cancelled"),
                failed: qsTr("Export failed"),
                notCached: qsTr("Some files could not be downloaded, so the export stopped."),
                textSkipped: qsTr("Some typed text is missing: it could not be laid out in time. Export again to include it."),
                incomplete: qsTr("Some pages are missing an image or part of their text."),
                templateLeftOut: qsTr("The page template could not be drawn completely. Your own writing is all there."),
                pageOutOfRange: qsTr("A selected page no longer exists."),
                passwordNeeded: qsTr("The protected document was left out: no password was given."),
                wrongPassword: qsTr("That password did not open the document."),
                approximated: qsTr("Exported. Some erasing was approximated or a page was drawn in part."),
                passwordNotKept: qsTr("This password cannot be kept on export: use a shorter one or export without protection."),
                storeGone: qsTr("Export stopped: this library was unpaired."),
                dpiTooLarge: qsTr("That resolution is too large to export; choose 600 dpi or less."),
                pageTooLarge: qsTr("This page is too large to export at this resolution; choose a lower resolution."),
                resourcesTooLarge: qsTr("This document's PDF resources are too large to export."),
                tooLarge: qsTr("This document is too large to export at once. Export fewer pages."),
                cannotWrite: qsTr("Paperline could not write to %1. Choose another folder.").arg(ExportController.result.folder ?? ""),
                diskFull: qsTr("There is not enough space in %1.").arg(ExportController.result.folder ?? ""),
                keyringLocked: qsTr("Paperline can't read the system keyring (it is locked or not available), so sync is paused. Your library stays available. Unlock the keyring and choose Sync now.")
            })[message];
        return text ?? qsTr("Export failed");
    }

    // What the last export wrote, as the controller recorded it ("" for nothing): never from the form, which may
    // already hold the next export (E15 review I3). Some of several documents are counted (M7).
    function placeText(): string {
        const written = ExportController.result;
        const place = written.place ?? "";
        if (place === "")
            return "";
        if (written.documents < written.requested)
            return qsTr("Exported %1 of %n documents to %2", "", written.requested).arg(written.documents).arg(place);
        return written.files > 1 ? qsTr("Exported %n files to %1", "", written.files).arg(place) : qsTr("Exported to %1").arg(place);
    }

    // What the written files lack beside `message` ("" for nothing): an export that failed or was stopped halfway says
    // that too (E15 re-review R3). Not a template left out when a document is missing for another reason than the user's
    // own choice: "your own writing is all there" would read as the whole story (round 3 review I3).
    function shortfall(message: string): string {
        const what = ExportController.result.shortfall ?? "";
        if (what === message || (what === "templateLeftOut" && message !== "passwordNeeded"))
            return "";
        return what;
    }

    // A result's line under the place of the files.
    function reasonText(message: string): string {
        if (message === "exported" || message === "")
            return "";
        if (message === "approximated")
            return qsTr("Some erasing was approximated or a page was drawn in part.");
        return dialog.finishText(message);
    }

    // The result toast: where the files are, then what is wrong with them or why there are no more.
    function resultText(message: string): string {
        const place = dialog.placeText();
        if (place === "")
            return dialog.finishText(message);
        return [place, dialog.reasonText(message), dialog.reasonText(dialog.shortfall(message))].filter(line => line !== "").join("\n");
    }

    // Shows how the export ended. The toast goes by itself when the user's own writing is all there and nothing failed (a
    // document the user left out is no failure, R7); anything else stays until it is closed.
    function showResult(ok: bool, message: string) {
        const normal = ["", "exported", "templateLeftOut", "passwordNeeded"];
        const stays = !normal.includes(message) || !normal.includes(dialog.shortfall(message));
        dialog.toasts.show(dialog.resultText(message), "", stays, !ok && message !== "passwordNeeded");
    }

    // Asks for the password of `docId`, named `name`.
    function ask(docId: string, name: string) {
        dialog.passwordDoc = docId;
        dialog.passwordName = name;
        dialog.prompting = true;
        dialog.open();
        password.forceActiveFocus();
    }

    // Answers the open question, once: `password`, or with `skip` "leave this document out" (the export goes on with
    // the others).
    function answerPassword(password: string, skip: bool) {
        const docId = dialog.passwordDoc;
        if (docId === "")
            return;
        dialog.passwordDoc = "";
        if (skip)
            ExportController.skipPassword(docId);
        else
            ExportController.providePassword(docId, password);
    }

    function submitPassword() {
        if (password.text === "") {
            password.forceActiveFocus();
            return;
        }
        dialog.answerPassword(password.text, false);
        dialog.endPrompt();
    }

    // The prompt goes: back to the form if the user had it open, else the dialog closes.
    function endPrompt() {
        password.text = "";
        if (!dialog.formOpen) {
            dialog.close();
            return;
        }
        dialog.prompting = false;
        dialog.forceActiveFocus();
    }

    // The question is no longer this dialog's: the prompt goes without an answer.
    function dropPrompt() {
        dialog.passwordDoc = "";
        if (dialog.prompting)
            dialog.endPrompt();
    }

    objectName: "exportDialog"
    title: dialog.prompting ? qsTr("Password needed") : qsTr("Export")

    onOpened: {
        if (dialog.prompting)
            password.forceActiveFocus();
    }
    // However the prompt closes (Escape too), a question still open is answered "leave it out" at once, so the export
    // never waits for an answer nobody can give any more (E15 review I5).
    onAboutToHide: {
        dialog.formOpen = false;
        dialog.answerPassword("", true);
    }
    onClosed: {
        dialog.prompting = false;
        password.text = "";
    }
    onOnScreenChanged: dialog.onScreen ? dialog.takeOver() : dialog.handOver()
    Component.onCompleted: dialog.takeOver()
    Component.onDestruction: {
        dialog.gone = true;
        dialog.handOver();
    }

    Connections {
        target: ExportController

        function onPasswordNeeded(docId: string, name: string) {
            // The owner asks. With no owner (a run nobody claimed) a dialog the user has open does.
            if (dialog.owner || (ExportController.host === 0 && dialog.visible))
                dialog.ask(docId, name);
        }
        function onFinished(ok: bool, message: string) {
            // No question outlives its export, in any dialog.
            dialog.dropPrompt();
            if (!dialog.owner)
                return;
            dialog.dismissProgress();
            if (dialog.toasts)
                dialog.showResult(ok, message);
        }
        function onHostChanged() {
            dialog.takeOver();
        }
        function onRunningChanged() {
            dialog.takeOver();
        }
    }

    Connections {
        target: dialog.toasts
        enabled: dialog.toasts !== null

        function onActionTriggered(toastId: int) {
            if (toastId === dialog.progressToast)
                ExportController.cancel();
        }
    }

    PlSelect {
        objectName: "formatSelect"
        visible: !dialog.prompting
        label: qsTr("Format")
        value: dialog.format
        options: [
            {
                value: "pdf",
                text: qsTr("PDF")
            },
            {
                value: "png",
                text: qsTr("PNG")
            },
            {
                value: "svg",
                text: qsTr("SVG")
            },
            {
                value: "rmdoc",
                text: qsTr("reMarkable file (.rmdoc)")
            }
        ]
        onActivated: value => {
            dialog.format = value;
            dialog.dest = "";
            dialog.yes = 0;
        }
    }

    Segmented {
        objectName: "scopeSelect"
        visible: !dialog.prompting && !dialog.several && dialog.format !== "rmdoc"
        accessibleName: qsTr("Pages to export")
        value: dialog.pageScope
        options: [
            {
                value: "document",
                text: qsTr("Whole document")
            }
        ].concat(dialog.pages.length > 0 ? [
            {
                value: "pages",
                text: qsTr("Selected pages (%1)").arg(dialog.pages.length)
            }
        ] : [])
        onActivated: value => dialog.pageScope = value
    }

    Row {
        visible: !dialog.prompting
        width: parent.width
        spacing: 8

        Text {
            objectName: "destination"
            anchors.verticalCenter: parent.verticalCenter
            width: parent.width - choose.width - 8
            elide: Text.ElideMiddle
            // A path the user chose: plain text, never markup.
            textFormat: Text.PlainText
            font: Theme.body
            color: dialog.dest === "" ? Theme.ink2 : Theme.ink
            text: dialog.dest !== "" ? dialog.dest : (dialog.several ? qsTr("Choose a folder for the %n files", "", dialog.docIds.length) : qsTr("Choose where to save"))
        }
        PlButton {
            id: choose
            objectName: "chooseDestination"
            iconName: "folder-open"
            text: qsTr("Choose…")
            onClicked: dialog.chooseDestination()
        }
    }

    PlCheckBox {
        id: keep
        objectName: "keepPassword"
        visible: !dialog.prompting && dialog.format === "pdf" && dialog.mayBeProtected
        checked: true
        text: qsTr("Keep password protection")
    }

    Row {
        visible: !dialog.prompting && dialog.format === "png"
        spacing: 8

        Text {
            anchors.verticalCenter: parent.verticalCenter
            text: qsTr("Resolution (DPI)")
            textFormat: Text.PlainText
            font: Theme.body
            color: Theme.ink
        }
        PlTextField {
            id: dpi
            objectName: "dpiField"
            width: 96
            text: "226"
            font: Theme.numeric
            accessibleName: qsTr("Resolution (DPI)")
            validator: IntValidator {
                bottom: 72
                top: 600 // MAX_DPI (OD-E15-3, CA57)
            }
        }
    }
    // CA41's 36 Mi pixel raster cap: a resolution over 600 dpi is refused with its own message (CA57).
    Text {
        objectName: "dpiTooLarge"
        visible: !dialog.prompting && dialog.format === "png" && Number(dpi.text) > 600
        width: parent.width
        wrapMode: Text.Wrap
        text: qsTr("That resolution is too large to export; choose 600 dpi or less.")
        textFormat: Text.PlainText
        font: Theme.small
        color: Theme.err
        Accessible.role: Accessible.AlertMessage
        Accessible.name: text
    }

    Column {
        objectName: "passwordRow"
        visible: dialog.prompting
        width: parent.width
        spacing: 8

        Text {
            width: parent.width
            wrapMode: Text.Wrap
            // The document's name comes from the library: plain text, never markup.
            textFormat: Text.PlainText
            text: qsTr("Enter password to open %1").arg(dialog.passwordName)
            font: Theme.body
            color: Theme.ink
        }
        PlTextField {
            id: password
            objectName: "exportPassword"
            width: parent.width
            echoMode: TextInput.Password
            placeholderText: qsTr("Password")
            accessibleName: qsTr("Password")
            onAccepted: dialog.submitPassword()
        }
    }

    buttons: [
        PlButton {
            objectName: "cancelExport"
            text: qsTr("Cancel")
            onClicked: {
                // A prompt's Cancel leaves this document out; the export goes on with the others.
                dialog.answerPassword("", true);
                if (dialog.prompting)
                    dialog.endPrompt();
                else
                    dialog.close();
            }
        },
        PlButton {
            objectName: "submitPassword"
            visible: dialog.prompting
            kind: "primary"
            text: qsTr("Export")
            enabled: password.text !== ""
            disabledReason: qsTr("Enter the password")
            onClicked: dialog.submitPassword()
        },
        PlButton {
            objectName: "startExport"
            visible: !dialog.prompting
            kind: "primary"
            text: qsTr("Export")
            enabled: dialog.dest !== "" && !ExportController.running && (dialog.format !== "png" || dpi.acceptableInput)
            disabledReason: ExportController.running ? qsTr("Another export is running") : (dialog.dest === "" ? qsTr("Choose where to save") : qsTr("Choose a resolution from 72 to 600 dpi"))
            onClicked: dialog.startExport()
        }
    ]

    FileDialog {
        id: fileDialog
        objectName: "saveDialog"
        fileMode: FileDialog.SaveFile
        nameFilters: [qsTr("%1 files (*.%2)").arg(dialog.format.toUpperCase()).arg(dialog.format)]
        onAccepted: dialog.choose(fileDialog.selectedFile, fileDialog.currentFolder)
    }

    // A save dialog and a folder dialog for one opening through the XDG desktop portal (dialogFor). Only the form's last
    // ones are answered: an abandoned one goes later than its answer may come (destroy() waits for the event loop).
    Component {
        id: portalSaveDialog

        FileDialog {
            id: portalSave
            objectName: "portalSaveDialog"
            fileMode: FileDialog.SaveFile
            nameFilters: fileDialog.nameFilters
            onAccepted: {
                if (portalSave === dialog.saveDialog)
                    dialog.choose(portalSave.selectedFile, portalSave.currentFolder);
            }
        }
    }
    Component {
        id: portalFolderDialog

        FolderDialog {
            id: portalFolder
            objectName: "portalFolderDialog"
            onAccepted: {
                if (portalFolder === dialog.folderChooser)
                    dialog.dest = DialogPath.chosen(portalFolder.selectedFolder, portalFolder.currentFolder);
            }
        }
    }

    FolderDialog {
        id: folderDialog
        objectName: "folderDialog"
        onAccepted: dialog.dest = DialogPath.chosen(folderDialog.selectedFolder, folderDialog.currentFolder)
    }
}
