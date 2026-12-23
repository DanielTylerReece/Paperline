// SPDX-License-Identifier: AGPL-3.0-or-later
// Task F2a: PerfMarks writes one first_frame mark, a frame record per swap of an attached window,
// and marks deferred to the next swap; perf_last reports the latest mark.
#include "perfmarks.h"
#include "pl_bridge/src/ffi_core.cxxqt.h"

#include <QtCore/QFile>
#include <QtCore/QTemporaryDir>
#include <QtQuick/QQuickWindow>
#include <QtTest/QSignalSpy>
#include <QtTest/QTest>

#include "test_main.h"

class TstPerfMarks : public QObject
{
    Q_OBJECT
    QTemporaryDir m_dir;
    QString m_file;

private slots:
    void initTestCase()
    {
        QVERIFY(m_dir.isValid());
        m_file = m_dir.filePath(QStringLiteral("marks.jsonl"));
        qputenv("PAPERLINE_PERF_MARKS", QFile::encodeName(m_file));
        QVERIFY(paperline::bridge::perf_init());
        QVERIFY(paperline::PerfMarks::enabled());
        QVERIFY(paperline::bridge::perf_now_ns() > 0);
    }

    void framesAndDeferredMarks()
    {
        QQuickWindow window;
        window.resize(200, 120);
        paperline::PerfMarks::attach(&window, 0);
        QCOMPARE(paperline::PerfMarks::windowId(&window), 0u);
        QSignalSpy swaps(&window, &QQuickWindow::frameSwapped);
        window.show();
        QVERIFY(QTest::qWaitForWindowExposed(&window));
        QTRY_VERIFY_WITH_TIMEOUT(swaps.count() >= 1, 5000);
        paperline::PerfMarks::markAtNextSwap(&window, paperline::PerfMarks::ViewportSharp, 7);
        const qsizetype before = swaps.count();
        window.update();
        QTRY_VERIFY_WITH_TIMEOUT(swaps.count() > before, 5000);
        paperline::PerfMarks::mark(paperline::PerfMarks::Step, 3);
        QVERIFY(paperline::bridge::perf_flush(2000));
        QFile f(m_file);
        QVERIFY(f.open(QIODevice::ReadOnly));
        const QByteArray text = f.readAll();
        QVERIFY(text.contains("\"m\":\"main\",\"a\":0}"));
        QCOMPARE(text.count("\"m\":\"first_frame\""), 1);
        QVERIFY(text.contains("\"m\":\"viewport_sharp\",\"a\":7}"));
        QVERIFY(text.contains("\"m\":\"step\",\"a\":3}"));
        QVERIFY(text.count("\"f\":0,") >= 2);
        const auto last = paperline::bridge::perf_last(paperline::PerfMarks::ViewportSharp);
        QVERIFY(last.seen);
        QCOMPARE(last.arg, qint64(7));
        QVERIFY(!paperline::bridge::perf_last(paperline::PerfMarks::Quit).seen);
    }

    void thumbnailsDrawnWhenTheLastRequestFinishes()
    {
        QQuickWindow window;
        window.resize(80, 60);
        // The library window's id; the previous test's window is gone.
        paperline::PerfMarks::attach(&window, 0);
        QSignalSpy swaps(&window, &QQuickWindow::frameSwapped);
        window.show();
        QVERIFY(QTest::qWaitForWindowExposed(&window));
        QTRY_VERIFY_WITH_TIMEOUT(swaps.count() >= 1, 5000);
        paperline::PerfMarks::thumbRequested();
        paperline::PerfMarks::thumbRequested();
        paperline::PerfMarks::thumbFinished();
        QCoreApplication::processEvents();
        // One is still in flight.
        QVERIFY(!paperline::bridge::perf_last(paperline::PerfMarks::ThumbsDrawn).seen);
        // Back to 0: armed on the GUI thread, then the window updates.
        paperline::PerfMarks::thumbFinished();
        QTRY_VERIFY_WITH_TIMEOUT(
            paperline::bridge::perf_last(paperline::PerfMarks::ThumbsDrawn).seen, 5000);
        QCOMPARE(paperline::bridge::perf_last(paperline::PerfMarks::ThumbsDrawn).arg, qint64(2));
    }
};

PAPERLINE_GPU_TEST_MAIN(TstPerfMarks)
#include "tst_perfmarks.moc"
