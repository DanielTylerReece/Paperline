#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Refreshes app/i18n/paperline_en.ts from every QML and C++ source of the app (spec SET-02, Task E2).
#   scripts/update-translations.sh          rewrite the catalogue (keeps translations, drops obsolete messages)
#   scripts/update-translations.sh --check  exit 1 when the catalogue is stale or a plural has no English forms
# PAPERLINE_TS=<file> checks or writes that catalogue instead of app/i18n/paperline_en.ts (the self-test uses it).
# English is the source language; the catalogue exists for the plural forms (`%n page(s)` → "1 page", "2 pages")
# and as the template for other languages (spec §20 #25). After adding a qsTr("...%n...", "", n) string, run the
# script and fill both <numerusform> entries of the new message by hand (and delete its type="unfinished").
set -euo pipefail
lupdate=${LUPDATE:-/usr/lib/qt6/bin/lupdate}
root=$(cd "$(dirname "$0")/.." && pwd)
ts=${PAPERLINE_TS:-$root/app/i18n/paperline_en.ts}
mapfile -t sources < <(find "$root/app/qml" "$root/app/src" -type f \( -name '*.qml' -o -name '*.cpp' -o -name '*.h' \) | LC_ALL=C sort)
run() { "$lupdate" -silent -locations none -no-obsolete -source-language en -target-language en "${sources[@]}" -ts "$1"; }
if [[ "${1:-}" == "--check" ]]; then
  [[ -f "$ts" ]] || { echo "translations: $ts is missing" >&2; exit 1; }
  tmp=$(mktemp -d)
  trap 'rm -rf "$tmp"' EXIT
  cp "$ts" "$tmp/paperline_en.ts"
  run "$tmp/paperline_en.ts" >/dev/null
  if ! cmp -s "$ts" "$tmp/paperline_en.ts"; then
    echo "translations: $ts is stale; run scripts/update-translations.sh" >&2
    diff -u "$ts" "$tmp/paperline_en.ts" | head -n 40 >&2 || true
    exit 1
  fi
  if awk '/<message numerus="yes">/ {n = 1} n && (/type="unfinished"/ || /<numerusform>[[:space:]]*<\/numerusform>/ || /<numerusform\/>/) {bad = 1} /<\/message>/ {n = 0} END {exit !bad}' "$ts"; then
    echo "translations: a plural message has no English forms; fill both <numerusform> entries" >&2
    exit 1
  fi
  echo "translations: catalogue current"
  exit 0
fi
mkdir -p "$(dirname "$ts")"
run "$ts"
echo "translations: wrote $ts"
