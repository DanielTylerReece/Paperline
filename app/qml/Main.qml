// SPDX-License-Identifier: AGPL-3.0-or-later
// The screen components below set `root.route`, an id of this file.
pragma ComponentBehavior: Bound
import QtQuick
import Paperline
import Paperline.Style
import Paperline.Bridge

// The main window: first run, library or settings (spec §4.2). A paired installation (or one with a
// cached library) opens straight into the library, before any network (P1, P2). It also holds what every export needs
// until the app quits, whichever screen or window started it (Task E15, below the screens).
Window {
    id: root

    // "firstrun" | "library" | "settings"; "" until the window is complete. Chosen once at creation (CR-E7-1): a pairing
    // made during first run keeps first run open for its tablet and paired steps until it finishes, and only an unpair
    // returns to first run.
    property string route: ""
    // The window's own toasts, as the export dialog takes them.
    readonly property alias toastHost: toasts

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

    // Exports outlive the screen or window that started them (E15 review I1): the one layout pump, which lays out the
    // typed text of every export, and a dialog and toasts that take over an export nobody else on screen shows (after a
    // change to Settings, say).
    ExportLayoutPump {
        objectName: "layoutPump"
        active: ExportController.running
    }

    Item {
        anchors.fill: parent
        // Above the place of the screen's own toast.
        anchors.bottomMargin: 64
        z: 2

        ToastHost {
            id: toasts
            objectName: "mainToasts"
        }
    }

    // Made when the first export starts, which takes time the app's start does not have to spend, and kept.
    Loader {
        id: exportHost
        objectName: "exportHost"
        active: false
        sourceComponent: ExportDialog {
            toasts: root.toastHost
        }
    }

    Connections {
        target: ExportController
        function onRunningChanged() {
            if (ExportController.running)
                exportHost.active = true;
        }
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
