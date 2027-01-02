// SPDX-License-Identifier: AGPL-3.0-or-later
#include <QtCore/QRunnable>
#include <QtCore/QSemaphore>
#include <QtQuick/QQuickWindow>
#include <QtQuick/QSGRendererInterface>
#include <QtTest/QTest>

#include <memory>

#include "pagecanvas.h"
#include "seam_documents.h"
#include "test_main.h"
#include "texturewatch.h"

// What becomes of a canvas's textures when it gives them up (G49): they die on the thread that
// renders, after the nodes that draw them, whatever happens to the canvas and its window.
//
// ctest runs these cases on the software scene graph and, with QRhi's Null backend (no GPU), on
// Qt's default scene graph with the threaded and with the basic render loop; scripts/test-gpu.sh
// runs the last two on a real backend (tests/CMakeLists.txt).
namespace {
// How a canvas gives up its textures.
enum class Leave {
    TakenOut, // of its window
    AnotherWindow, // takes it over
    Destroyed,
    Released, // releaseResources() alone: the canvas stays and builds its nodes again
};

class Canvas : public PageCanvas
{
public:
    explicit Canvas(TextureWatch &watch)
        : m_watch(watch)
    {
    }
    using PageCanvas::releaseResources;

protected:
    QSGNode *updatePaintNode(QSGNode *oldNode, UpdatePaintNodeData *data) override
    {
        QSGNode *root = PageCanvas::updatePaintNode(oldNode, data);
        m_watch.follow(root);
        return root;
    }

private:
    TextureWatch &m_watch;
};

// A window that shows one canvas, and a second, empty window.
struct Scene
{
    TextureWatch watch; // destroyed last, after the scene graph's nodes
    std::unique_ptr<QQuickWindow> window = std::make_unique<QQuickWindow>();
    std::unique_ptr<QQuickWindow> other = std::make_unique<QQuickWindow>();
    std::unique_ptr<Canvas> canvas = std::make_unique<Canvas>(watch); // destroyed first

    // Shows `session` until `nodes` nodes draw its textures, and marks them.
    bool show(quint64 session, int nodes)
    {
        for (QQuickWindow *w : {window.get(), other.get()}) {
            w->resize(600, 800);
            w->show();
            if (!QTest::qWaitForWindowExposed(w)) {
                return false;
            }
        }
        canvas->setParentItem(window->contentItem());
        canvas->setSize(QSizeF(600, 800));
        canvas->setSessionId(session);
        return QTest::qWaitFor(
            [&] {
                canvas->update(); // a seam session has no renderReady signal
                watch.mark();
                return watch.markedNodes() == nodes;
            },
            20000);
    }
    void leave(Leave how)
    {
        switch (how) {
        case Leave::TakenOut:
            canvas->setParentItem(nullptr);
            break;
        case Leave::AnotherWindow:
            canvas->setParentItem(other->contentItem());
            break;
        case Leave::Destroyed:
            canvas.reset();
            break;
        case Leave::Released:
            canvas->releaseResources();
            break;
        }
    }
    bool threaded() const
    {
        return watch.renderThread() != QThread::currentThread();
    }
    // Threaded render loop: the render thread draws the scene graph as it is, without a sync, while
    // this thread waits (what an Animator makes it do between two syncs). It first runs the jobs it
    // has been given. A texture that died under its nodes is not drawn: dangling() tells.
    bool drawWithoutSync()
    {
        struct Frame
        {
            QSemaphore done;
            bool asked = false; // render thread only
        };
        const auto frame = std::make_shared<Frame>();
        QObject scope;
        QObject::connect(
            window.get(), &QQuickWindow::frameSwapped, &scope,
            [frame] {
                if (frame->asked) {
                    frame->done.release();
                }
            },
            Qt::DirectConnection);
        window->scheduleRenderJob(QRunnable::create([frame, this] {
            if (watch.dangling() > 0) {
                frame->done.release();
                return;
            }
            frame->asked = true;
            window->update(); // on the render thread: a frame, no sync
        }),
            QQuickWindow::NoStage);
        return frame->done.tryAcquire(1, 20000);
    }
};
} // namespace
Q_DECLARE_METATYPE(Leave)

class TestCanvasRelease : public QObject
{
    Q_OBJECT

    quint64 m_pdf = 0;
    quint64 m_images = 0;

private slots:
    void initTestCase()
    {
        const bool xvfb = qEnvironmentVariable("PAPERLINE_UNDER_XVFB") == QLatin1String("1");
        if (qEnvironmentVariable("PAPERLINE_GPU_TEST") == QLatin1String("1") && !xvfb) {
            QSKIP("runs under scripts/test-gpu.sh");
        }
        QVERIFY(paperline::bridge::seam_library(9 | kWithImages, 1, 1, 0, 0));
        m_pdf = paperline::bridge::seam_session(kSeamPdf9);
        m_images = paperline::bridge::seam_session(kSeamImages);
        QVERIFY(m_pdf != 0 && m_images != 0);
        // The scene graph and the render loop this run is for.
        const bool rhi = xvfb || qEnvironmentVariable("QT_QUICK_BACKEND") == QLatin1String("rhi");
        Scene scene;
        QVERIFY(scene.show(m_pdf, 4));
        QCOMPARE(scene.window->rendererInterface()->graphicsApi() != QSGRendererInterface::Software,
            rhi);
        QCOMPARE(scene.threaded(),
            rhi && qEnvironmentVariable("QSG_RENDER_LOOP") != QLatin1String("basic"));
    }

    void textures_outlive_the_nodes_that_draw_them_data()
    {
        QTest::addColumn<bool>("images");
        QTest::addColumn<Leave>("how");
        for (const bool images : {false, true}) {
            const char *const what = images ? "images" : "tiles";
            QTest::addRow("%s, taken out", what) << images << Leave::TakenOut;
            QTest::addRow("%s, another window", what) << images << Leave::AnotherWindow;
            QTest::addRow("%s, destroyed", what) << images << Leave::Destroyed;
            QTest::addRow("%s, released", what) << images << Leave::Released;
        }
    }
    void textures_outlive_the_nodes_that_draw_them()
    {
        QFETCH(const bool, images);
        QFETCH(const Leave, how);
        Scene scene;
        QVERIFY(scene.show(images ? m_images : m_pdf, images ? 3 : 4));
        const int nodes = scene.watch.markedNodes();
        const int textures = scene.watch.markedTextures();
        QCOMPARE(textures, images ? 2 : 4); // one image is drawn twice
        scene.leave(how);
        // Until the next sync the scene graph holds the nodes and may draw them.
        if (scene.threaded()) {
            QVERIFY(scene.drawWithoutSync());
        }
        QCOMPARE(scene.watch.dangling(), 0);
        QCOMPARE(scene.watch.markedNodes(), nodes);
        QCOMPARE(scene.watch.markedTextures(), textures);
        // That sync, which leaving the window asked for, ends both.
        QTRY_COMPARE_WITH_TIMEOUT(scene.watch.markedTextures(), 0, 20000);
        QCOMPARE(scene.watch.markedNodes(), 0);
        QCOMPARE(scene.watch.dangling(), 0);
        QCOMPARE(scene.watch.offThread(), 0);
    }

    void a_hidden_window_keeps_them_until_it_draws_again_or_is_destroyed_data()
    {
        QTest::addColumn<Leave>("how");
        QTest::addColumn<bool>("shownAgain");
        QTest::newRow("taken out, shown again") << Leave::TakenOut << true;
        QTest::newRow("taken out, window destroyed") << Leave::TakenOut << false;
        QTest::newRow("destroyed, shown again") << Leave::Destroyed << true;
        QTest::newRow("destroyed, window destroyed") << Leave::Destroyed << false;
    }
    void a_hidden_window_keeps_them_until_it_draws_again_or_is_destroyed()
    {
        QFETCH(const Leave, how);
        QFETCH(const bool, shownAgain);
        Scene scene;
        QVERIFY(scene.show(m_pdf, 4));
        scene.window->hide();
        QTRY_VERIFY(!scene.window->isExposed());
        QCOMPARE(scene.watch.markedNodes(), 4); // Qt keeps a hidden window's scene graph
        scene.leave(how);
        // Nothing renders: neither the nodes nor their textures go, least of all on this thread.
        QCOMPARE(scene.watch.offThread(), 0);
        QCOMPARE(scene.watch.markedNodes(), 4);
        QCOMPARE(scene.watch.markedTextures(), 4);
        if (shownAgain) {
            scene.window->show();
            QTRY_COMPARE_WITH_TIMEOUT(scene.watch.markedTextures(), 0, 20000);
        } else {
            scene.window.reset();
            QCOMPARE(scene.watch.markedTextures(), 0);
        }
        QCOMPARE(scene.watch.markedNodes(), 0);
        QCOMPARE(scene.watch.dangling(), 0);
        QCOMPARE(scene.watch.offThread(), 0);
    }

    void destroying_the_window_leaves_no_texture_data()
    {
        QTest::addColumn<bool>("leaves");
        QTest::newRow("with its canvas") << false;
        QTest::newRow("before the sync its canvas asked for") << true;
    }
    void destroying_the_window_leaves_no_texture()
    {
        // The scene graph is torn down: Qt runs the jobs it still holds after the nodes are gone,
        // and a canvas still in the window drops its textures when the scene graph is invalidated.
        QFETCH(const bool, leaves);
        Scene scene;
        QVERIFY(scene.show(m_pdf, 4));
        if (leaves) {
            scene.leave(Leave::TakenOut);
            QCOMPARE(scene.watch.markedTextures(), 4);
        }
        scene.window.reset();
        QCOMPARE(scene.watch.markedTextures(), 0);
        QCOMPARE(scene.watch.markedNodes(), 0);
        QCOMPARE(scene.watch.dangling(), 0);
        QCOMPARE(scene.watch.offThread(), 0);
    }
};

PAPERLINE_TEST_MAIN(TestCanvasRelease)
#include "tst_canvasrelease.moc"
