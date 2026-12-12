// SPDX-License-Identifier: AGPL-3.0-or-later
#include "test_main.h"

// Scaffold from Task E1; Task E13 replaces this file.
class BenchCanvasInput : public QObject
{
    Q_OBJECT

private slots:
    void scaffold_core_runs_with_seams()
    {
        QVERIFY(paperline::bridge::seam_enabled());
    }
};

PAPERLINE_TEST_MAIN(BenchCanvasInput)
#include "tst_canvasinput_bench.moc"
