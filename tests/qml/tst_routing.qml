// SPDX-License-Identifier: AGPL-3.0-or-later
import QtQuick
import QtTest
import Paperline.Bridge
import Paperline.TestSeams

// The paired half of Main.qml's routing (Task E4): a paired installation opens into the library and
// unpairing returns to first run. CR-E7-1 (Task E7): the route is chosen once at creation, so a pairing made
// during first run keeps first run open until it finishes. SyncStatus reads `paired` from the sync seam.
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

    function test_pairing_during_first_run_keeps_first_run() {
        verify(Seams.syncStatus('{"paired": false}'));
        tryCompare(SyncStatus, "paired", false);
        createMain();
        compare(window.route, "firstrun");
        const firstRun = findChild(window.contentItem, "screen").item;
        compare(firstRun.objectName, "firstRun");
        // Past the server step, as a pairing from the code step is.
        firstRun.step = 3;
        verify(Seams.syncStatus('{"paired": true}'));
        tryCompare(SyncStatus, "paired", true);
        compare(window.route, "firstrun");
        compare(findChild(window.contentItem, "screen").item, firstRun);
        firstRun.finished();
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
