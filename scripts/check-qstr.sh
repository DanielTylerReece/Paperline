#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Fails when a QML file gives a user-visible property a string literal without qsTr() (spec SET-02, Task E2).
#   scripts/check-qstr.sh            check every QML file under app/qml
#   scripts/check-qstr.sh FILE...    check only these files
# User-visible properties: text, title, placeholderText, label, caption, description, disabledReason, toolTipText,
# toolTip, shortcutText, note, menuNote, menuLabel, emptyText, accessibleName, suffix, reason, actionText,
# Accessible.name, Accessible.description, ToolTip.text, as a property binding (also `readonly`/`required` property
# declarations) or as a key of an object literal.
# On such a line, and on every line of a binding block that opens with `{` right after the key, qsTr("...") and
# qsTranslate("...", "...") calls are removed first; then these id literals are allowed: comparison operands
# (===, !==, ==, !=), `case "...":` labels, subscripts (x["name"]) and the values of the other keys of the same object
# literal (`value: "grid"`). Any lettered string literal left over is refused: a bare value, either branch of a
# ternary, a `return "..."` in a binding block, an `.arg("...")` argument. A literal without a letter (a symbol such
# as "↵") is allowed.
# Not seen (review these by eye): '...' and `...` strings (only "..." literals are read); a qsTr argument holding an
# escaped quote; an expression that continues on the next line without opening a `{` block; strings that reach a
# property through a variable, a function or a model; a `//` comment on a checked line that quotes a word (refused).
# Exit 0 clean, 1 a bare literal was found, 2 the check could not run.
set -euo pipefail
props='text|title|placeholderText|label|caption|description|disabledReason|toolTipText|toolTip|shortcutText|note|menuNote|menuLabel|emptyText|accessibleName|suffix|reason|actionText|Accessible\.name|Accessible\.description|ToolTip\.text'
if (($# == 0)); then
  root=$(cd "$(dirname "$0")/.." && pwd)
  mapfile -t files < <(find "$root/app/qml" -name '*.qml' -type f | LC_ALL=C sort)
  ((${#files[@]} > 0)) || { echo "check-qstr: no QML files under app/qml" >&2; exit 2; }
else
  files=("$@")
fi
# shellcheck disable=SC2016 # the awk program is single-quoted on purpose
program='
  BEGIN {
    props = ENVIRON["PROPS"]
    decl = "((readonly|required|default)[[:space:]]+)*(property[[:space:]]+[[:alnum:]_<>]+[[:space:]]+)?"
    key_line = "(^[[:space:]]*" decl "|[{,(][[:space:]]*)(" props ")[[:space:]]*:"
    keyed_literal = "(^|[{,(])[[:space:]]*" decl "[A-Za-z_][A-Za-z0-9_.]*[[:space:]]*:[[:space:]]*\"[^\"]*\""
    user_key = "^(" props ")$"
    string = "\"([^\"\\\\]|\\\\.)*\""
    depth = 0
  }
  # Every match of re in s replaced by rep (POSIX awk has no gensub).
  function replace_all(s, re, rep,    out) {
    out = ""
    while (match(s, re)) {
      out = out substr(s, 1, RSTART - 1) rep
      s = substr(s, RSTART + RLENGTH)
    }
    return out s
  }
  # Removes what a checked line may legitimately hold; a lettered literal left over is a finding.
  function strip(s,    out, m, k, lead) {
    s = replace_all(s, "qsTr[[:space:]]*\\([[:space:]]*" string "([[:space:]]*,[[:space:]]*" string ")?", "qsTr(")
    s = replace_all(s, "qsTranslate[[:space:]]*\\([[:space:]]*" string "[[:space:]]*,[[:space:]]*" string "([[:space:]]*,[[:space:]]*" string ")?", "qsTranslate(")
    s = replace_all(s, "(===|!==|==|!=)[[:space:]]*\"[^\"]*\"", "== ID")
    s = replace_all(s, "\"[^\"]*\"[[:space:]]*(===|!==|==|!=)", "ID ==")
    s = replace_all(s, "case[[:space:]]+\"[^\"]*\"[[:space:]]*:", "case ID:")
    s = replace_all(s, "\\[[[:space:]]*\"[^\"]*\"[[:space:]]*\\]", "[ID]")
    # A key (or the declared property) with a literal value: keep the literal only for a user-visible key.
    out = ""
    while (match(s, keyed_literal)) {
      m = substr(s, RSTART, RLENGTH)
      lead = substr(m, 1, 1)
      if (lead !~ /[{,(]/)
        lead = ""
      k = substr(m, length(lead) + 1)
      sub(/[[:space:]]*:.*$/, "", k)
      sub(/^.*[[:space:]]/, "", k)
      if (k ~ user_key)
        out = out substr(s, 1, RSTART + RLENGTH - 1)
      else
        out = out substr(s, 1, RSTART - 1) lead " " k ": ID"
      s = substr(s, RSTART + RLENGTH)
    }
    return out s
  }
  # Net { minus } outside string literals.
  function braces(s,    t) {
    t = replace_all(s, string, "\"\"")
    return gsub(/\{/, "{", t) - gsub(/\}/, "}", t)
  }
  {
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
      print FNR
  }
'
status=0
for f in "${files[@]}"; do
  [[ "$f" == *.qml && -f "$f" ]] || continue
  lines=$(PROPS="$props" awk "$program" "$f") || { echo "check-qstr: awk failed on $f" >&2; exit 2; }
  for line in $lines; do
    echo "check-qstr: $f:$line: wrap the user-visible string in qsTr()" >&2
    status=1
  done
done
exit "$status"
