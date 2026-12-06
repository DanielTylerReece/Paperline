#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Rewrites the cxx-qt plugin.qmltypes of Paperline.Bridge for QML tooling (qmllint, qmlcachegen,
# qmlls). Runtime registration never reads this file. Two fixes (Task E1, index "The lint gate is
# never weakened"):
#  1. cxx-qt 0.10 runs qmltyperegistrar without --foreign-types, so the file redeclares Qt value
#     types (QString, QList<QVariant>, ...) as opaque top-level components that shadow QtQml's
#     builtins (string, list, var, url, color, date): those blocks are dropped. Qt 6.12 writes them
#     on one line (`Component { isTypeOpaque: true; name: "QString"; accessSemantics: "value" }`);
#     a block spread over several lines, one field per line, is read too.
#  2. The InstanceSingleton base aliases (crates/pl_bridge/include/paperline/instance_singleton.h)
#     are unknown to tooling: each `prototype:` naming one is rewritten to its Qt base class.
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
  n = split("QString QStringList QByteArray QUrl QColor QDateTime QDate QTime QPoint QPointF QSize QSizeF QRect QRectF QVariant QVariantList QVariantMap QList<QVariant> QList<QString> QMap<QString,QVariant> QHash<int,QByteArray> QModelIndex QPersistentModelIndex", v, " ")
  for (i = 1; i <= n; i++) value[v[i]] = 1
  proto["SyncStatusBase"] = "QObject"
  proto["PairingControllerBase"] = "QObject"
  proto["SettingsModelBase"] = "QObject"
  proto["DeviceControllerBase"] = "QObject"
  proto["ExportControllerBase"] = "QObject"
  proto["LibraryModelBase"] = "QAbstractListModel"
  depth = 0; inblock = 0; dropped = 0; rewritten = 0
}
function count(s, ch,   t) { t = s; return gsub(ch, "", t) }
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
      if (match(line, /prototype:[[:space:]]*"[^"]*"/)) {
        pn = substr(line, RSTART, RLENGTH); sub(/^prototype:[[:space:]]*"/, "", pn); sub(/"$/, "", pn)
        if (pn in proto) { sub("\"" pn "\"", "\"" proto[pn] "\"", line); rewritten++ }
      }
    }
    if (bdepth == 1 && line ~ /^[[:space:]]*name:[[:space:]]*"/) {
      nm = line; sub(/^[[:space:]]*name:[[:space:]]*"/, "", nm); sub(/".*$/, "", nm); gsub(/[[:space:]]/, "", nm)
      if (nm in value) drop = 1
    }
    if (bdepth == 1 && line ~ /^[[:space:]]*prototype:[[:space:]]*"/) {
      pn = line; sub(/^[[:space:]]*prototype:[[:space:]]*"/, "", pn); sub(/".*$/, "", pn)
      if (pn in proto) { sub("\"" pn "\"", "\"" proto[pn] "\"", line); rewritten++ }
    }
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
  printf "fix-bridge-qmltypes: dropped %d value-type components, rewrote %d prototypes\n", dropped, rewritten > "/dev/stderr"
}' "$in" >"$tmp"
if [[ -f "$out" ]] && cmp -s "$tmp" "$out"; then
  exit 0
fi
mv "$tmp" "$out"
