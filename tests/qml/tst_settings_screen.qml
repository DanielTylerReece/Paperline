// SPDX-License-Identifier: AGPL-3.0-or-later
import QtQuick
import QtTest
import Paperline
import Paperline.Style
import Paperline.Bridge
import Paperline.TestSeams

// The Settings screen, About and the tablet backup dialog (spec §4.7, §4.9; Task E8). Each seam call replaces the whole
// override. Nothing here starts a backup, a check or a discovery: no network, no tablet. init() and cleanup() never
// assert (a failing check around a benchmark loops QtTest forever, G28).
TestCase {
    id: testCase
    name: "SettingsScreen"
    when: windowShown
    // TestCase is invisible by default; its children must be visible to receive mouse events and childAt().
    visible: true
    width: 1440
    height: 900

    property var screen: null
    readonly property var deviceReady: ({
            state: "found",
            address: "192.0.2.40",
            model: "reMarkable 2",
            foundBy: "manual",
            ssh: "reachable",
            backupState: "idle",
            message: ""
        })

    function init() {
        Seams.syncStatus('{"paired": true, "connected": true, "serverKind": "rmfakecloud", "notice": ""}');
        Seams.device(JSON.stringify(testCase.deviceReady));
        Seams.settings('{"loadError": "", "saveError": "", "saveErrorReason": ""}');
        screen = Qt.createComponent("Paperline", "SettingsScreen", Component.PreferSynchronous).createObject(testCase, {
            width: 1440,
            height: 900
        });
    }

    function cleanup() {
        if (screen)
            screen.destroy();
        screen = null;
        LibraryModel.view = "files";
    }

    // Waits until the seams' state reached SyncStatus and DeviceController (the next drain applies it).
    function settled() {
        tryCompare(SyncStatus, "paired", true);
        tryCompare(SyncStatus, "connected", true);
        tryCompare(DeviceController, "ssh", "reachable");
        tryCompare(DeviceController, "model", "reMarkable 2");
        tryCompare(DeviceController, "backupState", "idle");
        tryCompare(DeviceController, "message", "");
    }

    // Scrolls the settings page so `item` is in view (the page is taller than the window and clips).
    function reveal(item) {
        const flick = findChild(screen, "settingsFlick");
        const y = item.mapToItem(flick.contentItem, 0, 0).y;
        flick.contentY = Math.max(0, Math.min(y - 40, flick.contentHeight - flick.height));
        return item;
    }

    function cleanupTestCase() {
        Seams.syncStatus("{}");
        Seams.device("{}");
        Seams.settings("{}");
    }

    function test_settings_load_error_is_shown() {
        testCase.settled();
        const notice = findChild(screen, "settingsLoadError");
        verify(!notice.visible);
        verify(Seams.settings('{"loadError": "settingsLoadError"}'));
        tryVerify(() => notice.visible);
        compare(notice.text, "Your settings file could not be read. Paperline uses the defaults and leaves the file unchanged until you change a setting; it is then kept as settings.toml.unreadable.");
        verify(!findChild(screen, "settingsSaveError").visible);
    }

    function test_settings_save_error_is_shown_with_its_reason() {
        testCase.settled();
        const notice = findChild(screen, "settingsSaveError");
        verify(!notice.visible);
        verify(Seams.settings('{"saveError": "settingsSaveError", "saveErrorReason": "diskFull"}'));
        tryVerify(() => notice.visible);
        compare(notice.text, "Paperline could not save your settings: the disk is full. Your changes apply until you quit.");
        verify(Seams.settings('{"saveError": "settingsSaveError", "saveErrorReason": "somethingNew"}'));
        tryCompare(notice, "text", "Paperline could not save your settings: an unexpected error occurred. Your changes apply until you quit.");
        verify(Seams.settings('{"saveError": "", "saveErrorReason": ""}'));
        tryVerify(() => !notice.visible);
    }

    function test_four_cards_and_no_ai_providers_card() {
        testCase.settled();
        for (const name of ["accountCard", "tabletCard", "appearanceCard", "shortcutsCard"])
            verify(findChild(screen, name).visible, name);
        compare(findChild(screen, "aiProvidersCard"), null, "the AI providers card is M2 (SET-01 in M1 scope)");
    }

    function test_find_a_setting_filters_cards_and_rows() {
        testCase.settled();
        const find = findChild(screen, "findSetting");
        find.text = "backup";
        verify(findChild(screen, "tabletCard").visible);
        verify(!findChild(screen, "appearanceCard").visible);
        verify(!findChild(screen, "noMatches").visible);
        find.text = "zoom";
        verify(findChild(screen, "shortcutsCard").visible);
        verify(!findChild(screen, "accountCard").visible);
        find.text = "no such setting anywhere";
        verify(findChild(screen, "noMatches").visible);
        for (const name of ["accountCard", "tabletCard", "appearanceCard", "shortcutsCard"])
            verify(!findChild(screen, name).visible, name);
        find.text = "";
        verify(findChild(screen, "appearanceCard").visible);
        verify(!findChild(screen, "noMatches").visible);
    }

    function test_rail_returns_to_the_library() {
        testCase.settled();
        const spy = createTemporaryObject(spyComponent, testCase, {
            target: screen,
            signalName: "libraryRequested"
        });
        mouseClick(findChild(screen, "rail-trash"));
        compare(LibraryModel.view, "trash");
        compare(spy.count, 1);
        mouseClick(findChild(screen, "rail-settings"));
        compare(spy.count, 1, "Settings is where the screen already is");
    }

    function test_about_lists_version_licences_and_source() {
        testCase.settled();
        mouseClick(reveal(findChild(screen, "aboutButton")));
        const about = findChild(screen, "aboutSheet");
        tryCompare(about, "opened", true);
        compare(findChild(about, "version").text, AppInfo.version);
        compare(findChild(about, "commit").text, AppInfo.commit);
        compare(findChild(about, "qtVersion").text, AppInfo.qtVersion);
        verify(findChild(about, "licences").text.indexOf("ISC") >= 0);
        verify(findChild(about, "licences").text.indexOf("Open Font License") >= 0);
        verify(findChild(about, "licenceText").text.indexOf("GNU Affero General Public License") >= 0);
        verify(findChild(about, "sourceLink") !== null);
        about.close();
        tryCompare(about, "visible", false);
    }

    function test_backup_button_opens_the_dialog() {
        testCase.settled();
        const dialog = findChild(screen, "backupDialog");
        mouseClick(reveal(findChild(screen, "backupButton")));
        tryCompare(dialog, "opened", true);
        dialog.close();
        tryCompare(dialog, "visible", false);
    }

    function test_backup_dialog_states() {
        testCase.settled();
        const dialog = findChild(screen, "backupDialog");
        dialog.open();
        tryCompare(dialog, "opened", true);
        const readsOnly = findChild(dialog, "backupReadsOnly");
        verify(readsOnly.visible);
        verify(readsOnly.text.indexOf("only reads from the tablet") >= 0 && readsOnly.text.indexOf("/etc/shadow") >= 0, "CA40: says it reads only and what the copy holds");
        const posix = findChild(dialog, "backupPosixNote");
        verify(posix.visible && posix.text.indexOf("POSIX") >= 0 && posix.text.indexOf("FAT/exFAT") >= 0, "CA50: the destination needs a POSIX file system");
        const start = findChild(dialog, "backupRetry");
        verify(start.visible && start.enabled);
        compare(start.text, "Start backup");
        verify(Seams.device(JSON.stringify(Object.assign({}, testCase.deviceReady, {
            backupState: "estimating"
        }))));
        tryCompare(findChild(dialog, "backupPhase"), "text", "Estimating the size…");
        verify(!start.visible, "no second backup while one runs");
        verify(Seams.device(JSON.stringify(Object.assign({}, testCase.deviceReady, {
            backupState: "running",
            backupPhase: "",
            backupDone: 0,
            backupTotal: 4096
        }))));
        tryVerify(() => findChild(dialog, "backupEstimate").visible);
        compare(findChild(dialog, "backupEstimate").text, "About " + Gates.dataSize(4096) + " to copy");
        verify(Seams.device(JSON.stringify(Object.assign({}, testCase.deviceReady, {
            backupState: "running",
            backupPhase: "copying",
            backupDone: 50,
            backupTotal: 200
        }))));
        // G45 item 3: one line per phase; the bar and the figures sit under the phase that runs. The phase lines are
        // Repeater items, found through the visual tree of the running part.
        const running = findChild(dialog, "backupRunning");
        const step = name => findChild(running, "backupStep_" + name);
        tryVerify(() => step("copying") !== null && findChild(step("copying"), "stepBar").visible);
        compare(findChild(dialog, "backupPhase").text, "Backing up the tablet");
        const status = name => findChild(step(name), "stepStatus").text;
        const bar = name => findChild(step(name), "stepBar");
        compare(findChild(step("hashing"), "stepName").text, "Reading checksums on the tablet");
        compare(findChild(step("copying"), "stepName").text, "Copying files");
        compare(findChild(step("verifying"), "stepName").text, "Verifying the copies");
        compare(status("hashing"), "Done");
        compare(status("copying"), Gates.dataSize(50) + " of " + Gates.dataSize(200));
        compare(status("verifying"), "", "a phase that has not started shows no figure");
        verify(Math.abs(bar("copying").value - 0.25) < 1e-6);
        verify(!bar("hashing").visible && !bar("verifying").visible, "only the running phase has a bar");
        verify(!step("recopying").visible, "the retry phase shows only while it runs");
        verify(findChild(dialog, "backupEstimate").visible, "the estimate stays in view");
        verify(Seams.device(JSON.stringify(Object.assign({}, testCase.deviceReady, {
            backupState: "running",
            backupPhase: "hashing",
            backupDone: 512,
            backupTotal: 2048
        }))));
        tryCompare(findChild(step("hashing"), "stepStatus"), "text", "25%");
        verify(bar("hashing").visible && !bar("copying").visible);
        compare(status("copying"), "", "the checksums' figure is a percentage, not the copy's bytes");
        // G46 fix round 1: a retry pass first shows the tablet checking again, with its pass; then the
        // copy, as a percentage of the passes' one figure, with its pass.
        compare(DeviceController.backupPasses, 3);
        verify(Seams.device(JSON.stringify(Object.assign({}, testCase.deviceReady, {
            backupState: "running",
            backupPhase: "rechecking",
            backupPass: 2,
            backupDone: 10,
            backupTotal: 40
        }))));
        tryVerify(() => step("recopying").visible);
        compare(findChild(step("recopying"), "stepName").text, "Checking again and copying the files that changed");
        compare(status("recopying"), "Pass 2 of 3");
        const detail = findChild(step("recopying"), "stepDetail");
        verify(detail.visible);
        compare(detail.text, "The tablet is checking its files again.");
        verify(Math.abs(bar("recopying").value - 0.25) < 1e-6, "one figure across the passes");
        compare([status("hashing"), status("copying"), status("verifying")], ["Done", "Done", "Done"]);
        verify(Seams.device(JSON.stringify(Object.assign({}, testCase.deviceReady, {
            backupState: "running",
            backupPhase: "recopying",
            backupPass: 2,
            backupDone: 20,
            backupTotal: 40
        }))));
        tryCompare(findChild(step("recopying"), "stepStatus"), "text", "Pass 2 of 3: 50%");
        verify(!detail.visible, "the tablet has finished checking");
        verify(step("recopying").visible && bar("recopying").visible);
        verify(!findChild(dialog, "backupChanged").visible, "nothing is named while a backup runs");
        verify(Seams.device(JSON.stringify(Object.assign({}, testCase.deviceReady, {
            backupState: "verified",
            backupPath: "/nonexistent/paperline-backup"
        }))));
        tryCompare(findChild(dialog, "backupResult"), "text", "Backup verified");
        compare(findChild(dialog, "backupDestination").text, "/nonexistent/paperline-backup");
        compare(findChild(dialog, "backupDestination").textFormat, Text.PlainText);
        verify(findChild(dialog, "showFolder").visible);
        verify(start.visible && start.text === "Start backup", "a new backup can start after a verified one");
        verify(Seams.device(JSON.stringify(Object.assign({}, testCase.deviceReady, {
            backupState: "incomplete",
            message: "incomplete"
        }))));
        tryCompare(findChild(dialog, "backupResult"), "text", "Backup incomplete");
        verify(findChild(dialog, "backupRetry").visible);
        compare(start.text, "Retry");
        verify(Seams.device(JSON.stringify(Object.assign({}, testCase.deviceReady, {
            backupState: "failed",
            message: "noSpace"
        }))));
        tryCompare(findChild(dialog, "backupResult"), "text", Gates.device("noSpace", ""));
        compare(start.text, "Try again");
        verify(Seams.device(JSON.stringify(Object.assign({}, testCase.deviceReady, {
            backupState: "failed",
            message: ""
        }))));
        tryCompare(findChild(dialog, "backupResult"), "text", Gates.device("backupFailed", ""));
        // G46: a backup whose files kept changing says which kinds, one line each, in the core's order.
        verify(Seams.device(JSON.stringify(Object.assign({}, testCase.deviceReady, {
            backupState: "failed",
            message: "mismatch",
            backupChanged: ["changedSearchIndex", "changedOther"]
        }))));
        tryCompare(findChild(dialog, "backupResult"), "text", Gates.device("mismatch", ""));
        const changed = findChild(dialog, "backupChanged");
        tryVerify(() => changed.visible);
        const lines = changed.children.filter(child => child.text !== undefined).map(child => child.text);
        compare(lines, [Gates.device("changedSearchIndex", ""), Gates.device("changedOther", "")]);
        verify(lines[0].indexOf("search index") >= 0, lines[0]);
        verify(Seams.device(JSON.stringify(Object.assign({}, testCase.deviceReady, {
            backupState: "verified",
            backupPath: "/nonexistent/paperline-backup"
        }))));
        tryVerify(() => !changed.visible);
        dialog.close();
        tryCompare(dialog, "visible", false);
    }

    function test_backup_start_needs_a_confirmed_reachable_tablet() {
        testCase.settled();
        const dialog = findChild(screen, "backupDialog");
        dialog.open();
        tryCompare(dialog, "opened", true);
        const start = findChild(dialog, "backupRetry");
        verify(start.enabled);
        verify(!findChild(dialog, "backupBlocked").visible);
        verify(Seams.device(JSON.stringify(Object.assign({}, testCase.deviceReady, {
            ssh: "notChecked"
        }))));
        tryVerify(() => !start.enabled);
        verify(findChild(dialog, "backupBlocked").visible);
        compare(findChild(dialog, "backupBlocked").text, "Find the tablet and check SSH first");
        verify(Seams.device(JSON.stringify(Object.assign({}, testCase.deviceReady, {
            model: "Board",
            message: "notATablet"
        }))));
        tryCompare(findChild(dialog, "backupBlocked"), "text", Gates.device("notATablet", ""));
        verify(!start.enabled);
        dialog.close();
        tryCompare(dialog, "visible", false);
    }

    // M3: the dialog takes its preconditions from the Tablet card (one place); a dialog nobody bound refuses to start.
    function test_an_unbound_backup_dialog_does_not_start() {
        testCase.settled();
        const dialog = createTemporaryObject(dialogComponent, testCase);
        dialog.open();
        tryCompare(dialog, "opened", true);
        verify(!findChild(dialog, "backupRetry").enabled);
        compare(findChild(dialog, "backupBlocked").text, "Find the tablet and check SSH first");
        const bound = findChild(screen, "backupDialog");
        compare(bound.blockedReason, "", "the screen's dialog follows the Tablet card: a confirmed, reachable tablet");
        dialog.close();
        tryCompare(dialog, "visible", false);
    }

    // E9: backupFinished fires once per finished backup; with the dialog closed the screen says how it ended.
    function test_a_backup_that_ends_behind_a_closed_dialog_is_toasted() {
        testCase.settled();
        const toasts = findChild(screen, "settingsToasts");
        // A drain with the counter at 0 first, so the next override counts exactly one finished backup.
        verify(Seams.device(JSON.stringify(Object.assign({}, testCase.deviceReady, {
            backupState: "running",
            backupPhase: "copying",
            backupsFinished: 0
        }))));
        tryCompare(DeviceController, "backupState", "running");
        const before = toasts.count;
        verify(Seams.device(JSON.stringify(Object.assign({}, testCase.deviceReady, {
            backupState: "verified",
            backupPath: "/nonexistent/paperline-backup",
            backupsFinished: 1
        }))));
        tryCompare(toasts, "count", before + 1);
        compare(screen.lastBackupToast, "Backup verified");
        // With the dialog open, the dialog shows the end: no toast.
        const dialog = findChild(screen, "backupDialog");
        dialog.open();
        tryCompare(dialog, "opened", true);
        verify(Seams.device(JSON.stringify(Object.assign({}, testCase.deviceReady, {
            backupState: "failed",
            message: "noSpace",
            backupsFinished: 2
        }))));
        tryCompare(DeviceController, "backupState", "failed");
        compare(toasts.count, before + 1);
        dialog.close();
        tryCompare(dialog, "visible", false);
    }

    function test_minimum_width_gives_one_column() {
        testCase.settled();
        screen.width = Theme.minWindowWidth;
        screen.height = Theme.minWindowHeight;
        tryCompare(findChild(screen, "cards"), "columns", 1);
        screen.width = 1440;
        tryCompare(findChild(screen, "cards"), "columns", 2);
    }

    Component {
        id: spyComponent
        SignalSpy {}
    }

    Component {
        id: dialogComponent
        BackupDialog {}
    }

    function benchmark_SettingsScreen_create() {
        Qt.createComponent("Paperline", "SettingsScreen", Component.PreferSynchronous).createObject(testCase, {
            width: 1440,
            height: 900
        }).destroy();
    }
    function benchmark_AboutSheet_create() {
        Qt.createComponent("Paperline", "AboutSheet", Component.PreferSynchronous).createObject(testCase, {}).destroy();
    }
    function benchmark_BackupDialog_create() {
        Qt.createComponent("Paperline", "BackupDialog", Component.PreferSynchronous).createObject(testCase, {}).destroy();
    }
}
