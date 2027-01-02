// SPDX-License-Identifier: AGPL-3.0-or-later
import QtQuick
import QtTest
import Paperline.Style
import Paperline.Bridge
import Paperline.TestSeams

TestCase {
    id: testCase
    name: "MainWindow"

    property var window: null

    function init() {
        const component = Qt.createComponent("Paperline", "Main", Component.PreferSynchronous);
        verify(component.status === Component.Ready, component.errorString());
        window = component.createObject(null, {
            visible: false
        });
        verify(window !== null);
    }

    // Runs after a failed init() too, when there is no window: Theme must be restored either way.
    function cleanup() {
        Theme.scheme = "system";
        if (window !== null) {
            window.destroy();
            window = null;
        }
    }

    function test_title_and_minimum_size() {
        compare(window.title, "Paperline");
        compare(window.minimumWidth, 840);
        compare(window.minimumHeight, 640);
    }

    function test_version_comes_from_rust() {
        verify(Qt.application.version !== "", "tst_qml sets Qt.application.version");
        compare(AppInfo.version, Qt.application.version);
        verify(AppInfo.sourceUrl.indexOf("https://github.com/") === 0);
        verify(AppInfo.qtVersion.length > 0);
    }

    function test_an_unpaired_installation_opens_first_run() {
        compare(SyncStatus.paired, false);
        compare(window.route, "firstrun");
        compare(findChild(window.contentItem, "screen").item.objectName, "firstRun");
    }

    function test_routes_switch_screens() {
        window.route = "settings";
        compare(findChild(window.contentItem, "screen").item.objectName, "settings");
        window.route = "library";
        compare(findChild(window.contentItem, "screen").item.objectName, "library");
    }

    function test_theme_scheme_follows_the_setting_and_drives_dark() {
        compare(Theme.scheme, SettingsModel.theme, "Main binds Theme.scheme to the Appearance setting");
        Theme.scheme = "light";
        compare(window.color, Qt.color("#F4F1EA"));
        Theme.scheme = "dark";
        compare(Theme.dark, true);
        compare(window.color, Qt.color("#1B1A18"));
        compare(Theme.paper, Qt.color("#FFFFFF"));
    }

    function test_seams_are_on() {
        verify(Seams.enabled());
    }

    function benchmark_Main_create() {
        const component = Qt.createComponent("Paperline", "Main", Component.PreferSynchronous);
        component.createObject(null, {
            visible: false
        }).destroy();
    }
}
