// SPDX-License-Identifier: AGPL-3.0-or-later
import QtQuick
import QtTest
import Paperline
import Paperline.Bridge
import Paperline.TestSeams

// DeviceController (Task E9) through its test seam: the start state, every state the override drives,
// the message texts against E2's Gates, backupFinished once per backup, and the write-only password.
// Nothing here starts a discovery or a check: the test core never reaches a network or a tablet.
TestCase {
    id: testCase
    name: "DeviceController"

    SignalSpy {
        id: finishedSpy
        target: DeviceController
        signalName: "backupFinished"
    }

    function cleanup() {
        verify(Seams.device('{"state": "idle", "ssh": "notChecked", "backupState": "idle", "candidates": []}'));
        tryCompare(DeviceController, "state", "idle");
        tryCompare(DeviceController, "backupState", "idle");
        finishedSpy.clear();
    }

    function test_defaults() {
        verify(Seams.device("{}"));
        tryCompare(DeviceController, "state", "idle");
        compare(DeviceController.ssh, "notChecked");
        compare(DeviceController.hasPassword, false);
        compare(DeviceController.backupState, "idle");
        compare(DeviceController.backupPhase, "");
        compare(DeviceController.candidates.length, 0);
        compare(DeviceController.address, "");
        compare(DeviceController.message, "");
        compare(DeviceController.messageText, "");
        compare(DeviceController.backupChanged.length, 0);
        compare(DeviceController.backupPass, 0);
        compare(DeviceController.backupPasses, 3);
    }

    function test_the_override_drives_every_state() {
        verify(Seams.device('{"state": "multiple", "candidates": [{"address": "192.0.2.40", "banner": "SSH-2.0-dropbear_2099.1", "foundBy": "lanScan"}, {"address": "192.0.2.41", "banner": "SSH-2.0-dropbear_2099.1", "foundBy": "lanScan"}]}'));
        tryCompare(DeviceController, "state", "multiple");
        compare(DeviceController.candidates.length, 2);
        compare(DeviceController.candidates[1].address, "192.0.2.41");
        compare(DeviceController.candidates[0].banner, "SSH-2.0-dropbear_2099.1");
        compare(DeviceController.candidates[0].foundBy, "lanScan");
        verify(Seams.device('{"ssh": "hostKeyChanged", "hostKeyFingerprint": "SHA256:new", "previousHostKeyFingerprint": "SHA256:old", "message": "hostKeyChanged"}'));
        tryCompare(DeviceController, "ssh", "hostKeyChanged");
        verify(DeviceController.messageText.startsWith("The tablet's SSH key changed."), DeviceController.messageText);
        compare(DeviceController.messageText, Gates.device("hostKeyChanged", "SHA256:new"));
        compare(DeviceController.hostKeyFingerprint, "SHA256:new");
        compare(DeviceController.previousHostKeyFingerprint, "SHA256:old");
        for (const state of ["discovering", "found", "notFound", "idle"]) {
            verify(Seams.device(JSON.stringify({
                state: state
            })));
            tryCompare(DeviceController, "state", state);
        }
        for (const ssh of ["waiting", "reachable", "authNeeded", "hostKeyUnknown", "notChecked"]) {
            verify(Seams.device(JSON.stringify({
                ssh: ssh
            })));
            tryCompare(DeviceController, "ssh", ssh);
        }
        verify(Seams.device('{"state": "found", "address": "192.0.2.40", "foundBy": "lanScan", "model": "reMarkable 2", "software": "3.20.0.1", "infoReadMs": 1700000000000, "hasPassword": true}'));
        tryCompare(DeviceController, "address", "192.0.2.40");
        compare(DeviceController.foundBy, "lanScan");
        compare(DeviceController.model, "reMarkable 2");
        compare(DeviceController.software, "3.20.0.1");
        compare(DeviceController.hasPassword, true);
        verify(DeviceController.infoReadAt !== "");
        verify(Seams.device('{"backupState": "running", "backupPhase": "copying", "backupDone": 50, "backupTotal": 200}'));
        tryCompare(DeviceController, "backupPhase", "copying");
        compare(DeviceController.backupDone, 50);
        compare(DeviceController.backupTotal, 200);
        // G46: the retry phase, and the kinds of file that changed (message ids, in the core's order).
        verify(Seams.device('{"backupState": "running", "backupPhase": "rechecking", "backupPass": 2}'));
        tryCompare(DeviceController, "backupPhase", "rechecking");
        compare(DeviceController.backupPass, 2);
        verify(Seams.device('{"backupState": "running", "backupPhase": "recopying", "backupPass": 3}'));
        tryCompare(DeviceController, "backupPhase", "recopying");
        compare(DeviceController.backupPass, 3);
        verify(Seams.device('{"backupState": "running", "backupPhase": "recopying", "backupPass": 9}'));
        tryCompare(DeviceController, "backupPass", 0);
        verify(Seams.device('{"backupState": "failed", "message": "mismatch", "backupChanged": ["changedOther", "changedDocuments", "bogus"]}'));
        tryCompare(DeviceController, "backupState", "failed");
        compare(DeviceController.backupChanged, ["changedDocuments", "changedOther"]);
        verify(Seams.device('{"backupState": "failed", "message": "mismatch"}'));
        tryVerify(() => DeviceController.backupChanged.length === 0);
        verify(Seams.device('{"state": "bogus", "ssh": "bogus"}'));
        tryCompare(DeviceController, "address", "");
        compare(DeviceController.state, "idle", "an unknown state shows the core's");
        compare(DeviceController.ssh, "notChecked");
    }

    // One text per id: the Rust table (messageText) and E2's Gates never drift.
    function test_every_message_text_is_the_gates_text() {
        // pl_logic::logic::device::MESSAGE_IDS, in its order (a Rust test pins that list to the table).
        const ids = ["noAddress", "notFound", "unreachable", "confirmHostKey", "hostKeyChanged", "passwordNeeded", "authFailed", "incomplete", "noSpace", "mismatch", "backupFailed", "refused", "notATablet", "discoverNote", "keyringLocked", "keyringNotChanged", "busy", "withdrawalsFull", "withdrawalNotSaved", "oldPasswordKept", "changedDocuments", "changedSearchIndex", "changedSettings", "changedOther", "backupsUnreadable"];
        for (const id of ids) {
            verify(Seams.device(JSON.stringify({
                message: id,
                hostKeyFingerprint: "SHA256:fixture"
            })));
            tryCompare(DeviceController, "message", id);
            verify(DeviceController.messageText !== "", id);
            compare(DeviceController.messageText, Gates.device(id, "SHA256:fixture"), id);
        }
        verify(Seams.device('{"message": "notAMessage"}'));
        tryCompare(DeviceController, "message", "");
        compare(DeviceController.messageText, "");
    }

    // G39: the backup list through the seam (each backup's map, with takenAt in the card's time format), whether the
    // folder held more than the list, and the list's own message (apart from the tablet's).
    function test_the_backup_list_says_when_it_is_cut_or_unreadable() {
        verify(Seams.device("{}"));
        tryCompare(DeviceController, "backupsCut", false);
        compare(DeviceController.backupsMessage, "");
        verify(Seams.device(JSON.stringify({
            backups: [
                {
                    path: "/nonexistent/rm2-20231114-221320",
                    model: "rm2",
                    taken: "2023-11-14T22:13:20Z",
                    bytes: 1024,
                    bytesApproximate: true,
                    verified: false
                }
            ],
            backupsCut: true,
            backupsMessage: "backupsUnreadable"
        })));
        tryCompare(DeviceController, "backupsCut", true);
        compare(DeviceController.backupsMessage, "backupsUnreadable");
        compare(DeviceController.message, "", "the tablet's message is not the list's");
        compare(DeviceController.backups.length, 1);
        const backup = DeviceController.backups[0];
        compare(backup.path, "/nonexistent/rm2-20231114-221320");
        compare(backup.model, "reMarkable 2");
        compare(backup.bytes, 1024);
        compare(backup.bytesApproximate, true);
        compare(backup.verified, false);
        verify(backup.takenAt.startsWith("2023-11-1"), backup.takenAt);
        verify(Seams.device('{"backupsMessage": "busy"}'));
        tryCompare(DeviceController, "backupsCut", false);
        compare(DeviceController.backupsMessage, "", "only the list's own ids");
    }

    // One backupFinished per finished backup (the core's counter, controller ruling E9): a backup that started
    // and ended between two drains, and the same failure twice, both signal.
    function test_backup_finished_fires_once_per_finished_backup() {
        verify(Seams.device('{"backupState": "verified", "backupPath": "/nonexistent/paperline-backup", "backupsFinished": 1}'));
        tryCompare(finishedSpy, "count", 1);
        compare(finishedSpy.signalArguments[0][0], true);
        compare(finishedSpy.signalArguments[0][1], "/nonexistent/paperline-backup");
        compare(DeviceController.backupPath, "/nonexistent/paperline-backup");
        verify(Seams.device('{"backupState": "verified", "backupPath": "/nonexistent/paperline-backup", "backupsFinished": 1, "backupDone": 1}'));
        tryCompare(DeviceController, "backupDone", 1);
        compare(finishedSpy.count, 1, "a finished backup is reported once");
        verify(Seams.device('{"backupState": "failed", "message": "noSpace", "backupsFinished": 2}'));
        tryCompare(finishedSpy, "count", 2);
        compare(finishedSpy.signalArguments[1][0], false);
        compare(DeviceController.messageText, Gates.device("noSpace", ""));
        verify(Seams.device('{"backupState": "failed", "message": "noSpace", "backupsFinished": 3}'));
        tryCompare(finishedSpy, "count", 3);
        compare(finishedSpy.signalArguments[2][0], false);
    }

    function test_set_password_is_write_only() {
        const typed = "fixture-typed-password";
        DeviceController.setPassword(typed);
        tryCompare(DeviceController, "hasPassword", true);
        for (const name in DeviceController) {
            const value = DeviceController[name];
            if (typeof value === "function")
                continue;
            verify(value !== typed, name);
            verify(JSON.stringify(value ?? null).indexOf(typed) < 0, name);
        }
        DeviceController.removePassword();
        tryCompare(DeviceController, "hasPassword", false);
    }

    // No assertion inside a benchmark: QuickTest repeats a benchmark whose check fails without end.
    function benchmark_read_state() {
        return [DeviceController.state, DeviceController.ssh, DeviceController.backupState, DeviceController.candidates.length, DeviceController.messageText];
    }
}
