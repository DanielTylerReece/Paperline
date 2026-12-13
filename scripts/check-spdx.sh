#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Fails when a source file lacks `SPDX-License-Identifier: AGPL-3.0-or-later` in its first 3 lines. Files under the
# top-level vendor/ are skipped: third-party crates kept under their own licences (vendor/README.md), never relabelled.
#   scripts/check-spdx.sh            check every tracked source file
#   scripts/check-spdx.sh FILE...    check only these files (non-source files are skipped)
set -euo pipefail

is_source() {
  case "$1" in
    *.rs | *.cpp | *.h | *.qml | *.vert | *.frag | *.sh | *.cmake | *.toml | *.yml | *.yaml | CMakeLists.txt | */CMakeLists.txt | .githooks/*) return 0 ;;
    *) return 1 ;;
  esac
}

if (($# == 0)); then
  list=$(mktemp)
  trap 'rm -f "$list"' EXIT
  git ls-files -z >"$list" || { echo "spdx: git ls-files failed" >&2; exit 2; }
  mapfile -d '' -t files <"$list"
else
  files=("$@")
fi

status=0
for file in "${files[@]}"; do
  [[ "$file" == vendor/* ]] && continue
  is_source "$file" || continue
  [[ -f "$file" ]] || continue
  if ! head -n 3 -- "$file" | grep -q 'SPDX-License-Identifier: AGPL-3.0-or-later'; then
    echo "spdx: $file has no 'SPDX-License-Identifier: AGPL-3.0-or-later' in its first 3 lines" >&2
    status=1
  fi
done
exit "$status"
