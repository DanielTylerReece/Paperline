// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once

#include <QtCore/QPointF>
#include <QtCore/QRectF>
#include <QtCore/QString>
#include <QtGui/QFont>
#include <QtGui/QTextLayout>

#include <cstddef>
#include <cstdint>
#include <memory>
#include <vector>

#include "pl_bridge/src/canvas.cxxqt.h"

// Typed-text layout (spec §5.4, §8.9; Task E12): Qt lays out the lines, Rust receives them as
// positioned lines (index deviation "Qt lays out lines"). The tablet's style table is forced in
// code (logic::textstyle, crates/pl-logic/src/logic/textstyle.rs, carries the same table): pixel
// sizes, line pitch, block margins, indent and text width; only glyph shapes, advances and kerning
// come from the bundled static fonts (decision #26). Everything is in page units.
//
// Character offsets (AnchorReq.offset, TextLineDesc.first_char/char_count, rects) count Unicode
// scalar values, as Rust's TextHit does, never QString's UTF-16 units. Typed text is laid out as
// plain text: nothing in it is read as markup.
//
// Paragraph layouts are cached and reused while a paragraph's text, formatting, style and the
// block width stay the same (spec §5.4 "invalidated per paragraph"). GUI thread only; the render
// thread may read layouts() and markerLayouts() inside updatePaintNode while the GUI thread is
// blocked.
class TextLayoutEngine
{
public:
    TextLayoutEngine();
    ~TextLayoutEngine();
    TextLayoutEngine(const TextLayoutEngine &) = delete;
    TextLayoutEngine &operator=(const TextLayoutEngine &) = delete;

    // Lays out `block` (its paragraphs, list markers and anchor requests), reusing the layouts of
    // unchanged paragraphs.
    void layout(const paperline::bridge::TextBlockDesc &block);
    // The laid-out lines: per paragraph its list marker (char_count 0) then one entry per run
    // segment of each line, in reading order.
    const std::vector<paperline::bridge::TextLineDesc> &lines() const;
    // One position per anchor request: x is the request's origin_x, y the top of the line holding
    // the character, or 0 for a character the layout does not have (C10a's fallback).
    const std::vector<paperline::bridge::AnchorPos> &anchors() const;
    // One layout per paragraph, positioned in page units (QTextLayout::position() is the
    // paragraph's origin; its lines sit at the indent and multiples of the pitch).
    const std::vector<std::unique_ptr<QTextLayout>> &layouts() const;
    // One layout per list paragraph: its marker (•, <n>., ☐ or ☑), positioned in page units with
    // its baseline on the paragraph's first baseline.
    const std::vector<std::unique_ptr<QTextLayout>> &markerLayouts() const;
    // The rectangles (page units, one per covered line, the line's pitch high) of characters
    // `start .. start + length` of paragraph `paragraph`: typed-text find highlights (E13).
    std::vector<QRectF> rects(int paragraph, int start, int length) const;
    // The strike bars of the struck lines (checked checkboxes), page units, one per run segment:
    // pl-render's bar (its STRIKE_CENTRE above the baseline, 2 × STRIKE_HALF thick, in units of
    // the font size) from the segment's start to its end, as export draws it.
    const std::vector<QRectF> &strikes() const;
    // Text past the paragraph, line or stretch limits (logic::textstyle::{MAX_PARAGRAPHS,
    // MAX_LINES, MAX_RUNS}) was not laid out by the last layout().
    bool truncated() const;
    // The font of style `code` (0 Title, 1 Subheading, 2 Subheading 2, 3 Body, 4-6 as Body).
    static QFont font(int code, bool bold, bool italic);
    // The stretch class of code point `c` (logic::textstyle's SCRIPTS: 0 neutral, 1 digit, 2 tab,
    // 3-5 letters every bundled face maps, 6-63 blocks they do not, else 16777216 + `c`).
    static std::uint32_t stretchClass(char32_t c);
    // Paragraph layouts reused from the cache, and built, since the engine was made.
    int cacheHits() const;
    int cacheMisses() const;
    // Drops the layout and the cache (the counters keep counting).
    void clear();

    // One laid-out paragraph (defined in textlayout.cpp).
    struct Paragraph;

private:
    std::vector<std::unique_ptr<QTextLayout>> m_layouts;
    std::vector<Paragraph> m_paragraphs;
    std::vector<std::unique_ptr<QTextLayout>> m_markers;
    std::vector<paperline::bridge::TextLineDesc> m_lines;
    std::vector<paperline::bridge::AnchorPos> m_anchors;
    std::vector<QRectF> m_strikes;
    bool m_truncated = false;
    int m_hits = 0;
    int m_misses = 0;
};

#include <QtCore/QObject>
#include <QtCore/QTimer>
#include <QtQml/qqmlregistration.h>

// Lays out, on the GUI thread, the typed-text blocks an export is waiting for (Task E15; the index
// deviation "Qt lays out lines"): at most maxBlocks per call, four per 16 ms tick while active. A
// call stops early once it has used kPumpBudgetMs (a block at the text limits takes a good part of
// a frame, so a tick lays out one large block or a few small ones). The main window holds the one
// that runs, so it lives as long as the app (E15 review I1).
class ExportLayoutPump : public QObject
{
    Q_OBJECT
    QML_ELEMENT
    Q_PROPERTY(bool active READ active WRITE setActive NOTIFY activeChanged)
    Q_PROPERTY(int laidOut READ laidOut NOTIFY laidOutChanged)

public:
    explicit ExportLayoutPump(QObject *parent = nullptr);
    bool active() const;
    void setActive(bool active);
    int laidOut() const;
    Q_INVOKABLE int pump(int maxBlocks);

signals:
    void activeChanged();
    void laidOutChanged();

private:
    QTimer m_timer;
    TextLayoutEngine m_engine;
    int m_laidOut = 0;
};
