// SPDX-License-Identifier: AGPL-3.0-or-later
pragma Singleton
import QtQuick

// Paper colour tokens (spec §4.1). `dark` follows `scheme`; tests set `scheme`.
// Spec token `onAccent` is `textOnAccent`: QML reserves on<Upper> names for signal handlers.
QtObject {
    // Appearance setting (SET-06): "system", "light" or "dark". Main.qml binds it to
    // SettingsModel.theme; `dark` follows it, and the system scheme when it is "system".
    property string scheme: "system"
    readonly property bool dark: scheme === "dark" || (scheme !== "light" && Application.styleHints.colorScheme === Qt.ColorScheme.Dark)

    readonly property color bg: dark ? "#1B1A18" : "#F4F1EA"
    readonly property color surface: dark ? "#232220" : "#FBFAF6"
    readonly property color panel2: dark ? "#2B2A27" : "#EEEAE1"
    readonly property color sheet: dark ? "#2C2B28" : "#FFFFFF"
    readonly property color desk: dark ? "#141311" : "#E9E4D9"
    readonly property color ink: dark ? "#EDE9E0" : "#1D1C1A" // paper ink: app/src/pagecanvas.cpp kPaperInk mirrors the light value
    readonly property color ink2: dark ? "#ADA79B" : "#5A564E"
    readonly property color rule: dark ? "#3B3934" : "#DDD7CB"
    readonly property color accent: dark ? "#A9BDF2" : "#2B4C9B"
    readonly property color accentSoft: dark ? "#2B3350" : "#E2E7F3"
    readonly property color textOnAccent: dark ? "#14182A" : "#FFFFFF"
    readonly property color highlight: dark ? "#6A5B14" : "#F5E27A"
    readonly property color ok: dark ? "#8FD19E" : "#2E6B3A"
    readonly property color err: dark ? "#F0A08F" : "#A3332B"
    // Document pages render on white paper in both themes.
    readonly property color paper: "#FFFFFF"
}
