// SPDX-License-Identifier: AGPL-3.0-or-later
// Task F2a: PerfMarks writes one first_frame mark, a frame record per swap of an attached window
// with its sync, GUI and render times in their places, and marks deferred to the next swap (at
// most 64 per window, the rest counted as dropped); perf_last reports the latest mark; every C++
// mark code writes the Rust name; the thumbs_drawn arm is posted after the response's finished();
// what attach() keeps for a window is freed with the window (G84).
#include "perfmarks.h"
#include "pl_bridge/src/ffi_core.cxxqt.h"
#include "thumbprovider.h"

#include <QtCore/QFile>
#include <QtCore/QJsonDocument>
#include <QtCore/QJsonObject>
#include <QtCore/QTemporaryDir>
#include <QtQuick/QQuickWindow>
#include <QtTest/QSignalSpy>
#include <QtTest/QTest>

#include <atomic>
#include <chrono>
#include <limits>
#include <memory>
#include <thread>

#include "test_main.h"

namespace {

// Records, in order, the queued calls the GUI thread delivers to `response` ('F', its finished())
// and to the application object ('A', PerfMarks arming thumbs_drawn).
class CallOrder : public QObject
{
public:
    QObject *response = nullptr;
    QByteArray seen;

protected:
    bool eventFilter(QObject *watched, QEvent *event) override
    {
        if (event->type() == QEvent::MetaCall) {
            if (watched == response) {
                seen.append('F');
            } else if (watched == QCoreApplication::instance()) {
                seen.append('A');
            }
        }
        return false;
    }
};

} // namespace

class TstPerfMarks : public QObject
{
    Q_OBJECT
    QTemporaryDir m_dir;
    QString m_file;

    QByteArray marksFile() const
    {
        QFile f(m_file);
        if (!f.open(QIODevice::ReadOnly)) {
            return {};
        }
        return f.readAll();
    }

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
        const QByteArray text = marksFile();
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

    void frameTimesLandInTheirFields()
    {
        // Review m10: one frame is slowed by known amounts in two phases, 30 ms inside the sync and
        // 200 ms inside the render; its record must carry them as sync and render.
        using namespace std::chrono_literals;
        QQuickWindow window;
        window.resize(120, 80);
        paperline::PerfMarks::attach(&window, 9);
        std::atomic<bool> slow{false};
        std::atomic<bool> syncSlowed{false};
        std::atomic<bool> renderSlowed{false};
        std::atomic<bool> slowSwapped{false};
        // Connected after attach(), so each runs after PerfMarks' own handler of the same signal,
        // and all three phases are those of one frame.
        connect(
            &window, &QQuickWindow::beforeSynchronizing, &window,
            [&] {
                if (slow.exchange(false)) {
                    std::this_thread::sleep_for(30ms);
                    syncSlowed = true;
                }
            },
            Qt::DirectConnection);
        connect(
            &window, &QQuickWindow::beforeRendering, &window,
            [&] {
                if (syncSlowed.exchange(false)) {
                    std::this_thread::sleep_for(200ms);
                    renderSlowed = true;
                }
            },
            Qt::DirectConnection);
        // After PerfMarks wrote the slowed frame's record, on the same thread: a marker line right
        // behind it (no other window is alive to write between them).
        connect(
            &window, &QQuickWindow::frameSwapped, &window,
            [&] {
                if (renderSlowed.exchange(false)) {
                    paperline::bridge::perf_mark(paperline::PerfMarks::Step, 99009);
                    slowSwapped = true;
                }
            },
            Qt::DirectConnection);
        QSignalSpy swaps(&window, &QQuickWindow::frameSwapped);
        window.show();
        QVERIFY(QTest::qWaitForWindowExposed(&window));
        QTRY_VERIFY_WITH_TIMEOUT(swaps.count() >= 1, 5000);
        slow = true;
        window.update();
        QTRY_VERIFY_WITH_TIMEOUT(slowSwapped.load(), 5000);
        QVERIFY(paperline::bridge::perf_flush(2000));
        const QList<QByteArray> lines = marksFile().split('\n');
        qsizetype at = -1;
        for (qsizetype i = 1; i < lines.size(); ++i) {
            if (lines.at(i).endsWith("\"m\":\"step\",\"a\":99009}")) {
                at = i;
            }
        }
        QVERIFY(at > 0);
        const QByteArray &record = lines.at(at - 1);
        const QJsonObject o = QJsonDocument::fromJson(record).object();
        QCOMPARE(o.value(QStringLiteral("f")).toInt(-1), 9);
        QVERIFY2(o.contains(QStringLiteral("gui")), record.constData());
        const double sync = o.value(QStringLiteral("sync")).toDouble();
        const double render = o.value(QStringLiteral("render")).toDouble();
        QVERIFY2(sync >= 30e6 && sync < 200e6, record.constData());
        QVERIFY2(render >= 200e6, record.constData());
    }

    void deferredMarksOfAWindowThatDoesNotSwapAreCapped()
    {
        // Review m8: a window that never swaps (here: not shown yet) keeps at most 64 deferred
        // marks; the rest go into the next dropped line.
        QQuickWindow window;
        window.resize(80, 60);
        paperline::PerfMarks::attach(&window, 7);
        for (int i = 0; i < 100; ++i) {
            paperline::PerfMarks::markAtNextSwap(&window, paperline::PerfMarks::Step, 7000 + i);
        }
        QVERIFY(paperline::bridge::perf_flush(2000));
        QVERIFY2(marksFile().contains("\"dropped\":36}"), marksFile().right(400).constData());
        QSignalSpy swaps(&window, &QQuickWindow::frameSwapped);
        window.show();
        QVERIFY(QTest::qWaitForWindowExposed(&window));
        QTRY_VERIFY_WITH_TIMEOUT(swaps.count() >= 1, 5000);
        QVERIFY(paperline::bridge::perf_flush(2000));
        const QByteArray text = marksFile();
        for (int i = 0; i < 100; ++i) {
            const QByteArray line = "\"m\":\"step\",\"a\":" + QByteArray::number(7000 + i) + '}';
            QVERIFY2(text.contains(line) == (i < 64), line.constData());
        }
    }

    void aClosedWindowLeavesNoStateBehind()
    {
        // G84: document windows open and close all session long (WindowManager attaches each one
        // and deletes it when it closes), so what attach() keeps for a window goes with it, and
        // the window still open keeps its own and gets its deferred marks. LeakSanitizer cannot
        // tell: the registry frees whatever it still holds at exit, before the leak check.
        QQuickWindow kept;
        kept.resize(80, 60);
        paperline::PerfMarks::attach(&kept, 30);
        for (quint32 id = 31; id <= 33; ++id) {
            auto closed = std::make_unique<QQuickWindow>();
            closed->resize(80, 60);
            paperline::PerfMarks::attach(closed.get(), id);
            QCOMPARE(paperline::PerfMarks::windowId(closed.get()), id);
            QSignalSpy swaps(closed.get(), &QQuickWindow::frameSwapped);
            closed->show();
            QVERIFY(QTest::qWaitForWindowExposed(closed.get()));
            QTRY_VERIFY_WITH_TIMEOUT(swaps.count() >= 1, 5000);
            closed.reset();
        }
        // The pin that the closed windows' entries are gone: an entry left behind keeps a QPointer
        // that reads null, which stateFor() matches with a null window, so this would return the
        // id of the first one (0, framesAndDeferredMarks' window, in a full run). It stops pinning
        // that if stateFor() ever returns early for a null window.
        QCOMPARE(paperline::PerfMarks::windowId(nullptr), std::numeric_limits<quint32>::max());
        QCOMPARE(paperline::PerfMarks::windowId(&kept), 30u);
        QSignalSpy swaps(&kept, &QQuickWindow::frameSwapped);
        kept.show();
        QVERIFY(QTest::qWaitForWindowExposed(&kept));
        QTRY_VERIFY_WITH_TIMEOUT(swaps.count() >= 1, 5000);
        paperline::PerfMarks::markAtNextSwapOf(30, paperline::PerfMarks::Step, 30030);
        QTRY_COMPARE_WITH_TIMEOUT(
            paperline::bridge::perf_last(paperline::PerfMarks::Step).arg, qint64(30030), 5000);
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

    void thumbsDrawnIsArmedBehindTheResponsesFinished()
    {
        // Review m1: ThumbnailProvider posts the response's finished() before the call that arms
        // thumbs_drawn. This pins the post order only: here the response lives on the GUI thread,
        // while in the app Qt's pixmap reader handles finished() on its own thread, so the mark
        // can land up to about two frames before the thumbnail shows. A bad id fails at once, on
        // this thread, through the same path as a thumbnail drawn on a worker.
        ThumbnailProvider provider;
        CallOrder order;
        QCoreApplication::instance()->installEventFilter(&order);
        QQuickImageResponse *response
            = provider.requestImageResponse(QStringLiteral("not-a-thumbnail-id"), QSize());
        order.response = response;
        QTRY_COMPARE_WITH_TIMEOUT(order.seen.size(), qsizetype(2), 5000);
        QCoreApplication::instance()->removeEventFilter(&order);
        QCOMPARE(order.seen, QByteArray("FA"));
        delete response;
    }

    void everyMarkCodeWritesItsRustName()
    {
        // Review m9: PerfMarks::Mark mirrors pl_logic::logic::perf::Mark (code and name). Last:
        // it marks main, first_frame and quit again.
        struct Row
        {
            paperline::PerfMarks::Mark mark;
            quint8 code;
            const char *name;
        };
        using M = paperline::PerfMarks;
        const Row rows[] = {
            {M::Main, 0, "main"},
            {M::FirstFrame, 1, "first_frame"},
            {M::ThumbsDrawn, 2, "thumbs_drawn"},
            {M::OpenRequested, 3, "open_requested"},
            {M::ViewportAny, 4, "viewport_any"},
            {M::ViewportSharp, 5, "viewport_sharp"},
            {M::PageTurn, 6, "page_turn"},
            {M::GestureBegin, 7, "gesture_begin"},
            {M::GestureEnd, 8, "gesture_end"},
            {M::Viewport, 9, "viewport"},
            {M::Step, 10, "step"},
            {M::Screen, 11, "screen"},
            {M::Quit, 12, "quit"},
        };
        for (const Row &r : rows) {
            QCOMPARE(quint8(r.mark), r.code);
            M::mark(r.mark, 9000 + r.code);
        }
        paperline::bridge::perf_mark(13, 9013); // no such mark: nothing is written
        QVERIFY(paperline::bridge::perf_flush(2000));
        const QByteArray text = marksFile();
        for (const Row &r : rows) {
            const QByteArray line = QByteArray("\"m\":\"") + r.name
                + "\",\"a\":" + QByteArray::number(9000 + r.code) + '}';
            QVERIFY2(text.contains(line), line.constData());
        }
        QVERIFY(!text.contains(",\"a\":9013}"));
    }
};

PAPERLINE_GPU_TEST_MAIN(TstPerfMarks)
#include "tst_perfmarks.moc"
