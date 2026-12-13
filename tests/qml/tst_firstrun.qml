// SPDX-License-Identifier: AGPL-3.0-or-later
import QtQuick
import QtTest
import Paperline
import Paperline.Style
import Paperline.Bridge
import Paperline.TestSeams

// First-run pairing (spec §4.8; Task E7). No test reaches a real server: the only probe goes to a closed loopback
// port; pairing success is the bridge's `paired` signal, emitted here directly. Nothing here starts a discovery or a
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
        verify(candidates.height <= 3 * 36 + 2 * 8 + 0.5, "candidate list height " + candidates.height);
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
