// SPDX-License-Identifier: AGPL-3.0-or-later
#include "perfmarks.h"

#include "pl_bridge/src/ffi_core.cxxqt.h"

#include <QtCore/QAbstractEventDispatcher>
#include <QtCore/QCoreApplication>
#include <QtCore/QMetaObject>
#include <QtCore/QPointer>
#include <QtQuick/QQuickWindow>

#include <algorithm>
#include <atomic>
#include <chrono>
#include <climits>
#include <cstdint>
#include <memory>
#include <mutex>
#include <vector>

namespace paperline {
namespace {

qint64 nowNs()
{
    return std::chrono::duration_cast<std::chrono::nanoseconds>(
        std::chrono::steady_clock::now().time_since_epoch())
        .count();
}

quint32 clampNs(qint64 ns)
{
    return static_cast<quint32>(std::clamp<qint64>(ns, 0, UINT32_MAX));
}

struct Pending
{
    PerfMarks::Mark mark;
    qint64 arg;
};

struct WindowState
{
    QPointer<QQuickWindow> window;
    quint32 id = 0;
    std::atomic<qint64> syncBegin{0};
    std::atomic<qint64> syncNs{0};
    std::atomic<qint64> afterSync{0};
    std::atomic<bool> swapped{false};
    std::mutex pendingMutex;
    std::vector<Pending> pending;
};

std::atomic<int> g_enabled{-1}; // -1 unknown, 0 off, 1 on
std::mutex g_windowsMutex;
// One per attached window, dropped when the window is destroyed: document windows open and close
// all session long. ~QQuickWindow stops the window's render thread before ~QObject emits
// destroyed(), so none of the window's handlers runs once it is dropped; the handlers and each
// lookup also hold it, so dropping it never frees it under a thread that is using it.
std::vector<std::shared_ptr<WindowState>> g_windows;
std::atomic<qint64> g_busyNs{0};
qint64 g_awakeAt = 0; // GUI thread only
std::atomic<int> g_thumbsInFlight{0};
std::atomic<qint64> g_thumbsDelivered{0};

std::shared_ptr<WindowState> stateFor(const QQuickWindow *window)
{
    std::lock_guard lock(g_windowsMutex);
    for (const std::shared_ptr<WindowState> &s : g_windows) {
        if (s->window == window) {
            return s;
        }
    }
    return nullptr;
}

std::shared_ptr<WindowState> stateForId(quint32 id)
{
    std::lock_guard lock(g_windowsMutex);
    for (const std::shared_ptr<WindowState> &s : g_windows) {
        if (s->id == id && !s->window.isNull()) {
            return s;
        }
    }
    return nullptr;
}

// Its window is being destroyed (the QPointer already reads null).
void forget(const WindowState *state)
{
    std::lock_guard lock(g_windowsMutex);
    std::erase_if(
        g_windows, [state](const std::shared_ptr<WindowState> &s) { return s.get() == state; });
}

// GUI-thread work: the time between the GUI thread's event dispatcher waking and going back to
// sleep.
void installBusyClock()
{
    static std::once_flag once;
    std::call_once(once, [] {
        QAbstractEventDispatcher *d
            = QAbstractEventDispatcher::instance(QCoreApplication::instance()->thread());
        if (d == nullptr) {
            return;
        }
        g_awakeAt = nowNs();
        QObject::connect(
            d, &QAbstractEventDispatcher::awake, d, [] { g_awakeAt = nowNs(); },
            Qt::DirectConnection);
        QObject::connect(
            d, &QAbstractEventDispatcher::aboutToBlock, d,
            [] { g_busyNs.fetch_add(nowNs() - g_awakeAt, std::memory_order_relaxed); },
            Qt::DirectConnection);
    });
}

// Deferred marks a window holds until its next swap. A window that does not swap (minimised,
// hidden) keeps no more; the rest are counted in the marks file's next `dropped` line.
constexpr std::size_t kMaxPending = 64;

void queue(WindowState *s, PerfMarks::Mark m, qint64 arg)
{
    {
        std::lock_guard lock(s->pendingMutex);
        if (s->pending.size() < kMaxPending) {
            s->pending.push_back({m, arg});
            return;
        }
    }
    bridge::perf_count_dropped(1);
}

} // namespace

bool PerfMarks::enabled()
{
    int e = g_enabled.load(std::memory_order_relaxed);
    if (e < 0) {
        e = bridge::perf_enabled() ? 1 : 0;
        g_enabled.store(e, std::memory_order_relaxed);
    }
    return e == 1;
}

void PerfMarks::mark(Mark m, qint64 arg)
{
    if (enabled()) {
        bridge::perf_mark(static_cast<std::uint8_t>(m), arg);
    }
}

void PerfMarks::attach(QQuickWindow *window, quint32 windowId)
{
    if (!enabled() || window == nullptr || stateFor(window) != nullptr) {
        return;
    }
    installBusyClock();
    auto s = std::make_shared<WindowState>();
    s->window = window;
    s->id = windowId;
    {
        std::lock_guard lock(g_windowsMutex);
        g_windows.push_back(s);
    }
    // Qt emits destroyed() before it disconnects the window's handlers; the last of them to go
    // frees the state.
    QObject::connect(window, &QObject::destroyed, window, [state = s.get()] { forget(state); });
    // Render thread in Qt's threaded render loop, GUI thread in the basic one.
    QObject::connect(
        window, &QQuickWindow::beforeSynchronizing, window, [s] { s->syncBegin = nowNs(); },
        Qt::DirectConnection);
    QObject::connect(
        window, &QQuickWindow::afterSynchronizing, window,
        [s] {
            const qint64 now = nowNs();
            s->syncNs = now - s->syncBegin.load();
            s->afterSync = now;
        },
        Qt::DirectConnection);
    QObject::connect(
        window, &QQuickWindow::frameSwapped, window,
        [s] {
            const qint64 now = nowNs();
            const qint64 sync = s->syncNs.load();
            const qint64 busy = g_busyNs.exchange(0, std::memory_order_relaxed);
            std::vector<Pending> due;
            {
                std::lock_guard lock(s->pendingMutex);
                due.swap(s->pending);
            }
            for (const Pending &p : due) {
                bridge::perf_mark(static_cast<std::uint8_t>(p.mark), p.arg);
            }
            if (s->id == 0 && !s->swapped.exchange(true)) {
                bridge::perf_mark(static_cast<std::uint8_t>(FirstFrame), 0);
            }
            bridge::perf_frame(
                s->id, clampNs(sync), clampNs(busy - sync), clampNs(now - s->afterSync.load()));
        },
        Qt::DirectConnection);
}

quint32 PerfMarks::windowId(const QQuickWindow *window)
{
    const std::shared_ptr<WindowState> s = stateFor(window);
    return s == nullptr ? UINT32_MAX : s->id;
}

void PerfMarks::markAtNextSwap(QQuickWindow *window, Mark m, qint64 arg)
{
    if (!enabled()) {
        return;
    }
    if (const std::shared_ptr<WindowState> s = stateFor(window)) {
        queue(s.get(), m, arg);
    }
}

void PerfMarks::markAtNextSwapOf(quint32 windowId, Mark m, qint64 arg)
{
    if (!enabled()) {
        return;
    }
    if (const std::shared_ptr<WindowState> s = stateForId(windowId)) {
        queue(s.get(), m, arg);
        // Nothing may be scheduled to draw: ask for the frame that carries the mark.
        if (QQuickWindow *w = s->window.data()) {
            QMetaObject::invokeMethod(w, &QQuickWindow::update, Qt::QueuedConnection);
        }
    }
}

void PerfMarks::thumbRequested()
{
    if (enabled()) {
        g_thumbsInFlight.fetch_add(1, std::memory_order_relaxed);
    }
}

void PerfMarks::thumbFinished()
{
    if (!enabled()) {
        return;
    }
    const qint64 delivered = g_thumbsDelivered.fetch_add(1, std::memory_order_relaxed) + 1;
    QCoreApplication *app = QCoreApplication::instance();
    if (g_thumbsInFlight.fetch_sub(1, std::memory_order_relaxed) == 1 && app != nullptr) {
        // Posted after the response's finished() (ThumbnailProvider posts that first). That
        // orders the posts only: Qt's pixmap reader handles finished() on its own thread, so the
        // mark can land up to about two frames before the last thumbnail shows (F2d: P1b).
        QMetaObject::invokeMethod(
            app, [delivered] { markAtNextSwapOf(0, ThumbsDrawn, delivered); },
            Qt::QueuedConnection);
    }
}

} // namespace paperline
