// SPDX-License-Identifier: AGPL-3.0-or-later
#include <QtCore/QByteArray>

#include <optional>

#include "portaltheme.h"
#include "test_main.h"

// One QBENCHMARK slot per public function and method of portaltheme.h (index "Benchmarks"); each
// checks its result.
class BenchPortalTheme : public QObject
{
    Q_OBJECT

private slots:
    void wantsPortalTheme()
    {
        const paperline::EnvLookup env
            = [](const char *) -> std::optional<QByteArray> { return std::nullopt; };
        const char *argv[]
            = {"paperline", "--data-root", "/tmp/paperline", "-platform", "wayland", nullptr};
        bool wanted = false;
        QBENCHMARK {
            wanted = paperline::wantsPortalTheme(env, 5, argv);
        }
        QVERIFY(wanted);
    }

    void processEnvironment()
    {
        qputenv("PAPERLINE_G54_BENCH", "xdgdesktopportal");
        std::optional<QByteArray> value;
        QBENCHMARK {
            value = paperline::processEnvironment("PAPERLINE_G54_BENCH");
        }
        qunsetenv("PAPERLINE_G54_BENCH");
        QCOMPARE(value.value_or("<unset>"), QByteArray("xdgdesktopportal"));
    }

    // Offscreen: not the portal theme, so nothing to guard (and no bus is asked).
    void guardPortalFileDialogs()
    {
        bool guarded = true;
        QBENCHMARK {
            guarded = paperline::guardPortalFileDialogs();
        }
        QVERIFY(!guarded);
    }

    void construct_and_destroy()
    {
        QBENCHMARK {
            paperline::FileDialogPortal portal;
            QVERIFY(portal.parent() == nullptr);
        }
    }

    // Offscreen: Qt Quick's own dialogs, so no portal.
    void inUse()
    {
        const paperline::FileDialogPortal portal;
        bool inUse = true;
        QBENCHMARK {
            inUse = portal.inUse();
        }
        QVERIFY(!inUse);
    }
};

PAPERLINE_TEST_MAIN_WITH(BenchPortalTheme, false)
#include "tst_portaltheme_bench.moc"
