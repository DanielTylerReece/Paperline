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
    // The backup folders a test made in the test core's backup folder (G39), removed by cleanup() if still there.
    property var madeBackups: []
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
            atStartup: SettingsModel.syncAtStartup,
            pageSize: SettingsModel.pageSize,
            serverKind: PairingController.serverKind,
            serverUrl: PairingController.serverUrl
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
        SettingsModel.set("notebook.page_size", testCase.saved.pageSize);
        // A G39 test that stopped early leaves its backup folders: removed, and the list read again.
        if (testCase.madeBackups.length > 0) {
            for (const name of testCase.madeBackups)
                Seams.removeBackupDir(name);
            testCase.madeBackups = [];
            DeviceController.refreshBackups();
        }
    }

    function cleanupTestCase() {
        Seams.syncStatus("{}");
        Seams.device("{}");
        // The server one test chose (setServer: an unpaired engine sends nothing, B6) goes back to the one found.
        if (testCase.saved.serverKind === "official")
            PairingController.setServer("official", "");
        else if (testCase.saved.serverUrl !== "")
            PairingController.setServer("rmfakecloud", testCase.saved.serverUrl);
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

    // I1: a URL PairingController refuses keeps its previous server; that server is not probed (its answer would read as
    // the typed URL's), the refusal stays shown and Pair waits. The valid server is loopback's closed discard port, as in
    // tst_pairing: a probe of it (the bug) answers at once without leaving the machine.
    function test_a_refused_url_after_a_valid_one_is_not_probed() {
        const card = make("AccountCard");
        verify(sync({
            paired: false,
            connected: false
        }));
        const url = findChild(card, "serverUrl");
        tryVerify(() => url.enabled);
        PairingController.setServer("rmfakecloud", "http://127.0.0.1:9");
        compare(PairingController.serverUrl, "http://127.0.0.1:9");
        tryCompare(url, "text", "http://127.0.0.1:9");
        verify(card.serverShown);
        url.text = "not a server";
        verify(!card.serverShown, "Pair waits until PairingController shows the typed server");
        url.editingFinished();
        compare(PairingController.probeMessage, "noServer");
        compare(PairingController.serverUrl, "http://127.0.0.1:9", "the refused URL changed nothing");
        const pair = findChild(card, "pairButton");
        verify(!pair.enabled);
        compare(pair.disabledReason, Gates.pairing("noServer"));
        wait(500);
        compare(PairingController.probeState, "unreachable", "no probe of the previous server");
        compare(PairingController.probeMessage, "noServer");
        compare(findChild(card, "probeText").text, Gates.pairing("noServer"));
        verify(findChild(card, "probeText").visible);
    }

    // R2-M1 (ratified fix): the server-type picker on the shared test core. Unpaired, its engine sends nothing (B6); the
    // one probe goes to loopback's closed discard port, as in tst_pairing. Official needs no URL; Self-hosted can be
    // picked before a URL exists; a URL then hands the server to PairingController. cleanupTestCase restores the server.
    function test_server_type_picker() {
        const card = make("AccountCard");
        verify(sync({
            paired: false,
            connected: false
        }));
        const type = findChild(card, "serverType");
        const url = findChild(card, "serverUrl");
        const pair = findChild(card, "pairButton");
        tryVerify(() => type.enabled && url.enabled);
        PairingController.setServer("rmfakecloud", "http://127.0.0.1:9");
        tryCompare(url, "text", "http://127.0.0.1:9");
        mouseClick(findChild(type, "segment1"));
        compare(PairingController.serverKind, "official");
        compare(type.value, "official");
        verify(!url.visible, "the official cloud needs no URL");
        verify(card.serverShown);
        compare(pair.disabledReason, Gates.pairing("codeIncomplete"), "only the code is missing");
        mouseClick(findChild(type, "segment0"));
        compare(type.value, "rmfakecloud", "Self-hosted before a URL exists");
        compare(PairingController.serverKind, "official", "nothing to hand over yet");
        verify(url.visible && url.enabled);
        compare(url.text, "");
        verify(!card.serverShown);
        compare(pair.disabledReason, Gates.pairing("noServer"));
        url.text = "http://127.0.0.1:9";
        url.editingFinished();
        compare(PairingController.serverKind, "rmfakecloud");
        compare(PairingController.serverUrl, "http://127.0.0.1:9");
        compare(card.pickedKind, "", "PairingController's server is shown again");
        verify(card.serverShown);
    }

    function test_advanced_shows_the_ca_and_a_disabled_write_schema() {
        const card = make("AccountCard");
        const advanced = findChild(card, "advanced");
        verify(!findChild(card, "advancedRows").visible);
        mouseClick(advanced);
        tryVerify(() => findChild(card, "advancedRows").visible);
        compare(findChild(card, "caFingerprint").text, PairingController.caFingerprint !== "" ? PairingController.caFingerprint : "None");
        compare(findChild(card, "caFingerprint").textFormat, Text.PlainText);
        verify(findChild(card, "chooseCa").enabled, "trusting a CA does not unpair (E4), so it is offered while paired (M10)");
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
        verify(device({
            state: "discovering"
        }));
        tryCompare(findChild(card, "checkTablet"), "disabledReason", "Wait until discovery has finished");
        verify(!findChild(card, "checkTablet").enabled, "M8");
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
        // Words stay whole when the sentence wraps (E16 goldens; fix round 1, review M1).
        compare(findChild(card, "hostKeyMessage").wrapMode, Text.Wrap);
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
        // E16 goldens: the sentence wraps between words ("Confir / m" before); a long fingerprint still breaks.
        compare(findChild(sheet, "hostKeyText").wrapMode, Text.Wrap);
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
        for (const id of ["keyringNotChanged", "busy", "withdrawalsFull", "withdrawalNotSaved", "oldPasswordKept", "refused", "notATablet", "keyringLocked", "authFailed", "unreachable", "passwordNeeded", "noAddress"]) {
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
        // G29 R1-2: after a refused removal a discovery that found nothing keeps the removal's message; the
        // not-found guidance shows from the state beside it.
        verify(device({
            message: "keyringNotChanged",
            state: "notFound",
            hasPassword: true
        }));
        tryCompare(findChild(card, "deviceMessage"), "text", Gates.device("keyringNotChanged", ""));
        verify(findChild(card, "deviceMessage").visible);
        verify(findChild(card, "notFoundText").visible, "the not-found guidance stays");
        verify(findChild(card, "passwordStored").visible);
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

    // SET-03 and M11: with nothing chosen the select shows the tablet's size (DeviceController.defaultPageSize, from
    // pl-device); the caption says nothing reads it yet; a choice is stored. cleanup() restores the size found.
    function test_page_size_default_caption_and_backup_folder() {
        const card = make("TabletCard");
        const size = findChild(card, "pageSize");
        compare(size.options.map(o => o.value), ["rm2", "rmpp", "rmppm"]);
        compare(size.options[0].text, "reMarkable 1/2 (1404×1872)");
        SettingsModel.set("notebook.page_size", "");
        tryCompare(SettingsModel, "pageSize", "");
        compare(DeviceController.defaultPageSize, "rm2", "no model read: the unknown-model size");
        compare(size.value, "rm2");
        verify(device({
            model: "reMarkable Paper Pro Move"
        }));
        tryCompare(DeviceController, "defaultPageSize", "rmppm");
        compare(size.value, "rmppm");
        verify(device({
            model: "reMarkable Paper Pro"
        }));
        tryCompare(size, "value", "rmpp");
        compare(findChild(card, "pageSizeNote").text, Gates.newNotebooks);
        verify(findChild(card, "pageSizeNote").visible);
        findChild(size, "selectMenu").triggered(2);
        tryCompare(SettingsModel, "pageSize", "rmppm");
        compare(size.value, "rmppm");
        compare(findChild(card, "backupDir").text, SettingsModel.backupDir !== "" ? SettingsModel.backupDir : "the Paperline data folder");
    }

    // I2: SettingsModel refuses exactly the addresses the tablet layer would ignore (E9 valid_address); the field says
    // so and nothing is stored. Only refused values are typed: no address is ever stored here.
    function test_an_address_the_tablet_layer_ignores_is_refused() {
        const card = make("TabletCard");
        const before = SettingsModel.tabletAddress;
        const field = findChild(card, "tabletAddress");
        try {
            for (const bad of ["192.0.2.40:22", "tablet.", "-tablet", "user@192.0.2.40"]) {
                field.text = bad;
                field.editingFinished();
                compare(SettingsModel.tabletAddress, before, bad);
                verify(field.invalid, bad);
                verify(findChild(card, "addressRefused").visible, bad);
            }
        } finally {
            // Whatever failed above, the address found is stored again.
            SettingsModel.set("tablet.address", before);
        }
        field.text = before;
        field.editingFinished();
        verify(!field.invalid);
        verify(!findChild(card, "addressRefused").visible);
    }

    // M5: the changed-key sheet closes when no changed key waits any more.
    function test_the_changed_key_sheet_closes_when_the_change_is_gone() {
        const card = make("TabletCard");
        verify(device({
            ssh: "hostKeyChanged",
            hostKeyFingerprint: "SHA256:new",
            previousHostKeyFingerprint: "SHA256:old",
            message: "hostKeyChanged"
        }));
        const sheet = findChild(card, "hostKeySheet");
        tryCompare(sheet, "opened", true);
        verify(device({
            ssh: "notChecked",
            hostKeyFingerprint: "SHA256:new"
        }));
        tryCompare(sheet, "visible", false);
    }

    // M6: text typed into the password field is dropped when the field hides (a password stored meanwhile).
    function test_typed_password_is_dropped_when_its_field_hides() {
        const card = make("TabletCard");
        const field = findChild(card, "passwordField");
        field.text = "synthetic-pass-2";
        verify(device({
            hasPassword: true
        }));
        tryVerify(() => !field.visible);
        compare(field.text, "");
    }

    // M9: Enter in the password field hands the password over like Save (the test core keeps it in memory: no host key
    // is confirmed) and clears the field; then it is removed again.
    function test_enter_saves_the_password() {
        const card = make("TabletCard");
        const field = findChild(card, "passwordField");
        field.forceActiveFocus();
        field.text = "synthetic-pass-3";
        keyClick(Qt.Key_Return);
        compare(field.text, "");
        verify(Seams.device("{}"));
        tryCompare(DeviceController, "hasPassword", true);
        DeviceController.removePassword();
        tryCompare(DeviceController, "hasPassword", false);
    }

    // M9: Check tablet runs E9's check; with no address stored the core answers at once (noAddress) and reaches nothing.
    function test_check_tablet_without_an_address_asks_for_one() {
        if (SettingsModel.tabletAddress !== "")
            skip("an address is stored: Check would reach it");
        const card = make("TabletCard");
        verify(Seams.device("{}"));
        tryCompare(DeviceController, "address", "");
        tryCompare(DeviceController, "ssh", "notChecked");
        const check = findChild(card, "checkTablet");
        tryVerify(() => check.enabled);
        mouseClick(check);
        tryCompare(DeviceController, "message", "noAddress");
        tryCompare(findChild(card, "deviceMessage"), "text", Gates.device("noAddress", ""));
    }

    // G39: the backups in the backup folder and their total size (spec §11.4). The core's own listing reads the test
    // core's backup folder, where the seams make synthetic backup folders (removed again by each test, and by cleanup()
    // if a test stopped early); the other states come from the seam's synthetic list.

    // A synthetic backup for the seam's list, taken `secs` seconds after 2023-11-14 22:13:20 UTC.
    function backup(secs, bytes, extra) {
        const taken = new Date(Date.UTC(2023, 10, 14, 22, 13, 20 + secs)).toISOString().replace(".000Z", "Z");
        return Object.assign({
            path: "/nonexistent/backups/rm2-" + secs,
            model: "rm2",
            taken: taken,
            bytes: bytes,
            bytesApproximate: false,
            verified: true
        }, extra || {});
    }

    // The text of `name` in row `index` of the card's backup list, once the row exists.
    function rowText(card, index, name) {
        tryVerify(() => findChild(card, "backupRow-" + index) !== null, 5000, "row " + index);
        return findChild(findChild(card, "backupRow-" + index), name).text;
    }

    // Makes the backup folder `name` in the test core's backup folder (cleanup() removes it).
    function makeBackup(name) {
        testCase.madeBackups.push(name);
        verify(Seams.makeBackupDir(name), name);
    }

    // Removes the backup folders this test made and waits until the core lists none again.
    function removeBackups() {
        for (const name of testCase.madeBackups)
            verify(Seams.removeBackupDir(name), name);
        testCase.madeBackups = [];
        DeviceController.refreshBackups();
        tryVerify(() => DeviceController.backups.length === 0, 5000, "the backup folder is empty again");
    }

    // Newest first, with when each was taken, the model's product name, whether it verified and its size; the card reads
    // the folder when it is created (Settings opening), so backups made before are listed with nothing else asking.
    function test_backups_are_listed_newest_first_when_the_card_opens() {
        for (const name of ["rm2-20231114-221321", "paper-pro-20231114-221322", "rm2-20231114-221320"])
            makeBackup(name);
        // The newest finished and verified: its receipt (pl-device's format) gives its size.
        verify(Seams.writeFile(Seams.backupRoot() + "/paper-pro-20231114-221322/receipt.toml", "format = 1\nmodel = \"paper-pro\"\nsoftware = \"20261101120000\"\ntaken = \"2023-11-14T22:13:22Z\"\nroots = [\"home/root\", \"etc\", \"usr/local\"]\nfiles = 15\nlinks = 1\nbytes = 337045\nverified = true\nmismatches = []\n"));
        const card = make("TabletCard");
        tryVerify(() => DeviceController.backups.length === 3, 5000, "the folder read when the card opened");
        compare(DeviceController.backups.map(b => b.taken), ["2023-11-14T22:13:22Z", "2023-11-14T22:13:21Z", "2023-11-14T22:13:20Z"]);
        tryCompare(findChild(card, "backupRows"), "count", 3);
        for (let i = 0; i < 3; ++i)
            compare(rowText(card, i, "backupTaken"), DeviceController.backups[i].takenAt, "row " + i);
        verify(DeviceController.backups[0].model !== "paper-pro", "the product name, not the folder's slug");
        compare(rowText(card, 0, "backupDetails"), DeviceController.backups[0].model + " · Verified");
        compare(rowText(card, 0, "backupSize"), Gates.dataSize(337045));
        compare(rowText(card, 1, "backupDetails"), "reMarkable 2 · Not verified");
        compare(rowText(card, 1, "backupSize"), Gates.dataSize(0));
        compare(findChild(card, "backupsTotal").text, "Total " + Gates.dataSize(337045));
        verify(!findChild(card, "noBackups").visible);
        removeBackups();
    }

    // A backup that finishes reads the folder again (backupFinished), so the backup it made is listed.
    function test_a_finished_backup_reads_the_folder_again() {
        makeBackup("rm2-20231114-221320");
        const card = make("TabletCard");
        tryVerify(() => DeviceController.backups.length === 1, 5000, "the folder read when the card opened");
        makeBackup("rm2-20231114-221321");
        verify(testCase.device({
            backupState: "verified",
            backupsFinished: 1
        }));
        tryVerify(() => DeviceController.backups.length === 2, 5000, "the folder read again after backupFinished");
        tryCompare(findChild(card, "backupRows"), "count", 2);
        removeBackups();
    }

    // Sizes and the total go through one helper: "at least" for a size the listing could count only in part, and for
    // a total over one.
    function test_approximate_sizes_and_their_total_say_at_least() {
        compare(Gates.backupSize(2048, true), "at least " + Gates.dataSize(2048));
        compare(Gates.backupSize(2048, false), Gates.dataSize(2048));
        const card = make("TabletCard");
        verify(testCase.device({
            backups: [backup(1, 2048, {
                    bytesApproximate: true,
                    verified: false
                }), backup(0, 1024)]
        }));
        tryCompare(findChild(card, "backupsTotal"), "text", "Total at least " + Gates.dataSize(3072));
        tryCompare(findChild(card, "backupRows"), "count", 2);
        compare(rowText(card, 0, "backupSize"), "at least " + Gates.dataSize(2048));
        compare(rowText(card, 1, "backupSize"), Gates.dataSize(1024));
        verify(testCase.device({
            backups: [backup(1, 2048), backup(0, 1024)]
        }));
        tryCompare(findChild(card, "backupsTotal"), "text", "Total " + Gates.dataSize(3072));
        tryVerify(() => rowText(card, 0, "backupSize") === Gates.dataSize(2048));
    }

    // A list cut at pl-device's bound (256, newest kept): the total says "at least", each listed size stays exact, and
    // the list scrolls inside the card.
    function test_a_cut_list_total_says_at_least() {
        const card = make("TabletCard");
        const full = [];
        for (let i = 255; i >= 0; --i)
            full.push(backup(i, 1024));
        verify(testCase.device({
            backups: full,
            backupsCut: true
        }));
        tryCompare(findChild(card, "backupsTotal"), "text", "Total at least " + Gates.dataSize(256 * 1024));
        const rows = findChild(card, "backupRows");
        tryCompare(rows, "count", 256);
        verify(rows.interactive, "a long list scrolls");
        compare(rows.height, 5 * 48);
        compare(rowText(card, 0, "backupSize"), Gates.dataSize(1024));
        verify(testCase.device({
            backups: full
        }));
        tryCompare(findChild(card, "backupsTotal"), "text", "Total " + Gates.dataSize(256 * 1024));
    }

    // Nothing in the folder: "No backups yet." A folder that cannot be read: the list's message instead, and a total over
    // what was read says "at least".
    function test_no_backups_yet_and_an_unreadable_folder() {
        const card = make("TabletCard");
        verify(testCase.device({
            backups: []
        }));
        tryCompare(findChild(card, "noBackups"), "visible", true);
        compare(findChild(card, "noBackups").text, "No backups yet.");
        compare(findChild(card, "noBackups").text, Gates.noBackups);
        verify(!findChild(card, "backupsTotal").visible);
        verify(!findChild(card, "backupsMessage").visible);
        verify(testCase.device({
            backups: [],
            backupsMessage: "backupsUnreadable"
        }));
        tryCompare(findChild(card, "backupsMessage"), "visible", true);
        compare(findChild(card, "backupsMessage").text, Gates.device("backupsUnreadable", ""));
        verify(!findChild(card, "noBackups").visible, "an unreadable folder is not an empty one");
        verify(testCase.device({
            backups: [backup(0, 1024)],
            backupsMessage: "backupsUnreadable"
        }));
        tryCompare(findChild(card, "backupsTotal"), "text", "Total at least " + Gates.dataSize(1024));
        verify(findChild(card, "backupsMessage").visible);
    }

    // The model, the time and the size are plain text; each row offers only Show folder (a percent-encoded file URL,
    // named for its backup); nothing deletes a backup. "Find a setting" finds the list by its title.
    function test_backup_rows_are_plain_text_with_show_folder_only() {
        const card = make("TabletCard");
        verify(testCase.device({
            backups: [backup(0, 1024, {
                    model: "<b>board</b>",
                    path: "/nonexistent/a b#c/rm2"
                })]
        }));
        tryCompare(findChild(card, "backupRows"), "count", 1);
        tryVerify(() => findChild(card, "backupRow-0") !== null);
        const row = findChild(card, "backupRow-0");
        for (const name of ["backupTaken", "backupDetails", "backupSize"])
            compare(findChild(row, name).textFormat, Text.PlainText, name);
        compare(findChild(row, "backupDetails").text, "<b>board</b> · Verified");
        compare(row.Accessible.role, Accessible.ListItem);
        compare(row.Accessible.name, DeviceController.backups[0].takenAt + ", <b>board</b> · Verified, " + Gates.dataSize(1024));
        const show = findChild(row, "showBackupFolder");
        compare(show.Accessible.role, Accessible.Button);
        compare(show.Accessible.name, "Show the folder of the backup taken " + DeviceController.backups[0].takenAt);
        compare(show.toolTipText, "Show folder");
        compare(Gates.fileUrl("/nonexistent/a b#c/rm2"), "file:///nonexistent/a%20b%23c/rm2");
        const buttons = [];
        const collect = item => {
            for (let i = 0; i < item.children.length; ++i) {
                const child = item.children[i];
                if (child.Accessible.role === Accessible.Button)
                    buttons.push(child.objectName);
                collect(child);
            }
        };
        collect(findChild(card, "backupList"));
        compare(buttons, ["showBackupFolder"]);
        card.filter = "backups";
        verify(card.matches);
        verify(findChild(card, "backupList").visible);
        card.filter = "host key";
        verify(!findChild(card, "backupList").visible);
    }

    // Tab reaches the Show folder buttons of rows below the five shown (the list's cache): each one it focuses scrolls
    // its row into view, so keyboard focus never sits on a clipped row (G39 review Minor 3).
    function test_tab_to_a_row_below_the_shown_ones_scrolls_it_into_view() {
        const card = make("TabletCard");
        const list = [];
        for (let i = 7; i >= 0; --i)
            list.push(backup(i, 1024));
        verify(testCase.device({
            backups: list
        }));
        const rows = findChild(card, "backupRows");
        tryCompare(rows, "count", 8);
        tryVerify(() => findChild(card, "backupRow-7") !== null, 5000, "the rows below the shown ones are made (cache)");
        waitForPolish(card.Window.window);
        compare(rows.contentY, rows.originY);
        const button = index => findChild(findChild(card, "backupRow-" + index), "showBackupFolder");
        button(0).forceActiveFocus(Qt.TabFocusReason);
        verify(button(0).activeFocus);
        for (let i = 1; i < 8; ++i) {
            keyClick(Qt.Key_Tab);
            tryVerify(() => findChild(card, "backupRow-" + i) !== null && button(i).activeFocus, 5000, "Tab focuses row " + i);
            const row = findChild(card, "backupRow-" + i);
            tryVerify(() => row.y >= rows.contentY && row.y + row.height <= rows.contentY + rows.height, 5000, "row " + i + " in view, y " + row.y + ", contentY " + rows.contentY);
        }
        verify(rows.contentY > rows.originY, "the list scrolled");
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
        // M7: the tiles share the row (three widths and two gaps), whatever the card's padding.
        const tiles = findChild(card, "themeTiles");
        fuzzyCompare(3 * findChild(card, "theme-light").width + 2 * tiles.spacing, tiles.width, 0.5);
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

    // M9: Clear unbinds the action.
    function test_clear_unbinds_an_action() {
        const card = make("ShortcutsCard", {
            height: 900
        });
        const row = findChild(card, "shortcut-tool-select");
        mouseClick(row);
        verify(row.capturing);
        const clear = findChild(card, "clear-tool-select");
        // The key-cap Row lays Clear out at its next polish (before the frame that shows it): click it there.
        verify(waitForItemPolished(clear.parent));
        verify(clear.mapToItem(row, clear.width, 0).x <= row.width, "Clear lies inside its row");
        mouseClick(clear);
        tryCompare(row, "capturing", false);
        compare(SettingsModel.shortcut("tool-select"), "");
        verify(row.Accessible.name.indexOf("Unbound") >= 0);
    }

    // M9: every action E3 registers has a translated label (a new action would otherwise show its id).
    function test_every_action_has_a_label() {
        const card = make("ShortcutsCard", {
            height: 900
        });
        const ids = SettingsModel.actions();
        verify(ids.length > 0);
        for (const id of ids)
            verify(card.labels[id] !== undefined, id);
    }

    // M12: a key with no name in E3's table is refused at once, never dropped silently; the capture goes on.
    function test_an_unmapped_key_is_not_a_valid_shortcut() {
        const card = make("ShortcutsCard", {
            height: 900
        });
        const row = findChild(card, "shortcut-tool-select");
        mouseClick(row);
        keyClick(Qt.Key_Semicolon);
        compare(findChild(card, "conflictText").text, "Not a valid shortcut");
        verify(row.capturing);
        keyClick(Qt.Key_Control);
        compare(findChild(card, "conflictText").text, "Not a valid shortcut", "a modifier alone waits for the key");
        verify(row.capturing);
        keyClick(Qt.Key_Escape);
        verify(!row.capturing);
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
    function benchmark_BackupList_create() {
        testCase.create("BackupList").destroy();
    }
    function benchmark_ShortcutsCard_create() {
        testCase.create("ShortcutsCard", {
            height: 900
        }).destroy();
    }
}
