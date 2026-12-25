#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Rewrites the cxx-qt plugin.qmltypes of Paperline.Bridge for QML tooling (qmllint, qmlcachegen,
# qmlls). Runtime registration never reads this file. Three fixes (Task E1, index "The lint gate is
# never weakened"):
#  1. cxx-qt 0.10 runs qmltyperegistrar without --foreign-types, so the file redeclares Qt value
#     types and QML builtins (QString, QList<QVariant>, bool, double, ...) as opaque top-level
#     components that shadow QtQml's builtins (string, list, var, url, color, date, bool, real):
#     those blocks are dropped. Qt 6.12 writes them on one line (`Component { isTypeOpaque: true;
#     name: "QString"; accessSemantics: "value" }`); a block spread over several lines, one field
#     per line, is read too.
#  2. Bridge files name QVariantList and QVariantMap by cxx-qt-lib's aliases (QList_QVariant,
#     QMap_QString_QVariant), which moc writes into property, method and parameter types: each
#     `type:` naming one is renamed to the builtin (QVariantList, QVariantMap, QStringList).
#  3. The singleton base classes (crates/pl_bridge/include/paperline/instance_singleton.h,
#     `SyncStatusBase` and the others) derive from the `InstanceSingleton<T[, Base]>` template, which
#     tooling does not know: each `prototype:` naming it is rewritten to its Qt base class (QObject,
#     or the template's second argument).
# Usage: scripts/fix-bridge-qmltypes.sh <plugin.qmltypes> <output>. The output is replaced only when
# its content changes, so linting does not rerun for nothing. Exit 2 on unbalanced braces.
set -euo pipefail
if (($# != 2)); then
  echo "usage: scripts/fix-bridge-qmltypes.sh <plugin.qmltypes> <output>" >&2
  exit 2
fi
in=$1
out=$2
tmp="$out.tmp.$$"
trap 'rm -f "$tmp"' EXIT
mkdir -p "$(dirname "$out")"
awk '
BEGIN {
  n = split("QString QStringList QByteArray QUrl QColor QDateTime QDate QTime QPoint QPointF QSize QSizeF QRect QRectF QVariant QVariantList QVariantMap QList<QVariant> QList<QString> QMap<QString,QVariant> QHash<int,QByteArray> QModelIndex QPersistentModelIndex bool int uint double float qreal qint64 quint64 qlonglong qulonglong QList_QVariant QList_QString QList_i32 QMap_QString_QVariant QHash_i32_QByteArray", v, " ")
  for (i = 1; i <= n; i++) value[v[i]] = 1
  rename["QList_QVariant"] = "QVariantList"
  rename["QList_QString"] = "QStringList"
  rename["QMap_QString_QVariant"] = "QVariantMap"
  depth = 0; inblock = 0; dropped = 0; rewritten = 0; renamed = 0
}
function count(s, ch,   t) { t = s; return gsub(ch, "", t) }
# The Qt base of an InstanceSingleton<...> prototype, or "" for any other name.
function qtbase(pn,   inner) {
  if (pn !~ /^InstanceSingleton<.*>$/) return ""
  inner = pn; sub(/^InstanceSingleton</, "", inner); sub(/>$/, "", inner)
  if (inner ~ /,/) { sub(/^[^,]*,[[:space:]]*/, "", inner); return inner }
  return "QObject"
}
# Rewrites the prototype of `line` (one field or a one-line component) when it names the template.
function fixproto(line,   pn, base) {
  if (match(line, /prototype:[[:space:]]*"[^"]*"/)) {
    pn = substr(line, RSTART, RLENGTH); sub(/^prototype:[[:space:]]*"/, "", pn); sub(/"$/, "", pn)
    base = qtbase(pn)
    if (base != "") { line = substr(line, 1, RSTART - 1) "prototype: \"" base "\"" substr(line, RSTART + RLENGTH); rewritten++ }
  }
  return line
}
# Renames every `type: "<alias>"` of `line` (not `prototype:`) to its builtin.
function fixtypes(line,   k, pat, done) {
  for (k in rename) {
    pat = "(^|[[:space:];{])type:[[:space:]]*\"" k "\""
    while (match(line, pat)) {
      done = substr(line, RSTART, RLENGTH); sub(/type:.*$/, "", done)
      line = substr(line, 1, RSTART - 1) done "type: \"" rename[k] "\"" substr(line, RSTART + RLENGTH)
      renamed++
    }
  }
  return line
}
{
  line = $0
  opens = count(line, "\\{"); closes = count(line, "\\}")
  if (!inblock && depth == 1 && line ~ /^[[:space:]]*Component[[:space:]]*\{/) {
    inblock = 1; block = ""; drop = 0; bdepth = 0
  }
  if (inblock) {
    if (bdepth == 0 && opens == closes) {
      # The whole component on one line: its fields are separated by semicolons.
      if (match(line, /name:[[:space:]]*"[^"]*"/)) {
        nm = substr(line, RSTART, RLENGTH); sub(/^name:[[:space:]]*"/, "", nm); sub(/"$/, "", nm); gsub(/[[:space:]]/, "", nm)
        if (nm in value) drop = 1
      }
      line = fixproto(line)
    }
    if (bdepth == 1 && line ~ /^[[:space:]]*name:[[:space:]]*"/) {
      nm = line; sub(/^[[:space:]]*name:[[:space:]]*"/, "", nm); sub(/".*$/, "", nm); gsub(/[[:space:]]/, "", nm)
      if (nm in value) drop = 1
    }
    if (bdepth == 1 && line ~ /^[[:space:]]*prototype:[[:space:]]*"/) line = fixproto(line)
    if (bdepth >= 1) line = fixtypes(line)
    block = block line "\n"
    bdepth += opens - closes
    depth += opens - closes
    if (bdepth == 0) {
      inblock = 0
      if (drop) dropped++; else printf "%s", block
    }
    next
  }
  depth += opens - closes
  print line
}
END {
  if (depth != 0 || inblock) { print "fix-bridge-qmltypes: unbalanced braces in the input" > "/dev/stderr"; exit 2 }
  printf "fix-bridge-qmltypes: dropped %d value-type components, rewrote %d prototypes, renamed %d types\n", dropped, rewritten, renamed > "/dev/stderr"
}' "$in" >"$tmp"
if [[ -f "$out" ]] && cmp -s "$tmp" "$out"; then
  exit 0
fi
mv "$tmp" "$out"
