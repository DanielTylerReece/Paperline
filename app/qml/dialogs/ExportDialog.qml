// SPDX-License-Identifier: AGPL-3.0-or-later
import QtQuick
import QtQuick.Dialogs
import Paperline
import Paperline.Style
import Paperline.Bridge

// Export (spec §4.9; EXP-01..05; §8.10): format PDF / PNG / SVG / RMDOC, scope (document or selected pages),
// destination (a file for one document, a folder for several; PNG and SVG write one file per page beside the
// chosen name), "Keep password protection", PNG DPI (default 226, at most 600: OD-E15-3). Progress is a toast with Cancel; the dialog can
// close while the export runs. The layout pump lays out typed text for the export on this window's GUI thread.
//
// Several windows each hold one of these dialogs (the library and every document window). The dialog that started
// the running export (`owner`) shows its progress toast, its result and its password prompts; a dialog the user has
// open shows a password prompt too. When the owner goes away mid-export (its window closed), the export goes on: a
// prompt it showed is answered "skip" so the export never waits on a window that is gone.
Sheet {
    id: dialog

    property ToastHost toasts: null
    property var docIds: []
    property var pages: []
    property string format: "pdf"
    property string dest: ""
    property int progressToast: 0
    property string passwordDoc: ""
    property string passwordName: ""
    // This dialog started the running export.
    property bool owner: false
    readonly property bool several: dialog.docIds.length > 1

    function openFor(docIds: var, pages: var, format: string) {
        dialog.docIds = docIds;
        dialog.pages = pages;
        dialog.format = format;
        dialog.dest = "";
        dialog.open();
    }

    function arguments(): var {
        return {
            docIds: dialog.docIds,
            format: dialog.format,
            pages: scope.value === "pages" ? dialog.pages : [],
            dest: dialog.dest,
            dpi: dialog.format === "png" ? Number(dpi.text) : 0,
            keepPassword: dialog.format === "pdf" && keep.checked
        };
    }

    function startExport() {
        if (ExportController.running)
            return;
        const a = dialog.arguments();
        dialog.owner = true;
        // A request the controller refuses finishes at once (onFinished below shows why and clears owner).
        ExportController.start(a.docIds, a.format, a.pages, a.dest, a.dpi, a.keepPassword);
        if (dialog.owner && ExportController.running && dialog.toasts)
            dialog.progressToast = dialog.toasts.show(qsTr("Exporting…"), qsTr("Cancel"), true, false);
        dialog.close();
    }

    // The finish message ids of E15's `message_text` as catalogue text (SET-02); an unknown id reads "Export failed".
    function finishText(message: string): string {
        const text = ({
                exported: qsTr("Exported to %1").arg(dialog.dest),
                cancelled: qsTr("Export cancelled"),
                failed: qsTr("Export failed"),
                notCached: qsTr("Some files could not be downloaded, so the export stopped."),
                textSkipped: qsTr("Some typed text was left out because the window closed during the export"),
                pageOutOfRange: qsTr("A selected page no longer exists."),
                passwordNeeded: qsTr("Export failed"),
                approximated: qsTr("Exported. Some erasing was approximated or a page was drawn in part."),
                passwordNotKept: qsTr("This password cannot be kept on export: use a shorter one or export without protection."),
                storeGone: qsTr("Export stopped: this library was unpaired."),
                dpiTooLarge: qsTr("That resolution is too large to export; choose 600 dpi or less."),
                pageTooLarge: qsTr("This page is too large to export at this resolution; choose a lower resolution."),
                resourcesTooLarge: qsTr("This document's PDF resources are too large to export."),
                keyringLocked: qsTr("Paperline can't read the system keyring (it is locked or not available), so sync is paused. Your library stays available. Unlock the keyring and choose Sync now.")
            })[message];
        return text ?? qsTr("Export failed");
    }

    // Answers the shown password prompt with `password`, or skips the document when it is empty and `skip` is set.
    function answerPassword(password: string, skip: bool) {
        if (dialog.passwordDoc === "")
            return;
        if (skip)
            ExportController.skipPassword(dialog.passwordDoc);
        else
            ExportController.providePassword(dialog.passwordDoc, password);
        dialog.passwordDoc = "";
        dialog.passwordName = "";
    }

    objectName: "exportDialog"
    title: dialog.passwordDoc !== "" ? qsTr("Password needed") : qsTr("Export")

    Component.onDestruction: {
        // The window closed mid-export: the export goes on, but never waits on a prompt nobody can answer.
        if (dialog.owner && dialog.passwordDoc !== "")
            ExportController.skipPassword(dialog.passwordDoc);
    }

    ExportLayoutPump {
        objectName: "layoutPump"
        active: ExportController.running
    }

    Connections {
        target: ExportController

        function onPasswordNeeded(docId: string, name: string) {
            if (!dialog.owner && !dialog.visible)
                return;
            dialog.passwordDoc = docId;
            dialog.passwordName = name;
            dialog.open();
        }
        function onFinished(ok: bool, message: string) {
            if (!dialog.owner)
                return;
            dialog.owner = false;
            if (dialog.passwordDoc !== "") {
                dialog.passwordDoc = "";
                dialog.passwordName = "";
                dialog.close();
            }
            if (!dialog.toasts)
                return;
            dialog.toasts.dismiss(dialog.progressToast);
            dialog.progressToast = 0;
            dialog.toasts.show(dialog.finishText(message), "", !ok, !ok);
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
        visible: dialog.passwordDoc === ""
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
        }
    }

    Segmented {
        id: scope
        objectName: "scopeSelect"
        visible: dialog.passwordDoc === "" && !dialog.several && dialog.format !== "rmdoc"
        accessibleName: qsTr("Pages to export")
        value: dialog.pages.length > 0 ? "pages" : "document"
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
        onActivated: value => scope.value = value
    }

    Row {
        visible: dialog.passwordDoc === ""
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
            onClicked: dialog.several ? folderDialog.open() : fileDialog.open()
        }
    }

    PlCheckBox {
        id: keep
        objectName: "keepPassword"
        visible: dialog.passwordDoc === "" && dialog.format === "pdf"
        checked: true
        text: qsTr("Keep password protection")
    }

    Row {
        visible: dialog.passwordDoc === "" && dialog.format === "png"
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
        visible: dialog.passwordDoc === "" && dialog.format === "png" && Number(dpi.text) > 600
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
        visible: dialog.passwordDoc !== ""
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
            onAccepted: {
                dialog.answerPassword(password.text, false);
                password.text = "";
                dialog.close();
            }
        }
    }

    buttons: [
        PlButton {
            objectName: "cancelExport"
            text: qsTr("Cancel")
            onClicked: {
                // A prompt's Cancel leaves this document out; the export goes on with the others.
                dialog.answerPassword("", true);
                password.text = "";
                dialog.close();
            }
        },
        PlButton {
            objectName: "submitPassword"
            visible: dialog.passwordDoc !== ""
            kind: "primary"
            text: qsTr("Export")
            enabled: password.text !== ""
            disabledReason: qsTr("Enter the password")
            onClicked: {
                dialog.answerPassword(password.text, false);
                password.text = "";
                dialog.close();
            }
        },
        PlButton {
            objectName: "startExport"
            visible: dialog.passwordDoc === ""
            kind: "primary"
            text: qsTr("Export")
            enabled: dialog.dest !== "" && !ExportController.running && (dialog.format !== "png" || dpi.acceptableInput)
            disabledReason: ExportController.running ? qsTr("Another export is running") : (dialog.dest === "" ? qsTr("Choose where to save") : qsTr("Choose a resolution from 72 to 600 dpi"))
            onClicked: dialog.startExport()
        }
    ]

    FileDialog {
        id: fileDialog
        fileMode: FileDialog.SaveFile
        defaultSuffix: dialog.format
        nameFilters: [qsTr("%1 files (*.%2)").arg(dialog.format.toUpperCase()).arg(dialog.format)]
        onAccepted: dialog.dest = decodeURIComponent(fileDialog.selectedFile.toString().replace(/^file:\/\//, ""))
    }

    FolderDialog {
        id: folderDialog
        onAccepted: dialog.dest = decodeURIComponent(folderDialog.selectedFolder.toString().replace(/^file:\/\//, ""))
    }
}
