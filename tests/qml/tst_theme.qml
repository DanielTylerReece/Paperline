// SPDX-License-Identifier: AGPL-3.0-or-later
import QtQuick
import QtTest
import Paperline.Style

// Theme tokens, page constants, fonts and motion (spec §4.1, §8.9; Task E2).
TestCase {
    id: testCase
    name: "Theme"

    readonly property var light: ({
            bg: "#F4F1EA",
            surface: "#FBFAF6",
            panel2: "#EEEAE1",
            sheet: "#FFFFFF",
            desk: "#E9E4D9",
            ink: "#1D1C1A",
            ink2: "#5A564E",
            rule: "#DDD7CB",
            accent: "#2B4C9B",
            accentSoft: "#E2E7F3",
            textOnAccent: "#FFFFFF",
            highlight: "#F5E27A",
            ok: "#2E6B3A",
            err: "#A3332B"
        })
    readonly property var dark: ({
            bg: "#1B1A18",
            surface: "#232220",
            panel2: "#2B2A27",
            sheet: "#2C2B28",
            desk: "#141311",
            ink: "#EDE9E0",
            ink2: "#ADA79B",
            rule: "#3B3934",
            accent: "#A9BDF2",
            accentSoft: "#2B3350",
            textOnAccent: "#14182A",
            highlight: "#6A5B14",
            ok: "#8FD19E",
            err: "#F0A08F"
        })

    TextMetrics {
        id: metrics
        text: "Paperline keeps typed text on the tablet's lines 0123456789"
    }

    // Reads which bundled static file Qt resolved for a font (fontInfo is QFontInfo).
    Text {
        id: probe
        visible: false
        text: "Paperline"
    }

    function cleanup() {
        Theme.scheme = "system";
        Theme.reducedMotion = Qt.binding(() => Application.styleHints.accessibility.motionPreference === Qt.MotionPreference.ReducedMotion);
    }

    function compareTokens(expected, scheme) {
        Theme.scheme = scheme;
        for (const name in expected)
            compare(Theme[name], Qt.color(expected[name]), scheme + " " + name);
    }

    function test_light_tokens_are_the_spec_values() {
        compareTokens(testCase.light, "light");
        compare(Theme.dark, false);
    }

    function test_dark_tokens_are_the_spec_values() {
        compareTokens(testCase.dark, "dark");
        compare(Theme.dark, true);
    }

    function test_page_constants_do_not_follow_the_scheme() {
        for (const scheme of ["light", "dark"]) {
            Theme.scheme = scheme;
            compare(Theme.paper, Qt.color("#FFFFFF"), scheme);
            compare(Theme.paperInk, Qt.color("#1D1C1A"), scheme);
            compare(Theme.pageHighlight, Qt.color("#F5E27A"), scheme);
            compare(Theme.pageSelection, Qt.color("#E2E7F3"), scheme);
            compare(Theme.previewLight, Qt.color("#F4F1EA"), scheme);
            compare(Theme.previewDark, Qt.color("#1B1A18"), scheme);
        }
    }

    function test_pen_palette_is_the_format_palette() {
        // Research note R3 §2.6 as phase C pins it (pl_render::pens::color_rgba).
        compare(Theme.penPalette.map(p => p.id), ["black", "grey", "white", "blue", "red", "green", "cyan", "magenta", "yellow"]);
        compare(Theme.penPalette.map(p => p.code), [0, 1, 2, 6, 7, 10, 11, 12, 13]);
        compare(Qt.color(Theme.penPalette[3].color), Qt.color("#4E69C9"));
        compare(Qt.color(Theme.penPalette[4].color), Qt.color("#B33E39"));
        compare(Theme.highlighterPalette.map(p => p.code), [3, 4, 5]);
        compare(Qt.color(Theme.highlighterPalette[0].color), Qt.color("#FBF719"));
    }

    function test_reduced_motion_removes_durations() {
        Theme.reducedMotion = false;
        compare(Theme.panelMs, 160);
        compare(Theme.listMs, 120);
        compare(Theme.fadeMs, 120);
        Theme.reducedMotion = true;
        compare(Theme.panelMs, 0);
        compare(Theme.listMs, 0);
        compare(Theme.fadeMs, 0);
    }

    function test_reduced_motion_follows_the_system_hint() {
        compare(Theme.reducedMotion, Application.styleHints.accessibility.motionPreference === Qt.MotionPreference.ReducedMotion);
    }

    function test_ui_fonts_carry_their_weights() {
        compare(Theme.body.family, "IBM Plex Sans");
        compare(Theme.body.pixelSize, 14);
        compare(Theme.body.weight, 400);
        compare(Theme.bodyMedium.weight, 500);
        compare(Theme.bodyStrong.weight, 600);
        compare(Theme.label.capitalization, Font.AllUppercase);
        compare(Theme.label.pixelSize, 11);
        compare(Theme.numeric.features["tnum"], 1);
        compare(Theme.serif(22).family, "Source Serif 4");
        compare(Theme.serif(22).weight, 600);
        compare(Theme.serif(22).pixelSize, 22);
    }

    function test_bundled_families_are_loaded() {
        verify(Qt.fontFamilies().indexOf("IBM Plex Sans") >= 0, "TestCore loads assets/fonts (CR-E2-2)");
        verify(Qt.fontFamilies().indexOf("Source Serif 4") >= 0, "TestCore loads assets/fonts (CR-E2-2)");
    }

    function advance(weight) {
        metrics.font = Qt.font({
            family: Theme.fontSans,
            pixelSize: 32,
            weight: weight
        });
        return metrics.advanceWidth;
    }

    function styleAt(weight) {
        probe.font = Qt.font({
            family: Theme.fontSans,
            pixelSize: 32,
            weight: weight
        });
        return probe.fontInfo.styleName;
    }

    function test_typed_text_weights_reach_the_static_files() {
        // Decision #26: spec §8.9's Plex 440 (body), 540 (Subheading 2) and 680 (inline bold) are mapped to the nearest
        // upstream static file: Text (450), Medium (500) and Bold (700). Each weight must resolve to its own file, and
        // Plex widens with weight, so strictly wider advances prove three distinct files. Task E12 requests the same
        // weights in C++ with QFont::setWeight.
        compare(styleAt(450), "Text");
        compare(styleAt(500), "Medium");
        compare(styleAt(700), "Bold");
        const w450 = advance(450), w500 = advance(500), w700 = advance(700);
        verify(w500 > w450, "500 " + w500 + " > 450 " + w450);
        verify(w700 > w500, "700 " + w700 + " > 500 " + w500);
    }

    function test_ui_weights_resolve_to_bundled_faces() {
        // Spec §4.1's UI weights each have their own bundled static file (decision #26): Plex Regular 400, Medium 500
        // and SemiBold 600, and Source Serif 4 Semibold 600 for Theme.serif, never a nearest-face guess. The style
        // names are the verified fc-scan styles of the pinned files (E1 Step 8).
        compare(styleAt(400), "Regular");
        compare(styleAt(500), "Medium");
        compare(styleAt(600), "SemiBold");
        verify(advance(600) > advance(500), "SemiBold is its own, wider file");
        probe.font = Theme.serif(22);
        compare(probe.fontInfo.family, "Source Serif 4");
        compare(probe.fontInfo.styleName, "Semibold");
        const serifAt = weight => {
            probe.font = Qt.font({
                family: Theme.fontSerif,
                pixelSize: 22,
                weight: weight
            });
            return probe.fontInfo.styleName;
        };
        compare(serifAt(600), "Semibold", "SourceSerif4-Semibold.ttf, not Regular or Bold");
        verify(serifAt(400) !== serifAt(600) && serifAt(700) !== serifAt(600), "600 is its own file");
    }

    function test_layout_constants() {
        compare(Theme.minWindowWidth, 840);
        compare(Theme.minWindowHeight, 640);
        compare(Theme.inspectorCollapseBelow, 1100);
        compare(Theme.trayRailBelow, 960);
        compare(Theme.railWidth, 76);
        compare(Theme.edgeStripWidth, 14);
        compare(Theme.radiusCheck, 4);
        compare(Theme.radiusKey, 6);
    }

    function benchmark_Theme_scheme_switch() {
        Theme.scheme = "dark";
        Theme.scheme = "light";
    }
}
