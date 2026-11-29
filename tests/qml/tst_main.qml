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

    // Runs after a failed init() too, when there is no window: Theme must be restored either way.
    function cleanup() {
        Theme.dark = Qt.binding(() => Application.styleHints.colorScheme === Qt.ColorScheme.Dark);
        if (window !== null) {
            window.destroy();
            window = null;
        }
    }

    function test_title_and_minimum_size() {
        compare(window.title, "Paperline");
        compare(window.minimumWidth, 840);
        compare(window.minimumHeight, 800);
    }

    function test_version_comes_from_rust() {
        // Qt.application.version is the Cargo workspace version, set by tests/qml/tst_qml.cpp.
        verify(Qt.application.version !== "", "tst_qml sets Qt.application.version");
        compare(AppInfo.version, Qt.application.version);
        const label = findChild(window.contentItem, "versionLabel");
        compare(label.text, "Paperline " + AppInfo.version);
    }

    function test_page_fits_the_desk() {
        const desk = findChild(window.contentItem, "desk");
        const page = findChild(window.contentItem, "page");
        // The window is hidden, so it never resizes its content item: size that directly.
        for (const size of [[1100, 800], [840, 2000], [2400, 800]]) {
            window.contentItem.width = size[0];
            window.contentItem.height = size[1];
            const at = " at " + size[0] + "x" + size[1];
            compare(desk.width, size[0] - 48, "desk fills the content item" + at);
            verify(page.width <= desk.width - 48, "page width " + page.width + " fits" + at);
            verify(page.height <= desk.height - 48, "page height " + page.height + " fits" + at);
            verify(page.width === desk.width - 48 || page.height === desk.height - 48, "page fills one side" + at);
            fuzzyCompare(page.width / page.height, 3 / 4, 1e-9);
        }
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
