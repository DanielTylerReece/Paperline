// SPDX-License-Identifier: AGPL-3.0-or-later
#include <QtCore/QBuffer>
#include <QtGui/QImage>
#include <QtQuick/QQuickWindow>
#include <QtQuick/QSGNode>
#include <QtTest/QTest>

#include <cmath>
#include <memory>

#include "pagecanvas.h"
#include "test_main.h"

// One QBENCHMARK slot per public method of PageCanvas (spec §16.1) and of ImageBudget, plus
// updatePaintNode with nothing to do (the P7 hot path) and a frame that uploads eight tiles. Each
// slot also asserts that the measured code produced its expected result, so a benchmark cannot pass
// on a no-op.
namespace {
// The notebook and the PDF of seam_library(9, 1, 1, 0, 0) (pinned in
// crates/pl_bridge/src/canvas.rs).
const char *const kSeamNotebook9 = "e58df79a-c22c-428e-96e6-cb5b24d76a2d";
const char *const kSeamPdf9 = "88b38eb0-12ab-4c26-9e36-a68577a50ede";

class ExposedCanvas : public PageCanvas
{
public:
    using PageCanvas::maxUploadsInOneFrame;
    using PageCanvas::tilesUploaded;
    using PageCanvas::updatePaintNode;
};

int nodeCount(QSGNode *root)
{
    int count = 1;
    for (QSGNode *c = root->firstChild(); c != nullptr; c = c->nextSibling()) {
        count += nodeCount(c);
    }
    return count;
}
} // namespace

class BenchPageCanvas : public QObject
{
    Q_OBJECT

    quint64 m_notebook = 0;
    quint64 m_pdf = 0;

    static std::unique_ptr<PageCanvas> sized()
    {
        auto canvas = std::make_unique<PageCanvas>();
        canvas->setSize(QSizeF(1100, 800));
        return canvas;
    }

private slots:
    void initTestCase()
    {
        QVERIFY(paperline::bridge::seam_library(9, 1, 1, 0, 0));
        m_notebook = paperline::bridge::seam_session(kSeamNotebook9);
        m_pdf = paperline::bridge::seam_session(kSeamPdf9);
        QVERIFY(m_notebook != 0 && m_pdf != 0);
    }

    void bench_constructor()
    {
        qreal zoom = 0;
        QBENCHMARK {
            PageCanvas canvas;
            zoom = canvas.zoom();
        }
        QCOMPARE(zoom, 1.0);
    }

    void bench_session()
    {
        auto canvas = sized();
        QObject session;
        session.setProperty("sessionId", m_notebook);
        canvas->setSession(&session);
        QObject *got = nullptr;
        QBENCHMARK {
            got = canvas->session();
        }
        QCOMPARE(got, &session);
        QCOMPARE(canvas->sessionId(), m_notebook);
    }

    void bench_setSession()
    {
        auto canvas = sized();
        QObject a;
        a.setProperty("sessionId", m_notebook);
        QObject b;
        b.setProperty("sessionId", m_pdf);
        bool flip = false;
        QBENCHMARK {
            flip = !flip;
            canvas->setSession(flip ? &a : &b);
        }
        QCOMPARE(canvas->sessionId(), flip ? m_notebook : m_pdf);
    }

    void bench_sessionId()
    {
        auto canvas = sized();
        canvas->setSessionId(m_notebook);
        quint64 id = 0;
        QBENCHMARK {
            id = canvas->sessionId();
        }
        QCOMPARE(id, m_notebook);
    }

    void bench_setSessionId()
    {
        auto canvas = sized();
        bool flip = false;
        QBENCHMARK {
            flip = !flip;
            canvas->setSessionId(flip ? m_notebook : m_pdf);
        }
        QCOMPARE(canvas->sessionId(), flip ? m_notebook : m_pdf);
    }

    void bench_page()
    {
        auto canvas = sized();
        canvas->setPage(2);
        int page = 0;
        QBENCHMARK {
            page = canvas->page();
        }
        QCOMPARE(page, 2);
    }

    void bench_setPage()
    {
        auto canvas = sized();
        canvas->setSessionId(m_notebook);
        int page = 0;
        QBENCHMARK {
            page = (page + 1) % 2;
            canvas->setPage(page);
        }
        QCOMPARE(canvas->page(), page);
    }

    void bench_zoom()
    {
        auto canvas = sized();
        canvas->zoomReset();
        qreal zoom = 0;
        QBENCHMARK {
            zoom = canvas->zoom();
        }
        QCOMPARE(zoom, 1.0);
    }

    void bench_fitMode()
    {
        auto canvas = sized();
        QString mode;
        QBENCHMARK {
            mode = canvas->fitMode();
        }
        QCOMPARE(mode, QStringLiteral("page"));
    }

    void bench_setFitMode()
    {
        auto canvas = sized();
        bool flip = false;
        QBENCHMARK {
            flip = !flip;
            canvas->setFitMode(flip ? QStringLiteral("width") : QStringLiteral("page"));
        }
        QCOMPARE(canvas->fitMode(), flip ? QStringLiteral("width") : QStringLiteral("page"));
    }

    void bench_center()
    {
        auto canvas = sized();
        QPointF c;
        QBENCHMARK {
            c = canvas->center();
        }
        QCOMPARE(c, QPointF(0, 936));
    }

    void bench_pageRect()
    {
        auto canvas = sized();
        QRectF r;
        QBENCHMARK {
            r = canvas->pageRect();
        }
        QVERIFY(std::abs(r.top() - 28.0) < 1e-6 && std::abs(r.center().x() - 550.0) < 1e-6);
    }

    void bench_gestureActive()
    {
        auto canvas = sized();
        canvas->beginGesture();
        bool active = false;
        QBENCHMARK {
            active = canvas->gestureActive();
        }
        QVERIFY(active);
    }

    void bench_pageError()
    {
        auto canvas = sized();
        canvas->setSessionId(m_notebook);
        QString error = QStringLiteral("x");
        QBENCHMARK {
            error = canvas->pageError();
        }
        QCOMPARE(error, QString());
    }

    void bench_pagePartial()
    {
        auto canvas = sized();
        canvas->setSessionId(m_notebook);
        bool partial = true;
        QBENCHMARK {
            partial = canvas->pagePartial();
        }
        QVERIFY(!partial);
    }

    void bench_panLock()
    {
        auto canvas = sized();
        canvas->setPanLock(true);
        bool lock = false;
        QBENCHMARK {
            lock = canvas->panLock();
        }
        QVERIFY(lock);
    }

    void bench_setPanLock()
    {
        auto canvas = sized();
        bool lock = false;
        QBENCHMARK {
            lock = !lock;
            canvas->setPanLock(lock);
        }
        QCOMPARE(canvas->panLock(), lock);
    }

    void bench_highlightColor()
    {
        auto canvas = sized();
        canvas->setHighlightColor(QColor(1, 2, 3, 4));
        QColor c;
        QBENCHMARK {
            c = canvas->highlightColor();
        }
        QCOMPARE(c, QColor(1, 2, 3, 4));
    }

    void bench_setHighlightColor()
    {
        auto canvas = sized();
        int k = 0;
        QBENCHMARK {
            canvas->setHighlightColor(QColor(k % 256, 0, 0));
            ++k;
        }
        QCOMPARE(canvas->highlightColor(), QColor((k - 1) % 256, 0, 0));
    }

    void bench_selectionColor()
    {
        auto canvas = sized();
        canvas->setSelectionColor(QColor(5, 6, 7));
        QColor c;
        QBENCHMARK {
            c = canvas->selectionColor();
        }
        QCOMPARE(c, QColor(5, 6, 7));
    }

    void bench_setSelectionColor()
    {
        auto canvas = sized();
        int k = 0;
        QBENCHMARK {
            canvas->setSelectionColor(QColor(0, k % 256, 0));
            ++k;
        }
        QCOMPARE(canvas->selectionColor(), QColor(0, (k - 1) % 256, 0));
    }

    void bench_paperInk()
    {
        auto canvas = sized();
        QColor c;
        QBENCHMARK {
            c = canvas->paperInk();
        }
        QCOMPARE(c, QColor(0x1D, 0x1C, 0x1A));
    }

    void bench_setPaperInk()
    {
        auto canvas = sized();
        int k = 0;
        QBENCHMARK {
            canvas->setPaperInk(QColor(0, 0, k % 256));
            ++k;
        }
        QCOMPARE(canvas->paperInk(), QColor(0, 0, (k - 1) % 256));
    }

    void bench_zoomIn()
    {
        auto canvas = sized();
        QBENCHMARK {
            canvas->zoomReset();
            canvas->zoomIn();
        }
        QVERIFY(std::abs(canvas->zoom() - 1.25) < 1e-9);
    }

    void bench_zoomOut()
    {
        auto canvas = sized();
        QBENCHMARK {
            canvas->zoomReset();
            canvas->zoomOut();
        }
        QVERIFY(std::abs(canvas->zoom() - 0.8) < 1e-9);
    }

    void bench_zoomReset()
    {
        auto canvas = sized();
        QBENCHMARK {
            canvas->zoomReset();
        }
        QCOMPARE(canvas->zoom(), 1.0);
    }

    void bench_fit()
    {
        auto canvas = sized();
        QBENCHMARK {
            canvas->fit(QStringLiteral("width"));
        }
        QVERIFY(std::abs(canvas->zoom() - (1100.0 - 48.0) / 1404.0) < 1e-9);
    }

    void bench_zoomAt()
    {
        auto canvas = sized();
        QBENCHMARK {
            canvas->zoomReset();
            canvas->zoomAt(1.5, QPointF(300, 200));
        }
        QVERIFY(std::abs(canvas->zoom() - 1.5) < 1e-9);
    }

    void bench_scrollBy()
    {
        auto canvas = sized();
        canvas->zoomReset();
        bool moved = false;
        QBENCHMARK {
            moved = canvas->scrollBy(0, 10);
            canvas->scrollBy(0, -10);
        }
        QVERIFY(moved);
    }

    void bench_beginGesture()
    {
        auto canvas = sized();
        QBENCHMARK {
            canvas->beginGesture();
        }
        QVERIFY(canvas->gestureActive());
    }

    void bench_endGesture()
    {
        auto canvas = sized();
        QBENCHMARK {
            canvas->beginGesture();
            canvas->endGesture();
        }
        QVERIFY(!canvas->gestureActive());
    }

    void bench_itemToPage()
    {
        auto canvas = sized();
        QPointF p;
        QBENCHMARK {
            p = canvas->itemToPage(QPointF(550, 400));
        }
        QCOMPARE(p, QPointF(0, 936));
    }

    void bench_pageToItem()
    {
        auto canvas = sized();
        QPointF p;
        QBENCHMARK {
            p = canvas->pageToItem(QPointF(0, 936));
        }
        QCOMPARE(p, QPointF(550, 400));
    }

    void bench_updatePaintNode_with_nothing_to_do()
    {
        ExposedCanvas canvas;
        canvas.setSize(QSizeF(700, 900));
        canvas.setSessionId(m_notebook);
        std::unique_ptr<QSGNode> root;
        // Until the ink has arrived and been copied, then once more so nothing is pending.
        QTRY_VERIFY_WITH_TIMEOUT(
            [&] {
                root.reset(canvas.updatePaintNode(root.release(), nullptr));
                return nodeCount(root.get()) > 17; // the bare tree has 17 nodes
            }(),
            20000);
        QTest::qWait(500);
        root.reset(canvas.updatePaintNode(root.release(), nullptr));
        const int nodes = nodeCount(root.get());
        QSGNode *same = nullptr;
        QBENCHMARK {
            same = canvas.updatePaintNode(root.get(), nullptr);
        }
        QCOMPARE(same, root.get());
        QCOMPARE(nodeCount(root.get()), nodes);
    }

    void bench_frame_with_eight_tiles_to_upload()
    {
        // The canvas's first frame (offscreen, software scene graph), whose updatePaintNode takes
        // and uploads eight of the page's 20 tiles, which the pool rendered before it: measured
        // once, because a later frame has fewer or none left to upload (review M9).
        QQuickWindow window;
        window.resize(600, 800);
        auto *canvas = new ExposedCanvas;
        canvas->setParentItem(window.contentItem());
        canvas->setSize(QSizeF(600, 800));
        canvas->setSessionId(m_pdf);
        canvas->zoomReset();
        QTest::qWait(3000);
        QCOMPARE(canvas->tilesUploaded(), 0);
        QBENCHMARK_ONCE
        {
            window.grabWindow(); // the first frame
        }
        QCOMPARE(canvas->tilesUploaded(), 8);
        QCOMPARE(canvas->maxUploadsInOneFrame(), 8);
        delete canvas;
    }

    void bench_ImageBudget_declaredPixels()
    {
        // A 64 x 48 PNG: QImageReader reads its header only.
        QImage image(64, 48, QImage::Format_RGBA8888);
        image.fill(Qt::white);
        QByteArray png;
        QBuffer buffer(&png);
        buffer.open(QIODevice::WriteOnly);
        image.save(&buffer, "PNG");
        qint64 pixels = 0;
        QBENCHMARK {
            pixels = ImageBudget::declaredPixels(png);
        }
        QCOMPARE(pixels, qint64(64 * 48));
    }

    void bench_ImageBudget_reserve()
    {
        ImageBudget budget;
        quint64 id = 0;
        bool reserved = false;
        QBENCHMARK {
            reserved = budget.reserve(++id, 1);
        }
        QVERIFY(reserved);
    }

    void bench_ImageBudget_release()
    {
        ImageBudget budget;
        quint64 id = 0;
        QBENCHMARK {
            budget.reserve(++id, 1000);
            budget.release(id);
        }
        QCOMPARE(budget.used(), qint64(0));
    }

    void bench_ImageBudget_keepOnly()
    {
        ImageBudget budget;
        QSet<quint64> live;
        for (quint64 id = 0; id < 64; ++id) {
            live.insert(id);
        }
        QBENCHMARK {
            for (quint64 id = 0; id < 64; ++id) {
                budget.reserve(id, 1000);
            }
            budget.keepOnly(live);
        }
        QCOMPARE(budget.used(), qint64(64000));
    }

    void bench_ImageBudget_isOver()
    {
        ImageBudget budget;
        budget.reserve(1, ImageBudget::kPagePixels);
        budget.reserve(2, 1);
        bool over = false;
        QBENCHMARK {
            over = budget.isOver(2);
        }
        QVERIFY(over);
    }

    void bench_ImageBudget_overCount()
    {
        ImageBudget budget;
        budget.reserve(1, -1);
        qsizetype count = 0;
        QBENCHMARK {
            count = budget.overCount();
        }
        QCOMPARE(count, qsizetype(1));
    }

    void bench_ImageBudget_used()
    {
        ImageBudget budget;
        budget.reserve(1, 4096);
        qint64 used = 0;
        QBENCHMARK {
            used = budget.used();
        }
        QCOMPARE(used, qint64(4096));
    }
};

PAPERLINE_TEST_MAIN(BenchPageCanvas)
#include "tst_pagecanvas_bench.moc"
