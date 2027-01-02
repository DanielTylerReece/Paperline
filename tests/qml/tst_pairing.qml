// SPDX-License-Identifier: AGPL-3.0-or-later
import QtQuick
import QtTest
import Paperline.Bridge
import Paperline.TestSeams

// PairingController (Task E4): code clean-up, server choice, the probe and CA refusal, and its test
// seam. Never calls pair() with a complete code: the test core's engine would send it to the chosen
// server. Rule for every QML test (controller ruling 2026-12-15): pair() with a complete code is
// allowed only for the closed loopback port http://127.0.0.1:1, after the test has compared
// PairingController.serverUrl with exactly that address (tst_firstrun does). Probes go to
// 127.0.0.1:9 (the discard port, closed on the build host) only; nothing leaves the machine.
TestCase {
    id: testCase
    name: "PairingController"

    // setServer("rmfakecloud", "") is refused, so the official cloud restores a chosen server: its
    // engine performs no request while unpaired (B6), and it is never probed.
    function cleanup() {
        PairingController.setServer("official", "");
        verify(Seams.syncStatus('{"paired": false}'));
        verify(Seams.pairing("{}"));
    }

    function test_normalize_code() {
        compare(PairingController.normalizeCode("AB-cd ef9X"), "abcdef9x");
        compare(PairingController.normalizeCode(" a1-B2-c3-D4-e5 "), "a1b2c3d4", "at most 8");
        compare(PairingController.normalizeCode("x".repeat(100000) + "abcdefgh"), "xxxxxxxx");
    }

    function test_plain_http_is_flagged() {
        PairingController.setServer("rmfakecloud", "http://127.0.0.1:9");
        compare(PairingController.plainHttp, true);
        compare(PairingController.serverUrl, "http://127.0.0.1:9");
        compare(PairingController.serverKind, "rmfakecloud");
        compare(PairingController.probeState, "idle");
    }

    function test_https_is_not_flagged() {
        PairingController.setServer("rmfakecloud", "https://192.0.2.10:3000");
        compare(PairingController.plainHttp, false);
        compare(PairingController.serverUrl, "https://192.0.2.10:3000");
    }

    function test_a_bad_url_is_refused() {
        PairingController.setServer("rmfakecloud", "https://192.0.2.10:3000");
        PairingController.setServer("rmfakecloud", "");
        compare(PairingController.probeState, "unreachable");
        compare(PairingController.probeMessage, "noServer");
        compare(PairingController.serverUrl, "https://192.0.2.10:3000", "a refused choice changes nothing else");
        PairingController.setServer("rmfakecloud", "https://user:secret@192.0.2.10");
        compare(PairingController.probeMessage, "noServer", "no credentials in addresses");
        PairingController.setServer("gopher", "x");
        compare(PairingController.probeMessage, "noServer");
    }

    function test_an_incomplete_code_is_not_sent() {
        PairingController.pair("abc");
        compare(PairingController.pairMessage, "codeIncomplete");
        compare(PairingController.pairState, "idle");
    }

    function test_probe_of_a_closed_port_reports_unreachable() {
        PairingController.setServer("rmfakecloud", "http://127.0.0.1:9");
        PairingController.probe();
        compare(PairingController.probeState, "probing");
        tryCompare(PairingController, "probeState", "unreachable", 10000);
        compare(PairingController.probeMessage, "probeUnreachable");
        compare(PairingController.tlsFingerprint, "");
    }

    function test_the_official_cloud_is_not_probed() {
        PairingController.setServer("official", "");
        compare(PairingController.serverKind, "official");
        compare(PairingController.plainHttp, false);
        PairingController.probe();
        tryCompare(PairingController, "probeState", "ok");
        compare(PairingController.probeMessage, "");
    }

    // Each refusal says why (E4 fix round 1); the fingerprint shown stays as it was.
    function test_a_ca_file_that_cannot_be_read_is_not_trusted() {
        PairingController.setServer("rmfakecloud", "http://127.0.0.1:9");
        PairingController.trustCa("/nonexistent/paperline-test-ca.pem");
        tryCompare(PairingController, "probeState", "tls");
        compare(PairingController.probeMessage, "caUnreadable");
        compare(PairingController.caFingerprint, "");
    }

    function test_a_directory_is_not_a_ca_file() {
        PairingController.setServer("rmfakecloud", "http://127.0.0.1:9");
        PairingController.trustCa("/");
        tryCompare(PairingController, "probeMessage", "caNotAFile");
        compare(PairingController.probeState, "tls");
    }

    function test_the_same_server_again_changes_nothing() {
        PairingController.setServer("rmfakecloud", "http://127.0.0.1:9");
        PairingController.pair("abc");
        compare(PairingController.pairMessage, "codeIncomplete");
        PairingController.setServer("rmfakecloud", "http://127.0.0.1:9");
        compare(PairingController.pairMessage, "codeIncomplete", "no reset for the server already shown");
        PairingController.setServer("rmfakecloud", "http://127.0.0.1:7");
        compare(PairingController.pairMessage, "", "another server resets the pairing line");
    }

    // A refused address leaves "Choose a server first."; the server shown, chosen again (in any spelling), ends that.
    function test_the_same_server_again_clears_a_refused_choice() {
        PairingController.setServer("rmfakecloud", "http://127.0.0.1:9");
        PairingController.pair("abc");
        for (const again of ["http://127.0.0.1:9", "HTTP://127.0.0.1:9/"]) {
            PairingController.setServer("rmfakecloud", "");
            compare(PairingController.probeState, "unreachable", again);
            compare(PairingController.probeMessage, "noServer", again);
            PairingController.setServer("rmfakecloud", again);
            compare(PairingController.probeState, "idle", again);
            compare(PairingController.probeMessage, "", again);
            compare(PairingController.serverUrl, "http://127.0.0.1:9", again);
            compare(PairingController.pairMessage, "codeIncomplete", "the pairing line is not touched");
        }
    }

    // The seam shows the answers no test can get from a server, takes only ids the app has, emits no paired(), and
    // gives every field back when it is cleared.
    function test_the_seam_shows_probe_and_pairing_answers() {
        const spy = createTemporaryObject(spyComponent, testCase, {
            target: PairingController,
            signalName: "paired"
        });
        verify(Seams.pairing('{"probeState": "tls", "probeMessage": "probeTls", "tlsFingerprint": "SHA256:synthetic", "pairState": "codeRejected", "pairMessage": "codeRejected"}'));
        tryCompare(PairingController, "pairMessage", "codeRejected");
        compare(PairingController.probeState, "tls");
        compare(PairingController.probeMessage, "probeTls");
        compare(PairingController.tlsFingerprint, "SHA256:synthetic");
        compare(PairingController.pairState, "codeRejected");
        verify(Seams.pairing('{"pairState": "paired", "probeState": "bogus"}'));
        tryCompare(PairingController, "pairState", "paired");
        compare(PairingController.probeState, "idle", "an unknown state counts as left out");
        compare(PairingController.tlsFingerprint, "");
        verify(Seams.pairing("{}"));
        tryCompare(PairingController, "pairState", "idle");
        compare(PairingController.pairMessage, "");
        compare(spy.count, 0);
        verify(!Seams.pairing("not json"));
    }

    Component {
        id: spyComponent
        SignalSpy {}
    }

    // No assertion inside a benchmark: QuickTest repeats a benchmark whose check fails without end
    // (test_normalize_code checks the result).
    function benchmark_normalize_code() {
        PairingController.normalizeCode("AB-cd ef9X");
    }
}
