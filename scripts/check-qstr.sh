#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Fails when a QML file gives a user-visible property a string literal without qsTr() (spec SET-02, Task E2).
#   scripts/check-qstr.sh            check every QML file under app/qml
#   scripts/check-qstr.sh FILE...    check only these files
# User-visible properties: text, title, placeholderText, label, caption, description, disabledReason, toolTipText,
# toolTip, shortcutText, note, menuNote, menuLabel, emptyText, accessibleName, suffix, reason, actionText,
# Accessible.name, Accessible.description, ToolTip.text, as a property binding (also `readonly`/`required` property
# declarations) or as a key of an object literal.
# On such a line, and on every line of a binding block that opens with `{` right after the key, every "..." literal
# is read in order. qsTr("...") and qsTranslate("...", "...") arguments are translated text. These id literals are
# allowed:
#   - comparison operands (===, !==, ==, !=) and `case "...":` labels;
#   - a subscript (x["name"]);
#   - the value of an id key of an object literal: value, id, action, icon, iconName, kind, mode, target, objectName, state,
#     type (`{ value: "grid", text: qsTr("Grid") }`);
#   - the first argument of a Gates.<name>(...) or SettingsModel.<name>(...) call (message and shortcut ids:
#     `Gates.device("notFound", "")`, `SettingsModel.shortcut("undo")`);
#   - an array of literals that is searched: `["tlsUntrusted", "noKeyring"].indexOf(id)` or `.includes(id)`.
# Any other literal with a letter (escape sequences such as "\n", "\u00a0" or "\x20" do not count) is refused: a bare value, either branch
# of a ternary, a `return "..."` in a binding block, an `.arg("...")` argument, the display strings of a lookup map
# (`({ folder: "Folder" })[kind]`, also inside a binding block), a display string passed to any other function.
# Not seen (review these by eye): '...' and `...` strings; a qsTr argument holding an escaped quote; an expression
# that continues on the next line without opening a `{` block; strings that reach a property through a variable, a
# function or a model; a `//` comment on a checked line that quotes a word (refused).
# Exit 0 clean, 1 a bare literal was found, 2 the check could not run.
set -euo pipefail
props='text|title|placeholderText|label|caption|description|disabledReason|toolTipText|toolTip|shortcutText|note|menuNote|menuLabel|emptyText|accessibleName|suffix|reason|actionText|Accessible\.name|Accessible\.description|ToolTip\.text'
id_keys='value|id|action|icon|iconName|kind|mode|target|objectName|state|type'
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
    key_before = "[{,(][[:space:]]*" decl "[A-Za-z_][A-Za-z0-9_.]*[[:space:]]*:[[:space:]]*$"
    id_key = "^(" ENVIRON["ID_KEYS"] ")$"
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
  # A literal with a letter outside its escape sequences.
  function lettered(tok) {
    gsub(/\\u[0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f]/, "", tok)
    gsub(/\\x[0-9A-Fa-f][0-9A-Fa-f]/, "", tok)
    gsub(/\\./, "", tok)
    return tok ~ /[[:alpha:]]/
  }
  # Whether a literal between pre and post is an id (see the header).
  function allowed(pre, post,    k) {
    if (pre ~ /(===|!==|==|!=)[[:space:]]*$/ || post ~ /^[[:space:]]*(===|!==|==|!=)/)
      return 1
    if (pre ~ /(^|[^A-Za-z0-9_])case[[:space:]]+$/ && post ~ /^[[:space:]]*:/)
      return 1
    if (pre ~ /\[[[:space:]]*$/ && post ~ /^[[:space:]]*\]/)
      return 1
    if (pre ~ /(^|[^A-Za-z0-9_.])(Gates|SettingsModel)\.[A-Za-z_][A-Za-z0-9_]*[[:space:]]*\([[:space:]]*$/)
      return 1
    if (match("{" pre, key_before)) {
      k = substr("{" pre, RSTART + 1)
      sub(/[[:space:]]*:[[:space:]]*$/, "", k)
      sub(/^.*[[:space:]]/, "", k)
      return k ~ id_key
    }
    return 0
  }
  # 1 when the line holds a lettered literal that is not translated and not an id.
  function finding(s,    pre, post, tok) {
    s = replace_all(s, "qsTr[[:space:]]*\\([[:space:]]*" string "([[:space:]]*,[[:space:]]*" string ")?", "qsTr(")
    s = replace_all(s, "qsTranslate[[:space:]]*\\([[:space:]]*" string "[[:space:]]*,[[:space:]]*" string "([[:space:]]*,[[:space:]]*" string ")?", "qsTranslate(")
    s = replace_all(s, "\\[[[:space:]]*" string "([[:space:]]*,[[:space:]]*" string ")*[[:space:]]*\\][[:space:]]*\\.(indexOf|includes)[[:space:]]*\\(", "IDS.indexOf(")
    pre = ""
    while (match(s, string)) {
      tok = substr(s, RSTART, RLENGTH)
      pre = pre substr(s, 1, RSTART - 1)
      post = substr(s, RSTART + RLENGTH)
      if (lettered(tok) && !allowed(pre, post))
        return 1
      pre = pre tok
      s = post
    }
    return 0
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
    if (checked && finding($0))
      print FNR
  }
'
status=0
for f in "${files[@]}"; do
  [[ "$f" == *.qml && -f "$f" ]] || continue
  lines=$(PROPS="$props" ID_KEYS="$id_keys" awk "$program" "$f") || { echo "check-qstr: awk failed on $f" >&2; exit 2; }
  for line in $lines; do
    echo "check-qstr: $f:$line: wrap the user-visible string in qsTr()" >&2
    status=1
  done
done
exit "$status"
