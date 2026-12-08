#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Fails when a QML file outside app/qml/Style/Theme.qml names a colour directly (spec §4.1: every colour is a
# Theme token; Task E2).
#   scripts/check-qml-tokens.sh            check every QML file under app/qml
#   scripts/check-qml-tokens.sh FILE...    check only these files
# Refused anywhere: a "#rgb"/"#rrggbb"/"#aarrggbb" literal, and Qt.rgba/hsla/hsva/lighter/darker/tint(...) and
# Qt.color("...") calls.
# Refused on a colour property: any literal with a letter (a colour name: Qt accepts every SVG name, so no list is
# kept) except "transparent". A colour property is one named `color`, `<group>.color` or `<anything>Color`, one
# declared `property color <name>`, and `to`/`from` inside a ColorAnimation. The check covers its value on the same
# line (up to the next key of the line) and every line of a binding block that opens with `{` right after it.
# Allowed there as id literals: comparison operands (===, !==, ==, !=), `case "...":` labels, subscripts, and an array
# of literals that is searched (`["error", "failed"].includes(state) ? Theme.err : Theme.ink`).
# Not seen: '...' and `...` strings; an expression that continues on the next line without opening a `{` block;
# colours that reach a property through a variable or a function; `to`/`from` of a PropertyAnimation or other
# animation on a colour property. A `//` comment on a checked line that quotes a word is refused.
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
    calls = "Qt\\.(rgba|hsla|hsva|lighter|darker|tint)[[:space:]]*\\(|Qt\\.color[[:space:]]*\\([[:space:]]*\""
    decl = "((readonly|required|default)[[:space:]]+)*"
    # A key position: line start (written as a leading "{"), "{", ",", "(" or ";", then a key and a colon.
    key_at = "[{,(;][[:space:]]*" decl "(property[[:space:]]+[[:alnum:]_<>]+[[:space:]]+)?[A-Za-z_][A-Za-z0-9_.]*[[:space:]]*:"
    string = "\"([^\"\\\\]|\\\\.)*\""
    depth = 0
    block_colour = 0
    animation = 0
  }
  function replace_all(s, re, rep,    out) {
    out = ""
    while (match(s, re)) {
      out = out substr(s, 1, RSTART - 1) rep
      s = substr(s, RSTART + RLENGTH)
    }
    return out s
  }
  function lettered(tok) {
    gsub(/\\u[0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f]/, "", tok)
    gsub(/\\x[0-9A-Fa-f][0-9A-Fa-f]/, "", tok)
    gsub(/\\./, "", tok)
    return tok ~ /[[:alpha:]]/
  }
  function braces(s,    t) {
    t = replace_all(s, string, "\"\"")
    return gsub(/\{/, "{", t) - gsub(/\}/, "}", t)
  }
  # Whether the key k (as written before its colon) names a colour property.
  function colour_key(k, in_animation) {
    if (k ~ /^property[[:space:]]+color[[:space:]]/)
      return 1
    sub(/^.*[[:space:]]/, "", k)
    if (k ~ /^([A-Za-z_][A-Za-z0-9_]*\.)*color$/ || k ~ /Color$/)
      return 1
    return in_animation && (k == "to" || k == "from")
  }
  # The key that governs the end of pre: the last key position in it, or `fallback` when there is none. Returns 1
  # for a colour key, 0 otherwise.
  function governs(pre, fallback, in_animation,    p, k, found) {
    p = "{" pre
    found = -1
    while (match(p, key_at)) {
      k = substr(p, RSTART + 1, RLENGTH - 1)
      sub(/^[[:space:]]*/, "", k)
      sub(/[[:space:]]*:$/, "", k)
      sub(/^((readonly|required|default)[[:space:]]+)*/, "", k)
      found = colour_key(k, in_animation)
      p = substr(p, RSTART + RLENGTH)
    }
    return found < 0 ? fallback : found
  }
  function allowed(pre, post) {
    if (pre ~ /(===|!==|==|!=)[[:space:]]*$/ || post ~ /^[[:space:]]*(===|!==|==|!=)/)
      return 1
    if (pre ~ /(^|[^A-Za-z0-9_])case[[:space:]]+$/ && post ~ /^[[:space:]]*:/)
      return 1
    return pre ~ /\[[[:space:]]*$/ && post ~ /^[[:space:]]*\]/
  }
  # 1 when the line names a colour directly.
  function finding(s, fallback, in_animation,    pre, post, tok) {
    if (s ~ calls)
      return 1
    s = replace_all(s, "\\[[[:space:]]*" string "([[:space:]]*,[[:space:]]*" string ")*[[:space:]]*\\][[:space:]]*\\.(indexOf|includes)[[:space:]]*\\(", "IDS.indexOf(")
    pre = ""
    while (match(s, string)) {
      tok = substr(s, RSTART, RLENGTH)
      pre = pre substr(s, 1, RSTART - 1)
      post = substr(s, RSTART + RLENGTH)
      if (tok ~ /^"#[0-9A-Fa-f]+"$/ && length(tok) >= 5 && length(tok) <= 10)
        return 1
      if (lettered(tok) && tok != "\"transparent\"" && !allowed(pre, post) && governs(pre, fallback, in_animation))
        return 1
      pre = pre tok
      s = post
    }
    return 0
  }
  {
    line = $0
    # Inside a ColorAnimation block (or on its opening line), `to` and `from` are colour keys.
    opens_animation = line ~ /ColorAnimation([[:space:]]+on[[:space:]]+[A-Za-z_][A-Za-z0-9_.]*)?[[:space:]]*\{/
    in_animation = animation > 0 || opens_animation
    fallback = depth > 0 ? block_colour : 0
    if (finding(line, fallback, in_animation))
      print FNR
    if (depth > 0) {
      depth += braces(line)
    } else if (match("{" line, key_at)) {
      # A binding block that opens with { right after its key: its lines are governed by that key.
      p = "{" line
      k = ""
      while (match(p, key_at)) {
        k = substr(p, RSTART + 1, RLENGTH - 1)
        rest = substr(p, RSTART + RLENGTH)
        p = rest
      }
      if (rest ~ /^[[:space:]]*\{[[:space:]]*(\/\/.*)?$/) {
        sub(/^[[:space:]]*/, "", k)
        sub(/[[:space:]]*:$/, "", k)
        sub(/^((readonly|required|default)[[:space:]]+)*/, "", k)
        block_colour = colour_key(k, in_animation)
        depth = braces(line)
      }
    }
    if (animation > 0)
      animation += braces(line)
    else if (opens_animation)
      animation = braces(substr(line, match(line, /ColorAnimation/)))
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
