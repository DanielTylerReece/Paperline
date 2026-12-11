// SPDX-License-Identifier: AGPL-3.0-or-later
#include "textlayout.h"

#include <QtCore/QHashFunctions>
#include <QtCore/QList>
#include <QtCore/QTextBoundaryFinder>
#include <QtGui/QFontMetricsF>
#include <QtGui/QTextCharFormat>
#include <QtGui/QTextOption>

#include <algorithm>
#include <cmath>
#include <unordered_map>
#include <utility>

namespace {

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
// DEFAULT_WIDTH, MAX_WIDTH, MAX_COORD, MIN_WIDTH, MAX_PARAGRAPHS, MAX_LINES; pl-render's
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
// back to another font for it (build()).
constexpr char16_t kNotdef = 0xE000;
// The longest stretch without a line-break opportunity laid out word by word. Qt's
// WrapAtWordBoundaryOrAnywhere scans to the end of a word for every line it breaks inside it, so a
// hostile 131,072-character word took 6.6 s on the GUI thread (measured); a paragraph holding a
// longer stretch wraps anywhere instead (as Qt does inside such a word anyway).
constexpr int kMaxWord = 1024;

// The longest stretch of `text` between two line-break opportunities (Qt's own line breaking,
// UAX #14), in UTF-16 units.
int longestWord(const QString &text)
{
    QTextBoundaryFinder breaks(QTextBoundaryFinder::Line, text);
    int longest = 0;
    int last = 0;
    for (qsizetype at = breaks.toNextBoundary(); at != -1; at = breaks.toNextBoundary()) {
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
QString plainText(const rust::String &s, bool serif)
{
    QString t = QString::fromUtf8(s.data(), qsizetype(s.size()));
    for (QChar &c : t) {
        const char16_t u = c.unicode();
        if (u == u'\t') {
            c = QChar(kNotdef);
        } else if (u < 0x20 || u == 0x7F || u == 0x85 || u == 0x2028 || u == 0x2029) {
            c = QLatin1Char(' ');
        } else if (u == 0xAD) {
            c = serif ? QChar(u'-') : QChar(u'\u200B');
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

    // The UTF-16 start of each character plus the end; empty when every character is one unit.
    std::vector<int> charStart;
    float indent = 0.0F;
    int lineCount = 1; // lines it takes (an empty paragraph takes one)
    int linesMade = 0; // lines Qt laid out (counted against kMaxLines)
    bool complete = true; // every character laid out (false past kMaxLines)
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
        const QString t = plainText(run.text, serif);
        if (t.isEmpty()) {
            continue;
        }
        p.runs.push_back({int(p.text.size()), int(t.size()), run.bold, run.italic});
        p.text += t;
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

// Lays out `p` in at most `maxLines` lines (the rest of its text is left out: `p.complete` false).
std::unique_ptr<QTextLayout> build(Paragraph &p, std::size_t maxLines)
{
    auto layout
        = std::make_unique<QTextLayout>(p.text, TextLayoutEngine::font(p.style, false, false));
    QList<QTextLayout::FormatRange> formats;
    formats.reserve(qsizetype(p.runs.size()));
    for (const auto &run : p.runs) {
        const QFont font = TextLayoutEngine::font(p.style, run.bold, run.italic);
        // Each kNotdef (a tab) gets a range of its own whose font never falls back, so Qt draws
        // the face's .notdef as pl-render does; the rest of the run keeps Qt's fallback (§8.9).
        QFont notdef = font;
        notdef.setStyleStrategy(QFont::NoFontMerging);
        int from = run.start;
        const int end = run.start + run.length;
        const auto add = [&formats](int start, int length, const QFont &f) {
            if (length > 0) {
                QTextLayout::FormatRange range;
                range.start = start;
                range.length = length;
                range.format.setFont(f);
                formats.append(range);
            }
        };
        for (int i = run.start; i < end; ++i) {
            if (p.text.at(i) == QChar(kNotdef)) {
                add(from, i - from, font);
                add(i, 1, notdef);
                from = i + 1;
            }
        }
        add(from, end - from, font);
    }
    layout->setFormats(formats);
    QTextOption option;
    option.setWrapMode(longestWord(p.text) > kMaxWord ? QTextOption::WrapAnywhere
                                                      : QTextOption::WrapAtWordBoundaryOrAnywhere);
    // Unhinted, unrounded advances: the layout is in page units and only scaled for the screen,
    // and pl-render's export draws the fonts' design advances too.
    option.setUseDesignMetrics(true);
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
    p.linesMade = k;
    // An empty paragraph (a blank line) still takes one line.
    p.lineCount = std::max(k, 1);
    return layout;
}

} // namespace

TextLayoutEngine::TextLayoutEngine() = default;
TextLayoutEngine::~TextLayoutEngine() = default;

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
            if (oldLayouts[it->second] && old.complete && std::size_t(old.linesMade) <= linesLeft
                && old.sameLayout(p)) {
                layout = std::move(oldLayouts[it->second]);
                p.lineCount = old.lineCount;
                p.linesMade = old.linesMade;
                break;
            }
        }
        if (layout) {
            ++m_hits;
        } else {
            layout = build(p, linesLeft);
            ++m_misses;
        }
        linesLeft -= std::min(linesLeft, std::size_t(p.linesMade));
        m_truncated = m_truncated || !p.complete;
        const StyleRow &s = styleRow(p.style);
        p.top = running + s.topMargin;
        layout->setPosition(QPointF(x, p.top));
        running = p.top + float(p.lineCount) * s.pitch;
        m_layouts.push_back(std::move(layout));
        m_paragraphs.push_back(std::move(p));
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
                d.face = kFaces[p.style][seg.bold ? 1 : 0][seg.italic ? 1 : 0];
                d.text = toRust(QStringView(p.text).sliced(a, b - a));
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
