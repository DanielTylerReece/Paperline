// SPDX-License-Identifier: AGPL-3.0-or-later
import QtQuick
import QtTest
import Paperline
import Paperline.Bridge
import Paperline.TestSeams

// SyncStatus (Task E4): notice ids and their texts, progress and account through the sync seam, and
// invokables that are no-ops without an engine (tst_pairing, which runs first, may leave an unpaired
// engine for the official cloud running: it sends no request while unpaired, B6).
TestCase {
    id: testCase
    name: "SyncStatus"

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
        compare(SyncStatus.noticeText, "No documents yet: has your tablet synced to this server?");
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

    function test_invokables_without_an_engine_do_nothing() {
        SyncStatus.syncNow();
        SyncStatus.verifyLibrary();
        SyncStatus.unpair(false);
        SyncStatus.windowFocused();
        SyncStatus.dismissCloudLimitWarning();
        compare(SyncStatus.connected, false);
        compare(SyncStatus.cloudLimitWarning, false);
    }

    // No assertion inside a benchmark: QuickTest repeats a benchmark whose check fails without end.
    function benchmark_read_status() {
        return [SyncStatus.paired, SyncStatus.notice, SyncStatus.fetchDone, SyncStatus.serverLabel];
    }
}
