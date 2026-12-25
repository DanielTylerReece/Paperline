#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Self-test of scripts/check-qstr.sh (Task E2).
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
pass=0
fail() { echo "FAIL $1" >&2; exit 1; }
expect() { # expect <exit code> <name> <qml body>
  printf 'import QtQuick\nItem {\n%s\n}\n' "$3" >"$tmp/$2.qml"
  local rc=0
  bash "$root/scripts/check-qstr.sh" "$tmp/$2.qml" 2>/dev/null || rc=$?
  ((rc == $1)) || fail "$2: exit $rc, expected $1"
  pass=$((pass + 1))
}
expect 1 bare_text '    property string text: "Open"'
expect 0 wrapped_text '    property string text: qsTr("Open")'
expect 0 empty_text '    property string text: ""'
expect 0 object_name '    objectName: "library"'
expect 1 accessible_name '    Accessible.name: "Close"'
expect 1 reason '    property string disabledReason: "Not yet"'
expect 1 object_literal '    property var items: [{ text: "Rename", enabled: false }]'
expect 0 object_literal_wrapped '    property var items: [{ text: qsTr("Rename"), enabled: false }]'
expect 0 symbol_only '    property string keys: "↵"'
# The keys of the E2 controls' own API (Segmented.options toolTip, Chip suffix, PlSelect.options reason, Toast).
expect 1 segment_tooltip '    property var options: [{ value: "grid", iconName: "layout-grid", toolTip: "Grid view" }]'
expect 1 chip_suffix '    property string suffix: "of two"'
expect 1 option_reason '    property var options: [{ value: "a", text: qsTr("A"), enabled: false, reason: "Not yet" }]'
expect 1 toast_action '    property string actionText: "Retry"'
expect 0 segment_tooltip_wrapped '    property var options: [{ value: "grid", iconName: "layout-grid", toolTip: qsTr("Grid view") }]'
# Literals that do not follow the colon directly.
expect 1 readonly_property '    readonly property string text: "Open"'
expect 1 ternary_branch '    property string text: open ? "Open" : qsTr("Close")'
expect 1 ternary_other_branch '    property string text: open ? qsTr("Open") : "Close"'
expect 1 arg_literal '    property string text: qsTr("%1 pages").arg("many")'
expect 1 return_in_block $'    property string text: {\n        if (open)\n            return "Open";\n        return qsTr("Close");\n    }'
expect 1 multiline_object $'    property var options: [\n        {\n            value: "grid",\n            toolTip: "Grid view"\n        }\n    ]'
# Literals a user-visible line may hold: id comparisons, case labels, subscripts, other keys, disambiguations.
expect 0 comparison '    property string text: kind === "tag" ? qsTr("Tag") : qsTr("Filter")'
expect 0 comparison_left '    property string text: "tag" !== kind ? qsTr("Filter") : qsTr("Tag")'
expect 0 other_keys '    property var options: [{ value: "grid", iconName: "layout-grid", text: qsTr("Grid") }]'
expect 0 disambiguation '    property string text: qsTr("Open", "verb")'
expect 0 plural '    property string text: qsTr("%n page(s)", "", count)'
expect 0 switch_in_block $'    property string text: {\n        switch (kind) {\n        case "tag":\n            return qsTr("Tag");\n        }\n        return item["label"] === undefined ? "" : qsTr("Item");\n    }'
expect 0 block_closes $'    property string text: {\n        return qsTr("Open");\n    }\n    objectName: "after"'
# Id arguments of the app's own id-taking calls and searched id arrays (plan lines of E6, E7, E8 and E14).
expect 0 gates_pairing '    Text { text: Gates.pairing("plainHttp") }'
expect 0 gates_device '    Text { text: Gates.device("notFound", "") }'
expect 0 gates_device_fingerprint '    Text { text: Gates.device("confirmHostKey", DeviceController.hostKeyFingerprint) }'
expect 0 settings_shortcut '    property string shortcutText: SettingsModel.shortcut("undo")'
expect 0 settings_shortcut_description '    Accessible.description: SettingsModel.shortcut("toggle-inspector")'
expect 0 gates_in_block $'    readonly property string emptyText: {\n        switch (LibraryModel.emptyReason) {\n        case "noDocuments":\n            return Gates.notice("emptyAccount");\n        }\n        return qsTr("This folder is empty");\n    }'
expect 0 searched_ids '    property string text: syncs ? qsTr("Sync now") : (["tlsUntrusted", "rePairNeeded", "noKeyring"].indexOf(root.bannerId) >= 0 ? qsTr("Open settings") : "")'
expect 0 searched_ids_includes '    property string text: ["error", "failed"].includes(state) ? qsTr("Failed") : ""'
expect 0 menu_rows '    property var items: [{ action: "export", text: qsTr("Export…"), enabled: docs, shortcut: SettingsModel.shortcut("export") }]'
expect 0 fit_modes '    property var items: [{ mode: "page", text: qsTr("Fit page"), checked: header.fitMode === "page" }]'
expect 0 tool_rows '    property var tools: [{ id: "select", icon: "mouse-pointer-2", label: qsTr("Select"), keys: SettingsModel.shortcut("tool-select"), reason: window.inkReason }]'
# Literals read as tokens: separators and escapes are not words.
expect 0 joined_names '    Accessible.name: [statusLine.text, guidance.visible ? guidance.text : ""].join(" ")'
expect 0 filtered_join '    Accessible.description: [card.kindLabel, card.badge ? card.badge.text : ""].filter(s => s !== "").join(", ")'
expect 0 escape_in_block $'    property string text: {\n        return Gates.session("epubPending") + (who !== "" ? "\\n" + who : "");\n    }'
expect 0 unicode_escape_only '    property string text: "\u00a0"'
expect 0 hex_escape_only '    property string text: "\x20"'
expect 1 word_with_unicode_escape '    property string text: "Open\u00a0now"'
# Display strings in any other call, a call argument after the id, a lookup map or a joined array stay refused.
expect 1 other_function '    property string text: Format.label("Folder")'
expect 1 gates_second_argument '    Text { text: Gates.device(id, "Unknown device") }'
expect 1 lookup_map '    property string text: ({ folder: "Folder", pdf: "PDF document" })[kind] ?? ""'
expect 1 lookup_map_in_block $'    property string text: {\n        const names = { folder: "Folder" };\n        return names[kind] ?? "";\n    }'
expect 1 joined_words '    property string text: ["Open", "Close"].join(" ")'
expect 1 searched_then_shown '    property string text: ["error"].indexOf(state) >= 0 ? "Failed" : qsTr("Done")'
echo "check-qstr self-test: $pass passed"
