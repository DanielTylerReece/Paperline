#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Fails when a QML file outside app/qml/Style/Theme.qml names a colour directly (spec §4.1: every colour is a
# Theme token; Task E2).
#   scripts/check-qml-tokens.sh            check every QML file under app/qml
#   scripts/check-qml-tokens.sh FILE...    check only these files
# Refused anywhere: "#rgb"/"#rrggbb"/"#aarrggbb" literals and Qt.rgba/hsla/hsva/lighter/darker/tint(...) and
# Qt.color("...") calls. Refused on a colour property (one named `color`, `<group>.color` or `<anything>Color`, or
# declared `property color <name>`), on its line and on every line of a binding block that opens with `{` right
# after it: any lettered string literal (a colour name: Qt accepts every SVG name, so no list is kept) except
# "transparent". Comparison operands (===, !==, ==, !=), `case "...":` labels and subscripts are id literals and
# allowed. Not seen: '...' and `...` strings, and colours that reach a property through a variable or a function.
# Exit 0 clean, 1 a literal colour was found, 2 the check could not run.
set -euo pipefail
if (($# == 0)); then
  root=$(cd "$(dirname "$0")/.." && pwd)
  mapfile -t files < <(find "$root/app/qml" -name '*.qml' -type f | LC_ALL=C sort)
  ((${#files[@]} > 0)) || { echo "check-qml-tokens: no QML files under app/qml" >&2; exit 2; }
else
  files=("$@")
fi
# shellcheck disable=SC2016 # the awk program is single-quoted on purpose
program='
  BEGIN {
    anywhere = "\"#[0-9A-Fa-f]{3,8}\"|Qt\\.(rgba|hsla|hsva|lighter|darker|tint)[[:space:]]*\\(|Qt\\.color[[:space:]]*\\([[:space:]]*\""
    decl = "((readonly|required|default)[[:space:]]+)*"
    key_line = "(^[[:space:]]*" decl "(property[[:space:]]+color[[:space:]]+[A-Za-z_][A-Za-z0-9_]*|(property[[:space:]]+[[:alnum:]_<>]+[[:space:]]+)?([A-Za-z_][A-Za-z0-9_]*\\.)*(color|[A-Za-z_][A-Za-z0-9_]*Color))|[{,(][[:space:]]*([A-Za-z_][A-Za-z0-9_]*\\.)*(color|[A-Za-z_][A-Za-z0-9_]*Color))[[:space:]]*:"
    string = "\"([^\"\\\\]|\\\\.)*\""
    depth = 0
  }
  function replace_all(s, re, rep,    out) {
    out = ""
    while (match(s, re)) {
      out = out substr(s, 1, RSTART - 1) rep
      s = substr(s, RSTART + RLENGTH)
    }
    return out s
  }
  function strip(s) {
    s = replace_all(s, "(===|!==|==|!=)[[:space:]]*\"[^\"]*\"", "== ID")
    s = replace_all(s, "\"[^\"]*\"[[:space:]]*(===|!==|==|!=)", "ID ==")
    s = replace_all(s, "case[[:space:]]+\"[^\"]*\"[[:space:]]*:", "case ID:")
    s = replace_all(s, "\\[[[:space:]]*\"[^\"]*\"[[:space:]]*\\]", "[ID]")
    return replace_all(s, "\"transparent\"", "TRANSPARENT")
  }
  function braces(s,    t) {
    t = replace_all(s, string, "\"\"")
    return gsub(/\{/, "{", t) - gsub(/\}/, "}", t)
  }
  {
    found = $0 ~ anywhere
    checked = 0
    if (depth > 0) {
      checked = 1
      depth += braces($0)
    } else if (match($0, key_line)) {
      checked = 1
      if (substr($0, RSTART + RLENGTH) ~ /^[[:space:]]*\{[[:space:]]*(\/\/.*)?$/)
        depth = braces($0)
    }
    if (checked && strip($0) ~ /"[^"]*[[:alpha:]][^"]*"/)
      found = 1
    if (found)
      print FNR
  }
'
status=0
for f in "${files[@]}"; do
  [[ "$f" == *.qml && -f "$f" ]] || continue
  [[ "$f" == */Style/Theme.qml ]] && continue
  lines=$(awk "$program" "$f") || { echo "check-qml-tokens: awk failed on $f" >&2; exit 2; }
  for line in $lines; do
    echo "check-qml-tokens: $f:$line: use a Theme token instead of a colour literal" >&2
    status=1
  done
done
exit "$status"
