// SPDX-License-Identifier: AGPL-3.0-or-later
// Performance marks (Task F2a): per-window frame, sync, render and GUI-busy timing and marks that
// land on the next swapped frame, written through the Rust sink (pl_logic::logic::perf). Every
// function returns at once when PAPERLINE_PERF_MARKS is unset.
#pragma once

#include <QtCore/QtTypes>

class QQuickWindow;

namespace paperline {

class PerfMarks final
{
public:
    // Same codes as pl_logic::logic::perf::Mark.
    enum Mark : quint8 {
        Main = 0,
        FirstFrame = 1,
        ThumbsDrawn = 2,
        OpenRequested = 3,
        ViewportAny = 4,
        ViewportSharp = 5,
        PageTurn = 6,
        GestureBegin = 7,
        GestureEnd = 8,
        Viewport = 9,
        Step = 10,
        Screen = 11,
        Quit = 12,
    };

    static bool enabled();
    static void mark(Mark m, qint64 arg = 0);
    // Times every frame of `window`; window 0 is the library window, documents count from 1.
    static void attach(QQuickWindow *window, quint32 windowId);
    static quint32 windowId(const QQuickWindow *window);
    // Thread-safe: may be called from the render thread (PageCanvas::updatePaintNode).
    static void markAtNextSwap(QQuickWindow *window, Mark m, qint64 arg);
    static void markAtNextSwapOf(quint32 windowId, Mark m, qint64 arg);
    // ThumbnailProvider: a request started / a response finished (any thread).
    static void thumbRequested();
    static void thumbFinished();
};

} // namespace paperline
