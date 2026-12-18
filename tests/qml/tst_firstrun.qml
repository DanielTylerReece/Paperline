// SPDX-License-Identifier: AGPL-3.0-or-later
import QtQuick
import QtTest
import Paperline
import Paperline.Style
import Paperline.Bridge
import Paperline.TestSeams

// First-run pairing (spec §4.8; Task E7). No test reaches a real server: probes, and the one pairing with a complete
// code, go to the closed loopback port http://127.0.0.1:1 (the test compares serverUrl with it first: tst_pairing's
// rule); pairing success is the bridge's `paired` signal, emitted here directly; answers only a server gives (a
// fingerprint, a rejected code, a sync 1.0 account) come from Seams.pairing. Nothing here starts a discovery or a
// check (no network, no tablet), and no valid tablet address is stored. init() and cleanup() never assert (a failing
// check around a benchmark loops QtTest forever, G28).
TestCase {
    id: testCase
    name: "FirstRun"
    when: windowShown
    // TestCase is invisible by default; its children must be visible to receive mouse events and childAt().
    visible: true
    width: 1100
    height: 800

    property var flow: null
    // The server the file found (restored at the end; setServer: an unpaired engine sends nothing, B6).
    property var saved: ({})

    function initTestCase() {
        testCase.saved = {
            serverKind: PairingController.serverKind,
            serverUrl: PairingController.serverUrl
        };
    }

    function init() {
        Seams.syncStatus('{"paired": false, "connected": false, "accountName": "", "fetchDone": 0, "fetchTotal": 0}');
        Seams.device('{"state": "idle", "ssh": "notChecked", "address": "", "foundBy": "", "model": "", "message": "", "candidates": []}');
        Seams.pairing("{}");
        flow = Qt.createComponent("Paperline", "FirstRun", Component.PreferSynchronous).createObject(testCase, {
            width: 1100,
            height: 800
        });
        if (flow)
            flow.forceActiveFocus();
    }

    function cleanup() {
        if (flow)
            flow.destroy();
        flow = null;
        Seams.syncStatus("{}");
        Seams.device("{}");
        Seams.pairing("{}");
        // A pairing that failed stays shown until another server is chosen.
        if (PairingController.pairState !== "idle")
            PairingController.setServer("official", "");
    }

    // The server found at the start. A self-hosted choice without an address cannot be chosen again: the kind stays
    // self-hosted, at the closed loopback port (later files read SyncStatus.serverKind from the core).
    function cleanupTestCase() {
        if (testCase.saved.serverKind === "official")
            PairingController.setServer("official", "");
        else
            PairingController.setServer("rmfakecloud", testCase.saved.serverUrl !== "" ? testCase.saved.serverUrl : "http://127.0.0.1:1");
    }

    function onCount() {
        const bar = findChild(flow, "progressBar");
        let on = 0;
        for (let i = 0; i < 5; ++i)
            if (findChild(bar, "segment" + i).on)
                ++on;
        return on;
    }

    // Shows step n and waits until it is laid out: a step hidden until now gets its size from StackLayout, and its
    // rows and segments are positioned at the next polish, so a click right away would miss its controls.
    function showStep(n) {
        flow.step = n;
        const item = findChild(flow, ["stepWelcome", "stepServer", "stepCode", "stepTablet", "stepPaired"][n - 1]);
        tryVerify(() => item.visible && item.width > 0 && item.height > 0, 2000, "step " + n + " laid out");
        waitForPolish(flow.Window.window);
    }

    // Waits until the seams' state reaches the bridge objects (a seam change shows on the next drain).
    function settledUnpaired() {
        tryCompare(SyncStatus, "paired", false);
        tryCompare(DeviceController, "state", "idle");
        tryCompare(DeviceController, "address", "");
    }

    function finishedSpy() {
        return createTemporaryObject(spyComponent, testCase, {
            target: flow,
            signalName: "finished"
        });
    }

    // Chooses the closed loopback port as the server, whatever an earlier test chose.
    function chooseLoopback() {
        PairingController.setServer("rmfakecloud", "http://127.0.0.1:1");
        compare(PairingController.serverKind, "rmfakecloud");
        compare(PairingController.serverUrl, "http://127.0.0.1:1");
    }

    // The keyboard focus ring of item (2 px, 2 px outside it: spec §4.1) lies inside the clipping viewport.
    function ringIsInside(item, viewport): bool {
        const ring = Theme.focusOffset + Theme.focusWidth;
        const from = item.mapToItem(viewport, -ring, -ring);
        const to = item.mapToItem(viewport, item.width + ring, item.height + ring);
        return from.x >= -0.5 && from.y >= -0.5 && to.x <= viewport.width + 0.5 && to.y <= viewport.height + 0.5;
    }

    function test_welcome_then_server() {
        compare(flow.step, 1);
        verify(findChild(flow, "stepWelcome").visible);
        verify(!findChild(flow, "progressBar").visible);
        mouseClick(findChild(findChild(flow, "stepWelcome"), "primary"));
        compare(flow.step, 2);
        compare(findChild(flow, "eyebrow").text, "STEP 1 OF 4 · SERVER");
        verify(findChild(flow, "progressBar").visible);
        compare(onCount(), 1);
    }

    function test_return_and_escape_move_between_steps() {
        keyClick(Qt.Key_Return);
        compare(flow.step, 2);
        keyClick(Qt.Key_Escape);
        compare(flow.step, 1);
    }

    function test_unreachable_server_and_plain_http_warning() {
        // From another server: with this address already shown, its probe could end before the typing pause does.
        PairingController.setServer("official", "");
        showStep(2);
        // Self-hosted, whatever server an earlier test left chosen.
        mouseClick(findChild(findChild(flow, "serverType"), "segment0"));
        const url = findChild(flow, "serverUrl");
        tryCompare(url, "visible", true);
        url.forceActiveFocus();
        url.text = "http://127.0.0.1:1";
        url.textEdited();
        // The probe's own answer (an earlier test's refused address also reads "unreachable", with "noServer").
        tryCompare(PairingController, "probeMessage", "probeUnreachable", 15000);
        compare(PairingController.probeState, "unreachable");
        compare(findChild(flow, "probeMessage").text, Gates.pairing("probeUnreachable"));
        verify(findChild(flow, "probeStatus").visible);
        verify(findChild(flow, "plainHttpWarning").visible);
        compare(findChild(flow, "plainHttpWarning").text, "Tokens and documents travel unencrypted");
        const primary = findChild(findChild(flow, "stepServer"), "primary");
        verify(!primary.enabled);
        compare(primary.disabledReason, Gates.pairing("probeUnreachable"));
    }

    function test_official_cloud_needs_no_url() {
        showStep(2);
        mouseClick(findChild(findChild(flow, "serverType"), "segment1"));
        tryCompare(findChild(flow, "serverUrl"), "visible", false);
        verify(findChild(findChild(flow, "stepServer"), "primary").enabled);
        compare(PairingController.serverKind, "official");
        verify(!findChild(flow, "probeStatus").visible, "the official cloud is not probed");
        verify(!findChild(flow, "plainHttpWarning").visible);
    }

    // E4 refuses an address it cannot use and keeps the server it showed: Continue stays off and the step says why,
    // and nothing is probed (E8 review I1).
    function test_a_refused_url_keeps_continue_off() {
        showStep(2);
        mouseClick(findChild(findChild(flow, "serverType"), "segment0"));
        const url = findChild(flow, "serverUrl");
        tryCompare(url, "visible", true);
        url.text = "https://user:secret@192.0.2.10";
        url.editingFinished();
        compare(PairingController.probeMessage, "noServer");
        verify(findChild(flow, "probeStatus").visible);
        compare(findChild(flow, "probeMessage").text, Gates.pairing("noServer"));
        const primary = findChild(findChild(flow, "stepServer"), "primary");
        verify(!primary.enabled);
        compare(primary.disabledReason, Gates.pairing("noServer"));
        keyClick(Qt.Key_Return);
        compare(flow.step, 2, "Return does nothing while Continue is off");
    }

    function test_code_step_enables_pair_at_eight_characters() {
        flow.step = 3;
        compare(findChild(flow, "eyebrow").text, "STEP 2 OF 4 · PAIR");
        const pair = findChild(findChild(flow, "stepCode"), "primary");
        findChild(flow, "codeBoxes").forceActiveFocus();
        for (const ch of "ABCD123")
            keyClick(ch);
        verify(!pair.enabled);
        compare(pair.disabledReason, Gates.pairing("codeIncomplete"));
        keyClick("4");
        compare(findChild(flow, "codeBoxes").code, "abcd1234");
        verify(pair.enabled);
        verify(!findChild(flow, "pairError").visible);
    }

    // The code step's hint names where the code is made: the sync server, or the reMarkable account (OD-E7-1).
    function test_code_hint_follows_the_server() {
        showStep(2);
        mouseClick(findChild(findChild(flow, "serverType"), "segment1"));
        tryCompare(PairingController, "serverKind", "official");
        flow.step = 3;
        compare(findChild(flow, "codeHint").text, "Create it on your reMarkable account's device page. It works once.");
        showStep(2);
        mouseClick(findChild(findChild(flow, "serverType"), "segment0"));
        const url = findChild(flow, "serverUrl");
        tryCompare(url, "visible", true);
        url.text = "http://127.0.0.1:1";
        url.editingFinished();
        tryCompare(PairingController, "serverKind", "rmfakecloud");
        flow.step = 3;
        compare(findChild(flow, "codeHint").text, "Create it on your sync server's device page. It works once.");
    }

    function test_paired_moves_to_the_tablet_step() {
        flow.step = 3;
        PairingController.paired();
        compare(flow.step, 4);
        compare(findChild(flow, "eyebrow").text, "STEP 3 OF 4 · TABLET · OPTIONAL");
        compare(onCount(), 3);
    }

    // Steps 4 and 5 come after the pairing: Escape does not go back to the code (the spec's step 4 has no Back).
    function test_escape_stays_on_the_tablet_and_paired_steps() {
        flow.step = 4;
        keyClick(Qt.Key_Escape);
        compare(flow.step, 4);
        flow.step = 5;
        keyClick(Qt.Key_Escape);
        compare(flow.step, 5);
        flow.step = 3;
        keyClick(Qt.Key_Escape);
        compare(flow.step, 2);
    }

    function test_tablet_step_follows_the_device_controller() {
        flow.step = 4;
        const primary = findChild(findChild(flow, "stepTablet"), "primary");
        verify(Seams.device('{"state": "discovering", "ssh": "waiting"}'));
        tryVerify(() => !primary.enabled, 2000, "searching disables Continue (spec §4.8)");
        compare(primary.disabledReason, "Wait until discovery has finished");
        compare(findChild(flow, "deviceStatus").text, "Searching the local network…");
        verify(findChild(flow, "discoverNote").visible, "CA44: shown under Discover");
        compare(findChild(flow, "discoverNote").text, Gates.device("discoverNote", ""));
        compare(findChild(flow, "sshState").text, "waiting");
        verify(findChild(flow, "cancelDiscover").visible, "spec §11.3: Cancel is always available");
        verify(!findChild(flow, "discover").enabled);
        compare(findChild(flow, "discover").text, "Discovering");
        verify(Seams.device('{"state": "found", "address": "192.0.2.40", "model": "reMarkable 2", "foundBy": "lanScan", "ssh": "reachable"}'));
        tryCompare(findChild(flow, "deviceStatus"), "text", "Found reMarkable 2 at 192.0.2.40");
        compare(findChild(flow, "foundBy").text, "Local network scan");
        compare(findChild(flow, "sshState").text, "reachable");
        compare(findChild(flow, "discover").text, "Discover again");
        verify(!findChild(flow, "cancelDiscover").visible);
        verify(primary.enabled);
        verify(Seams.device('{"state": "notFound", "address": "", "foundBy": "", "ssh": "notChecked", "message": "notFound"}'));
        tryCompare(findChild(flow, "deviceStatus"), "text", "Not found");
        compare(findChild(flow, "deviceGuidance").text, Gates.device("notFound", ""));
        verify(findChild(flow, "deviceGuidance").visible);
        verify(!findChild(flow, "deviceMessage").visible, "the guidance says it once");
        compare(findChild(flow, "foundBy").text, "—");
        compare(findChild(flow, "discover").text, "Try again");
        verify(Seams.device('{"state": "multiple", "candidates": [{"address": "192.0.2.40", "banner": "SSH-2.0-dropbear", "foundBy": "lanScan"}, {"address": "192.0.2.41", "banner": "SSH-2.0-dropbear", "foundBy": "lanScan"}]}'));
        tryVerify(() => findChild(flow, "candidate1") !== null);
        compare(findChild(flow, "candidate1").text, "192.0.2.41");
        compare(findChild(flow, "deviceStatus").text, "Choose your tablet");
    }

    // A tablet found whose host key waits: the SSH row says where it is confirmed, and the host-key prompt (which needs
    // a Confirm this step does not offer) is not shown; other device messages are (E9: through Gates.device).
    function test_device_messages_and_the_host_key_point_to_settings() {
        flow.step = 4;
        verify(Seams.device('{"state": "found", "address": "192.0.2.40", "foundBy": "lanScan", "ssh": "hostKeyUnknown", "hostKeyFingerprint": "SHA256:synthetic", "message": "confirmHostKey"}'));
        tryCompare(findChild(flow, "sshState"), "text", "confirm the host key in Settings");
        compare(findChild(flow, "deviceStatus").text, "Found a tablet at 192.0.2.40");
        verify(!findChild(flow, "deviceMessage").visible);
        verify(Seams.device('{"state": "found", "address": "192.0.2.40", "foundBy": "lanScan", "ssh": "hostKeyChanged", "message": "hostKeyChanged"}'));
        tryCompare(findChild(flow, "sshState"), "text", "host key changed: confirm it in Settings");
        verify(!findChild(flow, "deviceMessage").visible);
        verify(Seams.device('{"state": "found", "address": "192.0.2.40", "foundBy": "lanScan", "ssh": "notChecked", "message": "unreachable"}'));
        tryCompare(findChild(flow, "deviceMessage"), "visible", true);
        compare(findChild(flow, "deviceMessage").text, Gates.device("unreachable", ""));
        verify(Seams.device('{"state": "found", "address": "192.0.2.40", "foundBy": "lanScan", "ssh": "reachable", "model": "Synthetic device", "message": "notATablet"}'));
        tryCompare(findChild(flow, "deviceMessage"), "text", Gates.device("notATablet", ""));
        verify(Seams.device('{"state": "found", "address": "192.0.2.40", "foundBy": "lanScan", "ssh": "authNeeded", "message": "passwordNeeded"}'));
        tryCompare(findChild(flow, "deviceMessage"), "text", "Enter the tablet's SSH password in Settings.");
        compare(findChild(flow, "sshState").text, "authentication needed");
    }

    // E3's tablet.address rule (E8 review I2): an address with a port, a user@ or a leading or trailing dot or hyphen
    // is refused, shown as refused, not stored, and keeps Continue off; Skip for now still leaves. Only refused values
    // are typed: no address is ever stored here.
    function test_an_address_the_tablet_layer_ignores_is_refused() {
        settledUnpaired();
        showStep(4);
        const before = SettingsModel.tabletAddress;
        const field = findChild(flow, "tabletAddress");
        const primary = findChild(findChild(flow, "stepTablet"), "primary");
        try {
            for (const bad of ["192.0.2.40:22", "tablet.", "-tablet", "user@192.0.2.40"]) {
                field.text = bad;
                field.editingFinished();
                compare(SettingsModel.tabletAddress, before, bad);
                verify(field.invalid, bad);
                verify(findChild(flow, "addressRefused").visible, bad);
                verify(!primary.enabled, bad);
                compare(primary.disabledReason, findChild(flow, "addressRefused").text, bad);
            }
        } finally {
            SettingsModel.set("tablet.address", before);
        }
        field.text = before;
        field.editingFinished();
        verify(!field.invalid);
        verify(!findChild(flow, "addressRefused").visible);
        verify(primary.enabled);
        field.text = "user@192.0.2.40";
        field.editingFinished();
        mouseClick(findChild(findChild(flow, "stepTablet"), "secondary"));
        compare(flow.step, 5, "Skip for now leaves without the refused address");
        compare(SettingsModel.tabletAddress, before);
    }

    // Return in a field reaches first run after the field's own editingFinished: the address step continues (the
    // address shown is the stored one, so nothing is written).
    function test_return_in_the_address_field_continues() {
        settledUnpaired();
        flow.step = 4;
        // First run focuses itself after a step change (Qt.callLater): let that happen before focusing the field.
        wait(0);
        const field = findChild(flow, "tabletAddress");
        compare(field.text, SettingsModel.tabletAddress);
        field.forceActiveFocus();
        verify(field.activeFocus);
        keyClick(Qt.Key_Return);
        compare(flow.step, 5);
    }

    function test_skip_leaves_during_a_discovery() {
        showStep(4);
        verify(Seams.device('{"state": "discovering", "ssh": "notChecked"}'));
        tryCompare(DeviceController, "state", "discovering");
        const skip = findChild(findChild(flow, "stepTablet"), "secondary");
        verify(skip.enabled);
        compare(skip.text, "Skip for now");
        mouseClick(skip);
        compare(flow.step, 5);
    }

    // The most a discovery can list (64 hosts, E9's bound) scrolls inside the status block, at most three rows high;
    // at the minimum window the card stays inside the window and scrolls to its footer.
    function test_many_candidates_scroll_inside_the_status_block() {
        flow.width = Theme.minWindowWidth;
        flow.height = Theme.minWindowHeight;
        flow.step = 4;
        const list = [];
        for (let i = 0; i < 64; ++i)
            list.push({
                address: "198.51.100." + (i + 1),
                banner: "SSH-2.0-dropbear",
                foundBy: "lanScan"
            });
        verify(Seams.device(JSON.stringify({
            state: "multiple",
            message: "busy",
            candidates: list
        })));
        tryVerify(() => findChild(flow, "candidate63") !== null);
        const candidates = findChild(flow, "candidates");
        // Three rows, and room for the focus ring above and below.
        verify(candidates.height <= 3 * 36 + 2 * 8 + 2 * (Theme.focusOffset + Theme.focusWidth) + 0.5, "candidate list height " + candidates.height);
        verify(candidates.contentHeight > candidates.height);
        const card = findChild(flow, "card");
        verify(card.y >= 0 && card.y + card.height <= flow.height);
        const scroller = findChild(flow, "cardScroller");
        const primary = findChild(findChild(flow, "stepTablet"), "primary");
        verify(primary.mapToItem(scroller.contentItem, 0, primary.height).y <= scroller.contentHeight + 0.5);
    }

    function test_paired_step_checklist_and_finish() {
        verify(Seams.syncStatus('{"paired": true, "connected": true, "accountName": "synthetic-user", "serverLabel": "Synthetic server", "fetchDone": 3, "fetchTotal": 7}'));
        verify(Seams.device('{"state": "found", "address": "192.0.2.40", "ssh": "reachable"}'));
        flow.step = 5;
        compare(findChild(flow, "eyebrow").text, "DONE");
        compare(onCount(), 5);
        tryCompare(findChild(flow, "pairedTitle"), "text", "Paired with synthetic-user");
        compare(findChild(flow, "checkServer").label, "Synthetic server");
        compare(findChild(flow, "checkServer").detail, "connected");
        compare(findChild(flow, "checkSync").label, "First sync");
        compare(findChild(flow, "checkSync").detail, "3 of 7 documents");
        tryCompare(findChild(flow, "checkTablet"), "detail", "192.0.2.40 · SSH reachable");
        compare(findChild(flow, "checkTablet").label, "Tablet over Wi-Fi");
        compare(findChild(flow, "checkTablet").Accessible.name, "Tablet over Wi-Fi, 192.0.2.40 · SSH reachable");
        verify(Seams.device('{"state": "notFound", "address": "", "ssh": "notChecked"}'));
        tryCompare(findChild(flow, "checkTablet"), "detail", "not found, set it later in Settings");
        const spy = createTemporaryObject(spyComponent, testCase, {
            target: flow,
            signalName: "finished"
        });
        mouseClick(findChild(findChild(flow, "stepPaired"), "primary"));
        compare(spy.count, 1);
    }

    // A tablet that was found but not signed in to yet says what is left, never "not found" (its address is stored).
    function test_paired_step_names_what_is_left_for_the_tablet() {
        flow.step = 5;
        const check = findChild(flow, "checkTablet");
        const cases = [
            {
                ssh: "hostKeyUnknown",
                detail: "192.0.2.40 · confirm the host key in Settings"
            },
            {
                ssh: "hostKeyChanged",
                detail: "192.0.2.40 · host key changed: confirm it in Settings"
            },
            {
                ssh: "notChecked",
                detail: "192.0.2.40 · SSH not checked"
            },
            {
                ssh: "authNeeded",
                detail: "192.0.2.40 · SSH authentication needed"
            },
            {
                ssh: "waiting",
                detail: "192.0.2.40 · SSH waiting"
            },
            {
                ssh: "reachable",
                message: "notATablet",
                detail: "192.0.2.40 · not a reMarkable tablet"
            }
        ];
        for (const c of cases) {
            verify(Seams.device(JSON.stringify({
                state: "found",
                address: "192.0.2.40",
                foundBy: "manual",
                ssh: c.ssh,
                message: c.message ?? ""
            })));
            tryCompare(check, "detail", c.detail, 2000, c.ssh);
        }
    }

    // Before the first listing the count is not "0 documents"; once every document is fetched it is a plain count.
    function test_first_sync_detail() {
        flow.step = 5;
        verify(Seams.syncStatus('{"paired": true, "connected": false, "accountName": "", "serverLabel": "Synthetic server", "fetchDone": 0, "fetchTotal": 0, "lastSyncMs": null}'));
        tryCompare(findChild(flow, "pairedTitle"), "text", "Paired with Synthetic server");
        compare(findChild(flow, "checkSync").detail, "not synced yet");
        compare(findChild(flow, "checkServer").detail, "not connected");
        verify(Seams.syncStatus('{"paired": true, "connected": true, "serverLabel": "Synthetic server", "fetchDone": 7, "fetchTotal": 7, "lastSyncMs": 1700000000000}'));
        tryCompare(findChild(flow, "checkSync"), "detail", "7 documents");
        verify(Seams.syncStatus('{"paired": true, "connected": true, "serverLabel": "Synthetic server", "fetchDone": 1, "fetchTotal": 1, "lastSyncMs": 1700000000000}'));
        tryCompare(findChild(flow, "checkSync"), "detail", "1 document");
    }

    // The engine's normal end state: its progress ends with the fetch (no counts), and the last sync is set. A finished
    // first sync never reads "0 documents".
    function test_a_finished_first_sync_has_no_count() {
        flow.step = 5;
        verify(Seams.syncStatus('{"paired": true, "connected": true, "serverLabel": "Synthetic server", "fetchDone": 0, "fetchTotal": 0, "lastSyncMs": 1700000000000}'));
        tryVerify(() => SyncStatus.lastSync !== "");
        compare(findChild(flow, "checkSync").detail, "Last full sync " + SyncStatus.lastSync);
    }

    // Strings from outside the app (account, server label, tablet model and address) are shown as plain text.
    function test_outside_strings_are_plain_text() {
        verify(Seams.syncStatus('{"paired": true, "accountName": "<b>x</b>", "serverLabel": "<i>s</i>"}'));
        verify(Seams.device('{"state": "found", "address": "192.0.2.40", "model": "<b>m</b>", "ssh": "reachable"}'));
        flow.step = 5;
        tryCompare(findChild(flow, "pairedTitle"), "text", "Paired with <b>x</b>");
        compare(findChild(flow, "pairedTitle").textFormat, Text.PlainText);
        for (const name of ["checkServer", "checkSync", "checkTablet"]) {
            compare(findChild(findChild(flow, name), "checkLabel").textFormat, Text.PlainText, name);
            compare(findChild(findChild(flow, name), "checkDetail").textFormat, Text.PlainText, name);
        }
        flow.step = 4;
        tryCompare(findChild(flow, "deviceStatus"), "text", "Found <b>m</b> at 192.0.2.40");
        compare(findChild(flow, "deviceStatus").textFormat, Text.PlainText);
        compare(findChild(flow, "deviceMessage").textFormat, Text.PlainText);
        flow.step = 2;
        compare(findChild(flow, "probeMessage").textFormat, Text.PlainText);
        compare(findChild(flow, "tlsFingerprint").textFormat, Text.PlainText);
    }

    function test_a_stale_pairing_flag_finishes_first_run() {
        const spy = createTemporaryObject(spyComponent, testCase, {
            target: flow,
            signalName: "finished"
        });
        verify(Seams.syncStatus('{"paired": true}'));
        tryCompare(spy, "count", 1);
    }

    // CR-E7-1: once the user is past step 2, a pairing that completes does not end first run by itself.
    function test_pairing_past_the_server_step_keeps_first_run() {
        settledUnpaired();
        const spy = createTemporaryObject(spyComponent, testCase, {
            target: flow,
            signalName: "finished"
        });
        flow.step = 3;
        verify(Seams.syncStatus('{"paired": true}'));
        tryCompare(SyncStatus, "paired", true);
        compare(spy.count, 0);
        compare(flow.step, 3);
    }

    // An installation that is paired but whose pairing ended in an error (no paired() signal) can leave from the code
    // step: here a sync 1.0 account (spec §4.8). The error stays, in words that fit first run, which has no Sync now.
    function test_a_sync10_account_can_leave_from_the_code_step() {
        settledUnpaired();
        showStep(3);
        const spy = finishedSpy();
        const step = findChild(flow, "stepCode");
        const leave = findChild(step, "secondary");
        compare(leave.text, "Back");
        verify(Seams.pairing('{"pairState": "sync10", "pairMessage": "sync10"}'));
        verify(Seams.syncStatus('{"paired": true, "connected": true, "notice": "sync10"}'));
        tryCompare(leave, "text", "Open library");
        tryCompare(PairingController, "pairState", "sync10");
        const error = findChild(flow, "pairError");
        verify(error.visible);
        compare(error.text, "This account uses sync 1.0, which Paperline does not support. Turn on sync 1.5 for it on the server, then open the library and choose Sync now there.");
        verify(error.text !== Gates.pairing("sync10"));
        compare(flow.step, 3);
        compare(spy.count, 0, "nothing leaves first run by itself");
        waitForPolish(flow.Window.window);
        mouseClick(leave);
        compare(spy.count, 1);
        keyClick(Qt.Key_Escape);
        compare(spy.count, 2, "Escape does what the button says");
        compare(flow.step, 3);
    }

    // The other cause: the code was used, but the first user token failed (pl-sync's PairFailure::Pending). The engine
    // is paired while the pairing still shows as running; it then ends as failed, and the used code is not accepted.
    function test_a_pairing_without_its_first_token_can_leave_from_the_code_step() {
        settledUnpaired();
        showStep(3);
        const spy = finishedSpy();
        const leave = findChild(findChild(flow, "stepCode"), "secondary");
        verify(Seams.pairing('{"pairState": "pairing"}'));
        tryCompare(PairingController, "pairState", "pairing");
        verify(Seams.syncStatus('{"paired": true, "connected": false}'));
        tryCompare(SyncStatus, "paired", true);
        compare(leave.text, "Back", "a pairing still running is waited for");
        verify(Seams.pairing('{"pairState": "error", "pairMessage": "pairError"}'));
        tryCompare(leave, "text", "Open library");
        compare(findChild(flow, "pairError").text, "Paperline is paired with this server, but your account could not be loaded yet. Open the library to see the sync status.");
        verify(Seams.pairing('{"pairState": "codeRejected", "pairMessage": "codeRejected"}'));
        tryCompare(findChild(flow, "pairError"), "text", Gates.pairing("codeRejected"));
        verify(findChild(flow, "pairError").visible);
        compare(leave.text, "Open library");
        compare(flow.step, 3);
        compare(spy.count, 0);
        waitForPolish(flow.Window.window);
        mouseClick(leave);
        compare(spy.count, 1);
    }

    // Not paired, an error leaves the code step as it is: Back and Escape return to the server.
    function test_a_rejected_code_keeps_back() {
        settledUnpaired();
        showStep(3);
        const spy = finishedSpy();
        verify(Seams.pairing('{"pairState": "codeRejected", "pairMessage": "codeRejected"}'));
        tryCompare(findChild(flow, "pairError"), "visible", true);
        compare(findChild(flow, "pairError").text, "Code not accepted. Codes expire after 5 minutes and work once");
        compare(findChild(findChild(flow, "stepCode"), "secondary").text, "Back");
        verify(Seams.pairing('{"pairState": "error", "pairMessage": "pairError"}'));
        tryCompare(findChild(flow, "pairError"), "text", Gates.pairing("pairError"));
        compare(findChild(findChild(flow, "stepCode"), "secondary").text, "Back");
        keyClick(Qt.Key_Escape);
        compare(flow.step, 2);
        compare(spy.count, 0);
    }

    // A pairing that ends in an error after the user went back to the server: the paired user is taken to the code
    // step, which shows the error and offers the library (the server must not be edited while paired).
    function test_a_paired_error_at_the_server_step_shows_on_the_code_step() {
        settledUnpaired();
        showStep(2);
        const spy = finishedSpy();
        verify(Seams.pairing('{"pairState": "pairing"}'));
        tryCompare(PairingController, "pairState", "pairing");
        verify(Seams.syncStatus('{"paired": true}'));
        tryCompare(SyncStatus, "paired", true);
        compare(flow.step, 2);
        verify(Seams.pairing('{"pairState": "sync10", "pairMessage": "sync10"}'));
        tryCompare(flow, "step", 3);
        compare(findChild(findChild(flow, "stepCode"), "secondary").text, "Open library");
        compare(spy.count, 0);
    }

    // First run opened while paired (E16's goldens do) steps through without ending itself: the rules above follow
    // changes, not the state at creation.
    function test_first_run_opened_while_paired_steps_through() {
        verify(Seams.syncStatus('{"paired": true, "connected": true, "accountName": "synthetic-user"}'));
        tryCompare(SyncStatus, "paired", true);
        flow.destroy();
        flow = Qt.createComponent("Paperline", "FirstRun", Component.PreferSynchronous).createObject(testCase, {
            width: 1100,
            height: 800
        });
        const spy = finishedSpy();
        for (let step = 1; step <= 5; ++step) {
            showStep(step);
            wait(0);
            compare(flow.step, step);
        }
        compare(spy.count, 0);
    }

    // §13.1: a CA file that is refused reads on the probe line; the offer to trust one stays, and Continue says why.
    function test_the_tls_block_offers_to_trust_a_ca() {
        chooseLoopback();
        showStep(2);
        const trust = findChild(flow, "trustCa");
        verify(!trust.visible);
        PairingController.trustCa("/nonexistent/paperline-test-ca.pem");
        tryCompare(PairingController, "probeState", "tls");
        verify(trust.visible);
        verify(trust.enabled);
        compare(trust.text, "Trust CA certificate…");
        verify(findChild(flow, "probeStatus").visible);
        compare(findChild(flow, "probeMessage").text, Gates.pairing("caUnreadable"));
        verify(!findChild(flow, "tlsFingerprint").visible, "no certificate was seen");
        const primary = findChild(findChild(flow, "stepServer"), "primary");
        verify(!primary.enabled);
        compare(primary.disabledReason, Gates.pairing("caUnreadable"));
    }

    function test_an_untrusted_certificate_shows_its_fingerprint() {
        chooseLoopback();
        showStep(2);
        verify(Seams.pairing('{"probeState": "tls", "probeMessage": "probeTls", "tlsFingerprint": "SHA256:synthetic"}'));
        const fingerprint = findChild(flow, "tlsFingerprint");
        tryCompare(fingerprint, "visible", true);
        compare(fingerprint.text, "SHA256:synthetic");
        compare(fingerprint.Accessible.name, "Certificate fingerprint SHA256:synthetic");
        compare(findChild(flow, "probeMessage").text, "The server's certificate is not trusted");
        verify(findChild(flow, "trustCa").visible);
        compare(findChild(findChild(flow, "stepServer"), "primary").disabledReason, Gates.pairing("probeTls"));
    }

    // The whole path of a pairing that fails: a complete code to the closed loopback port, and nowhere else.
    function test_pairing_with_a_closed_port_shows_the_error() {
        settledUnpaired();
        chooseLoopback();
        showStep(3);
        findChild(flow, "codeBoxes").forceActiveFocus();
        for (const ch of "abcd1234")
            keyClick(ch);
        const pair = findChild(findChild(flow, "stepCode"), "primary");
        verify(pair.enabled);
        compare(PairingController.serverUrl, "http://127.0.0.1:1", "the only server a test may pair with");
        mouseClick(pair);
        tryCompare(PairingController, "pairState", "error", 30000);
        const error = findChild(flow, "pairError");
        verify(error.visible);
        verify(error.text !== "");
        compare(error.text, Gates.pairing(PairingController.pairMessage));
        compare(flow.step, 3);
        compare(pair.text, "Pair");
        verify(pair.enabled, "the code can be sent again");
    }

    // After a refused address, another spelling of the server already shown counts as that server (PairingController
    // clears the refusal for it); an address it would refuse does not.
    function test_another_spelling_of_the_server_counts_after_a_refused_url() {
        chooseLoopback();
        showStep(2);
        const url = findChild(flow, "serverUrl");
        const enter = text => {
            url.text = text;
            url.editingFinished();
        };
        for (const spelling of ["http://127.0.0.1:1/", "HTTP://127.0.0.1:1", " Http://127.0.0.1:1/ "]) {
            enter("https://user:secret@192.0.2.10");
            compare(PairingController.probeMessage, "noServer", spelling);
            enter(spelling);
            compare(url.text, "http://127.0.0.1:1", spelling);
            verify(PairingController.probeMessage !== "noServer", spelling);
            tryCompare(PairingController, "probeMessage", "probeUnreachable", 15000, spelling);
        }
        for (const other of ["http://user@127.0.0.1:1", "http://127.0.0.1:1/?q=1", "ftp://127.0.0.1:1"]) {
            enter(other);
            compare(PairingController.probeMessage, "noServer", other);
            compare(url.text, other, "a refused address stays as typed");
            verify(!findChild(findChild(flow, "stepServer"), "primary").enabled);
        }
    }

    function test_focus_rings_are_not_cut_by_the_card() {
        const scroller = findChild(flow, "cardScroller");
        const steps = ["stepWelcome", "stepServer", "stepCode", "stepTablet", "stepPaired"];
        for (let n = 1; n <= 5; ++n) {
            showStep(n);
            for (const name of ["primary", "secondary"]) {
                const button = findChild(findChild(flow, steps[n - 1]), name);
                if (button)
                    verify(ringIsInside(button, scroller), steps[n - 1] + " " + name);
            }
        }
        showStep(4);
        verify(Seams.device('{"state": "multiple", "candidates": [{"address": "192.0.2.40", "banner": "SSH-2.0-dropbear", "foundBy": "lanScan"}]}'));
        tryVerify(() => findChild(flow, "candidate0") !== null && findChild(flow, "candidate0").width > 0);
        waitForPolish(flow.Window.window);
        verify(ringIsInside(findChild(flow, "candidate0"), findChild(flow, "candidates")), "candidate");
    }

    // At the minimum window the tablet step with many hosts is higher than the card: the control that gets the keyboard
    // focus scrolls into view, ring included.
    function test_a_focused_control_scrolls_into_view() {
        flow.width = Theme.minWindowWidth;
        flow.height = Theme.minWindowHeight;
        showStep(4);
        wait(0);
        const list = [];
        for (let i = 0; i < 64; ++i)
            list.push({
                address: "198.51.100." + (i + 1),
                banner: "SSH-2.0-dropbear",
                foundBy: "lanScan"
            });
        verify(Seams.device(JSON.stringify({
            state: "multiple",
            message: "busy",
            candidates: list
        })));
        tryVerify(() => findChild(flow, "candidate63") !== null);
        waitForPolish(flow.Window.window);
        const scroller = findChild(flow, "cardScroller");
        const step = findChild(flow, "stepTablet");
        verify(scroller.contentHeight > scroller.height + 1, "the card scrolls");
        compare(scroller.contentY, 0);
        for (const name of ["secondary", "tabletAddress", "primary", "candidate0", "candidate63"]) {
            findChild(step, name).forceActiveFocus(Qt.TabFocusReason);
            tryVerify(() => ringIsInside(findChild(step, name), scroller), 2000, name);
        }
        verify(ringIsInside(findChild(step, "candidate63"), findChild(step, "candidates")));
        // Another step starts at its top.
        showStep(5);
        tryCompare(scroller, "contentY", 0);
    }

    // The helpers E7's steps and E8's cards share (Gates): a dialog's file URL as a path, and the address rule.
    function test_shared_helpers() {
        compare(DialogPath.chosen("file:///synthetic/a%20b/c%23d.pem", "file:///elsewhere"), "/synthetic/a b/c#d.pem");
        const before = SettingsModel.tabletAddress;
        compare(Gates.storeTabletAddress(" user@192.0.2.40 "), "user@192.0.2.40", "the refused address");
        compare(SettingsModel.tabletAddress, before);
        compare(Gates.storeTabletAddress(before), "", "the stored address is not refused");
    }

    function test_the_card_fits_the_minimum_window() {
        flow.width = Theme.minWindowWidth;
        flow.height = Theme.minWindowHeight;
        const card = findChild(flow, "card");
        for (let step = 1; step <= 5; ++step) {
            flow.step = step;
            verify(card.height >= 420, "step " + step);
            verify(card.y >= 0 && card.y + card.height <= flow.height, "step " + step);
        }
    }

    // The welcome step's footer sits at the bottom of the card (the approved design's .foot, margin-top: auto).
    function test_the_footer_sits_at_the_bottom_of_the_card() {
        const card = findChild(flow, "card");
        const primary = findChild(findChild(flow, "stepWelcome"), "primary");
        const bottom = primary.mapToItem(card, 0, primary.height).y;
        verify(Math.abs(bottom - (card.height - 22)) <= 1, "footer bottom " + bottom + " in a card of " + card.height);
    }

    function test_every_step_primary_is_named_and_accessible() {
        for (const name of ["stepWelcome", "stepServer", "stepCode", "stepTablet", "stepPaired"]) {
            const primary = findChild(findChild(flow, name), "primary");
            verify(primary !== null, name);
            compare(primary.Accessible.role, Accessible.Button, name);
            verify(primary.Accessible.name !== "", name);
        }
        compare(findChild(findChild(flow, "stepWelcome"), "primary").text, "Set up");
        compare(findChild(findChild(flow, "stepServer"), "primary").text, "Continue");
        compare(findChild(findChild(flow, "stepServer"), "secondary").text, "Back");
        compare(findChild(findChild(flow, "stepCode"), "primary").text, "Pair");
        compare(findChild(findChild(flow, "stepTablet"), "secondary").text, "Skip for now");
        compare(findChild(findChild(flow, "stepPaired"), "primary").text, "Open library");
    }

    Component {
        id: spyComponent
        SignalSpy {}
    }

    function benchmark_FirstRun_create() {
        Qt.createComponent("Paperline", "FirstRun", Component.PreferSynchronous).createObject(testCase, {
            width: 1100,
            height: 800
        }).destroy();
    }
    function benchmark_StepWelcome_create() {
        Qt.createComponent("Paperline", "StepWelcome", Component.PreferSynchronous).createObject(testCase, {
            width: 460
        }).destroy();
    }
    function benchmark_StepServer_create() {
        Qt.createComponent("Paperline", "StepServer", Component.PreferSynchronous).createObject(testCase, {
            width: 460
        }).destroy();
    }
    function benchmark_StepCode_create() {
        Qt.createComponent("Paperline", "StepCode", Component.PreferSynchronous).createObject(testCase, {
            width: 460
        }).destroy();
    }
    function benchmark_StepTablet_create() {
        Qt.createComponent("Paperline", "StepTablet", Component.PreferSynchronous).createObject(testCase, {
            width: 460
        }).destroy();
    }
    function benchmark_StepPaired_create() {
        Qt.createComponent("Paperline", "StepPaired", Component.PreferSynchronous).createObject(testCase, {
            width: 460
        }).destroy();
    }
}
