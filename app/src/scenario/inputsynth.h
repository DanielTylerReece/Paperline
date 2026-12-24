// SPDX-License-Identifier: AGPL-3.0-or-later
// Synthesised input for the scenario driver (Task F2c; test-seams builds only): a fling or a pinch
// zoom fed into a real window one event per frame, through the window's own event delivery, so
// the measured path is the product's own (PageCanvas -> CanvasInput, E13).
//
// - Pacing: one step per frame of the window, on `frameSwapped` queued to the GUI thread (the
//   threaded render loop emits it on the render thread; input is only ever sent from the GUI
//   thread); each step asks the window for the next frame. The gesture marks `gesture_begin` as it
//   sends its first event and `gesture_end` in the step that sends its last one, after that frame's
//   deferred marks were written (PerfMarks writes them in its own frameSwapped handler, connected
//   when the window was attached): P8, the first `viewport_sharp` after `gesture_end`, never reads
//   a frame drawn before the gesture ended (F2a review, CA104). That holds for every gesture that
//   ends on a frame, reached or not. One that runs out of time ends from its deadline timer instead
//   (timedOut: `gesture_end` between frames, done(false)); that step fails and the run exits 3, so
//   perf-report (F2d) ignores the gesture pair of a failed step.
// - Fling: touchpad wheel events at the window's centre, ScrollBegin (no delta), ScrollUpdate...,
//   ScrollEnd (no delta). The delta follows the ease-out curve in time (delta proportional to
//   (1 - t)^2, t = elapsed / duration): each update sends the curve's progress since the previous
//   one, rounded, and the last one the remainder, so the sum is `pixels` downwards exactly, however
//   fast the window draws. Reached when the `viewport` mark changed during the gesture.
// - Zoom: native zoom gestures from a touchpad (Begin, Zoom per frame with value =
//   clamp(ln(target / current) / framesLeft, -0.08, 0.08), End once the `viewport` mark's zoom is
//   within 2 % of the target). Qt's ZoomNativeGesture value is an incremental scale factor, new
//   scale = scale * (1 + value) (QNativeGestureEvent docs, Qt 6), and CanvasInput applies exactly
//   that. If after 5 pinch events the `viewport` mark's zoom has not moved, the pinch is ended and
//   Ctrl+wheel takes over (spec §4.4: Ctrl+wheel zooms about the pointer, 1.25 per notch): one
//   notch (angle 120) per frame while more than one notch away, then the part of a notch that lands
//   within 2 %.
// - Every gesture ends within durationMs + 2000 ms: `done(false)` when the target was not reached.
#pragma once

#include <QtCore/QElapsedTimer>
#include <QtCore/QObject>
#include <QtCore/QPointF>
#include <QtCore/QPointer>
#include <QtCore/QString>
#include <QtCore/QTimer>
#include <QtCore/QtTypes>

#include <cstdint>

class QEvent;
class QQuickWindow;

namespace paperline::scenario {

// A gesture fed one event per frame of `window` (on frameSwapped, queued to the GUI thread).
class Gesture : public QObject
{
    Q_OBJECT
public:
    // Fling: total `pixels` downwards over `durationMs`, ease-out (delta_i proportional to
    // (1 - t_i)^2).
    static Gesture *fling(QQuickWindow *window, qreal pixels, int durationMs);
    // Zoom from the current zoom (per mille, read from perf_last(Viewport)) to `targetPerMille`.
    static Gesture *zoom(QQuickWindow *window, qint64 targetPerMille, int durationMs);
    QString inputUsed() const; // "pinch" | "ctrl-wheel" | "wheel"
    // Events sent so far.
    int eventsSent() const;
    // True when the gesture ended at its deadline (durationMs + 2000 ms), not on a frame.
    bool ranOut() const;

signals:
    void done(bool reachedTarget);

private:
    enum class Kind : std::uint8_t { Fling, Zoom };
    enum class Stage : std::uint8_t { Begin, Run, End, Over };

    Gesture(QQuickWindow *window, Kind kind, int durationMs);
    void step();
    void flingStep();
    void zoomStep();
    void pinchStep(qint64 current);
    void ctrlWheelStep(qint64 current);
    void sendWheel(Qt::ScrollPhase phase, qint64 dy);
    void sendPinch(Qt::NativeGestureType type, qreal value);
    void send(QEvent *event);
    // Marks gesture_end and emits done(reached), once.
    void finish(bool reached);
    void timedOut();
    bool nearTarget(qint64 current) const;
    bool viewportMoved() const;
    QPointF centre() const;

    QPointer<QQuickWindow> m_window;
    Kind m_kind;
    Stage m_stage = Stage::Begin;
    int m_durationMs;
    QElapsedTimer m_clock;
    QTimer m_deadline;
    QString m_input;
    int m_events = 0;
    // Fling.
    qint64 m_pixels = 0;
    qint64 m_sent = 0;
    // Zoom.
    qint64 m_target = 1000;
    qint64 m_startZoom = 1000;
    bool m_pinching = false;
    bool m_ranOut = false;
    quint64 m_sequence = 0;
    // The marks clock when the gesture began (viewport marks after it count).
    quint64 m_beganNs = 0;
};

} // namespace paperline::scenario
