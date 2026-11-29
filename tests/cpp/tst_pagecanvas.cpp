// SPDX-License-Identifier: AGPL-3.0-or-later
#include <QtQuick/QSGGeometry>
#include <QtTest/QTest>

#include <cstdint>

#include "pagecanvas.h"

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
};

QTEST_GUILESS_MAIN(TestPageCanvas)
#include "tst_pagecanvas.moc"
