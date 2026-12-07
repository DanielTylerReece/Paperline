// SPDX-License-Identifier: AGPL-3.0-or-later
#include "test_main.h"

// Scaffold from Task E1; Task E12 replaces this file.
class TestTextLayout : public QObject
{
    Q_OBJECT

private slots:
    void scaffold_core_runs_with_seams()
    {
        QVERIFY(paperline::bridge::seam_enabled());
    }
};

PAPERLINE_TEST_MAIN(TestTextLayout)
#include "tst_textlayout.moc"
