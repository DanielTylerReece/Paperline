// SPDX-License-Identifier: AGPL-3.0-or-later
pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Layouts
import Paperline
import Paperline.Style
import Paperline.Bridge

// Settings (spec §4.7; the approved design, Final Settings screen): the rail with Settings active, "Settings" and
// "Find a setting", then the four M1 cards (SET-01 without the AI providers card, which is M2) in a grid of columns at
// least 520 px wide, then the footer (About only in M1: M1-OPEN-DECISIONS #11). The settings file's notices sit under
// the header; Verify library and a backup that ends behind a closed dialog report as toasts.
Item {
    id: root

    property string filter: ""
    // The text of the last backup toast (tests read it; the toast host keeps no text property).
    property string lastBackupToast: ""
    readonly property bool anyCardShown: account.matches || tablet.matches || appearance.matches || shortcuts.matches

    signal libraryRequested

    // Message id → translatable text for the settings file's notices (SET-02: QML keeps a literal per id).
    function settingsFileText(id: string, reason: string): string {
        if (id === "settingsLoadError")
            return qsTr("Your settings file could not be read. Paperline uses the defaults and leaves the file unchanged until you change a setting; it is then kept as settings.toml.unreadable.");
        if (id !== "settingsSaveError")
            return "";
        const why = ({
                tooLarge: qsTr("they would be larger than 1 MiB"),
                tooManyCopies: qsTr("too many unreadable settings files are kept"),
                diskFull: qsTr("the disk is full"),
                notWritable: qsTr("the settings folder cannot be written")
            })[reason] ?? qsTr("an unexpected error occurred");
        return qsTr("Paperline could not save your settings: %1. Your changes apply until you quit.").arg(why);
    }

    // How a backup ended (E9 backupFinished: once per finished backup).
    function backupEndText(verified: bool): string {
        if (verified)
            return qsTr("Backup verified");
        if (DeviceController.backupState === "incomplete")
            return qsTr("Backup incomplete");
        const reason = Gates.device(DeviceController.message, "");
        return reason !== "" ? reason : Gates.device("backupFailed", "");
    }

    Connections {
        target: DeviceController

        // The dialog shows the end itself while it is open; closed, the screen tells.
        function onBackupFinished(verified: bool, path: string) {
            if (backupDialog.visible)
                return;
            root.lastBackupToast = root.backupEndText(verified);
            toasts.show(root.lastBackupToast, "", false, !verified);
        }
    }

    RowLayout {
        anchors.fill: parent
        spacing: 0

        IconRail {
            Layout.fillHeight: true
            current: "settings"
            onNavigate: target => {
                if (target === "settings")
                    return;
                LibraryModel.view = target;
                root.libraryRequested();
            }
        }

        Flickable {
            id: flick
            objectName: "settingsFlick"
            Layout.fillWidth: true
            Layout.fillHeight: true
            contentWidth: width
            contentHeight: page.implicitHeight + 48
            clip: true
            boundsBehavior: Flickable.StopAtBounds

            Column {
                id: page
                x: 24
                y: 24
                width: flick.width - 48
                spacing: 16

                Item {
                    width: parent.width
                    height: 42

                    Text {
                        anchors.verticalCenter: parent.verticalCenter
                        text: qsTr("Settings")
                        font: Theme.serif(30)
                        color: Theme.ink
                        Accessible.role: Accessible.Heading
                        Accessible.name: text
                    }
                    PlTextField {
                        objectName: "findSetting"
                        anchors.right: parent.right
                        anchors.verticalCenter: parent.verticalCenter
                        width: Math.max(260, Math.min(360, parent.width / 3))
                        pill: true
                        iconName: "search"
                        accessibleName: qsTr("Find a setting")
                        placeholderText: qsTr("Find a setting")
                        onTextChanged: root.filter = text
                    }
                }

                // The settings file's two notices (E1/E3 message ids; plan wording, OD-E1-1): an unreadable
                // settings.toml at start, and a save that failed (with its reason id).
                Text {
                    objectName: "settingsLoadError"
                    width: parent.width
                    visible: SettingsModel.loadError !== ""
                    text: root.settingsFileText(SettingsModel.loadError, "")
                    font: Theme.body
                    color: Theme.err
                    wrapMode: Text.Wrap
                    Accessible.role: Accessible.AlertMessage
                    Accessible.name: text
                }
                Text {
                    objectName: "settingsSaveError"
                    width: parent.width
                    visible: SettingsModel.saveError !== ""
                    text: root.settingsFileText(SettingsModel.saveError, SettingsModel.saveErrorReason)
                    font: Theme.body
                    color: Theme.err
                    wrapMode: Text.Wrap
                    Accessible.role: Accessible.AlertMessage
                    Accessible.name: text
                }

                GridLayout {
                    id: cards
                    objectName: "cards"
                    width: parent.width
                    columns: Math.max(1, Math.floor((width + columnSpacing) / (Theme.settingsColumnMin + columnSpacing)))
                    columnSpacing: 16
                    rowSpacing: 16

                    AccountCard {
                        id: account
                        Layout.fillWidth: true
                        Layout.alignment: Qt.AlignTop
                        filter: root.filter
                        visible: matches
                        onToast: text => toasts.show(text, "", false, false)
                    }
                    TabletCard {
                        id: tablet
                        Layout.fillWidth: true
                        Layout.alignment: Qt.AlignTop
                        filter: root.filter
                        visible: matches
                        onBackupRequested: backupDialog.open()
                    }
                    AppearanceCard {
                        id: appearance
                        Layout.fillWidth: true
                        Layout.alignment: Qt.AlignTop
                        filter: root.filter
                        visible: matches
                    }
                    ShortcutsCard {
                        id: shortcuts
                        Layout.fillWidth: true
                        Layout.alignment: Qt.AlignTop
                        filter: root.filter
                        visible: matches
                    }
                }

                Text {
                    objectName: "noMatches"
                    width: parent.width
                    visible: !root.anyCardShown
                    text: qsTr("No setting matches “%1”").arg(root.filter.trim())
                    textFormat: Text.PlainText
                    font: Theme.body
                    color: Theme.ink2
                    wrapMode: Text.Wrap
                }

                Row {
                    // The footer row (not a card): About only in M1 (M1-OPEN-DECISIONS #11).
                    spacing: 8

                    PlButton {
                        objectName: "aboutButton"
                        kind: "quiet"
                        iconName: "info"
                        text: qsTr("About")
                        onClicked: about.open()
                    }
                }
            }
        }
    }

    AboutSheet {
        id: about
    }

    BackupDialog {
        id: backupDialog
    }

    ToastHost {
        id: toasts
        objectName: "settingsToasts"
    }

    HoverHandler {
        id: reasonHover
    }

    PlToolTip {
        readonly property string reason: reasonHover.hovered ? Gates.reasonAt(root, reasonHover.point.position.x, reasonHover.point.position.y) : ""
        objectName: "reasonTip"
        x: reasonHover.point.position.x + 12
        y: reasonHover.point.position.y + 18
        visible: reason !== ""
        text: reason
    }
}
