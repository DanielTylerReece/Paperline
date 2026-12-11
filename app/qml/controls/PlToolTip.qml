// SPDX-License-Identifier: AGPL-3.0-or-later
import QtQuick
import QtQuick.Templates as T
import Paperline.Style

// Tooltip: ink fill, inverse text, at most 320 px wide (Task E2).
T.ToolTip {
    id: tip

    delay: 500
    margins: 6
    leftPadding: 10
    rightPadding: 10
    topPadding: 6
    bottomPadding: 6
    font: Theme.small
    width: Math.min(320, implicitContentWidth + leftPadding + rightPadding)
    // Templates size nothing themselves (a style does): as high as the (wrapped) text.
    implicitHeight: tip.contentHeight + tip.topPadding + tip.bottomPadding

    contentItem: Text {
        text: tip.text
        textFormat: Text.PlainText
        font: tip.font
        color: Theme.bg
        wrapMode: Text.Wrap
    }

    background: Rectangle {
        color: Theme.ink
        radius: Theme.radiusSmall
    }
}
