// SPDX-License-Identifier: AGPL-3.0-or-later
import QtQuick
import QtTest
import Paperline.Style

// WCAG AA over every text/background pair the screens use, in both schemes (spec §4.11, §15.1; Task E2). "text"
// pairs need 4.5:1; "ui" pairs (focus ring, selection outline, status dots, checkbox borders) need 3:1 (WCAG 1.4.11).
// Disabled controls are exempt (WCAG 1.4.3, inactive components). A screen that puts text on a new background adds
// the pair here in the same commit.
TestCase {
    name: "Contrast"

    readonly property var pairs: [["ink", "bg", "text"], ["ink", "surface", "text"], ["ink", "panel2", "text"], ["ink", "sheet", "text"], ["ink", "desk", "text"], ["ink", "accentSoft", "text"], ["ink", "highlight", "text"], ["ink2", "bg", "text"], ["ink2", "surface", "text"], ["ink2", "panel2", "text"], ["ink2", "sheet", "text"], ["ink2", "desk", "text"], ["ink2", "accentSoft", "text"], ["accent", "bg", "text"], ["accent", "surface", "text"], ["accent", "panel2", "text"], ["accent", "sheet", "text"], ["accent", "accentSoft", "text"], ["textOnAccent", "accent", "text"], ["bg", "ink", "text"], ["bg", "ink2", "text"], ["err", "bg", "text"], ["err", "surface", "text"], ["err", "panel2", "text"], ["err", "sheet", "text"], ["ok", "bg", "text"], ["ok", "surface", "text"], ["ok", "panel2", "text"], ["ok", "sheet", "text"], ["paperInk", "paper", "text"], ["paperInk", "pageHighlight", "text"], ["paperInk", "pageSelection", "text"], ["accent", "bg", "ui"], ["accent", "surface", "ui"], ["accent", "panel2", "ui"], ["accent", "sheet", "ui"], ["ink2", "bg", "ui"], ["ok", "panel2", "ui"], ["err", "panel2", "ui"]]

    function channel(c) {
        return c <= 0.04045 ? c / 12.92 : Math.pow((c + 0.055) / 1.055, 2.4);
    }

    function luminance(color) {
        return 0.2126 * channel(color.r) + 0.7152 * channel(color.g) + 0.0722 * channel(color.b);
    }

    function ratio(a, b) {
        const la = luminance(a), lb = luminance(b);
        return (Math.max(la, lb) + 0.05) / (Math.min(la, lb) + 0.05);
    }

    function check(scheme) {
        Theme.scheme = scheme;
        for (const pair of pairs) {
            const r = ratio(Theme[pair[0]], Theme[pair[1]]);
            verify(r >= (pair[2] === "text" ? 4.5 : 3.0), scheme + ": " + pair[0] + " on " + pair[1] + " is " + r.toFixed(2) + ":1");
        }
    }

    function cleanup() {
        Theme.scheme = "system";
    }

    function test_light_scheme_meets_wcag_aa() {
        check("light");
    }

    function test_dark_scheme_meets_wcag_aa() {
        check("dark");
    }

    function test_why_the_page_has_its_own_highlight() {
        // The page stays white in both schemes (spec §4.1); the dark chrome highlight would leave page text at about
        // 2.5:1, so the canvas uses pageHighlight (OD-E2-2).
        Theme.scheme = "dark";
        verify(ratio(Theme.paperInk, Theme.highlight) < 4.5);
        verify(ratio(Theme.paperInk, Theme.pageHighlight) >= 4.5);
    }
}
