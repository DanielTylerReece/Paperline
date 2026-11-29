// SPDX-License-Identifier: AGPL-3.0-or-later
#include <QtGui/QMatrix4x4>
#include <QtQuick/QSGFlatColorMaterial>
#include <QtQuick/QSGGeometry>
#include <QtQuick/QSGGeometryNode>
#include <QtQuick/QSGTransformNode>
#include <QtTest/QTest>

#include <cstdint>
#include <memory>

#include "pagecanvas.h"

class ExposedCanvas : public PageCanvas
{
public:
    using PageCanvas::updatePaintNode;
};

class TestPageCanvas : public QObject
{
    Q_OBJECT

private slots:
    void countsMatchTheRustMesh()
    {
        PageCanvas canvas;
        QCOMPARE(canvas.vertexCount(), 252);
        QCOMPARE(canvas.indexCount(), 378);
    }

    void fillGeometryCopiesVerticesAndIndicesExactly()
    {
        const auto mesh = paperline::bridge::canvas_test_mesh();
        QSGGeometry geometry(
            QSGGeometry::defaultAttributes_Point2D(), 0, 0, QSGGeometry::UnsignedShortType);
        PageCanvas::fillGeometry(geometry, *mesh);

        const auto vertices = mesh->vertices();
        const auto indices = mesh->indices();
        QCOMPARE(geometry.vertexCount(), static_cast<int>(vertices.size() / 2));
        QCOMPARE(geometry.indexCount(), static_cast<int>(indices.size()));
        const QSGGeometry::Point2D *points = geometry.vertexDataAsPoint2D();
        for (int i = 0; i < geometry.vertexCount(); ++i) {
            QCOMPARE(points[i].x, vertices[2 * i]);
            QCOMPARE(points[i].y, vertices[2 * i + 1]);
        }
        const std::uint16_t *copied = geometry.indexDataAsUShort();
        for (int i = 0; i < geometry.indexCount(); ++i) {
            QCOMPARE(copied[i], indices[i]);
        }
    }

    void updatePaintNodeBuildsOnceThenOnlyRescales()
    {
        ExposedCanvas canvas;
        canvas.setSize(QSizeF(351, 468));
        std::unique_ptr<QSGNode> owner(canvas.updatePaintNode(nullptr, nullptr));
        auto *root = static_cast<QSGTransformNode *>(owner.get());
        QVERIFY(root != nullptr);
        QCOMPARE(root->matrix().map(QPointF(1404, 1872)), QPointF(351, 468));
        QCOMPARE(root->matrix().map(QPointF(0, 0)), QPointF(0, 0));
        QCOMPARE(root->childCount(), 1);
        auto *node = static_cast<QSGGeometryNode *>(root->firstChild());
        QVERIFY(node != nullptr);
        QCOMPARE(node->type(), QSGNode::GeometryNodeType);
        QSGGeometry *geometry = node->geometry();
        QCOMPARE(geometry->drawingMode(), static_cast<uint>(QSGGeometry::DrawTriangles));
        QCOMPARE(geometry->indexType(), static_cast<int>(QSGGeometry::UnsignedShortType));
        QCOMPARE(geometry->vertexCount(), 252);
        QCOMPARE(geometry->indexCount(), 378);
        QVERIFY(node->flags().testFlag(QSGNode::OwnsGeometry));
        QVERIFY(node->flags().testFlag(QSGNode::OwnsMaterial));
        auto *material = static_cast<QSGFlatColorMaterial *>(node->material());
        QCOMPARE(material->color(), QColor(0x1D, 0x1C, 0x1A));

        canvas.setSize(QSizeF(702, 936));
        QSGNode *again = canvas.updatePaintNode(owner.get(), nullptr);
        QCOMPARE(again, root);
        QCOMPARE(root->childCount(), 1);
        QCOMPARE(root->firstChild(), node);
        QCOMPARE(node->geometry(), geometry);
        QCOMPARE(root->matrix().map(QPointF(1404, 1872)), QPointF(702, 936));
        QCOMPARE(root->matrix().map(QPointF(0, 0)), QPointF(0, 0));
    }
};

QTEST_GUILESS_MAIN(TestPageCanvas)
#include "tst_pagecanvas.moc"
