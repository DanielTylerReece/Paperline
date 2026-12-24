// SPDX-License-Identifier: AGPL-3.0-or-later
#include "scenario/scenariorunner.h"

#include "bridgeinstances.h"
#include "perfmarks.h"
#include "pl_bridge/src/device.cxxqt.h"
#include "pl_bridge/src/export.cxxqt.h"
#include "pl_bridge/src/ffi_core.cxxqt.h"
#include "pl_bridge/src/library.cxxqt.h"
#include "pl_bridge/src/pairing.cxxqt.h"
#include "pl_bridge/src/settings.cxxqt.h"
#include "pl_bridge/src/sync_status.cxxqt.h"
#include "scenario/inputsynth.h"
#include "scenario/procsample.h"
#include "windows.h"

#include <QtCore/QAbstractItemModel>
#include <QtCore/QDir>
#include <QtCore/QElapsedTimer>
#include <QtCore/QHash>
#include <QtCore/QJsonDocument>
#include <QtCore/QJsonObject>
#include <QtCore/QMetaMethod>
#include <QtCore/QMetaObject>
#include <QtCore/QSaveFile>
#include <QtCore/QVariant>
#include <QtCore/QtEnvironmentVariables>
#include <QtGui/QGuiApplication>
#include <QtGui/QScreen>
#include <QtQuick/QQuickWindow>
#include <QtQuick/QSGRendererInterface>
#include <rhi/qrhi.h>

#include <algorithm>
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <limits>
#include <memory>

namespace paperline::scenario {
namespace {

constexpr int kPollMs = 5;
constexpr qint64 kWatchdogSlackMs = 60000;
// wait_mirror without expect_docs: countAll unchanged this long.
constexpr qint64 kMirrorQuietMs = 2000;
// wait_thumbs: no newer thumbs_drawn for this long.
constexpr quint64 kThumbsQuietNs = 500'000'000;
// find: settled when no page scan showed within this long of the call.
constexpr qint64 kFindQuietMs = 500;
// wait_sharp: a view sharp before the step counts once no viewport mark came for this long.
constexpr quint64 kSharpQuietNs = 1'000'000'000;
constexpr quint32 kFlushMs = 2000;
constexpr int kExitOk = 0;
constexpr int kExitFailed = 3;

qint64 clampNs(quint64 ns)
{
    return static_cast<qint64>(std::min<quint64>(ns, std::numeric_limits<qint64>::max()));
}

// QTimer takes int milliseconds.
int timerMs(qint64 ms)
{
    return static_cast<int>(std::clamp<qint64>(ms, 0, std::numeric_limits<int>::max()));
}

QString fromRust(const rust::String &s)
{
    return QString::fromUtf8(s.data(), static_cast<qsizetype>(s.size()));
}

QString text(const QObject *object, const char *name)
{
    return object != nullptr ? object->property(name).toString() : QString();
}

int integer(const QObject *object, const char *name)
{
    return object != nullptr ? object->property(name).toInt() : 0;
}

bool flag(const QObject *object, const char *name)
{
    return object != nullptr && object->property(name).toBool();
}

QString field(const QJsonObject &f, const char *key)
{
    return f.value(QLatin1String(key)).toString();
}

qint64 number(const QJsonObject &f, const char *key)
{
    return f.value(QLatin1String(key)).toInteger();
}

// Calls `object`'s invokable `name` (its QML-visible name, contract C7) on this thread; false when
// there is no such method with that many parameters. QMetaMethod::invoke compares the arguments'
// types, not spellings (QVariantList is QList<QVariant>).
template <typename... Args> bool call(QObject *object, const char *name, Args &&...arguments)
{
    if (object == nullptr) {
        return false;
    }
    const QMetaObject *meta = object->metaObject();
    for (int i = 0; i < meta->methodCount(); ++i) {
        const QMetaMethod method = meta->method(i);
        if (method.methodType() != QMetaMethod::Signal && method.name() == name
            && method.parameterCount() == static_cast<int>(sizeof...(Args))) {
            return method.invoke(object, Qt::DirectConnection, std::forward<Args>(arguments)...);
        }
    }
    return false;
}

bool isOpened(const QString &state)
{
    return state == QLatin1String("ready") || state == QLatin1String("needsPassword")
        || state == QLatin1String("epubPending");
}

QString apiName(QSGRendererInterface::GraphicsApi api)
{
    switch (api) {
    case QSGRendererInterface::Software:
        return QStringLiteral("software");
    case QSGRendererInterface::OpenVG:
        return QStringLiteral("openvg");
    case QSGRendererInterface::OpenGL:
        return QStringLiteral("opengl");
    case QSGRendererInterface::Direct3D11:
        return QStringLiteral("d3d11");
    case QSGRendererInterface::Vulkan:
        return QStringLiteral("vulkan");
    case QSGRendererInterface::Metal:
        return QStringLiteral("metal");
    case QSGRendererInterface::Null:
        return QStringLiteral("null");
    case QSGRendererInterface::Direct3D12:
        return QStringLiteral("d3d12");
    default:
        return QStringLiteral("unknown");
    }
}

// The brief's five classes; an external GPU (an eGPU enclosure) counts as discrete.
QString deviceTypeName(QRhiDriverInfo::DeviceType type)
{
    switch (type) {
    case QRhiDriverInfo::IntegratedDevice:
        return QStringLiteral("integrated");
    case QRhiDriverInfo::DiscreteDevice:
    case QRhiDriverInfo::ExternalDevice:
        return QStringLiteral("discrete");
    case QRhiDriverInfo::VirtualDevice:
        return QStringLiteral("virtual");
    case QRhiDriverInfo::CpuDevice:
        return QStringLiteral("cpu");
    case QRhiDriverInfo::UnknownDevice:
        break;
    }
    return QStringLiteral("unknown");
}

QString n(qint64 value)
{
    return QString::number(value);
}

} // namespace

ScenarioRunner::ScenarioRunner(ScenarioFile scenario, QString outDir, BridgeInstances *bridge,
    QQuickWindow *libraryWindow, QObject *parent)
    : QObject(parent)
    , m_scenario(std::move(scenario))
    , m_outDir(std::move(outDir))
    , m_libraryWindow(libraryWindow)
{
    if (bridge != nullptr) {
        m_sync = bridge->syncStatus();
        m_pairing = bridge->pairing();
        m_settings = bridge->settings();
        m_library = bridge->library();
        m_device = bridge->device();
        m_exporter = bridge->exporter();
        if (bridge->exporter() != nullptr) {
            m_exportConnected = static_cast<bool>(
                connect(bridge->exporter(), &paperline::bridge::ExportController::finished, this,
                    &ScenarioRunner::exportFinished));
        }
        if (bridge->device() != nullptr) {
            m_backupConnected = static_cast<bool>(
                connect(bridge->device(), &paperline::bridge::DeviceController::backupFinished,
                    this, &ScenarioRunner::backupFinished));
        }
    }
    m_poll.setInterval(kPollMs);
    connect(&m_poll, &QTimer::timeout, this, &ScenarioRunner::poll);
    m_deadline.setSingleShot(true);
    connect(&m_deadline, &QTimer::timeout, this, [this] {
        const QString seen = m_timeoutText ? m_timeoutText() : QString();
        fail(seen.isEmpty() ? QStringLiteral("timeout")
                            : QStringLiteral("timeout (") + seen + QLatin1Char(')'));
    });
    m_idle.setSingleShot(true);
    m_idle.setTimerType(Qt::PreciseTimer); // a coarse timer may end an idle step 5 % early
    connect(&m_idle, &QTimer::timeout, this, [this] { succeed(); });
    m_watchdog.setSingleShot(true);
    connect(&m_watchdog, &QTimer::timeout, this,
        [this] { failRun(QStringLiteral("scenario: overall timeout")); });
}

ScenarioRunner::~ScenarioRunner()
{
    stopWaiting();
}

void ScenarioRunner::start()
{
    qint64 budget = kWatchdogSlackMs;
    for (const Step &step : std::as_const(m_scenario.steps)) {
        budget += stepBudgetMs(step);
    }
    m_watchdog.start(timerMs(budget));
    QMetaObject::invokeMethod(this, [this] { runStep(0); }, Qt::QueuedConnection);
}

void ScenarioRunner::runStep(qsizetype index)
{
    if (m_over) {
        return;
    }
    if (index >= m_scenario.steps.size()) {
        finishRun();
        return;
    }
    m_index = index;
    ++m_serial;
    m_stepOpen = true;
    PerfMarks::mark(PerfMarks::Step, index);
    m_stepBegin = bridge::perf_now_ns();
    beginStep(m_scenario.steps.at(index));
}

void ScenarioRunner::beginStep(const Step &step)
{
    const QJsonObject &f = step.fields;
    switch (step.op) {
    case Op::Pair:
        beginPair(step);
        return;
    case Op::WaitMirror:
        beginWaitMirror(step);
        return;
    case Op::WaitFirstFrame:
        wait(
            [] {
                return bridge::perf_last(PerfMarks::FirstFrame).seen ? Poll::ok() : Poll::pending();
            },
            step.timeoutMs);
        return;
    case Op::WaitThumbs:
        wait(
            [] {
                const bridge::PerfLast last = bridge::perf_last(PerfMarks::ThumbsDrawn);
                const quint64 now = bridge::perf_now_ns();
                return last.seen && now >= last.t_ns && now - last.t_ns >= kThumbsQuietNs
                    ? Poll::ok()
                    : Poll::pending();
            },
            step.timeoutMs,
            [] {
                return bridge::perf_last(PerfMarks::ThumbsDrawn).seen
                    ? QStringLiteral("thumbnails still arriving")
                    : QStringLiteral("no thumbnails drawn");
            });
        return;
    case Op::WaitRows: {
        const qint64 min = number(f, "min");
        wait(
            [this, min] {
                const int rows = rowCount();
                return rows >= min ? Poll::ok(QStringLiteral("rows ") + n(rows)) : Poll::pending();
            },
            step.timeoutMs, [this] { return QStringLiteral("rows ") + n(rowCount()); });
        return;
    }
    case Op::SeamLibrary:
        if (bridge::seam_library(static_cast<std::uint64_t>(number(f, "seed")),
                static_cast<std::uint32_t>(number(f, "notebooks")),
                static_cast<std::uint32_t>(number(f, "pdfs")),
                static_cast<std::uint32_t>(number(f, "epubs")),
                static_cast<std::uint32_t>(number(f, "folders")))) {
            succeed();
        } else {
            fail(QStringLiteral("returned false"));
        }
        return;
    case Op::Open:
        beginOpen(field(f, "doc"), field(f, "expect"), field(f, "password"), step.timeoutMs);
        return;
    case Op::OpenAll:
        beginOpenAll(step);
        return;
    case Op::WaitSharp: {
        if (!needDocument()) {
            return;
        }
        // Newer than this step's start; right after an `open`, newer than that step's start: its
        // first sharp frame may come before the open step sees the state it waits for.
        const bool afterOpen
            = m_index > 0 && m_scenario.steps.at(m_index - 1).op == Op::Open && m_openBegin != 0;
        const quint64 since = afterOpen ? m_openBegin : m_stepBegin;
        // A view that was drawn sharp after its last change and has not changed since gets no newer
        // sharp frame (a pan over tiles already held: the plan stays, so no epoch begins, CA104):
        // once no viewport, viewport_any or viewport_sharp mark came for kSharpQuietNs, after the
        // canvas settled (about 200 ms after the last input), that counts, as "sharp before the
        // step".
        wait(
            [since] {
                const bridge::PerfLast sharp = bridge::perf_last(PerfMarks::ViewportSharp);
                if (sharp.seen && sharp.t_ns > since) {
                    return Poll::ok();
                }
                const bridge::PerfLast view = bridge::perf_last(PerfMarks::Viewport);
                const bridge::PerfLast any = bridge::perf_last(PerfMarks::ViewportAny);
                quint64 quietSince = since;
                for (const bridge::PerfLast &mark : {view, any, sharp}) {
                    if (mark.seen) {
                        quietSince = std::max<quint64>(quietSince, mark.t_ns);
                    }
                }
                const quint64 now = bridge::perf_now_ns();
                const bool drawnSharp = sharp.seen && (!view.seen || sharp.t_ns > view.t_ns);
                return drawnSharp && now > quietSince && now - quietSince >= kSharpQuietNs
                    ? Poll::ok(QStringLiteral("sharp before the step"))
                    : Poll::pending();
            },
            step.timeoutMs);
        return;
    }
    case Op::PageTurns:
        beginPageTurns(step);
        return;
    case Op::Jump:
        beginJump(step);
        return;
    case Op::Fling:
    case Op::Zoom:
        beginGesture(step);
        return;
    case Op::Close:
        beginClose(step.timeoutMs);
        return;
    case Op::Export: {
        QStringList docs;
        const QJsonArray ids = f.value(QLatin1String("docs")).toArray();
        for (const auto &id : ids) {
            docs.append(id.toString());
        }
        beginExport(docs, step);
        return;
    }
    case Op::ExportFirst:
        beginExportFirst(step);
        return;
    case Op::TabletBackup:
        beginTabletBackup(step);
        return;
    case Op::Find:
        beginFind(step);
        return;
    case Op::SampleProc:
        m_proc.append(sampleProc(field(f, "label"), bridge::perf_now_ns()));
        succeed();
        return;
    case Op::Idle:
        // One single-shot timer and nothing else: the driver causes no wakeups while idle.
        m_idle.start(timerMs(std::llround(f.value(QLatin1String("seconds")).toDouble() * 1000.0)));
        return;
    case Op::Minimise:
    case Op::Restore:
        if (m_libraryWindow.isNull()) {
            fail(QStringLiteral("no library window"));
            return;
        }
        if (step.op == Op::Minimise) {
            m_libraryWindow->showMinimized();
        } else {
            m_libraryWindow->showNormal();
        }
        succeed();
        return;
    case Op::Unpair:
        if (!call(m_sync, "unpair", Q_ARG(bool, f.value(QLatin1String("delete_cache")).toBool()))) {
            fail(QStringLiteral("SyncStatus.unpair is missing"));
            return;
        }
        wait([this] { return flag(m_sync, "paired") ? Poll::pending() : Poll::ok(); },
            step.timeoutMs, [] { return QStringLiteral("still paired"); });
        return;
    case Op::Quit:
        succeed();
        return;
    }
}

void ScenarioRunner::beginPair(const Step &step)
{
    const QJsonObject &f = step.fields;
    const QString serverEnv = field(f, "server_env");
    const QString codeEnv = field(f, "code_env");
    // Read here and handed to the bridge only: never logged, never written to the result.
    const QString url = qEnvironmentVariable(serverEnv.toLatin1().constData());
    const QString code = qEnvironmentVariable(codeEnv.toLatin1().constData());
    if (url.isEmpty()) {
        fail(serverEnv + QStringLiteral(" is not set"));
        return;
    }
    if (code.isEmpty()) {
        fail(codeEnv + QStringLiteral(" is not set"));
        return;
    }
    if (!call(m_pairing, "setServer", Q_ARG(QString, field(f, "kind")), Q_ARG(QString, url))
        || !call(m_pairing, "probe")) {
        fail(QStringLiteral("PairingController.setServer or probe is missing"));
        return;
    }
    // probe() shows "probing" before it returns, so an earlier probe's state is never read.
    auto pairing = std::make_shared<bool>(false);
    wait(
        [this, code, pairing] {
            if (!*pairing) {
                const QString probe = text(m_pairing, "probeState");
                if (probe == QLatin1String("probing")) {
                    return Poll::pending();
                }
                if (probe != QLatin1String("ok")) {
                    return Poll::failed(QStringLiteral("probeState ") + probe + QStringLiteral(" (")
                        + text(m_pairing, "probeMessage") + QLatin1Char(')'));
                }
                if (!call(m_pairing, "pair", Q_ARG(QString, code))) {
                    return Poll::failed(QStringLiteral("PairingController.pair is missing"));
                }
                *pairing = true;
                return Poll::pending();
            }
            const QString state = text(m_pairing, "pairState");
            if (state == QLatin1String("paired")) {
                return Poll::ok(QStringLiteral("paired"));
            }
            if (state == QLatin1String("codeRejected") || state == QLatin1String("sync10")
                || state == QLatin1String("error")) {
                return Poll::failed(QStringLiteral("pairState ") + state);
            }
            if (state == QLatin1String("idle")
                && text(m_pairing, "pairMessage") == QLatin1String("codeIncomplete")) {
                return Poll::failed(QStringLiteral("pairState idle (codeIncomplete)"));
            }
            return Poll::pending();
        },
        step.timeoutMs,
        [this] {
            return QStringLiteral("probeState ") + text(m_pairing, "probeState")
                + QStringLiteral(", pairState ") + text(m_pairing, "pairState");
        });
}

void ScenarioRunner::beginWaitMirror(const Step &step)
{
    const QJsonObject &f = step.fields;
    const bool expected = f.contains(QLatin1String("expect_docs"));
    const qint64 expectDocs = number(f, "expect_docs");
    struct Quiet
    {
        int count = -1;
        QElapsedTimer since;
    };
    auto quiet = std::make_shared<Quiet>();
    wait(
        [this, expected, expectDocs, quiet] {
            const int count = integer(m_library, "countAll");
            const QString detail = QStringLiteral("countAll ") + n(count);
            if (integer(m_sync, "fetchDone") != integer(m_sync, "fetchTotal")) {
                quiet->count = -1;
                return Poll::pending();
            }
            if (expected) {
                return count == expectDocs ? Poll::ok(detail) : Poll::pending();
            }
            if (!flag(m_sync, "connected")) {
                quiet->count = -1;
                return Poll::pending();
            }
            if (count != quiet->count) {
                quiet->count = count;
                quiet->since.start();
                return Poll::pending();
            }
            return quiet->since.elapsed() >= kMirrorQuietMs ? Poll::ok(detail) : Poll::pending();
        },
        step.timeoutMs,
        [this] { return QStringLiteral("countAll ") + n(integer(m_library, "countAll")); });
}

void ScenarioRunner::beginOpen(
    const QString &doc, const QString &expect, const QString &password, qint64 timeoutMs)
{
    const int row = rowOf(doc);
    if (row < 0) {
        fail(QStringLiteral("document not in the model"));
        return;
    }
    m_openBegin = m_stepBegin;
    PerfMarks::mark(PerfMarks::OpenRequested, row);
    if (!call(m_library, "activate", Q_ARG(int, row))) {
        fail(QStringLiteral("LibraryModel.activate is missing"));
        return;
    }
    // With a password, a protected document is opened with it and must become ready.
    const QString wanted = password.isEmpty() ? expect : QStringLiteral("ready");
    auto submitted = std::make_shared<bool>(false);
    wait(
        [this, doc, wanted, password, submitted] {
            QObject *session = sessionOf(doc);
            if (session == nullptr) {
                return Poll::pending();
            }
            const QString state = text(session, "state");
            if (state == QLatin1String("error")) {
                return Poll::failed(QStringLiteral("state error (") + text(session, "messageId")
                    + QLatin1Char(')'));
            }
            if (!password.isEmpty() && state == QLatin1String("needsPassword")) {
                if (!*submitted) {
                    call(session, "submitPassword", Q_ARG(QString, password));
                    *submitted = true;
                    return Poll::pending();
                }
                return text(session, "messageId") == QLatin1String("passwordRejected")
                    ? Poll::failed(QStringLiteral("password rejected"))
                    : Poll::pending();
            }
            if (state == wanted) {
                m_current = doc;
                return Poll::ok(QStringLiteral("state ") + state);
            }
            if (isOpened(state)) {
                return Poll::failed(
                    QStringLiteral("state ") + state + QStringLiteral(", expected ") + wanted);
            }
            return Poll::pending(); // loading or downloading
        },
        timeoutMs,
        [this, doc] {
            const QObject *session = sessionOf(doc);
            return session == nullptr ? QStringLiteral("no window")
                                      : QStringLiteral("state ") + text(session, "state");
        });
}

void ScenarioRunner::beginOpenAll(const Step &step)
{
    // The documents in model order now, so a list that reorders as documents open is still
    // walked once.
    struct Walk
    {
        QStringList docs;
        QList<int> rows;
        qsizetype i = 0;
        bool closing = false;
        bool requested = false;
        bool submitted = false;
        QElapsedTimer clock;
        QPointer<QQuickWindow> window;
    };
    auto walk = std::make_shared<Walk>();
    const int rows = rowCount();
    for (int row = 0; row < rows; ++row) {
        if (rowValue(row, "kind") != QLatin1String("folder")) {
            walk->docs.append(rowValue(row, "docId"));
            walk->rows.append(row);
        }
    }
    const qint64 perDoc = step.timeoutMs;
    if (walk->docs.size() > 1) {
        const qint64 extra = (walk->docs.size() - 1) * 2 * perDoc;
        m_watchdog.start(timerMs(std::max(0, m_watchdog.remainingTime()) + extra));
    }
    const QString password = field(step.fields, "password");
    wait(
        [this, walk, perDoc, password] {
            for (;;) {
                if (walk->i >= walk->docs.size()) {
                    return Poll::ok(QStringLiteral("opened ") + n(walk->docs.size()));
                }
                const QString &doc = walk->docs.at(walk->i);
                const QString where = QStringLiteral("row ") + n(walk->rows.at(walk->i));
                if (!walk->requested) {
                    const int row = rowOf(doc);
                    if (row < 0) {
                        return Poll::failed(where + QStringLiteral(": not in the model"));
                    }
                    PerfMarks::mark(PerfMarks::OpenRequested, row);
                    call(m_library, "activate", Q_ARG(int, row));
                    walk->requested = true;
                    walk->closing = false;
                    walk->submitted = false;
                    walk->clock.start();
                    return Poll::pending();
                }
                if (walk->closing) {
                    if (!walk->window.isNull()) {
                        return walk->clock.elapsed() > perDoc
                            ? Poll::failed(where + QStringLiteral(": did not close"))
                            : Poll::pending();
                    }
                    if (m_current == doc) {
                        m_current.clear();
                    }
                    ++walk->i;
                    walk->requested = false;
                    continue;
                }
                if (walk->clock.elapsed() > perDoc) {
                    return Poll::failed(where + QStringLiteral(": timeout"));
                }
                QObject *session = sessionOf(doc);
                if (session == nullptr) {
                    return Poll::pending();
                }
                const QString state = text(session, "state");
                if (state == QLatin1String("error")) {
                    return Poll::failed(where + QStringLiteral(": state error"));
                }
                if (!password.isEmpty() && state == QLatin1String("needsPassword")) {
                    if (!walk->submitted) {
                        call(session, "submitPassword", Q_ARG(QString, password));
                        walk->submitted = true;
                        return Poll::pending();
                    }
                    if (text(session, "messageId") == QLatin1String("passwordRejected")) {
                        return Poll::failed(where + QStringLiteral(": password rejected"));
                    }
                    return Poll::pending();
                }
                if (!isOpened(state)) {
                    return Poll::pending();
                }
                walk->window = windowOf(doc);
                walk->closing = true;
                walk->clock.start();
                if (!walk->window.isNull()) {
                    walk->window->close();
                }
                return Poll::pending();
            }
        },
        2 * perDoc * std::max<qsizetype>(1, walk->docs.size()) + 1000,
        [walk] {
            return walk->i < walk->rows.size() ? QStringLiteral("row ") + n(walk->rows.at(walk->i))
                                               : QStringLiteral("done");
        });
}

void ScenarioRunner::beginClose(qint64 timeoutMs)
{
    if (!needDocument()) {
        return;
    }
    const QString doc = m_current;
    const QPointer<QQuickWindow> window = windowOf(doc);
    if (!window.isNull()) {
        window->close();
    }
    // Gone: WindowManager retired and deleted it, and PerfMarks dropped its state with it (G84).
    wait(
        [this, doc, window] {
            if (!window.isNull()) {
                return Poll::pending();
            }
            if (m_current == doc) {
                m_current.clear();
            }
            return Poll::ok();
        },
        timeoutMs, [] { return QStringLiteral("the window is still open"); });
}

void ScenarioRunner::beginPageTurns(const Step &step)
{
    if (!needDocument()) {
        return;
    }
    const qint64 count = number(step.fields, "count");
    const qint64 interval = number(step.fields, "interval_ms");
    struct Turns
    {
        qint64 turn = 0;
        int stage = 0; // 0 turn the page, 1 wait until it is sharp, 2 wait out the interval
        QElapsedTimer clock;
        quint64 markedNs = 0;
    };
    auto turns = std::make_shared<Turns>();
    const QString doc = m_current;
    wait(
        [this, doc, count, interval, turns] {
            QObject *session = sessionOf(doc);
            if (session == nullptr) {
                return Poll::failed(QStringLiteral("no open document"));
            }
            const QString which = QStringLiteral(" (turn ") + n(turns->turn + 1) + QLatin1Char(')');
            for (;;) {
                switch (turns->stage) {
                case 0: {
                    if (turns->turn >= count) {
                        return Poll::ok(QStringLiteral("turns ") + n(count));
                    }
                    const int target = integer(session, "currentPage") + 1;
                    turns->markedNs = bridge::perf_now_ns();
                    PerfMarks::mark(PerfMarks::PageTurn, target);
                    call(session, "goToPage", Q_ARG(int, target));
                    if (integer(session, "currentPage") != target) {
                        return Poll::failed(QStringLiteral("currentPage did not change") + which);
                    }
                    turns->clock.start();
                    turns->stage = 1;
                    return Poll::pending();
                }
                case 1: {
                    const bridge::PerfLast sharp = bridge::perf_last(PerfMarks::ViewportSharp);
                    if (sharp.seen && sharp.t_ns > turns->markedNs) {
                        turns->stage = 2;
                        continue;
                    }
                    return turns->clock.elapsed() > 2 * interval
                        ? Poll::failed(QStringLiteral("timeout of one turn") + which)
                        : Poll::pending();
                }
                default:
                    if (turns->clock.elapsed() < interval) {
                        return Poll::pending();
                    }
                    ++turns->turn;
                    turns->stage = 0;
                    continue;
                }
            }
        },
        stepBudgetMs(step));
}

void ScenarioRunner::beginJump(const Step &step)
{
    if (!needDocument()) {
        return;
    }
    QObject *session = sessionOf(m_current);
    const int current = integer(session, "currentPage");
    const int last = std::max(0, integer(session, "pageCount") - 1);
    const auto target
        = static_cast<int>(std::clamp<qint64>(current + number(step.fields, "by"), 0, last));
    if (target == current) {
        fail(QStringLiteral("the target page is the current page"));
        return;
    }
    const quint64 markedNs = bridge::perf_now_ns();
    PerfMarks::mark(PerfMarks::PageTurn, target);
    call(session, "goToPage", Q_ARG(int, target));
    wait(
        [markedNs] {
            const bridge::PerfLast sharp = bridge::perf_last(PerfMarks::ViewportSharp);
            return sharp.seen && sharp.t_ns > markedNs ? Poll::ok() : Poll::pending();
        },
        step.timeoutMs);
}

void ScenarioRunner::beginGesture(const Step &step)
{
    if (!needDocument()) {
        return;
    }
    QQuickWindow *window = windowOf(m_current);
    if (window == nullptr) {
        fail(QStringLiteral("no open document"));
        return;
    }
    const bool zoom = step.op == Op::Zoom;
    const auto duration = static_cast<int>(number(step.fields, "duration_ms"));
    Gesture *gesture = zoom
        ? Gesture::zoom(window, number(step.fields, "to_percent") * 10, duration)
        : Gesture::fling(window, static_cast<qreal>(number(step.fields, "pixels")), duration);
    m_gesture = gesture;
    const quint64 serial = m_serial;
    // The gesture marks gesture_begin and gesture_end itself, gesture_end from the frame step that
    // sends its last event (inputsynth.h: the P8 ordering rule).
    connect(gesture, &Gesture::done, this, [this, gesture, serial, zoom](bool reached) {
        const QString input = gesture->inputUsed();
        const int events = gesture->eventsSent();
        const bool ranOut = gesture->ranOut();
        gesture->deleteLater();
        if (serial != m_serial || m_over) {
            return;
        }
        m_gesture = nullptr;
        if (zoom) {
            m_zoomInput = input;
        }
        if (reached) {
            succeed(QStringLiteral("events ") + n(events) + QStringLiteral(", ") + input);
        } else if (ranOut) {
            fail(QStringLiteral("not reached within duration_ms + 2000 ms"));
        } else {
            fail(zoom ? QStringLiteral("not reached")
                      : QStringLiteral("no viewport mark during the gesture"));
        }
    });
    // A backstop only: the gesture ends itself within its duration and 2 s.
    m_deadline.start(timerMs(stepBudgetMs(step)));
    m_timeoutText = [] { return QStringLiteral("the gesture did not end"); };
}

void ScenarioRunner::beginExport(const QStringList &docs, const Step &step)
{
    const QJsonObject &f = step.fields;
    if (!m_exportConnected) {
        fail(QStringLiteral("ExportController.finished is not connected"));
        return;
    }
    m_exportDone = false;
    m_exportOk = false;
    m_exportMessage.clear();
    // finished may come before start returns (a refused request).
    if (!call(m_exporter, "start", Q_ARG(QStringList, docs), Q_ARG(QString, field(f, "format")),
            Q_ARG(QVariantList, QVariantList()), Q_ARG(QString, field(f, "dest")),
            Q_ARG(int, static_cast<int>(number(f, "dpi"))), Q_ARG(bool, false))) {
        fail(QStringLiteral("ExportController.start is missing"));
        return;
    }
    wait(
        [this] {
            if (!m_exportDone) {
                return Poll::pending();
            }
            return m_exportOk ? Poll::ok()
                              : Poll::failed(QStringLiteral("finished false (") + m_exportMessage
                                    + QLatin1Char(')'));
        },
        step.timeoutMs,
        [this] {
            return QStringLiteral("done ") + n(integer(m_exporter, "done")) + QStringLiteral(" of ")
                + n(integer(m_exporter, "total"));
        });
}

void ScenarioRunner::beginExportFirst(const Step &step)
{
    const QString kind = field(step.fields, "kind");
    const int rows = rowCount();
    for (int row = 0; row < rows; ++row) {
        const QString rowKind = rowValue(row, "kind");
        if (rowKind != QLatin1String("folder") && (kind.isEmpty() || rowKind == kind)) {
            beginExport({rowValue(row, "docId")}, step);
            return;
        }
    }
    fail(kind.isEmpty() ? QStringLiteral("no document row")
                        : QStringLiteral("no ") + kind + QStringLiteral(" row"));
}

void ScenarioRunner::beginTabletBackup(const Step &step)
{
    const QJsonObject &f = step.fields;
    const QString address = field(f, "address");
    const QString passwordEnv = field(f, "password_env");
    // Handed to DeviceController.setPassword only: never logged, never written to the result.
    const QString password = qEnvironmentVariable(passwordEnv.toLatin1().constData());
    if (password.isEmpty()) {
        fail(passwordEnv + QStringLiteral(" is not set"));
        return;
    }
    if (!m_backupConnected) {
        fail(QStringLiteral("DeviceController.backupFinished is not connected"));
        return;
    }
    // E3's keys; SettingsModel.set refuses any other.
    call(m_settings, "set", Q_ARG(QString, QStringLiteral("tablet.address")),
        Q_ARG(QVariant, QVariant(address)));
    call(m_settings, "set", Q_ARG(QString, QStringLiteral("tablet.backup_dir")),
        Q_ARG(QVariant, QVariant(field(f, "dest"))));
    if (text(m_settings, "tabletAddress") != address) {
        fail(QStringLiteral("settings refused tablet.address"));
        return;
    }
    m_backupDone = false;
    m_backupOk = false;
    if (!call(m_device, "check")) {
        fail(QStringLiteral("DeviceController.check is missing"));
        return;
    }
    struct Flow
    {
        int stage = 0; // 0 the first check, 1 the check after the password, 2 the backup
        QString before;
        bool changed = false;
    };
    auto flow = std::make_shared<Flow>();
    wait(
        [this, password, flow] {
            const QString ssh = text(m_device, "ssh");
            switch (flow->stage) {
            case 0:
                if (ssh == QLatin1String("hostKeyChanged")) {
                    return Poll::failed(QStringLiteral("ssh hostKeyChanged"));
                }
                if (ssh == QLatin1String("hostKeyUnknown")) {
                    call(m_device, "acceptHostKey");
                } else if (ssh != QLatin1String("reachable")
                    && ssh != QLatin1String("authNeeded")) {
                    return Poll::pending();
                }
                call(m_device, "setPassword", Q_ARG(QString, password));
                call(m_device, "check");
                flow->before = text(m_device, "ssh");
                flow->stage = 1;
                return Poll::pending();
            case 1:
                if (ssh == QLatin1String("reachable")) {
                    call(m_device, "backup");
                    flow->stage = 2;
                    return Poll::pending();
                }
                // Only an answer to this check counts: the state before it may be the first
                // check's.
                flow->changed = flow->changed || ssh != flow->before;
                if (flow->changed
                    && (ssh == QLatin1String("hostKeyChanged") || ssh == QLatin1String("authNeeded")
                        || ssh == QLatin1String("hostKeyUnknown"))) {
                    return Poll::failed(
                        QStringLiteral("ssh ") + ssh + QStringLiteral(" after the password"));
                }
                return Poll::pending();
            default:
                if (!m_backupDone) {
                    return Poll::pending();
                }
                return m_backupOk ? Poll::ok()
                                  : Poll::failed(QStringLiteral("backupFinished false"));
            }
        },
        step.timeoutMs,
        [this] {
            return QStringLiteral("ssh ") + text(m_device, "ssh") + QStringLiteral(", message ")
                + text(m_device, "message") + QStringLiteral(", backupState ")
                + text(m_device, "backupState");
        });
}

void ScenarioRunner::beginFind(const Step &step)
{
    if (!needDocument()) {
        return;
    }
    const QString doc = m_current;
    call(sessionOf(doc), "find", Q_ARG(QString, field(step.fields, "text")),
        Q_ARG(bool, step.fields.value(QLatin1String("page_only")).toBool()));
    // The search runs on the session's thread, so findScanning may still read "" from before it
    // started: done once a page scan showed and ended, or when none showed within 500 ms (a
    // search that scans no page answers within one view update).
    struct Scan
    {
        bool seen = false;
        QElapsedTimer since;
    };
    auto scan = std::make_shared<Scan>();
    scan->since.start();
    wait(
        [this, doc, scan] {
            const QObject *session = sessionOf(doc);
            if (session == nullptr) {
                return Poll::failed(QStringLiteral("no open document"));
            }
            if (!text(session, "findScanning").isEmpty()) {
                scan->seen = true;
                return Poll::pending();
            }
            return scan->seen || scan->since.elapsed() >= kFindQuietMs
                ? Poll::ok(QStringLiteral("hits ") + n(integer(session, "findCount")))
                : Poll::pending();
        },
        step.timeoutMs, [] { return QStringLiteral("still scanning"); });
}

void ScenarioRunner::succeed(const QString &detail)
{
    if (m_over || !m_stepOpen) {
        return;
    }
    stopWaiting();
    m_stepOpen = false;
    const Step &step = m_scenario.steps.at(m_index);
    m_steps.append(QJsonObject{
        {QStringLiteral("index"), static_cast<qint64>(m_index)},
        {QStringLiteral("op"), step.opName},
        {QStringLiteral("measure"), step.measure},
        {QStringLiteral("ok"), true},
        {QStringLiteral("t_begin"), clampNs(m_stepBegin)},
        {QStringLiteral("t_end"), clampNs(bridge::perf_now_ns())},
        {QStringLiteral("detail"), detail},
    });
    if (step.op == Op::Quit) {
        finishRun();
        return;
    }
    const qsizetype next = m_index + 1;
    QMetaObject::invokeMethod(this, [this, next] { runStep(next); }, Qt::QueuedConnection);
}

void ScenarioRunner::fail(const QString &reason)
{
    if (m_over || !m_stepOpen) {
        return;
    }
    failRun(m_scenario.steps.at(m_index).opName + QStringLiteral(": ") + reason);
}

void ScenarioRunner::failRun(const QString &error)
{
    if (m_over) {
        return;
    }
    stopWaiting();
    m_ok = false;
    m_error = error;
    if (m_stepOpen) {
        const Step &step = m_scenario.steps.at(m_index);
        m_steps.append(QJsonObject{
            {QStringLiteral("index"), static_cast<qint64>(m_index)},
            {QStringLiteral("op"), step.opName},
            {QStringLiteral("measure"), step.measure},
            {QStringLiteral("ok"), false},
            {QStringLiteral("t_begin"), clampNs(m_stepBegin)},
            {QStringLiteral("t_end"), clampNs(bridge::perf_now_ns())},
            {QStringLiteral("detail"), QString()},
        });
        m_failedStep = m_index;
        m_stepOpen = false;
    } else {
        m_failedStep = m_index + 1; // between steps: the one that was about to run
    }
    finishRun();
}

void ScenarioRunner::wait(
    Condition condition, qint64 timeoutMs, std::function<QString()> timeoutText)
{
    m_condition = std::move(condition);
    m_timeoutText = std::move(timeoutText);
    m_deadline.start(timerMs(timeoutMs));
    m_poll.start();
}

void ScenarioRunner::poll()
{
    if (!m_condition || !m_stepOpen) {
        m_poll.stop();
        return;
    }
    const quint64 serial = m_serial;
    const Poll result = m_condition();
    if (serial != m_serial || m_over) {
        return;
    }
    switch (result.state) {
    case Poll::State::Pending:
        return;
    case Poll::State::Ok:
        succeed(result.text);
        return;
    case Poll::State::Failed:
        fail(result.text);
        return;
    }
}

void ScenarioRunner::stopWaiting()
{
    m_poll.stop();
    m_deadline.stop();
    m_idle.stop();
    m_condition = nullptr;
    m_timeoutText = nullptr;
    if (!m_gesture.isNull()) {
        m_gesture->disconnect(this);
        m_gesture->deleteLater();
        m_gesture = nullptr;
    }
}

bool ScenarioRunner::needDocument()
{
    if (m_current.isEmpty() || sessionOf(m_current) == nullptr) {
        fail(QStringLiteral("no open document"));
        return false;
    }
    return true;
}

void ScenarioRunner::finishRun()
{
    if (m_over) {
        return;
    }
    m_over = true;
    stopWaiting();
    m_watchdog.stop();
    const bool written = writeResult();
    if (!written) {
        std::fputs("paperline: scenario: cannot write result.json\n", stderr);
    }
    // main.cpp flushes again after exec() returns and says so if the marks file is incomplete.
    static_cast<void>(bridge::perf_flush(kFlushMs));
    emit finished(m_ok && written ? kExitOk : kExitFailed);
}

bool ScenarioRunner::writeResult() const
{
    QJsonObject result;
    result.insert(QStringLiteral("schema"), 1);
    result.insert(QStringLiteral("name"), m_scenario.name);
    result.insert(QStringLiteral("ok"), m_ok);
    result.insert(QStringLiteral("failed_step"),
        m_ok ? QJsonValue(QJsonValue::Null) : QJsonValue(static_cast<qint64>(m_failedStep)));
    result.insert(QStringLiteral("error"), m_error);
    result.insert(QStringLiteral("device_id"), fromRust(bridge::seam_device_id()));
    result.insert(QStringLiteral("account"), fromRust(bridge::seam_account_id()));
    const bridge::TransportCountsPod counts = bridge::seam_transport_counts();
    result.insert(QStringLiteral("transport"),
        QJsonObject{
            {QStringLiteral("get"), clampNs(counts.get)},
            {QStringLiteral("post_token"), clampNs(counts.post_token)},
            {QStringLiteral("ws_upgrade"), clampNs(counts.ws_upgrade)},
            {QStringLiteral("other"), clampNs(counts.other)},
        });
    const QScreen *screen = m_libraryWindow.isNull() || m_libraryWindow->screen() == nullptr
        ? QGuiApplication::primaryScreen()
        : m_libraryWindow->screen();
    result.insert(QStringLiteral("screen"),
        QJsonObject{
            {QStringLiteral("refresh_mhz"),
                screen != nullptr ? std::llround(screen->refreshRate() * 1000.0) : 0},
            {QStringLiteral("dpr"), screen != nullptr ? screen->devicePixelRatio() : 1.0},
        });
    QString api = QStringLiteral("unknown");
    QString deviceType = QStringLiteral("unknown");
    if (!m_libraryWindow.isNull()) {
        if (const QSGRendererInterface *renderer = m_libraryWindow->rendererInterface()) {
            api = apiName(renderer->graphicsApi());
        }
        if (const QRhi *rhi = m_libraryWindow->rhi()) {
            deviceType = deviceTypeName(rhi->driverInfo().deviceType);
        } else if (api == QLatin1String("software")) {
            deviceType = QStringLiteral("cpu"); // Qt Quick's software renderer
        }
    }
    result.insert(QStringLiteral("rhi"),
        QJsonObject{{QStringLiteral("api"), api}, {QStringLiteral("device_type"), deviceType}});
    result.insert(QStringLiteral("zoom_input"), m_zoomInput);
    result.insert(QStringLiteral("steps"), m_steps);
    result.insert(QStringLiteral("proc"), m_proc);

    QSaveFile file(QDir(m_outDir).filePath(QStringLiteral("result.json")));
    if (!file.open(QIODevice::WriteOnly)) {
        return false;
    }
    const QByteArray data = QJsonDocument(result).toJson(QJsonDocument::Indented);
    if (file.write(data) != data.size()) {
        file.cancelWriting();
        return false;
    }
    return file.commit();
}

void ScenarioRunner::exportFinished(bool ok, const QString &message)
{
    m_exportDone = true;
    m_exportOk = ok;
    m_exportMessage = message; // a message id
}

void ScenarioRunner::backupFinished(bool verified, const QString & /*path*/)
{
    m_backupDone = true;
    m_backupOk = verified;
}

QObject *ScenarioRunner::sessionOf(const QString &doc) const
{
    const WindowManager *windows = WindowManager::instance();
    return windows != nullptr ? windows->sessionFor(doc) : nullptr;
}

QQuickWindow *ScenarioRunner::windowOf(const QString &doc) const
{
    const WindowManager *windows = WindowManager::instance();
    return windows != nullptr ? windows->windowFor(doc) : nullptr;
}

int ScenarioRunner::rowCount() const
{
    const auto *model = qobject_cast<const QAbstractItemModel *>(m_library);
    return model != nullptr ? model->rowCount() : 0;
}

QString ScenarioRunner::rowValue(int row, const QByteArray &role) const
{
    const auto *model = qobject_cast<const QAbstractItemModel *>(m_library);
    if (model == nullptr) {
        return {};
    }
    const int id = model->roleNames().key(role, -1);
    return id < 0 ? QString() : model->data(model->index(row, 0), id).toString();
}

int ScenarioRunner::rowOf(const QString &doc) const
{
    const auto *model = qobject_cast<const QAbstractItemModel *>(m_library);
    if (model == nullptr) {
        return -1;
    }
    const int id = model->roleNames().key(QByteArrayLiteral("docId"), -1);
    if (id < 0) {
        return -1;
    }
    const int rows = model->rowCount();
    for (int row = 0; row < rows; ++row) {
        if (model->data(model->index(row, 0), id).toString() == doc) {
            return row;
        }
    }
    return -1;
}

} // namespace paperline::scenario
