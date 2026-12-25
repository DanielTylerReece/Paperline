// SPDX-License-Identifier: AGPL-3.0-or-later
#include <QtCore/QElapsedTimer>
#include <QtCore/QFile>
#include <QtGui/QFontDatabase>
#include <QtGui/QFontInfo>
#include <QtGui/QFontMetricsF>
#include <QtGui/QGlyphRun>
#include <QtGui/QRawFont>
#include <QtQml/QQmlApplicationEngine>
#include <QtQuick/QQuickWindow>
#include <QtTest/QSignalSpy>

#include <algorithm>
#include <array>
#include <cmath>
#include <limits>
#include <string>
#include <tuple>
#include <utility>

#include "pagecanvas.h"
#include "pl_bridge/src/library.cxxqt.h"
#include "test_main.h"
#include "textlayout.h"
#include "windows.h"

using paperline::bridge::ParagraphDesc;
using paperline::bridge::RunDesc;
using paperline::bridge::TextBlockDesc;

namespace {
// The typed-text document a seam library adds with the seed bit kWithTypedText (crates/pl_bridge/
// src/app_core/seams.rs typed_text_document; crates/pl_bridge/src/canvas.rs pins the id in
// the_cpp_tests_name_the_typed_text_seam_document): page 1 the typed-text fixture (ten paragraphs,
// a checked checkbox, a group anchored at x -460 to the bullet paragraph), page 2 a heading and a
// body paragraph.
constexpr quint64 kWithTypedText = quint64(1) << 62;
constexpr const char *kSeamTypedText = "270e9702-2c08-410e-8387-01bd078e2378";

class TextCanvas : public PageCanvas
{
public:
    using PageCanvas::anchorOffsets;
    using PageCanvas::backend;
    using PageCanvas::textDrawn;
    using PageCanvas::textLayout;
};

// A window showing a canvas.
struct CanvasView
{
    QQuickWindow window;
    TextCanvas canvas;
    bool show()
    {
        window.resize(600, 800);
        canvas.setParentItem(window.contentItem());
        canvas.setSize(QSizeF(600, 800));
        window.show();
        return QTest::qWaitForWindowExposed(&window);
    }
    // A seam session has no renderReady signal: the polish it would ask for.
    bool laidOut(quint32 page, std::size_t paragraphs)
    {
        canvas.polish();
        canvas.update();
        return canvas.backend()->text_block(page).present
            && canvas.textLayout().layouts().size() == paragraphs;
    }
};

// The canvas's lines are the standalone layout of the backend's block of `page`.
bool sameLines(const TextCanvas &canvas, const TextBlockDesc &block)
{
    TextLayoutEngine engine;
    engine.layout(block);
    const auto &got = canvas.textLayout().lines();
    if (got.size() != engine.lines().size()) {
        return false;
    }
    for (std::size_t i = 0; i < got.size(); ++i) {
        const auto &want = engine.lines()[i];
        if (got[i].x != want.x || got[i].baseline_y != want.baseline_y || got[i].face != want.face
            || got[i].strike != want.strike || std::string(got[i].text) != std::string(want.text)) {
            return false;
        }
    }
    return true;
}

TextBlockDesc block(
    std::initializer_list<std::pair<int, const char *>> paragraphs, float width = 936.0f)
{
    TextBlockDesc b;
    b.present = true;
    b.x = -468.0f;
    b.y = 200.0f;
    b.width = width;
    for (const auto &[style, text] : paragraphs) {
        ParagraphDesc p;
        p.style = std::uint8_t(style);
        RunDesc r;
        r.text = rust::String(text);
        p.runs.push_back(std::move(r));
        b.paragraphs.push_back(std::move(p));
    }
    return b;
}

int loadBundledFonts()
{
    int n = 0;
    for (const QFileInfo &f : QDir(QStringLiteral(PAPERLINE_DEV_FONT_DIR))
             .entryInfoList({QStringLiteral("*.ttf")}, QDir::Files)) {
        n += QFontDatabase::addApplicationFont(f.absoluteFilePath()) >= 0 ? 1 : 0;
    }
    return n;
}

// A paragraph of runs (text, bold, italic).
ParagraphDesc paragraph(int style, std::initializer_list<std::tuple<const char *, bool, bool>> runs)
{
    ParagraphDesc p;
    p.style = std::uint8_t(style);
    for (const auto &[text, bold, italic] : runs) {
        RunDesc r;
        r.text = rust::String(text);
        r.bold = bold;
        r.italic = italic;
        p.runs.push_back(std::move(r));
    }
    return p;
}

TextBlockDesc blockOf(std::initializer_list<ParagraphDesc> paragraphs)
{
    TextBlockDesc b = block({});
    for (const ParagraphDesc &p : paragraphs) {
        b.paragraphs.push_back(p);
    }
    return b;
}

float ascentOf(int style)
{
    return float(QFontMetricsF(TextLayoutEngine::font(style, false, false)).ascent());
}

QString textOf(const paperline::bridge::TextLineDesc &line)
{
    return QString::fromUtf8(line.text.data(), qsizetype(line.text.size()));
}

// The words of the committed break corpus (spec §15.7): invented syllables, never real text.
QString corpusParagraph(quint32 seed, int words)
{
    static const char *const syllables[]
        = {"ka", "lo", "mi", "ren", "sut", "va", "pe", "dor", "lin", "qua", "te", "brum"};
    QString out;
    for (int w = 0; w < words; ++w) {
        seed = seed * 1664525u + 1013904223u;
        const int count = 1 + int((seed >> 16) % 4u);
        if (w > 0) {
            out += u' ';
        }
        for (int s = 0; s < count; ++s) {
            seed = seed * 1664525u + 1013904223u;
            out += QLatin1String(syllables[(seed >> 16) % 12u]);
        }
        if ((w + 1) % 7 == 0) {
            out += u',';
        }
    }
    return out;
}
} // namespace

class TestTextLayout : public QObject
{
    Q_OBJECT

private slots:
    void initTestCase()
    {
        QCOMPARE(loadBundledFonts(), 13);
    }

    void fonts_follow_the_style_table()
    {
        const QFont title = TextLayoutEngine::font(0, false, false);
        QCOMPARE(title.family(), QStringLiteral("Source Serif 4"));
        QCOMPARE(title.pixelSize(), 64);
        QCOMPARE(title.hintingPreference(), QFont::PreferNoHinting);
        QCOMPARE(title.weight(), QFont::Weight(400));
        QCOMPARE(QFontInfo(title).styleName(), QStringLiteral("Regular"));
        const QFont body = TextLayoutEngine::font(3, false, false);
        QCOMPARE(body.family(), QStringLiteral("IBM Plex Sans"));
        QCOMPARE(body.pixelSize(), 32);
        // Decision #26: spec 440/540/680 drawn with the static Text (450), Medium (500) and Bold
        // (700) files.
        QCOMPARE(body.weight(), QFont::Weight(450));
        QCOMPARE(QFontInfo(body).styleName(), QStringLiteral("Text"));
        QCOMPARE(QFontInfo(TextLayoutEngine::font(2, false, false)).styleName(),
            QStringLiteral("Medium"));
        QCOMPARE(
            QFontInfo(TextLayoutEngine::font(3, true, false)).styleName(), QStringLiteral("Bold"));
        QCOMPARE(
            QFontInfo(TextLayoutEngine::font(2, true, false)).styleName(), QStringLiteral("Bold"));
        QVERIFY(TextLayoutEngine::font(3, false, true).italic());
        QCOMPARE(QFontInfo(TextLayoutEngine::font(3, false, true)).styleName(),
            QStringLiteral("Text Italic"));
        // The italic Subheading 2 run draws Medium Italic, the file export uses for
        // FontFace::PlexMediumItalic.
        QCOMPARE(QFontInfo(TextLayoutEngine::font(2, false, true)).styleName(),
            QStringLiteral("Medium Italic"));
    }

    void body_lines_sit_at_the_forced_pitch()
    {
        TextLayoutEngine engine;
        engine.layout(block({{3,
            "Lorem plena verba saepe veniunt et iterum redeunt in longa linea quae numquam finitur "
            "nisi cum pagina tota impleta est atque iterum"}}));
        const auto &lines = engine.lines();
        QVERIFY(lines.size() >= 2);
        QCOMPARE(qRound((lines[1].baseline_y - lines[0].baseline_y) * 100), 4530);
    }

    void paragraphs_are_69_30_apart_and_margins_apply()
    {
        TextLayoutEngine engine;
        engine.layout(block({{3, "Una"}, {3, "Duae"}}));
        const auto &lines = engine.lines();
        QCOMPARE(lines.size(), std::size_t(2));
        QCOMPARE(qRound((lines[1].baseline_y - lines[0].baseline_y) * 100), 6930);
        TextLayoutEngine title;
        title.layout(block({{0, "Titulus"}}));
        const QFontMetricsF fm(TextLayoutEngine::font(0, false, false));
        QCOMPARE(
            qRound((title.lines()[0].baseline_y - 200.0f - 88.0f - float(fm.ascent())) * 10), 0);
    }

    void a_checked_checkbox_is_struck_and_lists_are_indented()
    {
        TextLayoutEngine engine;
        TextBlockDesc b = block({{6, "Factum"}});
        b.paragraphs[0].checked = true;
        b.paragraphs[0].level = 1;
        engine.layout(b);
        QVERIFY(!engine.lines().empty());
        const auto &line = engine.lines().back();
        QVERIFY(line.strike);
        QCOMPARE(qRound(line.x - (-468.0f + 96.0f)), 0);
    }

    void the_cache_keeps_unchanged_paragraphs()
    {
        TextLayoutEngine engine;
        const TextBlockDesc b = block({{3, "Alpha"}, {3, "Beta"}, {0, "Gamma"}});
        engine.layout(b);
        QCOMPARE(engine.cacheMisses(), 3);
        engine.layout(b);
        QCOMPARE(engine.cacheHits(), 3);
        TextBlockDesc changed = b;
        changed.paragraphs[1].runs[0].text = rust::String("Beta mutata");
        engine.layout(changed);
        QCOMPARE(engine.cacheMisses(), 4);
    }

    void anchors_report_the_line_top()
    {
        TextLayoutEngine engine;
        TextBlockDesc b = block({{3, "Prima"}, {3, "Secunda"}});
        paperline::bridge::AnchorReq req;
        req.group = 7;
        req.paragraph = 1;
        req.offset = 3;
        b.anchors.push_back(req);
        engine.layout(b);
        QCOMPARE(engine.anchors().size(), std::size_t(1));
        QCOMPARE(engine.anchors()[0].group, 7u);
        const float secondTop = engine.lines()[1].baseline_y
            - float(QFontMetricsF(TextLayoutEngine::font(3, false, false)).ascent());
        QCOMPARE(qRound((engine.anchors()[0].y - secondTop) * 10), 0);
    }

    // --- beyond the brief's slots

    void every_face_of_a_style_shares_its_ascent()
    {
        // A line's baseline is its top plus the line's ascent, which Qt takes from the faces the
        // line uses: equal ascents keep every baseline of a style at top + the style's ascent,
        // whatever the line's bold and italic runs (pl-render draws at those baselines).
        for (int style : {0, 1, 2, 3}) {
            const float regular = ascentOf(style);
            const std::pair<bool, bool> faces[] = {{true, false}, {false, true}, {true, true}};
            for (const auto &[bold, italic] : faces) {
                const float a
                    = float(QFontMetricsF(TextLayoutEngine::font(style, bold, italic)).ascent());
                QVERIFY2(std::abs(a - regular) < 0.01f,
                    qPrintable(QStringLiteral("style %1 bold %2 italic %3: %4 against %5")
                            .arg(style)
                            .arg(int(bold))
                            .arg(int(italic))
                            .arg(a)
                            .arg(regular)));
            }
        }
        TextLayoutEngine engine;
        engine.layout(blockOf({paragraph(3,
            {{"Plain ", false, false}, {"bold ", true, false}, {"italic ", false, true},
                {"both", true, true}})}));
        const auto &lines = engine.lines();
        QCOMPARE(lines.size(), std::size_t(4));
        for (const auto &l : lines) {
            QCOMPARE(qRound((l.baseline_y - 200.0f - 24.0f - ascentOf(3)) * 100), 0);
        }
    }

    void faces_follow_the_rust_face_codes()
    {
        // logic::textstyle::face_code (faces_cover_every_style pins the same values in Rust):
        // FontFace order PlexRegular 0, PlexBold 1, PlexItalic 2, PlexBoldItalic 3, PlexMedium 4,
        // PlexMediumItalic 5, SerifRegular 6, SerifBold 7, SerifItalic 8, SerifBoldItalic 9.
        const std::vector<std::pair<int, std::array<int, 4>>> expected
            = {{0, {6, 7, 8, 9}}, {1, {6, 7, 8, 9}}, {2, {4, 1, 5, 3}}, {3, {0, 1, 2, 3}},
                {4, {0, 1, 2, 3}}, {5, {0, 1, 2, 3}}, {6, {0, 1, 2, 3}}};
        for (const auto &[style, faces] : expected) {
            TextLayoutEngine engine;
            engine.layout(blockOf({paragraph(style,
                {{"r ", false, false}, {"b ", true, false}, {"i ", false, true},
                    {"bi", true, true}})}));
            std::vector<int> got;
            for (const auto &l : engine.lines()) {
                if (l.char_count > 0) {
                    got.push_back(l.face);
                }
            }
            QCOMPARE(got, std::vector<int>(faces.begin(), faces.end()));
            for (const auto &l : engine.lines()) {
                const float size = style == 0 ? 64.0f
                    : style == 1              ? 46.0f
                    : style == 2              ? 36.0f
                                              : 32.0f;
                QCOMPARE(l.size_px, l.char_count > 0 ? size : 32.0f);
            }
        }
    }

    void run_segments_cover_each_line_in_order()
    {
        TextLayoutEngine engine;
        // Three runs over a paragraph long enough to wrap at 300 px.
        engine.layout([] {
            TextBlockDesc b = blockOf({paragraph(3,
                {{"alpha beta gamma delta ", false, false},
                    {"epsilon zeta eta theta ", true, false},
                    {"iota kappa lambda mu", false, false}})});
            b.width = 300.0f;
            return b;
        }());
        const auto &lines = engine.lines();
        QVERIFY(lines.size() > 3);
        QString joined;
        std::uint32_t next = 0;
        float baseline = lines.front().baseline_y;
        for (const auto &l : lines) {
            QCOMPARE(l.first_char, next); // contiguous, nothing lost or repeated
            QCOMPARE(std::uint32_t(textOf(l).size()), l.char_count);
            next += l.char_count;
            joined += textOf(l);
            QVERIFY(l.baseline_y >= baseline);
            if (l.baseline_y > baseline) {
                QCOMPARE(qRound(l.x - (-468.0f)), 0); // a new line starts at the text origin
                QCOMPARE(qRound((l.baseline_y - baseline) * 100), 4530);
                baseline = l.baseline_y;
            }
            QVERIFY(l.x >= -468.0f && l.x < -468.0f + 300.0f);
        }
        QCOMPARE(joined,
            QStringLiteral("alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu"));
        // Layouts are positioned in page units, one per paragraph.
        QCOMPARE(engine.layouts().size(), std::size_t(1));
        QCOMPARE(engine.layouts()[0]->position(), QPointF(-468.0, 224.0));
    }

    void list_markers_number_items_and_use_fonts_that_have_them()
    {
        TextLayoutEngine engine;
        TextBlockDesc b
            = blockOf({paragraph(5, {{"one", false, false}}), paragraph(5, {{"two", false, false}}),
                paragraph(5, {{"nested", false, false}}), paragraph(5, {{"three", false, false}}),
                paragraph(4, {{"dot", false, false}}), paragraph(5, {{"again", false, false}}),
                paragraph(3, {{"body", false, false}}), paragraph(5, {{"restart", false, false}}),
                paragraph(6, {{"open", false, false}}), paragraph(6, {{"done", false, false}})});
        b.paragraphs[2].level = 1;
        b.paragraphs[9].checked = true;
        engine.layout(b);
        std::vector<QString> markers;
        std::vector<int> faces;
        for (const auto &l : engine.lines()) {
            if (l.char_count == 0) {
                markers.push_back(textOf(l));
                faces.push_back(l.face);
                QVERIFY(!l.strike);
                QCOMPARE(l.size_px, 32.0f);
            }
        }
        // A deeper item does not end its parent's numbering; a bullet at the same level and a body
        // paragraph do.
        QCOMPARE(markers,
            (std::vector<QString>{QStringLiteral("1."), QStringLiteral("2."), QStringLiteral("1."),
                QStringLiteral("3."), QStringLiteral("•"), QStringLiteral("1."),
                QStringLiteral("1."), QStringLiteral("☐"), QStringLiteral("☑")}));
        QCOMPARE(faces, (std::vector<int>{0, 0, 0, 0, 0, 0, 0, 6, 6}));
        QCOMPARE(engine.markerLayouts().size(), std::size_t(9));
        // Each marker sits 36 px left of its item's indent, on the item's first baseline.
        const auto &lines = engine.lines();
        for (std::size_t i = 0; i + 1 < lines.size(); ++i) {
            if (lines[i].char_count != 0) {
                continue;
            }
            const auto &text = lines[i + 1];
            QCOMPARE(text.paragraph, lines[i].paragraph);
            const float indent = lines[i].paragraph == 2 ? 96.0f : 48.0f;
            QCOMPARE(qRound((lines[i].x - (-468.0f + indent - 36.0f)) * 100), 0);
            QCOMPARE(qRound((text.x - (-468.0f + indent)) * 100), 0);
            QCOMPARE(lines[i].baseline_y, text.baseline_y);
        }
        // Every marker glyph is in the file the marker's face names (no fallback font): ☐ and ☑ in
        // Source Serif 4, which IBM Plex Sans lacks (QRawFont is the one file, without fallbacks).
        const QFont checkbox = engine.markerLayouts().back()->font();
        QCOMPARE(QFontInfo(checkbox).family(), QStringLiteral("Source Serif 4"));
        QCOMPARE(QFontInfo(checkbox).styleName(), QStringLiteral("Regular"));
        const QRawFont serif = QRawFont::fromFont(checkbox);
        QVERIFY(serif.supportsCharacter(QChar(0x2611)) && serif.supportsCharacter(QChar(0x2610)));
        const QRawFont plex = QRawFont::fromFont(TextLayoutEngine::font(3, false, false));
        QVERIFY(plex.supportsCharacter(QChar(0x2022)));
        QVERIFY(!plex.supportsCharacter(QChar(0x2610)) && !plex.supportsCharacter(QChar(0x2611)));
        // The marker's own layout sits on the item's baseline.
        const QTextLayout &marker = *engine.markerLayouts().front();
        QCOMPARE(qRound((marker.position().y() + marker.lineAt(0).y() + marker.lineAt(0).ascent()
                            - lines[0].baseline_y)
                     * 100),
            0);
    }

    void offsets_count_characters_not_utf16_units()
    {
        TextLayoutEngine engine;
        // U+1F600 is two UTF-16 units and one character.
        TextBlockDesc b
            = blockOf({paragraph(3, {{"a\U0001F600b", false, false}, {"cd", true, false}})});
        paperline::bridge::AnchorReq req;
        req.group = 0;
        req.paragraph = 0;
        req.offset = 3; // 'c'
        req.origin_x = -12.5f;
        b.anchors.push_back(req);
        engine.layout(b);
        const auto &lines = engine.lines();
        QCOMPARE(lines.size(), std::size_t(2));
        QCOMPARE(lines[0].first_char, 0u);
        QCOMPARE(lines[0].char_count, 3u);
        QCOMPARE(lines[1].first_char, 3u);
        QCOMPARE(lines[1].char_count, 2u);
        QCOMPARE(textOf(lines[1]), QStringLiteral("cd"));
        QCOMPARE(engine.anchors().size(), std::size_t(1));
        QCOMPARE(engine.anchors()[0].x, -12.5f);
        const std::vector<QRectF> one = engine.rects(0, 3, 1); // 'c' alone
        QCOMPARE(one.size(), std::size_t(1));
        QCOMPARE(qRound((one[0].x() - lines[1].x) * 100), 0);
        const std::vector<QRectF> emoji = engine.rects(0, 1, 1);
        const std::vector<QRectF> b2 = engine.rects(0, 2, 1); // 'b'
        QCOMPARE(emoji.size(), std::size_t(1));
        QCOMPARE(b2.size(), std::size_t(1));
        QVERIFY(emoji[0].width() > 0.0);
        QCOMPARE(
            qRound((emoji[0].right() - b2[0].x()) * 100), 0); // the emoji ends where 'b' starts
    }

    void rects_cover_each_line_of_a_range()
    {
        TextLayoutEngine engine;
        TextBlockDesc b = blockOf(
            {paragraph(3, {{"alpha beta gamma delta epsilon zeta eta theta", false, false}})});
        b.width = 250.0f;
        engine.layout(b);
        const auto &lines = engine.lines();
        QVERIFY(lines.size() >= 3);
        // From the second character of line 0 to the second character of line 2.
        const int start = int(lines[0].first_char) + 1;
        const int end = int(lines[2].first_char) + 2;
        const std::vector<QRectF> rects = engine.rects(0, start, end - start);
        QCOMPARE(rects.size(), std::size_t(3));
        for (std::size_t i = 0; i < 3; ++i) {
            QCOMPARE(qRound(rects[i].height() * 100), 4530);
            QCOMPARE(qRound((rects[i].y() + ascentOf(3) - lines[i].baseline_y) * 100), 0);
        }
        QVERIFY(rects[0].x() > lines[0].x);
        QCOMPARE(qRound(rects[1].x() - lines[1].x), 0);
        QVERIFY(rects[2].width() > 0.0 && rects[2].width() < 100.0);
        QVERIFY(engine.rects(0, 0, 0).empty());
        QVERIFY(engine.rects(1, 0, 3).empty());
        QVERIFY(engine.rects(-1, 0, 3).empty());
        QVERIFY(engine.rects(0, -1, 3).empty());
        QCOMPARE(engine.rects(0, 0, 1 << 30).size(), lines.size()); // clamped to the text
    }

    void typed_text_is_plain_text()
    {
        TextLayoutEngine engine;
        const char *markup = "<b>bold</b> <img src=\"http://192.0.2.1/x.png\"> &amp;";
        TextBlockDesc b = blockOf({paragraph(3, {{markup, false, false}}),
            paragraph(3, {{"one two\rthree", false, false}})});
        b.width = 2000.0f;
        engine.layout(b);
        const auto &lines = engine.lines();
        QCOMPARE(lines.size(), std::size_t(2));
        QCOMPARE(textOf(lines[0]), QString::fromUtf8(markup));
        // Separators would break a line: they are laid out as spaces, one for one.
        QCOMPARE(textOf(lines[1]), QStringLiteral("one two three"));
        QCOMPARE(lines[1].char_count, 13u);
    }

    void hostile_blocks_are_held_to_sane_geometry()
    {
        TextLayoutEngine engine;
        // One character fits the one indent of room a level-255 item keeps.
        TextBlockDesc b = blockOf(
            {paragraph(4, {{"x", false, false}}), paragraph(200, {{"unknown", false, false}}),
                paragraph(3, {{"", false, false}}), paragraph(3, {{"after", false, false}})});
        b.paragraphs[0].level = 255;
        b.width = std::nanf("");
        b.x = std::numeric_limits<float>::infinity();
        paperline::bridge::AnchorReq past;
        past.group = 3;
        past.paragraph = 99;
        past.origin_x = 5.0f;
        paperline::bridge::AnchorReq notFound;
        notFound.group = 4;
        notFound.paragraph = std::numeric_limits<std::uint32_t>::max();
        notFound.origin_x = -460.0f;
        paperline::bridge::AnchorReq blank;
        blank.group = 5;
        blank.paragraph = 2;
        blank.offset = 0;
        b.anchors.push_back(past);
        b.anchors.push_back(notFound);
        b.anchors.push_back(blank);
        engine.layout(b);
        const auto &lines = engine.lines();
        // The blank paragraph has no line to draw (a marker, "x", "unknown", "after").
        QCOMPARE(lines.size(), std::size_t(4));
        // A NaN width is the default 936; an indent past it keeps one indent of room; an unknown
        // style is Body; a non-finite origin is 0.
        QCOMPARE(lines[1].x, 936.0f - 48.0f);
        QCOMPARE(lines[1].size_px, 32.0f);
        QCOMPARE(textOf(lines[2]), QStringLiteral("unknown"));
        QCOMPARE(lines[2].x, 0.0f);
        QCOMPARE(lines[2].size_px, 32.0f);
        QCOMPARE(lines[2].face, std::uint8_t(0));
        // The blank paragraph takes one line's height.
        QCOMPARE(qRound((lines[3].baseline_y - lines[2].baseline_y) * 100), 2 * 6930);
        // Requests past the paragraphs, or not found, stay at (origin_x, 0); a blank line's anchor
        // is its top.
        QCOMPARE(engine.anchors().size(), std::size_t(3));
        QCOMPARE(engine.anchors()[0].x, 5.0f);
        QCOMPARE(engine.anchors()[0].y, 0.0f);
        QCOMPARE(engine.anchors()[1].x, -460.0f);
        QCOMPARE(engine.anchors()[1].y, 0.0f);
        QCOMPARE(qRound((engine.anchors()[2].y + ascentOf(3) + 45.3f + 24.0f - lines[3].baseline_y)
                     * 100),
            0);
    }

    void layout_again_moves_without_rebreaking_and_clear_drops_everything()
    {
        TextLayoutEngine engine;
        TextBlockDesc b = block({{3, "Alpha beta"}, {1, "Gamma"}});
        engine.layout(b);
        QCOMPARE(engine.lines().size(), std::size_t(2));
        const float first = engine.lines()[0].baseline_y;
        b.y += 100.0f;
        b.x += 10.0f;
        engine.layout(b);
        QCOMPARE(engine.cacheHits(), 2);
        QCOMPARE(engine.lines()[0].baseline_y, first + 100.0f);
        QCOMPARE(engine.lines()[0].x, -458.0f);
        QCOMPARE(engine.layouts()[1]->position().x(), -458.0);
        b.width = 500.0f; // another width breaks again
        engine.layout(b);
        QCOMPARE(engine.cacheMisses(), 4);
        engine.clear();
        QVERIFY(engine.lines().empty() && engine.anchors().empty() && engine.layouts().empty()
            && engine.markerLayouts().empty());
        engine.layout(b);
        QCOMPARE(engine.cacheMisses(), 6);
    }

    void a_canvas_lays_out_its_pages_typed_text()
    {
        QVERIFY(paperline::bridge::seam_library(kWithTypedText, 0, 0, 0, 0));
        const quint64 session = paperline::bridge::seam_session(kSeamTypedText);
        QVERIFY(session != 0);
        CanvasView view;
        view.canvas.setSessionId(session);
        QVERIFY(view.show());
        QTRY_VERIFY_WITH_TIMEOUT(view.laidOut(0, 10), 20000);
        const TextBlockDesc first = view.canvas.backend()->text_block(0);
        QVERIFY(!first.hidden);
        QCOMPARE(first.paragraphs.size(), std::size_t(10));
        // PageCanvas laid out exactly the backend's block of the page.
        QVERIFY(sameLines(view.canvas, first));
        const auto &got = view.canvas.textLayout().lines();
        QCOMPARE(textOf(got.front()), QStringLiteral("Synthetic notebook"));
        QCOMPARE(got.front().face, std::uint8_t(6)); // Title: Source Serif 4 Regular
        QVERIFY(got.back().strike); // "Done task", the checked checkbox
        QVERIFY(!view.canvas.textLayout().strikes().empty());
        // The anchored group sits at its stored x origin and the top of its line (the bullet
        // paragraph, the fixture's fifth).
        const auto offsets = view.canvas.anchorOffsets();
        QCOMPARE(offsets.size(), 1);
        const auto bullet = std::find_if(got.begin(), got.end(),
            [](const auto &l) { return l.paragraph == 4 && l.char_count > 0; });
        QVERIFY(bullet != got.end());
        QCOMPARE(offsets.value(0).x(), -460.0);
        QCOMPARE(qRound((offsets.value(0).y() + ascentOf(3) - bullet->baseline_y) * 100), 0);
        QVERIFY(!view.canvas.textLayout().truncated());
        // Page 2: its own block (a heading and a body paragraph), never page 1's layout.
        view.canvas.setPage(1);
        QTRY_VERIFY_WITH_TIMEOUT(view.laidOut(1, 2), 20000);
        const TextBlockDesc second = view.canvas.backend()->text_block(1);
        QCOMPARE(second.paragraphs.size(), std::size_t(2));
        QVERIFY(sameLines(view.canvas, second));
        QCOMPARE(
            textOf(view.canvas.textLayout().lines().front()), QStringLiteral("Synthetic heading"));
        QVERIFY(view.canvas.anchorOffsets().isEmpty());
        QVERIFY(view.canvas.textLayout().strikes().empty());
    }

    void anchors_are_set_again_after_a_page_round_trip_in_one_frame()
    {
        // E12 review I1: A -> B -> A before the next polish cleared the anchor offsets (E11's
        // setPage) while the text key of page A stayed the same.
        QVERIFY(paperline::bridge::seam_library(kWithTypedText, 0, 0, 0, 0));
        CanvasView view;
        view.canvas.setSessionId(paperline::bridge::seam_session(kSeamTypedText));
        QVERIFY(view.show());
        QTRY_VERIFY_WITH_TIMEOUT(
            view.laidOut(0, 10) && !view.canvas.anchorOffsets().isEmpty(), 20000);
        const auto before = view.canvas.anchorOffsets();
        view.canvas.setPage(1);
        view.canvas.setPage(0); // no event processed in between
        QVERIFY(view.canvas.anchorOffsets().isEmpty());
        QTRY_VERIFY_WITH_TIMEOUT(
            (view.canvas.polish(), view.canvas.update(), view.canvas.anchorOffsets() == before),
            10000);
        // The same for a session set again.
        const quint64 session = view.canvas.sessionId();
        view.canvas.setSessionId(0);
        view.canvas.setSessionId(session);
        QVERIFY(view.canvas.anchorOffsets().isEmpty());
        QTRY_VERIFY_WITH_TIMEOUT(
            (view.canvas.polish(), view.canvas.update(), view.canvas.anchorOffsets() == before),
            10000);
    }

    void hide_typed_text_through_the_layers_row_of_a_real_session()
    {
        // E10's DocumentSession: its renderReady drives the layout (no explicit polish here), and
        // its "text" layer row sets HIDE_TEXT: no text is drawn, the anchored groups stay put.
        QQmlApplicationEngine engine;
        WindowManager windows(&engine, nullptr);
        QVERIFY(paperline::bridge::seam_library(kWithTypedText, 0, 0, 0, 0));
        QTRY_VERIFY_WITH_TIMEOUT(
            paperline::bridge::LibraryModelBase::instance()->rowCount({}) == 1, 10000);
        const QString doc = QString::fromLatin1(kSeamTypedText);
        windows.openDocument(doc);
        QObject *session = windows.sessionFor(doc);
        QVERIFY(session != nullptr);
        // The editor window's own canvas (E14) is taken off the session first: the app drives a
        // session from one canvas. Two race in the render pool (G65, G67): the older canvas's
        // request for the page's text can replace this one's in the latest-wins queue, and the
        // text never comes.
        QQuickWindow *window = windows.windowFor(doc);
        QVERIFY(window != nullptr);
        auto *own = window->findChild<PageCanvas *>(QStringLiteral("canvas"));
        QVERIFY(own != nullptr && own->session() == session);
        own->setSession(nullptr);
        CanvasView view;
        view.canvas.setSession(session);
        QVERIFY(view.show());
        QTRY_VERIFY_WITH_TIMEOUT(view.canvas.textLayout().layouts().size() == 10
                && view.canvas.textDrawn() && !view.canvas.anchorOffsets().isEmpty(),
            20000);
        const auto anchors = view.canvas.anchorOffsets();
        const std::size_t lines = view.canvas.textLayout().lines().size();
        int row = -1;
        QTRY_VERIFY_WITH_TIMEOUT(
            [&] {
                const QVariantList rows = session->property("layers").toList();
                for (int i = 0; i < rows.size(); ++i) {
                    if (rows[i].toMap().value(QStringLiteral("kind")).toString()
                        == QLatin1String("text")) {
                        row = i;
                    }
                }
                return row >= 0;
            }(),
            10000);
        QVERIFY(QMetaObject::invokeMethod(
            session, "setLayerVisible", Q_ARG(int, row), Q_ARG(bool, false)));
        QTRY_VERIFY_WITH_TIMEOUT(!view.canvas.textDrawn(), 10000);
        QCOMPARE(view.canvas.textLayout().lines().size(), lines); // still laid out
        QCOMPARE(view.canvas.anchorOffsets(), anchors); // the groups stay at their lines
        QVERIFY(QMetaObject::invokeMethod(
            session, "setLayerVisible", Q_ARG(int, row), Q_ARG(bool, true)));
        QTRY_VERIFY_WITH_TIMEOUT(view.canvas.textDrawn(), 10000);
        QCOMPARE(view.canvas.anchorOffsets(), anchors);
        windows.closeAll();
    }

    void tabs_and_soft_hyphens_are_laid_out_as_the_export_draws_them()
    {
        // pl-render (the reference) draws a tab as the face's .notdef and a soft hyphen as the face
        // maps it: Source Serif 4's hyphen, IBM Plex Sans's empty zero-width glyph (canvas.rs pins
        // that side). The character after one sits where it sits after the replacement.
        const auto xOf = [](int style, const char *text, int ch) {
            TextLayoutEngine engine;
            engine.layout(blockOf({paragraph(style, {{text, false, false}})}));
            return engine.rects(0, ch, 1).at(0).x();
        };
        // What Qt lays out, and what the line hands to export (the typed characters, review R2-M3).
        const auto laidOut = [](int style, const char *text) {
            TextLayoutEngine engine;
            engine.layout(blockOf({paragraph(style, {{text, false, false}})}));
            return engine.layouts().at(0)->text();
        };
        const auto textOfLine = [](int style, const char *text) {
            TextLayoutEngine engine;
            engine.layout(blockOf({paragraph(style, {{text, false, false}})}));
            for (const auto &line : engine.lines()) {
                if (line.char_count > 0) { // not a list marker
                    return textOf(line);
                }
            }
            return QString();
        };
        // A tab is the face's .notdef glyph (no bundled face maps U+0009; pl-render draws gid 0
        // with its advance): laid out as U+E000 without font fallback, so it advances by .notdef.
        for (int style : {0, 1, 2, 3}) {
            QCOMPARE(laidOut(style, "ab\tcd"), QStringLiteral("ab\uE000cd"));
            QCOMPARE(textOfLine(style, "ab\tcd"), QStringLiteral("ab\tcd"));
            TextLayoutEngine engine;
            engine.layout(blockOf({paragraph(style, {{"ab\tcd", false, false}})}));
            const qreal tab = engine.rects(0, 2, 1).at(0).width();
            const QRawFont raw = QRawFont::fromFont(TextLayoutEngine::font(style, false, false));
            QVERIFY(raw.glyphIndexesForString(QStringLiteral("\uE000")).value(0) == 0);
            const qreal notdef = raw.advancesForGlyphIndexes(QList<quint32>{0}).value(0).x();
            QVERIFY(notdef > 1.0);
            QCOMPARE(qRound(tab * 100), qRound(notdef * 100));
            QVERIFY(qRound(tab * 100)
                != qRound((xOf(style, "ab cd", 3) - xOf(style, "ab cd", 2)) * 100));
        }
        for (int style : {0, 1}) {
            QCOMPARE(laidOut(style, "ab\u00ADcd"), QStringLiteral("ab-cd"));
            QCOMPARE(textOfLine(style, "ab\u00ADcd"), QStringLiteral("ab\u00ADcd"));
            QCOMPARE(xOf(style, "ab\u00ADcd", 3), xOf(style, "ab-cd", 3));
        }
        for (int style : {2, 3, 6}) {
            QCOMPARE(laidOut(style, "ab\u00ADcd"), QStringLiteral("ab\u200Bcd"));
            QCOMPARE(textOfLine(style, "ab\u00ADcd"), QStringLiteral("ab\u00ADcd"));
            QCOMPARE(xOf(style, "ab\u00ADcd", 3), xOf(style, "abcd", 2));
        }
        // A soft hyphen in Plex text never shows a hyphen at a line break.
        TextLayoutEngine narrow;
        TextBlockDesc b = blockOf({paragraph(3, {{"abcdefghij\u00ADklmnopqrst", false, false}})});
        b.width = 200.0f;
        narrow.layout(b);
        QVERIFY(narrow.lines().size() >= 2);
        for (const auto &line : narrow.lines()) {
            QVERIFY(!textOf(line).contains(u'-'));
        }
        // Other control characters are spaces in both (pl-render draws them as the space).
        QCOMPARE(textOfLine(3, "a\rb"), QStringLiteral("a b"));
    }

    void alternating_scripts_cost_bounded_stretches_as_rust_counts_them()
    {
        // Review R3-M2: Qt shapes text item by item and font run by font run, so 262,144
        // characters alternating scripts, bidi classes or fonts cost one shaping call each, and a
        // character outside the table one fallback-font search each (G38). Cut at MAX_RUNS
        // stretches, a layout costs up to 0.7 s on the build host at load 1-5 (G38;
        // logic::textstyle's MAX_RUNS says what was measured). The engine counts stretches as
        // Rust's fit() does: the whole paragraphs given to C++ directly are cut exactly where Rust
        // cuts them. The rows are logic::textstyle's SHARED_CUTS: its
        // alternating_scripts_count_against_the_run_limit expects the same cuts and checks that the
        // rows between the markers are its own. Lengths count code points (Rust's characters), not
        // UTF-16 units.
        const auto layoutOf = [](const QString &pattern, int chars) {
            const std::u32string unit = pattern.toStdU32String();
            std::u32string text;
            text.reserve(std::size_t(chars));
            for (int i = 0; i < chars; ++i) {
                text += unit[std::size_t(i) % unit.size()];
            }
            auto engine = std::make_unique<TextLayoutEngine>();
            TextBlockDesc b = blockOf({paragraph(3, {{"", false, false}})});
            b.paragraphs[0].runs[0].text
                = rust::String(QString::fromStdU32String(text).toStdString());
            engine->layout(b);
            return engine;
        };
        const auto keptOf = [](const TextLayoutEngine &engine) {
            return engine.layouts().at(0)->text().toUcs4().size();
        };
        const struct
        {
            const char16_t *pattern;
            int kept;
        } cases[] = {
            // BEGIN SHARED CUTS
            {u"a\u05D0", 65536},
            {u"a\u4E2D", 65536},
            {u"a\u0628", 65536},
            {u"\u05D01", 65536},
            {u"a1\u05D02", 65536},
            {u"a\u03B1", 65536},
            {u"\u4E2D\u304B", 65536},
            {u"a\u2605", 65536},
            {u"\u05E9\u05DC\u05D5\u05DD \u05E2\u05D5\u05DC\u05DD ", 163840},
            {u"\u03A9a \u26051", 81920},
            {u"a1\u05D02 b", 98302},
            {u"ab", 262144},
            {u"a b", 262144},
            {u"a\u0301", 262144},
            {u"a\u0301\u0305", 98304},
            {u"\U0001F468\u200D\U0001F469", 65536},
            {u"a\uFE0F", 65536},
            {u"ab\uFE0F ", 131071},
            {u"\U0001F600a", 65536},
            {u"\U00020000\U0002A6D6", 65536},
            {u"\U00020000\u4E2D", 65536},
            {u"\u202Ea\u202C", 65536},
            {u"\u2066ab c\u2069 ", 114688},
            {u"\u2067\u20681\u2069\u2069 ", 65536},
            // END SHARED CUTS
        };
        QElapsedTimer timer;
        timer.start();
        for (const auto &c : cases) {
            const QString pattern = QString::fromUtf16(c.pattern);
            const auto engine = layoutOf(pattern, 262144);
            QStringList codePoints;
            for (const char32_t cp : pattern.toStdU32String()) {
                codePoints << QStringLiteral("U+%1").arg(uint(cp), 4, 16, QLatin1Char('0'));
            }
            QVERIFY2(keptOf(*engine) == qsizetype(c.kept),
                qPrintable(QStringLiteral("%1: C++ keeps %2 characters, Rust %3")
                        .arg(codePoints.join(u' '))
                        .arg(keptOf(*engine))
                        .arg(c.kept)));
            QCOMPARE(engine->truncated(), c.kept < 262144);
            // No tab: one format range, whatever the stretches (rendering is unchanged).
            QCOMPARE(engine->layouts().at(0)->formats().size(), qsizetype(1));
        }
        // One character repeated (G38), built from its code point: a lone bidi control in a
        // literal trips GCC's -Wbidi-chars. The rows are logic::textstyle's SHARED_REPEATS.
        const struct
        {
            char32_t c;
            int kept;
        } repeats[] = {
            // BEGIN SHARED REPEATS
            {0x2066, 65536},
            {0x202B, 65536},
            {0x202C, 65536},
            {0x200D, 65536},
            {0xE001, 65536},
            {0x2605, 65536},
            {0x1F600, 65536},
            {0x20000, 65536},
            {0x4E2D, 262144},
            // END SHARED REPEATS
        };
        for (const auto &r : repeats) {
            const auto engine = layoutOf(QString::fromUcs4(&r.c, 1), 262144);
            QVERIFY2(keptOf(*engine) == qsizetype(r.kept),
                qPrintable(QStringLiteral("U+%1 repeated: C++ keeps %2 characters, Rust %3")
                        .arg(uint(r.c), 4, 16, QLatin1Char('0'))
                        .arg(keptOf(*engine))
                        .arg(r.kept)));
            QCOMPARE(engine->truncated(), r.kept < 262144);
        }
        // What Rust hands over is laid out whole: cuts between pairs (one of them astral, stepped
        // over in surrogate pairs) and inside a pattern.
        const std::pair<const char16_t *, int> passedOn[] = {
            {u"a\u05D0", 65536},
            {u"a1\u05D02", 65536},
            {u"\U0001F600a", 65536},
            {u"ab\uFE0F ", 131071},
        };
        for (const auto &[pattern, kept] : passedOn) {
            const auto engine = layoutOf(QString::fromUtf16(pattern), kept);
            QCOMPARE(keptOf(*engine), qsizetype(kept));
            QVERIFY(!engine->truncated());
        }
        qInfo("37 layouts of mixed-script and repeated-character paragraphs: %lld ms",
            timer.elapsed());
    }

    void stretch_classes_of_representative_characters()
    {
        // The classes the shared cuts above depend on, and bench_stretchClass's rows (review
        // R4-M1). The numbers are logic::textstyle's SCRIPTS classes.
        constexpr std::uint32_t each = 16777216;
        const std::pair<char32_t, std::uint32_t> classes[] = {
            {U'a', 3},
            {0x00E9, 3}, // é: a covered Latin letter past ASCII
            {0x05D0, 7}, // Hebrew
            {0x4E2D, 43}, // Han
            {0x0301, 0}, // a combining mark the faces map: neutral
            {0x0305, each | 0x0305}, // one they lack: a class of its own
            {0x200D, each | 0x200D}, // ZWJ
            {0xFE0F, each | 0xFE0F}, // variation selector 16
            {0x202C, each | 0x202C}, // bidi controls
            {0x202E, each | 0x202E},
            {0x2066, each | 0x2066},
            {0x2067, each | 0x2067},
            {0x2068, each | 0x2068},
            {0x2069, each | 0x2069},
            {0x1F600, each | 0x1F600}, // an astral emoji
            {0x1F468, each | 0x1F468},
            {0x20000, each | 0x20000}, // Han, plane 2: past the table since G38
            {0x2A6D6, each | 0x2A6D6},
            {0x30000, each | 0x30000}, // Han, plane 3
            {0xE001, each | 0xE001}, // private use
            {0x2605, each | 0x2605}, // a symbol the faces lack
            {0x202A, each | 0x202A}, // LRE, RLE, LRO: G38's repeats
            {0x202B, each | 0x202B},
            {0x202D, each | 0x202D},
            {0x10FFFF, each | 0x10FFFF}, // past the last row
        };
        for (const auto &[c, cls] : classes) {
            QVERIFY2(TextLayoutEngine::stretchClass(c) == cls,
                qPrintable(QStringLiteral("U+%1: class %2, not %3")
                        .arg(uint(c), 4, 16, QLatin1Char('0'))
                        .arg(TextLayoutEngine::stretchClass(c))
                        .arg(cls)));
        }
    }

    void the_stretch_table_matches_the_bundled_faces()
    {
        // Stretch classes 0-5 (neutral, digit, the faces' own letters) hold only characters every
        // bundled face maps: Qt shapes them with the paragraph's own font, never a fallback, so
        // they never open a font run (review R3-M2). The controls laid out as spaces are exempt.
        std::vector<QRawFont> faces;
        for (int style : {0, 2, 3}) {
            for (bool bold : {false, true}) {
                for (bool italic : {false, true}) {
                    faces.push_back(
                        QRawFont::fromFont(TextLayoutEngine::font(style, bold, italic)));
                    QVERIFY(faces.back().isValid());
                }
            }
        }
        int covered = 0;
        for (char32_t c = 0; c < 0x10000; ++c) {
            const std::uint32_t cls = TextLayoutEngine::stretchClass(c);
            if (cls > 5 || cls == 2 || c < 0x20 || c == 0x7F || c == 0x85 || c == 0x2028
                || c == 0x2029) {
                continue;
            }
            ++covered;
            for (const QRawFont &face : faces) {
                QVERIFY2(face.supportsCharacter(uint(c)),
                    qPrintable(QStringLiteral("U+%1 in %2")
                            .arg(uint(c), 4, 16, QLatin1Char('0'))
                            .arg(face.styleName())));
            }
        }
        QVERIFY(covered > 700);
        // A gap: some face lacks U+0166, so it is a class of its own.
        QCOMPARE(TextLayoutEngine::stretchClass(0x0166), 16777216u + 0x0166u);
        QVERIFY(std::any_of(faces.begin(), faces.end(),
            [](const QRawFont &f) { return !f.supportsCharacter(0x0166u); }));
        QCOMPARE(TextLayoutEngine::stretchClass(U'\t'), 2u);
        QCOMPARE(TextLayoutEngine::stretchClass(0xE000), 2u);
    }

    void paragraphs_after_a_spent_stretch_budget_are_not_laid_out()
    {
        // Review R3-M1: once a paragraph runs out of stretches no later paragraph is laid out (as
        // Rust's kept() stops). A budget spent exactly at a paragraph's end still lets the empty
        // paragraphs through that Rust hands over after it: they cost no stretch.
        const auto layoutOf = [](std::initializer_list<QString> texts) {
            auto engine = std::make_unique<TextLayoutEngine>();
            TextBlockDesc b = blockOf({});
            for (const QString &text : texts) {
                ParagraphDesc p = paragraph(3, {{"", false, false}});
                p.runs[0].text = rust::String(text.toStdString());
                b.paragraphs.push_back(std::move(p));
            }
            engine->layout(b);
            return engine;
        };
        const QString exact = QStringLiteral("a\t").repeated(32768); // 65,536 stretches
        const auto spent = layoutOf({exact, QString(), QStringLiteral("x"), QStringLiteral("y")});
        QCOMPARE(spent->layouts().size(), std::size_t(3));
        QVERIFY(spent->layouts().at(1)->text().isEmpty());
        QVERIFY(spent->layouts().at(2)->text().isEmpty()); // "x": cut to nothing, then stop
        QVERIFY(spent->truncated());
        const auto whole = layoutOf({exact, QString()});
        QCOMPARE(whole->layouts().size(), std::size_t(2));
        QVERIFY(!whole->truncated());
        const auto over = layoutOf(
            {QStringLiteral("a\t").repeated(131072), QStringLiteral("x"), QStringLiteral("y")});
        QCOMPARE(over->layouts().size(), std::size_t(1));
        QVERIFY(over->truncated());
    }

    void tab_dense_paragraphs_cost_bounded_shared_format_ranges()
    {
        // Review R2-I1: a stretch of tabs is one format range (sharing one format), not one per
        // tab, and a block's ranges stop at MAX_RUNS (65,536), as Rust counts them.
        const auto layoutOf = [](const QString &text) {
            auto engine = std::make_unique<TextLayoutEngine>();
            TextBlockDesc b = blockOf({paragraph(3, {{"", false, false}})});
            b.paragraphs[0].runs[0].text = rust::String(text.toStdString());
            engine->layout(b);
            return engine;
        };
        const auto few = layoutOf(QStringLiteral("a\t\t\tb"));
        const auto formats = few->layouts().at(0)->formats();
        QCOMPARE(formats.size(), qsizetype(3));
        QVERIFY(formats.at(0).format == formats.at(2).format);
        QCOMPARE(formats.at(1).format.font().styleStrategy(), QFont::NoFontMerging);
        QCOMPARE(formats.at(1).length, 3);
        // What Rust hands over from the 262,144-character "a\t" paragraph: MAX_RUNS ranges, whole.
        QElapsedTimer timer;
        timer.start();
        const auto cut = layoutOf(QStringLiteral("a\t").repeated(32768));
        const qint64 cutMs = timer.elapsed();
        QCOMPARE(cut->layouts().at(0)->formats().size(), qsizetype(65536));
        QVERIFY(!cut->truncated());
        // The whole 262,144 characters given to C++ directly: still 65,536 ranges, reported cut.
        timer.restart();
        const auto whole = layoutOf(QStringLiteral("a\t").repeated(131072));
        const qint64 wholeMs = timer.elapsed();
        QCOMPARE(whole->layouts().at(0)->formats().size(), qsizetype(65536));
        QVERIFY(whole->truncated());
        qInfo(
            "tab-dense layout: %lld ms for 65,536 characters, %lld ms for 262,144", cutMs, wholeMs);
        QVERIFY2(cutMs < 5000 && wholeMs < 5000, "seconds, not minutes");
    }

    void the_paragraph_direction_is_resolved_once_as_qt_resolves_it()
    {
        // G38: left at Qt::LayoutDirectionAuto, every QTextLine::cursorToX scans the paragraph for
        // its first strong character outside isolates, so text without one (emoji, symbols, a
        // paragraph of isolates) was scanned whole for every line: 2.5-61 s per layout at the
        // limits. The engine resolves the direction once, as Qt does, and every line keeps the
        // breaks, cursor positions and drawn glyphs Qt's own resolution gives it.
        const auto text = [](std::initializer_list<char32_t> cps) {
            return QString::fromUcs4(cps.begin(), qsizetype(cps.size()));
        };
        const QString cases[] = {
            QStringLiteral("abc def "),
            text({0x05E9, 0x05DC, 0x05D5, 0x05DD, ' ', 'a', 'b', ' '}), // Hebrew first
            text({'1', '2', ' ', 0x05D0, 0x05D1, ' ', 'a', ' '}), // neutrals, then Hebrew
            text({0x2066, 0x05D0, 0x05D1, 0x2069, ' ', 'a', 'b', ' '}), // Hebrew isolated, Latin
            text({0x2067, 'a', 'b', 0x2069, ' ', 0x05D0, ' '}), // Latin isolated, Hebrew
            text({0x2066, 'a', 'b', ' ', 'c', 0x2069, ' '}), // nothing strong outside isolates
            text({0x1F600, 0x2605, ' ', 0x1F468, ' '}), // nothing strong at all
            text({0x200F, 'a', 'b', ' '}), // a right-to-left mark first
        };
        for (const QString &typed : cases) {
            TextBlockDesc b = blockOf({paragraph(3, {{"", false, false}})});
            b.width = 200.0f; // several lines
            b.paragraphs[0].runs[0].text = rust::String(typed.repeated(8).toStdString());
            TextLayoutEngine engine;
            engine.layout(b);
            const QTextLayout &laid = *engine.layouts().at(0);
            QCOMPARE(laid.textOption().textDirection(),
                laid.text().isRightToLeft() ? Qt::RightToLeft : Qt::LeftToRight);
            QVERIFY(laid.lineCount() > 1);
            // Qt's own resolution of the same text, formats, options and lines.
            QTextLayout reference(laid.text(), laid.font());
            QTextOption option = laid.textOption();
            option.setTextDirection(Qt::LayoutDirectionAuto);
            reference.setTextOption(option);
            reference.setFormats(laid.formats());
            reference.beginLayout();
            for (int i = 0; i < laid.lineCount(); ++i) {
                QTextLine line = reference.createLine();
                line.setLineWidth(laid.lineAt(i).width());
                line.setPosition(laid.lineAt(i).position());
            }
            reference.endLayout();
            for (int i = 0; i < laid.lineCount(); ++i) {
                const QTextLine got = laid.lineAt(i);
                const QTextLine want = reference.lineAt(i);
                QCOMPARE(got.textStart(), want.textStart());
                QCOMPARE(got.textLength(), want.textLength());
                for (int c = got.textStart(); c <= got.textStart() + got.textLength(); ++c) {
                    QCOMPARE(got.cursorToX(c), want.cursorToX(c));
                }
            }
            // What QSGTextNode draws (PageCanvas::syncText): the glyph runs, with their glyphs,
            // positions, font and direction.
            const QList<QGlyphRun> drawn = laid.glyphRuns();
            const QList<QGlyphRun> qtDrawn = reference.glyphRuns();
            QVERIFY(!drawn.isEmpty());
            QCOMPARE(drawn.size(), qtDrawn.size());
            for (qsizetype r = 0; r < drawn.size(); ++r) {
                QCOMPARE(drawn[r].glyphIndexes(), qtDrawn[r].glyphIndexes());
                QCOMPARE(drawn[r].positions(), qtDrawn[r].positions());
                QCOMPARE(drawn[r].isRightToLeft(), qtDrawn[r].isRightToLeft());
                QVERIFY(drawn[r] == qtDrawn[r]); // the font and flags too
            }
        }
        // An empty paragraph keeps Qt's own (it has nothing to scan).
        TextLayoutEngine empty;
        empty.layout(blockOf({paragraph(3, {{"", false, false}})}));
        QCOMPARE(empty.layouts().at(0)->textOption().textDirection(), Qt::LayoutDirectionAuto);
    }

    void hangul_without_spaces_is_one_word_as_qt_lays_it_out()
    {
        // G38: QTextLayout lays out Hangul as letters (Qt's HangulLineBreakTailoring, UAX #14
        // LB27: Korean breaks at spaces), QTextBoundaryFinder as ideographs. Syllables without a
        // space were one word to Qt's wrapping but none to the 1,024-unit word check, and Qt's
        // word-boundary wrapping took 7-11 s for 262,144 of them. Such a stretch counts as one
        // word: past 1,024 units the paragraph wraps anywhere.
        const auto hangul = [](int count) {
            QString s;
            for (int i = 0; i < count; ++i) {
                s += QChar(char16_t(0xAC00 + i % 64));
            }
            return s;
        };
        const auto laidOut = [](const QString &text) {
            auto engine = std::make_unique<TextLayoutEngine>();
            TextBlockDesc b = blockOf({paragraph(3, {{"", false, false}})});
            b.paragraphs[0].runs[0].text = rust::String(text.toStdString());
            engine->layout(b);
            return engine;
        };
        const auto wrapOf = [&](const QString &text) {
            return laidOut(text)->layouts().at(0)->textOption().wrapMode();
        };
        QCOMPARE(wrapOf(hangul(1024)), QTextOption::WrapAtWordBoundaryOrAnywhere);
        QCOMPARE(wrapOf(hangul(1025)), QTextOption::WrapAnywhere);
        QCOMPARE(wrapOf(QStringLiteral("lorem ") + hangul(1025)), QTextOption::WrapAnywhere);
        // The same at the line: a word of 1,024 syllables goes to the next line whole, a longer
        // one starts on the first.
        const auto firstLineEnd = [&](int word) {
            return laidOut(QStringLiteral("lorem ipsum ") + hangul(word))->lines().at(0).char_count;
        };
        QCOMPARE(firstLineEnd(1024), 12u);
        QVERIFY(firstLineEnd(1025) > 12u);
        // Korean with spaces keeps wrapping at them (positive controls), also next to other text.
        QCOMPARE(
            wrapOf((hangul(8) + u' ').repeated(400)), QTextOption::WrapAtWordBoundaryOrAnywhere);
        QCOMPARE(wrapOf((hangul(8) + QStringLiteral(". abc ")).repeated(200)),
            QTextOption::WrapAtWordBoundaryOrAnywhere);
    }

    void checked_checkboxes_get_pl_renders_strike_bar()
    {
        // The bar export draws (pl-render's STRIKE_CENTRE 0.3 and STRIKE_HALF 0.025 of the size,
        // the C++ copies pinned by the_cpp_tables_match_this_file), along each struck segment.
        TextLayoutEngine engine;
        TextBlockDesc b
            = blockOf({paragraph(6, {{"Factum ", false, false}, {"dictum", true, false}}),
                paragraph(6, {{"Apertum", false, false}})});
        b.paragraphs[0].checked = true;
        engine.layout(b);
        const auto &strikes = engine.strikes();
        QCOMPARE(strikes.size(), std::size_t(2)); // the two runs of the checked item only
        std::vector<paperline::bridge::TextLineDesc> struck;
        for (const auto &l : engine.lines()) {
            if (l.strike) {
                struck.push_back(l);
            }
        }
        QCOMPARE(struck.size(), std::size_t(2));
        for (std::size_t i = 0; i < 2; ++i) {
            const QRectF &r = strikes[i];
            QCOMPARE(r.x(), qreal(struck[i].x));
            QCOMPARE(qRound((r.center().y() - (struck[i].baseline_y - 0.3 * 32.0)) * 1000), 0);
            QCOMPARE(qRound(r.height() * 1000), qRound(0.05 * 32.0 * 1000));
        }
        // Each bar spans its segment: they meet where the second run starts.
        QCOMPARE(qRound((strikes[0].right() - strikes[1].left()) * 100), 0);
        const auto all = engine.rects(0, 0, 13);
        QCOMPARE(all.size(), std::size_t(1));
        QCOMPARE(qRound((strikes[1].right() - all[0].right()) * 100), 0);
    }

    void the_paragraph_and_line_limits_hold_with_positive_controls()
    {
        // At most 4,096 paragraphs (logic::textstyle::MAX_PARAGRAPHS) and 16,384 lines
        // (MAX_LINES): GUI-thread work per page (E12 review I2).
        const auto many = [](int count) {
            TextBlockDesc b = blockOf({});
            for (int i = 0; i < count; ++i) {
                b.paragraphs.push_back(paragraph(4, {{"x", false, false}}));
            }
            return b;
        };
        TextLayoutEngine engine;
        engine.layout(many(4096));
        QCOMPARE(engine.layouts().size(), std::size_t(4096));
        QVERIFY(!engine.truncated());
        engine.layout(many(4097));
        QCOMPARE(engine.layouts().size(), std::size_t(4096));
        QCOMPARE(engine.markerLayouts().size(), std::size_t(4096));
        QVERIFY(engine.truncated());
        // One paragraph needing more lines than the limit: cut at the limit.
        const auto longText = [](int chars) {
            TextBlockDesc b = blockOf({paragraph(3, {{"", false, false}})});
            b.paragraphs[0].runs[0].text = rust::String(std::string(std::size_t(chars), 'x'));
            b.width = 96.0f;
            return b;
        };
        TextLayoutEngine lines;
        lines.layout(longText(6000));
        QVERIFY(!lines.truncated());
        const std::size_t perLine = 6000 / lines.lines().size();
        QVERIFY(perLine >= 2);
        lines.layout(longText(int(perLine) * 16384 + 4000));
        QVERIFY(lines.truncated());
        QCOMPARE(lines.lines().size(), std::size_t(16384));
        // Lines past the limit draw nothing and do not count against the next layout.
        lines.layout(longText(6000));
        QVERIFY(!lines.truncated());
        // A word of more than 1,024 characters wraps anywhere (Qt's word-boundary wrapping is
        // quadratic in a word's length); a shorter one still wraps at the space before it.
        const auto firstLineEnd = [](int word) {
            TextLayoutEngine engine;
            TextBlockDesc b = blockOf({paragraph(3, {{"", false, false}})});
            b.paragraphs[0].runs[0].text
                = rust::String("lorem ipsum " + std::string(std::size_t(word), 'x'));
            engine.layout(b);
            return engine.lines().at(0).char_count;
        };
        QCOMPARE(firstLineEnd(1024), 12u); // "lorem ipsum " then the word on the next line
        QVERIFY(firstLineEnd(1025) > 12u); // the word starts on the first line
        QElapsedTimer timer;
        timer.start();
        lines.layout(longText(int(perLine) * 16384 + 4000));
        QVERIFY2(timer.elapsed() < 2000, qPrintable(QString::number(timer.elapsed())));
        // A tiny width is held to 96 (MIN_WIDTH), never a line per character.
        TextLayoutEngine tiny;
        TextBlockDesc t = longText(600);
        t.width = 1e-30f;
        tiny.layout(t);
        TextLayoutEngine at96;
        at96.layout(longText(600));
        QCOMPARE(tiny.lines().size(), at96.lines().size());
        QVERIFY(tiny.lines().size() < 600 / 2);
    }

    // Task E15: the export's typed-text blocks are laid out on the GUI thread by ExportLayoutPump,
    // which hands the lines back to the waiting export (the test seam stands in for the export).
    void export_pump_answers_queued_blocks()
    {
        ExportLayoutPump pump;
        QSignalSpy laid(&pump, &ExportLayoutPump::laidOutChanged);
        const std::uint64_t handle = paperline::bridge::seam_export_layout_request(
            rust::Str("Synthetic export paragraph"));
        if (handle == 0) {
            QSKIP("built without the test seams");
        }
        QVERIFY(!paperline::bridge::seam_export_layout_answered(handle));
        QCOMPARE(pump.pump(4), 1);
        QCOMPARE(pump.laidOut(), 1);
        QCOMPARE(laid.count(), 1);
        QVERIFY(paperline::bridge::seam_export_layout_answered(handle));
        QCOMPARE(pump.pump(4), 0);
        QCOMPARE(laid.count(), 1);
    }

    void export_pump_says_when_the_layout_left_text_out()
    {
        // E15 review I9: the C++ layout has limits of its own (MAX_RUNS format ranges here), so the
        // export learns of text only Qt's side cut.
        ExportLayoutPump pump;
        const std::string cut = QStringLiteral("a\t").repeated(131072).toStdString();
        const std::uint64_t handle = paperline::bridge::seam_export_layout_request(rust::Str(cut));
        if (handle == 0) {
            QSKIP("built without the test seams");
        }
        const std::uint64_t whole
            = paperline::bridge::seam_export_layout_request(rust::Str("Synthetic paragraph"));
        QTRY_VERIFY(pump.pump(4) == 0);
        QVERIFY(paperline::bridge::seam_export_layout_answered(handle));
        QVERIFY(paperline::bridge::seam_export_layout_truncated(handle));
        QVERIFY(paperline::bridge::seam_export_layout_answered(whole));
        QVERIFY(!paperline::bridge::seam_export_layout_truncated(whole));
    }

    void export_pump_is_idle_without_requests()
    {
        ExportLayoutPump pump;
        QVERIFY(!pump.active());
        QCOMPARE(pump.pump(4), 0);
        QCOMPARE(pump.laidOut(), 0);
    }

    void export_pump_lays_out_on_its_timer_while_active()
    {
        ExportLayoutPump pump;
        QSignalSpy changed(&pump, &ExportLayoutPump::activeChanged);
        pump.setActive(true);
        QVERIFY(pump.active());
        QCOMPARE(changed.count(), 1);
        pump.setActive(true);
        QCOMPARE(changed.count(), 1);
        const std::uint64_t handle
            = paperline::bridge::seam_export_layout_request(rust::Str("Synthetic timed paragraph"));
        if (handle == 0) {
            QSKIP("built without the test seams");
        }
        QTRY_VERIFY(paperline::bridge::seam_export_layout_answered(handle));
        QCOMPARE(pump.laidOut(), 1);
        pump.setActive(false);
        QVERIFY(!pump.active());
        QCOMPARE(changed.count(), 2);
        // Inactive: a queued block waits.
        const std::uint64_t waiting = paperline::bridge::seam_export_layout_request(
            rust::Str("Synthetic waiting paragraph"));
        QTest::qWait(50);
        QVERIFY(!paperline::bridge::seam_export_layout_answered(waiting));
        QCOMPARE(pump.pump(4), 1);
        QVERIFY(paperline::bridge::seam_export_layout_answered(waiting));
    }

    void break_positions_match_the_committed_corpus();
};

void TestTextLayout::break_positions_match_the_committed_corpus()
{
    const QString path
        = QStringLiteral(PAPERLINE_SOURCE_DIR "/tests/cpp/data/textlayout-breaks.txt");
    QStringList produced;
    for (int style : {0, 1, 2, 3}) {
        for (float width : {600.0f, 700.0f, 800.0f, 936.0f, 1000.0f, 1152.0f}) {
            for (quint32 seed = 1; seed <= 8; ++seed) {
                TextLayoutEngine engine;
                TextBlockDesc b;
                b.present = true;
                b.x = -width / 2;
                b.width = width;
                ParagraphDesc p;
                p.style = std::uint8_t(style);
                RunDesc r;
                r.text
                    = rust::String(corpusParagraph(seed * 31 + quint32(style), 60).toStdString());
                p.runs.push_back(std::move(r));
                b.paragraphs.push_back(std::move(p));
                engine.layout(b);
                QStringList starts;
                for (const auto &line : engine.lines()) {
                    starts << QString::number(line.first_char);
                }
                produced << QStringLiteral("%1 %2 %3: %4")
                                .arg(style)
                                .arg(width)
                                .arg(seed)
                                .arg(starts.join(u' '));
            }
        }
    }
    if (qEnvironmentVariable("PAPERLINE_UPDATE_BREAKS") == QLatin1String("1")) {
        QFile out(path);
        QVERIFY(out.open(QIODevice::WriteOnly | QIODevice::Truncate | QIODevice::Text));
        out.write(("# SPDX-License-Identifier: AGPL-3.0-or-later\n# QTextLayout line starts for "
                   "the synthetic corpus (spec §15.7); regenerate with PAPERLINE_UPDATE_BREAKS=1.\n"
            + produced.join(u'\n') + u'\n')
                .toUtf8());
        QSKIP("break positions written");
    }
    QFile in(path);
    QVERIFY2(in.open(QIODevice::ReadOnly | QIODevice::Text),
        "run once with PAPERLINE_UPDATE_BREAKS=1 and commit the file");
    QStringList expected;
    for (const QString &line : QString::fromUtf8(in.readAll()).split(u'\n', Qt::SkipEmptyParts)) {
        if (!line.startsWith(u'#')) {
            expected << line;
        }
    }
    QCOMPARE(produced.size(), expected.size());
    for (int i = 0; i < produced.size(); ++i) {
        QCOMPARE(produced[i], expected[i]);
    }
}

PAPERLINE_TEST_MAIN(TestTextLayout)
#include "tst_textlayout.moc"
