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
        verify(Seams.settings("{}"));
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

    // The settings actor stores the write: the refreshes of the frames that follow keep it, also
    // after two writes in one frame.
    function test_a_write_is_stored_and_survives_later_frames() {
        SettingsModel.set("ui.theme", "dark");
        wait(50);
        compare(SettingsModel.theme, "dark");
        SettingsModel.set("ui.theme", "light");
        SettingsModel.set("ui.theme", "dark");
        wait(50);
        compare(SettingsModel.theme, "dark");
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
