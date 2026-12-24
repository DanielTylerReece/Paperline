// SPDX-License-Identifier: AGPL-3.0-or-later
import QtQuick
import QtQuick.Templates as T
import QtTest
import Paperline
import Paperline.Style
import Paperline.Bridge

// The controls of contract C8 and CR-E2-1 (spec §4.1, §4.2, §4.11; Task E2).
TestCase {
    id: testCase
    name: "Controls"
    when: windowShown
    // TestCase is invisible by default; its children must be visible to receive mouse events and childAt().
    visible: true
    width: 900
    height: 700

    property var made: []

    function make(type, props) {
        const component = Qt.createComponent("Paperline", type, Component.PreferSynchronous);
        verify(component.status === Component.Ready, type + ": " + component.errorString());
        const object = component.createObject(testCase, props || {});
        verify(object !== null, type);
        testCase.made.push(object);
        return object;
    }

    function cleanup() {
        for (const object of testCase.made)
            object.destroy();
        testCase.made = [];
        Theme.scheme = "system";
    }

    // PlButton
    function test_button_kinds_use_their_tokens() {
        Theme.scheme = "light";
        const primary = make("PlButton", {
            text: "Open",
            kind: "primary"
        });
        compare(primary.background.color, Theme.ink);
        compare(primary.foreground, Theme.bg);
        compare(primary.height, Theme.controlHeight);
        const secondary = make("PlButton", {
            text: "Open",
            kind: "secondary"
        });
        compare(secondary.background.color, Theme.bg);
        compare(secondary.background.border.color, Theme.rule);
        const action = make("PlButton", {
            text: "Move…",
            kind: "action"
        });
        compare(action.background.color, Theme.panel2);
        const danger = make("PlButton", {
            text: "Move to Trash",
            kind: "action",
            danger: true
        });
        compare(danger.foreground, Theme.err);
        const toggle = make("PlButton", {
            iconName: "magnet",
            kind: "quiet",
            checkable: true,
            checked: true,
            toolTipText: "Snap"
        });
        compare(toggle.background.color, Theme.accentSoft);
        compare(toggle.foreground, Theme.accent);
    }

    function test_icon_only_button_is_square_and_named_by_its_tooltip() {
        const b = make("PlButton", {
            iconName: "x",
            toolTipText: "Clear selection",
            kind: "quiet"
        });
        verify(b.iconOnly);
        compare(b.width, b.height);
        compare(b.Accessible.name, "Clear selection");
        compare(b.Accessible.role, Accessible.Button);
    }

    function test_disabled_button_carries_its_reason() {
        const b = make("PlButton", {
            text: "Rename",
            enabled: false,
            disabledReason: Gates.library,
            shortcutText: "F2"
        });
        compare(b.opacity, Theme.disabledOpacity);
        compare(b.Accessible.description, Gates.library);
        b.enabled = true;
        compare(b.Accessible.description, "F2");
    }

    function test_focus_ring_shows_on_keyboard_focus_only() {
        const b = make("PlButton", {
            text: "Open",
            x: 20,
            y: 20
        });
        const ring = b.background.children[0];
        b.forceActiveFocus(Qt.TabFocusReason);
        verify(b.visualFocus);
        verify(ring.visible, "the ring shows on keyboard focus");
        compare(ring.border.color, Theme.accent);
        compare(ring.border.width, Theme.focusWidth);
        // A click moves focus with the mouse reason: no ring on either button. (Re-focusing an item that already has
        // focus keeps its old reason in Qt, so the mouse focus goes to another button.)
        const other = make("PlButton", {
            text: "Other",
            x: 200,
            y: 20
        });
        mouseClick(other);
        verify(other.activeFocus);
        verify(!other.visualFocus);
        verify(!other.background.children[0].visible);
        verify(!b.visualFocus);
        verify(!ring.visible);
    }

    function test_reason_at_finds_the_disabled_control_under_a_point() {
        make("PlButton", {
            text: "Enabled",
            x: 10,
            y: 10
        });
        make("PlButton", {
            text: "Rename",
            x: 200,
            y: 10,
            enabled: false,
            disabledReason: Gates.library
        });
        compare(Gates.reasonAt(testCase, 210, 20), Gates.library);
        compare(Gates.reasonAt(testCase, 20, 20), "");
        compare(Gates.reasonAt(testCase, 600, 600), "");
    }

    // SplitButton, PlMenu, PlSelect
    function test_split_button_menu_shows_disabled_items_and_the_note() {
        const s = make("SplitButton", {
            text: "New notebook",
            iconName: "plus",
            primaryEnabled: false,
            disabledReason: Gates.library,
            menuItems: [
                {
                    text: "New folder",
                    enabled: false
                },
                {
                    text: "Add quick sheet",
                    enabled: false
                }
            ],
            menuNote: Gates.library,
            menuLabel: "More: new folder, add quick sheet, upload"
        });
        const spy = createTemporaryObject(signalSpyComponent, testCase, {
            target: s,
            signalName: "menuTriggered"
        });
        const menu = findChild(s, "splitMenu");
        verify(menu !== null);
        menu.open();
        tryCompare(menu, "opened", true);
        compare(menu.note, Gates.library);
        menu.triggered(0);
        compare(spy.count, 1);
        menu.close();
    }

    function test_menu_ignores_disabled_items() {
        const m = make("PlMenu", {
            items: [
                {
                    text: "Open in new window",
                    enabled: true
                },
                {
                    text: "Rename",
                    enabled: false
                }
            ]
        });
        const spy = createTemporaryObject(signalSpyComponent, testCase, {
            target: m,
            signalName: "triggered"
        });
        // A T.Menu: Qt reports the popup itself as a PopupMenu (E16 asserts the tree from C++).
        verify(m instanceof T.Menu);
        m.open();
        tryCompare(m, "opened", true);
        verify(m.height >= 2 * 36 + m.topPadding + m.bottomPadding, "the menu is as high as its rows");
        const rows = findChild(m.contentItem, "menuRow1");
        verify(rows !== null);
        verify(!rows.enabled);
        mouseClick(rows);
        compare(spy.count, 0);
        keyClick(Qt.Key_Down);
        keyClick(Qt.Key_Return);
        compare(spy.count, 1);
        compare(spy.signalArguments[0][0], 0);
    }

    function test_menu_click_on_an_enabled_row_triggers_it() {
        // The mouse path on the T.Menu base (QQuickMenu handles presses and releases itself): a click on an enabled
        // row reports that row and closes the menu.
        const m = make("PlMenu", {
            items: [
                {
                    text: "Open",
                    enabled: true
                },
                {
                    text: "Open in new window",
                    enabled: true
                }
            ]
        });
        const spy = createTemporaryObject(signalSpyComponent, testCase, {
            target: m,
            signalName: "triggered"
        });
        m.open();
        tryCompare(m, "opened", true);
        compare(m.count, 0, "T.Menu adopted no row as one of its own items");
        mouseClick(findChild(m.contentItem, "menuRow1"));
        compare(spy.count, 1);
        compare(spy.signalArguments[0][0], 1);
        tryCompare(m, "visible", false);
    }

    function test_select_shows_the_current_option_and_reports_choices() {
        const s = make("PlSelect", {
            label: "Sort",
            value: "name",
            options: [
                {
                    value: "modified",
                    text: "Last modified"
                },
                {
                    value: "name",
                    text: "Name"
                }
            ]
        });
        compare(s.text, "Name");
        compare(s.currentIndex, 1);
        compare(s.Accessible.role, Accessible.ComboBox);
        compare(s.Accessible.name, "Sort: Name");
        const spy = createTemporaryObject(signalSpyComponent, testCase, {
            target: s,
            signalName: "activated"
        });
        const menu = findChild(s, "selectMenu");
        menu.triggered(0);
        compare(spy.signalArguments[0][0], "modified");
    }

    function test_select_explains_a_disabled_option() {
        const s = make("PlSelect", {
            label: "Page size",
            value: "a4",
            options: [
                {
                    value: "a4",
                    text: "A4"
                },
                {
                    value: "letter",
                    text: "Letter",
                    enabled: false,
                    reason: "Not on this tablet"
                }
            ]
        });
        const menu = findChild(s, "selectMenu");
        menu.open();
        tryCompare(menu, "opened", true);
        const off = findChild(menu.contentItem, "menuRow1");
        verify(!off.enabled);
        compare(off.disabledReason, "Not on this tablet");
        compare(off.Accessible.description, "Not on this tablet");
        const offAt = off.mapToItem(menu.contentItem, off.width / 2, off.height / 2);
        compare(Gates.reasonAt(menu.contentItem, offAt.x, offAt.y), "Not on this tablet", "the menu's reason tooltip finds it");
        const on = findChild(menu.contentItem, "menuRow0");
        verify(on.enabled);
        compare(on.Accessible.description, "");
        const onAt = on.mapToItem(menu.contentItem, on.width / 2, on.height / 2);
        compare(Gates.reasonAt(menu.contentItem, onAt.x, onAt.y), "");
        menu.close();
    }

    // Chip, Segmented
    function test_filter_chip_shows_count_and_pressed_look() {
        Theme.scheme = "light";
        const c = make("Chip", {
            text: "Notebooks",
            count: 4,
            checked: true
        });
        compare(c.Accessible.name, "Notebooks, 4");
        compare(c.foreground, Theme.bg);
        c.checked = false;
        compare(c.foreground, Theme.ink2);
        const tag = make("Chip", {
            text: "work",
            kind: "tag"
        });
        compare(tag.foreground, Theme.accent);
        const partial = make("Chip", {
            text: "draft",
            kind: "partial",
            suffix: "· 1 of 2"
        });
        compare(partial.Accessible.name, "draft · 1 of 2");
    }

    function test_segmented_reports_and_follows_its_value() {
        const s = make("Segmented", {
            value: "grid",
            accessibleName: "View",
            options: [
                {
                    value: "grid",
                    iconName: "layout-grid",
                    toolTip: "Grid view"
                },
                {
                    value: "list",
                    iconName: "list",
                    toolTip: "List view"
                }
            ]
        });
        const spy = createTemporaryObject(signalSpyComponent, testCase, {
            target: s,
            signalName: "activated"
        });
        const second = findChild(s, "segment1");
        mouseClick(second);
        compare(spy.signalArguments[0][0], "list");
        compare(s.value, "grid", "the owner writes the value");
        compare(second.Accessible.name, "List view");
        compare(second.Accessible.role, Accessible.RadioButton);
        s.tabs = true;
        compare(second.Accessible.role, Accessible.PageTab);
    }

    // The library's tag tabs (FilterRow): every count that arrives is a new options array with the same values.
    function tagTabOptions(pages: int, documents: int): var {
        return [
            {
                value: "all",
                text: "All"
            },
            {
                value: "pages",
                text: "Pages (" + pages + ")"
            },
            {
                value: "documents",
                text: "Documents (" + documents + ")"
            }
        ];
    }

    function makeTagTabs(): var {
        const s = make("Segmented", {
            value: "all",
            tabs: true,
            accessibleName: "Tag view",
            options: testCase.tagTabOptions(1, 2)
        });
        waitForPolish(s.Window.window);
        return s;
    }

    // G79: a label change keeps the buttons, so the keyboard focus and the hover stay where they were.
    function test_segmented_keeps_focus_and_hover_when_a_label_changes() {
        const s = testCase.makeTagTabs();
        const all = findChild(s, "segment0");
        const pages = findChild(s, "segment1");
        all.forceActiveFocus(Qt.TabFocusReason);
        verify(all.activeFocus);
        mouseMove(pages);
        tryVerify(() => pages.hovered, 1000, "the pointer is over Pages");
        s.options = testCase.tagTabOptions(7, 2);
        verify(all.activeFocus, "the keyboard focus stays on All");
        verify(pages.hovered, "the hover stays on Pages");
        compare(findChild(s, "segment1"), pages, "the button is kept");
        compare(pages.text, "Pages (7)");
        compare(pages.Accessible.name, "Pages (7)");
        // Left/Right still move between the kept buttons.
        const spy = createTemporaryObject(signalSpyComponent, testCase, {
            target: s,
            signalName: "activated"
        });
        keyClick(Qt.Key_Right);
        compare(spy.signalArguments[0][0], "pages");
        verify(pages.activeFocus);
    }

    // G79: a click in the frame after new counts arrive hits the tab under the pointer. Documents is the last tab, so
    // its longer label moves no tab.
    function test_segmented_click_after_a_label_change_hits_the_tab_under_the_pointer() {
        const s = testCase.makeTagTabs();
        const spy = createTemporaryObject(signalSpyComponent, testCase, {
            target: s,
            signalName: "activated"
        });
        const documents = findChild(s, "segment2");
        const at = documents.mapToItem(s, documents.width / 2, documents.height / 2);
        s.options = testCase.tagTabOptions(1, 12);
        mouseClick(s, at.x, at.y);
        compare(spy.count, 1, "the click reached a tab");
        compare(spy.signalArguments[0][0], "documents");
    }

    // PlTextField, PlCheckBox, KeyCap, Card, Icon
    function test_text_field_names_and_hides_secrets() {
        const plain = make("PlTextField", {
            placeholderText: "Server address"
        });
        compare(plain.Accessible.name, "Server address");
        compare(plain.Accessible.description, "");
        const f = make("PlTextField", {
            placeholderText: "SSH password",
            echoMode: TextInput.Password
        });
        verify(f.Accessible.passwordEdit);
        // Qt reports no name for a password edit (QQuickAccessibleAttached::name), so the label is the description.
        compare(f.Accessible.name, "");
        compare(f.Accessible.description, "SSH password");
        f.invalid = true;
        compare(f.background.border.color, Theme.err);
    }

    function test_text_field_shows_its_placeholder_only_while_empty() {
        // T.TextField draws no placeholder itself; PlTextField does (a style's job).
        const f = make("PlTextField", {
            placeholderText: "Find a setting"
        });
        const placeholder = findChild(f, "placeholder");
        verify(placeholder !== null);
        compare(placeholder.text, "Find a setting");
        compare(placeholder.color, Theme.ink2);
        verify(placeholder.visible);
        f.text = "sync";
        verify(!placeholder.visible);
        f.text = "";
        verify(placeholder.visible);
    }

    function test_checkbox_role_and_reason() {
        const c = make("PlCheckBox", {
            text: "At startup",
            checked: true
        });
        compare(c.Accessible.role, Accessible.CheckBox);
        compare(c.Accessible.name, "At startup");
        c.enabled = false;
        c.disabledReason = "Not now";
        compare(c.Accessible.description, "Not now");
    }

    function test_keycap_is_not_announced_on_its_own() {
        const k = make("KeyCap", {
            keys: "Ctrl+K"
        });
        verify(k.Accessible.ignored);
    }

    function test_card_is_a_named_group() {
        const c = make("Card", {
            title: "Appearance",
            iconName: "moon"
        });
        compare(c.Accessible.role, Accessible.Grouping);
        compare(c.Accessible.name, "Appearance");
    }

    function test_icon_loads_from_the_style_module_and_takes_a_colour() {
        for (const name of ["folder", "trash-2", "pl-area-erase", "pl-mark-page"]) {
            const i = make("Icon", {
                iconName: name,
                color: Theme.accent
            });
            tryCompare(i, "status", Image.Ready, 2000, name);
            compare(i.width, Theme.iconSize);
            verify(i.Accessible.ignored);
        }
    }

    // Toast, ToastHost, Sheet, PlToolTip
    function test_toast_host_queues_expires_and_keeps_errors() {
        const host = make("ToastHost", {
            width: 800,
            height: 600,
            timeoutMs: 80
        });
        host.show("Exported", "Show", false, false);
        const error = host.show("Download failed", "Retry", false, true);
        compare(host.count, 2);
        tryCompare(host, "count", 1, 2000, "the plain toast expires; the error stays");
        host.dismiss(error);
        compare(host.count, 0);
        for (let i = 0; i < 5; ++i)
            host.show("t" + i, "", false, false);
        compare(host.count, 3, "at most three toasts");
    }

    // A path or a reason longer than one line is shown whole (E15 review I3).
    function test_a_long_toast_wraps() {
        const host = make("ToastHost", {
            width: 800,
            height: 600
        });
        host.show("Exported", "", true, false);
        const one = findChild(host, "toastText");
        compare(one.parent.parent.height, 44, "one line keeps the spec's height");
        host.dismiss(1);
        host.show("Exported to /nonexistent/" + "a-long-folder-name/".repeat(8) + "notes.pdf\nSome erasing was approximated or a page was drawn in part.", "", true, false);
        const label = findChild(host, "toastText");
        verify(label.lineCount >= 4, "wrapped: " + label.lineCount);
        verify(!label.truncated);
        verify(label.width <= 400);
        verify(label.parent.parent.height >= label.implicitHeight + 24);
    }

    function test_toast_action_reports_its_id() {
        const host = make("ToastHost", {
            width: 800,
            height: 600
        });
        const spy = createTemporaryObject(signalSpyComponent, testCase, {
            target: host,
            signalName: "actionTriggered"
        });
        const id = host.show("Download failed", "Retry", true, false);
        const action = findChild(host, "toastAction");
        verify(action !== null);
        mouseClick(action);
        compare(spy.signalArguments[0][0], id);
        compare(host.count, 0);
    }

    function test_sheet_is_a_modal_dialog_closed_by_escape() {
        const s = make("Sheet", {
            title: "About Paperline"
        });
        s.open();
        tryCompare(s, "opened", true);
        verify(s.modal);
        // A T.Dialog: Qt gives its popup the Dialog role and the title as accessible name (a popup refuses an
        // Accessible attached property, so the test reads the type, not s.Accessible; E16 reads the real tree).
        verify(s instanceof T.Dialog);
        compare(s.title, "About Paperline");
        const title = findChild(s.contentItem, "sheetTitle");
        compare(title.Accessible.role, Accessible.Heading);
        verify(s.height >= title.height + s.topPadding + s.bottomPadding, "the sheet is as high as its content");
        keyClick(Qt.Key_Escape);
        tryCompare(s, "visible", false);
    }

    function test_tooltip_wraps_long_text() {
        const t = make("PlToolTip", {
            text: Gates.library + " " + Gates.library,
            visible: true
        });
        verify(t.width <= 320);
        const short = make("PlToolTip", {
            text: "Tip",
            visible: true
        });
        verify(short.height > 0, "a tooltip is as high as its text");
        verify(t.height > short.height, "the long text wraps onto more lines");
    }

    // CodeBoxes
    function test_code_boxes_normalise_typing_and_paste() {
        const c = make("CodeBoxes", {
            normalize: text => text.toLowerCase().replace(/[^a-z0-9]/g, "").slice(0, 8)
        });
        c.forceActiveFocus();
        keyClick("A");
        keyClick("b");
        compare(c.code, "ab");
        verify(!c.complete);
        const helper = make("PlTextField", {
            text: " K7QM-2XYZ9 "
        });
        helper.selectAll();
        helper.copy();
        c.clear();
        c.forceActiveFocus();
        keySequence(StandardKey.Paste);
        compare(c.code, "k7qm2xyz");
        verify(c.complete);
        const spy = createTemporaryObject(signalSpyComponent, testCase, {
            target: c,
            signalName: "submitted"
        });
        keyClick(Qt.Key_Return);
        compare(spy.count, 1);
        keyClick(Qt.Key_Backspace);
        compare(c.code, "k7qm2xy");
    }

    // ProgressRing
    function test_progress_ring_describes_its_value_and_stops_spinning_on_reduced_motion() {
        const r = make("ProgressRing", {
            value: 0.4,
            label: "Sync: fetching 2 of 5 documents"
        });
        compare(r.Accessible.role, Accessible.ProgressBar);
        compare(r.Accessible.description, "40 percent");
        Theme.reducedMotion = true;
        r.indeterminate = true;
        verify(!findChild(r, "spin").running);
        Theme.reducedMotion = false;
        verify(findChild(r, "spin").running);
        Theme.reducedMotion = Qt.binding(() => Application.styleHints.accessibility.motionPreference === Qt.MotionPreference.ReducedMotion);
    }

    // PlShortcut
    function test_shortcut_reads_the_registry_and_tracks_text_focus() {
        // E3 (parallel) fills the registry; this checks only the wiring, with whatever the registry answers.
        const s = make("PlShortcut", {
            action: "tool-select",
            host: testCase
        });
        compare(s.sequences, SettingsModel.shortcutSequences("tool-select"));
        s.sequences = [];
        SettingsModel.shortcutsChanged();
        compare(s.sequences, SettingsModel.shortcutSequences("tool-select"), "re-read on shortcutsChanged");
        const field = make("PlTextField", {});
        field.forceActiveFocus();
        verify(s.textFocus);
        compare(s.enabled, !SettingsModel.requiresNoTextFocus("tool-select"));
        testCase.forceActiveFocus();
        verify(!s.textFocus);
        verify(s.enabled);
    }

    // IconRail
    function test_rail_marks_the_current_section_and_navigates() {
        const r = make("IconRail", {
            current: "files",
            height: 600
        });
        const spy = createTemporaryObject(signalSpyComponent, testCase, {
            target: r,
            signalName: "navigate"
        });
        const trash = findChild(r, "rail-trash");
        verify(trash !== null);
        compare(trash.Accessible.name, "Trash");
        mouseClick(trash);
        compare(spy.signalArguments[0][0], "trash");
        verify(findChild(r, "rail-files").active);
        const sync = findChild(r, "rail-sync");
        verify(sync.Accessible.name.indexOf("Sync") === 0);
    }

    function test_rail_sync_button_says_why_it_is_off() {
        // Unpaired (the test core has no account): Sync now is off and carries its reason.
        compare(SyncStatus.paired, false);
        const r = make("IconRail", {
            height: 600
        });
        const sync = findChild(r, "rail-sync");
        verify(!sync.enabled);
        compare(sync.disabledReason, "Sync starts once Paperline is paired with a server");
        compare(sync.Accessible.description, sync.disabledReason);
        const at = sync.mapToItem(testCase, sync.width / 2, sync.height / 2);
        compare(Gates.reasonAt(testCase, at.x, at.y), sync.disabledReason, "the screen's reason tooltip finds it");
    }

    function test_rail_sync_text_counts_documents_with_english_plurals() {
        // "1 document" comes from the English catalogue's numerus forms (TestCore installs it as main.cpp does).
        const r = make("IconRail", {
            height: 600
        });
        // syncText(paired, offline, done, total, lastSync) (E4 fix round 1: offline is SyncStatus's notice).
        compare(r.syncText(false, false, 0, 0, ""), "Sync: not paired");
        compare(r.syncText(true, true, 1, 3, ""), "Sync: offline");
        compare(r.syncText(true, false, 0, 1, ""), "Sync: fetching 0 of 1 document");
        compare(r.syncText(true, false, 2, 5, ""), "Sync: fetching 2 of 5 documents");
        compare(r.syncText(true, false, 5, 5, ""), "Sync: not synced yet", "no poll yet: nothing was checked");
        compare(r.syncText(true, false, 5, 5, "10:42"), "Sync: up to date, last sync 10:42");
    }

    function test_gates_formatters() {
        const now = new Date();
        const today = new Date(now.getFullYear(), now.getMonth(), now.getDate());
        compare(Gates.relativeDate(0), "");
        compare(Gates.relativeDate(-1), "");
        compare(Gates.relativeDate(today.getTime() + 60000), "Today");
        compare(Gates.relativeDate(today.getTime() - 3600000), "Yesterday");
        const older = new Date(today.getTime() - 10 * 86400000);
        compare(Gates.relativeDate(older.getTime()), older.toLocaleDateString(Qt.locale(), Locale.ShortFormat));
        compare(Gates.dateTime(0), "");
        verify(Gates.dateTime(older.getTime()) !== "");
        compare(Gates.dataSize(-5), Gates.dataSize(0), "a negative size reads as zero");
        verify(Gates.dataSize(2048) !== Gates.dataSize(0));
        // A fixed "now" (the UI goldens, E16): relative dates follow it, not the clock; 0 is the clock again.
        const fixed = new Date(2026, 0, 1, 12).getTime();
        Gates.fixedNow = fixed;
        compare(Gates.relativeDate(fixed - 3600000), "Today");
        compare(Gates.relativeDate(new Date(2025, 11, 31, 12).getTime()), "Yesterday");
        const before = new Date(2025, 11, 20, 12);
        compare(Gates.relativeDate(before.getTime()), before.toLocaleDateString(Qt.locale(), Locale.ShortFormat));
        Gates.fixedNow = 0;
        compare(Gates.relativeDate(today.getTime() + 60000), "Today");
        const lastYear = new Date(2025, 11, 31, 12);
        compare(Gates.relativeDate(lastYear.getTime()), lastYear.toLocaleDateString(Qt.locale(), Locale.ShortFormat));
    }

    // Gates message tables: every id part 1 publishes has text (E4, E9, E10 tables).
    function test_message_tables_cover_the_bridge_ids() {
        for (const id of ["offline", "serverBusy", "rePairNeeded", "rePairNeededRestart", "tlsUntrusted", "emptyAccount", "localDataNewer", "keyringLocked", "noKeyring", "sync10", "cacheNotDeleted", "unpairFailed", "unpairRecordStuck", "localDataUnavailable"])
            verify(Gates.notice(id) !== "", "notice " + id);
        for (const id of ["probeOk", "probeUnreachable", "probeTls", "probeNotRmfakecloud", "plainHttp", "codeIncomplete", "codeRejected", "sync10", "noServer", "pairError"])
            verify(Gates.pairing(id) !== "", "pairing " + id);
        for (const id of ["noAddress", "notFound", "unreachable", "confirmHostKey", "hostKeyChanged", "passwordNeeded", "authFailed", "incomplete", "noSpace", "mismatch", "backupFailed", "discoverNote", "refused", "notATablet"])
            verify(Gates.device(id, "SHA256:x") !== "", "device " + id);
        verify(Gates.device("hostKeyChanged", "SHA256:new").endsWith("SHA256:new"));
        for (const id of ["newerFormat", "unreadable", "incomplete", "archived", "downloadFailed", "epubPending", "passwordRejected", "keyringLocked"])
            verify(Gates.session(id) !== "", "session " + id);
        compare(Gates.session("keyringLocked"), Gates.notice("keyringLocked"), "one keyring text (CA57)");
        compare(Gates.notice(""), "");
    }

    // Plain text (global-constraints, D3 review; CA57): a caller's string is shown literally, never as rich text.
    function textsShowing(item, s) {
        let found = [];
        if (item === null || item === undefined)
            return found;
        if (item.text === s && item.textFormat !== undefined)
            found.push(item);
        for (let i = 0; i < item.children.length; ++i)
            found = found.concat(textsShowing(item.children[i], s));
        return found;
    }

    function test_caller_text_is_plain() {
        // Every control that shows a caller's string (CA57), with how many text items show it; popups are searched
        // from their content item. PlSelect's options and SplitButton's menu items are PlMenu rows: the PlMenu case
        // covers them.
        const markup = "<b>x</b>";
        const cases = [["PlButton", 1, make("PlButton", {
                    text: markup
                })], ["SplitButton", 1, make("SplitButton", {
                    text: markup
                })], ["Chip", 1, make("Chip", {
                    text: markup
                })], ["Chip suffix", 1, make("Chip", {
                    text: "draft",
                    kind: "partial",
                    suffix: markup
                })], ["Segmented", 1, make("Segmented", {
                    value: "a",
                    options: [
                        {
                            value: "a",
                            text: markup
                        }
                    ]
                })], ["KeyCap", 1, make("KeyCap", {
                    keys: markup
                })], ["Card", 1, make("Card", {
                    title: markup
                })], ["Toast text and action", 2, make("Toast", {
                    text: markup,
                    actionText: markup,
                    persistent: true,
                    error: false
                })], ["PlCheckBox", 1, make("PlCheckBox", {
                    text: markup
                })], ["PlSelect", 1, make("PlSelect", {
                    options: [
                        {
                            value: 1,
                            text: markup,
                            enabled: true,
                            reason: ""
                        }
                    ],
                    value: 1
                })], ["PlTextField placeholder", 1, make("PlTextField", {
                    placeholderText: markup
                })], ["Sheet", 1, make("Sheet", {
                    title: markup
                }).contentItem], ["PlToolTip", 1, make("PlToolTip", {
                    text: markup
                }).contentItem], ["PlMenu item, shortcut and note", 3, make("PlMenu", {
                    items: [
                        {
                            text: markup,
                            shortcut: markup
                        }
                    ],
                    note: markup
                }).contentItem]];
        for (const [label, count, root] of cases) {
            const texts = textsShowing(root, markup);
            compare(texts.length, count, label + " shows the caller's text");
            for (const t of texts)
                compare(t.textFormat, Text.PlainText, label + " shows it as plain text");
        }
    }

    Component {
        id: signalSpyComponent
        SignalSpy {}
    }

    function benchmark_PlButton_create() {
        make("PlButton", {
            text: "Open",
            iconName: "folder"
        }).destroy();
    }
    function benchmark_SplitButton_create() {
        make("SplitButton", {
            text: "New notebook"
        }).destroy();
    }
    function benchmark_Chip_create() {
        make("Chip", {
            text: "All",
            count: 9
        }).destroy();
    }
    function benchmark_Segmented_create() {
        make("Segmented", {
            options: [
                {
                    value: "a",
                    text: "A"
                },
                {
                    value: "b",
                    text: "B"
                }
            ]
        }).destroy();
    }
    function benchmark_PlTextField_create() {
        make("PlTextField", {
            placeholderText: "Find a setting"
        }).destroy();
    }
    function benchmark_KeyCap_create() {
        make("KeyCap", {
            keys: "Ctrl+K"
        }).destroy();
    }
    function benchmark_Card_create() {
        make("Card", {
            title: "Appearance"
        }).destroy();
    }
    function benchmark_Toast_create() {
        make("Toast", {
            text: "Exported",
            actionText: "",
            persistent: false,
            error: false
        }).destroy();
    }
    function benchmark_ToastHost_show() {
        const h = make("ToastHost", {});
        h.show("Exported", "", false, false);
        h.destroy();
    }
    function benchmark_Sheet_create() {
        make("Sheet", {
            title: "About"
        }).destroy();
    }
    function benchmark_PlToolTip_create() {
        make("PlToolTip", {
            text: "Tip"
        }).destroy();
    }
    function benchmark_Icon_create() {
        make("Icon", {
            iconName: "folder"
        }).destroy();
    }
    function benchmark_CodeBoxes_create() {
        make("CodeBoxes", {}).destroy();
    }
    function benchmark_ProgressRing_create() {
        make("ProgressRing", {
            value: 0.5
        }).destroy();
    }
    function benchmark_PlSelect_create() {
        make("PlSelect", {
            value: "a",
            options: [
                {
                    value: "a",
                    text: "A"
                }
            ]
        }).destroy();
    }
    function benchmark_PlCheckBox_create() {
        make("PlCheckBox", {
            text: "At startup"
        }).destroy();
    }
    function benchmark_PlMenu_create() {
        make("PlMenu", {
            items: [
                {
                    text: "Open"
                }
            ]
        }).destroy();
    }
    function benchmark_PlShortcut_create() {
        make("PlShortcut", {
            action: "zoom-in",
            host: testCase
        }).destroy();
    }
    function benchmark_Gates_reasonAt() {
        Gates.reasonAt(testCase, 10, 10);
    }
    function benchmark_IconRail_create() {
        make("IconRail", {
            height: 600
        }).destroy();
    }
}
