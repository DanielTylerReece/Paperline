// SPDX-License-Identifier: AGPL-3.0-or-later
#include "test_main.h"

// Scaffold from Task E1; Task E11 replaces this file.
class BenchInkMaterial : public QObject
{
    Q_OBJECT

private slots:
    void scaffold_core_runs_with_seams()
    {
        QVERIFY(paperline::bridge::seam_enabled());
    }
};

PAPERLINE_TEST_MAIN(BenchInkMaterial)
#include "tst_inkmaterial_bench.moc"
