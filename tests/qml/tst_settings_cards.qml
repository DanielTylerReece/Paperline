// SPDX-License-Identifier: AGPL-3.0-or-later
import QtQuick
import QtTest
import Paperline
import Paperline.Style
import Paperline.Bridge
import Paperline.TestSeams

// The four Settings cards (spec §4.7; Task E8). State comes from the seams (each seam call replaces the whole override,
// so every call names the full state through sync() and device()); settings writes go to the test core's temporary
// settings file. Nothing here starts a discovery, a check, a probe or a backup: no network, no tablet.
// init() and cleanup() never assert (a failing check around a benchmark loops QtTest forever, G28).
TestCase {
    id: testCase
    name: "SettingsCards"
    when: windowShown
    // TestCase is invisible by default; its children must be visible to receive mouse events and childAt().
    visible: true
    width: 1100
    height: 900

    property var made: []
    // The settings this file writes, as the file found them (restored after every test).
    property var saved: ({})
    readonly property var syncBase: ({
            paired: true,
            connected: true,
            serverLabel: "Synthetic server",
            serverKind: "rmfakecloud",
            accountName: "synthetic-user",
            notice: "",
            lastSyncMs: null,
            keyringBackend: "Secret Service",
            keyringPersistent: true,
            unpairPending: false
        })
    readonly property var deviceBase: ({
            state: "idle",
            ssh: "notChecked",
            address: "",
            foundBy: "",
            hostKeyFingerprint: "",
            previousHostKeyFingerprint: "",
            model: "",
            software: "",
            infoReadMs: null,
            hasPassword: false,
            message: "",
            backupState: "idle",
            backupPhase: "",
            backupDone: 0,
            backupTotal: 0,
            backupPath: "",
            candidates: []
        })

    function sync(extra) {
        return Seams.syncStatus(JSON.stringify(Object.assign({}, testCase.syncBase, extra || {})));
    }

    function device(extra) {
        return Seams.device(JSON.stringify(Object.assign({}, testCase.deviceBase, extra || {})));
    }

    // Waits until SyncStatus and DeviceController show the base state init() set (a seam change reaches them on the
    // next drain, so a test that starts at once could still see the previous test's state).
    function settled() {
        tryCompare(SyncStatus, "paired", true);
        tryCompare(SyncStatus, "connected", true);
        tryCompare(SyncStatus, "notice", "");
        tryCompare(SyncStatus, "unpairPending", false);
        tryCompare(SyncStatus, "accountName", "synthetic-user");
        tryCompare(DeviceController, "state", "idle");
        tryCompare(DeviceController, "ssh", "notChecked");
        tryCompare(DeviceController, "hasPassword", false);
        tryCompare(DeviceController, "message", "");
        tryCompare(DeviceController, "backupState", "idle");
        tryCompare(DeviceController, "model", "");
        tryCompare(DeviceController, "hostKeyFingerprint", "");
    }

    function make(type, props) {
        testCase.settled();
        const component = Qt.createComponent("Paperline", type, Component.PreferSynchronous);
        verify(component.status === Component.Ready, type + ": " + component.errorString());
        const object = component.createObject(testCase, Object.assign({
            width: 560
        }, props || {}));
        verify(object !== null, type);
        testCase.made.push(object);
        return object;
    }

    // For the benchmarks: no assertion (G28).
    function create(type, props) {
        return Qt.createComponent("Paperline", type, Component.PreferSynchronous).createObject(testCase, Object.assign({
            width: 560
        }, props || {}));
    }

    function initTestCase() {
        testCase.saved = {
            theme: SettingsModel.theme,
            interval: SettingsModel.syncIntervalMin,
            atStartup: SettingsModel.syncAtStartup
        };
    }

    function init() {
        testCase.sync();
        testCase.device();
    }

    function cleanup() {
        for (const object of testCase.made)
            object.destroy();
        testCase.made = [];
        SettingsModel.resetShortcuts();
        SettingsModel.set("ui.theme", testCase.saved.theme);
        SettingsModel.set("sync.interval_min", testCase.saved.interval);
        SettingsModel.set("sync.at_startup", testCase.saved.atStartup);
    }

    function cleanupTestCase() {
        Seams.syncStatus("{}");
        Seams.device("{}");
    }

    // Account & sync

    function test_account_status_rows() {
        const card = make("AccountCard");
        tryCompare(findChild(card, "statusLabel"), "text", "Connected");
        verify(findChild(card, "statusDetail").text.indexOf("rmfakecloud") === 0);
        verify(findChild(card, "syncNow").enabled);
        verify(findChild(card, "unpair").visible);
        verify(!findChild(card, "pairSection").visible);
        verify(sync({
            connected: false
        }));
        tryCompare(findChild(card, "statusLabel"), "text", "Offline");
        verify(sync({
            paired: false,
            connected: false
        }));
        tryCompare(findChild(card, "statusLabel"), "text", "Not paired");
        verify(!findChild(card, "syncNow").enabled);
    }

    function test_account_server_fields_lock_while_paired() {
        const card = make("AccountCard");
        const url = findChild(card, "serverUrl");
        tryVerify(() => !url.enabled);
        compare(url.disabledReason, "Unpair to change the server");
        verify(!findChild(card, "serverType").enabled);
        compare(findChild(card, "serverType").disabledReason, "Unpair to change the server");
        verify(sync({
            paired: false,
            connected: false
        }));
        tryVerify(() => url.enabled);
        verify(findChild(card, "serverType").enabled);
        verify(findChild(card, "pairSection").visible);
    }

    function test_advanced_shows_the_ca_and_a_disabled_write_schema() {
        const card = make("AccountCard");
        const advanced = findChild(card, "advanced");
        verify(!findChild(card, "advancedRows").visible);
        mouseClick(advanced);
        tryVerify(() => findChild(card, "advancedRows").visible);
        compare(findChild(card, "caFingerprint").text, PairingController.caFingerprint !== "" ? PairingController.caFingerprint : "None");
        compare(findChild(card, "caFingerprint").textFormat, Text.PlainText);
        verify(!findChild(card, "chooseCa").enabled, "a CA change waits for unpairing");
        const schema = findChild(card, "writeSchema");
        verify(!schema.enabled);
        compare(schema.disabledReason, Gates.writeSchema);
        compare(schema.value, "v3", "rmfakecloud defaults to v3 (§4.7)");
        verify(sync({
            serverKind: "official"
        }));
        tryCompare(schema, "value", "v4");
    }

    function test_unpair_asks_first() {
        const card = make("AccountCard");
        mouseClick(findChild(card, "unpair"));
        const sheet = findChild(card, "unpairSheet");
        tryCompare(sheet, "opened", true);
        verify(findChild(sheet, "unpairText").text.indexOf("removes this server's documents from Paperline") >= 0);
        mouseClick(findChild(sheet, "cancel"));
        tryCompare(sheet, "visible", false);
    }

    // CA39: B6's notices and the pending unpair are shown, not dropped.
    function test_unpair_notices_and_pending_unpair_are_shown() {
        const card = make("AccountCard");
        for (const id of ["cacheNotDeleted", "unpairFailed", "unpairRecordStuck", "localDataUnavailable"]) {
            verify(sync({
                notice: id
            }));
            tryCompare(findChild(card, "noticeText"), "text", Gates.notice(id));
            verify(findChild(card, "noticeText").visible);
        }
        verify(sync({
            unpairPending: true
        }));
        tryVerify(() => findChild(card, "unpairPending").visible);
        verify(!findChild(card, "unpair").enabled);
        compare(findChild(card, "unpair").disabledReason, "Unpairing… it finishes when the keyring answers, or at the next start");
        verify(sync({
            unpairPending: false
        }));
        tryVerify(() => !findChild(card, "unpairPending").visible);
        verify(findChild(card, "unpair").enabled);
    }

    function test_offline_is_not_an_error_notice() {
        const card = make("AccountCard");
        verify(sync({
            connected: false,
            notice: "offline"
        }));
        tryCompare(SyncStatus, "notice", "offline");
        verify(!findChild(card, "noticeText").visible);
        compare(findChild(card, "statusDot").color, Theme.ink2);
        verify(sync({
            notice: "rePairNeeded"
        }));
        tryVerify(() => findChild(card, "noticeText").visible);
        compare(findChild(card, "statusDot").color, Theme.err);
        verify(findChild(card, "pairSection").visible, "a re-pair offers the code again");
    }

    function test_untrusted_certificate_shows_its_fingerprint_and_trust() {
        const card = make("AccountCard");
        verify(sync({
            notice: "tlsUntrusted",
            tlsFingerprint: "SHA256:synthetic-server-cert"
        }));
        tryVerify(() => findChild(card, "trustCa").visible);
        verify(findChild(card, "trustCa").enabled, "trusting the CA is how a paired account recovers");
        compare(findChild(card, "tlsFingerprint").text, "SHA256:synthetic-server-cert");
        compare(findChild(card, "tlsFingerprint").textFormat, Text.PlainText);
    }

    // CA57: a check that could not run is a failure, never "-1 documents"; with the keyring notice it points to Sync now.
    function test_a_failed_library_check_is_not_a_count() {
        const card = make("AccountCard");
        compare(card.verifiedText(12, 0, 1), "Library verified: 12 documents, 0 missing, 1 unreadable");
        compare(card.verifiedText(-1, 0, 0), "The check could not run.");
        verify(sync({
            notice: "keyringLocked"
        }));
        tryCompare(SyncStatus, "notice", "keyringLocked");
        compare(card.verifiedText(-1, 0, 0), "The check could not run: Paperline can't read the system keyring. Unlock the keyring and choose Sync now.");
    }

    function test_sync_every_and_at_startup_write_settings() {
        const card = make("AccountCard");
        findChild(findChild(card, "syncEvery"), "selectMenu").triggered(0);
        tryCompare(SettingsModel, "syncIntervalMin", 5);
        compare(findChild(card, "syncEvery").value, 5);
        const startup = findChild(card, "atStartup");
        const before = SettingsModel.syncAtStartup;
        mouseClick(startup);
        tryCompare(SettingsModel, "syncAtStartup", !before);
        // The box keeps following the setting after a click (a toggle must not break the binding).
        SettingsModel.set("sync.at_startup", before);
        tryCompare(startup, "checked", before);
    }

    function test_keyring_line_names_the_backend() {
        const card = make("AccountCard");
        tryCompare(findChild(card, "keyringText"), "text", "Tokens are stored in Secret Service");
        compare(findChild(card, "keyringText").textFormat, Text.PlainText);
        verify(sync({
            keyringPersistent: false,
            keyringBackend: ""
        }));
        tryCompare(findChild(card, "keyringText"), "text", Gates.notice("noKeyring"));
    }

    function test_account_outside_strings_are_plain_text() {
        const card = make("AccountCard");
        verify(sync({
            accountName: "<b>synthetic</b>",
            keyringBackend: "<i>wallet</i>"
        }));
        tryCompare(findChild(card, "accountName"), "text", "<b>synthetic</b>");
        for (const name of ["accountName", "keyringText", "statusDetail", "accountSeen", "noticeText", "probeText"])
            compare(findChild(card, name).textFormat, Text.PlainText, name);
    }

    // Tablet connection

    function test_tablet_discovery_states_and_reconnect_disabled() {
        const card = make("TabletCard");
        verify(device({
            state: "discovering",
            ssh: "waiting"
        }));
        tryCompare(findChild(card, "deviceStatus"), "text", "Searching the local network…");
        compare(findChild(card, "discoverNote").text, Gates.device("discoverNote", ""));
        verify(findChild(card, "discoverNote").text.indexOf("DNS resolver") >= 0, "CA44: the resolver lookup is stated");
        verify(!findChild(card, "discover").enabled);
        verify(findChild(card, "cancelDiscover").visible);
        const found = {
            state: "found",
            address: "192.0.2.40",
            model: "reMarkable 2",
            foundBy: "lanScan",
            ssh: "reachable"
        };
        verify(device(found));
        tryCompare(findChild(card, "deviceStatus"), "text", "Found reMarkable 2 at 192.0.2.40");
        verify(findChild(card, "backupButton").enabled);
        verify(!findChild(card, "cancelDiscover").visible);
        const reconnect = findChild(card, "reconnectButton");
        verify(!reconnect.enabled);
        compare(reconnect.disabledReason, Gates.proxyRepair);
        verify(device(Object.assign({}, found, {
            ssh: "notChecked"
        })));
        tryVerify(() => !findChild(card, "backupButton").enabled);
        compare(findChild(card, "backupButton").disabledReason, "Find the tablet and check SSH first");
    }

    function test_several_tablets_offer_a_choice() {
        const card = make("TabletCard");
        verify(device({
            state: "multiple",
            candidates: [
                {
                    address: "192.0.2.40",
                    banner: "SSH-2.0-<b>dropbear</b>",
                    foundBy: "lanScan"
                },
                {
                    address: "192.0.2.41",
                    banner: "SSH-2.0-dropbear",
                    foundBy: "lanScan"
                }
            ]
        }));
        tryCompare(findChild(card, "deviceStatus"), "text", "Choose your tablet");
        const first = findChild(card, "candidate-0");
        verify(first.visible);
        compare(first.text, "192.0.2.40");
        compare(first.toolTipText, "SSH-2.0-<b>dropbear</b>");
        verify(findChild(card, "candidate-1").visible);
    }

    function test_unknown_host_key_offers_trust() {
        const card = make("TabletCard");
        verify(device({
            ssh: "hostKeyUnknown",
            hostKeyFingerprint: "SHA256:first",
            message: "confirmHostKey"
        }));
        tryVerify(() => findChild(card, "trustKey").visible);
        compare(findChild(card, "hostKeyMessage").text, Gates.device("confirmHostKey", "SHA256:first"));
        verify(!findChild(card, "deviceMessage").visible, "the key prompt is shown once");
    }

    function test_changed_host_key_shows_both_fingerprints() {
        const card = make("TabletCard");
        verify(device({
            ssh: "hostKeyChanged",
            hostKeyFingerprint: "SHA256:new",
            previousHostKeyFingerprint: "SHA256:old",
            message: "hostKeyChanged"
        }));
        const sheet = findChild(card, "hostKeySheet");
        tryCompare(sheet, "opened", true);
        compare(findChild(sheet, "previousKey").text, "SHA256:old");
        compare(findChild(sheet, "newKey").text, "SHA256:new");
        compare(findChild(sheet, "hostKeyText").text, Gates.device("hostKeyChanged", "SHA256:new"));
        for (const name of ["previousKey", "newKey", "hostKeyText"])
            compare(findChild(sheet, name).textFormat, Text.PlainText, name);
        mouseClick(findChild(sheet, "keepRefusing"));
        tryCompare(sheet, "visible", false);
        verify(findChild(card, "reviewKey").visible, "the changed key can be reviewed again");
    }

    function test_password_is_write_only() {
        const card = make("TabletCard");
        const field = findChild(card, "passwordField");
        verify(field.visible);
        compare(field.echoMode, TextInput.Password);
        field.forceActiveFocus();
        field.text = "synthetic-pass-1";
        mouseClick(findChild(card, "savePassword"));
        compare(field.text, "", "the field clears at once");
        const meta = DeviceController;
        for (const name in meta)
            if (typeof meta[name] === "string")
                verify(meta[name] !== "synthetic-pass-1", name);
        verify(device({
            hasPassword: true
        }));
        tryVerify(() => findChild(card, "passwordStored").visible);
        verify(!field.visible);
        // The test core kept the password in memory (no confirmed key): remove it again.
        DeviceController.removePassword();
        verify(Seams.device("{}"));
        tryCompare(DeviceController, "hasPassword", false);
    }

    // E9 hand-off: no Backup, Forget host key or Remove password while a check or a backup runs.
    function test_busy_tablet_disables_backup_forget_and_remove() {
        const card = make("TabletCard");
        const ready = {
            state: "found",
            address: "192.0.2.40",
            model: "reMarkable 2",
            foundBy: "manual",
            ssh: "reachable",
            hostKeyFingerprint: "SHA256:synthetic",
            hasPassword: true
        };
        verify(device(ready));
        tryVerify(() => findChild(card, "backupButton").enabled);
        verify(findChild(card, "forgetKey").enabled);
        verify(findChild(card, "removePassword").enabled);
        for (const busy of [
            {
                ssh: "waiting"
            },
            {
                backupState: "estimating"
            },
            {
                backupState: "running",
                backupPhase: "copying"
            }
        ]) {
            verify(device(Object.assign({}, ready, busy)));
            tryVerify(() => !findChild(card, "backupButton").enabled, 5000, JSON.stringify(busy));
            verify(!findChild(card, "forgetKey").enabled, JSON.stringify(busy));
            verify(!findChild(card, "removePassword").enabled, JSON.stringify(busy));
            compare(findChild(card, "forgetKey").disabledReason, "Wait until the tablet check or the backup has finished");
            verify(!findChild(card, "checkTablet").enabled, JSON.stringify(busy));
        }
        verify(device(ready));
        tryVerify(() => findChild(card, "forgetKey").enabled);
    }

    // E9: a backup needs a confirmed tablet model (spec §11.3 step 2).
    function test_an_unconfirmed_device_is_not_backed_up() {
        const card = make("TabletCard");
        verify(device({
            state: "found",
            address: "192.0.2.40",
            model: "Board",
            foundBy: "manual",
            ssh: "reachable",
            message: "notATablet"
        }));
        tryCompare(findChild(card, "deviceMessage"), "text", Gates.device("notATablet", ""));
        verify(!findChild(card, "backupButton").enabled);
        compare(findChild(card, "backupButton").disabledReason, Gates.device("notATablet", ""));
        verify(device({
            state: "found",
            address: "192.0.2.40",
            foundBy: "manual",
            ssh: "reachable"
        }));
        tryVerify(() => !findChild(card, "deviceMessage").visible);
        verify(!findChild(card, "backupButton").enabled, "no model read yet");
    }

    // E9: device messages are shown through Gates.device, one text per id.
    function test_device_messages_are_shown() {
        const card = make("TabletCard");
        for (const id of ["keyringNotChanged", "busy", "withdrawalsFull", "refused", "notATablet", "keyringLocked", "authFailed", "unreachable", "passwordNeeded", "noAddress"]) {
            verify(device({
                message: id,
                hasPassword: id === "keyringNotChanged"
            }));
            tryCompare(findChild(card, "deviceMessage"), "text", Gates.device(id, ""));
            verify(findChild(card, "deviceMessage").visible, id);
        }
        verify(device({
            message: "notFound",
            state: "notFound"
        }));
        tryVerify(() => !findChild(card, "deviceMessage").visible);
        verify(findChild(card, "notFoundText").visible, "not found has its own guidance");
    }

    function test_tablet_outside_strings_are_plain_text() {
        const card = make("TabletCard");
        verify(device({
            state: "found",
            address: "192.0.2.40",
            model: "<b>Board</b>",
            software: "<i>1.0</i>",
            infoReadMs: 1700000000000,
            foundBy: "manual",
            ssh: "reachable",
            hostKeyFingerprint: "SHA256:<b>x</b>"
        }));
        tryCompare(findChild(card, "deviceStatus"), "text", "Found <b>Board</b> at 192.0.2.40");
        tryVerify(() => findChild(card, "deviceInfo").visible);
        verify(findChild(card, "deviceInfo").text.indexOf("<i>1.0</i>") >= 0);
        for (const name of ["deviceStatus", "deviceInfo", "hostKeyFingerprint", "hostKeyMessage", "deviceMessage", "backupDir", "keyringName"])
            compare(findChild(card, name).textFormat, Text.PlainText, name);
    }

    function test_page_size_and_backup_folder_rows() {
        const card = make("TabletCard");
        const size = findChild(card, "pageSize");
        compare(size.options.map(o => o.value), ["rm2", "rmpp", "rmppm"]);
        compare(size.options[0].text, "reMarkable 1/2 (1404×1872)");
        // SET-03: with no size chosen, the select shows the detected tablet's size (pl-device default_page_size).
        if (SettingsModel.pageSize === "") {
            compare(size.value, "rm2");
            verify(device({
                model: "reMarkable Paper Pro Move"
            }));
            tryCompare(size, "value", "rmppm");
        }
        findChild(size, "selectMenu").triggered(1);
        tryCompare(SettingsModel, "pageSize", "rmpp");
        compare(size.value, "rmpp");
        // The key cannot be unset again; rm2 is what an unset key shows for an unknown tablet.
        SettingsModel.set("notebook.page_size", "rm2");
        compare(findChild(card, "backupDir").text, SettingsModel.backupDir !== "" ? SettingsModel.backupDir : "the Paperline data folder");
    }

    // Appearance

    function test_appearance_tiles_set_the_theme() {
        const card = make("AppearanceCard");
        mouseClick(findChild(card, "theme-dark"));
        tryCompare(SettingsModel, "theme", "dark");
        verify(findChild(card, "theme-dark").Accessible.checked);
        verify(!findChild(card, "theme-light").Accessible.checked);
        mouseClick(findChild(card, "theme-system"));
        tryCompare(SettingsModel, "theme", "system");
        compare(findChild(card, "language").options[0].value, "");
        compare(findChild(card, "language").options[1].value, "en");
    }

    // Keyboard shortcuts

    function test_shortcut_capture_conflict_and_reset() {
        const card = make("ShortcutsCard", {
            height: 900
        });
        const row = findChild(card, "shortcut-tool-select");
        mouseClick(row);
        verify(row.capturing);
        keyClick(Qt.Key_T);
        compare(findChild(card, "conflictText").text, "Already used by Text tool");
        verify(row.capturing, "a refused binding keeps capturing");
        keyClick(Qt.Key_V, Qt.ShiftModifier);
        tryCompare(row, "capturing", false);
        compare(SettingsModel.shortcut("tool-select"), "Shift+V");
        mouseClick(findChild(card, "resetShortcuts"));
        compare(SettingsModel.shortcut("tool-select"), "V");
    }

    // E3 as built: the action's own id and "?" mean the binding is not valid, another id that the keys are taken.
    function test_shortcut_refusal_kinds() {
        const card = make("ShortcutsCard", {
            height: 900
        });
        card.bind("tool-select", "Ctrl");
        compare(findChild(card, "conflictText").text, "Not a valid shortcut", "a modifier alone is not a binding");
        card.bind("", "X");
        compare(findChild(card, "conflictText").text, "Not a valid shortcut", "the empty action's answer");
        card.bind("tool-select", "T");
        compare(findChild(card, "conflictText").text, "Already used by Text tool");
        compare(SettingsModel.shortcut("tool-select"), "V", "a refusal stores nothing");
    }

    function test_escape_and_focus_loss_end_a_capture() {
        const card = make("ShortcutsCard", {
            height: 900
        });
        const row = findChild(card, "shortcut-tool-select");
        mouseClick(row);
        verify(row.capturing);
        keyClick(Qt.Key_Escape);
        verify(!row.capturing);
        compare(SettingsModel.shortcut("tool-select"), "V");
        mouseClick(row);
        verify(row.capturing);
        findChild(card, "resetShortcuts").forceActiveFocus();
        tryVerify(() => !row.capturing);
    }

    function test_a_hold_action_takes_a_modifier() {
        const card = make("ShortcutsCard", {
            height: 900
        });
        const row = findChild(card, "shortcut-suspend-snap");
        mouseClick(row);
        verify(row.capturing);
        keyPress(Qt.Key_Shift, Qt.ShiftModifier);
        keyRelease(Qt.Key_Shift, Qt.NoModifier);
        tryCompare(row, "capturing", false);
        compare(SettingsModel.shortcut("suspend-snap"), "Shift");
    }

    function test_shortcut_rows_filter() {
        const card = make("ShortcutsCard", {
            filter: "zoom",
            height: 900
        });
        compare(card.visibleRows, 3);
        verify(card.matches);
        card.filter = "no such setting anywhere";
        verify(!card.matches);
        card.filter = "keyboard";
        compare(card.visibleRows, SettingsModel.actions().length, "a card found by its title shows every row");
    }

    function benchmark_AccountCard_create() {
        testCase.create("AccountCard").destroy();
    }
    function benchmark_TabletCard_create() {
        testCase.create("TabletCard").destroy();
    }
    function benchmark_AppearanceCard_create() {
        testCase.create("AppearanceCard").destroy();
    }
    function benchmark_ShortcutsCard_create() {
        testCase.create("ShortcutsCard", {
            height: 900
        }).destroy();
    }
}
