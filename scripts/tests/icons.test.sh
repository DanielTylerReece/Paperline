#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Every icon listed in icons.toml exists with its sha256; no unlisted SVG; Lucide icons are stroke 1.75 and
# currentColor; every icon name a QML file uses (any quoted name on an `iconName:` line) exists (Task E2).
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
dir="$root/app/qml/Style/icons"
fail() { echo "FAIL $1" >&2; exit 1; }
[[ -f "$dir/LICENSE-lucide.txt" ]] || fail "LICENSE-lucide.txt is missing"
grep -q 'ISC' "$dir/LICENSE-lucide.txt" || fail "LICENSE-lucide.txt is not the ISC licence"
listed=0
while IFS=$'\t' read -r name source sum; do
  listed=$((listed + 1))
  f="$dir/$name.svg"
  [[ -f "$f" ]] || fail "$name.svg is listed but missing"
  [[ $(sha256sum "$f" | cut -d' ' -f1) == "$sum" ]] || fail "$name.svg does not match its sha256"
  if [[ "$source" == lucide ]]; then
    grep -q 'stroke-width="1.75"' "$f" || fail "$name.svg is not stroke 1.75"
    grep -q 'stroke="currentColor"' "$f" || fail "$name.svg does not use currentColor"
  fi
done < <(awk -F' = ' '/^name = /{n=$2} /^source = /{s=$2} /^sha256 = /{h=$2; gsub(/"/,"",n); gsub(/"/,"",s); gsub(/"/,"",h); print n "\t" s "\t" h}' "$dir/icons.toml")
present=$(find "$dir" -maxdepth 1 -name '*.svg' | wc -l)
((listed == present)) || fail "$present SVG files present, $listed listed in icons.toml"
# grep exits 1 when nothing matches (no QML uses an icon yet); pipefail would turn that into a silent exit.
used=$({ grep -rhoE 'iconName:.*' "$root/app/qml" || true; } | { grep -oE '"[a-z0-9-]+"' || true; } | tr -d '"' | LC_ALL=C sort -u)
for n in $used; do
  [[ -f "$dir/$n.svg" ]] || fail "QML uses icon \"$n\", which is not in app/qml/Style/icons"
done
echo "all icon checks passed ($listed files, $(echo "$used" | grep -c . || true) names used)"
