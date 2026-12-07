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
echo "check-qstr self-test: $pass passed"
