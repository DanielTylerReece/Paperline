// SPDX-License-Identifier: AGPL-3.0-or-later
import QtQuick
import QtQuick.Controls.impl
import Paperline.Style

// An icon from Paperline.Style's resources, recoloured to `color` (spec §4.1: Lucide, 18 px, stroke 1.75, inheriting
// the text colour). IconImage (Qt Quick Controls' own icon item) recolours on the CPU once per size and colour, so it
// works in every scene-graph backend; it is not documented public API, which is why only this file uses it (the
// fallback is MultiEffect colourisation). Decorative unless accessibleName is set.
IconImage {
    id: icon

    property string iconName: ""
    property int size: Theme.iconSize
    property string accessibleName: ""

    width: icon.size
    height: icon.size
    sourceSize: Qt.size(icon.size, icon.size)
    fillMode: Image.PreserveAspectFit
    source: icon.iconName === "" ? "" : "qrc:/qt/qml/Paperline/Style/icons/" + icon.iconName + ".svg"
    color: Theme.ink
    Accessible.role: Accessible.Graphic
    Accessible.name: icon.accessibleName
    Accessible.ignored: icon.accessibleName === ""
}
