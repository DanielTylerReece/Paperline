// SPDX-License-Identifier: AGPL-3.0-or-later
#include "test_main.h"

// Scaffold from Task E1; Task E12 replaces this file.
class BenchTextLayout : public QObject
{
    Q_OBJECT

private slots:
    void scaffold_core_runs_with_seams()
    {
        QVERIFY(paperline::bridge::seam_enabled());
    }
};

PAPERLINE_TEST_MAIN(BenchTextLayout)
#include "tst_textlayout_bench.moc"
