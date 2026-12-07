#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Fails when a QML file gives a user-visible property a string literal without qsTr() (spec SET-02, Task E2).
#   scripts/check-qstr.sh            check every QML file under app/qml
#   scripts/check-qstr.sh FILE...    check only these files
# User-visible properties: text, title, placeholderText, label, caption, description, disabledReason, toolTipText,
# shortcutText, note, menuNote, menuLabel, emptyText, accessibleName, Accessible.name, Accessible.description,
# ToolTip.text, as a property binding or as a key of a one-line object literal. A literal without a letter
# (a symbol such as "↵") is allowed.
# Exit 0 clean, 1 a bare literal was found, 2 the check could not run.
set -euo pipefail
props='(text|title|placeholderText|label|caption|description|disabledReason|toolTipText|shortcutText|note|menuNote|menuLabel|emptyText|accessibleName|Accessible\.name|Accessible\.description|ToolTip\.text)'
literal='"[^"]*[[:alpha:]][^"]*"'
if (($# == 0)); then
  root=$(cd "$(dirname "$0")/.." && pwd)
  mapfile -t files < <(find "$root/app/qml" -name '*.qml' -type f | LC_ALL=C sort)
  ((${#files[@]} > 0)) || { echo "check-qstr: no QML files under app/qml" >&2; exit 2; }
else
  files=("$@")
fi
status=0
for f in "${files[@]}"; do
  [[ "$f" == *.qml && -f "$f" ]] || continue
  while IFS=: read -r line _; do
    echo "check-qstr: $f:$line: wrap the user-visible string in qsTr()" >&2
    status=1
  done < <(grep -nE "(^[[:space:]]*(property[[:space:]]+[[:alnum:]_]+[[:space:]]+)?|[{,][[:space:]]*)${props}[[:space:]]*:[[:space:]]*${literal}" "$f" || true)
done
exit "$status"
