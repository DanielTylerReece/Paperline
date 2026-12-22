// SPDX-License-Identifier: AGPL-3.0-or-later
#include <QtCore/QFile>
#include <QtGui/QFontInfo>

#include <memory>

#include "test_main.h"
#include "textlayout.h"

// One QBENCHMARK slot per public method of TextLayoutEngine, each asserting its result outside the
// QBENCHMARK loop (M0 N5). The fonts are the bundled ones (TestCore loads them).
namespace {
using paperline::bridge::ParagraphDesc;
using paperline::bridge::RunDesc;
using paperline::bridge::TextBlockDesc;

// Invented syllables, as the committed break corpus (never real text).
QString words(quint32 seed, int count)
{
    static const char *const syllables[]
        = {"ka", "lo", "mi", "ren", "sut", "va", "pe", "dor", "lin", "qua", "te", "brum"};
    QString out;
    for (int w = 0; w < count; ++w) {
        seed = seed * 1664525u + 1013904223u;
        if (w > 0) {
            out += u' ';
        }
        for (int s = 0; s <= int((seed >> 16) % 3u); ++s) {
            seed = seed * 1664525u + 1013904223u;
            out += QLatin1String(syllables[(seed >> 16) % 12u]);
        }
    }
    return out;
}

// A 12-paragraph block of every style (a title, headings, body paragraphs with bold and italic
// runs, lists and checkboxes) with three anchor requests.
TextBlockDesc corpusBlock()
{
    TextBlockDesc b;
    b.present = true;
    b.x = -468.0f;
    b.y = 234.0f;
    b.width = 936.0f;
    const int styles[12] = {0, 1, 3, 3, 2, 3, 4, 4, 5, 5, 6, 6};
    for (int i = 0; i < 12; ++i) {
        ParagraphDesc p;
        p.style = std::uint8_t(styles[i]);
        p.level = std::uint8_t(i == 7 || i == 9 ? 1 : 0);
        p.checked = i == 11;
        for (int r = 0; r < 3; ++r) {
            RunDesc run;
            run.text = rust::String(
                words(quint32(i * 3 + r + 1), styles[i] < 3 ? 4 : 14).toStdString() + " ");
            run.bold = r == 1;
            run.italic = r == 2;
            p.runs.push_back(std::move(run));
        }
        b.paragraphs.push_back(std::move(p));
    }
    for (std::uint32_t g = 0; g < 3; ++g) {
        paperline::bridge::AnchorReq req;
        req.group = g;
        req.paragraph = 2 + 3 * g;
        req.offset = 10;
        req.origin_x = -460.0f;
        b.anchors.push_back(req);
    }
    return b;
}

// The process's peak resident set so far (VmHWM, kB): a slot reports how much its work raised it.
qint64 peakRssKb()
{
    QFile status(QStringLiteral("/proc/self/status"));
    if (!status.open(QIODevice::ReadOnly | QIODevice::Text)) {
        return -1;
    }
    for (const QByteArray &line : status.readAll().split('\n')) {
        if (line.startsWith("VmHWM:")) {
            return line.mid(6).trimmed().split(' ').value(0).toLongLong();
        }
    }
    return -1;
}

// One Body paragraph of one run: `pattern` repeated to `chars` UTF-16 units (BMP patterns only).
TextBlockDesc repeatedParagraph(const QString &pattern, int chars)
{
    TextBlockDesc b;
    b.present = true;
    b.width = 936.0f;
    ParagraphDesc p;
    p.style = 3;
    RunDesc run;
    run.text
        = rust::String(pattern.repeated(chars / int(pattern.size()) + 1).left(chars).toStdString());
    p.runs.push_back(std::move(run));
    b.paragraphs.push_back(std::move(p));
    return b;
}

std::unique_ptr<TextLayoutEngine> laidOut()
{
    auto engine = std::make_unique<TextLayoutEngine>();
    engine->layout(corpusBlock());
    return engine;
}
} // namespace

class BenchTextLayout : public QObject
{
    Q_OBJECT

private slots:
    void bench_layout_cold()
    {
        const TextBlockDesc block = corpusBlock();
        std::size_t lines = 0;
        int misses = 0;
        QBENCHMARK {
            TextLayoutEngine engine;
            engine.layout(block);
            lines = engine.lines().size();
            misses = engine.cacheMisses();
        }
        QCOMPARE(misses, 12);
        QVERIFY(lines > 24); // every paragraph, its markers and its run segments
    }

    void bench_layout_warm()
    {
        const TextBlockDesc block = corpusBlock();
        TextLayoutEngine engine;
        engine.layout(block);
        const int misses = engine.cacheMisses();
        QBENCHMARK {
            engine.layout(block);
        }
        QCOMPARE(engine.cacheMisses(), misses); // all cache hits
        QVERIFY(engine.cacheHits() >= 12);
    }

    void bench_lines()
    {
        const auto engine = laidOut();
        std::size_t n = 0;
        QBENCHMARK {
            n = engine->lines().size();
        }
        QVERIFY(n > 24);
    }

    void bench_anchors()
    {
        const auto engine = laidOut();
        std::size_t n = 0;
        QBENCHMARK {
            n = engine->anchors().size();
        }
        QCOMPARE(n, std::size_t(3));
        QVERIFY(engine->anchors()[1].y > engine->anchors()[0].y);
    }

    void bench_layouts()
    {
        const auto engine = laidOut();
        std::size_t n = 0;
        QBENCHMARK {
            n = engine->layouts().size();
        }
        QCOMPARE(n, std::size_t(12));
    }

    void bench_markerLayouts()
    {
        const auto engine = laidOut();
        std::size_t n = 0;
        QBENCHMARK {
            n = engine->markerLayouts().size();
        }
        QCOMPARE(n, std::size_t(6)); // two bullets, two numbered items, two checkboxes
    }

    void bench_rects()
    {
        const auto engine = laidOut();
        std::vector<QRectF> rects;
        QBENCHMARK {
            rects = engine->rects(3, 5, 60);
        }
        QVERIFY(!rects.empty());
        QVERIFY(rects.front().width() > 0.0);
    }

    void bench_font()
    {
        QFont f;
        QBENCHMARK {
            f = TextLayoutEngine::font(2, false, true);
        }
        QCOMPARE(f.pixelSize(), 36);
        QCOMPARE(QFontInfo(f).styleName(), QStringLiteral("Medium Italic"));
    }

    void bench_stretchClass_data()
    {
        // Representative classes (review R4-M1), each a binary search of the script table: a
        // covered Latin letter, Hebrew and Han (blocks the faces lack), a combining mark the faces
        // map (neutral), and astral code points, one in the table's last rows (plane-2 Han) and
        // one past them (a class of its own). "expected": logic::textstyle's SCRIPTS class.
        QTest::addColumn<uint>("codePoint");
        QTest::addColumn<uint>("expected");
        QTest::newRow("latin") << 0x00E9u << 3u;
        QTest::newRow("hebrew") << 0x05D0u << 7u;
        QTest::newRow("han") << 0x4E2Du << 43u;
        QTest::newRow("combining-mark") << 0x0301u << 0u;
        QTest::newRow("astral-han") << 0x20000u << 46u;
        QTest::newRow("astral-emoji") << 0x1F600u << (16777216u | 0x1F600u);
    }

    void bench_stretchClass()
    {
        QFETCH(uint, codePoint);
        QFETCH(uint, expected);
        const auto c = char32_t(codePoint);
        std::uint32_t cls = 0;
        QBENCHMARK {
            cls = TextLayoutEngine::stretchClass(c);
        }
        QCOMPARE(cls, std::uint32_t(expected));
    }

    void bench_cacheHits()
    {
        auto engine = laidOut();
        engine->layout(corpusBlock());
        int hits = 0;
        QBENCHMARK {
            hits = engine->cacheHits();
        }
        QCOMPARE(hits, 12);
    }

    void bench_cacheMisses()
    {
        const auto engine = laidOut();
        int misses = 0;
        QBENCHMARK {
            misses = engine->cacheMisses();
        }
        QCOMPARE(misses, 12);
    }

    void bench_strikes()
    {
        const auto engine = laidOut();
        std::size_t n = 0;
        QBENCHMARK {
            n = engine->strikes().size();
        }
        QVERIFY(n >= 3); // the checked checkbox's three runs, over one line or more
    }

    void bench_truncated()
    {
        const auto engine = laidOut();
        bool truncated = true;
        QBENCHMARK {
            truncated = engine->truncated();
        }
        QVERIFY(!truncated);
    }

    void bench_layout_at_the_paragraph_limit()
    {
        // The worst case per page the limits allow (E12 review I2): 4,096 list items, each a
        // layout and a marker layout. Measured cold, as a page's first layout is.
        TextBlockDesc b;
        b.present = true;
        b.x = -468.0f;
        b.y = 234.0f;
        b.width = 936.0f;
        for (int i = 0; i < 4096; ++i) {
            ParagraphDesc p;
            p.style = 5;
            RunDesc run;
            run.text = rust::String(words(quint32(i + 1), 8).toStdString());
            p.runs.push_back(std::move(run));
            b.paragraphs.push_back(std::move(p));
        }
        std::size_t layouts = 0;
        bool truncated = true;
        QBENCHMARK {
            TextLayoutEngine engine;
            engine.layout(b);
            layouts = engine.layouts().size();
            truncated = engine.truncated();
        }
        QCOMPARE(layouts, std::size_t(4096));
        QVERIFY(!truncated);
    }

    void bench_layout_at_the_line_limit()
    {
        // One paragraph cut at 16,384 lines (MAX_LINES) at the narrowest width (MIN_WIDTH).
        TextBlockDesc b;
        b.present = true;
        b.width = 96.0f;
        ParagraphDesc p;
        p.style = 3;
        RunDesc run;
        run.text = rust::String(std::string(std::size_t(16384) * 8, 'x'));
        p.runs.push_back(std::move(run));
        b.paragraphs.push_back(std::move(p));
        std::size_t lines = 0;
        QBENCHMARK {
            TextLayoutEngine engine;
            engine.layout(b);
            lines = engine.lines().size();
        }
        QCOMPARE(lines, std::size_t(16384));
    }

    void bench_layout_tab_dense_paragraph()
    {
        // The 262,144-character "a\t" paragraph as Rust hands it over (cut to MAX_RUNS format
        // ranges: 65,536 characters), laid out cold (review R2-I1).
        TextBlockDesc b;
        b.present = true;
        b.width = 936.0f;
        ParagraphDesc p;
        p.style = 3;
        RunDesc run;
        run.text = rust::String(QStringLiteral("a\t").repeated(32768).toStdString());
        p.runs.push_back(std::move(run));
        b.paragraphs.push_back(std::move(p));
        qsizetype ranges = 0;
        const qint64 before = peakRssKb();
        QBENCHMARK {
            TextLayoutEngine engine;
            engine.layout(b);
            ranges = engine.layouts().at(0)->formats().size();
        }
        qInfo("peak RSS raised by %lld kB", peakRssKb() - before);
        QCOMPARE(ranges, qsizetype(65536));
    }

    void bench_layout_tab_dense_paragraph_uncut()
    {
        // The same paragraph whole (262,144 characters) given to C++ directly: its own range budget
        // holds it to 65,536 ranges.
        TextBlockDesc b;
        b.present = true;
        b.width = 936.0f;
        ParagraphDesc p;
        p.style = 3;
        RunDesc run;
        run.text = rust::String(QStringLiteral("a\t").repeated(131072).toStdString());
        p.runs.push_back(std::move(run));
        b.paragraphs.push_back(std::move(p));
        bool truncated = false;
        const qint64 before = peakRssKb();
        QBENCHMARK {
            TextLayoutEngine engine;
            engine.layout(b);
            truncated = engine.truncated();
        }
        qInfo("peak RSS raised by %lld kB", peakRssKb() - before);
        QVERIFY(truncated);
    }

    void bench_layout_mixed_scripts_data()
    {
        // Paragraphs alternating scripts or bidi directions (review R3-M2): Qt splits text into
        // items at every change of script or embedding level and shapes each item on its own.
        // "limit": 262,144 characters (MAX_TEXT_CHARS). "passed-on": what Rust's kept() hands over.
        QTest::addColumn<QString>("pattern");
        QTest::addColumn<int>("chars");
        const struct
        {
            const char *name;
            const char16_t *pattern;
            int passedOn;
        } rows[] = {
            {"latin-hebrew", u"a\u05D0", 65536},
            {"latin-han", u"a\u4E2D", 65536},
            {"latin-arabic", u"a\u0628", 65536},
            {"rtl-digits", u"\u05D01", 65536},
            {"ltr-rtl-digits", u"a1\u05D02", 65536},
            {"latin-greek", u"a\u03B1", 65536},
            {"han-kana", u"\u4E2D\u304B", 65536},
            {"latin-symbol", u"a\u2605", 65536},
            {"latin-only", u"ab", 262144},
        };
        for (const auto &row : rows) {
            QTest::addRow("%s/limit", row.name) << QString::fromUtf16(row.pattern) << 262144;
            QTest::addRow("%s/passed-on", row.name)
                << QString::fromUtf16(row.pattern) << row.passedOn;
        }
    }

    void bench_layout_mixed_scripts()
    {
        QFETCH(QString, pattern);
        QFETCH(int, chars);
        const TextBlockDesc b = repeatedParagraph(pattern, chars);
        std::size_t lines = 0;
        const qint64 before = peakRssKb();
        QBENCHMARK {
            TextLayoutEngine engine;
            engine.layout(b);
            lines = engine.lines().size();
        }
        qInfo("peak RSS raised by %lld kB", peakRssKb() - before);
        QVERIFY(lines > 0);
    }

    void bench_clear()
    {
        const TextBlockDesc block = corpusBlock();
        TextLayoutEngine engine;
        QBENCHMARK {
            engine.layout(block);
            engine.clear();
        }
        QVERIFY(engine.lines().empty());
        QVERIFY(engine.layouts().empty());
    }

    // An engine and its destruction, with nothing laid out (E17: the constructor's slot).
    void bench_constructor()
    {
        bool empty = false;
        QBENCHMARK {
            TextLayoutEngine engine;
            empty = engine.lines().empty() && engine.layouts().empty() && !engine.truncated();
        }
        QVERIFY(empty);
    }

    // ExportLayoutPump (Task E15): one slot per public method, each asserting its result.
    void bench_ExportLayoutPump_constructor()
    {
        bool idle = false;
        QBENCHMARK {
            ExportLayoutPump pump;
            idle = !pump.active() && pump.laidOut() == 0;
        }
        QVERIFY(idle);
    }

    void bench_ExportLayoutPump_active()
    {
        ExportLayoutPump pump;
        pump.setActive(true);
        bool active = false;
        QBENCHMARK {
            active = pump.active();
        }
        pump.setActive(false);
        QVERIFY(active);
    }

    void bench_ExportLayoutPump_setActive()
    {
        ExportLayoutPump pump;
        QBENCHMARK {
            pump.setActive(true);
            pump.setActive(false);
        }
        QVERIFY(!pump.active());
    }

    void bench_ExportLayoutPump_laidOut()
    {
        ExportLayoutPump pump;
        int laid = -1;
        QBENCHMARK {
            laid = pump.laidOut();
        }
        QCOMPARE(laid, 0);
    }

    // One queued one-paragraph block per iteration (the test seam queues it, as an export would).
    void bench_ExportLayoutPump_pump()
    {
        if (paperline::bridge::seam_export_layout_request(rust::Str("probe")) == 0) {
            QSKIP("built without the test seams");
        }
        ExportLayoutPump pump;
        QCOMPARE(pump.pump(4), 1);
        const QString paragraph = words(7, 40);
        int laid = 0;
        int iterations = 0;
        QBENCHMARK {
            paperline::bridge::seam_export_layout_request(rust::Str(paragraph.toStdString()));
            laid += pump.pump(4);
            ++iterations;
        }
        QCOMPARE(laid, iterations);
        QCOMPARE(pump.laidOut(), iterations + 1);
    }
};

PAPERLINE_TEST_MAIN(BenchTextLayout)
#include "tst_textlayout_bench.moc"
