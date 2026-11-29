#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Fails when a QML file differs from `qmlformat` output.
#   scripts/check-qmlformat.sh            check every tracked .qml file
#   scripts/check-qmlformat.sh FILE...    check only these files (non-QML files are skipped)
set -euo pipefail
qmlformat=${QMLFORMAT:-/usr/lib/qt6/bin/qmlformat}

if (($# == 0)); then
  mapfile -t files < <(git ls-files '*.qml')
else
  files=("$@")
fi

status=0
for file in "${files[@]}"; do
  [[ "$file" == *.qml && -f "$file" ]] || continue
  if ! "$qmlformat" "$file" | diff -q "$file" - >/dev/null; then
    echo "qmlformat: $file is not formatted (fix: $qmlformat -i $file)" >&2
    status=1
  fi
done
exit "$status"
