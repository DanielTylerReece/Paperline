#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Tests for scripts/check-qmlformat.sh. Run: scripts/tests/check-qmlformat.test.sh
set -euo pipefail
script="$(cd "$(dirname "$0")/.." && pwd)/check-qmlformat.sh"
real=${QMLFORMAT:-/usr/lib/qt6/bin/qmlformat}
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
cd "$dir"
failures=0

expect() { # <expected exit> <description> <args...>
  local want=$1 what=$2; shift 2
  local got=0
  "$script" "$@" >/dev/null 2>&1 || got=$?
  if [[ "$got" == "$want" ]]; then echo "ok   $what"; else echo "FAIL $what (exit $got, want $want)"; failures=$((failures + 1)); fi
}

printf 'import QtQuick\nItem {\n    width: 1\n}\n' > good.qml
printf 'import QtQuick\nItem {   width:1 }\n' > bad.qml
printf 'import QtQuick\nItem {   width:1 }\n' > -dash.qml
printf 'Item {\n' > broken.qml
printf 'notes\n' > notes.txt

export QMLFORMAT=$real
"$real" -i good.qml
expect 0 "formatted file passes" good.qml
expect 1 "unformatted file fails" bad.qml
expect 1 "file whose name starts with a dash is checked, not parsed as an option" -dash.qml
expect 0 "non-QML files are skipped" notes.txt
QMLFORMAT=/nonexistent/qmlformat expect 2 "missing qmlformat is a distinct error (exit 2), not 'not formatted'" good.qml
QMLFORMAT=/nonexistent/qmlformat expect 0 "missing qmlformat is not an error when no QML file is given" notes.txt
expect 2 "qmlformat failing on a broken file is an error, not 'not formatted'" broken.qml

git init -q -b main repo && cd repo
cp ../good.qml 'café.qml'
cp ../bad.qml 'café2.qml'
git add -A
expect 1 "no-argument mode checks non-ASCII-named tracked files (bad one found)"
out=$("$script" 2>&1 || true)
if grep -q 'café2.qml' <<<"$out" && ! grep -q 'café.qml' <<<"$out"; then echo "ok   non-ASCII path named unquoted, formatted one not flagged"; else echo "FAIL non-ASCII naming: $out"; failures=$((failures + 1)); fi

[[ "$failures" == 0 ]] || { echo "$failures failing"; exit 1; }
echo "all qmlformat tests passed"
