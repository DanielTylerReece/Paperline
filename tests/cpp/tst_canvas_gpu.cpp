// SPDX-License-Identifier: AGPL-3.0-or-later
#include <QtCore/QDir>
#include <QtGui/QImage>
#include <QtQuick/QQuickWindow>
#include <QtTest/QSignalSpy>

#include <cmath>
#include <memory>

#include "pagecanvas.h"
#include "test_main.h"

namespace {
// The notebook and the PDF of seam_library(9, 1, 1, 0, 0); crates/pl_bridge/src/canvas.rs pins
// them (the_cpp_canvas_tests_name_the_seam_documents).
const char *const kSeamNotebook9 = "e58df79a-c22c-428e-96e6-cb5b24d76a2d";
const char *const kSeamPdf9 = "88b38eb0-12ab-4c26-9e36-a68577a50ede";
// Page units per point (pl-render geom UNITS_PER_PT).
constexpr qreal kUnitsPerPt = 226.0 / 72.0;
// The desk around the page: anything but white.
const QColor kDesk(0xE9, 0xE6, 0xDF);

class TestCanvas : public PageCanvas
{
public:
    using PageCanvas::gpuTileCount;
    using PageCanvas::maxUploadsInOneFrame;
    using PageCanvas::releaseResources;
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

private slots:
    void initTestCase()
    {
        if (!property("gpu").toBool()) {
            QSKIP("pixel tests run under scripts/test-gpu.sh");
        }
        QVERIFY(paperline::bridge::seam_library(9, 1, 1, 0, 0));
        m_notebook = paperline::bridge::seam_session(kSeamNotebook9);
        m_pdf = paperline::bridge::seam_session(kSeamPdf9);
        QVERIFY(m_notebook != 0 && m_pdf != 0);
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

    void device_loss_redraws()
    {
        View view;
        view.create(m_pdf);
        QVERIFY(view.show());
        view.settledTiles();
        const QImage before = view.grab();
        view.canvas->releaseResources();
        QTRY_VERIFY_WITH_TIMEOUT(differing(view.grab(), before) <= 0.01, 20000);
        QVERIFY(view.canvas->gpuTileCount() > 0);
    }
};

PAPERLINE_GPU_TEST_MAIN(TestCanvasGpu)
#include "tst_canvas_gpu.moc"
