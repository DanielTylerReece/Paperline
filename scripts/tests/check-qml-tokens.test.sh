#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Self-test of scripts/check-qml-tokens.sh (Task E2).
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mkdir -p "$tmp/Style"
pass=0
fail() { echo "FAIL $1" >&2; exit 1; }
expect() { # expect <exit code> <relative path> <qml body>
  printf 'import QtQuick\nItem {\n%s\n}\n' "$3" >"$tmp/$2"
  local rc=0
  bash "$root/scripts/check-qml-tokens.sh" "$tmp/$2" 2>/dev/null || rc=$?
  ((rc == $1)) || fail "$2: exit $rc, expected $1"
  pass=$((pass + 1))
}
expect 1 hex.qml '    property color c: "#FF0000"'
expect 1 short_hex.qml '    property color c: "#f00"'
expect 1 rgba.qml '    property color c: Qt.rgba(1, 0, 0, 1)'
expect 1 lighter.qml '    property color c: Qt.lighter("red")'
expect 1 named.qml '    property color c: "white"'
expect 0 token.qml '    property color c: Theme.ink'
expect 0 transparent.qml '    property color c: "transparent"'
expect 0 Style/Theme.qml '    property color c: "#FFFFFF"'
# Any SVG colour name on a colour property, not a fixed list.
expect 1 lightgray.qml '    Rectangle { color: "lightgray" }'
expect 1 teal.qml '    Rectangle { border.color: "teal" }'
expect 1 suffix_color.qml '    Text { linkColor: "navy" }'
expect 1 ternary.qml '    Rectangle { color: hovered ? Theme.panel2 : "red" }'
expect 1 qt_color.qml '    property var c: Qt.color("red")'
expect 1 object_key.qml '    property var swatches: [{ id: "x", color: "orange" }]'
expect 1 block.qml $'    Rectangle {\n        color: {\n            if (hovered)\n                return "red";\n            return Theme.ink;\n        }\n    }'
expect 0 comparison.qml '    Rectangle { color: kind === "tag" ? Theme.accentSoft : "transparent" }'
expect 0 not_a_colour.qml '    property string pen: "white"'
expect 0 block_closes.qml $'    Rectangle {\n        color: {\n            return Theme.ink;\n        }\n        objectName: "red"\n    }'
# ColorAnimation's to/from are colour values; a searched id array is not a colour.
expect 1 animation_to.qml '    ColorAnimation { to: "red" }'
expect 1 animation_from.qml $'    ColorAnimation on color {\n        from: "white"\n        duration: 120\n    }'
expect 1 animation_block_to.qml $'    Rectangle {\n        Behavior on color {\n            ColorAnimation {\n                to: "red"\n            }\n        }\n    }'
expect 0 animation_token.qml '    ColorAnimation { to: Theme.accent; duration: Theme.fadeMs }'
expect 0 not_an_animation.qml $'    NumberAnimation {\n        property: "opacity"\n        to: 1\n    }'
expect 0 searched_ids.qml '    Rectangle { color: ["error", "failed"].includes(state) ? Theme.err : Theme.ink }'
expect 0 searched_ids_index.qml '    Rectangle { color: ["error", "failed"].indexOf(state) >= 0 ? Theme.err : "transparent" }'
expect 1 searched_then_named.qml '    Rectangle { color: ["error"].includes(state) ? "red" : Theme.ink }'
# Other colour properties and keys on a shared line (the review's probe patterns).
expect 1 shape_stroke.qml '    ShapePath { strokeColor: "red" }'
expect 1 property_changes.qml '    PropertyChanges { target: r; color: "red" }'
expect 1 gradient_stop.qml $'    GradientStop {\n        position: 0\n        color: "red"\n    }'
expect 0 palette_lookup.qml '    Rectangle { color: Theme.penPalette.find(p => p.id === "blue").color }'
expect 0 model_colour.qml '    Rectangle { color: Qt.color(modelData.color) }'
expect 0 other_key_same_line.qml '    PropertyChanges { target: r; state: "busy"; color: Theme.ink }'
echo "check-qml-tokens self-test: $pass passed"
