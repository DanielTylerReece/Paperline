// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once

#include <QtCore/QHash>
#include <QtCore/QMutex>
#include <QtCore/QPointF>
#include <QtCore/QPointer>
#include <QtCore/QRectF>
#include <QtCore/QSizeF>
#include <QtCore/QTimer>
#include <QtGui/QColor>
#include <QtGui/QMatrix4x4>
#include <QtQml/qqmlregistration.h>
#include <QtQuick/QQuickItem>

#include <array>
#include <atomic>
#include <cstdint>
#include <memory>
#include <vector>

#include "pl_bridge/src/canvas.cxxqt.h"
#include "textlayout.h"
#include "tilecache.h"

class CanvasInput;
class InkLayerNode;
class QQuickWindow;
class QSGClipNode;
class QSGGeometryNode;
class QSGNode;
class QSGSimpleRectNode;
class QSGTexture;
class QSGTransformNode;

// The page canvas (spec §5.4, §8.1, §8.3, VIEW-01, VIEW-04): one page of a document drawn with the
// scene graph. Page units are the document's (x from the page's horizontal centre, y from its top).
// updatePaintNode only creates nodes, uploads at most eight tiles, copies ink meshes produced in
// Rust and sets matrices; tessellation, parsing and layout happen elsewhere (CanvasBackend).
class PageCanvas : public QQuickItem
{
    Q_OBJECT
    QML_ELEMENT
    Q_PROPERTY(QObject *session READ session WRITE setSession NOTIFY sessionChanged)
    Q_PROPERTY(quint64 sessionId READ sessionId WRITE setSessionId NOTIFY sessionIdChanged)
    Q_PROPERTY(int page READ page WRITE setPage NOTIFY pageChanged)
    Q_PROPERTY(qreal zoom READ zoom NOTIFY zoomChanged)
    Q_PROPERTY(QString fitMode READ fitMode WRITE setFitMode NOTIFY fitModeChanged)
    Q_PROPERTY(QPointF center READ center NOTIFY centerChanged)
    Q_PROPERTY(QRectF pageRect READ pageRect NOTIFY pageRectChanged)
    Q_PROPERTY(bool gestureActive READ gestureActive NOTIFY gestureActiveChanged)
    Q_PROPERTY(QString pageError READ pageError NOTIFY pageErrorChanged)
    Q_PROPERTY(bool pagePartial READ pagePartial NOTIFY pagePartialChanged)
    Q_PROPERTY(bool panLock READ panLock WRITE setPanLock NOTIFY panLockChanged)
    Q_PROPERTY(QColor highlightColor READ highlightColor WRITE setHighlightColor NOTIFY
            highlightColorChanged)
    Q_PROPERTY(QColor selectionColor READ selectionColor WRITE setSelectionColor NOTIFY
            selectionColorChanged)
    Q_PROPERTY(QColor paperInk READ paperInk WRITE setPaperInk NOTIFY paperInkChanged)

public:
    // The overlays E13 sets through setOverlay.
    enum class Overlay : std::uint8_t { Selection, LinkHover };

    // logic::canvas::SETTLE_MS (crates/pl-logic/src/logic/canvas.rs).
    static constexpr int kSettleMs = 100;

    explicit PageCanvas(QQuickItem *parent = nullptr);
    ~PageCanvas() override;
    PageCanvas(const PageCanvas &) = delete;
    PageCanvas &operator=(const PageCanvas &) = delete;

    QObject *session() const;
    void setSession(QObject *session);
    quint64 sessionId() const;
    void setSessionId(quint64 id);
    int page() const;
    void setPage(int page);
    qreal zoom() const;
    QString fitMode() const;
    void setFitMode(const QString &mode);
    QPointF center() const;
    QRectF pageRect() const;
    bool gestureActive() const;
    QString pageError() const;
    bool pagePartial() const;
    bool panLock() const;
    void setPanLock(bool lock);
    QColor highlightColor() const;
    void setHighlightColor(const QColor &color);
    QColor selectionColor() const;
    void setSelectionColor(const QColor &color);
    QColor paperInk() const;
    void setPaperInk(const QColor &color);

    Q_INVOKABLE void zoomIn();
    Q_INVOKABLE void zoomOut();
    Q_INVOKABLE void zoomReset();
    Q_INVOKABLE void fit(const QString &mode);
    Q_INVOKABLE void zoomAt(qreal factor, QPointF itemPoint);
    Q_INVOKABLE bool scrollBy(qreal dx, qreal dy);
    Q_INVOKABLE void beginGesture();
    Q_INVOKABLE void endGesture();
    Q_INVOKABLE QPointF itemToPage(QPointF itemPoint) const;
    Q_INVOKABLE QPointF pageToItem(QPointF pagePoint) const;
    // E13: scrolls the smallest amount that brings `pageRect` (page units) into view (the start of
    // a rectangle larger than the view); used for the current find hit.
    Q_INVOKABLE void ensureVisible(QRectF pageRect);

signals:
    void sessionChanged();
    void sessionIdChanged();
    void pageChanged();
    void zoomChanged();
    void fitModeChanged();
    void centerChanged();
    void pageRectChanged();
    void gestureActiveChanged();
    void pageErrorChanged();
    void pagePartialChanged();
    void panLockChanged();
    void highlightColorChanged();
    void selectionColorChanged();
    void paperInkChanged();
    // E13: the pointer entered a link (`target` its URL, or "page:<n>" with n the 1-based page
    // number; `itemRect` its area in item coordinates) or left it (`target` empty).
    void linkHovered(QString target, QRectF itemRect);
    // E13: the text selection changed (each change), and whether one exists now.
    void selectionChanged(bool hasSelection);

protected:
    QSGNode *updatePaintNode(QSGNode *oldNode, UpdatePaintNodeData *data) override;
    // E12 (GUI thread, before sync): lays out the page's typed text when its block changed, hands
    // the lines to the backend and moves the anchored groups.
    void updatePolish() override;
    void geometryChange(const QRectF &newGeometry, const QRectF &oldGeometry) override;
    void itemChange(ItemChange change, const ItemChangeData &value) override;
    void releaseResources() override;

    // E13: input, forwarded to CanvasInput; an event it does not consume is ignored, so it
    // propagates. event() takes native gestures and accepts a ShortcutOverride for a key the
    // canvas acts on itself (§4.10 document actions while it has focus).
    bool event(QEvent *event) override;
    void wheelEvent(QWheelEvent *event) override;
    void mousePressEvent(QMouseEvent *event) override;
    void mouseMoveEvent(QMouseEvent *event) override;
    void mouseReleaseEvent(QMouseEvent *event) override;
    void mouseUngrabEvent() override;
    void hoverEnterEvent(QHoverEvent *event) override;
    void hoverMoveEvent(QHoverEvent *event) override;
    void hoverLeaveEvent(QHoverEvent *event) override;
    void keyPressEvent(QKeyEvent *event) override;
    void touchEvent(QTouchEvent *event) override;
    void touchUngrabEvent() override;

    // Hooks for E13 (canvasinput.cpp).
    paperline::bridge::CanvasBackend *backend();
    void setOverlay(Overlay overlay, std::vector<paperline::bridge::QuadF> quads);
    // Hook for E12 (GUI thread): where the text layout put anchor group `group` of the current
    // page, as the offset its meshes are drawn at (page units; pl-render's AnchorOffset x and y).
    // Applies to the group's transform nodes and to eraser layers alike; cleared when the page or
    // session changes (identity until set).
    void setAnchorOffset(std::int32_t group, QPointF offset);
    // The device pixel ratio the tile level is chosen for (the window's; tests override it).
    virtual qreal tileDevicePixelRatio() const;
    // E12: the current page's typed-text layout (GUI thread; tests and E13's typed-text find hits).
    const TextLayoutEngine &textLayout() const;
    // E13: whether textLayout() is the shown page's typed text, present and not hidden (the one
    // test CanvasInput's typed selection and find, and the find overlay, use).
    bool typedTextCurrent() const;
    // E12 test hooks: the anchor offsets the text layout set (GUI thread), and whether the last
    // frame drew the text node (false while hidden or without text).
    QHash<std::int32_t, QPointF> anchorOffsets() const;
    bool textDrawn() const;
    // E13 test hooks: the CanvasInput that handles this canvas's input, and the quads the last
    // frame drew as find hits (PDF quads and typed-text rectangles).
    CanvasInput *input() const;
    int findOverlayQuads() const;

    // Test hooks: tile textures on the GPU after the last frame, the most tiles one frame
    // uploaded, every tile texture ever uploaded, how many times the GPU nodes were dropped and
    // built again, the ink batches taken (take_ink handing anything over), every image texture
    // ever uploaded, the image nodes drawn after the last frame (outside eraser layers), the tile
    // level of the last settled view, the bytes of tile textures pinned in the last frame, and
    // the tile container's matrix.
    int gpuTileCount() const;
    int maxUploadsInOneFrame() const;
    int tilesUploaded() const;
    int gpuGeneration() const;
    int inkBatches() const;
    int imagesUploaded() const;
    int imageNodeCount() const;
    int tileLevel() const;
    qint64 pinnedTileBytes() const;
    QMatrix4x4 tileMatrix() const;
    // logic::canvas::extended_tiles as PageCanvas computes it: c0, c1, r0, r1, count.
    static std::array<std::uint64_t, 5> extendedTileSpan(
        const std::array<float, 4> &view, float pageW, float pageH, int level);
    // The entries (distance from the view's centre, bytes) that fit `allowance`, nearest first
    // (stopping at the first that does not fit): the tiles of a level other than the current one
    // drawn while the current one arrives.
    static std::vector<std::size_t> nearestWithin(
        const std::vector<double> &distance, const std::vector<qint64> &bytes, qint64 allowance);
    // How many of `layers` (bottom first; true for a layer with multiply ink) fit the eraser
    // layers' texture budget for a frame of `frame` pixels.
    static std::size_t eraserLayersWithin(
        QSize frame, const std::vector<std::pair<std::uint8_t, bool>> &layers);

private slots:
    // Connected by name: the session is a QObject whose class this file does not include.
    void onRenderReady();
    void onSessionPageChanged();

private:
    // E13: CanvasInput (owned by this canvas, not a subclass) reaches the protected hooks above
    // (backend, setOverlay, textLayout, typedTextCurrent) and nothing else of this class.
    friend class CanvasInput;
    struct Nodes;
    struct MeshNode
    {
        QSGNode *node = nullptr;
        std::uint8_t layer = 0;
        std::int32_t anchor = -1;
    };

    void handOverGpu();
    void applyAnchors();
    void admitEraserLayers(QSize frame);
    QSize framePixels() const;
    void onSettled();
    void onWindowVisibility();
    void refreshStatus();
    bool showsBottomEdge(QSizeF page) const;
    void refit();
    void clampCenter();
    void viewChanged(bool zoomChanged);
    void pushViewport(bool settled, bool armRecheck);
    void setZoomAround(qreal zoom, QPointF itemPoint);
    QSizeF pageSize() const;
    QMatrix4x4 viewMatrix() const;
    QRectF visiblePageRect() const;
    void updateVisibility();
    void connectWindow(QQuickWindow *window);
    void sceneGraphInvalidated();

    // Render thread (inside updatePaintNode).
    Nodes *buildTree();
    void dropGpuNodes();
    void updatePaper();
    // Adds the textures the uploads replaced to `replaced`: tile nodes may point at them until
    // layoutTiles() has run.
    int uploadTiles(std::vector<std::unique_ptr<QSGTexture>> &replaced);
    void layoutTiles();
    void syncInk();
    void syncImages(const rust::Vec<paperline::bridge::ImagePod> &pods);
    void syncHighlights();
    void syncOverlays();
    void syncText();
    QSGNode *createMeshNode(const paperline::bridge::InkMeshRef &ref);
    QSGNode *meshParent(std::uint8_t layer, std::int32_t anchor);
    QSGNode *layerNode(std::uint8_t layer);
    void removeMeshNode(quint64 id);
    void dropEraserLayers();

    rust::Box<paperline::bridge::CanvasBackend> m_backend;
    QPointer<QObject> m_session;
    QMetaObject::Connection m_renderReady;
    QMetaObject::Connection m_sessionPage;
    QPointer<QQuickWindow> m_window;
    QMetaObject::Connection m_invalidated;
    QMetaObject::Connection m_windowVisibility;
    quint64 m_sessionId = 0;
    int m_page = 0;
    qreal m_zoom = 1.0;
    QString m_fitMode = QStringLiteral("page");
    QPointF m_center;
    QSizeF m_lastPageSize;
    // The view rectangle (page units) last given to the backend, exactly as given: the tile span
    // to keep is computed from it on both sides.
    std::array<float, 4> m_lastView{};
    bool m_gesture = false;
    bool m_panLock = false;
    QString m_pageError;
    bool m_pagePartial = false;
    QColor m_highlightColor = QColor(0xFF, 0xD5, 0x4F, 0x80);
    QColor m_selectionColor = QColor(0x3D, 0x7E, 0xF0, 0x50);
    QColor m_paperInk = QColor(0x1D, 0x1C, 0x1A);
    QTimer m_settle;
    QTimer m_recheck;
    bool m_visibleState = false;
    int m_level = 0; // the zoom level of the last settled view (render thread reads)
    std::atomic<bool> m_releaseGpu{false};
    std::atomic<bool> m_resetScene{false};
    std::atomic<bool> m_hidden{false};

    // Render-thread state.
    std::unique_ptr<TileCache> m_tiles;
    Nodes *m_nodes = nullptr;
    bool m_builtOnce = false;
    int m_coverLevel = 0;
    bool m_haveCover = false;
    quint32 m_coverPage = 0;
    QHash<quint64, MeshNode> m_meshNodes;
    QHash<quint64, QSGTransformNode *> m_anchorNodes;
    QHash<std::uint8_t, InkLayerNode *> m_eraserLayers; // layers with eraser lines, one node each
    // The page's eraser layers (layer, has multiply ink) in z-order, the frame size they were
    // admitted for and how many were (the rest are not drawn: past kEraserLayerBudget).
    std::vector<std::pair<std::uint8_t, bool>> m_eraserLayerList;
    QSize m_admitFrame;
    std::size_t m_admitted = 0;
    QHash<std::int32_t, QPointF> m_anchorOffsets; // GUI thread writes, sync reads
    std::atomic<bool> m_anchorsDirty{false};
    std::atomic<bool> m_layersPartial{false};
    std::atomic<qint64> m_pinnedBytes{0};
    std::atomic<int> m_tilesUploaded{0};
    std::atomic<int> m_gpuGeneration{0};
    std::atomic<int> m_inkBatches{0};
    std::atomic<int> m_imagesUploaded{0};
    std::atomic<int> m_imageNodeCount{0};
    std::vector<QSGNode *> m_layerNodes;
    std::vector<QSGNode *> m_inkOrder; // page ink nodes (no template) in take_ink order
    // One node per placement: an asset placed twice on a page has one texture and two nodes.
    std::vector<QSGNode *> m_imageNodes;
    QHash<quint64, QSGTexture *> m_imageTextures;
    bool m_inkBatch = false;
    std::size_t m_highlightHash = 0;
    std::size_t m_imageHash = 0;
    std::size_t m_findHash = 0;
    std::vector<paperline::bridge::QuadF> m_selection;
    std::vector<paperline::bridge::QuadF> m_hover;
    std::atomic<bool> m_overlaysDirty{true};
    // Typed text (E12): the layout of the current page's block (GUI thread; the render thread reads
    // its layouts inside updatePaintNode), what it was laid out from, and whether the text nodes
    // must be built again. One QSGTextNode draws every paragraph and marker.
    struct TextKey
    {
        quint64 session = 0;
        int page = -1;
        bool present = false;
        bool hidden = false;
        quint64 hash = 0;
        // Floats as their bits, so a NaN compares equal to itself.
        quint32 x = 0;
        quint32 y = 0;
        quint32 width = 0;
        std::size_t paragraphs = 0;
        struct Anchor
        {
            quint32 group = 0;
            quint32 paragraph = 0;
            quint32 offset = 0;
            quint32 originX = 0;
            bool operator==(const Anchor &) const = default;
        };
        std::vector<Anchor> anchors;
        bool operator==(const TextKey &) const = default;
    };
    TextLayoutEngine m_text;
    TextKey m_textKey;
    // CanvasBackend::text_stamp of the block m_textKey describes (0: lay out at the next polish):
    // an unchanged stamp skips copying the block across the bridge (E12 review M1).
    quint64 m_textStamp = 0;
    std::atomic<bool> m_textDirty{false};
    QColor m_textColour; // render thread: the colour the text node was built with
    std::atomic<bool> m_textBuilt{false}; // render thread: the text container holds the text
    std::atomic<int> m_gpuTileCount{0};
    std::atomic<int> m_maxUploads{0};
    std::atomic<int> m_findQuads{0}; // E13 test hook: find quads drawn by the last frame
    CanvasInput *m_input = nullptr; // E13: a child of this canvas
    qreal m_hoverZoom = 0;
    // Performance marks (Task F2a): the viewport epoch, page and completion level last seen, and
    // whether viewport_any was marked for the page. Render thread, inside updatePaintNode only;
    // setSessionId resets them on the GUI thread, as it replaces m_backend.
    quint64 m_perfEpoch = UINT64_MAX;
    quint32 m_perfPage = UINT32_MAX;
    quint8 m_perfLevel = 0;
    bool m_perfAnyPage = false;
    // Guards m_tiles and m_imageTextures against the scene graph's invalidation, which runs on the
    // render thread while the GUI thread may be releasing resources.
    QMutex m_gpuMutex;
};
