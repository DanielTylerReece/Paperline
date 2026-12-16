// SPDX-License-Identifier: AGPL-3.0-or-later
#include <QtCore/QDeadlineTimer>
#include <QtQuick/QQuickWindow>
#include <QtQuick/QSGGeometryNode>
#include <QtQuick/QSGImageNode>
#include <QtQuick/QSGNode>
#include <QtQuick/QSGTexture>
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
// (the_cpp_canvas_tests_name_the_seam_documents), and the PDF of seam_library(9, 1, 1, 0, 0).
const char *const kSeamNotebook5 = "fad6e246-7125-4235-9b1a-399b7fc87089";
const char *const kSeamPdf9 = "88b38eb0-12ab-4c26-9e36-a68577a50ede";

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
    using PageCanvas::itemChange;
    using PageCanvas::nearestWithin;
    using PageCanvas::releaseResources;
    using PageCanvas::setOverlay;
    using PageCanvas::tileLevel;
    using PageCanvas::tileMatrix;
    using PageCanvas::updatePaintNode;

    // The device pixel ratio a test sets (a canvas without a window has none).
    qreal dpr = 1.0;
    qreal tileDevicePixelRatio() const override
    {
        return dpr;
    }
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

// The tile nodes under `root` (the canvas draws nothing else with a QSGImageNode).
QList<QSGImageNode *> tileNodes(QSGNode *root)
{
    QList<QSGImageNode *> nodes;
    if (root == nullptr) {
        return nodes;
    }
    if (auto *image = dynamic_cast<QSGImageNode *>(root)) {
        nodes.append(image);
    }
    for (QSGNode *c = root->firstChild(); c != nullptr; c = c->nextSibling()) {
        nodes += tileNodes(c);
    }
    return nodes;
}

// The seam PDF's first page in a window that is never shown: the software scene graph draws a frame
// only when frame() asks for one, so a test decides what arrives between two frames. Every frame
// watches the textures its tile nodes point at when it starts.
class TileFrames
{
public:
    // Destroyed during the last frame: textures tile nodes pointed at when it started. Nothing is
    // evicted here (a few MiB of tiles), so each was replaced by a tile delivered again.
    int replaced = 0;
    // Over every frame: how many tile nodes pointed at a texture when it was destroyed.
    int dangling = 0;

    explicit TileFrames(quint64 session)
    {
        m_window.resize(600, 800);
        m_canvas.setParentItem(m_window.contentItem());
        m_canvas.setSize(QSizeF(600, 800));
        m_canvas.setSessionId(session);
    }
    void frame()
    {
        replaced = 0;
        QObject scope; // the connections end with the frame
        for (QSGImageNode *node : tileNodes(m_canvas.root)) {
            QObject::connect(node->texture(), &QObject::destroyed, &scope, [this](QObject *dying) {
                ++replaced;
                for (QSGImageNode *other : tileNodes(m_canvas.root)) {
                    dangling += other->texture() == dying ? 1 : 0;
                }
            });
        }
        m_canvas.update(); // a seam session has no renderReady signal
        m_window.grabWindow();
    }
    // Settles the view on the tile level of `dpr` at once, without a frame.
    void settleAt(qreal dpr)
    {
        m_canvas.dpr = dpr;
        m_canvas.itemChange(
            QQuickItem::ItemDevicePixelRatioHasChanged, QQuickItem::ItemChangeData(dpr));
    }
    // Whether the last frame drew tiles of the settled level.
    bool showsSettledLevel() const
    {
        const float scale = float(std::pow(1.25, m_canvas.tileLevel()));
        return !tileNodes(m_canvas.root).isEmpty()
            && std::abs(m_canvas.tileMatrix()(0, 0) * scale - 1.0F) < 1e-4F;
    }

private:
    class Canvas : public ExposedCanvas
    {
    public:
        QSGNode *root = nullptr; // the last frame's tree; the scene graph owns it

    protected:
        QSGNode *updatePaintNode(QSGNode *oldNode, UpdatePaintNodeData *data) override
        {
            root = ExposedCanvas::updatePaintNode(oldNode, data);
            return root;
        }
    };
    QQuickWindow m_window;
    Canvas m_canvas; // destroyed first, while its window lives
};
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

    // Draws frames until one replaces textures that tile nodes point at: the shown tiles come back
    // under the same TileIds, because settling on another level makes CanvasBackend forget that it
    // handed them over, and settling back asks the pool for them again. With `levelChanges` that
    // same frame also moves to the other level, whose tile is on the GPU already.
    void replaceShownTiles(TileFrames &tiles, bool levelChanges)
    {
        // Levels of 2 x 2 tiles and of one: together within one frame's eight uploads.
        constexpr qreal kShown = 1.0;
        constexpr qreal kOther = 0.5;
        const auto show = [&tiles](qreal dpr) {
            tiles.settleAt(dpr);
            QTRY_VERIFY_WITH_TIMEOUT((tiles.frame(), tiles.showsSettledLevel()), 20000);
        };
        show(kOther);
        // The pool renders the tiles between the frames, and nothing reports their arrival before a
        // frame takes them: a round that drew too early is played again with a longer wait.
        const QDeadlineTimer deadline(60000);
        for (int wait = 50; !QTest::currentTestFailed() && !deadline.hasExpired();
            wait = std::min(wait * 2, 2000)) {
            show(kShown);
            tiles.settleAt(kOther);
            tiles.settleAt(kShown);
            QTest::qWait(wait);
            if (levelChanges) {
                tiles.settleAt(kOther);
            }
            tiles.frame();
            if (tiles.replaced > 0) {
                QVERIFY(tiles.showsSettledLevel());
                return;
            }
        }
        QVERIFY2(QTest::currentTestFailed(), "no shown tile was delivered again");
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

    void a_level_change_on_a_4k_surface_stays_within_the_tile_budget()
    {
        // Review round 2, minor 5. A 4K view at a deep level keeps its extended view (at most 144
        // tiles of 1 MiB, the current level); zooming out shows the finer level it leaves until
        // the new tiles arrive: 216 visible tiles there. Only what the 192 MiB budget has left is
        // drawn of it, nearest the view's centre first.
        constexpr qint64 kTile = qint64(512) * 512 * 4;
        constexpr qint64 kBudget = qint64(192) << 20;
        const float s = float(std::pow(1.25, 10));
        const float w = 3840.0F / s;
        const float h = 2160.0F / s;
        const auto ring
            = ExposedCanvas::extendedTileSpan({-w / 2.0F, 600.0F, w, h}, 1404, 1872, 10);
        const qint64 pinned = qint64(ring[4]) * kTile;
        QVERIFY(pinned <= kBudget / 4 * 3);
        std::vector<double> distance;
        std::vector<qint64> bytes;
        for (int k = 0; k < 216; ++k) {
            distance.push_back(double((k * 37) % 216)); // shuffled distances 0..215
            bytes.push_back(kTile);
        }
        const auto kept = ExposedCanvas::nearestWithin(distance, bytes, kBudget - pinned);
        QCOMPARE(qint64(kept.size()), (kBudget - pinned) / kTile);
        QVERIFY(pinned + qint64(kept.size()) * kTile <= kBudget);
        for (const std::size_t k : kept) {
            QVERIFY(distance[k] < double(kept.size())); // the nearest ones
        }
        // Positive control: with room for every tile, every tile is drawn.
        QCOMPARE(
            ExposedCanvas::nearestWithin(distance, bytes, 216 * kTile).size(), std::size_t(216));
        QVERIFY(ExposedCanvas::nearestWithin(distance, bytes, kTile - 1).empty());
    }

    void a_tile_delivered_again_outlives_the_nodes_that_draw_it()
    {
        // G42: TileCache::insert deleted the texture it replaced while tile nodes still pointed at
        // it. No texture may die before the frame has re-pointed or removed its nodes, so every
        // tile node's texture is live from the uploads on; and a replaced texture does not outlive
        // the frame (`replaced` counts the ones destroyed within it).
        QVERIFY(paperline::bridge::seam_library(9, 1, 1, 0, 0));
        TileFrames tiles(paperline::bridge::seam_session(kSeamPdf9));
        replaceShownTiles(tiles, false);
        QCOMPARE(tiles.dangling, 0);
    }

    void a_tile_delivered_again_while_the_level_changes_is_not_read_after_free()
    {
        // G42: the level change sets the tile container's matrix before its nodes are re-pointed,
        // and the software scene graph reads each node's texture then (SEGV, heap-use-after-free).
        QVERIFY(paperline::bridge::seam_library(9, 1, 1, 0, 0));
        TileFrames tiles(paperline::bridge::seam_session(kSeamPdf9));
        replaceShownTiles(tiles, true);
        QCOMPARE(tiles.dangling, 0);
    }

    void cleanupTestCase()
    {
        m_root.reset();
        m_canvas.reset();
    }
};

PAPERLINE_TEST_MAIN(TestPageCanvas)
#include "tst_pagecanvas.moc"
