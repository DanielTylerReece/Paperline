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

    // "firstrun" | "library" | "settings"; "" until the window is complete. Chosen once at creation (CR-E7-1): a pairing
    // made during first run keeps first run open for its tablet and paired steps until it finishes, and only an unpair
    // returns to first run.
    property string route: ""

    width: 1100
    height: 800
    minimumWidth: Theme.minWindowWidth
    minimumHeight: Theme.minWindowHeight
    visible: true
    title: qsTr("Paperline")
    color: Theme.bg

    Component.onCompleted: root.route = SyncStatus.paired ? "library" : "firstrun"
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
            if (!SyncStatus.paired)
                root.route = "firstrun";
        }
    }

    Loader {
        id: screen
        objectName: "screen"
        anchors.fill: parent
        // Nothing before the route is chosen (a library screen built and dropped at once would be wasted work).
        sourceComponent: root.route === "firstrun" ? firstRun : (root.route === "settings" ? settings : (root.route === "library" ? library : null))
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
