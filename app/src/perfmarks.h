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
    // `sync` and `render` are the render thread's (the GUI thread's in the basic render loop).
    // `gui` is the GUI thread's awake time since the previous swap of any attached window, less
    // the sync, and holds only with Qt's threaded render loop and one window drawing: in the basic
    // loop (offscreen) the awake period that renders a frame lands on the next one, so it reads
    // about 0; in the threaded loop it also holds the GUI thread's wait for the render thread to
    // take the sync; with several windows the first to swap takes all of it. What it keeps for the
    // window is freed when the window is destroyed.
    static void attach(QQuickWindow *window, quint32 windowId);
    static quint32 windowId(const QQuickWindow *window);
    // Thread-safe: may be called from the render thread (PageCanvas::updatePaintNode). A window
    // holds at most 64 deferred marks until it swaps; the rest are counted as dropped.
    static void markAtNextSwap(QQuickWindow *window, Mark m, qint64 arg);
    static void markAtNextSwapOf(quint32 windowId, Mark m, qint64 arg);
    // ThumbnailProvider: a request started / a response finished (any thread).
    static void thumbRequested();
    static void thumbFinished();
};

} // namespace paperline
