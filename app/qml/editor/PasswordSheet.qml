// SPDX-License-Identifier: AGPL-3.0-or-later
import QtQuick
import QtQuick.Templates as T
import Paperline
import Paperline.Style

// Password for a protected PDF (spec §4.9 "Enter password to open <document>"; VIEW-11). The field hands its text over
// once and clears itself (spec §12.2: the password lives only in the session, E10). Escape does not dismiss it: a
// protected PDF shows nothing without its password, so Cancel closes the document instead.
Sheet {
    id: sheet

    property string documentTitle: ""
    property bool rejected: false

    signal submitted(string password)
    signal cancelled

    // An empty field is not submitted: the field takes the keyboard instead.
    function submit() {
        if (field.text === "") {
            field.forceActiveFocus();
            return;
        }
        const password = field.text;
        field.text = "";
        sheet.submitted(password);
    }

    title: qsTr("Password required")
    closePolicy: T.Popup.NoAutoClose
    onOpened: field.forceActiveFocus()
    // A sheet closed by its owner (the document opened, or the window goes) keeps nothing typed.
    onClosed: field.text = ""

    Text {
        objectName: "passwordPrompt"
        width: parent.width
        wrapMode: Text.Wrap
        text: qsTr("Enter password to open %1").arg(sheet.documentTitle)
        textFormat: Text.PlainText
        font: Theme.body
        color: Theme.ink
    }
    PlTextField {
        id: field
        objectName: "passwordField"
        width: parent.width
        echoMode: TextInput.Password
        placeholderText: qsTr("Password")
        invalid: sheet.rejected
        onAccepted: sheet.submit()
    }
    Text {
        objectName: "passwordError"
        width: parent.width
        visible: sheet.rejected
        wrapMode: Text.Wrap
        text: Gates.session("passwordRejected")
        textFormat: Text.PlainText
        font: Theme.bodyMedium
        color: Theme.err
        Accessible.role: Accessible.AlertMessage
        Accessible.name: text
    }

    buttons: [
        PlButton {
            objectName: "cancelButton"
            text: qsTr("Cancel")
            onClicked: {
                field.text = "";
                sheet.close();
                sheet.cancelled();
            }
        },
        PlButton {
            objectName: "openButton"
            kind: "primary"
            text: qsTr("Open")
            onClicked: sheet.submit()
        }
    ]
}
