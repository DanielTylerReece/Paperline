// SPDX-License-Identifier: AGPL-3.0-or-later
#include "test_main.h"

// Scaffold from Task E1; Task E5 replaces this file.
class BenchThumbProvider : public QObject
{
    Q_OBJECT

private slots:
    void scaffold_core_runs_with_seams()
    {
        QVERIFY(paperline::bridge::seam_enabled());
    }
};

PAPERLINE_TEST_MAIN(BenchThumbProvider)
#include "tst_thumbprovider_bench.moc"
