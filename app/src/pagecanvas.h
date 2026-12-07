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

#include <atomic>
#include <cstdint>
#include <memory>
#include <vector>

#include "pl_bridge/src/canvas.cxxqt.h"
#include "tilecache.h"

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

protected:
    QSGNode *updatePaintNode(QSGNode *oldNode, UpdatePaintNodeData *data) override;
    void geometryChange(const QRectF &newGeometry, const QRectF &oldGeometry) override;
    void itemChange(ItemChange change, const ItemChangeData &value) override;
    void releaseResources() override;

    // Hooks for E13 (canvasinput.cpp).
    paperline::bridge::CanvasBackend *backend();
    void setOverlay(Overlay overlay, std::vector<paperline::bridge::QuadF> quads);

    // Test hooks: tile textures on the GPU after the last frame, and the most tiles one frame
    // uploaded.
    int gpuTileCount() const;
    int maxUploadsInOneFrame() const;

private slots:
    // Connected by name: the session is a QObject whose class this file does not include.
    void onRenderReady();
    void onSessionPageChanged();

private:
    struct Nodes;
    struct ImageInbox;
    struct MeshNode
    {
        QSGNode *node = nullptr;
        std::uint8_t layer = 0;
        std::int32_t anchor = -1;
    };

    void handOverGpu();
    void onSettled();
    void onWindowVisibility();
    void refreshStatus();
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
    int uploadTiles();
    void layoutTiles();
    void syncInk();
    void syncImages();
    void syncHighlights();
    void syncOverlays();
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
    std::int8_t m_level = 0; // the zoom level of the last settled view (render thread reads)
    std::atomic<bool> m_releaseGpu{false};
    std::atomic<bool> m_resetScene{false};
    std::atomic<bool> m_hidden{false};

    // Render-thread state.
    std::unique_ptr<TileCache> m_tiles;
    Nodes *m_nodes = nullptr;
    bool m_builtOnce = false;
    std::int8_t m_coverLevel = 0;
    bool m_haveCover = false;
    quint32 m_coverPage = 0;
    QHash<quint64, MeshNode> m_meshNodes;
    QHash<quint64, QSGTransformNode *> m_anchorNodes;
    QHash<std::uint8_t, InkLayerNode *> m_eraserLayers; // layers with eraser lines, one node each
    std::vector<QSGNode *> m_layerNodes;
    std::vector<QSGNode *> m_inkOrder; // page ink nodes (no template) in take_ink order
    QHash<quint64, QSGNode *> m_imageNodes;
    QHash<quint64, QSGTexture *> m_imageTextures;
    bool m_inkBatch = false;
    std::size_t m_highlightHash = 0;
    std::size_t m_findHash = 0;
    std::vector<paperline::bridge::QuadF> m_selection;
    std::vector<paperline::bridge::QuadF> m_hover;
    std::atomic<bool> m_overlaysDirty{true};
    std::atomic<bool> m_imagesReady{false};
    std::atomic<int> m_gpuTileCount{0};
    std::atomic<int> m_maxUploads{0};
    qreal m_hoverZoom = 0;
    std::shared_ptr<ImageInbox> m_inbox;
    // Guards m_tiles and m_imageTextures against the scene graph's invalidation, which runs on the
    // render thread while the GUI thread may be releasing resources.
    QMutex m_gpuMutex;
};
