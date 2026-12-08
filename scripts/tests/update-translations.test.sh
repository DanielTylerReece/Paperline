#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Self-test of scripts/update-translations.sh --check (Task E2): a current catalogue passes; a stale one, a missing
# one and a plural message without its English forms (type="unfinished", or an empty <numerusform>) fail with the
# matching message. Works on copies of app/i18n/paperline_en.ts through PAPERLINE_TS; needs lupdate.
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
real="$root/app/i18n/paperline_en.ts"
plural='<message numerus="yes">'
pass=0
fail() { echo "FAIL $1" >&2; exit 1; }
grep -q "$plural" "$real" || fail "the catalogue has no plural message to test with"
expect() { # expect <exit code> <name> <message substring or ""> (catalogue in $tmp/<name>.ts)
  local rc=0 err
  err=$(PAPERLINE_TS="$tmp/$2.ts" bash "$root/scripts/update-translations.sh" --check 2>&1 >/dev/null) || rc=$?
  ((rc == $1)) || fail "$2: exit $rc, expected $1 ($err)"
  [[ -z "$3" || "$err" == *"$3"* ]] || fail "$2: message '$err' lacks '$3'"
  pass=$((pass + 1))
}
cp "$real" "$tmp/current.ts"
expect 0 current ""
# The first plural message's translation marked unfinished, its forms kept.
awk -v p="$plural" '$0 ~ p {n = 1} n && /<translation>/ && !done {sub(/<translation>/, "<translation type=\"unfinished\">"); done = 1} {print}' "$real" >"$tmp/unfinished.ts"
cmp -s "$real" "$tmp/unfinished.ts" && fail "unfinished: the edit did not apply"
expect 1 unfinished "plural message has no English forms"
# The first plural message's first form emptied.
awk -v p="$plural" '$0 ~ p {n = 1} n && /<numerusform>/ && !done {sub(/<numerusform>.*<\/numerusform>/, "<numerusform></numerusform>"); done = 1} {print}' "$real" >"$tmp/empty_form.ts"
cmp -s "$real" "$tmp/empty_form.ts" && fail "empty_form: the edit did not apply"
expect 1 empty_form "plural message has no English forms"
# A message removed: lupdate puts it back, so the catalogue is stale.
awk '/<message>/ && !done {skip = 1; done = 1} !skip {print} skip && /<\/message>/ {skip = 0}' "$real" >"$tmp/stale.ts"
cmp -s "$real" "$tmp/stale.ts" && fail "stale: the edit did not apply"
expect 1 stale "is stale"
expect 1 missing "is missing"
echo "update-translations self-test: $pass passed"
