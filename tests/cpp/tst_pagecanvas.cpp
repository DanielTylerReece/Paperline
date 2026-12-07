// SPDX-License-Identifier: AGPL-3.0-or-later
#include <QtQuick/QSGGeometryNode>
#include <QtQuick/QSGNode>
#include <QtTest/QSignalSpy>
#include <QtTest/QTest>

#include <algorithm>
#include <cmath>
#include <functional>
#include <memory>

#include "inkmaterial.h"
#include "pagecanvas.h"
#include "test_main.h"

namespace {
// The first notebook of seam_library(5, 1, 0, 0, 0); crates/pl_bridge/src/canvas.rs pins it
// (the_cpp_canvas_tests_name_the_seam_documents).
const char *const kSeamNotebook5 = "fad6e246-7125-4235-9b1a-399b7fc87089";

// The spec padding of logic::canvas (PAD_X, PAD_Y).
constexpr qreal kPadX = 24.0;
constexpr qreal kPadY = 28.0;

class ExposedCanvas : public PageCanvas
{
public:
    using PageCanvas::backend;
    using PageCanvas::releaseResources;
    using PageCanvas::setOverlay;
    using PageCanvas::updatePaintNode;
};

// Vertex counts of the plain (not multiplied) highlight-material nodes: find hits, selection,
// hover.
QList<int> overlayVertices(QSGNode *root)
{
    QList<int> counts;
    std::function<void(QSGNode *)> walk = [&](QSGNode *node) {
        if (node->type() == QSGNode::GeometryNodeType) {
            auto *g = static_cast<QSGGeometryNode *>(node);
            auto *m = dynamic_cast<HighlightMaterial *>(g->material());
            if (m != nullptr && !m->multiply()) {
                counts.append(g->geometry()->vertexCount());
            }
        }
        for (QSGNode *c = node->firstChild(); c != nullptr; c = c->nextSibling()) {
            walk(c);
        }
    };
    walk(root);
    return counts;
}

// Nodes of `root` that draw page ink: ink materials and per-stroke nodes, outside the template's
// clip node.
int inkNodes(QSGNode *root)
{
    int count = 0;
    std::function<void(QSGNode *, bool)> walk = [&](QSGNode *node, bool underClip) {
        const bool clip = underClip || node->type() == QSGNode::ClipNodeType;
        if (!clip) {
            if (node->type() == QSGNode::RenderNodeType
                && (dynamic_cast<InkStrokeNode *>(node) || dynamic_cast<InkLayerNode *>(node))) {
                ++count;
            } else if (node->type() == QSGNode::GeometryNodeType) {
                QSGMaterial *m = static_cast<QSGGeometryNode *>(node)->material();
                if (dynamic_cast<InkMaterial *>(m) || dynamic_cast<TranslucentInkMaterial *>(m)) {
                    ++count;
                }
            }
        }
        for (QSGNode *c = node->firstChild(); c != nullptr; c = c->nextSibling()) {
            walk(c, clip);
        }
    };
    walk(root, false);
    return count;
}

int allNodes(QSGNode *root)
{
    int count = 1;
    for (QSGNode *c = root->firstChild(); c != nullptr; c = c->nextSibling()) {
        count += allNodes(c);
    }
    return count;
}
} // namespace

class TestPageCanvas : public QObject
{
    Q_OBJECT

    std::unique_ptr<ExposedCanvas> m_canvas;
    std::unique_ptr<QSGNode> m_root;

    // A canvas on the seam notebook's first page whose ink has arrived.
    void showNotebook()
    {
        if (m_canvas) {
            return;
        }
        QVERIFY(paperline::bridge::seam_library(5, 1, 0, 0, 0));
        const quint64 id = paperline::bridge::seam_session(kSeamNotebook5);
        QVERIFY2(id != 0, "seam_session found the notebook");
        m_canvas = std::make_unique<ExposedCanvas>();
        m_canvas->setSize(QSizeF(700, 900));
        m_canvas->setSessionId(id);
        QCOMPARE(m_canvas->sessionId(), id);
        QTRY_VERIFY_WITH_TIMEOUT(
            [&] {
                m_root.reset(m_canvas->updatePaintNode(m_root.release(), nullptr));
                return inkNodes(m_root.get()) > 0;
            }(),
            20000);
    }

private slots:
    void fit_page_matches_the_rust_formula()
    {
        PageCanvas canvas;
        canvas.setSize(QSizeF(1100, 800));
        QCOMPARE(canvas.fitMode(), QStringLiteral("page"));
        // logic::canvas::fit_zoom(Fit::Page, 1404, 1872, 1100, 800): height-limited.
        QVERIFY(std::abs(canvas.zoom() - (800.0 - 2 * kPadY) / 1872.0) < 1e-6);
        canvas.fit(QStringLiteral("width"));
        QVERIFY(std::abs(canvas.zoom() - (1100.0 - 2 * kPadX) / 1404.0) < 1e-6);
        canvas.fit(QStringLiteral("height"));
        QVERIFY(std::abs(canvas.zoom() - (800.0 - 2 * kPadY) / 1872.0) < 1e-6);
        canvas.setSize(QSizeF(10, 10));
        QCOMPARE(canvas.zoom(), 0.1); // MIN_ZOOM when the view is smaller than its padding
        canvas.setFitMode(QStringLiteral("sideways"));
        QCOMPARE(canvas.fitMode(), QStringLiteral("height"));
    }

    void the_page_is_centred_where_it_fits()
    {
        PageCanvas canvas;
        canvas.setSize(QSizeF(1100, 800));
        const QRectF page = canvas.pageRect();
        QVERIFY(std::abs(page.center().x() - 550.0) < 1e-6);
        QVERIFY(std::abs(page.top() - kPadY) < 1e-6);
        QVERIFY(std::abs(page.bottom() - (800.0 - kPadY)) < 1e-6);
        QCOMPARE(canvas.center(), QPointF(0, 936));
    }

    void zoom_in_and_out_step_by_1_25_and_clamp()
    {
        PageCanvas canvas;
        canvas.setSize(QSizeF(1100, 800));
        canvas.zoomReset();
        QCOMPARE(canvas.zoom(), 1.0);
        QCOMPARE(canvas.fitMode(), QStringLiteral("none"));
        canvas.zoomIn();
        QVERIFY(std::abs(canvas.zoom() - 1.25) < 1e-9);
        canvas.zoomOut();
        canvas.zoomOut();
        QVERIFY(std::abs(canvas.zoom() - 0.8) < 1e-9);
        for (int i = 0; i < 40; ++i) {
            canvas.zoomIn();
        }
        QCOMPARE(canvas.zoom(), 8.0);
        for (int i = 0; i < 40; ++i) {
            canvas.zoomOut();
        }
        QCOMPARE(canvas.zoom(), 0.1);
        canvas.zoomAt(0.0, QPointF(10, 10)); // ignored
        QCOMPARE(canvas.zoom(), 0.1);
    }

    void zoom_at_keeps_the_point_fixed()
    {
        PageCanvas canvas;
        canvas.setSize(QSizeF(1100, 800));
        canvas.zoomReset(); // the page is larger than the view: no centring moves the point
        const QPointF p(300, 200);
        QVERIFY((canvas.pageToItem(canvas.itemToPage(p)) - p).manhattanLength() < 1e-9);
        const QPointF q = canvas.itemToPage(p);
        canvas.zoomAt(1.25, p);
        QVERIFY(std::abs(canvas.zoom() - 1.25) < 1e-9);
        const QPointF back = canvas.pageToItem(q);
        QVERIFY2(std::abs(back.x() - p.x()) <= 0.5 && std::abs(back.y() - p.y()) <= 0.5,
            qPrintable(QStringLiteral("%1,%2").arg(back.x()).arg(back.y())));
        QVERIFY((canvas.pageToItem(canvas.itemToPage(p)) - p).manhattanLength() < 1e-9);
    }

    void scroll_by_returns_false_at_the_edge()
    {
        PageCanvas canvas;
        canvas.setSize(QSizeF(1100, 800));
        canvas.fit(QStringLiteral("width"));
        QVERIFY(std::abs(canvas.pageRect().top() - kPadY) < 1e-6); // starts at the page's top
        QVERIFY(!canvas.scrollBy(0, -50)); // nothing above the top
        int steps = 0;
        while (canvas.scrollBy(0, 100)) {
            QVERIFY(++steps < 100);
        }
        QVERIFY(steps > 0);
        QVERIFY(std::abs(canvas.pageRect().bottom() - (800.0 - kPadY)) < 1e-6);
        QVERIFY(canvas.scrollBy(0, -10)); // it can go back up
        QVERIFY(!canvas.scrollBy(40, 0)); // the page fills the width less its padding: no room
    }

    void a_gesture_holds_the_settle_until_it_ends()
    {
        PageCanvas canvas;
        QSignalSpy gesture(&canvas, &PageCanvas::gestureActiveChanged);
        canvas.setSize(QSizeF(1100, 800));
        canvas.beginGesture();
        QVERIFY(canvas.gestureActive());
        canvas.zoomAt(1.5, QPointF(100, 100));
        canvas.endGesture();
        QVERIFY(!canvas.gestureActive());
        QCOMPARE(gesture.count(), 2);
    }

    void a_session_with_a_seam_notebook_produces_ink_nodes()
    {
        showNotebook();
        QVERIFY(m_root != nullptr);
        QVERIFY(inkNodes(m_root.get()) > 0);
        QCOMPARE(m_canvas->pageError(), QString());
    }

    void update_paint_node_only_copies()
    {
        showNotebook();
        const int before = allNodes(m_root.get());
        QSGNode *again = m_canvas->updatePaintNode(m_root.get(), nullptr);
        QCOMPARE(again, m_root.get());
        QCOMPARE(allNodes(m_root.get()), before);
    }

    void release_resources_rebuilds_everything()
    {
        showNotebook();
        const int before = inkNodes(m_root.get());
        QVERIFY(before > 0);
        m_canvas->releaseResources();
        QTRY_COMPARE_WITH_TIMEOUT(
            [&] {
                m_root.reset(m_canvas->updatePaintNode(m_root.release(), nullptr));
                return inkNodes(m_root.get());
            }(),
            before, 20000);
    }

    void another_page_brings_its_own_ink()
    {
        showNotebook();
        m_canvas->setPage(1);
        QCOMPARE(m_canvas->page(), 1);
        m_canvas->setPage(-3);
        QCOMPARE(m_canvas->page(), 0);
        QTRY_VERIFY_WITH_TIMEOUT(
            [&] {
                m_root.reset(m_canvas->updatePaintNode(m_root.release(), nullptr));
                return inkNodes(m_root.get()) > 0;
            }(),
            20000);
    }

    void overlays_draw_selection_and_hover_quads()
    {
        ExposedCanvas canvas;
        canvas.setSize(QSizeF(700, 900));
        QVERIFY(canvas.backend() != nullptr);
        std::unique_ptr<QSGNode> root(canvas.updatePaintNode(nullptr, nullptr));
        QCOMPARE(overlayVertices(root.get()), QList<int>({0, 0, 0})); // find, selection, hover
        paperline::bridge::QuadF quad{};
        const float corners[8] = {10, 10, 60, 10, 10, 30, 60, 30}; // ul, ur, ll, lr
        std::copy(std::begin(corners), std::end(corners), std::begin(quad.p));
        canvas.setOverlay(PageCanvas::Overlay::Selection, {quad, quad});
        canvas.setOverlay(PageCanvas::Overlay::LinkHover, {quad});
        root.reset(canvas.updatePaintNode(root.release(), nullptr));
        // Two triangles per selection quad; an outline of four thin quads per hovered link.
        QCOMPARE(overlayVertices(root.get()), QList<int>({0, 12, 24}));
        canvas.setOverlay(PageCanvas::Overlay::Selection, {});
        root.reset(canvas.updatePaintNode(root.release(), nullptr));
        QCOMPARE(overlayVertices(root.get()), QList<int>({0, 0, 24}));
    }

    void cleanupTestCase()
    {
        m_root.reset();
        m_canvas.reset();
    }
};

PAPERLINE_TEST_MAIN(TestPageCanvas)
#include "tst_pagecanvas.moc"
