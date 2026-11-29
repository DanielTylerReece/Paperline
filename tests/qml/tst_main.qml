// SPDX-License-Identifier: AGPL-3.0-or-later
import QtQuick
import QtTest
import Paperline.Style
import Paperline.Bridge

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

    function cleanup() {
        window.destroy();
        window = null;
        Theme.dark = Qt.binding(() => Application.styleHints.colorScheme === Qt.ColorScheme.Dark);
    }

    function test_title_and_minimum_size() {
        compare(window.title, "Paperline");
        compare(window.minimumWidth, 840);
        compare(window.minimumHeight, 800);
    }

    function test_version_comes_from_rust() {
        compare(AppInfo.version, "0.0.0");
        const label = findChild(window.contentItem, "versionLabel");
        compare(label.text, "Paperline 0.0.0");
    }

    function test_light_theme_colours() {
        Theme.dark = false;
        compare(window.color, Qt.color("#F4F1EA"));
        compare(findChild(window.contentItem, "desk").color, Qt.color("#E9E4D9"));
        compare(findChild(window.contentItem, "page").color, Qt.color("#FFFFFF"));
    }

    function test_dark_theme_colours() {
        Theme.dark = true;
        compare(window.color, Qt.color("#1B1A18"));
        compare(findChild(window.contentItem, "desk").color, Qt.color("#141311"));
        compare(findChild(window.contentItem, "page").color, Qt.color("#FFFFFF"));
    }

    function test_canvas_holds_the_rust_mesh() {
        const canvas = findChild(window.contentItem, "canvas");
        compare(canvas.vertexCount, 252);
        compare(canvas.indexCount, 378);
    }
}
