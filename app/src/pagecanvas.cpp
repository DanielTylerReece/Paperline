// SPDX-License-Identifier: AGPL-3.0-or-later
#include "pagecanvas.h"

#include <QtCore/QHashFunctions>
#include <QtCore/QLineF>
#include <QtCore/QMetaMethod>
#include <QtCore/QMutexLocker>
#include <QtCore/QRunnable>
#include <QtCore/QSet>
#include <QtGui/QImage>
#include <QtGui/qevent.h>
#include <QtQuick/QQuickWindow>
#include <QtQuick/QSGGeometry>
#include <QtQuick/QSGGeometryNode>
#include <QtQuick/QSGImageNode>
#include <QtQuick/QSGNode>
#include <QtQuick/QSGSimpleRectNode>
#include <QtQuick/QSGTextNode>
#include <QtQuick/QSGTextureMaterial>
#include <QtQuick/QSGTransformNode>

#include <algorithm>
#include <array>
#include <bit>
#include <climits>
#include <cmath>
#include <cstring>
#include <limits>
#include <utility>

#include "canvasinput.h"
#include "inkmaterial.h"
#include "perfmarks.h"

namespace {
// Mirrors of logic::canvas (crates/pl-logic/src/logic/canvas.rs); tst_pagecanvas pins them against
// the Rust formulas.
constexpr qreal kPadX = 24.0;
constexpr qreal kPadY = 28.0;
constexpr qreal kMinZoom = 0.1;
constexpr qreal kMaxZoom = 8.0;
constexpr qreal kZoomStep = 1.25;
// logic::canvas::MAX_UPLOADS_PER_FRAME.
constexpr std::uint32_t kMaxUploads = 8;
// A settled view asks again once for tiles still missing this much later (CanvasBackend asks again
// for a visible tile missing 500 ms after it was asked for).
constexpr int kRecheckMs = 750;
// pl_render::pool::{TILE_PX, MIN_LEVEL, MAX_LEVEL}.
constexpr int kTilePx = 512;
constexpr int kMinLevel = -12;
constexpr int kMaxLevel = 12;
// CanvasBackend's codes (crates/pl_bridge/src/canvas.rs pins them in
// the_class_and_blend_codes_are_the_ones_pagecanvas_reads).
constexpr std::uint8_t kTemplateLayer = 255;
constexpr std::size_t kLayerCount = 255;
constexpr std::uint8_t kClassCapsule = 0;
constexpr std::uint8_t kClassTranslucent = 1;
constexpr std::uint8_t kClassEraser = 2;
constexpr std::uint8_t kBlendMultiply = 1;
constexpr std::uint8_t kBlendGrainPencil = 2;
constexpr std::uint8_t kBlendGrainBrush = 3;
constexpr std::uint8_t kKindPdf = 1;
// The offscreen textures of a page's eraser layers (InkLayerNode: the layer's colour and stencil,
// and its backdrop factor when it has multiply ink), each counted at the frame's size. Layers past
// it, from the top, are not drawn and the page is partial.
constexpr qint64 kEraserLayerBudget = qint64(256) * 1024 * 1024;
// logic::canvas::RING_BUDGET: three quarters of the GPU tile budget.
constexpr qint64 kRingBudget = TileCache::kDefaultBudget / 4 * 3;
// The page size until the session describes the page (a reMarkable 1/2 note page).
const QSizeF kDefaultPage(1404.0, 1872.0);
// The paper's edge and soft shadow (spec §4.4.3), widths in logical pixels.
const QColor kBorder(0, 0, 0, 0x14);
const QColor kShadowNear(0, 0, 0, 0x0C);
const QColor kShadowFar(0, 0, 0, 0x06);
// The link hover outline's width in logical pixels.
constexpr qreal kOutlinePx = 1.5;

// pl_render::pool::level_scale: 1.25^level by repeated multiplication in double, the reciprocal for
// a negative level, one rounding to float (the same bits as Rust's compile-time table).
float levelScale(int level)
{
    double scale = 1.0;
    for (int n = std::abs(level); n > 0; --n) {
        scale *= 1.25;
    }
    if (level < 0) {
        scale = 1.0 / scale;
    }
    return float(scale);
}

// pl_render::pool::tiles::level_for, in float as Rust computes it.
int levelFor(qreal zoomDpr)
{
    const auto z = float(zoomDpr);
    if (!(std::isfinite(z) && z > 0.0F)) {
        return 0;
    }
    const float level = std::ceil(std::log(z) / std::log(1.25F) - 1e-4F);
    return int(std::clamp(level, float(kMinLevel), float(kMaxLevel)));
}

// logic::canvas::fit_zoom.
qreal fitZoom(const QString &mode, QSizeF page, QSizeF view)
{
    const auto along = [](qreal v, qreal pad, qreal p) {
        const qreal room = v - 2.0 * pad;
        return room > 0.0 && p > 0.0 && std::isfinite(p) ? room / p
                                                         : std::numeric_limits<qreal>::quiet_NaN();
    };
    const qreal zw = along(view.width(), kPadX, page.width());
    const qreal zh = along(view.height(), kPadY, page.height());
    qreal z = std::numeric_limits<qreal>::quiet_NaN();
    if (mode == QLatin1String("width")) {
        z = zw;
    } else if (mode == QLatin1String("height")) {
        z = zh;
    } else if (!std::isnan(zw) && !std::isnan(zh)) {
        z = std::min(zw, zh);
    }
    return std::isnan(z) ? kMinZoom : std::clamp(z, kMinZoom, kMaxZoom);
}

// logic::canvas::zoom_step.
qreal zoomStep(qreal zoom, int steps)
{
    const qreal z = std::isfinite(zoom) && zoom > 0.0 ? zoom : 1.0;
    return std::clamp(z * std::pow(kZoomStep, std::clamp(steps, -64, 64)), kMinZoom, kMaxZoom);
}

// logic::canvas::TileSpan and extended_tiles, computed exactly as Rust does (f64 from the same f32
// inputs): the tiles of the current level PageCanvas keeps on the GPU and CanvasBackend counts as
// handed over (review M6). tst_pagecanvas pins it against the Rust test's values.
struct TileSpan
{
    std::uint32_t c0 = 0, c1 = 0, r0 = 0, r1 = 0;
    std::uint64_t count = 0;
    bool contains(int tx, int ty) const
    {
        return count > 0 && tx >= 0 && ty >= 0 && std::uint32_t(tx) >= c0 && std::uint32_t(tx) <= c1
            && std::uint32_t(ty) >= r0 && std::uint32_t(ty) <= r1;
    }
};

TileSpan tileSpan(const std::array<double, 4> &r, float pageW, float pageH, int level)
{
    const double s = double(levelScale(level));
    const double tile = kTilePx;
    const double pw = double(pageW) * s;
    const double ph = double(pageH) * s;
    if (!(pw > 0.0 && ph > 0.0 && std::isfinite(pw) && std::isfinite(ph))) {
        return {};
    }
    const auto last
        = [tile](double extent) { return std::max(std::ceil(extent / tile) - 1.0, 0.0); };
    const double maxC = last(pw);
    const double maxR = last(ph);
    const double left = -double(pageW) / 2.0;
    const double x0 = (r[0] - left) * s;
    const double x1 = (r[0] + r[2] - left) * s;
    const double y0 = r[1] * s;
    const double y1 = (r[1] + r[3]) * s;
    if (!(std::isfinite(x0) && std::isfinite(x1) && std::isfinite(y0) && std::isfinite(y1))
        || x1 <= 0.0 || y1 <= 0.0 || x0 >= pw || y0 >= ph || x1 <= x0 || y1 <= y0) {
        return {};
    }
    TileSpan out;
    out.c0 = std::uint32_t(std::clamp(std::floor(x0 / tile), 0.0, maxC));
    out.c1 = std::uint32_t(std::clamp(std::ceil(x1 / tile) - 1.0, 0.0, maxC));
    out.r0 = std::uint32_t(std::clamp(std::floor(y0 / tile), 0.0, maxR));
    out.r1 = std::uint32_t(std::clamp(std::ceil(y1 / tile) - 1.0, 0.0, maxR));
    out.count = std::uint64_t(out.c1 - out.c0 + 1) * std::uint64_t(out.r1 - out.r0 + 1);
    return out;
}

TileSpan extendedTiles(const std::array<float, 4> &view, float pageW, float pageH, int level)
{
    const std::uint64_t tileBytes = std::uint64_t(kTilePx) * kTilePx * 4;
    const double x = view[0];
    const double y = view[1];
    const double w = view[2];
    const double h = view[3];
    TileSpan out;
    for (const double f : {1.0, 0.5, 0.25, 0.0}) {
        out = tileSpan(
            {x - f * w, y - f * h, w + 2.0 * f * w, h + 2.0 * f * h}, pageW, pageH, level);
        if (out.count * tileBytes <= std::uint64_t(kRingBudget)) {
            break;
        }
    }
    return out;
}

QString fromRust(const rust::String &s)
{
    return QString::fromUtf8(s.data(), qsizetype(s.size()));
}

quint64 tileKey(int level, int tx, int ty)
{
    return (quint64(quint8(level)) << 32U) | (quint64(quint16(tx)) << 16U) | quint64(quint16(ty));
}

// A geometry node of plain coloured triangles (find hits, selection, highlights).
QSGGeometryNode *colouredNode(bool multiply)
{
    auto *geometry = new QSGGeometry(QSGGeometry::defaultAttributes_ColoredPoint2D(), 0);
    geometry->setDrawingMode(QSGGeometry::DrawTriangles);
    auto *node = new QSGGeometryNode;
    node->setGeometry(geometry);
    node->setMaterial(new HighlightMaterial(multiply));
    node->setFlags(QSGNode::OwnsGeometry | QSGNode::OwnsMaterial);
    return node;
}

struct Rgba
{
    uchar r, g, b, a;
};

Rgba rgbaOf(std::uint32_t v)
{
    return {uchar(v >> 24U), uchar(v >> 16U), uchar(v >> 8U), uchar(v)};
}

Rgba rgbaOf(const QColor &c)
{
    return {uchar(c.red()), uchar(c.green()), uchar(c.blue()), uchar(c.alpha())};
}

void setVertex(QSGGeometry::ColoredPoint2D &v, QPointF p, Rgba c)
{
    v.set(float(p.x()), float(p.y()), c.r, c.g, c.b, c.a);
}

// Fills `node` with two triangles per quad (corners ul, ur, ll, lr, MuPDF's order).
void fillQuads(QSGGeometryNode *node, const std::vector<std::array<QPointF, 4>> &quads, Rgba colour)
{
    QSGGeometry *g = node->geometry();
    g->allocate(int(quads.size() * 6));
    QSGGeometry::ColoredPoint2D *v = g->vertexDataAsColoredPoint2D();
    for (const auto &q : quads) {
        setVertex(*v++, q[0], colour);
        setVertex(*v++, q[1], colour);
        setVertex(*v++, q[2], colour);
        setVertex(*v++, q[2], colour);
        setVertex(*v++, q[1], colour);
        setVertex(*v++, q[3], colour);
    }
    node->markDirty(QSGNode::DirtyGeometry);
}

std::array<QPointF, 4> corners(const paperline::bridge::QuadF &q)
{
    return {QPointF(q.p[0], q.p[1]), QPointF(q.p[2], q.p[3]), QPointF(q.p[4], q.p[5]),
        QPointF(q.p[6], q.p[7])};
}

// The four edges of each quad as thin quads `width` page units wide (the link hover outline).
std::vector<std::array<QPointF, 4>> outlines(
    const std::vector<paperline::bridge::QuadF> &quads, qreal width)
{
    std::vector<std::array<QPointF, 4>> out;
    out.reserve(quads.size() * 4);
    for (const auto &q : quads) {
        const auto c = corners(q);
        const std::array<std::pair<QPointF, QPointF>, 4> edges
            = {{{c[0], c[1]}, {c[1], c[3]}, {c[3], c[2]}, {c[2], c[0]}}};
        for (const auto &[a, b] : edges) {
            const QPointF d = b - a;
            const qreal len = std::hypot(d.x(), d.y());
            if (!(len > 0.0) || !std::isfinite(len)) {
                continue;
            }
            const QPointF n = QPointF(-d.y(), d.x()) * (width / 2.0 / len);
            out.push_back({a + n, b + n, a - n, b - n});
        }
    }
    return out;
}

std::size_t hashQuads(const rust::Vec<paperline::bridge::QuadF> &quads)
{
    return qHashBits(quads.data(), quads.size() * sizeof(paperline::bridge::QuadF));
}

} // namespace

// The canvas's scene graph (spec §5.4, §8.1): built once, then only updated. Owned by the scene
// graph; this struct only names the nodes.
struct PageCanvas::Nodes
{
    QSGTransformNode *root
        = nullptr; // view: translate(item centre) · scale(zoom) · translate(−center)
    QSGSimpleRectNode *shadowFar = nullptr;
    QSGSimpleRectNode *shadowNear = nullptr;
    QSGSimpleRectNode *border = nullptr;
    QSGSimpleRectNode *paper = nullptr;
    QSGTransformNode *tilesPrev = nullptr; // tile pixels of the level shown under the current one
    QSGTransformNode *tiles = nullptr; // tile pixels of the current level
    QSGClipNode *templateClip = nullptr; // the page rectangle
    QSGTransformNode *templateSpace = nullptr; // template space (from the page's top-left)
    QSGGeometryNode *highlights = nullptr;
    QSGNode *text = nullptr; // E12
    QSGNode *ink = nullptr; // one container per layer, in tree order
    QSGNode *overlays = nullptr;
    QSGGeometryNode *find = nullptr;
    QSGGeometryNode *selection = nullptr;
    QSGGeometryNode *hover = nullptr;
    QHash<quint64, QSGImageNode *> prevTiles;
    QHash<quint64, QSGImageNode *> curTiles;
    QRectF pageRect;
    qreal paperZoom = 0;
    QMatrix4x4 view;
};

std::array<std::uint64_t, 5> PageCanvas::extendedTileSpan(
    const std::array<float, 4> &view, float pageW, float pageH, int level)
{
    const TileSpan t = extendedTiles(view, pageW, pageH, level);
    return {t.c0, t.c1, t.r0, t.r1, t.count};
}

std::size_t PageCanvas::eraserLayersWithin(
    QSize frame, const std::vector<std::pair<std::uint8_t, bool>> &layers)
{
    // Bottom layer first: each costs its colour and stencil textures, and its backdrop factor
    // when it has multiply ink, at the frame's size (the most its textures grow to).
    const qint64 pixels = qint64(std::max(frame.width(), 1)) * std::max(frame.height(), 1);
    qint64 used = 0;
    std::size_t admitted = 0;
    for (const auto &layer : layers) {
        const qint64 cost = pixels * 4 * (layer.second ? 3 : 2);
        if (used + cost > kEraserLayerBudget) {
            break;
        }
        used += cost;
        ++admitted;
    }
    return admitted;
}

PageCanvas::PageCanvas(QQuickItem *parent)
    : QQuickItem(parent)
    , m_backend(paperline::bridge::canvas_backend_for(0))
    , m_tiles(std::make_unique<TileCache>())
{
    setFlag(ItemHasContents, true);
    m_settle.setSingleShot(true);
    m_settle.setInterval(kSettleMs);
    connect(&m_settle, &QTimer::timeout, this, &PageCanvas::onSettled);
    m_recheck.setSingleShot(true);
    m_recheck.setInterval(kRecheckMs);
    connect(&m_recheck, &QTimer::timeout, this, [this] { pushViewport(true, false); });
    m_layerNodes.assign(kLayerCount, nullptr);
    // E13: view-mode input (wheel, drags, links, selection, pinch, touch, the document keys).
    setAcceptedMouseButtons(Qt::LeftButton | Qt::MiddleButton);
    setAcceptHoverEvents(true);
    setAcceptTouchEvents(true);
    setFlag(ItemIsFocusScope);
    setActiveFocusOnTab(true);
    m_input = new CanvasInput(this);
}

PageCanvas::~PageCanvas()
{
    // First: a device loss during destruction must not reach members being destroyed (review M7).
    disconnect(m_invalidated);
    // QQuickItem's destructor cannot reach the override: hand the textures to the render thread
    // here.
    handOverGpu();
    delete m_nodes; // the names only: the scene graph owns the nodes
}

// --- properties

QObject *PageCanvas::session() const
{
    return m_session;
}

void PageCanvas::setSession(QObject *session)
{
    if (session == m_session) {
        return;
    }
    disconnect(m_renderReady);
    disconnect(m_sessionPage);
    m_session = session;
    if (session != nullptr) {
        const QMetaObject *meta = session->metaObject();
        const int ready = meta->indexOfSignal("renderReady()");
        if (ready >= 0) {
            m_renderReady = connect(session, meta->method(ready), this,
                metaObject()->method(metaObject()->indexOfSlot("onRenderReady()")),
                Qt::QueuedConnection);
        }
        const int page = meta->indexOfSignal("pageChanged()");
        if (page >= 0) {
            m_sessionPage = connect(session, meta->method(page), this,
                metaObject()->method(metaObject()->indexOfSlot("onSessionPageChanged()")),
                Qt::QueuedConnection);
        }
    }
    emit sessionChanged();
    setSessionId(session != nullptr ? session->property("sessionId").toULongLong() : 0);
    if (session != nullptr) {
        onSessionPageChanged();
    }
}

quint64 PageCanvas::sessionId() const
{
    return m_sessionId;
}

void PageCanvas::setSessionId(quint64 id)
{
    if (id == m_sessionId) {
        return;
    }
    m_sessionId = id;
    m_backend = paperline::bridge::canvas_backend_for(id);
    // F2a: the new session's viewport is marked afresh.
    m_perfEpoch = UINT64_MAX;
    m_perfPage = UINT32_MAX;
    m_perfLevel = 0;
    m_perfAnyPage = false;
    if (m_visibleState) {
        m_backend->set_visible(true);
    }
    m_resetScene = true;
    m_lastPageSize = QSizeF();
    m_anchorOffsets.clear();
    m_anchorsDirty = true;
    // E12: the new session's page is laid out at the next polish, and its anchors set again.
    m_textKey = TextKey{};
    m_textStamp = 0;
    polish();
    emit sessionIdChanged();
    refit();
    refreshStatus();
}

int PageCanvas::page() const
{
    return m_page;
}

void PageCanvas::setPage(int page)
{
    page = std::max(page, 0);
    if (page == m_page) {
        return;
    }
    m_page = page;
    m_haveCover = false;
    m_anchorOffsets.clear(); // anchor groups are the page's
    m_anchorsDirty = true;
    // E12: the new page is laid out at the next polish and its anchors set again, even when the
    // page went A -> B -> A before that polish (E12 review I1).
    m_textKey = TextKey{};
    m_textStamp = 0;
    polish();
    emit pageChanged();
    if (m_fitMode == QLatin1String("none")) {
        // Keep the zoom and start at the page's top.
        m_center.setY((height() / 2.0 - kPadY) / m_zoom);
    }
    refit();
    refreshStatus();
}

qreal PageCanvas::zoom() const
{
    return m_zoom;
}

QString PageCanvas::fitMode() const
{
    return m_fitMode;
}

void PageCanvas::setFitMode(const QString &mode)
{
    static const QStringList modes = {QStringLiteral("page"), QStringLiteral("width"),
        QStringLiteral("height"), QStringLiteral("none")};
    if (!modes.contains(mode) || mode == m_fitMode) {
        return;
    }
    m_fitMode = mode;
    emit fitModeChanged();
    refit();
}

QPointF PageCanvas::center() const
{
    return m_center;
}

QRectF PageCanvas::pageRect() const
{
    const QSizeF page = pageSize();
    return QRectF(pageToItem(QPointF(-page.width() / 2.0, 0.0)),
        pageToItem(QPointF(page.width() / 2.0, page.height())));
}

bool PageCanvas::gestureActive() const
{
    return m_gesture;
}

QString PageCanvas::pageError() const
{
    return m_pageError;
}

bool PageCanvas::pagePartial() const
{
    return m_pagePartial;
}

bool PageCanvas::panLock() const
{
    return m_panLock;
}

void PageCanvas::setPanLock(bool lock)
{
    if (lock != m_panLock) {
        m_panLock = lock;
        emit panLockChanged();
    }
}

QColor PageCanvas::highlightColor() const
{
    return m_highlightColor;
}

void PageCanvas::setHighlightColor(const QColor &color)
{
    if (color != m_highlightColor) {
        m_highlightColor = color;
        m_overlaysDirty = true;
        emit highlightColorChanged();
        update();
    }
}

QColor PageCanvas::selectionColor() const
{
    return m_selectionColor;
}

void PageCanvas::setSelectionColor(const QColor &color)
{
    if (color != m_selectionColor) {
        m_selectionColor = color;
        m_overlaysDirty = true;
        emit selectionColorChanged();
        update();
    }
}

QColor PageCanvas::paperInk() const
{
    return m_paperInk;
}

void PageCanvas::setPaperInk(const QColor &color)
{
    if (color != m_paperInk) {
        m_paperInk = color;
        emit paperInkChanged();
        update();
    }
}

// --- view

QSizeF PageCanvas::pageSize() const
{
    const paperline::bridge::PageGeom g = m_backend->page_geometry(quint32(m_page));
    if (!g.valid || !(g.width > 0.0F) || !(g.height > 0.0F) || !std::isfinite(g.width)
        || !std::isfinite(g.height)) {
        return kDefaultPage;
    }
    return QSizeF(g.width, g.height);
}

QPointF PageCanvas::itemToPage(QPointF itemPoint) const
{
    const QPointF c(width() / 2.0, height() / 2.0);
    return m_center + (itemPoint - c) / m_zoom;
}

QPointF PageCanvas::pageToItem(QPointF pagePoint) const
{
    const QPointF c(width() / 2.0, height() / 2.0);
    return c + (pagePoint - m_center) * m_zoom;
}

QMatrix4x4 PageCanvas::viewMatrix() const
{
    QMatrix4x4 m;
    m.translate(float(width() / 2.0), float(height() / 2.0));
    m.scale(float(m_zoom), float(m_zoom));
    m.translate(float(-m_center.x()), float(-m_center.y()));
    return m;
}

QRectF PageCanvas::visiblePageRect() const
{
    return QRectF(itemToPage(QPointF(0, 0)), itemToPage(QPointF(width(), height())));
}

void PageCanvas::clampCenter()
{
    const QSizeF page = pageSize();
    const auto axis = [this](qreal c, qreal lo, qreal hi, qreal view, qreal pad) {
        if ((hi - lo) * m_zoom + 2.0 * pad <= view) {
            return (lo + hi) / 2.0; // it fits: centred
        }
        // The page's edge comes at most `pad` inside the view's edge.
        const qreal half = (view / 2.0 - pad) / m_zoom;
        return std::clamp(c, lo + half, hi - half);
    };
    m_center = QPointF(axis(m_center.x(), -page.width() / 2.0, page.width() / 2.0, width(), kPadX),
        axis(m_center.y(), 0.0, page.height(), height(), kPadY));
}

void PageCanvas::refit()
{
    const QSizeF page = pageSize();
    const QSizeF view = size();
    const qreal before = m_zoom;
    if (m_fitMode != QLatin1String("none")) {
        m_zoom = fitZoom(m_fitMode, page, view);
        if (m_fitMode == QLatin1String("width")) {
            m_center = QPointF(0.0, (view.height() / 2.0 - kPadY) / m_zoom); // the page's top
        } else {
            m_center = QPointF(0.0, page.height() / 2.0);
        }
    }
    clampCenter();
    if (m_zoom != before) {
        emit zoomChanged();
    }
    emit centerChanged();
    emit pageRectChanged();
    pushViewport(true, true);
}

void PageCanvas::viewChanged(bool zoomChanged)
{
    clampCenter();
    if (zoomChanged) {
        emit this->zoomChanged();
    }
    emit centerChanged();
    emit pageRectChanged();
    if (m_gesture || zoomChanged) {
        // GPU scaling now, tiles at the new level once the view settles (spec §8.3).
        pushViewport(false, false);
        m_settle.start();
    } else {
        pushViewport(true, true);
    }
}

void PageCanvas::onSettled()
{
    if (!m_gesture) {
        pushViewport(true, true);
    }
}

void PageCanvas::pushViewport(bool settled, bool armRecheck)
{
    const qreal w = width();
    const qreal h = height();
    if (!(w > 0.0) || !(h > 0.0)) {
        return;
    }
    const qreal dpr = tileDevicePixelRatio();
    const QRectF visible = visiblePageRect();
    m_lastView
        = {float(visible.x()), float(visible.y()), float(visible.width()), float(visible.height())};
    m_backend->set_viewport(quint32(m_page), m_lastView[0], m_lastView[1], m_lastView[2],
        m_lastView[3], float(m_zoom), float(dpr), settled);
    if (settled) {
        m_level = levelFor(m_zoom * dpr);
        if (armRecheck) {
            m_recheck.start();
        }
    }
    update();
}

void PageCanvas::setZoomAround(qreal zoom, QPointF itemPoint)
{
    const QPointF anchor = itemToPage(itemPoint);
    const qreal before = m_zoom;
    m_zoom = std::clamp(zoom, kMinZoom, kMaxZoom);
    if (m_fitMode != QLatin1String("none")) {
        m_fitMode = QStringLiteral("none");
        emit fitModeChanged();
    }
    const QPointF c(width() / 2.0, height() / 2.0);
    m_center = anchor - (itemPoint - c) / m_zoom;
    viewChanged(m_zoom != before);
}

void PageCanvas::zoomIn()
{
    setZoomAround(zoomStep(m_zoom, 1), QPointF(width() / 2.0, height() / 2.0));
}

void PageCanvas::zoomOut()
{
    setZoomAround(zoomStep(m_zoom, -1), QPointF(width() / 2.0, height() / 2.0));
}

void PageCanvas::zoomReset()
{
    setZoomAround(1.0, QPointF(width() / 2.0, height() / 2.0));
}

void PageCanvas::fit(const QString &mode)
{
    if (mode == m_fitMode) {
        refit();
    } else {
        setFitMode(mode);
    }
}

void PageCanvas::zoomAt(qreal factor, QPointF itemPoint)
{
    if (!std::isfinite(factor) || !(factor > 0.0)) {
        return;
    }
    setZoomAround(m_zoom * factor, itemPoint);
}

bool PageCanvas::scrollBy(qreal dx, qreal dy)
{
    if (!std::isfinite(dx) || !std::isfinite(dy)) {
        return false;
    }
    const QPointF before = m_center;
    m_center += QPointF(dx, dy) / m_zoom;
    clampCenter();
    const QPointF moved = (m_center - before) * m_zoom;
    const bool vertical = std::abs(dy) >= std::abs(dx);
    const qreal wanted = vertical ? dy : dx;
    const qreal got = vertical ? moved.y() : moved.x();
    if (moved != QPointF()) {
        viewChanged(false);
    }
    return wanted == 0.0 || std::abs(got) > 1e-9;
}

void PageCanvas::beginGesture()
{
    if (!m_gesture) {
        m_gesture = true;
        m_settle.stop();
        emit gestureActiveChanged();
    }
}

void PageCanvas::endGesture()
{
    if (m_gesture) {
        m_gesture = false;
        emit gestureActiveChanged();
        m_settle.start();
    }
}

// --- session and window

void PageCanvas::onRenderReady()
{
    polish(); // E12: the page's text block may have arrived or changed
    if (!m_gesture && !m_settle.isActive()) {
        // The view is unchanged: the backend only acts on what the session changed (new pages,
        // hidden bits) and on tiles still missing.
        pushViewport(true, false);
    } else {
        update();
    }
    refreshStatus();
}

void PageCanvas::onSessionPageChanged()
{
    if (m_session) {
        setPage(m_session->property("currentPage").toInt());
    }
}

void PageCanvas::refreshStatus()
{
    const QString error = fromRust(m_backend->page_error(quint32(m_page)));
    if (error != m_pageError) {
        m_pageError = error;
        emit pageErrorChanged();
    }
    const bool partial
        = m_backend->page_partial(quint32(m_page)) || m_layersPartial || m_text.truncated();
    if (partial != m_pagePartial) {
        m_pagePartial = partial;
        emit pagePartialChanged();
    }
    const QSizeF page = pageSize();
    if (page != m_lastPageSize) {
        const bool first = m_lastPageSize.isEmpty();
        // E13: a view scrolled to the page's bottom edge (a backward page flip, or the user)
        // keeps it when the page's size arrives late or changes, instead of refitting to the top.
        const bool bottom = !first && showsBottomEdge(m_lastPageSize);
        m_lastPageSize = page;
        if (!first) {
            refit(); // the session described the page: its size changed
            if (bottom) {
                m_center.setY(page.height()); // clamped to the bottom edge
                viewChanged(false);
            }
        }
    }
}

bool PageCanvas::showsBottomEdge(QSizeF page) const
{
    // Scrolled down (the top edge is above the view) until the bottom edge sits at its padding.
    const qreal top = pageToItem(QPointF(0.0, 0.0)).y();
    const qreal bottom = pageToItem(QPointF(0.0, page.height())).y();
    return top < kPadY - 0.5 && std::abs(bottom - (height() - kPadY)) < 0.5;
}

void PageCanvas::geometryChange(const QRectF &newGeometry, const QRectF &oldGeometry)
{
    QQuickItem::geometryChange(newGeometry, oldGeometry);
    if (newGeometry.size() != oldGeometry.size()) {
        refit();
    }
}

void PageCanvas::itemChange(ItemChange change, const ItemChangeData &value)
{
    QQuickItem::itemChange(change, value);
    if (change == ItemSceneChange) {
        connectWindow(value.window);
    } else if (change == ItemVisibleHasChanged) {
        updateVisibility();
    } else if (change == ItemDevicePixelRatioHasChanged) {
        // A move to a screen of another scale: the tile level follows at once (review M8).
        pushViewport(true, true);
    }
}

void PageCanvas::connectWindow(QQuickWindow *window)
{
    disconnect(m_invalidated);
    disconnect(m_windowVisibility);
    m_window = window;
    if (window != nullptr) {
        m_invalidated = connect(window, &QQuickWindow::sceneGraphInvalidated, this,
            &PageCanvas::sceneGraphInvalidated, Qt::DirectConnection);
        m_windowVisibility
            = connect(window, &QWindow::visibilityChanged, this, &PageCanvas::onWindowVisibility);
    }
    updateVisibility();
    refit();
}

void PageCanvas::onWindowVisibility()
{
    updateVisibility();
}

void PageCanvas::updateVisibility()
{
    const bool visible = isVisible() && m_window && m_window->isVisible()
        && m_window->visibility() != QWindow::Minimized
        && m_window->visibility() != QWindow::Hidden;
    if (visible == m_visibleState) {
        return;
    }
    m_visibleState = visible;
    m_backend->set_visible(visible);
    // The GPU tile budget halves while hidden (spec §8.3); applied in the next frame.
    m_hidden = !visible;
    update();
}

namespace {
// Textures handed to the render thread for deletion (PageCanvas::handOverGpu).
struct GpuGarbage
{
    std::unique_ptr<TileCache> tiles;
    QList<QSGTexture *> textures;
    ~GpuGarbage()
    {
        qDeleteAll(textures);
    }
    GpuGarbage() = default;
    GpuGarbage(const GpuGarbage &) = delete;
    GpuGarbage &operator=(const GpuGarbage &) = delete;
};
} // namespace

void PageCanvas::releaseResources()
{
    handOverGpu();
    update();
}

void PageCanvas::handOverGpu()
{
    auto garbage = std::make_unique<GpuGarbage>();
    {
        QMutexLocker lock(&m_gpuMutex);
        garbage->tiles = std::exchange(m_tiles, std::make_unique<TileCache>());
        garbage->textures = m_imageTextures.values();
        m_imageTextures.clear();
    }
    m_releaseGpu = true;
    QQuickWindow *w = m_window;
    if (w == nullptr) {
        return; // no textures: a window makes them, and leaving it handed them over
    }
    // Until the window's next sync the scene graph holds the nodes that draw these textures, and
    // the render thread may draw them again. That sync deletes the nodes (or updatePaintNode drops
    // them, m_releaseGpu) and then runs this job, the textures' only owner, on the render thread
    // (G49). A hidden window keeps the job until it is shown again. If the scene graph is cleaned
    // up first (the window is destroyed, the device is lost), Qt deletes the nodes and then runs
    // the job, on the render thread too. Only a window already in its destructor deletes the job
    // without running it, on this thread: its nodes are gone, and so are the textures
    // (sceneGraphInvalidated()), except those of the software scene graph, which renders on this
    // thread.
    w->scheduleRenderJob(
        QRunnable::create([garbage = std::move(garbage)]() mutable { garbage.reset(); }),
        QQuickWindow::AfterSynchronizingStage);
}

void PageCanvas::sceneGraphInvalidated()
{
    // Render thread, every node already deleted (device loss, spec §13.1): drop the textures; the
    // next frame rebuilds everything from the Rust side.
    QMutexLocker lock(&m_gpuMutex);
    m_tiles->clear();
    qDeleteAll(m_imageTextures);
    m_imageTextures.clear();
    m_releaseGpu = true;
}

paperline::bridge::CanvasBackend *PageCanvas::backend()
{
    return &*m_backend;
}

void PageCanvas::setAnchorOffset(std::int32_t group, QPointF offset)
{
    if (group < 0 || !std::isfinite(offset.x()) || !std::isfinite(offset.y())) {
        return;
    }
    m_anchorOffsets.insert(group, offset);
    m_anchorsDirty = true;
    update();
}

qreal PageCanvas::tileDevicePixelRatio() const
{
    return window() != nullptr ? window()->effectiveDevicePixelRatio() : 1.0;
}

int PageCanvas::tileLevel() const
{
    return m_level;
}

int PageCanvas::tilesUploaded() const
{
    return m_tilesUploaded;
}

int PageCanvas::gpuGeneration() const
{
    return m_gpuGeneration;
}

int PageCanvas::inkBatches() const
{
    return m_inkBatches;
}

int PageCanvas::imagesUploaded() const
{
    return m_imagesUploaded;
}

int PageCanvas::imageNodeCount() const
{
    return m_imageNodeCount;
}

qint64 PageCanvas::pinnedTileBytes() const
{
    return m_pinnedBytes;
}

QMatrix4x4 PageCanvas::tileMatrix() const
{
    return m_nodes != nullptr ? m_nodes->tiles->matrix() : QMatrix4x4();
}

int PageCanvas::gpuTileCount() const
{
    return m_gpuTileCount;
}

int PageCanvas::maxUploadsInOneFrame() const
{
    return m_maxUploads;
}

void PageCanvas::setOverlay(Overlay overlay, std::vector<paperline::bridge::QuadF> quads)
{
    if (overlay == Overlay::Selection) {
        m_selection = std::move(quads);
    } else {
        m_hover = std::move(quads);
    }
    m_overlaysDirty = true;
    update();
}

// --- scene graph (render thread, GUI thread blocked)

PageCanvas::Nodes *PageCanvas::buildTree()
{
    auto *n = new Nodes;
    n->root = new QSGTransformNode;
    const auto rect = [n](const QColor &colour) {
        auto *r = new QSGSimpleRectNode(QRectF(), colour);
        n->root->appendChildNode(r);
        return r;
    };
    n->shadowFar = rect(kShadowFar);
    n->shadowNear = rect(kShadowNear);
    n->border = rect(kBorder);
    n->paper = rect(Qt::white);
    n->tilesPrev = new QSGTransformNode;
    n->root->appendChildNode(n->tilesPrev);
    n->tiles = new QSGTransformNode;
    n->root->appendChildNode(n->tiles);
    n->templateClip = new QSGClipNode;
    n->templateClip->setIsRectangular(true);
    auto *clipGeometry = new QSGGeometry(QSGGeometry::defaultAttributes_Point2D(), 4);
    n->templateClip->setGeometry(clipGeometry);
    n->templateClip->setFlag(QSGNode::OwnsGeometry);
    n->root->appendChildNode(n->templateClip);
    n->templateSpace = new QSGTransformNode;
    n->templateClip->appendChildNode(n->templateSpace);
    n->highlights = colouredNode(true);
    n->root->appendChildNode(n->highlights);
    n->text = new QSGNode;
    n->root->appendChildNode(n->text);
    n->ink = new QSGNode;
    n->root->appendChildNode(n->ink);
    n->overlays = new QSGNode;
    n->root->appendChildNode(n->overlays);
    n->find = colouredNode(false);
    n->overlays->appendChildNode(n->find);
    n->selection = colouredNode(false);
    n->overlays->appendChildNode(n->selection);
    n->hover = colouredNode(false);
    n->overlays->appendChildNode(n->hover);
    return n;
}

QSGNode *PageCanvas::updatePaintNode(QSGNode *oldNode, UpdatePaintNodeData *)
{
    if (oldNode == nullptr || m_nodes == nullptr) {
        // The first frame, or the scene graph deleted every node (device loss, another window).
        delete m_nodes;
        m_nodes = buildTree();
        m_meshNodes.clear();
        m_anchorNodes.clear();
        m_eraserLayers.clear();
        m_layerNodes.assign(kLayerCount, nullptr);
        m_inkOrder.clear();
        m_imageNodes.clear();
        m_imageNodeCount = 0;
        m_highlightHash = 0;
        m_imageHash = 0;
        m_findHash = 0;
        m_overlaysDirty = true;
        m_haveCover = false;
        if (m_builtOnce) {
            ++m_gpuGeneration;
            QMutexLocker lock(&m_gpuMutex);
            m_tiles->clear();
            qDeleteAll(m_imageTextures);
            m_imageTextures.clear();
            m_backend->invalidate_gpu();
        }
        m_builtOnce = true;
        m_releaseGpu = false;
        m_resetScene = false;
    } else if (m_releaseGpu.exchange(false) || m_resetScene.exchange(false)) {
        dropGpuNodes();
        m_backend->invalidate_gpu();
    }
    // Eraser layers were admitted for the frame's size: another size may admit more or fewer, so
    // the ink is handed over again (a window resize across a threshold only).
    const QSize frame = framePixels();
    if (!m_eraserLayerList.empty() && frame != m_admitFrame) {
        const std::size_t before = m_admitted;
        admitEraserLayers(frame);
        if (m_admitted != before) {
            dropGpuNodes();
            m_backend->invalidate_gpu();
        }
    }
    QMutexLocker lock(&m_gpuMutex);
    const std::int64_t budget
        = m_hidden ? TileCache::kDefaultBudget / 2 : TileCache::kDefaultBudget;
    if (m_tiles->budget() != budget) {
        m_tiles->setBudget(budget);
    }
    m_tiles->beginFrame();
    updatePaper();
    const QMatrix4x4 view = viewMatrix();
    if (view != m_nodes->view) {
        m_nodes->view = view;
        m_nodes->root->setMatrix(view);
    }
    // A tile delivered again replaces the texture its nodes draw: layoutTiles re-points or removes
    // every such node, so the replaced textures (at most kMaxUploads) live until it returns (G42).
    std::vector<std::unique_ptr<QSGTexture>> replaced;
    const int uploaded = uploadTiles(replaced);
    layoutTiles();
    replaced.clear();
    syncInk();
    // Task F2a: viewport_any and viewport_sharp land on the swap that shows what take_tiles and
    // take_ink just handed over.
    if (paperline::PerfMarks::enabled()) {
        const auto vs = m_backend->viewport_state();
        if (vs.epoch != m_perfEpoch) {
            m_perfEpoch = vs.epoch;
            m_perfLevel = 0;
        }
        if (vs.page != m_perfPage) {
            m_perfPage = vs.page;
            m_perfAnyPage = false;
        }
        if (vs.level >= 1 && !m_perfAnyPage) {
            m_perfAnyPage = true;
            paperline::PerfMarks::markAtNextSwap(
                window(), paperline::PerfMarks::ViewportAny, vs.page);
        }
        if (vs.level == 2 && m_perfLevel < 2) {
            paperline::PerfMarks::markAtNextSwap(
                window(), paperline::PerfMarks::ViewportSharp, vs.page);
        }
        m_perfLevel = vs.level;
    }
    if (m_anchorsDirty.exchange(false)) {
        applyAnchors();
    }
    syncText();
    // Images arrive after their page's ink, as each decodes (review round 3): looked at every
    // frame, rebuilt when the ink or the page's images changed.
    const rust::Vec<paperline::bridge::ImagePod> pods = m_backend->images(quint32(m_page));
    std::size_t imageHash = pods.size();
    for (const auto &pod : pods) {
        imageHash
            = qHashMulti(imageHash, pod.id, pod.width, pod.height, pod.before_mesh, pod.layer);
    }
    const bool imagesChanged = imageHash != m_imageHash;
    if (m_inkBatch || imagesChanged) {
        m_imageHash = imageHash;
        syncImages(pods);
    }
    if (m_inkBatch) {
        syncHighlights();
    }
    syncOverlays();
    m_tiles->evict();
    m_gpuTileCount = m_tiles->size();
    m_pinnedBytes = m_tiles->pinnedBytes();
    if (uploaded > m_maxUploads) {
        m_maxUploads = uploaded;
    }
    if (uploaded >= int(kMaxUploads)) {
        update(); // more tiles wait: the next frame takes the next eight
    }
    if (m_inkBatch || imagesChanged) {
        m_inkBatch = false;
        // pagePartial and pageError follow the new ink and images (GUI thread).
        QMetaObject::invokeMethod(this, &PageCanvas::refreshStatus, Qt::QueuedConnection);
    }
    return m_nodes->root;
}

// --- typed text (E12)

void PageCanvas::updatePolish()
{
    QQuickItem::updatePolish();
    const quint32 page = quint32(m_page);
    // Every renderReady polishes: the block crosses the bridge only when its stamp changed.
    const quint64 stamp = m_backend->text_stamp(page);
    if (stamp != 0 && stamp == m_textStamp && m_textKey.page == m_page
        && m_textKey.session == m_sessionId) {
        return;
    }
    m_textStamp = stamp;
    const paperline::bridge::TextBlockDesc block = m_backend->text_block(page);
    TextKey key;
    key.session = m_sessionId;
    key.page = m_page;
    key.present = block.present;
    key.hidden = block.hidden;
    key.hash = block.content_hash;
    key.x = std::bit_cast<quint32>(block.x);
    key.y = std::bit_cast<quint32>(block.y);
    key.width = std::bit_cast<quint32>(block.width);
    key.paragraphs = block.paragraphs.size();
    key.anchors.reserve(block.anchors.size());
    for (const auto &a : block.anchors) {
        key.anchors.push_back({a.group, a.paragraph, a.offset, std::bit_cast<quint32>(a.origin_x)});
    }
    if (key == m_textKey) {
        return;
    }
    TextKey shown = key;
    shown.hidden = m_textKey.hidden;
    const bool relayout = !(shown == m_textKey);
    m_textKey = std::move(key);
    if (relayout && !block.present) {
        m_text.clear();
    } else if (relayout) {
        m_text.layout(block);
        rust::Vec<paperline::bridge::TextLineDesc> lines;
        lines.reserve(m_text.lines().size());
        for (const auto &line : m_text.lines()) {
            lines.push_back(line);
        }
        rust::Vec<paperline::bridge::AnchorPos> anchors;
        anchors.reserve(m_text.anchors().size());
        for (const auto &anchor : m_text.anchors()) {
            anchors.push_back(anchor);
        }
        m_backend->set_text_lines(page, std::move(lines), std::move(anchors));
        // The anchored groups move with their character's line: (origin_x, line top).
        for (const auto &anchor : m_text.anchors()) {
            if (anchor.group <= quint32(std::numeric_limits<std::int32_t>::max())) {
                setAnchorOffset(std::int32_t(anchor.group), QPointF(anchor.x, anchor.y));
            }
        }
    }
    // E13: a typed selection names the old layout; a find hit waiting for its rectangle has one.
    m_input->textLaidOut();
    m_textDirty = true;
    update();
    refreshStatus(); // a layout past the paragraph or line limits makes the page partial
}

const TextLayoutEngine &PageCanvas::textLayout() const
{
    return m_text;
}

bool PageCanvas::typedTextCurrent() const
{
    return m_textKey.present && !m_textKey.hidden && m_textKey.page == m_page
        && m_textKey.session == m_sessionId && !m_text.layouts().empty();
}

QHash<std::int32_t, QPointF> PageCanvas::anchorOffsets() const
{
    return m_anchorOffsets;
}

bool PageCanvas::textDrawn() const
{
    return m_textBuilt;
}

CanvasInput *PageCanvas::input() const
{
    return m_input;
}

int PageCanvas::findOverlayQuads() const
{
    return m_findQuads;
}

void PageCanvas::ensureVisible(QRectF pageRect)
{
    const QRectF r = pageRect.normalized();
    if (!std::isfinite(r.left()) || !std::isfinite(r.top()) || !std::isfinite(r.right())
        || !std::isfinite(r.bottom())) {
        return;
    }
    const QRectF view = visiblePageRect();
    // Per axis: an edge outside the view comes to the view's edge; a rectangle larger than the
    // view shows its start, unless it already covers the whole view.
    const auto shift = [](qreal lo, qreal hi, qreal vlo, qreal vhi) {
        if (hi - lo > vhi - vlo) {
            return lo <= vlo && hi >= vhi ? 0.0 : lo - vlo;
        }
        if (lo < vlo) {
            return lo - vlo;
        }
        return hi > vhi ? hi - vhi : 0.0;
    };
    const qreal dx = shift(r.left(), r.right(), view.left(), view.right());
    const qreal dy = shift(r.top(), r.bottom(), view.top(), view.bottom());
    if (dx == 0.0 && dy == 0.0) {
        return;
    }
    m_center += QPointF(dx, dy);
    viewChanged(false);
}

// --- input (E13): forwarded to CanvasInput

bool PageCanvas::event(QEvent *event)
{
    if (event->type() == QEvent::NativeGesture) {
        const bool used = m_input->nativeGesture(static_cast<QNativeGestureEvent *>(event));
        event->setAccepted(used);
        return used;
    }
    if (event->type() == QEvent::ShortcutOverride
        && m_input->key(static_cast<QKeyEvent *>(event))) {
        event->accept();
        return true;
    }
    return QQuickItem::event(event);
}

void PageCanvas::wheelEvent(QWheelEvent *event)
{
    if (!m_input->wheel(event)) {
        event->ignore();
    }
}

void PageCanvas::mousePressEvent(QMouseEvent *event)
{
    forceActiveFocus(Qt::MouseFocusReason);
    if (!m_input->press(event)) {
        event->ignore();
    }
}

void PageCanvas::mouseMoveEvent(QMouseEvent *event)
{
    if (!m_input->move(event)) {
        event->ignore();
    }
}

void PageCanvas::mouseReleaseEvent(QMouseEvent *event)
{
    if (!m_input->release(event)) {
        event->ignore();
    }
}

void PageCanvas::mouseUngrabEvent()
{
    m_input->cancel();
}

void PageCanvas::hoverEnterEvent(QHoverEvent *event)
{
    if (!m_input->hover(event)) {
        event->ignore();
    }
}

void PageCanvas::hoverMoveEvent(QHoverEvent *event)
{
    if (!m_input->hover(event)) {
        event->ignore();
    }
}

void PageCanvas::hoverLeaveEvent(QHoverEvent *event)
{
    if (!m_input->hover(event)) {
        event->ignore();
    }
}

void PageCanvas::keyPressEvent(QKeyEvent *event)
{
    if (!m_input->key(event)) {
        event->ignore();
    }
}

void PageCanvas::touchEvent(QTouchEvent *event)
{
    if (!m_input->touch(event)) {
        event->ignore();
    }
}

void PageCanvas::touchUngrabEvent()
{
    m_input->cancel();
}

void PageCanvas::syncText()
{
    // Render thread, GUI thread blocked: the engine's layouts are read here, never changed.
    const bool lost = m_textBuilt && m_nodes->text->childCount() == 0; // the tree was built again
    if (!m_textDirty.exchange(false) && !lost && m_textColour == m_paperInk) {
        return;
    }
    while (QSGNode *child = m_nodes->text->firstChild()) {
        m_nodes->text->removeChildNode(child);
        delete child;
    }
    m_textBuilt = false;
    m_textColour = m_paperInk;
    QQuickWindow *win = window();
    if (m_textKey.hidden || win == nullptr
        || (m_text.layouts().empty() && m_text.markerLayouts().empty())) {
        return;
    }
    QSGTextNode *node = win->createTextNode();
    if (node == nullptr) {
        return;
    }
    node->setColor(m_paperInk);
    // A layout's glyph positions are relative to its position (QTextLine::glyphRuns): each is added
    // at its own position, page units.
    for (const auto &layout : m_text.layouts()) {
        node->addTextLayout(layout->position(), layout.get());
    }
    for (const auto &marker : m_text.markerLayouts()) {
        node->addTextLayout(marker->position(), marker.get());
    }
    m_nodes->text->appendChildNode(node);
    // Checked checkboxes: pl-render's strike bars, in the text's colour, above the glyphs.
    if (!m_text.strikes().empty()) {
        QSGGeometryNode *bars = colouredNode(false);
        std::vector<std::array<QPointF, 4>> quads;
        quads.reserve(m_text.strikes().size());
        for (const QRectF &r : m_text.strikes()) {
            quads.push_back({r.topLeft(), r.topRight(), r.bottomLeft(), r.bottomRight()});
        }
        fillQuads(bars, quads, rgbaOf(m_paperInk));
        m_nodes->text->appendChildNode(bars);
    }
    m_textBuilt = true;
}

void PageCanvas::dropGpuNodes()
{
    ++m_gpuGeneration;
    for (auto it = m_meshNodes.begin(); it != m_meshNodes.end(); ++it) {
        QSGNode *node = it->node;
        if (node->parent() != nullptr) {
            node->parent()->removeChildNode(node);
        }
        delete node;
    }
    m_meshNodes.clear();
    for (QSGTransformNode *anchor : std::as_const(m_anchorNodes)) {
        if (anchor->parent() != nullptr) {
            anchor->parent()->removeChildNode(anchor);
        }
        delete anchor;
    }
    m_anchorNodes.clear();
    dropEraserLayers();
    for (QSGNode *image : std::as_const(m_imageNodes)) {
        if (image->parent() != nullptr) {
            image->parent()->removeChildNode(image);
        }
        delete image;
    }
    m_imageNodes.clear();
    m_imageNodeCount = 0;
    m_inkOrder.clear();
    for (auto *tiles : {&m_nodes->prevTiles, &m_nodes->curTiles}) {
        for (QSGImageNode *node : std::as_const(*tiles)) {
            node->parent()->removeChildNode(node);
            delete node;
        }
        tiles->clear();
    }
    {
        QMutexLocker lock(&m_gpuMutex);
        m_tiles->clear();
        qDeleteAll(m_imageTextures);
        m_imageTextures.clear();
    }
    m_nodes->highlights->geometry()->allocate(0);
    m_nodes->highlights->markDirty(QSGNode::DirtyGeometry);
    m_highlightHash = 0;
    m_imageHash = 0;
    m_findHash = 0;
    m_overlaysDirty = true;
    m_haveCover = false;
}

void PageCanvas::updatePaper()
{
    const QSizeF page = pageSize();
    const QRectF r(-page.width() / 2.0, 0.0, page.width(), page.height());
    if (r == m_nodes->pageRect && m_zoom == m_nodes->paperZoom) {
        return;
    }
    m_nodes->pageRect = r;
    m_nodes->paperZoom = m_zoom;
    const qreal px = 1.0 / m_zoom; // one logical pixel in page units
    m_nodes->paper->setRect(r);
    m_nodes->border->setRect(r.adjusted(-px, -px, px, px));
    m_nodes->shadowNear->setRect(r.adjusted(-2 * px, -px, 2 * px, 3 * px));
    m_nodes->shadowFar->setRect(r.adjusted(-4 * px, 0, 4 * px, 6 * px));
    m_nodes->templateClip->setClipRect(r);
    QSGGeometry::updateRectGeometry(m_nodes->templateClip->geometry(), r);
    m_nodes->templateClip->markDirty(QSGNode::DirtyGeometry);
    QMatrix4x4 templateSpace;
    templateSpace.translate(float(r.left()), 0.0F);
    m_nodes->templateSpace->setMatrix(templateSpace);
}

int PageCanvas::uploadTiles(std::vector<std::unique_ptr<QSGTexture>> &replaced)
{
    QQuickWindow *win = window();
    if (win == nullptr) {
        return 0;
    }
    const rust::Vec<paperline::bridge::ReadyTile> ready = m_backend->take_tiles(kMaxUploads);
    for (const auto &t : ready) {
        rust::Box<paperline::bridge::TileBuf> box = m_backend->take_tile_buffer(t.handle);
        const rust::Slice<const std::uint8_t> px = paperline::bridge::tile_buf_pixels(*box);
        const qsizetype stride = qsizetype(t.width) * 4;
        if (t.width == 0 || t.height == 0 || px.size() < std::size_t(stride) * t.height) {
            continue;
        }
        // The QImage owns the pool's buffer until Qt has uploaded it: no copy after the pool's
        // single memcpy (CA23).
        paperline::bridge::TileBuf *raw = box.into_raw();
        QImage image(
            px.data(), int(t.width), int(t.height), stride, QImage::Format_RGBA8888_Premultiplied,
            [](void *p) {
                (void)rust::Box<paperline::bridge::TileBuf>::from_raw(
                    static_cast<paperline::bridge::TileBuf *>(p));
            },
            raw);
        std::unique_ptr<QSGTexture> texture(win->createTextureFromImage(image));
        image = QImage();
        if (!texture) {
            continue;
        }
        texture->setFiltering(QSGTexture::Linear);
        std::unique_ptr<QSGTexture> old
            = m_tiles->insert(TileId{m_sessionId, t.page, t.level, t.tx, t.ty}, std::move(texture),
                std::int64_t(t.width) * t.height * 4);
        if (old) {
            replaced.push_back(std::move(old));
        }
        ++m_tilesUploaded;
    }
    return int(ready.size());
}

void PageCanvas::layoutTiles()
{
    QQuickWindow *win = window();
    Nodes &n = *m_nodes;
    const paperline::bridge::PageGeom g = m_backend->page_geometry(quint32(m_page));
    const auto clearContainer
        = [](QSGTransformNode *container, QHash<quint64, QSGImageNode *> &nodes) {
              for (QSGImageNode *node : std::as_const(nodes)) {
                  container->removeChildNode(node);
                  delete node;
              }
              nodes.clear();
          };
    if (win == nullptr || !g.valid || g.kind != kKindPdf) {
        clearContainer(n.tiles, n.curTiles);
        clearContainer(n.tilesPrev, n.prevTiles);
        return;
    }
    if (!m_haveCover || m_coverPage != quint32(m_page)) {
        m_haveCover = false;
        m_coverPage = quint32(m_page);
    }
    const quint32 page = quint32(m_page);
    const qreal pw = g.width;
    const QRectF pageRect(-pw / 2.0, 0.0, pw, g.height);
    const QRectF visible = visiblePageRect().intersected(pageRect);
    // The visible part of the page (tiles drawn this frame).
    const QRectF view = visiblePageRect();
    const auto inRect = [&](const TileId &id, const QRectF &r, int level) {
        const qreal s = levelScale(level);
        const QRectF tile(
            -pw / 2.0 + id.tx * kTilePx / s, id.ty * kTilePx / s, kTilePx / s, kTilePx / s);
        return tile.intersects(r);
    };
    const auto idsAt
        = [&](int level) { return m_tiles->idsFor(m_sessionId, page, std::int8_t(level)); };
    // The level to show on top: the current one, else the nearest that has tiles (finer first).
    int top = m_level;
    QList<TileId> topIds = idsAt(top);
    for (int d = 1; topIds.isEmpty() && d <= kMaxLevel - kMinLevel; ++d) {
        for (const int level : {m_level + d, m_level - d}) {
            if (level >= kMinLevel && level <= kMaxLevel && topIds.isEmpty()) {
                topIds = idsAt(level);
                top = level;
            }
        }
    }
    if (topIds.isEmpty()) {
        top = m_level;
    }
    // Does the top level cover the visible part of the page?
    const auto covers = [&](int level, const QList<TileId> &ids) {
        if (visible.isEmpty()) {
            return true;
        }
        const qreal s = levelScale(level);
        const auto last
            = [](qreal extent) { return std::max(0, int(std::ceil(extent / kTilePx)) - 1); };
        const int maxCol = last(pw * s);
        const int maxRow = last(g.height * s);
        const auto index = [](qreal px) { return int(std::floor(px / kTilePx)); };
        const int c0 = std::clamp(index((visible.left() + pw / 2.0) * s), 0, maxCol);
        const int c1 = std::clamp(index((visible.right() + pw / 2.0) * s - 1e-3), 0, maxCol);
        const int r0 = std::clamp(index(visible.top() * s), 0, maxRow);
        const int r1 = std::clamp(index(visible.bottom() * s - 1e-3), 0, maxRow);
        QSet<quint64> have;
        for (const TileId &id : ids) {
            have.insert(tileKey(level, id.tx, id.ty));
        }
        for (int ty = r0; ty <= r1; ++ty) {
            for (int tx = c0; tx <= c1; ++tx) {
                if (!have.contains(tileKey(level, tx, ty))) {
                    return false;
                }
            }
        }
        return true;
    };
    const bool topCovers = !topIds.isEmpty() && covers(top, topIds);
    int under = std::numeric_limits<int>::min();
    if (topCovers) {
        m_coverLevel = top;
        m_haveCover = true;
    } else if (m_haveCover && m_coverLevel != top) {
        under = m_coverLevel;
    }
    // Pin the extended view's tiles of the current level first, whichever level shows: the span
    // CanvasBackend counts as handed over, shrunk from the outer ring in to RING_BUDGET (review
    // M6). Tiles of any other level (the level shown while the current one arrives, and the one
    // under it) are drawn and pinned nearest the view's centre first, only within what the budget
    // has left, so a level change at deep zoom on a 4K surface stays within it too (review round 2,
    // minor 5); the rest of that level is not drawn this frame.
    const TileSpan span = extendedTiles(m_lastView, float(pw), float(g.height), m_level);
    const QList<TileId> current = idsAt(m_level);
    for (const TileId &id : current) {
        if (span.contains(id.tx, id.ty)) {
            m_tiles->find(id);
        }
    }
    qint64 allowance = std::max<qint64>(m_tiles->budget() - m_tiles->pinnedBytes(), 0);
    const auto place = [&](QSGTransformNode *container, QHash<quint64, QSGImageNode *> &nodes,
                           int level, QList<TileId> ids) {
        if (level != m_level) {
            const qreal s = levelScale(level);
            const QPointF centre = view.center();
            std::vector<double> distance;
            std::vector<qint64> bytes;
            QList<TileId> candidates;
            for (const TileId &id : std::as_const(ids)) {
                const qint64 b = m_tiles->bytesOf(id);
                if (b < 0 || !inRect(id, view, level)) {
                    continue;
                }
                const QPointF c(
                    -pw / 2.0 + (id.tx + 0.5) * kTilePx / s, (id.ty + 0.5) * kTilePx / s);
                distance.push_back(QLineF(c, centre).length());
                bytes.push_back(b);
                candidates.append(id);
            }
            ids.clear();
            for (const std::size_t k : nearestWithin(distance, bytes, allowance)) {
                ids.append(candidates[qsizetype(k)]);
                allowance -= bytes[k];
            }
        }
        // Set every frame (review I2): the matrix depends on the page's width as well as the
        // level, and pages of one document, or two documents, differ in width.
        const float s = levelScale(level);
        QMatrix4x4 m;
        m.translate(float(-pw / 2.0), 0.0F);
        m.scale(1.0F / s, 1.0F / s);
        if (container->matrix() != m) {
            container->setMatrix(m);
        }
        QSet<quint64> wanted;
        for (const TileId &id : std::as_const(ids)) {
            if (!inRect(id, view, level)) {
                continue;
            }
            QSGTexture *texture = m_tiles->find(id); // pinned: drawn this frame
            if (texture == nullptr) {
                continue;
            }
            const quint64 key = tileKey(level, id.tx, id.ty);
            wanted.insert(key);
            const QSize size = texture->textureSize();
            const QRectF rect(id.tx * kTilePx, id.ty * kTilePx, size.width(), size.height());
            QSGImageNode *node = nodes.value(key);
            if (node == nullptr) {
                // Complete before it joins the tree: a renderer may read it on attach.
                node = win->createImageNode();
                node->setOwnsTexture(false);
                node->setFiltering(QSGTexture::Linear);
                node->setTexture(texture);
                node->setRect(rect);
                node->setSourceRect(QRectF(QPointF(0, 0), size));
                container->appendChildNode(node);
                nodes.insert(key, node);
            }
            if (node->texture() != texture) {
                node->setTexture(texture);
            }
            if (node->rect() != rect) {
                node->setRect(rect);
                node->setSourceRect(QRectF(QPointF(0, 0), size));
            }
        }
        for (auto it = nodes.begin(); it != nodes.end();) {
            if (!wanted.contains(it.key())) {
                container->removeChildNode(it.value());
                delete it.value();
                it = nodes.erase(it);
            } else {
                ++it;
            }
        }
    };
    place(n.tiles, n.curTiles, top, topIds);
    if (under != std::numeric_limits<int>::min()) {
        place(n.tilesPrev, n.prevTiles, under, idsAt(under));
    } else {
        clearContainer(n.tilesPrev, n.prevTiles);
    }
}

std::vector<std::size_t> PageCanvas::nearestWithin(
    const std::vector<double> &distance, const std::vector<qint64> &bytes, qint64 allowance)
{
    std::vector<std::size_t> order(std::min(distance.size(), bytes.size()));
    for (std::size_t k = 0; k < order.size(); ++k) {
        order[k] = k;
    }
    std::stable_sort(order.begin(), order.end(),
        [&distance](std::size_t a, std::size_t b) { return distance[a] < distance[b]; });
    std::vector<std::size_t> kept;
    for (const std::size_t k : order) {
        if (bytes[k] > allowance) {
            break; // nearest first: the rest are farther out
        }
        allowance -= bytes[k];
        kept.push_back(k);
    }
    return kept;
}

QSGNode *PageCanvas::layerNode(std::uint8_t layer)
{
    const std::size_t index = std::min<std::size_t>(layer, kLayerCount - 1);
    if (m_layerNodes[index] == nullptr) {
        auto *node = new QSGNode;
        QSGNode *next = nullptr;
        for (std::size_t i = index + 1; i < kLayerCount && next == nullptr; ++i) {
            next = m_layerNodes[i];
        }
        if (next != nullptr) {
            m_nodes->ink->insertChildNodeBefore(node, next);
        } else {
            m_nodes->ink->appendChildNode(node);
        }
        m_layerNodes[index] = node;
    }
    return m_layerNodes[index];
}

QSGNode *PageCanvas::meshParent(std::uint8_t layer, std::int32_t anchor)
{
    if (layer == kTemplateLayer) {
        return m_nodes->templateSpace;
    }
    QSGNode *container = layerNode(layer);
    if (anchor < 0) {
        return container;
    }
    // Anchored meshes move with their typed-text character (E12 sets the offset).
    const quint64 key = (quint64(layer) << 32U) | quint32(anchor);
    QSGTransformNode *node = m_anchorNodes.value(key);
    if (node == nullptr) {
        node = new QSGTransformNode;
        const auto offset = m_anchorOffsets.constFind(anchor);
        if (offset != m_anchorOffsets.cend()) {
            QMatrix4x4 m;
            m.translate(float(offset->x()), float(offset->y()));
            node->setMatrix(m);
        }
        container->appendChildNode(node);
        m_anchorNodes.insert(key, node);
    }
    return node;
}

void PageCanvas::applyAnchors()
{
    const auto matrixOf = [this](std::int32_t anchor) {
        QMatrix4x4 m;
        const auto offset = m_anchorOffsets.constFind(anchor);
        if (offset != m_anchorOffsets.cend()) {
            m.translate(float(offset->x()), float(offset->y()));
        }
        return m;
    };
    for (auto it = m_anchorNodes.begin(); it != m_anchorNodes.end(); ++it) {
        const QMatrix4x4 m = matrixOf(std::int32_t(quint32(it.key())));
        if (it.value()->matrix() != m) {
            it.value()->setMatrix(m);
        }
    }
    for (InkLayerNode *layer : std::as_const(m_eraserLayers)) {
        for (auto it = m_anchorOffsets.cbegin(); it != m_anchorOffsets.cend(); ++it) {
            layer->setAnchorMatrix(it.key(), matrixOf(it.key()));
        }
    }
}

QSize PageCanvas::framePixels() const
{
    QQuickWindow *win = window();
    if (win == nullptr) {
        return {};
    }
    const qreal dpr = win->effectiveDevicePixelRatio();
    return QSize(int(std::ceil(win->width() * dpr)), int(std::ceil(win->height() * dpr)));
}

void PageCanvas::admitEraserLayers(QSize frame)
{
    const std::size_t admitted = eraserLayersWithin(frame, m_eraserLayerList);
    const std::size_t skipped = m_eraserLayerList.size() - admitted;
    if (skipped > 0 && (admitted != m_admitted || frame != m_admitFrame)) {
        qWarning("PageCanvas: %zu of %zu eraser layers are past the %lld MiB budget for a %dx%d "
                 "frame and are not drawn",
            skipped, m_eraserLayerList.size(), kEraserLayerBudget / (qint64(1024) * 1024),
            frame.width(), frame.height());
    }
    m_admitted = admitted;
    m_admitFrame = frame;
    m_layersPartial = skipped > 0;
}

namespace {
QSGMaterial *materialFor(const paperline::bridge::InkMeshRef &ref)
{
    if (ref.layer == kTemplateLayer || ref.ink_class == kClassCapsule) {
        return new InkMaterial(ref.blend == kBlendGrainPencil ? InkMode::Pencil
                : ref.blend == kBlendGrainBrush               ? InkMode::Brush
                                                              : InkMode::Opaque);
    }
    if (ref.ink_class == kClassTranslucent) {
        switch (ref.blend) {
        case kBlendMultiply:
            return new TranslucentInkMaterial(InkMode::Opaque, InkBlend::Multiply);
        case kBlendGrainPencil:
            return new TranslucentInkMaterial(InkMode::Pencil, InkBlend::Normal);
        case kBlendGrainBrush:
            return new TranslucentInkMaterial(InkMode::Brush, InkBlend::Normal);
        default:
            return new TranslucentInkMaterial(InkMode::Opaque, InkBlend::Normal);
        }
    }
    // Eraser lines are drawn by their layer's InkLayerNode (syncInk); this is never reached.
    return new TranslucentInkMaterial(InkMode::Opaque, InkBlend::DestinationOut);
}
} // namespace

QSGNode *PageCanvas::createMeshNode(const paperline::bridge::InkMeshRef &ref)
{
    const rust::Slice<const paperline::bridge::InkVertexPod> vertices
        = m_backend->mesh_vertices(ref);
    const rust::Slice<const std::uint16_t> indices = m_backend->mesh_indices(ref);
    if (vertices.empty() || indices.empty()) {
        return nullptr;
    }
    if (ref.per_stroke) {
        auto *node = new InkStrokeNode;
        node->setMesh(vertices, indices, m_backend->mesh_strokes(ref), inkBounds(vertices));
        return node;
    }
    auto *geometry = new QSGGeometry(
        inkAttributes(), int(vertices.size()), int(indices.size()), QSGGeometry::UnsignedShortType);
    geometry->setDrawingMode(QSGGeometry::DrawTriangles);
    geometry->setVertexDataPattern(QSGGeometry::StaticPattern);
    geometry->setIndexDataPattern(QSGGeometry::StaticPattern);
    std::memcpy(geometry->vertexData(), vertices.data(),
        vertices.size() * sizeof(paperline::bridge::InkVertexPod));
    std::memcpy(geometry->indexData(), indices.data(), indices.size() * sizeof(std::uint16_t));
    auto *node = new QSGGeometryNode;
    node->setGeometry(geometry);
    node->setMaterial(materialFor(ref));
    node->setFlags(QSGNode::OwnsGeometry | QSGNode::OwnsMaterial);
    return node;
}

void PageCanvas::removeMeshNode(quint64 id)
{
    const auto it = m_meshNodes.find(id);
    if (it == m_meshNodes.end()) {
        return;
    }
    QSGNode *node = it->node;
    QSGNode *parent = node->parent();
    if (parent != nullptr) {
        parent->removeChildNode(node);
    }
    delete node;
    if (it->anchor >= 0 && parent != nullptr && parent->childCount() == 0) {
        const quint64 key = (quint64(it->layer) << 32U) | quint32(it->anchor);
        if (QSGTransformNode *anchor = m_anchorNodes.take(key)) {
            anchor->parent()->removeChildNode(anchor);
            delete anchor;
        }
    }
    m_meshNodes.erase(it);
}

void PageCanvas::syncInk()
{
    const rust::Vec<paperline::bridge::InkMeshRef> refs = m_backend->take_ink();
    if (refs.empty()) {
        return;
    }
    m_inkBatch = true;
    ++m_inkBatches;
    bool removed = false;
    for (const auto &ref : refs) {
        if (ref.removed) {
            removeMeshNode(ref.id);
            removed = true;
        }
    }
    if (removed) {
        // take_ink hands every mesh over again whenever anything changed: the eraser layers'
        // nodes, which hold copies of their meshes, are built again.
        dropEraserLayers();
    }
    // A layer with eraser lines is drawn by one InkLayerNode, so its erasers remove only that
    // layer's earlier ink (§8.4). Layers past kEraserLayerBudget are not drawn (pagePartial); the
    // list is rebuilt from each hand-over.
    QHash<std::uint8_t, bool> eraserLayers; // layer -> has multiply ink
    for (const auto &ref : refs) {
        if (!ref.removed && ref.layer != kTemplateLayer && ref.ink_class == kClassEraser) {
            eraserLayers.insert(ref.layer, false);
        }
    }
    for (const auto &ref : refs) {
        if (!ref.removed && eraserLayers.contains(ref.layer) && ref.ink_class != kClassEraser
            && ref.blend == kBlendMultiply) {
            eraserLayers.insert(ref.layer, true);
        }
    }
    m_eraserLayerList.clear();
    for (auto it = eraserLayers.cbegin(); it != eraserLayers.cend(); ++it) {
        m_eraserLayerList.emplace_back(it.key(), it.value());
    }
    std::sort(m_eraserLayerList.begin(), m_eraserLayerList.end());
    if (m_eraserLayerList.empty()) {
        m_admitted = 0;
        m_layersPartial = false;
    } else {
        admitEraserLayers(framePixels());
    }
    QSet<std::uint8_t> admitted;
    for (std::size_t i = 0; i < std::min(m_admitted, m_eraserLayerList.size()); ++i) {
        admitted.insert(m_eraserLayerList[i].first);
    }
    m_inkOrder.clear();
    for (const auto &ref : refs) {
        if (ref.removed) {
            continue;
        }
        const bool page = ref.layer != kTemplateLayer;
        if (page && eraserLayers.contains(ref.layer)) {
            if (!admitted.contains(ref.layer)) {
                m_inkOrder.push_back(nullptr);
                continue;
            }
            InkLayerNode *layer = m_eraserLayers.value(ref.layer);
            if (layer == nullptr) {
                layer = new InkLayerNode;
                layerNode(ref.layer)->appendChildNode(layer);
                m_eraserLayers.insert(ref.layer, layer);
                for (auto it = m_anchorOffsets.cbegin(); it != m_anchorOffsets.cend(); ++it) {
                    QMatrix4x4 m;
                    m.translate(float(it->x()), float(it->y()));
                    layer->setAnchorMatrix(it.key(), m);
                }
            }
            const auto kind = ref.ink_class == kClassEraser ? InkLayerNode::Kind::Eraser
                : ref.ink_class == kClassTranslucent        ? InkLayerNode::Kind::Translucent
                                                            : InkLayerNode::Kind::Capsule;
            const InkMode mode = ref.blend == kBlendGrainPencil ? InkMode::Pencil
                : ref.blend == kBlendGrainBrush                 ? InkMode::Brush
                                                                : InkMode::Opaque;
            const InkBlend blend
                = ref.blend == kBlendMultiply ? InkBlend::Multiply : InkBlend::Normal;
            const rust::Slice<const std::uint32_t> starts = ref.per_stroke
                ? m_backend->mesh_strokes(ref)
                : rust::Slice<const std::uint32_t>();
            layer->addMesh(kind, mode, blend, std::uint32_t(m_inkOrder.size()), ref.anchor_group,
                m_backend->mesh_vertices(ref), m_backend->mesh_indices(ref), starts);
            m_inkOrder.push_back(layer);
            continue;
        }
        QSGNode *node = createMeshNode(ref);
        if (node == nullptr) {
            if (page) {
                m_inkOrder.push_back(nullptr);
            }
            continue;
        }
        const std::int32_t anchor = page ? ref.anchor_group : -1;
        QSGNode *parent = meshParent(ref.layer, anchor);
        parent->appendChildNode(node);
        m_meshNodes.insert(ref.id, MeshNode{node, ref.layer, anchor});
        if (page) {
            // Images are placed before a mesh's node, or before its anchor group's node.
            m_inkOrder.push_back(anchor >= 0 ? parent : node);
        }
    }
}

void PageCanvas::dropEraserLayers()
{
    for (InkLayerNode *layer : std::as_const(m_eraserLayers)) {
        if (layer->parent() != nullptr) {
            layer->parent()->removeChildNode(layer);
        }
        delete layer;
    }
    m_eraserLayers.clear();
}

void PageCanvas::syncImages(const rust::Vec<paperline::bridge::ImagePod> &pods)
{
    QQuickWindow *win = window();
    for (QSGNode *image : std::as_const(m_imageNodes)) {
        image->parent()->removeChildNode(image);
        delete image;
    }
    m_imageNodes.clear();
    // The ink job decoded the page's assets with pl-render, within the page's pixel budget (review
    // I5): each pod names its decoded size; its premultiplied RGBA pixels are taken once by
    // take_tile_buffer(pod.id), a move, and dropped when Qt has uploaded them (review round 3).
    QSet<quint64> live;
    QHash<std::uint8_t, std::vector<InkLayerNode::Image>> layerImages;
    for (const auto &pod : pods) {
        const bool eraserLayer = std::any_of(m_eraserLayerList.begin(), m_eraserLayerList.end(),
            [&pod](const auto &l) { return l.first == pod.layer; });
        InkLayerNode *eraserNode = m_eraserLayers.value(pod.layer);
        if (eraserLayer && eraserNode == nullptr) {
            continue; // a layer past the eraser-layer budget: not drawn
        }
        live.insert(pod.id);
        QSGTexture *texture = m_imageTextures.value(pod.id);
        if (texture == nullptr && win != nullptr) {
            rust::Box<paperline::bridge::TileBuf> box = m_backend->take_tile_buffer(pod.id);
            const rust::Slice<const std::uint8_t> px = paperline::bridge::tile_buf_pixels(*box);
            const qsizetype stride = qsizetype(pod.width) * 4;
            if (pod.width == 0 || pod.height == 0
                || px.size() != std::size_t(stride) * pod.height) {
                continue; // already taken (its texture was lost) or empty: the next job decodes it
            }
            // The QImage owns the pixels until Qt has uploaded them; then its cleanup drops them,
            // so only the texture holds the image (no copy, nothing resident beside it).
            paperline::bridge::TileBuf *raw = box.into_raw();
            QImage image(
                px.data(), int(pod.width), int(pod.height), stride,
                QImage::Format_RGBA8888_Premultiplied,
                [](void *p) {
                    (void)rust::Box<paperline::bridge::TileBuf>::from_raw(
                        static_cast<paperline::bridge::TileBuf *>(p));
                },
                raw);
            texture = win->createTextureFromImage(image);
            image = QImage();
            if (texture == nullptr) {
                continue;
            }
            texture->setFiltering(QSGTexture::Linear);
            m_imageTextures.insert(pod.id, texture);
            ++m_imagesUploaded;
        }
        if (texture == nullptr) {
            continue;
        }
        // The parallelogram of the first three corners, as the export draws it (C10a).
        const QPointF c0(pod.quad[0], pod.quad[1]);
        const QPointF c1(pod.quad[2], pod.quad[3]);
        const QPointF c2(pod.quad[4], pod.quad[5]);
        if (eraserNode != nullptr) {
            // Drawn by the layer's InkLayerNode in its z-order, under its erasers.
            layerImages[pod.layer].push_back({pod.before_mesh, texture, {c0, c1, c2}});
            continue;
        }
        const QPointF c3 = c0 + c2 - c1;
        auto *geometry = new QSGGeometry(QSGGeometry::defaultAttributes_TexturedPoint2D(), 4);
        geometry->setDrawingMode(QSGGeometry::DrawTriangleStrip);
        QSGGeometry::TexturedPoint2D *v = geometry->vertexDataAsTexturedPoint2D();
        v[0].set(float(c0.x()), float(c0.y()), 0.0F, 0.0F);
        v[1].set(float(c1.x()), float(c1.y()), 1.0F, 0.0F);
        v[2].set(float(c3.x()), float(c3.y()), 0.0F, 1.0F);
        v[3].set(float(c2.x()), float(c2.y()), 1.0F, 1.0F);
        auto *material = new QSGTextureMaterial;
        material->setTexture(texture);
        material->setFiltering(QSGTexture::Linear);
        auto *node = new QSGGeometryNode;
        node->setGeometry(geometry);
        node->setMaterial(material);
        node->setFlags(QSGNode::OwnsGeometry | QSGNode::OwnsMaterial);
        QSGNode *before
            = pod.before_mesh < m_inkOrder.size() ? m_inkOrder[pod.before_mesh] : nullptr;
        QSGNode *container = layerNode(pod.layer);
        if (before != nullptr && before->parent() == container) {
            container->insertChildNodeBefore(node, before);
        } else {
            container->appendChildNode(node);
        }
        m_imageNodes.push_back(node);
    }
    m_imageNodeCount = int(m_imageNodes.size());
    for (auto it = m_eraserLayers.cbegin(); it != m_eraserLayers.cend(); ++it) {
        it.value()->setImages(layerImages.take(it.key()));
    }
    for (auto it = m_imageTextures.begin(); it != m_imageTextures.end();) {
        if (!live.contains(it.key())) {
            delete it.value();
            it = m_imageTextures.erase(it);
        } else {
            ++it;
        }
    }
}

void PageCanvas::syncHighlights()
{
    const rust::Vec<paperline::bridge::HighlightPod> highlights
        = m_backend->highlights(quint32(m_page));
    const std::size_t hash
        = qHashBits(highlights.data(), highlights.size() * sizeof(paperline::bridge::HighlightPod))
        ^ highlights.size();
    if (hash == m_highlightHash) {
        return;
    }
    m_highlightHash = hash;
    QSGGeometry *g = m_nodes->highlights->geometry();
    g->allocate(int(highlights.size() * 6));
    QSGGeometry::ColoredPoint2D *v = g->vertexDataAsColoredPoint2D();
    for (const auto &h : highlights) {
        const Rgba c = rgbaOf(h.rgba);
        const QPointF ul(h.x, h.y);
        const QPointF ur(h.x + h.w, h.y);
        const QPointF ll(h.x, h.y + h.h);
        const QPointF lr(h.x + h.w, h.y + h.h);
        setVertex(*v++, ul, c);
        setVertex(*v++, ur, c);
        setVertex(*v++, ll, c);
        setVertex(*v++, ll, c);
        setVertex(*v++, ur, c);
        setVertex(*v++, lr, c);
    }
    m_nodes->highlights->markDirty(QSGNode::DirtyGeometry);
}

void PageCanvas::syncOverlays()
{
    const rust::Vec<paperline::bridge::QuadF> find = m_backend->find_quads(quint32(m_page));
    // E13: typed-text find hits, mapped with this page's text layout (read here, never changed:
    // the GUI thread is blocked), at most 512 per page (E10).
    const rust::Vec<paperline::bridge::TextHitPod> typed
        = m_backend->text_find_hits(quint32(m_page));
    const bool typedShown = !typed.empty() && typedTextCurrent();
    std::size_t findHash = hashQuads(find) ^ find.size();
    if (typedShown) {
        findHash = qHashMulti(findHash,
            qHashBits(typed.data(), typed.size() * sizeof(paperline::bridge::TextHitPod)),
            m_textStamp, m_page);
    }
    const bool dirty = m_overlaysDirty.exchange(false);
    if (dirty || findHash != m_findHash) {
        m_findHash = findHash;
        std::vector<std::array<QPointF, 4>> quads;
        quads.reserve(find.size());
        for (const auto &q : find) {
            quads.push_back(corners(q));
        }
        if (typedShown) {
            for (const auto &hit : typed) {
                if (hit.paragraph > quint32(INT_MAX) || hit.start > quint32(INT_MAX)
                    || hit.len > quint32(INT_MAX)) {
                    continue;
                }
                for (const QRectF &r :
                    m_text.rects(int(hit.paragraph), int(hit.start), int(hit.len))) {
                    quads.push_back({r.topLeft(), r.topRight(), r.bottomLeft(), r.bottomRight()});
                }
            }
        }
        m_findQuads = int(quads.size());
        fillQuads(m_nodes->find, quads, rgbaOf(m_highlightColor));
    }
    if (dirty) {
        std::vector<std::array<QPointF, 4>> quads;
        quads.reserve(m_selection.size());
        for (const auto &q : m_selection) {
            quads.push_back(corners(q));
        }
        fillQuads(m_nodes->selection, quads, rgbaOf(m_selectionColor));
    }
    if (dirty || m_hoverZoom != m_zoom) {
        m_hoverZoom = m_zoom;
        QColor outline = m_selectionColor;
        outline.setAlpha(0xC0);
        fillQuads(m_nodes->hover, outlines(m_hover, kOutlinePx / m_zoom), rgbaOf(outline));
    }
}
