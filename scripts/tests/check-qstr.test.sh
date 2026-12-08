#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Self-test of scripts/check-qstr.sh (Task E2).
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
pass=0
fail() { echo "FAIL $1" >&2; exit 1; }
expect() { # expect <exit code> <name> <qml body>
  printf 'import QtQuick\nItem {\n%s\n}\n' "$3" >"$tmp/$2.qml"
  local rc=0
  bash "$root/scripts/check-qstr.sh" "$tmp/$2.qml" 2>/dev/null || rc=$?
  ((rc == $1)) || fail "$2: exit $rc, expected $1"
  pass=$((pass + 1))
}
expect 1 bare_text '    property string text: "Open"'
expect 0 wrapped_text '    property string text: qsTr("Open")'
expect 0 empty_text '    property string text: ""'
expect 0 object_name '    objectName: "library"'
expect 1 accessible_name '    Accessible.name: "Close"'
expect 1 reason '    property string disabledReason: "Not yet"'
expect 1 object_literal '    property var items: [{ text: "Rename", enabled: false }]'
expect 0 object_literal_wrapped '    property var items: [{ text: qsTr("Rename"), enabled: false }]'
expect 0 symbol_only '    property string keys: "↵"'
# The keys of the E2 controls' own API (Segmented.options toolTip, Chip suffix, PlSelect.options reason, Toast).
expect 1 segment_tooltip '    property var options: [{ value: "grid", iconName: "layout-grid", toolTip: "Grid view" }]'
expect 1 chip_suffix '    property string suffix: "of two"'
expect 1 option_reason '    property var options: [{ value: "a", text: qsTr("A"), enabled: false, reason: "Not yet" }]'
expect 1 toast_action '    property string actionText: "Retry"'
expect 0 segment_tooltip_wrapped '    property var options: [{ value: "grid", iconName: "layout-grid", toolTip: qsTr("Grid view") }]'
# Literals that do not follow the colon directly.
expect 1 readonly_property '    readonly property string text: "Open"'
expect 1 ternary_branch '    property string text: open ? "Open" : qsTr("Close")'
expect 1 ternary_other_branch '    property string text: open ? qsTr("Open") : "Close"'
expect 1 arg_literal '    property string text: qsTr("%1 pages").arg("many")'
expect 1 return_in_block $'    property string text: {\n        if (open)\n            return "Open";\n        return qsTr("Close");\n    }'
expect 1 multiline_object $'    property var options: [\n        {\n            value: "grid",\n            toolTip: "Grid view"\n        }\n    ]'
# Literals a user-visible line may hold: id comparisons, case labels, subscripts, other keys, disambiguations.
expect 0 comparison '    property string text: kind === "tag" ? qsTr("Tag") : qsTr("Filter")'
expect 0 comparison_left '    property string text: "tag" !== kind ? qsTr("Filter") : qsTr("Tag")'
expect 0 other_keys '    property var options: [{ value: "grid", iconName: "layout-grid", text: qsTr("Grid") }]'
expect 0 disambiguation '    property string text: qsTr("Open", "verb")'
expect 0 plural '    property string text: qsTr("%n page(s)", "", count)'
expect 0 switch_in_block $'    property string text: {\n        switch (kind) {\n        case "tag":\n            return qsTr("Tag");\n        }\n        return item["label"] === undefined ? "" : qsTr("Item");\n    }'
expect 0 block_closes $'    property string text: {\n        return qsTr("Open");\n    }\n    objectName: "after"'
echo "check-qstr self-test: $pass passed"
