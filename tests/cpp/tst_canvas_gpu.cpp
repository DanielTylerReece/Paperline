// SPDX-License-Identifier: AGPL-3.0-or-later
#include <QtCore/QDir>
#include <QtGui/QImage>
#include <QtQuick/QQuickWindow>
#include <QtTest/QSignalSpy>

#include <cmath>
#include <cstdint>
#include <memory>

#include "pagecanvas.h"
#include "test_main.h"

namespace {
// The notebook, the PDF (612 x 792 pt) and the EPUB (its PDF 445 x 594 pt) of
// seam_library(9, 1, 1, 1, 0); crates/pl_bridge/src/canvas.rs pins them
// (the_cpp_canvas_tests_name_the_seam_documents).
const char *const kSeamNotebook9 = "e58df79a-c22c-428e-96e6-cb5b24d76a2d";
const char *const kSeamPdf9 = "88b38eb0-12ab-4c26-9e36-a68577a50ede";
const char *const kSeamEpub9 = "beacdb1e-6f14-46d9-8908-2bca4ac9c3df";
// The image document seam_library adds with the seed bit kWithImages (crates/pl_bridge/src/
// app_core/seams.rs image_document; canvas.rs pins its id and checks pl-render's raster of it at
// the regions below): a stroke, image A (left half red, right half green) at x -300..300,
// y 400..800, a stroke, image B (top half blue, bottom half yellow) over A's lower right quarter at
// x 100..500, y 600..1000, and A again at x -500..-200, y 1200..1400.
const char *const kSeamImages = "1ba70726-7053-405c-bb1d-35c0ced29b0e";
constexpr std::uint64_t kWithImages = std::uint64_t(1) << 63;
// The typed-text document seam_library adds with the seed bit kWithTypedText (E12; seams.rs
// typed_text_document, canvas.rs pins the id): every paragraph style on page 1, an unchecked
// ("Open task", paragraph 8) and a checked ("Done task", paragraph 9) checkbox, and one group
// anchored at x -460 to the bullet paragraph (paragraph 4).
const char *const kSeamTypedText = "270e9702-2c08-410e-8387-01bd078e2378";
constexpr std::uint64_t kWithTypedText = std::uint64_t(1) << 62;
const QColor kRed(220, 40, 40);
const QColor kGreen(40, 160, 40);
const QColor kBlue(40, 60, 220);
const QColor kYellow(230, 200, 30);
// Page units per point (pl-render geom UNITS_PER_PT).
constexpr qreal kUnitsPerPt = 226.0 / 72.0;
// The desk around the page: anything but white.
const QColor kDesk(0xE9, 0xE6, 0xDF);

class TestCanvas : public PageCanvas
{
public:
    using PageCanvas::gpuGeneration;
    using PageCanvas::gpuTileCount;
    using PageCanvas::imageNodeCount;
    using PageCanvas::imagesUploaded;
    using PageCanvas::inkBatches;
    using PageCanvas::maxUploadsInOneFrame;
    using PageCanvas::pinnedTileBytes;
    using PageCanvas::releaseResources;
    using PageCanvas::tileLevel;
    using PageCanvas::tileMatrix;
    using PageCanvas::tilesUploaded;
    // E12.
    using PageCanvas::anchorOffsets;
    using PageCanvas::setAnchorOffset;
    using PageCanvas::textDrawn;
    using PageCanvas::textLayout;
};

// A 600 × 800 window holding one canvas.
struct View
{
    QQuickWindow window;
    std::unique_ptr<TestCanvas> canvas;

    void create(quint64 session)
    {
        window.setColor(kDesk);
        window.resize(600, 800);
        canvas = std::make_unique<TestCanvas>();
        canvas->setParentItem(window.contentItem());
        canvas->setSize(QSizeF(600, 800));
        canvas->setSessionId(session);
    }
    bool show()
    {
        window.show();
        return QTest::qWaitForWindowExposed(&window);
    }
    QImage grab()
    {
        canvas->update(); // a seam session has no renderReady signal
        return window.grabWindow();
    }
    // Waits until the tiles on the GPU stop changing (one count kept for `quiet` frames).
    int settledTiles(int quiet = 6)
    {
        int last = -1;
        int same = 0;
        for (int i = 0; i < 400 && same < quiet; ++i) {
            grab();
            const int now = canvas->gpuTileCount();
            same = now == last ? same + 1 : 0;
            last = now;
            QTest::qWait(20);
        }
        return last;
    }
};

int darkInPage(const QImage &image, const QRectF &page)
{
    int dark = 0;
    const QRect r = page.toAlignedRect().intersected(image.rect()).adjusted(3, 3, -3, -3);
    for (int y = r.top(); y <= r.bottom(); ++y) {
        for (int x = r.left(); x <= r.right(); ++x) {
            dark += qGray(image.pixel(x, y)) < 128 ? 1 : 0;
        }
    }
    return dark;
}

// A 5 x 5 grid over `region` (page units) as drawn in `image`: how many grid points fall inside
// the window, and how many of those are within 12 of `colour` in every channel.
struct Share
{
    int visible = 0;
    int matching = 0;
};

Share shareOf(
    const QImage &image, const PageCanvas &canvas, const QRectF &region, const QColor &colour)
{
    Share share;
    for (int i = 0; i < 5; ++i) {
        for (int j = 0; j < 5; ++j) {
            const QPointF page(
                region.left() + region.width() * i / 4.0, region.top() + region.height() * j / 4.0);
            const QPoint p = (canvas.pageToItem(page) * image.devicePixelRatio()).toPoint();
            if (!image.rect().contains(p)) {
                continue;
            }
            ++share.visible;
            const QColor c = image.pixelColor(p);
            if (std::abs(c.red() - colour.red()) <= 12 && std::abs(c.green() - colour.green()) <= 12
                && std::abs(c.blue() - colour.blue()) <= 12) {
                ++share.matching;
            }
        }
    }
    return share;
}

// At least `minVisible` grid points of `region` are in the window, and 80 % of those show
// `colour` (a stroke of the page may cross a few).
bool shows(const QImage &image, const PageCanvas &canvas, const QRectF &region,
    const QColor &colour, int minVisible = 25)
{
    const Share share = shareOf(image, canvas, region, colour);
    return share.visible >= minVisible && share.matching * 5 >= share.visible * 4;
}

// Image A's halves, B's halves and B over A, in page units (10 units inside each edge).
const QRectF kALeft(QPointF(-290, 410), QPointF(-10, 790));
const QRectF kARightAboveB(QPointF(10, 410), QPointF(290, 590));
const QRectF kBOverA(QPointF(110, 610), QPointF(290, 790));
const QRectF kBTopBesideA(QPointF(310, 610), QPointF(490, 790));
const QRectF kBBottom(QPointF(110, 810), QPointF(490, 990));
const QRectF kA2Left(QPointF(-490, 1210), QPointF(-360, 1390));
const QRectF kA2Right(QPointF(-340, 1210), QPointF(-210, 1390));
// Beside A: left of it and above it.
const QRectF kLeftOfA(QPointF(-360, 410), QPointF(-320, 790));
const QRectF kAboveA(QPointF(-290, 340), QPointF(290, 380));

// Every region of the image document shows its colour.
bool showsTheImages(const QImage &image, const PageCanvas &canvas)
{
    return shows(image, canvas, kALeft, kRed) && shows(image, canvas, kARightAboveB, kGreen)
        && shows(image, canvas, kBOverA, kBlue) && shows(image, canvas, kBTopBesideA, kBlue)
        && shows(image, canvas, kBBottom, kYellow) && shows(image, canvas, kA2Left, kRed)
        && shows(image, canvas, kA2Right, kGreen);
}

// The fraction of pixels whose channels differ by more than 8.
double differing(const QImage &a, const QImage &b)
{
    if (a.size() != b.size()) {
        return 1.0;
    }
    qint64 differ = 0;
    for (int y = 0; y < a.height(); ++y) {
        for (int x = 0; x < a.width(); ++x) {
            const QRgb p = a.pixel(x, y);
            const QRgb q = b.pixel(x, y);
            if (std::abs(qRed(p) - qRed(q)) > 8 || std::abs(qGreen(p) - qGreen(q)) > 8
                || std::abs(qBlue(p) - qBlue(q)) > 8) {
                ++differ;
            }
        }
    }
    return double(differ) / (double(a.width()) * a.height());
}
} // namespace

class TestCanvasGpu : public QObject
{
    Q_OBJECT

    quint64 m_notebook = 0;
    quint64 m_pdf = 0;
    quint64 m_epub = 0;
    quint64 m_images = 0;
    quint64 m_typed = 0;

private slots:
    void initTestCase()
    {
        if (!property("gpu").toBool()) {
            QSKIP("pixel tests run under scripts/test-gpu.sh");
        }
        // The seed bits add the image and typed-text documents; the others keep their ids.
        QVERIFY(paperline::bridge::seam_library(9 | kWithImages | kWithTypedText, 1, 1, 1, 0));
        m_notebook = paperline::bridge::seam_session(kSeamNotebook9);
        m_pdf = paperline::bridge::seam_session(kSeamPdf9);
        m_epub = paperline::bridge::seam_session(kSeamEpub9);
        m_images = paperline::bridge::seam_session(kSeamImages);
        m_typed = paperline::bridge::seam_session(kSeamTypedText);
        QVERIFY(m_notebook != 0 && m_pdf != 0 && m_epub != 0 && m_images != 0 && m_typed != 0);
    }

    void a_notebook_page_shows_its_ink()
    {
        View view;
        view.create(m_notebook);
        QVERIFY(view.show());
        QImage image;
        QTRY_VERIFY_WITH_TIMEOUT(
            (image = view.grab(), darkInPage(image, view.canvas->pageRect()) > 20), 20000);
        const QRectF page = view.canvas->pageRect();
        // White paper on the desk.
        QCOMPARE(image.pixelColor(QPoint(5, 5)), kDesk);
        QVERIFY(qGray(image.pixel(page.center().toPoint() + QPoint(0, int(page.height() / 2 - 6))))
            > 150);
        if (qEnvironmentVariable("PAPERLINE_SAVE_GRABS") == QLatin1String("1")) {
            const QString path = QDir(QCoreApplication::applicationDirPath())
                                     .absoluteFilePath(QStringLiteral("../canvas-notebook.png"));
            QVERIFY(image.save(path));
            qInfo("saved %s", qPrintable(path));
        }
    }

    void a_pdf_page_shows_its_tile()
    {
        View view;
        view.create(m_pdf);
        QVERIFY(view.show());
        // The synthetic page's grey bar (0.85 g, 36 pt from the bottom, 24 pt high) at its centre.
        const QPointF bar(0.0, (792.0 - 48.0) * kUnitsPerPt);
        QTRY_VERIFY_WITH_TIMEOUT(
            [&] {
                const QImage image = view.grab();
                const QPoint p = view.canvas->pageToItem(bar).toPoint();
                return std::abs(qGray(image.pixel(p)) - 217) <= 10;
            }(),
            20000);
        const QImage image = view.grab();
        const QPoint above = view.canvas->pageToItem(bar - QPointF(0, 40 * kUnitsPerPt)).toPoint();
        QVERIFY2(qGray(image.pixel(above)) > 245, "white page above the bar");
        if (qEnvironmentVariable("PAPERLINE_SAVE_GRABS") == QLatin1String("1")) {
            QVERIFY(image.save(QDir(QCoreApplication::applicationDirPath())
                    .absoluteFilePath(QStringLiteral("../canvas-pdf.png"))));
        }
    }

    void tiles_upload_at_most_eight_per_frame()
    {
        View view;
        view.create(m_pdf);
        view.canvas->zoomReset(); // level 0: 4 × 5 tiles of 512 px
        // Let the pool render the view and its prefetch before the first frame.
        QTest::qWait(3000);
        QSignalSpy frames(&view.window, &QQuickWindow::frameSwapped);
        QVERIFY(view.show());
        const int tiles = view.settledTiles();
        QVERIFY2(tiles > 8, qPrintable(QString::number(tiles)));
        QCOMPARE(view.canvas->maxUploadsInOneFrame(), 8);
        QVERIFY(frames.count() >= (tiles + 7) / 8);
        // Review M6: what stays pinned is within the GPU budget.
        QVERIFY(view.canvas->pinnedTileBytes() > 0);
        QVERIFY(view.canvas->pinnedTileBytes() <= qint64(192) << 20);
    }

    void tiles_follow_the_page_width_at_one_level()
    {
        // Review I2: the PDF (612 pt wide) and then the EPUB's PDF (445 pt) at one zoom, so one
        // tile level: the tile container's matrix follows the page's width, and the grey bar's
        // right end (36 pt from the page's right edge) is where the page puts it. With the
        // matrix of the wider page, the raster would sit 83.5 pt to the left (white there).
        View view;
        view.create(m_pdf);
        view.canvas->zoomReset();
        for (int k = 0; k < 5; ++k) {
            view.canvas->zoomOut(); // 1.25^-5: both pages fit the view
        }
        QVERIFY(view.show());
        QVERIFY(view.settledTiles() > 0);
        const int level = view.canvas->tileLevel();
        view.canvas->setSessionId(m_epub);
        QCOMPARE(view.canvas->fitMode(), QStringLiteral("none"));
        QCOMPARE(view.canvas->tileLevel(), level);
        const QPointF probe(
            (445.0 - 36.0 - 12.0 - 222.5) * kUnitsPerPt, (594.0 - 48.0) * kUnitsPerPt);
        QTRY_VERIFY_WITH_TIMEOUT(
            [&] {
                const QImage image = view.grab();
                const QPoint p
                    = (view.canvas->pageToItem(probe) * image.devicePixelRatio()).toPoint();
                return std::abs(qGray(image.pixel(p)) - 217) <= 10;
            }(),
            20000);
        const float s = float(std::pow(1.25, level));
        QMatrix4x4 expected;
        expected.translate(float(-445.0 * kUnitsPerPt / 2.0), 0.0F);
        expected.scale(1.0F / s, 1.0F / s);
        const QMatrix4x4 got = view.canvas->tileMatrix();
        QVERIFY2(std::abs(got(0, 3) - expected(0, 3)) < 0.05F
                && std::abs(got(0, 0) - expected(0, 0)) < 1e-4F,
            qPrintable(QStringLiteral("x %1 vs %2").arg(got(0, 3)).arg(expected(0, 3))));
    }

    void zoom_rerenders_sharper_after_settle()
    {
        View view;
        view.create(m_pdf);
        QVERIFY(view.show());
        const int before = view.settledTiles();
        QVERIFY(before > 0);
        view.canvas->zoomIn();
        view.canvas->zoomIn();
        view.canvas->zoomIn(); // × 1.95: two levels finer
        QTest::qWait(150); // the settle timer (SETTLE_MS = 100) has fired
        QTRY_VERIFY_WITH_TIMEOUT(view.settledTiles(3) > before, 20000);
    }

    void an_image_draws_at_its_quad()
    {
        // Review round 4: the ink job decodes the page's assets (pl-render) and PageCanvas draws
        // them from the moved pixels, each placement at its quad, the right way up.
        View view;
        view.create(m_images);
        QVERIFY(view.show());
        QImage image;
        QTRY_VERIFY_WITH_TIMEOUT((image = view.grab(), showsTheImages(image, *view.canvas)), 20000);
        QVERIFY(shows(image, *view.canvas, kALeft, kRed));
        QVERIFY(shows(image, *view.canvas, kARightAboveB, kGreen));
        // Nothing of A outside its quad.
        for (const QRectF &beside : {kLeftOfA, kAboveA}) {
            QCOMPARE(shareOf(image, *view.canvas, beside, kRed).matching, 0);
            QCOMPARE(shareOf(image, *view.canvas, beside, kGreen).matching, 0);
        }
        // A placed twice: one texture per asset, one node per placement.
        QVERIFY(shows(image, *view.canvas, kA2Left, kRed));
        QVERIFY(shows(image, *view.canvas, kA2Right, kGreen));
        QCOMPARE(view.canvas->imagesUploaded(), 2);
        QCOMPARE(view.canvas->imageNodeCount(), 3);
        if (qEnvironmentVariable("PAPERLINE_SAVE_GRABS") == QLatin1String("1")) {
            QVERIFY(image.save(QDir(QCoreApplication::applicationDirPath())
                    .absoluteFilePath(QStringLiteral("../canvas-images.png"))));
        }
    }

    void two_images_draw_in_z_order()
    {
        // B comes after A in the page's z-order: where they overlap, B shows.
        View view;
        view.create(m_images);
        QVERIFY(view.show());
        QImage image;
        QTRY_VERIFY_WITH_TIMEOUT((image = view.grab(), showsTheImages(image, *view.canvas)), 20000);
        QVERIFY(shows(image, *view.canvas, kBOverA, kBlue));
        QCOMPARE(shareOf(image, *view.canvas, kBOverA, kGreen).matching, 0);
        QVERIFY(shows(image, *view.canvas, kBTopBesideA, kBlue));
        QVERIFY(shows(image, *view.canvas, kBBottom, kYellow));
        QVERIFY(shows(image, *view.canvas, kALeft, kRed));
    }

    void images_stay_drawn_after_a_zoom_past_two()
    {
        // Past x2 the ink is tessellated again (a new ink job): the images it keeps keep their
        // textures, so nothing is decoded or uploaded again, and they stay drawn.
        View view;
        view.create(m_images);
        QVERIFY(view.show());
        QTRY_VERIFY_WITH_TIMEOUT(showsTheImages(view.grab(), *view.canvas), 20000);
        const int batches = view.canvas->inkBatches();
        const int uploaded = view.canvas->imagesUploaded();
        QCOMPARE(uploaded, 2);
        view.canvas->zoomAt(2.5, view.canvas->pageToItem(QPointF(200, 700)));
        QTRY_VERIFY_WITH_TIMEOUT((view.grab(), view.canvas->inkBatches() > batches), 20000);
        QImage image;
        QTRY_VERIFY_WITH_TIMEOUT((image = view.grab(),
                                     shows(image, *view.canvas, kBOverA, kBlue)
                                         && shows(image, *view.canvas, kARightAboveB, kGreen, 10)
                                         && shows(image, *view.canvas, kBBottom, kYellow, 10)
                                         && shows(image, *view.canvas, kALeft, kRed, 10)),
            20000);
        // A few more frames: the job's last image publish changes nothing.
        for (int i = 0; i < 10; ++i) {
            image = view.grab();
            QTest::qWait(20);
        }
        QVERIFY(shows(image, *view.canvas, kBOverA, kBlue));
        QCOMPARE(view.canvas->imagesUploaded(), uploaded);
        QCOMPARE(view.canvas->imageNodeCount(), 3);
    }

    void images_return_after_release_resources()
    {
        // A device loss drops the textures and the decoded pixels are gone: the next ink job
        // decodes the assets again and they are drawn from new textures.
        View view;
        view.create(m_images);
        QVERIFY(view.show());
        QTRY_VERIFY_WITH_TIMEOUT(showsTheImages(view.grab(), *view.canvas), 20000);
        const int uploaded = view.canvas->imagesUploaded();
        const int generation = view.canvas->gpuGeneration();
        view.canvas->releaseResources();
        QTRY_VERIFY_WITH_TIMEOUT((view.grab(), view.canvas->gpuGeneration() > generation), 20000);
        QTRY_VERIFY_WITH_TIMEOUT(showsTheImages(view.grab(), *view.canvas), 20000);
        QCOMPARE(view.canvas->imagesUploaded(), uploaded + 2);
        QCOMPARE(view.canvas->imageNodeCount(), 3);
    }

    void a_canvas_made_again_for_a_session_gets_its_tiles()
    {
        // E10 review: the render pool keeps one view epoch per document, never lowers it and
        // drops requests made under an older one. A canvas made again for a session an earlier
        // canvas paged through starts above that epoch, so its first tiles come. The EPUB's PDF
        // has 10 pages or more.
        {
            View first;
            first.create(m_epub);
            QVERIFY(first.show());
            for (int page : {1, 2, 3}) {
                first.canvas->setPage(page);
                QCOMPARE(first.canvas->page(), page);
                QVERIFY(first.settledTiles() > 0);
            }
        }
        View second;
        second.create(m_epub);
        QCOMPARE(second.canvas->page(), 0);
        QVERIFY(second.show());
        // The synthetic page's grey bar (36 pt from the bottom, 24 pt high) at its centre.
        const QPointF bar(0.0, (594.0 - 48.0) * kUnitsPerPt);
        QTRY_VERIFY_WITH_TIMEOUT(
            [&] {
                const QImage image = second.grab();
                const QPoint p
                    = (second.canvas->pageToItem(bar) * image.devicePixelRatio()).toPoint();
                return std::abs(qGray(image.pixel(p)) - 217) <= 10;
            }(),
            20000);
        QVERIFY(second.canvas->gpuTileCount() > 0);
    }

    void device_loss_redraws()
    {
        View view;
        view.create(m_pdf);
        QVERIFY(view.show());
        const int tiles = view.settledTiles();
        QVERIFY(tiles > 0);
        const QImage before = view.grab();
        const int uploaded = view.canvas->tilesUploaded();
        const int generation = view.canvas->gpuGeneration();
        view.canvas->releaseResources();
        QTRY_VERIFY_WITH_TIMEOUT(differing(view.grab(), before) <= 0.01, 20000);
        QVERIFY(view.canvas->gpuTileCount() > 0);
        // Review M4: the same picture comes from new nodes and newly uploaded textures (a release
        // that did nothing would also redraw the same picture).
        QVERIFY(view.canvas->gpuGeneration() > generation);
        QVERIFY2(view.canvas->tilesUploaded() >= uploaded + tiles,
            qPrintable(QStringLiteral("%1 -> %2 for %3 tiles")
                    .arg(uploaded)
                    .arg(view.canvas->tilesUploaded())
                    .arg(tiles)));
    }

    void typed_text_draws_its_lines_strike_bars_and_anchored_ink()
    {
        // E12 (review M6): what the text layout draws, on the GPU. A seam session has no
        // renderReady signal, so the test polishes as the session would.
        View view;
        view.create(m_typed);
        QVERIFY(view.show());
        TestCanvas &canvas = *view.canvas;
        const auto settle = [&] {
            QImage image;
            for (int i = 0; i < 12; ++i) {
                canvas.polish();
                image = view.grab();
                QTest::qWait(20);
            }
            return image;
        };
        QTRY_VERIFY_WITH_TIMEOUT(
            (canvas.polish(), view.grab(),
                canvas.textDrawn() && canvas.textLayout().layouts().size() == 10
                    && !canvas.anchorOffsets().isEmpty()),
            20000);
        QImage image = settle();
        const qreal dpr = image.devicePixelRatio();
        const auto pixel = [&](const QImage &img, QPointF page) {
            const QPoint p = (canvas.pageToItem(page) * dpr).toPoint();
            return img.rect().contains(p) ? img.pixelColor(p) : QColor(Qt::white);
        };
        // The pixels of `page` (page units) darker than `gray`, and the darkest of them.
        const auto darkIn = [&](const QImage &img, const QRectF &page, int gray) {
            const QRect r = QRectF(canvas.pageToItem(page.topLeft()) * dpr,
                canvas.pageToItem(page.bottomRight()) * dpr)
                                .toAlignedRect()
                                .intersected(img.rect());
            int count = 0;
            QColor darkest(Qt::white);
            for (int y = r.top(); y <= r.bottom(); ++y) {
                for (int x = r.left(); x <= r.right(); ++x) {
                    const QColor c = img.pixelColor(x, y);
                    if (qGray(c.rgb()) < gray) {
                        ++count;
                    }
                    if (qGray(c.rgb()) < qGray(darkest.rgb())) {
                        darkest = c;
                    }
                }
            }
            return std::pair{count, darkest};
        };
        // 1. Every text line is drawn where the layout put it, in the canvas's paperInk.
        const auto &lines = canvas.textLayout().lines();
        for (const auto &l : lines) {
            if (l.char_count == 0) {
                continue;
            }
            const QRectF box(QPointF(l.x, l.baseline_y - l.size_px * 0.6),
                QPointF(l.x + l.size_px * 2.0f, l.baseline_y));
            const auto [count, darkest] = darkIn(image, box, 160);
            QVERIFY2(
                count > 3, qPrintable(QStringLiteral("line %1: %2").arg(l.paragraph).arg(count)));
        }
        // The most common fully covered colour of the title's glyphs (a stroke crossing them is
        // black, not paperInk).
        const auto &title = lines.front();
        QHash<QRgb, int> inks;
        {
            const QRectF box(QPointF(title.x, title.baseline_y - 40.0f),
                QPointF(title.x + 300.0f, title.baseline_y));
            const QRect r = QRectF(
                canvas.pageToItem(box.topLeft()) * dpr, canvas.pageToItem(box.bottomRight()) * dpr)
                                .toAlignedRect()
                                .intersected(image.rect());
            for (int y = r.top(); y <= r.bottom(); ++y) {
                for (int x = r.left(); x <= r.right(); ++x) {
                    if (qGray(image.pixel(x, y)) < 64) {
                        ++inks[image.pixel(x, y)];
                    }
                }
            }
        }
        QVERIFY(!inks.isEmpty());
        QRgb common = inks.constBegin().key();
        for (auto it = inks.constBegin(); it != inks.constEnd(); ++it) {
            common = it.value() > inks.value(common) ? it.key() : common;
        }
        const QColor titleInk(common);
        QVERIFY2(std::abs(titleInk.red() - canvas.paperInk().red()) <= 10
                && std::abs(titleInk.green() - canvas.paperInk().green()) <= 10
                && std::abs(titleInk.blue() - canvas.paperInk().blue()) <= 10,
            qPrintable(titleInk.name()));
        // Above the text block and left of the text origin: paper.
        QCOMPARE(darkIn(image, QRectF(QPointF(-660, 240), QPointF(-480, 300)), 200).first, 0);
        // 2. The anchored group is drawn at (origin_x, line top): moving its offset to the identity
        // moves exactly its ink; that ink, shifted back by the offset, is where the canvas drew it.
        const QPointF offset = canvas.anchorOffsets().value(0);
        QCOMPARE(offset.x(), -460.0);
        canvas.setAnchorOffset(0, QPointF(0.0, 0.0));
        const QImage moved = settle();
        int samples = 0;
        int matching = 0;
        for (int y = 0; y < moved.height(); y += 2) {
            for (int x = 0; x < moved.width(); x += 2) {
                if (qGray(moved.pixel(x, y)) >= 128 || qGray(image.pixel(x, y)) < 200) {
                    continue; // only ink that appeared with the identity offset
                }
                const QPointF page = canvas.itemToPage(QPointF(x, y) / dpr);
                ++samples;
                matching += qGray(pixel(image, page + offset).rgb()) < 200 ? 1 : 0;
            }
        }
        QVERIFY2(samples > 10, qPrintable(QString::number(samples)));
        QVERIFY2(matching * 10 >= samples * 8,
            qPrintable(QStringLiteral("%1 of %2").arg(matching).arg(samples)));
        canvas.setAnchorOffset(0, offset);
        QVERIFY(differing(settle(), image) <= 0.001);
        // 3. The checked checkbox carries pl-render's strike bar (0.3 of the size above the
        // baseline, 0.05 thick), the unchecked one none: in the gap between its two words.
        const auto gapOf = [&](std::uint32_t paragraph) {
            for (const auto &l : lines) {
                if (l.paragraph == paragraph && l.char_count > 0) {
                    const QRectF space = canvas.textLayout().rects(int(paragraph), 4, 1).at(0);
                    return std::pair{space, l.baseline_y};
                }
            }
            return std::pair{QRectF(), 0.0f};
        };
        const auto [doneGap, doneBaseline] = gapOf(9);
        const auto [openGap, openBaseline] = gapOf(8);
        QVERIFY(doneGap.width() > 0.0 && openGap.width() > 0.0);
        canvas.zoomAt(5.0, canvas.pageToItem(doneGap.center()));
        image = settle();
        QVERIFY(image.rect().contains((canvas.pageToItem(openGap.center()) * dpr).toPoint()));
        const auto barRow = [&](const QRectF &gap, float baseline) {
            const qreal y = baseline - 0.3 * 32.0;
            return darkIn(image,
                QRectF(QPointF(gap.left() + 2.0, y - 2.0), QPointF(gap.right() - 2.0, y + 2.0)),
                128);
        };
        QVERIFY2(barRow(doneGap, doneBaseline).first > 4, "the checked item's bar");
        QCOMPARE(barRow(openGap, openBaseline).first, 0);
        // Its colour is the text's.
        const QColor bar = barRow(doneGap, doneBaseline).second;
        QVERIFY2(std::abs(bar.red() - canvas.paperInk().red()) <= 10
                && std::abs(bar.blue() - canvas.paperInk().blue()) <= 10,
            qPrintable(bar.name()));
        if (qEnvironmentVariable("PAPERLINE_SAVE_GRABS") == QLatin1String("1")) {
            QVERIFY(image.save(QDir(QCoreApplication::applicationDirPath())
                    .absoluteFilePath(QStringLiteral("../canvas-typed-text.png"))));
        }
    }
};

PAPERLINE_GPU_TEST_MAIN(TestCanvasGpu)
#include "tst_canvas_gpu.moc"
