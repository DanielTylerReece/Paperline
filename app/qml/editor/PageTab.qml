// SPDX-License-Identifier: AGPL-3.0-or-later
pragma ComponentBehavior: Bound
import QtQuick
import Paperline
import Paperline.Style

// The inspector's Page tab (spec §4.4.5: page number and short id; template select (note pages); paper size
// (read-only); background visibility; page tags; transcription status; Duplicate, Delete, Export page). `pageInfo` is
// E10's map of the current page (strings). The template select, Duplicate and Delete are disabled with the pages
// class; "Show template" toggles the view-local template (TPL-02, VIEW-08); transcription is M2. Template names and
// tags come from the file: plain text.
Column {
    id: page

    property var pageInfo: ({})
    property bool templateHidden: false
    // Whether export is connected (E15); until then Export page is disabled and says why.
    property bool exportAvailable: false
    readonly property string kind: page.pageInfo.kind ?? "note"
    readonly property string template: page.pageInfo.template ?? ""
    readonly property var tags: (page.pageInfo.tags ?? "") === "" ? [] : page.pageInfo.tags.split(", ")

    signal templateToggled(bool hidden)
    signal exportPageRequested

    // A template as the tab shows it: "Blank" without one, "Methods template" for a Methods reference (`<uuid>:p`).
    function templateLabel(name: string): string {
        if (name === "")
            return qsTr("Blank");
        if (/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}:p$/.test(name))
            return qsTr("Methods template");
        return name;
    }

    spacing: 16
    Accessible.role: Accessible.Pane
    Accessible.name: qsTr("Page")

    Grid {
        width: parent.width
        columns: 2
        columnSpacing: 12
        rowSpacing: 10
        verticalItemAlignment: Grid.AlignVCenter

        Text {
            width: 96
            text: qsTr("Page")
            textFormat: Text.PlainText
            font: Theme.label
            color: Theme.ink2
        }
        Text {
            objectName: "pageNumber"
            width: page.width - 108
            text: page.pageInfo.number !== undefined ? qsTr("%1 · %2").arg(page.pageInfo.number).arg((page.pageInfo.pageId ?? "").slice(0, 8)) : ""
            textFormat: Text.PlainText
            font: Theme.numeric
            color: Theme.ink
            elide: Text.ElideRight
            Accessible.role: Accessible.StaticText
            Accessible.name: text
        }
        Text {
            width: 96
            text: qsTr("Template")
            textFormat: Text.PlainText
            font: Theme.label
            color: Theme.ink2
        }
        PlSelect {
            objectName: "templateSelect"
            width: page.width - 108
            enabled: false
            disabledReason: Gates.pages
            label: qsTr("Template")
            value: "current"
            options: [
                {
                    value: "current",
                    text: page.kind !== "note" ? qsTr("PDF page") : page.templateLabel(page.template)
                }
            ]
        }
        Text {
            width: 96
            text: qsTr("Paper size")
            textFormat: Text.PlainText
            font: Theme.label
            color: Theme.ink2
        }
        Text {
            objectName: "paperSize"
            width: page.width - 108
            text: page.pageInfo.size !== undefined ? qsTr("%1 · %2").arg(page.pageInfo.size).arg(page.pageInfo.sizeMm ?? "") : ""
            textFormat: Text.PlainText
            font: Theme.body
            color: Theme.ink
            wrapMode: Text.Wrap
            Accessible.role: Accessible.StaticText
            Accessible.name: text
        }
        Text {
            width: 96
            text: qsTr("Transcription")
            textFormat: Text.PlainText
            font: Theme.label
            color: Theme.ink2
        }
        Text {
            objectName: "transcription"
            width: page.width - 108
            text: qsTr("Not transcribed")
            textFormat: Text.PlainText
            font: Theme.body
            color: Theme.ink
            Accessible.role: Accessible.StaticText
            Accessible.name: text
        }
    }

    PlCheckBox {
        id: showTemplate
        objectName: "showTemplate"
        // Note pages with a template only: a PDF page's background is the PDF (VIEW-08).
        visible: page.kind === "note" && page.template !== ""
        text: qsTr("Show template")
        checked: !page.templateHidden
        onToggled: page.templateToggled(!showTemplate.checked)
    }

    Column {
        width: parent.width
        spacing: 8
        visible: page.tags.length > 0

        Text {
            text: qsTr("Tags")
            textFormat: Text.PlainText
            font: Theme.label
            color: Theme.ink2
        }
        Flow {
            width: parent.width
            spacing: 6

            Repeater {
                model: page.tags

                delegate: Chip {
                    id: tag

                    required property string modelData
                    required property int index
                    objectName: "pageTag" + tag.index
                    kind: "tag"
                    text: tag.modelData
                }
            }
        }
    }

    Row {
        spacing: 8

        PlButton {
            objectName: "duplicatePage"
            iconName: "copy"
            text: qsTr("Duplicate")
            enabled: false
            disabledReason: Gates.pages
        }
        PlButton {
            objectName: "deletePage"
            iconName: "trash-2"
            text: qsTr("Delete")
            danger: true
            enabled: false
            disabledReason: Gates.pages
        }
    }
    PlButton {
        objectName: "exportPage"
        iconName: "share"
        text: qsTr("Export page")
        enabled: page.exportAvailable
        disabledReason: Gates.exportUnavailable
        onClicked: page.exportPageRequested()
    }
}
