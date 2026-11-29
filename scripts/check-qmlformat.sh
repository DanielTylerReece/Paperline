#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Fails when a QML file differs from `qmlformat` output.
#   scripts/check-qmlformat.sh            check every tracked .qml file
#   scripts/check-qmlformat.sh FILE...    check only these files (non-QML files are skipped)
# Exit 0 clean, 1 a file is not formatted, 2 the check could not run (qmlformat missing or failing, git failing).
set -euo pipefail
qmlformat=${QMLFORMAT:-/usr/lib/qt6/bin/qmlformat}

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
out=$tmp/out
list=$tmp/list

if (($# == 0)); then
  git ls-files -z -- '*.qml' >"$list" || { echo "qmlformat: git ls-files failed" >&2; exit 2; }
  mapfile -d '' -t files <"$list"
else
  files=("$@")
fi

status=0
checked=0
for file in "${files[@]}"; do
  [[ "$file" == *.qml && -f "$file" ]] || continue
  if ((checked == 0)) && ! [[ -x "$qmlformat" ]] && ! command -v "$qmlformat" >/dev/null 2>&1; then
    echo "qmlformat: '$qmlformat' not found or not executable; cannot check formatting (set QMLFORMAT or install qt6-declarative)" >&2
    exit 2
  fi
  checked=1
  rc=0
  "$qmlformat" -- "$file" >"$out" || rc=$?
  if ((rc != 0)); then
    echo "qmlformat: '$qmlformat' failed (exit $rc) on $file" >&2
    exit 2
  fi
  if ! cmp -s -- "$file" "$out"; then
    echo "qmlformat: $file is not formatted (fix: $qmlformat -i -- $file)" >&2
    status=1
  fi
done
exit "$status"
