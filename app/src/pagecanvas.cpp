// SPDX-License-Identifier: AGPL-3.0-or-later
#include "pagecanvas.h"

#include <QtGui/QColor>
#include <QtGui/QMatrix4x4>
#include <QtGui/QTransform>
#include <QtQuick/QSGFlatColorMaterial>
#include <QtQuick/QSGGeometry>
#include <QtQuick/QSGGeometryNode>
#include <QtQuick/QSGTransformNode>

#include <cstdint>
#include <cstring>

static_assert(
    sizeof(QSGGeometry::Point2D) == 2 * sizeof(float), "Point2D must be two packed floats");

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
    geometry.allocate(static_cast<int>(vertices.size() / 2), static_cast<int>(indices.size()));
    std::memcpy(geometry.vertexData(), vertices.data(), vertices.size() * sizeof(float));
    std::memcpy(geometry.indexData(), indices.data(), indices.size() * sizeof(std::uint16_t));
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
        fillGeometry(*geometry, *m_mesh);
        auto *material = new QSGFlatColorMaterial;
        material->setColor(QColor(0x1D, 0x1C, 0x1A));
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
