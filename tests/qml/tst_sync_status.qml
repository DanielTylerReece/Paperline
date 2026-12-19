// SPDX-License-Identifier: AGPL-3.0-or-later
import QtQuick
import QtTest
import Paperline
import Paperline.Bridge
import Paperline.TestSeams

// SyncStatus (Task E4): notice ids and their texts (against E2's Gates), progress and account through
// the sync seam, the rail's offline state, and invokables that change nothing shown on an unpaired
// core (tst_pairing, which runs first, may leave an unpaired engine for the official cloud running: it
// sends no request while unpaired, B6).
TestCase {
    id: testCase
    name: "SyncStatus"

    function makeRail() {
        const component = Qt.createComponent("Paperline", "IconRail", Component.PreferSynchronous);
        verify(component.status === Component.Ready, component.errorString());
        const rail = component.createObject(testCase, {
            height: 600
        });
        verify(rail !== null);
        return rail;
    }

    function cleanup() {
        verify(Seams.syncStatus('{"paired": false}'));
        tryCompare(SyncStatus, "paired", false);
    }

    function test_notice_text_follows_the_id() {
        verify(Seams.syncStatus('{"paired": true, "connected": false}'));
        tryCompare(SyncStatus, "notice", "offline");
        compare(SyncStatus.noticeText, "Offline");
        verify(Seams.syncStatus('{"notice": "emptyAccount"}'));
        tryCompare(SyncStatus, "notice", "emptyAccount");
        compare(SyncStatus.noticeText, "No documents yet. Has your tablet synced to this server?");
        verify(Seams.syncStatus('{"notice": "not-a-notice"}'));
        tryCompare(SyncStatus, "notice", "");
        compare(SyncStatus.noticeText, "");
    }

    // CA57: one text for a locked and an absent keyring, the same in Rust and in E2's Gates.
    function test_the_keyring_notice_is_the_shared_text() {
        verify(Seams.syncStatus('{"paired": true, "notice": "keyringLocked"}'));
        tryCompare(SyncStatus, "notice", "keyringLocked");
        compare(SyncStatus.paired, true);
        compare(SyncStatus.noticeText, Gates.notice("keyringLocked"));
    }

    // One text per id (controller ruling, E4 fix round 1): the Rust table (noticeText) and E2's Gates never drift. The
    // seam maps any id of the one table, so the pairing ids are compared the same way.
    function test_every_notice_text_is_the_gates_text() {
        // pl_logic::logic::pairing::NOTICE_IDS, in its order (a Rust test pins that list to the table).
        const ids = ["offline", "serverBusy", "rePairNeeded", "rePairNeededRestart", "tlsUntrusted", "emptyAccount", "localDataNewer", "keyringLocked", "noKeyring", "sync10", "cacheNotDeleted", "unpairFailed", "unpairRecordStuck", "localDataUnavailable"];
        for (const id of ids) {
            verify(Seams.syncStatus(JSON.stringify({
                notice: id
            })));
            tryCompare(SyncStatus, "notice", id);
            verify(SyncStatus.noticeText !== "", id);
            compare(SyncStatus.noticeText, Gates.notice(id), id);
        }
    }

    function test_every_pairing_text_is_the_gates_text() {
        // pl_logic::logic::pairing::PAIRING_IDS, in its order (a Rust test pins that list to the table).
        const ids = ["probeOk", "probeUnreachable", "probeTls", "probeNotRmfakecloud", "plainHttp", "codeIncomplete", "codeRejected", "sync10", "noServer", "pairError", "caUnreadable", "caNotAFile", "caTooLarge", "caInvalid", "caMultiple", "caNotStored"];
        for (const id of ids) {
            verify(Seams.syncStatus(JSON.stringify({
                notice: id
            })));
            tryCompare(SyncStatus, "notice", id);
            verify(SyncStatus.noticeText !== "", id);
            compare(SyncStatus.noticeText, Gates.pairing(id), id);
        }
    }

    // E2's rail reads offline from the notice (E4 fix round 1): "not connected yet" is not offline.
    function test_the_rail_is_offline_only_with_the_offline_notice() {
        const rail = testCase.makeRail();
        verify(Seams.syncStatus('{"paired": true, "connected": false}'));
        tryCompare(SyncStatus, "notice", "offline");
        compare(rail.offline, true);
        compare(rail.syncLabel, "Sync: offline");
        verify(Seams.syncStatus('{"paired": true, "connected": false, "notice": "", "lastSyncMs": null}'));
        tryCompare(SyncStatus, "notice", "");
        compare(rail.offline, false, "before the first poll");
        compare(rail.syncLabel, "Sync: not synced yet");
        rail.destroy();
    }

    function test_progress_and_account() {
        verify(Seams.syncStatus('{"paired": true, "connected": true, "fetchDone": 3, "fetchTotal": 10, "accountName": "reader", "serverLabel": "192.0.2.10:3000", "unpairPending": true}'));
        tryCompare(SyncStatus, "fetchTotal", 10);
        compare(SyncStatus.fetchDone, 3);
        compare(SyncStatus.accountName, "reader");
        compare(SyncStatus.serverLabel, "192.0.2.10:3000");
        compare(SyncStatus.unpairPending, true);
        compare(SyncStatus.notice, "");
    }

    function test_last_sync_is_a_local_time() {
        verify(Seams.syncStatus('{"paired": true, "connected": true, "lastSyncMs": 1700000000000}'));
        tryVerify(() => SyncStatus.lastSync !== "");
        verify(Seams.syncStatus('{"paired": true, "lastSyncMs": null}'));
        tryCompare(SyncStatus, "lastSync", "");
    }

    // The test core may run an unpaired engine (tst_pairing's cleanup chooses the official cloud): the invokables reach
    // it, and it sends nothing while unpaired (B6). What this checks is what they show: nothing changes. The dismissal
    // latches for the rest of the tst_qml process: LIB-14 tests drive cloudLimitWarning through the seam, which wins.
    function test_invokables_on_an_unpaired_core_change_nothing_shown() {
        verify(Seams.syncStatus("{}"));
        tryCompare(SyncStatus, "paired", false);
        SyncStatus.syncNow();
        SyncStatus.verifyLibrary();
        SyncStatus.unpair(false);
        SyncStatus.windowFocused();
        SyncStatus.dismissCloudLimitWarning();
        compare(SyncStatus.paired, false);
        compare(SyncStatus.connected, false);
        compare(SyncStatus.notice, "");
        compare(SyncStatus.cloudLimitWarning, false);
    }

    // No assertion inside a benchmark: QuickTest repeats a benchmark whose check fails without end.
    function benchmark_read_status() {
        return [SyncStatus.paired, SyncStatus.notice, SyncStatus.fetchDone, SyncStatus.serverLabel];
    }
}
