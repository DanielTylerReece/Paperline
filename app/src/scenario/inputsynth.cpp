// SPDX-License-Identifier: AGPL-3.0-or-later
#include "scenario/inputsynth.h"

#include "perfmarks.h"
#include "pl_bridge/src/ffi_core.cxxqt.h"

#include <QtCore/QCoreApplication>
#include <QtGui/QPointingDevice>
#include <QtGui/QScreen>
#include <QtGui/QWheelEvent>
#include <QtQuick/QQuickWindow>

#include <algorithm>
#include <cmath>

namespace paperline::scenario {
namespace {

// A gesture ends this long after its duration at the latest.
constexpr int kGraceMs = 2000;
// Pinch events sent before Ctrl+wheel takes over when the zoom has not moved.
constexpr int kPinchProbe = 5;
// The largest zoom gesture value of one frame.
constexpr qreal kMaxPinchStep = 0.08;
// "Reached": the zoom within this fraction of the target.
constexpr qreal kNear = 0.02;
// One wheel notch's angle, and the zoom of one Ctrl+wheel notch (CanvasInput's rule, spec §4.4).
constexpr qreal kNotchAngle = 120.0;
constexpr qreal kZoomPerNotch = 1.25;
// The zoom (per mille) assumed before any viewport mark.
constexpr qint64 kNoZoom = 1000;
const char kTouchpadName[] = "paperline-scenario-touchpad";
// Native gesture sequence ids (GUI thread only).
quint64 g_sequence = 0;

// The touchpad the synthesised gestures come from, made once as a child of the application.
const QPointingDevice *touchpad()
{
    QCoreApplication *app = QCoreApplication::instance();
    auto *device = app->findChild<QPointingDevice *>(
        QLatin1String(kTouchpadName), Qt::FindDirectChildrenOnly);
    if (device == nullptr) {
        device = new QPointingDevice(QLatin1String(kTouchpadName), 4242,
            QInputDevice::DeviceType::TouchPad, QPointingDevice::PointerType::Finger,
            QInputDevice::Capability::Position, 2, 0, QString(), QPointingDeviceUniqueId(), app);
        device->setObjectName(QLatin1String(kTouchpadName));
    }
    return device;
}

// The zoom of the latest viewport mark, per mille.
qint64 currentZoom()
{
    const bridge::PerfLast last = bridge::perf_last(PerfMarks::Viewport);
    return last.seen && last.arg > 0 ? last.arg : kNoZoom;
}

} // namespace

Gesture::Gesture(QQuickWindow *window, Kind kind, int durationMs)
    : QObject(window)
    , m_window(window)
    , m_kind(kind)
    , m_durationMs(std::max(1, durationMs))
    , m_input(kind == Kind::Fling ? QStringLiteral("wheel") : QStringLiteral("pinch"))
{
    m_deadline.setSingleShot(true);
    m_deadline.setTimerType(Qt::PreciseTimer); // a coarse timer may fire 5 % early
    m_deadline.setInterval(m_durationMs + kGraceMs);
    connect(&m_deadline, &QTimer::timeout, this, &Gesture::timedOut);
    if (window == nullptr) {
        QMetaObject::invokeMethod(this, [this] { finish(false); }, Qt::QueuedConnection);
        return;
    }
    // Queued: the step runs on the GUI thread after the swap, after PerfMarks wrote the frame's
    // deferred marks in its own (direct) frameSwapped handler.
    connect(window, &QQuickWindow::frameSwapped, this, &Gesture::step, Qt::QueuedConnection);
    m_deadline.start();
    window->update();
}

Gesture *Gesture::fling(QQuickWindow *window, qreal pixels, int durationMs)
{
    auto *gesture = new Gesture(window, Kind::Fling, durationMs);
    gesture->m_pixels = std::max<qint64>(1, std::llround(pixels));
    return gesture;
}

Gesture *Gesture::zoom(QQuickWindow *window, qint64 targetPerMille, int durationMs)
{
    auto *gesture = new Gesture(window, Kind::Zoom, durationMs);
    gesture->m_target = std::max<qint64>(1, targetPerMille);
    return gesture;
}

QString Gesture::inputUsed() const
{
    return m_input;
}

int Gesture::eventsSent() const
{
    return m_events;
}

bool Gesture::ranOut() const
{
    return m_ranOut;
}

void Gesture::step()
{
    if (m_stage == Stage::Over || m_window.isNull()) {
        return;
    }
    if (m_kind == Kind::Fling) {
        flingStep();
    } else {
        zoomStep();
    }
    // The next frame drives the next step, whether or not this one changed anything.
    if (m_stage != Stage::Over && m_window) {
        m_window->update();
    }
}

void Gesture::flingStep()
{
    switch (m_stage) {
    case Stage::Begin:
        m_beganNs = bridge::perf_now_ns();
        PerfMarks::mark(PerfMarks::GestureBegin);
        m_clock.start();
        sendWheel(Qt::ScrollBegin, 0);
        m_stage = Stage::Run;
        return;
    case Stage::Run: {
        // The ease-out curve's progress by now: the integral of 3 (1 - t)^2, so each frame's
        // delta is proportional to (1 - t)^2; the remainder goes with the last update.
        const qreal t = std::min<qreal>(1.0, static_cast<qreal>(m_clock.elapsed()) / m_durationMs);
        const qreal progress = 1.0 - std::pow(1.0 - t, 3);
        const qint64 due
            = t >= 1.0 ? m_pixels : std::llround(static_cast<qreal>(m_pixels) * progress);
        const qint64 dy = due - m_sent;
        if (dy != 0) {
            sendWheel(Qt::ScrollUpdate, dy);
            m_sent += dy;
            if (t >= 1.0) {
                m_stage = Stage::End;
            }
            return;
        }
        if (t >= 1.0) {
            sendWheel(Qt::ScrollEnd, 0);
            finish(viewportMoved());
        }
        return;
    }
    case Stage::End:
        sendWheel(Qt::ScrollEnd, 0);
        finish(viewportMoved());
        return;
    case Stage::Over:
        return;
    }
}

void Gesture::zoomStep()
{
    if (m_stage == Stage::Begin) {
        m_startZoom = currentZoom();
        m_beganNs = bridge::perf_now_ns();
        PerfMarks::mark(PerfMarks::GestureBegin);
        m_clock.start();
        m_sequence = ++g_sequence;
        sendPinch(Qt::BeginNativeGesture, 0.0);
        m_pinching = true;
        m_stage = Stage::Run;
        return;
    }
    if (m_stage != Stage::Run) {
        return;
    }
    const qint64 current = currentZoom();
    if (m_pinching) {
        pinchStep(current);
    } else {
        ctrlWheelStep(current);
    }
}

void Gesture::pinchStep(qint64 current)
{
    if (nearTarget(current)) {
        sendPinch(Qt::EndNativeGesture, 0.0);
        m_pinching = false;
        finish(true);
        return;
    }
    // Begin, then kPinchProbe zoom events that moved nothing: the pinch does not reach the canvas.
    if (m_events - 1 >= kPinchProbe && current == m_startZoom) {
        sendPinch(Qt::EndNativeGesture, 0.0);
        m_pinching = false;
        m_input = QStringLiteral("ctrl-wheel");
        return;
    }
    const QScreen *screen = m_window->screen();
    const qreal hz
        = screen != nullptr && screen->refreshRate() > 1.0 ? screen->refreshRate() : 60.0;
    const qreal remainingMs
        = std::max<qreal>(0.0, m_durationMs - static_cast<qreal>(m_clock.elapsed()));
    const qreal framesLeft = std::max<qreal>(1.0, remainingMs * hz / 1000.0);
    const qreal ratio = static_cast<qreal>(m_target) / static_cast<qreal>(current);
    const qreal value = std::clamp(std::log(ratio) / framesLeft, -kMaxPinchStep, kMaxPinchStep);
    sendPinch(Qt::ZoomNativeGesture, value);
}

void Gesture::ctrlWheelStep(qint64 current)
{
    if (nearTarget(current)) {
        finish(true);
        return;
    }
    // A notch per frame while more than one away, then the part of a notch that lands on the
    // target (CanvasInput takes fractional notches: 1.25 ^ (angle / 120)).
    const qreal notches = std::log(static_cast<qreal>(m_target) / static_cast<qreal>(current))
        / std::log(kZoomPerNotch);
    const qreal clamped = std::clamp(notches, -1.0, 1.0);
    const int angle = static_cast<int>(std::lround(clamped * kNotchAngle));
    if (angle == 0) {
        finish(false); // nearer than a 120th of a notch but not within 2 %: cannot happen
        return;
    }
    const QPointF pos = centre();
    QWheelEvent event(pos, m_window->mapToGlobal(pos), QPoint(), QPoint(0, angle), Qt::NoButton,
        Qt::ControlModifier, Qt::NoScrollPhase, false, Qt::MouseEventSynthesizedByApplication,
        QPointingDevice::primaryPointingDevice());
    send(&event);
}

void Gesture::sendWheel(Qt::ScrollPhase phase, qint64 dy)
{
    const QPointF pos = centre();
    const int d = static_cast<int>(dy);
    // The angle as the brief gives it, but never 0 with a delta: Qt Quick drops a ScrollUpdate
    // whose angleDelta is null after an accepted wheel event (it takes it for the compatibility
    // copy of a pixel event), so the 1-px updates at the end of the curve would never arrive.
    int angle = -d * 8 / 15;
    if (angle == 0 && d != 0) {
        angle = d > 0 ? -1 : 1;
    }
    QWheelEvent event(pos, m_window->mapToGlobal(pos), QPoint(0, -d), QPoint(0, angle),
        Qt::NoButton, Qt::NoModifier, phase, false, Qt::MouseEventSynthesizedByApplication,
        touchpad());
    send(&event);
}

void Gesture::sendPinch(Qt::NativeGestureType type, qreal value)
{
    const QPointF pos = centre();
    QNativeGestureEvent event(
        type, touchpad(), 2, pos, pos, m_window->mapToGlobal(pos), value, QPointF(), m_sequence);
    send(&event);
}

void Gesture::send(QEvent *event)
{
    QCoreApplication::sendEvent(m_window, event);
    ++m_events;
}

void Gesture::finish(bool reached)
{
    if (m_stage == Stage::Over) {
        return;
    }
    if (m_stage != Stage::Begin) {
        PerfMarks::mark(PerfMarks::GestureEnd);
    }
    m_stage = Stage::Over;
    m_deadline.stop();
    if (m_window) {
        disconnect(m_window.data(), nullptr, this, nullptr);
    }
    emit done(reached);
}

void Gesture::timedOut()
{
    if (m_stage == Stage::Over) {
        return;
    }
    m_ranOut = true;
    // The gesture's last event, so the canvas sees it end.
    if (m_window && m_stage != Stage::Begin) {
        if (m_kind == Kind::Fling) {
            sendWheel(Qt::ScrollEnd, 0);
        } else if (m_pinching) {
            sendPinch(Qt::EndNativeGesture, 0.0);
            m_pinching = false;
        }
    }
    finish(false);
}

bool Gesture::nearTarget(qint64 current) const
{
    return std::abs(static_cast<qreal>(current - m_target)) <= kNear * static_cast<qreal>(m_target);
}

bool Gesture::viewportMoved() const
{
    const bridge::PerfLast last = bridge::perf_last(PerfMarks::Viewport);
    return last.seen && last.t_ns > m_beganNs;
}

QPointF Gesture::centre() const
{
    return {m_window->width() / 2.0, m_window->height() / 2.0};
}

} // namespace paperline::scenario
