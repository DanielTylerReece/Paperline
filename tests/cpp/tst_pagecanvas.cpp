// SPDX-License-Identifier: AGPL-3.0-or-later
#include <QtCore/QThreadPool>
#include <QtQuick/QSGGeometryNode>
#include <QtQuick/QSGNode>
#include <QtTest/QSignalSpy>
#include <QtTest/QTest>

#include <algorithm>
#include <array>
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
    using PageCanvas::eraserLayersWithin;
    using PageCanvas::extendedTileSpan;
    using PageCanvas::gpuGeneration;
    using PageCanvas::imageDecodePool;
    using PageCanvas::itemChange;
    using PageCanvas::releaseResources;
    using PageCanvas::setOverlay;
    using PageCanvas::tileLevel;
    using PageCanvas::updatePaintNode;

    // The device pixel ratio a test sets (a canvas without a window has none).
    qreal dpr = 1.0;
    qreal tileDevicePixelRatio() const override
    {
        return dpr;
    }
};

// A PNG of `w` x `h` declared in its header: signature, IHDR, an empty IDAT and IEND (nothing a
// decoder could draw).
QByteArray pngHeader(quint32 w, quint32 h)
{
    QByteArray png("\x89PNG\r\n\x1a\n", 8);
    const auto be = [](QByteArray &out, quint32 v) {
        for (int shift = 24; shift >= 0; shift -= 8) {
            out.append(char((v >> shift) & 0xFF));
        }
    };
    const auto chunk = [&](const char *type, const QByteArray &data) {
        be(png, quint32(data.size()));
        const QByteArray body = QByteArray(type, 4) + data;
        png.append(body);
        quint32 c = 0xFFFFFFFFU; // CRC-32 of the type and data
        for (const char byte : body) {
            c ^= quint8(byte);
            for (int k = 0; k < 8; ++k) {
                c = (c & 1U) != 0 ? 0xEDB88320U ^ (c >> 1) : c >> 1;
            }
        }
        be(png, ~c);
    };
    QByteArray ihdr;
    be(ihdr, w);
    be(ihdr, h);
    ihdr.append("\x08\x06\x00\x00\x00", 5);
    chunk("IHDR", ihdr);
    chunk("IDAT", QByteArray());
    chunk("IEND", QByteArray());
    return png;
}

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
        const int generation = m_canvas->gpuGeneration();
        m_canvas->releaseResources();
        QTRY_COMPARE_WITH_TIMEOUT(
            [&] {
                m_root.reset(m_canvas->updatePaintNode(m_root.release(), nullptr));
                return inkNodes(m_root.get());
            }(),
            before, 20000);
        // Review M4: the nodes were dropped and built again, not left as they were (a release
        // that did nothing would leave the count equal too).
        QCOMPARE(m_canvas->gpuGeneration(), generation + 1);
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

    void a_screen_of_another_scale_changes_the_tile_level_at_once()
    {
        // Review M8: moving to a screen of another devicePixelRatio picks the tile level for it
        // without waiting for the next view change.
        ExposedCanvas canvas;
        canvas.setSize(QSizeF(1100, 800));
        canvas.zoomReset();
        QTRY_COMPARE(canvas.tileLevel(), 0); // level_for(1 x 1), once the view settles
        canvas.dpr = 2.0;
        QQuickItem::ItemChangeData data(2.0);
        canvas.itemChange(QQuickItem::ItemDevicePixelRatioHasChanged, data);
        QCOMPARE(canvas.tileLevel(), 4); // level_for(1 x 2) = ceil(ln 2 / ln 1.25)
        canvas.dpr = 1.5;
        canvas.itemChange(QQuickItem::ItemDevicePixelRatioHasChanged, data);
        QCOMPARE(canvas.tileLevel(), 2); // level_for(1.5)
    }

    void the_extended_view_mirrors_the_rust_ring_budget()
    {
        // Review M6: the tiles pinned beyond the view are the span CanvasBackend counts as handed
        // over, shrunk from the outer ring to logic::canvas::RING_BUDGET (144 tiles of 1 MiB).
        // crates/pl-logic/src/logic/canvas.rs pins the same spans
        // (the_extended_view_drops_its_outer_ring_past_the_ring_budget).
        using Span = std::array<std::uint64_t, 5>;
        QCOMPARE(ExposedCanvas::extendedTileSpan({-550, 0, 1100, 800}, 1404, 1872, 0),
            (Span{0, 2, 0, 3, 12}));
        QCOMPARE(ExposedCanvas::extendedTileSpan({-100, 700, 200, 120}, 1404, 1872, 12),
            (Span{14, 25, 18, 25, 96}));
        QCOMPARE(ExposedCanvas::extendedTileSpan({-132, 600, 264, 148.5F}, 1404, 1872, 12),
            (Span{14, 25, 15, 22, 96}));
        // At most 144 MiB for a 4K view (3840 x 2160 px) at any level: the rest of the 192 MiB
        // budget is for the level under it. (Only a view whose own tiles pass 144 would be kept
        // whole, which takes a frame of more than 8K pixels.)
        for (const int level : {-4, 0, 4, 8, 12}) {
            const float s = float(std::pow(1.25, level));
            const float w = 3840.0F / s;
            const float h = 2160.0F / s;
            const auto span
                = ExposedCanvas::extendedTileSpan({-w / 2.0F, 300.0F, w, h}, 1404, 1872, level);
            QVERIFY2(span[4] > 0 && span[4] <= 144,
                qPrintable(QStringLiteral("level %1: %2").arg(level).arg(span[4])));
        }
    }

    void eraser_layers_past_their_texture_budget_are_left_out()
    {
        // Each eraser layer holds a colour and a stencil texture at the frame's size, and a third
        // with multiply ink: 256 MiB of them at most.
        const std::vector<std::pair<std::uint8_t, bool>> plain(40, {0, false});
        const std::size_t hd = ExposedCanvas::eraserLayersWithin(QSize(1920, 1080), plain);
        QCOMPARE(hd, std::size_t(16)); // 16 x 2 x 8,294,400 B = 253 MiB
        const std::vector<std::pair<std::uint8_t, bool>> multiply(40, {0, true});
        QCOMPARE(ExposedCanvas::eraserLayersWithin(QSize(1920, 1080), multiply), std::size_t(10));
        QCOMPARE(ExposedCanvas::eraserLayersWithin(QSize(3840, 2160), plain), std::size_t(4));
        // Positive control: what fits is admitted whole.
        QCOMPARE(ExposedCanvas::eraserLayersWithin(QSize(1920, 1080), {{0, false}, {1, true}}),
            std::size_t(2));
    }

    void image_assets_stay_within_the_page_pixel_budget()
    {
        // Review I5: assets are reserved in z-order by the size their header declares; one past
        // 64 Mi pixels on the page, or one past pl-render's per-asset cap, is not decoded.
        QCOMPARE(ImageBudget::declaredPixels(pngHeader(8192, 8192)), qint64(1) << 26);
        QCOMPARE(ImageBudget::declaredPixels(pngHeader(8193, 8192)), qint64(-1));
        QCOMPARE(ImageBudget::declaredPixels(QByteArray("not an image")), qint64(0));
        ImageBudget budget;
        const qint64 photo = 4000 * 3000;
        for (quint64 id = 1; id <= 5; ++id) {
            QVERIFY(budget.reserve(id, photo)); // positive control: 5 photos fit (60 Mi)
        }
        QVERIFY(!budget.reserve(6, photo)); // the sixth would pass 64 Mi
        QVERIFY(budget.isOver(6));
        QVERIFY(!budget.reserve(7, -1));
        QCOMPARE(budget.overCount(), qsizetype(2));
        QCOMPARE(budget.used(), 5 * photo);
        budget.release(5); // a failed decode
        QCOMPARE(budget.used(), 4 * photo);
        budget.keepOnly({1, 6});
        QCOMPARE(budget.used(), photo);
        QCOMPARE(budget.overCount(), qsizetype(1));
        QVERIFY(budget.reserve(2, ImageBudget::kPagePixels - photo)); // exactly the budget
        QVERIFY(!budget.reserve(3, 1));
        // Decoding runs on one thread of its own, not on Qt's global pool.
        QThreadPool *pool = ExposedCanvas::imageDecodePool();
        QVERIFY(pool != QThreadPool::globalInstance());
        QCOMPARE(pool->maxThreadCount(), 1);
    }

    void cleanupTestCase()
    {
        m_root.reset();
        m_canvas.reset();
    }
};

PAPERLINE_TEST_MAIN(TestPageCanvas)
#include "tst_pagecanvas.moc"
