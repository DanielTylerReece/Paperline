#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Self-test of scripts/fix-bridge-qmltypes.sh on a fixed input (ctest qmltypes_fix_selftest).
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
fail() { echo "FAIL $1" >&2; exit 1; }
"$root/scripts/fix-bridge-qmltypes.sh" "$root/tests/cmake/qmltypes/input.qmltypes" "$work/out.qmltypes" 2>"$work/log"
diff -u "$root/tests/cmake/qmltypes/expected.qmltypes" "$work/out.qmltypes" || fail "output differs from expected.qmltypes"
grep -qF 'dropped 3 value-type components, rewrote 2 prototypes, renamed 3 types' "$work/log" || fail "summary line: $(cat "$work/log")"
before=$(stat -c %Y "$work/out.qmltypes")
sleep 1
"$root/scripts/fix-bridge-qmltypes.sh" "$root/tests/cmake/qmltypes/input.qmltypes" "$work/out.qmltypes" 2>/dev/null
[[ $(stat -c %Y "$work/out.qmltypes") == "$before" ]] || fail "an unchanged output was rewritten"
printf 'Module {\n    Component {\n' >"$work/broken.qmltypes"
if "$root/scripts/fix-bridge-qmltypes.sh" "$work/broken.qmltypes" "$work/broken.out" 2>/dev/null; then fail "unbalanced input accepted"; fi
echo "all fix-bridge-qmltypes tests passed"
