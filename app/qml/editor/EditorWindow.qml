// SPDX-License-Identifier: AGPL-3.0-or-later
import QtQuick
import Paperline.Style
import Paperline.Bridge

// Scaffold from Task E1; Task E14 fills it (spec §4.4). WindowManager (E10) creates one per document
// with the session as the initial property `session`.
Window {
    id: window

    required property DocumentSession session

    width: 1100
    height: 800
    minimumWidth: 840
    minimumHeight: 640
    color: Theme.bg
    title: qsTr("Paperline — %1").arg(window.session.title)
}
