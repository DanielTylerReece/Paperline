// SPDX-License-Identifier: AGPL-3.0-or-later
#include "textlayout.h"

#include <QtCore/QElapsedTimer>
#include <QtCore/QHashFunctions>
#include <QtCore/QList>
#include <QtCore/QTextBoundaryFinder>
#include <QtGui/QFontMetricsF>
#include <QtGui/QTextCharFormat>
#include <QtGui/QTextOption>

#include <algorithm>
#include <array>
#include <cmath>
#include <iterator>
#include <optional>
#include <unordered_map>
#include <utility>

namespace {

// The fields in the order of the style table below, which the_cpp_tables_match_this_file reads row
// by row against Rust's STYLES: reordering them to save the 8 padding bytes of a 4-row constant
// table would break that check.
// NOLINTNEXTLINE(clang-analyzer-optin.performance.Padding)
struct StyleRow
{
    int code;
    const char *family;
    int weight;
    int boldWeight;
    float sizePx;
    float topMargin;
    float pitch;
};

// The style table of logic::textstyle (crates/pl-logic/src/logic/textstyle.rs); the Rust test
// the_cpp_tables_match_this_file reads the two blocks below and fails when they differ.
// clang-format off
// BEGIN STYLE TABLE: code, family, weight, bold weight, size, top margin, pitch (STYLES); INDENT,
// DEFAULT_WIDTH, MAX_WIDTH, MAX_COORD, MIN_WIDTH, MAX_PARAGRAPHS, MAX_LINES, MAX_RUNS; pl-render's
// vector::{STRIKE_CENTRE, STRIKE_HALF} (the export's strike bar, which the screen draws too).
constexpr StyleRow kStyles[4] = {
    {0, "Source Serif 4", 400, 700, 64.0F, 88.0F, 75.50F},
    {1, "Source Serif 4", 400, 700, 46.0F, 56.0F, 54.27F},
    {2, "IBM Plex Sans", 500, 700, 36.0F, 40.0F, 42.47F},
    {3, "IBM Plex Sans", 450, 700, 32.0F, 24.0F, 45.30F},
};
constexpr float kIndent = 48.0F;
constexpr float kDefaultWidth = 936.0F;
constexpr float kMaxWidth = 65536.0F;
constexpr float kMaxCoord = 1.0e6F;
constexpr float kMinWidth = 96.0F;
constexpr std::size_t kMaxParagraphs = 4096;
constexpr std::size_t kMaxLines = 16384;
constexpr std::size_t kMaxRuns = 65536;
constexpr float kStrikeCentre = 0.3F;
constexpr float kStrikeHalf = 0.025F;
// END STYLE TABLE
// BEGIN FACE TABLE: face_code by [style code 0-6][bold][italic], codes in FontFace order.
constexpr std::uint8_t kFaces[7][2][2] = {
    {{6, 8}, {7, 9}},
    {{6, 8}, {7, 9}},
    {{4, 5}, {1, 3}},
    {{0, 2}, {1, 3}},
    {{0, 2}, {1, 3}},
    {{0, 2}, {1, 3}},
    {{0, 2}, {1, 3}},
};
// END FACE TABLE
// clang-format on

constexpr int kBody = 3;
constexpr int kBullet = 4;
constexpr int kNumbered = 5;
constexpr int kCheckbox = 6;
// [I: list geometry is open, spec §20 Q13] A list marker starts this far left of its item's indent.
constexpr float kMarkerOffset = 36.0F;
// The faces of the markers: the Body regular face for "•" and "<n>.", Source Serif 4 regular for
// "☐"/"☑" (IBM Plex Sans has no U+2610/U+2611; Source Serif 4 has both, so screen and export draw
// the same glyph and no fallback font is involved). The checkbox marker is Body sized.
constexpr std::uint8_t kFacePlexRegular = 0;
constexpr std::uint8_t kFaceSerifRegular = 6;

int styleCode(std::uint8_t code)
{
    return code <= kCheckbox ? int(code) : kBody;
}

const StyleRow &styleRow(int code)
{
    return kStyles[code >= 0 && code <= 2 ? code : kBody];
}

// The face of style `code` (styleCode's range, 0-6; any other code is Body's), bold and italic.
std::uint8_t faceOf(int code, bool bold, bool italic)
{
    const auto row = std::size_t(code >= 0 && code <= kCheckbox ? code : kBody);
    return kFaces[row][bold ? 1 : 0][italic ? 1 : 0];
}

QFont makeFont(const char *family, int weight, float sizePx, bool italic)
{
    QFont f;
    f.setFamily(QString::fromLatin1(family));
    f.setPixelSize(int(sizePx));
    f.setHintingPreference(QFont::PreferNoHinting);
    f.setWeight(QFont::Weight(weight));
    f.setItalic(italic);
    return f;
}

QFont markerFont(int code)
{
    if (code == kCheckbox) {
        return makeFont(kStyles[0].family, kStyles[0].weight, kStyles[kBody].sizePx, false);
    }
    return TextLayoutEngine::font(kBody, false, false);
}

// The character a tab is laid out as: no bundled face maps U+E000 (nor U+0009), so both draw the
// face's own .notdef glyph with its advance, as pl-render does for a tab. Qt is kept from falling
// back to another font for it (build()). U+E000 (line-break class XX, so AL) loses the break
// opportunity after a tab (BA) that the tablet has: G23, drawing a tab as whitespace in pl-render
// and here together, restores it.
constexpr char16_t kNotdef = 0xE000;

// Stretch classes (review R3-M2): logic::textstyle's SCRIPTS and class numbers, pinned by its test
// the_cpp_tables_match_this_file (its doc says what they are). A block lays out at most kMaxRuns
// stretches, counted exactly as Rust's fit() counts them, so Rust's cut is never cut again here.
// BEGIN SCRIPT TABLE
constexpr std::uint32_t kNeutral = 0;
// Rust's DIGIT, pinned with the rest though no C++ code reads it.
[[maybe_unused]] constexpr std::uint32_t kDigit = 1;
constexpr std::uint32_t kTab = 2;
constexpr std::uint32_t kLatin = 3;
constexpr std::uint32_t kLastCovered = 5;
constexpr std::uint32_t kEach = 16777216;
struct ScriptRange
{
    char32_t first;
    char32_t last;
    std::uint32_t kind;
};
// clang-format off
constexpr ScriptRange kScripts[] = {
    {0x0000, 0x002F, 0}, // neutral
    {0x0030, 0x0039, 1}, // digit
    {0x003A, 0x0040, 0}, // neutral
    {0x0041, 0x005A, 3}, // Latin
    {0x005B, 0x0060, 0}, // neutral
    {0x0061, 0x007A, 3}, // Latin
    {0x007B, 0x007F, 0}, // neutral
    {0x0085, 0x0085, 0}, // neutral
    {0x00A0, 0x00A9, 0}, // neutral
    {0x00AA, 0x00AA, 3}, // Latin
    {0x00AB, 0x00B1, 0}, // neutral
    {0x00B2, 0x00B3, 1}, // digit
    {0x00B4, 0x00B8, 0}, // neutral
    {0x00B9, 0x00B9, 1}, // digit
    {0x00BA, 0x00BA, 3}, // Latin
    {0x00BB, 0x00BF, 0}, // neutral
    {0x00C0, 0x00D6, 3}, // Latin
    {0x00D7, 0x00D7, 0}, // neutral
    {0x00D8, 0x00F6, 3}, // Latin
    {0x00F7, 0x00F7, 0}, // neutral
    {0x00F8, 0x012B, 3}, // Latin
    {0x012E, 0x0131, 3}, // Latin
    {0x0134, 0x0165, 3}, // Latin
    {0x0168, 0x017F, 3}, // Latin
    {0x018F, 0x018F, 3}, // Latin
    {0x0192, 0x0192, 3}, // Latin
    {0x01A0, 0x01A1, 3}, // Latin
    {0x01AF, 0x01B0, 3}, // Latin
    {0x01CD, 0x01DC, 3}, // Latin
    {0x0218, 0x021B, 3}, // Latin
    {0x0237, 0x0237, 3}, // Latin
    {0x0259, 0x0259, 3}, // Latin
    {0x02BB, 0x02BC, 0}, // neutral
    {0x02C6, 0x02C7, 0}, // neutral
    {0x02D8, 0x02DD, 0}, // neutral
    {0x0300, 0x0304, 0}, // neutral
    {0x0306, 0x030C, 0}, // neutral
    {0x031B, 0x031B, 0}, // neutral
    {0x0323, 0x0323, 0}, // neutral
    {0x0326, 0x0328, 0}, // neutral
    {0x032E, 0x032E, 0}, // neutral
    {0x0331, 0x0331, 0}, // neutral
    {0x037E, 0x037E, 0}, // neutral
    {0x0384, 0x0384, 4}, // Greek
    {0x0385, 0x0385, 0}, // neutral
    {0x0386, 0x0386, 4}, // Greek
    {0x0387, 0x0387, 0}, // neutral
    {0x0388, 0x038A, 4}, // Greek
    {0x038C, 0x038C, 4}, // Greek
    {0x038E, 0x03A1, 4}, // Greek
    {0x03A3, 0x03CE, 4}, // Greek
    {0x0400, 0x045F, 5}, // Cyrillic
    {0x0462, 0x0463, 5}, // Cyrillic
    {0x0472, 0x0475, 5}, // Cyrillic
    {0x0490, 0x0493, 5}, // Cyrillic
    {0x0496, 0x049B, 5}, // Cyrillic
    {0x04A0, 0x04A3, 5}, // Cyrillic
    {0x04AA, 0x04AB, 5}, // Cyrillic
    {0x04AE, 0x04B3, 5}, // Cyrillic
    {0x04B6, 0x04B7, 5}, // Cyrillic
    {0x04BA, 0x04BB, 5}, // Cyrillic
    {0x04C0, 0x04C2, 5}, // Cyrillic
    {0x04CF, 0x04D1, 5}, // Cyrillic
    {0x04D4, 0x04D9, 5}, // Cyrillic
    {0x04E2, 0x04E3, 5}, // Cyrillic
    {0x04E6, 0x04E9, 5}, // Cyrillic
    {0x04EE, 0x04EF, 5}, // Cyrillic
    {0x04F2, 0x04F3, 5}, // Cyrillic
    {0x0530, 0x058F, 6}, // Armenian
    {0x0590, 0x05FF, 7}, // Hebrew
    {0x0600, 0x0605, 9}, // Arabic number
    {0x0606, 0x065F, 8}, // Arabic
    {0x0660, 0x0669, 9}, // Arabic number
    {0x066A, 0x066A, 8}, // Arabic
    {0x066B, 0x066C, 9}, // Arabic number
    {0x066D, 0x06DC, 8}, // Arabic
    {0x06DD, 0x06DD, 9}, // Arabic number
    {0x06DE, 0x06EF, 8}, // Arabic
    {0x06F0, 0x06F9, 9}, // Arabic number
    {0x06FA, 0x06FF, 8}, // Arabic
    {0x0700, 0x074F, 10}, // Syriac
    {0x0750, 0x077F, 8}, // Arabic
    {0x0780, 0x07BF, 11}, // Thaana
    {0x07C0, 0x07FF, 12}, // NKo
    {0x0800, 0x083F, 13}, // Samaritan
    {0x0840, 0x085F, 14}, // Mandaic
    {0x0860, 0x086F, 10}, // Syriac
    {0x0870, 0x088F, 8}, // Arabic
    {0x0890, 0x0891, 9}, // Arabic number
    {0x0892, 0x08E1, 8}, // Arabic
    {0x08E2, 0x08E2, 9}, // Arabic number
    {0x08E3, 0x08FF, 8}, // Arabic
    {0x0900, 0x097F, 15}, // Devanagari
    {0x0980, 0x09FF, 16}, // Bengali
    {0x0A00, 0x0A7F, 17}, // Gurmukhi
    {0x0A80, 0x0AFF, 18}, // Gujarati
    {0x0B00, 0x0B7F, 19}, // Oriya
    {0x0B80, 0x0BFF, 20}, // Tamil
    {0x0C00, 0x0C7F, 21}, // Telugu
    {0x0C80, 0x0CFF, 22}, // Kannada
    {0x0D00, 0x0D7F, 23}, // Malayalam
    {0x0D80, 0x0DFF, 24}, // Sinhala
    {0x0E00, 0x0E7F, 25}, // Thai
    {0x0E80, 0x0EFF, 26}, // Lao
    {0x0F00, 0x0FFF, 27}, // Tibetan
    {0x1000, 0x109F, 28}, // Myanmar
    {0x10A0, 0x10FF, 29}, // Georgian
    {0x1100, 0x11FF, 30}, // Hangul
    {0x1200, 0x139F, 31}, // Ethiopic
    {0x13A0, 0x13FF, 32}, // Cherokee
    {0x1400, 0x167F, 33}, // Canadian syllabics
    {0x1780, 0x17FF, 34}, // Khmer
    {0x1800, 0x18AF, 35}, // Mongolian
    {0x1E0C, 0x1E0D, 3}, // Latin
    {0x1E24, 0x1E25, 3}, // Latin
    {0x1E36, 0x1E37, 3}, // Latin
    {0x1E42, 0x1E47, 3}, // Latin
    {0x1E62, 0x1E63, 3}, // Latin
    {0x1E6C, 0x1E6D, 3}, // Latin
    {0x1E80, 0x1E85, 3}, // Latin
    {0x1E92, 0x1E93, 3}, // Latin
    {0x1E9E, 0x1E9E, 3}, // Latin
    {0x1EA0, 0x1EF9, 3}, // Latin
    {0x1F00, 0x1FFF, 36}, // Greek extended
    {0x2002, 0x2007, 0}, // neutral
    {0x2009, 0x200B, 0}, // neutral
    {0x2010, 0x2015, 0}, // neutral
    {0x2018, 0x201A, 0}, // neutral
    {0x201C, 0x201E, 0}, // neutral
    {0x2020, 0x2022, 0}, // neutral
    {0x2026, 0x2026, 0}, // neutral
    {0x2028, 0x2029, 0}, // neutral
    {0x202F, 0x2030, 0}, // neutral
    {0x2032, 0x2033, 0}, // neutral
    {0x2039, 0x203A, 0}, // neutral
    {0x203C, 0x203C, 0}, // neutral
    {0x2044, 0x2044, 0}, // neutral
    {0x2047, 0x2049, 0}, // neutral
    {0x2070, 0x2070, 1}, // digit
    {0x2074, 0x2079, 1}, // digit
    {0x2080, 0x2089, 1}, // digit
    {0x20A1, 0x20A1, 0}, // neutral
    {0x20A4, 0x20A4, 0}, // neutral
    {0x20A6, 0x20A6, 0}, // neutral
    {0x20A9, 0x20A9, 0}, // neutral
    {0x20AB, 0x20AC, 0}, // neutral
    {0x20AE, 0x20AE, 0}, // neutral
    {0x20B1, 0x20B2, 0}, // neutral
    {0x20B4, 0x20B5, 0}, // neutral
    {0x20B8, 0x20BA, 0}, // neutral
    {0x20BD, 0x20BD, 0}, // neutral
    {0x20BF, 0x20BF, 0}, // neutral
    {0x2113, 0x2113, 0}, // neutral
    {0x2116, 0x2116, 0}, // neutral
    {0x2122, 0x2122, 0}, // neutral
    {0x2126, 0x2126, 4}, // Greek
    {0x212E, 0x212E, 0}, // neutral
    {0x2153, 0x2154, 0}, // neutral
    {0x215B, 0x215E, 0}, // neutral
    {0x2190, 0x2193, 0}, // neutral
    {0x2196, 0x2199, 0}, // neutral
    {0x2202, 0x2202, 0}, // neutral
    {0x2206, 0x2206, 0}, // neutral
    {0x220F, 0x220F, 0}, // neutral
    {0x2211, 0x2212, 0}, // neutral
    {0x2215, 0x2215, 0}, // neutral
    {0x2219, 0x221A, 0}, // neutral
    {0x221E, 0x221E, 0}, // neutral
    {0x222B, 0x222B, 0}, // neutral
    {0x2248, 0x2248, 0}, // neutral
    {0x2260, 0x2260, 0}, // neutral
    {0x2264, 0x2265, 0}, // neutral
    {0x25CA, 0x25CA, 0}, // neutral
    {0x2713, 0x2713, 0}, // neutral
    {0x2E3A, 0x2E3B, 0}, // neutral
    {0x2E80, 0x2FDF, 37}, // Han radicals
    {0x3000, 0x303F, 38}, // CJK symbols
    {0x3040, 0x309F, 39}, // Hiragana
    {0x30A0, 0x30FF, 40}, // Katakana
    {0x3100, 0x312F, 41}, // Bopomofo
    {0x3130, 0x318F, 30}, // Hangul
    {0x31A0, 0x31BF, 41}, // Bopomofo
    {0x31F0, 0x31FF, 40}, // Katakana
    {0x3400, 0x4DBF, 42}, // Han extension A
    {0x4E00, 0x9FFF, 43}, // Han
    {0xA000, 0xA4CF, 44}, // Yi
    {0xA960, 0xA97F, 30}, // Hangul
    {0xAC00, 0xD7FF, 30}, // Hangul
    {0xF900, 0xFAFF, 45}, // Han compatibility
    {0xFB01, 0xFB02, 3}, // Latin
    {0xFB1D, 0xFB4F, 7}, // Hebrew
    {0xFB50, 0xFDFF, 8}, // Arabic
    {0xFE70, 0xFEFE, 8}, // Arabic
};
// clang-format on
// END SCRIPT TABLE

std::uint32_t classOf(char32_t c)
{
    if (c == U'\t' || c == char32_t(kNotdef)) {
        return kTab;
    }
    const auto *end = std::end(kScripts);
    const auto *row = std::partition_point(
        std::begin(kScripts), end, [c](const ScriptRange &r) { return r.last < c; });
    return row != end && row->first <= c ? row->kind : kEach | std::uint32_t(c);
}

// Whether `c` opens a new stretch after the run's `current` class, which it moves on (Rust's
// opens(): a neutral joins a neutral stretch or one of letters the faces map; such a letter takes
// over a neutral stretch; a class of its own opens one every time, G38; any other change of class
// opens a stretch).
bool opens(std::optional<std::uint32_t> &current, char32_t c)
{
    const std::uint32_t cls = classOf(c);
    const auto covered = [](std::uint32_t k) { return k >= kLatin && k <= kLastCovered; };
    if (current && *current == cls && cls < kEach) {
        return false;
    }
    if (current && cls == kNeutral && (*current == kNeutral || covered(*current))) {
        return false;
    }
    const bool takeOver = current && *current == kNeutral && covered(cls);
    current = cls;
    return !takeOver;
}

// The code point at UTF-16 index `i` of `s` (a surrogate pair read whole), below `end`.
char32_t codePointAt(const QString &s, int i, int end)
{
    const QChar c = s.at(i);
    if (c.isHighSurrogate() && i + 1 < end && s.at(i + 1).isLowSurrogate()) {
        return QChar::surrogateToUcs4(c, s.at(i + 1));
    }
    return c.unicode();
}

// The longest stretch without a line-break opportunity laid out word by word. Qt's
// WrapAtWordBoundaryOrAnywhere scans to the end of a word for every line it breaks inside it, so a
// hostile 131,072-character word took 6.6 s on the GUI thread (measured); a paragraph holding a
// longer stretch wraps anywhere instead (as Qt does inside such a word anyway).
constexpr int kMaxWord = 1024;

// Whether UTF-16 unit `u` is Hangul that QTextLayout breaks as a letter (line-break class AL):
// syllables and jamo (classes H2, H3, JL, JV, JT) and compatibility jamo. QTextEngine asks for
// QUnicodeTools::HangulLineBreakTailoring (UAX #14 LB27's Korean customization: break at spaces);
// QTextBoundaryFinder does not. Whole blocks, so the check errs towards a longer word.
bool hangulLetter(char16_t u)
{
    return (u >= 0x1100 && u <= 0x11FF) || (u >= 0x3130 && u <= 0x318F)
        || (u >= 0xA960 && u <= 0xA97F) || (u >= 0xAC00 && u <= 0xD7FF);
}

// The longest stretch of `text` between two line-break opportunities as QTextLayout breaks it
// (UAX #14 with Qt's Korean tailoring), in UTF-16 units. A break QTextBoundaryFinder finds next to
// Hangul counts only after a space: Qt breaks Hangul as letters, so 262,144 syllables without a
// space were one word to its wrapping and none here, and took 7-11 s (G38).
int longestWord(const QString &text)
{
    QTextBoundaryFinder breaks(QTextBoundaryFinder::Line, text);
    int longest = 0;
    int last = 0;
    for (qsizetype at = breaks.toNextBoundary(); at != -1; at = breaks.toNextBoundary()) {
        if (at > 0 && at < text.size() && !text.at(at - 1).isSpace()
            && (hangulLetter(text.at(at - 1).unicode()) || hangulLetter(text.at(at).unicode()))) {
            continue;
        }
        longest = std::max(longest, int(at) - last);
        last = int(at);
    }
    return std::max(longest, int(text.size()) - last);
}

// Typed text as plain text, laid out as pl-render's export draws it (the reference, controller
// ruling on E12 review I3), one UTF-16 unit for one so every offset stays:
// - a tab is the face's .notdef glyph with that glyph's advance (no bundled face maps U+0009, and
//   pl-render draws what the face maps): laid out as kNotdef, without font fallback;
// - a soft hyphen is what the face maps U+00AD to: Source Serif 4 its hyphen glyph (the same glyph
//   as U+002D, drawn everywhere), IBM Plex Sans a zero-width empty glyph, laid out here as U+200B
//   (zero width, empty in Plex too, and never a hyphen at a line end);
// - line and paragraph separators and other control characters (which Qt would break a line at)
//   are spaces.
// crates/pl_bridge/src/canvas.rs pins pl-render's side (the_export_draws_tabs_and_soft_hyphens_as_
// the_screen_lays_them_out).
// `exported` receives the text export draws (review R2-M3): the same, except that tabs and soft
// hyphens stay the typed U+0009 and U+00AD, which pl-render draws exactly as their stand-ins here
// (canvas.rs pins it), so a PDF's text layer keeps the real characters.
QString plainText(const rust::String &s, bool serif, QString &exported)
{
    QString t = QString::fromUtf8(s.data(), qsizetype(s.size()));
    exported = t;
    for (qsizetype i = 0; i < t.size(); ++i) {
        const char16_t u = t.at(i).unicode();
        if (u == u'\t') {
            t[i] = QChar(kNotdef);
        } else if (u < 0x20 || u == 0x7F || u == 0x85 || u == 0x2028 || u == 0x2029) {
            t[i] = QLatin1Char(' ');
            exported[i] = QLatin1Char(' ');
        } else if (u == 0xAD) {
            t[i] = serif ? QChar(u'-') : QChar(u'\u200B');
        }
    }
    return t;
}

rust::String toRust(QStringView s)
{
    return rust::String::lossy(
        reinterpret_cast<const char16_t *>(s.utf16()), std::size_t(s.size()));
}

float finiteOr(float v, float fallback)
{
    return std::isfinite(v) ? v : fallback;
}

// The line holding UTF-16 position `pos`: the last line starting at or before it (a binary search,
// so an anchor costs O(log lines)); the last laid-out line for text past it; invalid without lines.
QTextLine lineAt(const QTextLayout &layout, int pos)
{
    int lo = 0;
    int hi = layout.lineCount() - 1;
    if (hi < 0) {
        return {};
    }
    while (lo < hi) {
        const int mid = lo + (hi - lo + 1) / 2;
        if (layout.lineAt(mid).textStart() <= pos) {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    return layout.lineAt(lo);
}

} // namespace

struct TextLayoutEngine::Paragraph
{
    struct Run
    {
        int start = 0; // UTF-16 units
        int length = 0;
        bool bold = false;
        bool italic = false;
        bool operator==(const Run &) const = default;
    };

    // What the layout depends on (the cache key and its exact check).
    int style = kBody;
    std::uint8_t level = 0;
    bool checked = false;
    float width = kDefaultWidth;
    QString text;
    std::vector<Run> runs;
    std::size_t hash = 0;

    // The text export draws: `text` with the typed tabs and soft hyphens (not part of the key).
    QString exported;

    // The UTF-16 start of each character plus the end; empty when every character is one unit.
    std::vector<int> charStart;
    float indent = 0.0F;
    int lineCount = 1; // lines it takes (an empty paragraph takes one)
    int linesMade = 0; // lines Qt laid out (counted against kMaxLines)
    bool complete = true; // every character laid out (false past kMaxLines)
    bool formatted = true; // every character within the stretch budget (false past kMaxRuns)
    int stretches = 0; // the stretches it costs (counted against kMaxRuns)
    float top = 0.0F; // the first line's top, page units

    bool sameLayout(const Paragraph &o) const
    {
        return style == o.style && level == o.level && checked == o.checked && width == o.width
            && runs == o.runs && text == o.text;
    }
    bool struck() const
    {
        return style == kCheckbox && checked;
    }
    int charOf(int utf16) const
    {
        if (charStart.empty()) {
            return utf16;
        }
        const auto it = std::upper_bound(charStart.begin(), charStart.end(), utf16);
        return int(it - charStart.begin()) - 1;
    }
    int utf16Of(std::int64_t ch) const
    {
        if (charStart.empty()) {
            return int(std::clamp<std::int64_t>(ch, 0, text.size()));
        }
        return charStart[std::size_t(
            std::clamp<std::int64_t>(ch, 0, qsizetype(charStart.size()) - 1))];
    }
};

namespace {

using Paragraph = TextLayoutEngine::Paragraph;

Paragraph describe(const paperline::bridge::ParagraphDesc &desc, float width)
{
    Paragraph p;
    p.style = styleCode(desc.style);
    p.level = desc.level;
    p.checked = p.style == kCheckbox && desc.checked;
    p.width = width;
    const bool serif = p.style <= 1;
    for (const paperline::bridge::RunDesc &run : desc.runs) {
        QString exported;
        const QString t = plainText(run.text, serif, exported);
        if (t.isEmpty()) {
            continue;
        }
        p.runs.push_back({int(p.text.size()), int(t.size()), run.bold, run.italic});
        p.text += t;
        p.exported += exported;
    }
    bool surrogates = false;
    for (const QChar c : std::as_const(p.text)) {
        surrogates = surrogates || c.isSurrogate();
    }
    if (surrogates) {
        p.charStart.reserve(std::size_t(p.text.size()) + 1);
        for (int i = 0; i < p.text.size(); ++i) {
            p.charStart.push_back(i);
            if (p.text.at(i).isHighSurrogate() && i + 1 < p.text.size()
                && p.text.at(i + 1).isLowSurrogate()) {
                ++i;
            }
        }
        p.charStart.push_back(int(p.text.size()));
    }
    // A list item at `level` is indented 48 × (level + 1), keeping at least one indent of width.
    if (p.style >= kBullet) {
        p.indent = std::min(kIndent * (float(p.level) + 1.0F), std::max(0.0F, width - kIndent));
    }
    std::size_t h = qHashMulti(0, p.style, p.level, p.checked, p.width, p.text);
    for (const auto &r : p.runs) {
        h = qHashMulti(h, r.start, r.length, r.bold, r.italic);
    }
    p.hash = h;
    return p;
}

// Lays out `p` in at most `maxLines` lines (the rest of its text is left out: `p.complete` false)
// and at most `stretchesLeft` stretches (the text past them is dropped, not laid out: `p.formatted`
// false; logic::textstyle::MAX_RUNS already holds a block from Rust to the limit).
std::unique_ptr<QTextLayout> build(Paragraph &p, std::size_t maxLines, std::size_t &stretchesLeft)
{
    // One format per face and its no-fallback twin, built once and copied into every range, so a
    // range shares its format's data instead of holding a QTextFormatPrivate of its own (review
    // R2-I1). Each maximal stretch of kNotdef (tabs) gets the twin, whose font never falls back, so
    // Qt draws the face's .notdef as pl-render does; the rest keeps Qt's fallback (§8.9).
    std::array<std::optional<QTextCharFormat>, 8> shared;
    const auto format = [&](bool bold, bool italic, bool notdef) -> const QTextCharFormat & {
        std::optional<QTextCharFormat> &slot
            = shared.at(std::size_t((bold ? 4U : 0U) | (italic ? 2U : 0U) | (notdef ? 1U : 0U)));
        if (!slot) {
            QFont font = TextLayoutEngine::font(p.style, bold, italic);
            if (notdef) {
                font.setStyleStrategy(QFont::NoFontMerging);
            }
            slot.emplace();
            slot->setFont(font);
        }
        return *slot;
    };
    QList<QTextLayout::FormatRange> formats;
    const auto addRange = [&](const Paragraph::Run &run, int from, int to) {
        if (to > from) {
            QTextLayout::FormatRange range;
            range.start = from;
            range.length = to - from;
            range.format = format(run.bold, run.italic, p.text.at(from) == QChar(kNotdef));
            formats.append(range);
        }
    };
    p.formatted = true;
    p.stretches = 0;
    int laidOut = int(p.text.size()); // where the stretch budget ran out, if it did
    for (const auto &run : p.runs) {
        const int end = run.start + run.length;
        // Stretches are counted over the typed text, as Rust counts them; format ranges change only
        // where tabs and other text meet (also a stretch edge).
        std::optional<std::uint32_t> current;
        int from = run.start;
        for (int i = run.start; i < end;) {
            const char32_t c = codePointAt(p.exported, i, end);
            if (opens(current, c)) {
                if (stretchesLeft == 0) {
                    p.formatted = false;
                    laidOut = i;
                    break;
                }
                --stretchesLeft;
                ++p.stretches;
            }
            if ((p.text.at(i) == QChar(kNotdef)) != (p.text.at(from) == QChar(kNotdef))) {
                addRange(run, from, i);
                from = i;
            }
            i += c > 0xFFFF ? 2 : 1;
        }
        addRange(run, from, p.formatted ? end : laidOut);
        if (!p.formatted) {
            break;
        }
    }
    // Past the stretch budget the rest of the paragraph is not laid out at all (as past the line
    // budget): only text from Rust beyond MAX_RUNS could reach it, and Rust never hands that over.
    auto layout = std::make_unique<QTextLayout>(
        p.formatted ? p.text : p.text.left(laidOut), TextLayoutEngine::font(p.style, false, false));
    layout->setFormats(formats);
    QTextOption option;
    option.setWrapMode(longestWord(layout->text()) > kMaxWord
            ? QTextOption::WrapAnywhere
            : QTextOption::WrapAtWordBoundaryOrAnywhere);
    // Unhinted, unrounded advances: the layout is in page units and only scaled for the screen,
    // and pl-render's export draws the fonts' design advances too.
    option.setUseDesignMetrics(true);
    // The paragraph's direction, resolved once as Qt resolves Qt::LayoutDirectionAuto (its first
    // strong character outside isolates). Left at Auto, every QTextLine::cursorToX scans the text
    // again, all of it when no such character exists (emoji, symbols, isolates): O(lines × text),
    // up to 61 s for one paragraph at the limits (G38). An empty paragraph keeps Auto.
    if (!layout->text().isEmpty()) {
        option.setTextDirection(layout->text().isRightToLeft() ? Qt::RightToLeft : Qt::LeftToRight);
    }
    layout->setTextOption(option);
    layout->setCacheEnabled(true);
    const qreal pitch = styleRow(p.style).pitch;
    const qreal lineWidth = std::max(qreal(p.width - p.indent), qreal(kIndent));
    int k = 0;
    p.complete = true;
    layout->beginLayout();
    for (;;) {
        if (std::size_t(k) >= maxLines) {
            // The line budget is spent: the rest of this paragraph is not laid out.
            const int n = layout->lineCount();
            p.complete = p.text.isEmpty()
                || (n > 0
                    && layout->lineAt(n - 1).textStart() + layout->lineAt(n - 1).textLength()
                        >= p.text.size());
            break;
        }
        QTextLine line = layout->createLine();
        if (!line.isValid()) {
            break;
        }
        line.setLineWidth(lineWidth);
        line.setPosition(QPointF(p.indent, qreal(k) * pitch));
        ++k;
    }
    layout->endLayout();
    p.complete = p.complete && p.formatted;
    p.linesMade = k;
    // An empty paragraph (a blank line) still takes one line.
    p.lineCount = std::max(k, 1);
    return layout;
}

} // namespace

TextLayoutEngine::TextLayoutEngine() = default;
TextLayoutEngine::~TextLayoutEngine() = default;

std::uint32_t TextLayoutEngine::stretchClass(char32_t c)
{
    return classOf(c);
}

QFont TextLayoutEngine::font(int code, bool bold, bool italic)
{
    const StyleRow &s = styleRow(code);
    return makeFont(s.family, bold ? s.boldWeight : s.weight, s.sizePx, italic);
}

void TextLayoutEngine::layout(const paperline::bridge::TextBlockDesc &block)
{
    std::vector<std::unique_ptr<QTextLayout>> oldLayouts = std::exchange(m_layouts, {});
    std::vector<Paragraph> oldParagraphs = std::exchange(m_paragraphs, {});
    m_markers.clear();
    m_lines.clear();
    m_anchors.clear();
    m_strikes.clear();
    m_truncated = false;
    std::unordered_multimap<std::size_t, std::size_t> cached;
    cached.reserve(oldParagraphs.size());
    for (std::size_t i = 0; i < oldParagraphs.size(); ++i) {
        cached.emplace(oldParagraphs[i].hash, i);
    }

    const float width = std::isfinite(block.width) && block.width > 0.0F
        ? std::clamp(block.width, kMinWidth, kMaxWidth)
        : kDefaultWidth;
    const float x = std::clamp(finiteOr(block.x, 0.0F), -kMaxCoord, kMaxCoord);
    const float y = std::clamp(finiteOr(block.y, 0.0F), -kMaxCoord, kMaxCoord);

    // Paragraphs: the first line of each sits at the running y plus its block top margin; the
    // paragraph advances y by lines × pitch. At most kMaxParagraphs paragraphs and kMaxLines lines
    // (logic::textstyle's bounds: GUI-thread work per page): past either, the rest is not laid out.
    const std::size_t paragraphs = std::min(block.paragraphs.size(), kMaxParagraphs);
    m_truncated = block.paragraphs.size() > paragraphs;
    m_layouts.reserve(paragraphs);
    m_paragraphs.reserve(paragraphs);
    std::size_t linesLeft = kMaxLines;
    std::size_t stretchesLeft = kMaxRuns;
    float running = y;
    for (std::size_t i = 0; i < paragraphs; ++i) {
        if (linesLeft == 0) {
            m_truncated = true;
            break;
        }
        Paragraph p = describe(block.paragraphs[i], width);
        std::unique_ptr<QTextLayout> layout;
        const auto [first, last] = cached.equal_range(p.hash);
        for (auto it = first; it != last; ++it) {
            const Paragraph &old = oldParagraphs[it->second];
            // A cached layout is reused whole: only a complete one that fits the line budget.
            if (oldLayouts[it->second] && old.complete && old.formatted
                && std::size_t(old.linesMade) <= linesLeft
                && std::size_t(old.stretches) <= stretchesLeft && old.sameLayout(p)) {
                layout = std::move(oldLayouts[it->second]);
                p.lineCount = old.lineCount;
                p.linesMade = old.linesMade;
                p.stretches = old.stretches;
                stretchesLeft -= std::size_t(old.stretches);
                break;
            }
        }
        if (layout) {
            ++m_hits;
        } else {
            layout = build(p, linesLeft, stretchesLeft);
            ++m_misses;
        }
        linesLeft -= std::min(linesLeft, std::size_t(p.linesMade));
        m_truncated = m_truncated || !p.complete || !p.formatted;
        const StyleRow &s = styleRow(p.style);
        p.top = running + s.topMargin;
        layout->setPosition(QPointF(x, p.top));
        running = p.top + float(p.lineCount) * s.pitch;
        const bool formatted = p.formatted;
        m_layouts.push_back(std::move(layout));
        m_paragraphs.push_back(std::move(p));
        if (!formatted) {
            // The stretch budget ran out inside this paragraph: no later paragraph is laid out (as
            // Rust's kept() stops; review R3-M1). Empty paragraphs after a budget spent exactly at
            // a paragraph's end still are: they cost no stretch, and Rust hands them over.
            break;
        }
    }

    // Lines: each list paragraph's marker, then one entry per run segment of each line. Numbering
    // counts consecutive numbered paragraphs of one level: a numbered item restarts the deeper
    // levels, a bullet or checkbox ends the lists at its level and deeper, any other paragraph ends
    // every list [I: spec §20 Q13].
    std::vector<int> counters;
    for (std::size_t i = 0; i < m_paragraphs.size(); ++i) {
        const Paragraph &p = m_paragraphs[i];
        const QTextLayout &layout = *m_layouts[i];
        const StyleRow &s = styleRow(p.style);
        const QPointF origin = layout.position();
        const std::uint32_t paragraph = std::uint32_t(i);
        if (p.style < kBullet) {
            counters.clear();
        } else {
            const std::size_t level = p.level;
            QString marker;
            if (p.style == kNumbered) {
                counters.resize(level + 1);
                ++counters[level];
                marker = QString::number(counters[level]) + QLatin1Char('.');
            } else {
                counters.resize(std::min(counters.size(), level));
                marker = p.style == kBullet ? QStringLiteral("•")
                    : p.checked             ? QStringLiteral("☑")
                                            : QStringLiteral("☐");
            }
            const QTextLine first = layout.lineCount() > 0 ? layout.lineAt(0) : QTextLine();
            const float baseline = first.isValid()
                ? float(origin.y() + first.y() + first.ascent())
                : p.top + float(QFontMetricsF(font(p.style, false, false)).ascent());
            auto markerLayout = std::make_unique<QTextLayout>(marker, markerFont(p.style));
            QTextOption option;
            option.setWrapMode(QTextOption::NoWrap);
            option.setUseDesignMetrics(true);
            markerLayout->setTextOption(option);
            markerLayout->setCacheEnabled(true);
            markerLayout->beginLayout();
            QTextLine line = markerLayout->createLine();
            qreal ascent = 0.0;
            if (line.isValid()) {
                line.setLineWidth(kMaxWidth);
                line.setPosition(QPointF(0.0, 0.0));
                ascent = line.ascent();
            }
            markerLayout->endLayout();
            const float markerX = float(origin.x()) + p.indent - kMarkerOffset;
            markerLayout->setPosition(QPointF(markerX, qreal(baseline) - ascent));
            paperline::bridge::TextLineDesc d;
            d.paragraph = paragraph;
            d.first_char = 0;
            d.char_count = 0;
            d.x = markerX;
            d.baseline_y = baseline;
            d.size_px = kStyles[kBody].sizePx;
            d.face = p.style == kCheckbox ? kFaceSerifRegular : kFacePlexRegular;
            d.text = toRust(marker);
            d.strike = false;
            m_lines.push_back(std::move(d));
            m_markers.push_back(std::move(markerLayout));
        }
        // Lines and runs are both in text order: one pass over each.
        std::size_t run = 0;
        for (int l = 0; l < layout.lineCount(); ++l) {
            const QTextLine line = layout.lineAt(l);
            const int lineStart = line.textStart();
            const int lineEnd = lineStart + line.textLength();
            const float baseline = float(origin.y() + line.y() + line.ascent());
            while (run < p.runs.size() && p.runs[run].start + p.runs[run].length <= lineStart) {
                ++run;
            }
            for (std::size_t r = run; r < p.runs.size() && p.runs[r].start < lineEnd; ++r) {
                const auto &seg = p.runs[r];
                const int a = std::max(seg.start, lineStart);
                const int b = std::min(seg.start + seg.length, lineEnd);
                if (a >= b) {
                    continue;
                }
                const qreal x0 = line.cursorToX(a);
                const qreal x1 = line.cursorToX(b);
                paperline::bridge::TextLineDesc d;
                d.paragraph = paragraph;
                d.first_char = std::uint32_t(p.charOf(a));
                d.char_count = std::uint32_t(p.charOf(b) - p.charOf(a));
                d.x = float(origin.x() + std::min(x0, x1));
                d.baseline_y = baseline;
                d.size_px = s.sizePx;
                d.face = faceOf(p.style, seg.bold, seg.italic);
                d.text = toRust(QStringView(p.exported).sliced(a, b - a));
                d.strike = p.struck();
                if (d.strike && x1 != x0) {
                    // pl-render's bar: STRIKE_CENTRE × size above the baseline, 2 × STRIKE_HALF
                    // × size thick, along the segment.
                    const qreal half = qreal(kStrikeHalf * s.sizePx);
                    const qreal mid = qreal(baseline) - qreal(kStrikeCentre * s.sizePx);
                    m_strikes.emplace_back(d.x, mid - half, std::abs(x1 - x0), 2.0 * half);
                }
                m_lines.push_back(std::move(d));
            }
        }
    }

    // Anchors: the top of the line holding the character; (origin_x, 0) for one the layout does not
    // have (logic::textstyle::ANCHOR_NOT_FOUND, or a request past the paragraphs).
    m_anchors.reserve(block.anchors.size());
    for (const paperline::bridge::AnchorReq &req : block.anchors) {
        paperline::bridge::AnchorPos pos;
        pos.group = req.group;
        pos.x = req.origin_x;
        pos.y = 0.0F;
        if (req.paragraph < m_paragraphs.size()) {
            const Paragraph &p = m_paragraphs[req.paragraph];
            const QTextLayout &layout = *m_layouts[req.paragraph];
            const QTextLine line = lineAt(layout, p.utf16Of(req.offset));
            pos.y = p.top + (line.isValid() ? float(line.y()) : 0.0F);
        }
        m_anchors.push_back(pos);
    }
}

const std::vector<paperline::bridge::TextLineDesc> &TextLayoutEngine::lines() const
{
    return m_lines;
}

const std::vector<paperline::bridge::AnchorPos> &TextLayoutEngine::anchors() const
{
    return m_anchors;
}

const std::vector<std::unique_ptr<QTextLayout>> &TextLayoutEngine::layouts() const
{
    return m_layouts;
}

const std::vector<std::unique_ptr<QTextLayout>> &TextLayoutEngine::markerLayouts() const
{
    return m_markers;
}

const std::vector<QRectF> &TextLayoutEngine::strikes() const
{
    return m_strikes;
}

bool TextLayoutEngine::truncated() const
{
    return m_truncated;
}

std::vector<QRectF> TextLayoutEngine::rects(int paragraph, int start, int length) const
{
    std::vector<QRectF> out;
    if (paragraph < 0 || std::size_t(paragraph) >= m_paragraphs.size() || start < 0
        || length <= 0) {
        return out;
    }
    const Paragraph &p = m_paragraphs[std::size_t(paragraph)];
    const QTextLayout &layout = *m_layouts[std::size_t(paragraph)];
    const int a = p.utf16Of(start);
    const int b = p.utf16Of(std::int64_t(start) + length);
    const qreal pitch = styleRow(p.style).pitch;
    for (int l = 0; l < layout.lineCount(); ++l) {
        const QTextLine line = layout.lineAt(l);
        const int s = std::max(a, line.textStart());
        const int e = std::min(b, line.textStart() + line.textLength());
        if (s >= e) {
            continue;
        }
        const qreal x0 = line.cursorToX(s);
        const qreal x1 = line.cursorToX(e);
        out.emplace_back(layout.position().x() + std::min(x0, x1), qreal(p.top) + line.y(),
            std::abs(x1 - x0), pitch);
    }
    return out;
}

int TextLayoutEngine::cacheHits() const
{
    return m_hits;
}

int TextLayoutEngine::cacheMisses() const
{
    return m_misses;
}

void TextLayoutEngine::clear()
{
    m_layouts.clear();
    m_paragraphs.clear();
    m_markers.clear();
    m_lines.clear();
    m_anchors.clear();
    m_strikes.clear();
    m_truncated = false;
}

// --- ExportLayoutPump (Task E15) ---

namespace {
// The most milliseconds one pump call spends before it stops taking blocks (half a 60 Hz frame).
constexpr qint64 kPumpBudgetMs = 8;
// Blocks per timer tick and the tick (the brief's four per 16 ms).
constexpr int kBlocksPerTick = 4;
constexpr int kTickMs = 16;
} // namespace

ExportLayoutPump::ExportLayoutPump(QObject *parent)
    : QObject(parent)
{
    m_timer.setInterval(kTickMs);
    connect(&m_timer, &QTimer::timeout, this, [this] { pump(kBlocksPerTick); });
}

bool ExportLayoutPump::active() const
{
    return m_timer.isActive();
}

void ExportLayoutPump::setActive(bool active)
{
    if (active == m_timer.isActive()) {
        return;
    }
    if (active) {
        m_timer.start();
    } else {
        m_timer.stop();
        // The last block's layouts can hold a page of text: nothing is kept between exports.
        m_engine.clear();
    }
    emit activeChanged();
}

int ExportLayoutPump::laidOut() const
{
    return m_laidOut;
}

int ExportLayoutPump::pump(int maxBlocks)
{
    QElapsedTimer clock;
    clock.start();
    int count = 0;
    while (count < maxBlocks) {
        paperline::bridge::TextBlockDesc block;
        const std::uint64_t id = paperline::bridge::export_layout_take(block);
        if (id == 0) {
            break;
        }
        m_engine.layout(block);
        rust::Vec<paperline::bridge::TextLineDesc> lines;
        lines.reserve(m_engine.lines().size());
        for (const paperline::bridge::TextLineDesc &line : m_engine.lines()) {
            lines.push_back(line);
        }
        rust::Vec<paperline::bridge::AnchorPos> anchors;
        anchors.reserve(m_engine.anchors().size());
        for (const paperline::bridge::AnchorPos &anchor : m_engine.anchors()) {
            anchors.push_back(anchor);
        }
        // false: the export stopped waiting for this block (its window's time ran out); nothing to
        // do.
        paperline::bridge::export_layout_submit(
            id, std::move(lines), std::move(anchors), m_engine.truncated());
        ++count;
        if (clock.elapsed() >= kPumpBudgetMs) {
            break;
        }
    }
    if (count > 0) {
        m_laidOut += count;
        emit laidOutChanged();
    }
    return count;
}
