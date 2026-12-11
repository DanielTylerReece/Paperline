// SPDX-License-Identifier: AGPL-3.0-or-later
import QtQuick
import QtTest
import Paperline.Bridge
import Paperline.TestSeams

// The paired half of Main.qml's routing (Task E4): a paired installation opens into the library and
// unpairing returns to first run. SyncStatus reads `paired` from the sync seam.
TestCase {
    id: testCase
    name: "Routing"

    property var window: null

    function createMain() {
        const component = Qt.createComponent("Paperline", "Main", Component.PreferSynchronous);
        verify(component.status === Component.Ready, component.errorString());
        window = component.createObject(null, {
            visible: false
        });
        verify(window !== null);
    }

    function cleanup() {
        verify(Seams.syncStatus('{"paired": false}'));
        tryCompare(SyncStatus, "paired", false);
        if (window !== null) {
            window.destroy();
            window = null;
        }
    }

    function test_a_paired_installation_opens_the_library() {
        verify(Seams.syncStatus('{"paired": true}'));
        tryCompare(SyncStatus, "paired", true);
        createMain();
        compare(window.route, "library");
    }

    function test_unpairing_returns_to_first_run() {
        verify(Seams.syncStatus('{"paired": true}'));
        tryCompare(SyncStatus, "paired", true);
        createMain();
        compare(window.route, "library");
        verify(Seams.syncStatus('{"paired": false}'));
        tryCompare(window, "route", "firstrun");
    }
}
