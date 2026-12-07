#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Fails when a QML file outside app/qml/Style/Theme.qml names a colour directly (spec §4.1: every colour is a
# Theme token; Task E2). Refused: "#rgb"/"#rrggbb"/"#aarrggbb" literals, Qt.rgba/hsla/hsva/lighter/darker/tint, and
# CSS colour names. "transparent" is allowed.
#   scripts/check-qml-tokens.sh            check every QML file under app/qml
#   scripts/check-qml-tokens.sh FILE...    check only these files
# Exit 0 clean, 1 a literal colour was found, 2 the check could not run.
set -euo pipefail
pattern='"#[0-9A-Fa-f]{3,8}"|Qt\.(rgba|hsla|hsva|lighter|darker|tint)[[:space:]]*\(|"(white|black|red|green|blue|yellow|gray|grey|orange|purple|pink|cyan|magenta|brown|navy|silver|gold)"'
if (($# == 0)); then
  root=$(cd "$(dirname "$0")/.." && pwd)
  mapfile -t files < <(find "$root/app/qml" -name '*.qml' -type f | LC_ALL=C sort)
  ((${#files[@]} > 0)) || { echo "check-qml-tokens: no QML files under app/qml" >&2; exit 2; }
else
  files=("$@")
fi
status=0
for f in "${files[@]}"; do
  [[ "$f" == *.qml && -f "$f" ]] || continue
  [[ "$f" == */Style/Theme.qml ]] && continue
  while IFS=: read -r line _; do
    echo "check-qml-tokens: $f:$line: use a Theme token instead of a colour literal" >&2
    status=1
  done < <(grep -nE "$pattern" "$f" || true)
done
exit "$status"
