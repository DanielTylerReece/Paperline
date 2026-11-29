// SPDX-License-Identifier: AGPL-3.0-or-later
#include <QtQuick/QSGGeometry>
#include <QtTest/QTest>

#include <cstdint>

#include "pagecanvas.h"

// One QBENCHMARK slot per public method of PageCanvas (spec §16.1). Each slot also asserts that
// the measured code produced its expected result, so a benchmark cannot pass on a no-op.
class BenchPageCanvas : public QObject
{
    Q_OBJECT

private slots:
    void bench_constructor()
    {
        int count = 0;
        QBENCHMARK {
            PageCanvas canvas;
            count = canvas.vertexCount();
        }
        QCOMPARE(count, 252);
    }

    void bench_vertexCount()
    {
        PageCanvas canvas;
        int count = 0;
        QBENCHMARK {
            count = canvas.vertexCount();
        }
        QCOMPARE(count, 252);
    }

    void bench_indexCount()
    {
        PageCanvas canvas;
        int count = 0;
        QBENCHMARK {
            count = canvas.indexCount();
        }
        QCOMPARE(count, 378);
    }

    void bench_fillGeometry()
    {
        const auto mesh = paperline::bridge::canvas_test_mesh();
        QSGGeometry geometry(
            QSGGeometry::defaultAttributes_Point2D(), 0, 0, QSGGeometry::UnsignedShortType);
        QBENCHMARK {
            geometry.allocate(0, 0); // production fills a fresh geometry: pay the allocation too
            PageCanvas::fillGeometry(geometry, *mesh);
        }
        QCOMPARE(geometry.vertexCount(), 252);
        QCOMPARE(geometry.indexCount(), 378);
        const auto vertices = mesh->vertices();
        const auto indices = mesh->indices();
        QCOMPARE(geometry.vertexDataAsPoint2D()[0].x, vertices[0]);
        QCOMPARE(geometry.vertexDataAsPoint2D()[0].y, vertices[1]);
        QCOMPARE(geometry.vertexDataAsPoint2D()[251].x, vertices[502]);
        QCOMPARE(geometry.vertexDataAsPoint2D()[251].y, vertices[503]);
        QCOMPARE(geometry.indexDataAsUShort()[0], indices[0]);
        QCOMPARE(geometry.indexDataAsUShort()[377], indices[377]);
    }
};

QTEST_GUILESS_MAIN(BenchPageCanvas)
#include "tst_pagecanvas_bench.moc"
