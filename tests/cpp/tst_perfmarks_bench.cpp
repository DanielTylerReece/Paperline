// SPDX-License-Identifier: AGPL-3.0-or-later
#include <QtCore/QFile>
#include <QtCore/QTemporaryDir>
#include <QtQuick/QQuickWindow>
#include <QtTest/QSignalSpy>
#include <QtTest/QTest>

#include <climits>

#include "perfmarks.h"
#include "test_main.h"

// One QBENCHMARK slot per public static function of PerfMarks (Task F2a), each asserting its
// result. Marks are on (PAPERLINE_PERF_MARKS names a file in a QTemporaryDir), and one window is
// attached as the library window.
using paperline::PerfMarks;

class BenchPerfMarks : public QObject
{
    Q_OBJECT
    QTemporaryDir m_dir;
    QQuickWindow m_window;

    // Asks for a frame and waits until the window swapped it.
    bool swapOnce()
    {
        QSignalSpy swaps(&m_window, &QQuickWindow::frameSwapped);
        m_window.update();
        return swaps.wait(5000) || !swaps.isEmpty();
    }

private slots:
    void initTestCase()
    {
        QVERIFY(m_dir.isValid());
        qputenv("PAPERLINE_PERF_MARKS",
            QFile::encodeName(m_dir.filePath(QStringLiteral("marks.jsonl"))));
        QVERIFY(paperline::bridge::perf_init());
        m_window.resize(64, 48);
        PerfMarks::attach(&m_window, 0);
        QSignalSpy swaps(&m_window, &QQuickWindow::frameSwapped);
        m_window.show();
        QVERIFY(QTest::qWaitForWindowExposed(&m_window));
        QTRY_VERIFY_WITH_TIMEOUT(!swaps.isEmpty(), 5000);
    }

    void bench_enabled()
    {
        bool on = false;
        QBENCHMARK {
            on = PerfMarks::enabled();
        }
        QVERIFY(on);
    }

    void bench_mark()
    {
        qint64 i = 0;
        QBENCHMARK {
            PerfMarks::mark(PerfMarks::Step, ++i);
        }
        QCOMPARE(paperline::bridge::perf_last(PerfMarks::Step).arg, i);
    }

    // A fresh window per iteration is too slow: attach of an already attached window returns at the
    // lookup.
    void bench_attach()
    {
        QBENCHMARK {
            PerfMarks::attach(&m_window, 0);
        }
        QCOMPARE(PerfMarks::windowId(&m_window), 0u);
    }

    void bench_window_id()
    {
        quint32 id = UINT32_MAX;
        QBENCHMARK {
            id = PerfMarks::windowId(&m_window);
        }
        QCOMPARE(id, 0u);
    }

    void bench_mark_at_next_swap()
    {
        QBENCHMARK {
            PerfMarks::markAtNextSwap(&m_window, PerfMarks::ViewportAny, 1);
        }
        QVERIFY(swapOnce());
        QTRY_VERIFY_WITH_TIMEOUT(paperline::bridge::perf_last(PerfMarks::ViewportAny).seen, 5000);
    }

    void bench_mark_at_next_swap_of()
    {
        QBENCHMARK {
            PerfMarks::markAtNextSwapOf(0, PerfMarks::ViewportSharp, 2);
        }
        QVERIFY(swapOnce());
        QTRY_VERIFY_WITH_TIMEOUT(paperline::bridge::perf_last(PerfMarks::ViewportSharp).seen, 5000);
    }

    // Paired with thumbFinished, so the in-flight count returns to 0 every iteration.
    void bench_thumb_requested()
    {
        QBENCHMARK {
            PerfMarks::thumbRequested();
            PerfMarks::thumbFinished();
        }
        QTRY_VERIFY_WITH_TIMEOUT(paperline::bridge::perf_last(PerfMarks::ThumbsDrawn).seen, 5000);
    }

    void bench_thumb_finished()
    {
        const qint64 before = paperline::bridge::perf_last(PerfMarks::ThumbsDrawn).arg;
        QBENCHMARK {
            PerfMarks::thumbRequested();
            PerfMarks::thumbFinished();
        }
        QTRY_VERIFY_WITH_TIMEOUT(
            paperline::bridge::perf_last(PerfMarks::ThumbsDrawn).arg > before, 5000);
    }

    void cleanupTestCase()
    {
        QVERIFY(paperline::bridge::perf_flush(2000));
    }
};

PAPERLINE_TEST_MAIN(BenchPerfMarks)
#include "tst_perfmarks_bench.moc"
