// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once

#include <QtCore/QSizeF>
#include <QtQml/qqmlregistration.h>
#include <QtQuick/QQuickItem>

#include "pl_bridge/src/canvas_mesh.cxxqt.h"

class QSGGeometry;

// M0 "hello canvas": draws the Rust test mesh with the scene graph.
// updatePaintNode only copies vertex/index data (spec §5.4); it never computes.
class PageCanvas : public QQuickItem
{
    Q_OBJECT
    QML_ELEMENT
    Q_PROPERTY(int vertexCount READ vertexCount CONSTANT)
    Q_PROPERTY(int indexCount READ indexCount CONSTANT)

public:
    static constexpr QSizeF pageSize{1404.0, 1872.0};

    explicit PageCanvas(QQuickItem *parent = nullptr);

    int vertexCount() const;
    int indexCount() const;

    // Allocates `geometry` to the mesh's size and memcpys vertices and indices into it.
    static void fillGeometry(QSGGeometry &geometry, const paperline::bridge::CanvasMesh &mesh);

protected:
    QSGNode *updatePaintNode(QSGNode *oldNode, UpdatePaintNodeData *data) override;
    void geometryChange(const QRectF &newGeometry, const QRectF &oldGeometry) override;

private:
    rust::Box<paperline::bridge::CanvasMesh> m_mesh;
};
