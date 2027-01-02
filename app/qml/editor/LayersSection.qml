// SPDX-License-Identifier: AGPL-3.0-or-later
pragma ComponentBehavior: Bound
import QtQuick
import Paperline
import Paperline.Style

// Layers (spec §4.4.5 Design tab; VIEW-07, VIEW-08). Rows come from the session (E10): the page's ink layers (at most
// 64, then a "more layers" cue with the number left out), then Typed text, Highlights, Template, PDF page. In M1 only
// the view-local rows toggle (M1-OPEN-DECISIONS #8 default (a)): an ink layer's visibility is stored in the page
// file, so its eye is disabled with the layers class; the PDF page is locked. Layer names come from the file: plain
// text.
Column {
    id: section

    property var layers: []
    // Why the layer controls are off: the layers class, or the newer-format reason (VIEW-12).
    property string reason: Gates.layers

    signal layerToggled(int index, bool visible)

    function rowName(row: var): string {
        switch (row.kind) {
        case "text":
            return qsTr("Typed text");
        case "highlights":
            return qsTr("Highlights");
        case "template":
            return qsTr("Template");
        case "pdf":
            return qsTr("PDF page");
        case "more":
            return Gates.moreLayers(row.count ?? 0);
        default:
            return row.name ?? "";
        }
    }

    spacing: 8
    Accessible.role: Accessible.Grouping
    Accessible.name: qsTr("Layers")

    Item {
        width: parent.width
        height: 30

        Text {
            anchors.verticalCenter: parent.verticalCenter
            text: qsTr("Layers")
            textFormat: Text.PlainText
            font: Theme.label
            color: Theme.ink2
        }
        PlButton {
            objectName: "addLayer"
            anchors.right: parent.right
            kind: "quiet"
            size: 30
            iconName: "plus"
            toolTipText: qsTr("Add layer")
            enabled: false
            disabledReason: section.reason
        }
    }

    Repeater {
        model: section.layers

        delegate: Rectangle {
            id: row

            required property var modelData
            required property int index
            readonly property string name: section.rowName(row.modelData)
            readonly property bool more: row.modelData.kind === "more"
            readonly property bool locked: row.modelData.kind === "pdf"

            width: section.width
            height: row.more ? 30 : 38
            radius: Theme.radiusSmall
            color: row.more ? "transparent" : Theme.panel2
            Accessible.role: Accessible.ListItem
            Accessible.name: row.name

            Text {
                objectName: "layerName" + row.index
                x: 12
                anchors.verticalCenter: parent.verticalCenter
                width: parent.width - (row.more ? 24 : 60)
                text: row.name
                textFormat: Text.PlainText
                font: row.more ? Theme.small : Theme.body
                color: row.more ? Theme.ink2 : Theme.ink
                elide: Text.ElideRight
            }
            Loader {
                anchors.right: parent.right
                anchors.rightMargin: 4
                anchors.verticalCenter: parent.verticalCenter
                active: !row.more

                sourceComponent: PlButton {
                    objectName: "layerEye" + row.index
                    kind: "quiet"
                    size: 30
                    iconName: row.locked ? "lock" : (row.modelData.visible ? "eye" : "eye-off")
                    toolTipText: row.modelData.visible ? qsTr("Hide %1").arg(row.name) : qsTr("Show %1").arg(row.name)
                    enabled: row.modelData.toggleable === true
                    disabledReason: row.locked ? qsTr("The PDF page cannot be hidden in this version") : section.reason
                    onClicked: section.layerToggled(row.index, !row.modelData.visible)
                }
            }
        }
    }
}
