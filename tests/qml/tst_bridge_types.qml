// SPDX-License-Identifier: AGPL-3.0-or-later
import QtQuick
import QtTest
import Paperline.Bridge

// Lint probe for the Paperline.Bridge qmltypes post-processing (Task E1). Touching a member of a
// bridge QString property must lint as QML's builtin string; without scripts/fix-bridge-qmltypes.sh
// qmllint_tests fails on this file. tst_qml also runs it.
TestCase {
    name: "BridgeValueTypes"

    function test_a_bridge_string_is_a_builtin_string() {
        verify(AppInfo.version.length > 0);
        compare(typeof AppInfo.version, "string");
    }
}
