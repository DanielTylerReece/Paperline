#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Imports the Lucide icons Paperline uses from an extracted lucide-static npm package (Task E2).
#   scripts/import-lucide.sh <package-dir> <version> <tarball-sha256>
# Copies each listed icon with stroke-width 2 changed to 1.75 (spec §4.1), copies the ISC licence and rewrites the
# Lucide part of app/qml/Style/icons/icons.toml. Paperline's own icons (below the marker line) are kept.
# Exit 1 when a listed icon is missing from the package: Lucide renames icons between releases, so look the
# design's shape up in the package's icon list, use the current name here and in the QML, and record the change.
set -euo pipefail
(($# == 3)) || { echo "usage: scripts/import-lucide.sh <package-dir> <version> <tarball-sha256>" >&2; exit 2; }
pkg=$1 version=$2 tarball=$3
root=$(cd "$(dirname "$0")/.." && pwd)
dir="$root/app/qml/Style/icons"
toml="$dir/icons.toml"
marker='# --- Paperline and Lucide-modified icons (from the approved design; AGPL-3.0-or-later unless an entry names its licence) ---'
NAMES=(folder star tag trash-2 sliders-horizontal search plus chevron-down chevron-up chevron-left layout-grid list
  check x folder-input pencil share server wifi-off triangle-alert circle-check radar cloud refresh-cw tablet wifi
  moon keyboard panel-left-close panel-left-open panel-right-close panel-right-open undo-2 redo-2 zoom-out zoom-in
  maximize scan-text mouse-pointer-2 type pen-line eraser image magnet grid-3x3 ruler group rotate-cw copy file-plus
  arrow-left arrow-right bold italic list-ordered eye eye-off lock pen highlighter pen-tool brush spray-can
  align-start-vertical align-center-vertical align-end-vertical align-start-horizontal align-center-horizontal
  align-end-horizontal align-horizontal-space-around align-vertical-space-around external-link folder-open archive
  info arrow-down-wide-narrow arrow-up-narrow-wide)
missing=0
for n in "${NAMES[@]}"; do
  [[ -f "$pkg/icons/$n.svg" ]] || { echo "import-lucide: $n.svg is not in this release" >&2; missing=1; }
done
((missing == 0)) || exit 1
[[ -f "$pkg/LICENSE" ]] || { echo "import-lucide: $pkg/LICENSE is missing" >&2; exit 1; }
mkdir -p "$dir"
cp "$pkg/LICENSE" "$dir/LICENSE-lucide.txt"
custom=""
[[ -f "$toml" ]] && custom=$(awk -v m="$marker" 'found {print} $0 == m {found = 1}' "$toml")
{
  echo '# SPDX-License-Identifier: AGPL-3.0-or-later'
  echo '# Icon provenance (Task E2). Lucide icons are ISC-licensed (the ones Lucide derived from Feather are also MIT;'
  echo '# both texts are in LICENSE-lucide.txt, copied unchanged) and stored with stroke-width 1.75 instead of 2;'
  echo '# upstream_sha256 is the file as published, sha256 the stored file. Regenerate the Lucide part with'
  echo '# scripts/import-lucide.sh; scripts/tests/icons.test.sh checks every entry.'
  echo '[lucide]'
  echo "version = \"$version\""
  echo "tarball_sha256 = \"$tarball\""
  echo 'licence = "LICENSE-lucide.txt"'
  for n in "${NAMES[@]}"; do
    up=$(sha256sum "$pkg/icons/$n.svg" | cut -d' ' -f1)
    sed 's/stroke-width="2"/stroke-width="1.75"/' "$pkg/icons/$n.svg" >"$dir/$n.svg"
    st=$(sha256sum "$dir/$n.svg" | cut -d' ' -f1)
    printf '\n[[icon]]\nname = "%s"\nsource = "lucide"\nupstream_sha256 = "%s"\nsha256 = "%s"\n' "$n" "$up" "$st"
  done
  echo
  echo "$marker"
  [[ -n "$custom" ]] && echo "$custom"
} >"$toml.new"
mv "$toml.new" "$toml"
echo "import-lucide: ${#NAMES[@]} icons from lucide-static $version"
