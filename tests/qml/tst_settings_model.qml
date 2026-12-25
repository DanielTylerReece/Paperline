// SPDX-License-Identifier: AGPL-3.0-or-later
import QtQuick
import QtTest
import Paperline.Bridge
import Paperline.TestSeams

// SettingsModel (Task E3): values from the settings actor, validated writes visible at once, the
// shortcut table and the settings-file notices.
TestCase {
    id: testCase
    name: "SettingsModel"

    function cleanup() {
        SettingsModel.set("ui.theme", "system");
        SettingsModel.set("sync.interval_min", 5);
        SettingsModel.set("sync.at_startup", true);
        if (SettingsModel.language !== "")
            testCase.awaitSettledRefresh("");
        verify(Seams.settings("{}"));
    }

    // Waits for a refresh from the actor's snapshot: the settings seam stores `tag` as ui.language the
    // way another writer would, and the model shows it only through a refresh, which waits until
    // every write of the model's own is stored.
    function awaitSettledRefresh(tag: string) {
        verify(Seams.settings(JSON.stringify({
            store: {
                "ui.language": tag
            }
        })));
        tryCompare(SettingsModel, "language", tag);
    }

    function test_defaults() {
        compare(SettingsModel.theme, "system");
        compare(SettingsModel.syncIntervalMin, 5);
        compare(SettingsModel.syncAtStartup, true);
        compare(SettingsModel.reopenWindows, true);
        compare(SettingsModel.loadError, "");
        compare(SettingsModel.saveError, "");
        compare(SettingsModel.saveErrorReason, "");
    }

    function test_set_is_visible_at_once_and_validated() {
        SettingsModel.set("ui.theme", "dark");
        compare(SettingsModel.theme, "dark");
        SettingsModel.set("ui.theme", "blue");
        compare(SettingsModel.theme, "dark");
        SettingsModel.set("sync.interval_min", 7);
        compare(SettingsModel.syncIntervalMin, 5);
        const before = [SettingsModel.theme, SettingsModel.language, SettingsModel.syncIntervalMin, SettingsModel.syncAtStartup, SettingsModel.tabletAddress, SettingsModel.backupDir, SettingsModel.pageSize, SettingsModel.reopenWindows];
        SettingsModel.set("server.url", "https://x");
        compare([SettingsModel.theme, SettingsModel.language, SettingsModel.syncIntervalMin, SettingsModel.syncAtStartup, SettingsModel.tabletAddress, SettingsModel.backupDir, SettingsModel.pageSize, SettingsModel.reopenWindows], before);
    }

    // A value keeps its QML type: a string is never read as a number or a flag.
    function test_values_keep_their_type() {
        SettingsModel.set("sync.interval_min", 15);
        compare(SettingsModel.syncIntervalMin, 15);
        SettingsModel.set("sync.interval_min", "5");
        compare(SettingsModel.syncIntervalMin, 15);
        SettingsModel.set("sync.interval_min", 4.6);
        compare(SettingsModel.syncIntervalMin, 15);
        SettingsModel.set("sync.at_startup", "false");
        compare(SettingsModel.syncAtStartup, true);
        SettingsModel.set("sync.at_startup", false);
        compare(SettingsModel.syncAtStartup, false);
        SettingsModel.set("ui.reopen_windows", 0);
        compare(SettingsModel.reopenWindows, true);
        SettingsModel.set("ui.theme", 1);
        compare(SettingsModel.theme, "system");
    }

    function test_strings_are_bounded_and_checked() {
        SettingsModel.set("tablet.address", "192.0.2.7; true");
        compare(SettingsModel.tabletAddress, "");
        SettingsModel.set("ui.language", "x".repeat(36));
        compare(SettingsModel.language, "");
        SettingsModel.set("tablet.backup_dir", "relative/dir");
        compare(SettingsModel.backupDir, "");
        SettingsModel.set("tablet.backup_dir", "/" + "x".repeat(5000));
        compare(SettingsModel.backupDir, "");
        SettingsModel.set("x".repeat(5000), "dark");
        compare(SettingsModel.theme, "system");
    }

    // The settings actor stores the write: a refresh from its snapshot (which the model waits for)
    // shows it, also after two writes in one frame. Fails if nothing is stored, because the refresh
    // would then show the default.
    function test_a_write_is_stored() {
        SettingsModel.set("ui.theme", "dark");
        testCase.awaitSettledRefresh("t1");
        compare(SettingsModel.theme, "dark");
        SettingsModel.set("ui.theme", "light");
        SettingsModel.set("ui.theme", "dark");
        testCase.awaitSettledRefresh("t2");
        compare(SettingsModel.theme, "dark");
    }

    // A value the model did not set (another writer's, through the settings seam) arrives only
    // through a refresh from the snapshot, after the model's own write in flight is stored.
    function test_a_value_stored_elsewhere_arrives_through_a_settled_refresh() {
        SettingsModel.set("ui.theme", "dark");
        verify(Seams.settings('{"store": {"ui.language": "de"}}'));
        compare(SettingsModel.language, "", "the model did not set it");
        tryCompare(SettingsModel, "language", "de");
        compare(SettingsModel.theme, "dark", "the refresh read the model's own write from the snapshot");
    }

    function test_the_settings_seam_overrides_the_notices() {
        verify(Seams.settings('{"loadError": "settingsLoadError", "saveError": "settingsSaveError", "saveErrorReason": "diskFull"}'));
        tryCompare(SettingsModel, "loadError", "settingsLoadError");
        compare(SettingsModel.saveError, "settingsSaveError");
        compare(SettingsModel.saveErrorReason, "diskFull");
        verify(Seams.settings("{}"));
        tryCompare(SettingsModel, "loadError", "");
        compare(SettingsModel.saveError, "");
        compare(SettingsModel.saveErrorReason, "");
    }

    function test_actions_cover_the_table() {
        compare(SettingsModel.actions().length, 52);
        compare(SettingsModel.actions()[0], "new-notebook");
        compare(SettingsModel.actionScope("italic"), "document");
        compare(SettingsModel.actionScope("find-next"), "find");
        compare(SettingsModel.actionScope("does-not-exist"), "");
        compare(SettingsModel.actionLabel("redo"), "Redo");
        compare(SettingsModel.actionLabel("export"), "Export…");
    }

    function benchmark_set_theme() {
        SettingsModel.set("ui.theme", "light");
    }
}
