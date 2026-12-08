// SPDX-License-Identifier: AGPL-3.0-or-later
#include "test_main.h"

// Scaffold from Task E1; Task E11 replaces this file.
class TestInkMaterial : public QObject
{
    Q_OBJECT

private slots:
    void initTestCase()
    {
        if (!property("gpu").toBool()) {
            QSKIP("pixel tests run under scripts/test-gpu.sh");
        }
    }

    void scaffold_core_runs_with_seams()
    {
        QVERIFY(paperline::bridge::seam_enabled());
    }
};

PAPERLINE_GPU_TEST_MAIN(TestInkMaterial)
#include "tst_inkmaterial.moc"
