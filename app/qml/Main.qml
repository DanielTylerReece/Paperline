// SPDX-License-Identifier: AGPL-3.0-or-later
// The screen components below set `root.route`, an id of this file.
pragma ComponentBehavior: Bound
import QtQuick
import Paperline
import Paperline.Style
import Paperline.Bridge

// The main window: first run, library or settings (spec §4.2). A paired installation (or one with a
// cached library) opens straight into the library, before any network (P1, P2).
Window {
    id: root

    // "firstrun" | "library" | "settings"
    property string route: SyncStatus.paired ? "library" : "firstrun"

    width: 1100
    height: 800
    minimumWidth: 840
    minimumHeight: 640
    visible: true
    title: qsTr("Paperline")
    color: Theme.bg

    onActiveChanged: {
        if (root.active)
            SyncStatus.windowFocused();
    }

    Binding {
        target: Theme
        property: "scheme"
        value: SettingsModel.theme
    }

    Connections {
        target: SyncStatus
        function onPairedChanged() {
            root.route = SyncStatus.paired ? "library" : "firstrun";
        }
    }

    Loader {
        id: screen
        objectName: "screen"
        anchors.fill: parent
        sourceComponent: root.route === "firstrun" ? firstRun : (root.route === "settings" ? settings : library)
    }

    Component {
        id: firstRun
        FirstRun {
            objectName: "firstRun"
            onFinished: root.route = "library"
        }
    }

    Component {
        id: library
        LibraryScreen {
            objectName: "library"
            onSettingsRequested: root.route = "settings"
        }
    }

    Component {
        id: settings
        SettingsScreen {
            objectName: "settings"
            onLibraryRequested: root.route = "library"
        }
    }
}
