#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Every bundled font matches its sha256 in assets/fonts/fonts.toml, has a licence text, and nothing
# else with a font extension sits in assets/fonts (Task E1).
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
dir="$root/assets/fonts"
fail() { echo "FAIL $1" >&2; exit 1; }
listed=0
while IFS=$'\t' read -r file sum licence; do
  listed=$((listed + 1))
  [[ -f "$dir/$file" ]] || fail "$file is listed but missing"
  [[ -f "$dir/$licence" ]] || fail "$licence (licence of $file) is missing"
  [[ $(sha256sum "$dir/$file" | cut -d' ' -f1) == "$sum" ]] || fail "$file does not match its sha256"
done < <(awk -F' = ' '/^file = /{f=$2} /^sha256 = /{s=$2} /^licence = /{l=$2; gsub(/"/,"",f); gsub(/"/,"",s); gsub(/"/,"",l); print f "\t" s "\t" l}' "$dir/fonts.toml")
present=$(find "$dir" -maxdepth 1 -type f \( -name '*.ttf' -o -name '*.otf' \) | wc -l)
((listed == present)) || fail "$present font files present, $listed listed in fonts.toml"
((listed > 0)) || fail "no fonts listed"
echo "all font checks passed ($listed files)"
