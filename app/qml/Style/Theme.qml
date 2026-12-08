// SPDX-License-Identifier: AGPL-3.0-or-later
pragma Singleton
import QtQuick

// Design tokens (spec §4.1, Task E2). `dark` follows `scheme`; tests set `scheme`. Every colour, font, radius, size
// and duration a screen uses comes from here: scripts/check-qml-tokens.sh refuses colour literals in any other QML.
// Spec token `onAccent` is `textOnAccent`: QML reserves on<Upper> names for signal handlers.
QtObject {
    // Appearance setting (SET-06): "system", "light" or "dark". Main.qml binds it to
    // SettingsModel.theme; `dark` follows it, and the system scheme when it is "system".
    property string scheme: "system"
    readonly property bool dark: scheme === "dark" || (scheme !== "light" && Application.styleHints.colorScheme === Qt.ColorScheme.Dark)

    // Colours (spec §4.1).
    readonly property color bg: dark ? "#1B1A18" : "#F4F1EA"
    readonly property color surface: dark ? "#232220" : "#FBFAF6"
    readonly property color panel2: dark ? "#2B2A27" : "#EEEAE1"
    readonly property color sheet: dark ? "#2C2B28" : "#FFFFFF"
    readonly property color desk: dark ? "#141311" : "#E9E4D9"
    readonly property color ink: dark ? "#EDE9E0" : "#1D1C1A"
    readonly property color ink2: dark ? "#ADA79B" : "#5A564E"
    readonly property color rule: dark ? "#3B3934" : "#DDD7CB"
    readonly property color accent: dark ? "#A9BDF2" : "#2B4C9B"
    readonly property color accentSoft: dark ? "#2B3350" : "#E2E7F3"
    readonly property color textOnAccent: dark ? "#14182A" : "#FFFFFF"
    readonly property color highlight: dark ? "#6A5B14" : "#F5E27A"
    readonly property color ok: dark ? "#8FD19E" : "#2E6B3A"
    readonly property color err: dark ? "#F0A08F" : "#A3332B"

    // Document pages render on white paper in both themes (spec §4.1), so what is drawn on the page does not follow
    // the scheme: typed-text ink (PageCanvas.paperInk, the index's M0 deferral; app/src/pagecanvas.cpp's kPaperInk
    // holds the same value until the canvas takes it from here), find hits and text selection.
    readonly property color paper: "#FFFFFF"
    readonly property color paperInk: "#1D1C1A"
    readonly property color pageHighlight: "#F5E27A"
    readonly property color pageSelection: "#E2E7F3"
    // The Appearance tiles preview each scheme's window background, whatever the current scheme.
    readonly property color previewLight: "#F4F1EA"
    readonly property color previewDark: "#1B1A18"
    // Card-thumbnail shadow (the approved design's 0 8px 16px -10px rgba(40,30,10,.5)) and the modal scrim (spec
    // §4.1's backdrop, #1D1C1A at 35 %).
    readonly property color shadow: "#80281E0A"
    readonly property color scrim: "#591D1C1A"

    // Document ink colours: the format's palette (research note R3 §2.6; phase C's pl_render::pens::color_rgba). The
    // tool tray shows them as swatches (DRAW-02); they are not UI colours.
    readonly property var penPalette: [
        {
            id: "black",
            code: 0,
            name: qsTr("Black"),
            color: "#000000"
        },
        {
            id: "grey",
            code: 1,
            name: qsTr("Grey"),
            color: "#909090"
        },
        {
            id: "white",
            code: 2,
            name: qsTr("White"),
            color: "#FFFFFF"
        },
        {
            id: "blue",
            code: 6,
            name: qsTr("Blue"),
            color: "#4E69C9"
        },
        {
            id: "red",
            code: 7,
            name: qsTr("Red"),
            color: "#B33E39"
        },
        {
            id: "green",
            code: 10,
            name: qsTr("Green"),
            color: "#A1D87D"
        },
        {
            id: "cyan",
            code: 11,
            name: qsTr("Cyan"),
            color: "#8BD0E5"
        },
        {
            id: "magenta",
            code: 12,
            name: qsTr("Magenta"),
            color: "#B782CD"
        },
        {
            id: "yellow",
            code: 13,
            name: qsTr("Yellow"),
            color: "#F7E851"
        }
    ]
    readonly property var highlighterPalette: [
        {
            id: "hl-yellow",
            code: 3,
            name: qsTr("Highlighter yellow"),
            color: "#FBF719"
        },
        {
            id: "hl-green",
            code: 4,
            name: qsTr("Highlighter green"),
            color: "#00FF00"
        },
        {
            id: "hl-pink",
            code: 5,
            name: qsTr("Highlighter pink"),
            color: "#FFC0CB"
        }
    ]

    // Typography (spec §4.1). Both families are the bundled upstream STATIC files (E1, decision #26): Plex Sans
    // Regular (400) and SemiBold (600) for the UI weights, Text (450), Medium (500) and Bold (700) with italics for
    // typed text, Source Serif 4 Regular and Bold (Text optical size) with italics plus Semibold (600) for `serif(px)`.
    // Font values name their weight and Qt matches the file of exactly that weight (no variable axes). Typed text on
    // pages uses spec §8.9's weights mapped to the nearest upstream static instance (440 → 450, 540 → 500,
    // 680 → 700, decision #26), requested the same way in C++ by Task E12.
    readonly property string fontSans: "IBM Plex Sans"
    readonly property string fontSerif: "Source Serif 4"

    function uiFont(px: int, weight: int): font {
        return Qt.font({
            family: fontSans,
            pixelSize: px,
            weight: weight
        });
    }

    function serif(px: int): font {
        return Qt.font({
            family: fontSerif,
            pixelSize: px,
            weight: 600
        });
    }

    readonly property font body: uiFont(14, 400)
    readonly property font bodyMedium: uiFont(14, 500)
    readonly property font bodyStrong: uiFont(14, 600)
    readonly property font small: uiFont(12, 400)
    readonly property font smallMedium: uiFont(12, 500)
    readonly property font smallStrong: uiFont(12, 600)
    readonly property font railLabel: uiFont(11, 400)
    readonly property font railLabelActive: uiFont(11, 600)
    readonly property font keyCap: uiFont(11, 500)
    readonly property font label: Qt.font({
        family: fontSans,
        pixelSize: 11,
        weight: 600,
        capitalization: Font.AllUppercase,
        letterSpacing: 0.88
    })
    readonly property font badge: Qt.font({
        family: fontSans,
        pixelSize: 10,
        weight: 600,
        capitalization: Font.AllUppercase,
        letterSpacing: 0.6
    })
    readonly property font numeric: Qt.font({
        family: fontSans,
        pixelSize: 14,
        weight: 400,
        features: {
            "tnum": 1
        }
    })

    // Shape and size (spec §4.1, §4.3, §4.4, §4.7).
    // The check box's and the key cap's own radii (the values the plan gave PlCheckBox and KeyCap).
    readonly property int radiusCheck: 4
    readonly property int radiusKey: 6
    readonly property int radiusSmall: 8
    readonly property int radiusControl: 10
    readonly property int radiusRail: 12
    readonly property int radiusCard: 14
    readonly property int radiusPanel: 16
    readonly property int radiusPill: 999
    readonly property int controlHeight: 40
    readonly property int controlHeightLarge: 42
    readonly property int chipHeight: 34
    readonly property int focusWidth: 2
    readonly property int focusOffset: 2
    readonly property int iconSize: 18
    readonly property real disabledOpacity: 0.45
    readonly property int railWidth: 76
    readonly property int inspectorWidth: 300
    readonly property int trayWidth: 248
    readonly property int slimRailWidth: 68
    readonly property int edgeStripWidth: 14
    readonly property int cardMinWidth: 190
    readonly property int gridGap: 14
    readonly property int cardWell: 168
    readonly property int settingsColumnMin: 520
    // VIEW-14 (M1-OPEN-DECISIONS #15, decided: 840 × 640): the one minimum window size; Main.qml, EditorWindow.qml and
    // WindowManager::kMinimum* must equal it (E16 tests that).
    readonly property int minWindowWidth: 840
    readonly property int minWindowHeight: 640
    // Spec §4.1 responsiveness: below these widths the editor inspector starts collapsed and the tray starts slim.
    readonly property int inspectorCollapseBelow: 1100
    readonly property int trayRailBelow: 960

    // Motion (spec §4.1, SET-06): reduced motion (the system preference) turns every animation into none.
    property bool reducedMotion: Application.styleHints.accessibility.motionPreference === Qt.MotionPreference.ReducedMotion
    readonly property int panelMs: reducedMotion ? 0 : 160
    readonly property int listMs: reducedMotion ? 0 : 120
    readonly property int fadeMs: reducedMotion ? 0 : 120
    readonly property int spinMs: 900
    readonly property int toastMs: 4000
}
