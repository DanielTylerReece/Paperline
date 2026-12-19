// SPDX-License-Identifier: AGPL-3.0-or-later
pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Shapes
import QtQuick.Templates as T
import Paperline
import Paperline.Style
import Paperline.Bridge

// Appearance (spec §4.7, SET-06; the approved design, Final Settings, Appearance): the theme as three preview tiles with
// radios (Light, Dark, Match system; Main.qml binds Theme.scheme to the setting, E1), then the language (SET-02), which
// main.cpp loads at start (CR-E2-2), so a change takes effect at the next start.
Card {
    id: card

    property string filter: ""
    readonly property bool titleMatches: card.filter.trim() !== "" && card.title.toLowerCase().indexOf(card.filter.trim().toLowerCase()) >= 0
    readonly property bool matches: card.shows([qsTr("Theme"), qsTr("Light"), qsTr("Dark"), qsTr("Match system"), qsTr("Language")])

    // "Find a setting" (§4.7): a row shows when the filter is empty, names one of its words, or names the card.
    function shows(words: var): bool {
        const q = card.filter.trim().toLowerCase();
        return q === "" || card.titleMatches || words.some(w => w.toLowerCase().indexOf(q) >= 0);
    }

    objectName: "appearanceCard"
    title: qsTr("Appearance")
    iconName: "moon"

    component ThemeTile: T.Button {
        id: tile

        required property string value
        readonly property bool selected: SettingsModel.theme === tile.value

        objectName: "theme-" + tile.value
        // A third of the tile row (its width less the two gaps).
        width: (themeTiles.width - 2 * themeTiles.spacing) / 3
        // Templates size nothing themselves (a style does): the tile is as high as its preview and label.
        implicitHeight: tile.implicitContentHeight + tile.topPadding + tile.bottomPadding
        padding: 8
        hoverEnabled: true
        focusPolicy: Qt.StrongFocus
        onClicked: SettingsModel.set("ui.theme", tile.value)
        Accessible.role: Accessible.RadioButton
        Accessible.name: tile.text
        Accessible.checkable: true
        Accessible.checked: tile.selected

        background: Rectangle {
            radius: Theme.radiusRail
            color: Theme.panel2
            border.width: tile.selected ? 1.5 : 1
            border.color: tile.selected ? Theme.accent : (tile.hovered ? Theme.ink2 : Theme.rule)

            PlButton.FocusRing {
                shown: tile.visualFocus
                baseRadius: Theme.radiusRail
            }
        }

        contentItem: Column {
            spacing: 8

            Rectangle {
                // The scheme's preview: light paper, dark paper, or both halves for Match system.
                width: parent.width
                height: 76
                radius: Theme.radiusSmall
                clip: true
                color: tile.value === "dark" ? Theme.previewDark : Theme.previewLight
                border.width: 1
                border.color: Theme.rule

                Shape {
                    id: split
                    anchors.fill: parent
                    visible: tile.value === "system"
                    preferredRendererType: Shape.CurveRenderer

                    // The lower-right half is dark; the rectangle's light fill is the upper-left half.
                    ShapePath {
                        strokeColor: "transparent"
                        fillColor: Theme.previewDark
                        startX: split.width
                        startY: 0
                        PathLine {
                            x: split.width
                            y: split.height
                        }
                        PathLine {
                            x: 0
                            y: split.height
                        }
                        PathLine {
                            x: split.width
                            y: 0
                        }
                    }
                }
            }
            Row {
                spacing: 8

                Rectangle {
                    anchors.verticalCenter: parent.verticalCenter
                    width: 16
                    height: 16
                    radius: 8
                    color: "transparent"
                    border.width: 1.5
                    border.color: tile.selected ? Theme.accent : Theme.ink2

                    Rectangle {
                        anchors.centerIn: parent
                        visible: tile.selected
                        width: 8
                        height: 8
                        radius: 4
                        color: Theme.accent
                    }
                }
                Text {
                    anchors.verticalCenter: parent.verticalCenter
                    text: tile.text
                    textFormat: Text.PlainText
                    font: tile.selected ? Theme.bodyStrong : Theme.body
                    color: Theme.ink
                }
            }
        }
    }

    Row {
        id: themeTiles
        objectName: "themeTiles"
        width: parent.width
        spacing: 10
        visible: card.shows([qsTr("Theme"), qsTr("Light"), qsTr("Dark"), qsTr("Match system")])
        Accessible.role: Accessible.Grouping
        Accessible.name: qsTr("Theme")

        ThemeTile {
            value: "light"
            text: qsTr("Light")
        }
        ThemeTile {
            value: "dark"
            text: qsTr("Dark")
        }
        ThemeTile {
            value: "system"
            text: qsTr("Match system")
        }
    }

    Column {
        width: parent.width
        spacing: 6
        visible: card.shows([qsTr("Language")])

        Row {
            spacing: 12

            Text {
                anchors.verticalCenter: parent.verticalCenter
                text: qsTr("Language")
                font: Theme.label
                color: Theme.ink2
            }
            PlSelect {
                objectName: "language"
                anchors.verticalCenter: parent.verticalCenter
                label: qsTr("Language")
                value: SettingsModel.language
                // M1 ships English; a language code from the settings file that is not listed is shown as it is
                // (plain text, PlSelect), so the select never reads blank.
                options: {
                    const list = [
                        {
                            value: "",
                            text: qsTr("Match system")
                        },
                        {
                            value: "en",
                            text: qsTr("English")
                        }
                    ];
                    if (SettingsModel.language !== "" && SettingsModel.language !== "en")
                        list.push({
                            value: SettingsModel.language,
                            text: SettingsModel.language
                        });
                    return list;
                }
                onActivated: value => SettingsModel.set("ui.language", value)
            }
        }
        Text {
            width: parent.width
            text: qsTr("Takes effect the next time Paperline starts")
            font: Theme.small
            color: Theme.ink2
            wrapMode: Text.Wrap
        }
    }
}
