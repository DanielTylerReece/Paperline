// SPDX-License-Identifier: AGPL-3.0-or-later
import QtQuick
import Paperline
import Paperline.Style

// Preview of a link on the page (VIEW-09: URLs open in the default browser after a preview of the target; the canvas
// opens them, E13: on a click after hovering, or on a second tap on the same link). `target` is "" (nothing), a page
// link "page:<n>" (1-based, CA72) or the URL, which is printable ASCII of an allowed scheme (CA46) and is shown as
// plain text. Placed under the link, or above it near the bottom of its parent; never past the parent's sides.
Rectangle {
    id: preview

    property string target: ""
    property rect anchorRect: Qt.rect(0, 0, 0, 0)
    readonly property bool isPage: preview.target.indexOf("page:") === 0
    readonly property real below: preview.anchorRect.y + preview.anchorRect.height + 8

    visible: preview.target !== ""
    x: Math.max(8, Math.min(preview.anchorRect.x, (parent ? parent.width : 1000) - width - 8))
    y: preview.below + height > (parent ? parent.height : 800) - 8 ? Math.max(8, preview.anchorRect.y - height - 8) : preview.below
    z: 10
    width: Math.min(360, column.implicitWidth + 20)
    height: column.implicitHeight + 16
    radius: Theme.radiusControl
    color: Theme.sheet
    border.width: 1
    border.color: Theme.rule
    Accessible.role: Accessible.ToolTip
    Accessible.name: linkText.text
    Accessible.description: linkHint.visible ? linkHint.text : ""

    Column {
        id: column
        x: 10
        y: 8
        spacing: 2

        Row {
            spacing: 8

            Icon {
                anchors.verticalCenter: parent.verticalCenter
                iconName: preview.isPage ? "arrow-right" : "external-link"
                size: 16
                color: Theme.accent
            }
            Text {
                id: linkText
                objectName: "linkText"
                width: Math.min(implicitWidth, 310)
                text: preview.isPage ? qsTr("Go to page %1").arg(preview.target.slice(5)) : preview.target
                textFormat: Text.PlainText
                font: Theme.smallMedium
                color: Theme.ink
                elide: Text.ElideMiddle
            }
        }
        Text {
            id: linkHint
            objectName: "linkHint"
            visible: !preview.isPage
            leftPadding: 24
            text: qsTr("Opens in your browser")
            textFormat: Text.PlainText
            font: Theme.small
            color: Theme.ink2
        }
    }
}
