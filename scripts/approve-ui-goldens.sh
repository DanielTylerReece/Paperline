#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Approves UI golden screenshots after review (spec §15.6 "reviewed on change"; Task E16).
#   scripts/approve-ui-goldens.sh [--build DIR] [NAME...]
# tst_ui_goldens writes NAME.actual.png and NAME.diff.png to DIR/ui-goldens for every scene that is new or differs.
# Review each pair against the approved design and the spec, then approve the intended ones; approval copies
# NAME.actual.png over tests/goldens/ui/NAME.png. Approve only images from a FULL run of tst_ui_goldens: a scene run
# alone can draw differently from the same scene in the full run. Commit the goldens with the change that caused them. Goldens show
# synthetic fixtures only (index rule "Privacy of everything committed").
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
build=${PL_BUILD:-$HOME/.cache/paperline/build}
if [[ "${1:-}" == "--build" ]]; then
  build=$2
  shift 2
fi
src="$build/ui-goldens"
[[ -d "$src" ]] || { echo "approve-ui-goldens: $src does not exist; run tst_ui_goldens first" >&2; exit 2; }
mkdir -p "$root/tests/goldens/ui"
if (($# == 0)); then
  mapfile -t names < <(find "$src" -maxdepth 1 -name '*.actual.png' -printf '%f\n' | sed 's/\.actual\.png$//' | LC_ALL=C sort)
else
  names=("$@")
fi
((${#names[@]} > 0)) || { echo "approve-ui-goldens: nothing to approve"; exit 0; }
for n in "${names[@]}"; do
  [[ -f "$src/$n.actual.png" ]] || { echo "approve-ui-goldens: $n.actual.png not found" >&2; exit 1; }
  cp "$src/$n.actual.png" "$root/tests/goldens/ui/$n.png"
  echo "approved $n"
done
