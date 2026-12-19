// SPDX-License-Identifier: AGPL-3.0-or-later
pragma ComponentBehavior: Bound
import QtQuick
import Paperline
import Paperline.Style

// The inspector's Info tab (spec §4.4.5: kind, pages, created, modified, last opened, size, location path, tags,
// favourite, sync state, server, content format version, and an "Approximate text layout" note when the document has
// typed text, §8.9). `docInfo` is E10's map (strings; dates in ms), `details` LibraryModel.detailsOf (location,
// pinned, inTrash: E5). Names, tags, the server, the EPUB title and authors come from outside the app: plain text.
Column {
    id: info

    property var docInfo: ({})
    property var details: ({})
    property string serverLabel: ""

    // A label and its value; the value Text carries `valueName` as its objectName.
    component InfoRow: Row {
        id: infoRow

        required property string label
        required property string value
        required property string valueName

        width: parent ? parent.width : 0
        spacing: 12

        Text {
            width: 96
            text: infoRow.label
            textFormat: Text.PlainText
            font: Theme.label
            color: Theme.ink2
            wrapMode: Text.Wrap
        }
        Text {
            objectName: infoRow.valueName
            width: infoRow.width - 108
            text: infoRow.value
            textFormat: Text.PlainText
            font: Theme.body
            color: Theme.ink
            wrapMode: Text.Wrap
            Accessible.role: Accessible.StaticText
            Accessible.name: qsTr("%1: %2").arg(infoRow.label).arg(text)
        }
    }

    // The document kind as the user reads it (E10 sends Notebook, PDF or EPUB).
    function kindLabel(type: string): string {
        switch (type) {
        case "Notebook":
            return qsTr("Notebook");
        case "PDF":
            return qsTr("PDF");
        case "EPUB":
            return qsTr("EPUB");
        default:
            return "";
        }
    }

    // Where the document is: "Library" at the root, "Library / <folders>" inside them, "Trash" there.
    function locationLabel(where: var): string {
        if (where.inTrash === true)
            return qsTr("Trash");
        const path = where.location ?? "";
        return path === "" ? qsTr("Library") : qsTr("Library / %1").arg(path);
    }

    spacing: 12
    Accessible.role: Accessible.Pane
    Accessible.name: qsTr("Info")

    InfoRow {
        label: qsTr("Kind")
        value: info.kindLabel(info.docInfo.type ?? "")
        valueName: "kind"
    }
    InfoRow {
        label: qsTr("Pages")
        value: info.docInfo.pages ?? ""
        valueName: "pages"
    }
    InfoRow {
        label: qsTr("Created")
        value: Gates.dateTime(Number(info.docInfo.created ?? 0))
        valueName: "created"
    }
    InfoRow {
        label: qsTr("Modified")
        value: Gates.dateTime(Number(info.docInfo.modified ?? 0))
        valueName: "modified"
    }
    InfoRow {
        label: qsTr("Last opened")
        value: Gates.dateTime(Number(info.docInfo.lastOpened ?? 0))
        valueName: "lastOpened"
    }
    InfoRow {
        label: qsTr("Size")
        value: info.docInfo.sizeBytes !== undefined ? Gates.dataSize(Number(info.docInfo.sizeBytes)) : ""
        valueName: "size"
    }
    InfoRow {
        label: qsTr("Location")
        value: info.details.location !== undefined ? info.locationLabel(info.details) : ""
        valueName: "location"
    }
    InfoRow {
        label: qsTr("Tags")
        value: info.docInfo.tags ?? ""
        valueName: "tags"
    }
    InfoRow {
        label: qsTr("Favourite")
        value: info.details.pinned === undefined ? "" : (info.details.pinned ? qsTr("Yes") : qsTr("No"))
        valueName: "favourite"
    }
    InfoRow {
        label: qsTr("Sync")
        value: qsTr("Read-only · no pending changes")
        valueName: "syncState"
    }
    InfoRow {
        label: qsTr("Server")
        value: info.serverLabel
        valueName: "server"
    }
    InfoRow {
        label: qsTr("Content format")
        value: info.docInfo.formatVersion ?? ""
        valueName: "formatVersion"
    }
    InfoRow {
        visible: (info.docInfo.title ?? "") !== ""
        label: qsTr("Title")
        value: info.docInfo.title ?? ""
        valueName: "epubTitle"
    }
    InfoRow {
        visible: (info.docInfo.authors ?? "") !== ""
        label: qsTr("Authors")
        value: info.docInfo.authors ?? ""
        valueName: "epubAuthors"
    }

    // VIEW-12: written by newer tablet software.
    Text {
        objectName: "newerFormat"
        width: parent.width
        visible: (info.docInfo.formatNote ?? "") === "newerFormat"
        text: Gates.session("newerFormat")
        textFormat: Text.PlainText
        font: Theme.bodyMedium
        color: Theme.err
        wrapMode: Text.Wrap
        Accessible.role: Accessible.StaticText
        Accessible.name: text
    }

    // §8.9: typed text is laid out with open fonts.
    Rectangle {
        objectName: "approximateNote"
        width: parent.width
        height: note.implicitHeight + 24
        visible: (info.docInfo.approximateTextLayout ?? "") === "true"
        radius: Theme.radiusRail
        color: Theme.panel2
        Accessible.role: Accessible.Note
        Accessible.name: noteTitle.text
        Accessible.description: noteBody.text

        Column {
            id: note
            x: 12
            y: 12
            width: parent.width - 24
            spacing: 4

            Text {
                id: noteTitle
                width: parent.width
                text: qsTr("Approximate text layout")
                textFormat: Text.PlainText
                font: Theme.bodyStrong
                color: Theme.ink
                wrapMode: Text.Wrap
            }
            Text {
                id: noteBody
                width: parent.width
                text: qsTr("Typed text is laid out with open fonts, so its line breaks can differ from the tablet's. The text itself is unchanged.")
                textFormat: Text.PlainText
                font: Theme.small
                color: Theme.ink2
                wrapMode: Text.Wrap
            }
        }
    }
}
