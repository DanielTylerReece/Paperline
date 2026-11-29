// SPDX-License-Identifier: AGPL-3.0-or-later
#include "pagecanvas.h"

#include <QtGui/QColor>
#include <QtGui/QMatrix4x4>
#include <QtGui/QTransform>
#include <QtQuick/QSGFlatColorMaterial>
#include <QtQuick/QSGGeometry>
#include <QtQuick/QSGGeometryNode>
#include <QtQuick/QSGTransformNode>

#include <algorithm>
#include <cstddef>
#include <cstdint>
#include <cstring>

namespace {
// Equals Theme.ink (light) in app/qml/Style/Theme.qml. Paper is always white, so the ink does not
// follow dark mode.
const QColor kPaperInk(0x1D, 0x1C, 0x1A);
} // namespace

PageCanvas::PageCanvas(QQuickItem *parent)
    : QQuickItem(parent)
    , m_mesh(paperline::bridge::canvas_test_mesh())
{
    setFlag(ItemHasContents, true);
}

int PageCanvas::vertexCount() const
{
    return static_cast<int>(m_mesh->vertices().size() / 2);
}

int PageCanvas::indexCount() const
{
    return static_cast<int>(m_mesh->indices().size());
}

void PageCanvas::fillGeometry(QSGGeometry &geometry, const paperline::bridge::CanvasMesh &mesh)
{
    const auto vertices = mesh.vertices();
    const auto indices = mesh.indices();
    Q_ASSERT(geometry.sizeOfVertex() == static_cast<int>(2 * sizeof(float)));
    Q_ASSERT(geometry.indexType() == QSGGeometry::UnsignedShortType);
    geometry.allocate(static_cast<int>(vertices.size() / 2), static_cast<int>(indices.size()));
    const auto vertexBytes
        = std::min(static_cast<std::size_t>(geometry.vertexCount()) * geometry.sizeOfVertex(),
            vertices.size() * sizeof(float));
    const auto indexBytes
        = std::min(static_cast<std::size_t>(geometry.indexCount()) * geometry.sizeOfIndex(),
            indices.size() * sizeof(std::uint16_t));
    Q_ASSERT(vertexBytes == vertices.size() * sizeof(float));
    Q_ASSERT(indexBytes == indices.size() * sizeof(std::uint16_t));
    std::memcpy(geometry.vertexData(), vertices.data(), vertexBytes);
    std::memcpy(geometry.indexData(), indices.data(), indexBytes);
}

QSGNode *PageCanvas::updatePaintNode(QSGNode *oldNode, UpdatePaintNodeData *)
{
    auto *transform = static_cast<QSGTransformNode *>(oldNode);
    if (transform == nullptr) {
        transform = new QSGTransformNode;
        auto *geometry = new QSGGeometry(
            QSGGeometry::defaultAttributes_Point2D(), 0, 0, QSGGeometry::UnsignedShortType);
        geometry->setDrawingMode(QSGGeometry::DrawTriangles);
        geometry->setVertexDataPattern(QSGGeometry::StaticPattern);
        geometry->setIndexDataPattern(QSGGeometry::StaticPattern);
        fillGeometry(*geometry, *m_mesh);
        auto *material = new QSGFlatColorMaterial;
        material->setColor(kPaperInk);
        auto *node = new QSGGeometryNode;
        node->setGeometry(geometry);
        node->setMaterial(material);
        node->setFlags(QSGNode::OwnsGeometry | QSGNode::OwnsMaterial);
        transform->appendChildNode(node);
    }
    QTransform scale;
    scale.scale(width() / pageSize.width(), height() / pageSize.height());
    transform->setMatrix(QMatrix4x4(scale));
    return transform;
}

void PageCanvas::geometryChange(const QRectF &newGeometry, const QRectF &oldGeometry)
{
    QQuickItem::geometryChange(newGeometry, oldGeometry);
    if (newGeometry.size() != oldGeometry.size()) {
        update();
    }
}
