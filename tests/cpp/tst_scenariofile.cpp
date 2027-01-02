// SPDX-License-Identifier: AGPL-3.0-or-later
// Task F2c: the scenario driver of `paperline --scenario`.
// - The scenario file: F2b's five scenarios parse; every op parses with its required fields and is
//   refused without each of them; the reasons for invalid files are exact; timeout_s defaults to
//   30 s; the step budgets the watchdog adds up.
// - /proc samples: the stat and status parsers on fixed text, and a live sample's shape.
// - Input synthesis on a probe item standing in for the canvas, frames emitted by hand: a fling
//   sends ScrollBegin, updates that add up to its pixels exactly and ScrollEnd, one per frame;
//   nothing happens between frames, and gesture_end comes from the frame step that sends the last
//   event, after that frame's deferred marks (the P8 ordering rule, F2a review); the frames come
//   from another thread, as the threaded render loop emits them, and every event still arrives on
//   the GUI thread (the queued connection); a pinch zooms to its target; Ctrl+wheel takes over when
//   the pinch never reaches the item; a gesture that cannot reach its target ends with done(false).
// - wait_sharp's and find's verdicts on synthetic marks and values (F2c review I1, I2).
// - invoke(): the overload with the arguments' types, or a clear reason (review M4).
// - The runner, in this process against the test core's bridge objects: result.json, a failed step
//   (exit 3, the remaining steps not run), quit, the end of the list, a wait's timeout, an aborted
//   run, and `account` only for the dev-account check (review M7).
// - The app itself (PAPERLINE_APP_BINARY): a scenario run on a data root another instance holds
//   exits 2 with no result.json, whether that instance answers or not (review M3).
// - G93 (F2c re-review N1-N4): an abort between the last step and the end of the list finishes
//   the run (failed_step never past the list); the rhi read once the library window drew is still
//   written after the window went; page_turns, jump and plain wait_sharp count only a sharp frame
//   of their page; a find's baseline takes in an earlier search's queued views and waits out its
//   scan; and, under scripts/test-gpu.sh (ctest scenario_quit_midway, label gpu), the app whose
//   window is closed mid-scenario writes result.json and exits 3 (main.cpp's abort path; compiled
//   only with libxcb's headers, else it skips and says so).
#include "perfmarks.h"
#include "pl_bridge/src/ffi_core.cxxqt.h"
#include "scenario/inputsynth.h"
#include "scenario/invoke.h"
#include "scenario/procsample.h"
#include "scenario/scenariofile.h"
#include "scenario/scenariorunner.h"
#include "singleinstance.h"

#include <QtCore/QCoreApplication>
#include <QtCore/QDir>
#include <QtCore/QElapsedTimer>
#include <QtCore/QFile>
#include <QtCore/QJsonArray>
#include <QtCore/QJsonDocument>
#include <QtCore/QJsonObject>
#include <QtCore/QList>
#include <QtCore/QProcess>
#include <QtCore/QProcessEnvironment>
#include <QtCore/QRegularExpression>
#include <QtCore/QSet>
#include <QtCore/QTemporaryDir>
#include <QtCore/QThread>
#include <QtCore/QUuid>
#include <QtGui/QWheelEvent>
#include <QtQuick/QQuickItem>
#include <QtQuick/QQuickWindow>
#include <QtTest/QSignalSpy>
#include <QtTest/QTest>

#ifdef PAPERLINE_HAVE_XCB // tests/CMakeLists.txt: libxcb and its headers were found
#include <xcb/xcb.h>
#endif

#include <algorithm>
#include <cmath>
#include <cstdint>
#include <cstdlib>
#include <cstring>
#include <memory>
#include <optional>
#include <utility>

#include "test_main.h"

// QCOMPARE's text for a verdict (sharpVerdict, findVerdict): the detail, or <pending>.
namespace QTest {
template <> inline char *toString(const std::optional<QString> &verdict)
{
    return verdict ? QTest::toString(*verdict) : qstrdup("<pending>");
}
} // namespace QTest

using namespace paperline::scenario;
using paperline::PerfMarks;

namespace {

// ReferenceLibrary::scenarios() for the small library, written by
// `gen_library <dir> --shape small --scenarios-only` (scenarios/<name>.json), one step per line.
const char kPrepare[] = R"json({"schema": 1, "name": "prepare", "steps": [
  {"op":"pair","kind":"rmfakecloud","server_env":"PAPERLINE_SCENARIO_SERVER","code_env":"PAPERLINE_SCENARIO_CODE"},
  {"op":"wait_mirror","expect_docs":15,"timeout_s":600},
  {"op":"wait_thumbs","timeout_s":120},
  {"op":"open","doc":"24677fe4-1a30-479a-bb98-12aa440e6607","expect":"ready","timeout_s":300},
  {"op":"wait_sharp","timeout_s":60},
  {"op":"close"},
  {"op":"open","doc":"6aa9d614-35db-463e-9241-19f8f5acc27a","expect":"ready","timeout_s":300},
  {"op":"wait_sharp","timeout_s":60},
  {"op":"close"},
  {"op":"open","doc":"6931b9e1-122a-45b2-a59d-30973417e74d","expect":"ready","timeout_s":300},
  {"op":"wait_sharp","timeout_s":60},
  {"op":"close"},
  {"op":"open","doc":"f159bafc-d7d6-4ae4-b3b8-da8870b1ea0f","expect":"ready","timeout_s":300},
  {"op":"wait_sharp","timeout_s":60},
  {"op":"close"},
  {"op":"quit"}
]})json";

const char kStart[] = R"json({"schema": 1, "name": "start", "steps": [
  {"op":"wait_first_frame","timeout_s":30},
  {"op":"wait_thumbs","timeout_s":30},
  {"op":"idle","seconds":2},
  {"op":"quit"}
]})json";

const char kInteract[] = R"json({"schema": 1, "name": "interact", "steps": [
  {"op":"wait_first_frame","timeout_s":30},
  {"op":"open","doc":"6aa9d614-35db-463e-9241-19f8f5acc27a","expect":"ready","timeout_s":30,"measure":"P3"},
  {"op":"wait_sharp","timeout_s":10,"measure":"P3"},
  {"op":"close"},
  {"op":"open","doc":"24677fe4-1a30-479a-bb98-12aa440e6607","expect":"ready","timeout_s":30,"measure":"P4"},
  {"op":"wait_sharp","timeout_s":10,"measure":"P4"},
  {"op":"page_turns","count":10,"interval_ms":700,"measure":"P5"},
  {"op":"jump","by":50,"timeout_s":10,"measure":"P6"},
  {"op":"jump","by":50,"timeout_s":10,"measure":"P6"},
  {"op":"jump","by":50,"timeout_s":10,"measure":"P6"},
  {"op":"fling","pixels":24000,"duration_ms":1500,"measure":"P7"},
  {"op":"wait_sharp","timeout_s":10,"measure":"P8"},
  {"op":"zoom","to_percent":25,"duration_ms":1500,"measure":"P7"},
  {"op":"wait_sharp","timeout_s":10,"measure":"P8"},
  {"op":"zoom","to_percent":400,"duration_ms":2500,"measure":"P7"},
  {"op":"wait_sharp","timeout_s":10,"measure":"P8"},
  {"op":"zoom","to_percent":100,"duration_ms":800},
  {"op":"close"},
  {"op":"open","doc":"6aa9d614-35db-463e-9241-19f8f5acc27a","expect":"ready","timeout_s":30},
  {"op":"wait_sharp","timeout_s":10},
  {"op":"fling","pixels":24000,"duration_ms":1500,"measure":"P7"},
  {"op":"wait_sharp","timeout_s":10,"measure":"P8"},
  {"op":"zoom","to_percent":25,"duration_ms":1500,"measure":"P7"},
  {"op":"wait_sharp","timeout_s":10,"measure":"P8"},
  {"op":"zoom","to_percent":400,"duration_ms":2500,"measure":"P7"},
  {"op":"wait_sharp","timeout_s":10,"measure":"P8"},
  {"op":"zoom","to_percent":100,"duration_ms":800},
  {"op":"close"},
  {"op":"quit"}
]})json";

const char kMem[] = R"json({"schema": 1, "name": "mem", "steps": [
  {"op":"wait_first_frame","timeout_s":30},
  {"op":"open","doc":"24677fe4-1a30-479a-bb98-12aa440e6607","expect":"ready","timeout_s":60},
  {"op":"wait_sharp","timeout_s":30},
  {"op":"fling","pixels":24000,"duration_ms":1500,"measure":""},
  {"op":"wait_sharp","timeout_s":10,"measure":"P8"},
  {"op":"zoom","to_percent":25,"duration_ms":1500,"measure":""},
  {"op":"wait_sharp","timeout_s":10,"measure":"P8"},
  {"op":"zoom","to_percent":400,"duration_ms":2500,"measure":""},
  {"op":"wait_sharp","timeout_s":10,"measure":"P8"},
  {"op":"zoom","to_percent":100,"duration_ms":800},
  {"op":"open","doc":"6aa9d614-35db-463e-9241-19f8f5acc27a","expect":"ready","timeout_s":60},
  {"op":"wait_sharp","timeout_s":30},
  {"op":"fling","pixels":24000,"duration_ms":1500,"measure":""},
  {"op":"wait_sharp","timeout_s":10,"measure":"P8"},
  {"op":"zoom","to_percent":25,"duration_ms":1500,"measure":""},
  {"op":"wait_sharp","timeout_s":10,"measure":"P8"},
  {"op":"zoom","to_percent":400,"duration_ms":2500,"measure":""},
  {"op":"wait_sharp","timeout_s":10,"measure":"P8"},
  {"op":"zoom","to_percent":100,"duration_ms":800},
  {"op":"sample_proc","label":"p21_peak"},
  {"op":"quit"}
]})json";

const char kIdle[] = R"json({"schema": 1, "name": "idle", "steps": [
  {"op":"wait_first_frame","timeout_s":30},
  {"op":"wait_thumbs","timeout_s":30},
  {"op":"idle","seconds":60},
  {"op":"sample_proc","label":"p20"},
  {"op":"sample_proc","label":"idle_visible_begin"},
  {"op":"idle","seconds":300},
  {"op":"sample_proc","label":"idle_visible_end"},
  {"op":"minimise"},
  {"op":"idle","seconds":5},
  {"op":"sample_proc","label":"idle_min_begin"},
  {"op":"idle","seconds":300},
  {"op":"sample_proc","label":"idle_min_end"},
  {"op":"restore"},
  {"op":"quit"}
]})json";

// One valid step of every op (with each optional field once), and its required fields.
struct OpCase
{
    const char *step;
    QStringList required;
};
const QList<OpCase> &opCases()
{
    static const QList<OpCase> cases = {
        {R"({"op":"pair","kind":"rmfakecloud","server_env":"PL_SERVER","code_env":"PL_CODE"})",
            {"kind", "server_env", "code_env"}},
        {R"({"op":"pair","kind":"rmfakecloud","server_env":"PL_SERVER","code_env":"PL_CODE",)"
         R"("report_account":true})",
            {"kind", "server_env", "code_env"}},
        {R"({"op":"wait_mirror"})", {}},
        {R"({"op":"wait_mirror","expect_docs":15})", {}},
        {R"({"op":"wait_first_frame"})", {}},
        {R"({"op":"wait_thumbs"})", {}},
        {R"({"op":"wait_rows","min":7})", {"min"}},
        {R"({"op":"seam_library","seed":7,"notebooks":4,"pdfs":2,"epubs":1,"folders":0})",
            {"seed", "notebooks", "pdfs", "epubs", "folders"}},
        {R"({"op":"open","doc":"6aa9d614-35db-463e-9241-19f8f5acc27a","expect":"ready"})",
            {"doc", "expect"}},
        {R"({"op":"open","doc":"6aa9d614-35db-463e-9241-19f8f5acc27a","expect":"needsPassword",)"
         R"("password":"synthetic"})",
            {"doc", "expect"}},
        {R"({"op":"open_all"})", {}},
        {R"({"op":"open_all","password":"synthetic"})", {}},
        {R"({"op":"wait_sharp"})", {}},
        {R"({"op":"page_turns","count":10,"interval_ms":700})", {"count", "interval_ms"}},
        {R"({"op":"jump","by":-50})", {"by"}},
        {R"({"op":"fling","pixels":24000,"duration_ms":1500})", {"pixels", "duration_ms"}},
        {R"({"op":"zoom","to_percent":25,"duration_ms":1500})", {"to_percent", "duration_ms"}},
        {R"({"op":"close"})", {}},
        {R"({"op":"export","docs":["6aa9d614-35db-463e-9241-19f8f5acc27a"],"format":"pdf",)"
         R"("dest":"out","dpi":300})",
            {"docs", "format", "dest", "dpi"}},
        {R"({"op":"export_first","format":"png","dest":"out","dpi":150})",
            {"format", "dest", "dpi"}},
        {R"({"op":"export_first","format":"rmdoc","dest":"out","dpi":72,"kind":"epub"})",
            {"format", "dest", "dpi"}},
        {R"({"op":"tablet_backup","address":"192.0.2.10","password_env":"PL_TABLET",)"
         R"("dest":"backups"})",
            {"address", "password_env", "dest"}},
        {R"({"op":"find","text":"lorem","page_only":false})", {"text", "page_only"}},
        {R"({"op":"sample_proc","label":"p20"})", {"label"}},
        {R"({"op":"idle","seconds":1.5})", {"seconds"}},
        {R"({"op":"minimise"})", {}},
        {R"({"op":"restore"})", {}},
        {R"({"op":"unpair","delete_cache":true})", {"delete_cache"}},
        {R"({"op":"quit"})", {}},
    };
    return cases;
}

QByteArray wrap(const QByteArray &steps)
{
    return QByteArrayLiteral(R"({"schema": 1, "name": "t", "steps": [)") + steps
        + QByteArrayLiteral("]}");
}

QString refusal(const QByteArray &json)
{
    QString error;
    const std::optional<ScenarioFile> parsed = parseScenario(json, &error);
    return parsed ? QStringLiteral("<parsed>") : error;
}

// Deferred marks and gesture marks as the marks file wrote them, in order: "<name>:<arg>".
QStringList marksIn(const QString &file)
{
    QFile f(file);
    if (!f.open(QIODevice::ReadOnly)) {
        return {};
    }
    QStringList out;
    const QList<QByteArray> lines = f.readAll().split('\n');
    for (const QByteArray &line : lines) {
        const QJsonObject o = QJsonDocument::fromJson(line).object();
        if (o.contains(QStringLiteral("m"))) {
            out.append(o.value(QStringLiteral("m")).toString() + u':'
                + QString::number(o.value(QStringLiteral("a")).toInteger()));
        } else if (o.contains(QStringLiteral("f"))) {
            out.append(QStringLiteral("frame:")
                + QString::number(o.value(QStringLiteral("f")).toInteger()));
        }
    }
    return out;
}

// The frame the test emitted last (events record it).
int s_frame = -1;

// Stands in for the canvas: records the wheel and native gesture events the window delivers, and
// marks `viewport` as PageCanvas would (Scroll: on every scroll; Pinch: the new zoom on every zoom
// gesture; CtrlWheel: the new zoom on every Ctrl+wheel, 1.25 per notch, native gestures ignored;
// Ignore: never).
class Probe : public QQuickItem
{
public:
    enum class Mode : std::uint8_t { Ignore, Scroll, Pinch, CtrlWheel };
    struct Seen
    {
        QEvent::Type type = QEvent::None;
        Qt::ScrollPhase phase = Qt::NoScrollPhase;
        QPoint pixel;
        QPoint angle;
        Qt::KeyboardModifiers modifiers;
        Qt::NativeGestureType gesture = Qt::BeginNativeGesture;
        qreal value = 0.0;
        int frame = -1;
        QThread *thread = nullptr; // the thread the event was delivered on
    };

    explicit Probe(Mode mode)
        : m_mode(mode)
    {
        setAcceptedMouseButtons(Qt::AllButtons);
        setAcceptTouchEvents(true);
    }
    const QList<Seen> &seen() const
    {
        return m_seen;
    }
    qint64 sumY() const
    {
        qint64 sum = 0;
        for (const Seen &s : m_seen) {
            sum -= s.pixel.y();
        }
        return sum;
    }
    qreal scale() const
    {
        return m_scale;
    }

protected:
    void wheelEvent(QWheelEvent *event) override
    {
        Seen s;
        s.type = QEvent::Wheel;
        s.phase = event->phase();
        s.pixel = event->pixelDelta();
        s.angle = event->angleDelta();
        s.modifiers = event->modifiers();
        s.frame = s_frame;
        s.thread = QThread::currentThread();
        m_seen.append(s);
        if (m_mode == Mode::Scroll && !s.pixel.isNull()) {
            paperline::bridge::perf_mark(PerfMarks::Viewport, 1000);
        } else if (m_mode == Mode::CtrlWheel && (s.modifiers & Qt::ControlModifier)) {
            m_scale *= std::pow(1.25, s.angle.y() / 120.0);
            paperline::bridge::perf_mark(PerfMarks::Viewport, std::llround(m_scale * 1000.0));
        }
        event->accept();
    }
    bool event(QEvent *event) override
    {
        if (event->type() != QEvent::NativeGesture) {
            return QQuickItem::event(event);
        }
        const auto *g = static_cast<QNativeGestureEvent *>(event);
        Seen s;
        s.type = QEvent::NativeGesture;
        s.gesture = g->gestureType();
        s.value = g->value();
        s.frame = s_frame;
        s.thread = QThread::currentThread();
        m_seen.append(s);
        if (m_mode != Mode::Pinch) {
            event->ignore();
            return false;
        }
        if (g->gestureType() == Qt::ZoomNativeGesture) {
            m_scale *= 1.0 + g->value();
            paperline::bridge::perf_mark(PerfMarks::Viewport, std::llround(m_scale * 1000.0));
        }
        event->accept();
        return true;
    }

private:
    Mode m_mode;
    QList<Seen> m_seen;
    qreal m_scale = 1.0;
};

// A hidden window whose content is one probe; frames come only from frame().
struct Stage
{
    explicit Stage(Probe::Mode mode, quint32 windowId)
        : probe(mode)
    {
        s_frame = -1;
        window.resize(400, 300);
        probe.setParentItem(window.contentItem());
        probe.setSize(QSizeF(400, 300));
        PerfMarks::attach(&window, windowId);
    }
    // One frame: PerfMarks writes the frame's deferred marks (its handler runs inside the emit),
    // then the gesture's queued step runs.
    void frame()
    {
        ++s_frame;
        emit window.frameSwapped();
        QCoreApplication::processEvents();
    }
    // The same from another thread, as Qt's threaded render loop emits frameSwapped on its render
    // thread: PerfMarks' handler runs there inside the emit; the gesture's step must still run on
    // the GUI thread (its queued connection), after the thread is done.
    void frameFromRenderThread()
    {
        ++s_frame;
        const std::unique_ptr<QThread> render(
            QThread::create([this] { emit window.frameSwapped(); }));
        render->start();
        render->wait();
        QCoreApplication::processEvents();
    }
    QQuickWindow window;
    Probe probe;
};

// invoke()'s target: overloads of one name, a slot, a signal, the bridge's list types.
class Callee : public QObject
{
    Q_OBJECT
public:
    QString last;
    Q_INVOKABLE void take(int value)
    {
        last = QStringLiteral("int ") + QString::number(value);
    }
    Q_INVOKABLE void take(const QString &value)
    {
        last = QStringLiteral("text ") + value;
    }
    Q_INVOKABLE void start(const QStringList &docs, const QVariantList &pages, bool keep)
    {
        last = QStringLiteral("start ") + QString::number(docs.size()) + u' '
            + QString::number(pages.size()) + (keep ? QStringLiteral(" keep") : QString());
    }
public slots:
    void poke()
    {
        last = QStringLiteral("poke");
    }
signals:
    void rang();
};

// Milliseconds on the marks clock (nanoseconds).
constexpr quint64 kMs = 1'000'000;

// A DocumentSession's find properties (G93, review N3). send() is a view its workers sent: applied
// on a queued call to the object, as the session's drain_gui is (cxx-qt's qt_thread().queue).
class FindSession : public QObject
{
    Q_OBJECT
    Q_PROPERTY(int findCount MEMBER count NOTIFY findCountChanged)
    Q_PROPERTY(int findIndex MEMBER index NOTIFY findIndexChanged)
    Q_PROPERTY(QString findScanning MEMBER scanning NOTIFY findScanningChanged)
public:
    int count = 0;
    int index = 0;
    QString scanning;
    void send(int newCount, int newIndex, const QString &newScanning)
    {
        QMetaObject::invokeMethod(
            this,
            [this, newCount, newIndex, newScanning] {
                count = newCount;
                index = newIndex;
                scanning = newScanning;
                emit findCountChanged();
                emit findIndexChanged();
                emit findScanningChanged();
            },
            Qt::QueuedConnection);
    }
signals:
    void findCountChanged();
    void findIndexChanged();
    void findScanningChanged();
};

#ifdef PAPERLINE_HAVE_XCB
// An X client that closes another process's windows as a window manager does (G93, review N4): a
// WM_DELETE_WINDOW client message to each mapped top-level window whose _NET_WM_PID is that
// process. Xvfb (scripts/test-gpu.sh) runs no window manager, so top-level windows are the root's
// children.
class XClient
{
    template <typename T> using Reply = std::unique_ptr<T, decltype(&std::free)>;

public:
    XClient()
        : m_c(xcb_connect(nullptr, &m_screen))
    {
        if (xcb_connection_has_error(m_c) != 0) {
            return;
        }
        xcb_screen_iterator_t it = xcb_setup_roots_iterator(xcb_get_setup(m_c));
        for (int i = 0; i < m_screen && it.rem > 0; ++i) {
            xcb_screen_next(&it);
        }
        if (it.rem > 0) {
            m_root = it.data->root;
        }
        m_pid = atom("_NET_WM_PID");
        m_protocols = atom("WM_PROTOCOLS");
        m_delete = atom("WM_DELETE_WINDOW");
    }
    ~XClient()
    {
        xcb_disconnect(m_c); // a connection that failed too (xcb_connect's contract)
    }
    XClient(const XClient &) = delete;
    XClient &operator=(const XClient &) = delete;

    bool ok() const
    {
        return xcb_connection_has_error(m_c) == 0 && m_root != 0 && m_pid != XCB_ATOM_NONE
            && m_protocols != XCB_ATOM_NONE && m_delete != XCB_ATOM_NONE;
    }

    // The mapped top-level windows of process `pid` that take WM_DELETE_WINDOW.
    QList<xcb_window_t> windowsOf(qint64 pid) const
    {
        QList<xcb_window_t> out;
        const Reply<xcb_query_tree_reply_t> tree(
            xcb_query_tree_reply(m_c, xcb_query_tree(m_c, m_root), nullptr), &std::free);
        if (!tree) {
            return out;
        }
        const xcb_window_t *children = xcb_query_tree_children(tree.get());
        const int count = xcb_query_tree_children_length(tree.get());
        for (int i = 0; i < count; ++i) {
            const xcb_window_t window = children[i];
            const Reply<xcb_get_window_attributes_reply_t> attributes(
                xcb_get_window_attributes_reply(
                    m_c, xcb_get_window_attributes(m_c, window), nullptr),
                &std::free);
            if (!attributes || attributes->map_state != XCB_MAP_STATE_VIEWABLE) {
                continue;
            }
            const QList<std::uint32_t> owner = property(window, m_pid, XCB_ATOM_CARDINAL);
            if (owner.isEmpty() || owner.at(0) != static_cast<std::uint32_t>(pid)) {
                continue;
            }
            if (property(window, m_protocols, XCB_ATOM_ATOM).contains(m_delete)) {
                out.append(window);
            }
        }
        return out;
    }

    // What a window manager sends when the user closes `window`.
    void close(xcb_window_t window) const
    {
        static_assert(sizeof(xcb_client_message_event_t) == 32, "an X event is 32 bytes");
        xcb_client_message_event_t event{};
        event.response_type = XCB_CLIENT_MESSAGE;
        event.format = 32;
        event.window = window;
        event.type = m_protocols;
        event.data.data32[0] = m_delete;
        event.data.data32[1] = XCB_CURRENT_TIME;
        xcb_send_event(
            m_c, 0, window, XCB_EVENT_MASK_NO_EVENT, reinterpret_cast<const char *>(&event));
        xcb_flush(m_c);
    }

private:
    xcb_atom_t atom(const char *name) const
    {
        const Reply<xcb_intern_atom_reply_t> reply(
            xcb_intern_atom_reply(m_c,
                xcb_intern_atom(m_c, 0, static_cast<std::uint16_t>(std::strlen(name)), name),
                nullptr),
            &std::free);
        return reply ? reply->atom : static_cast<xcb_atom_t>(XCB_ATOM_NONE);
    }
    // A 32-bit property's values (at most 32).
    QList<std::uint32_t> property(xcb_window_t window, xcb_atom_t name, xcb_atom_t type) const
    {
        QList<std::uint32_t> out;
        const Reply<xcb_get_property_reply_t> reply(
            xcb_get_property_reply(
                m_c, xcb_get_property(m_c, 0, window, name, type, 0, 32), nullptr),
            &std::free);
        if (!reply || reply->format != 32) {
            return out;
        }
        const auto *values
            = static_cast<const std::uint32_t *>(xcb_get_property_value(reply.get()));
        const int count = xcb_get_property_value_length(reply.get()) / 4;
        for (int i = 0; i < count; ++i) {
            out.append(values[i]);
        }
        return out;
    }

    int m_screen = 0;
    xcb_connection_t *m_c = nullptr;
    xcb_window_t m_root = 0;
    xcb_atom_t m_pid = XCB_ATOM_NONE;
    xcb_atom_t m_protocols = XCB_ATOM_NONE;
    xcb_atom_t m_delete = XCB_ATOM_NONE;
};
#endif

} // namespace

class TstScenarioFile : public QObject
{
    Q_OBJECT
    QTemporaryDir m_dir;
    QTemporaryDir m_runtime; // $XDG_RUNTIME_DIR for the single-instance slots
    QString m_marks;

    // Runs `json` in this process (with `window` as the library window, else a window of its own);
    // the exit code and result.json.
    static bool run(
        const QByteArray &json, int *exitCode, QJsonObject *result, QQuickWindow *window = nullptr)
    {
        QString error;
        std::optional<ScenarioFile> scenario = parseScenario(json, &error);
        if (!scenario) {
            qWarning("not a scenario: %s", qPrintable(error));
            return false;
        }
        QTemporaryDir out;
        QQuickWindow own;
        ScenarioRunner runner(*std::move(scenario), out.path(), TestCore::current()->instances(),
            window != nullptr ? window : &own);
        QSignalSpy finished(&runner, &ScenarioRunner::finished);
        runner.start();
        if (!finished.isEmpty()) {
            qWarning("start() ran the scenario before returning");
            return false;
        }
        if (!finished.wait(60000) && finished.isEmpty()) {
            return false;
        }
        *exitCode = finished.at(0).at(0).toInt();
        QFile file(out.filePath(QStringLiteral("result.json")));
        if (!file.open(QIODevice::ReadOnly)) {
            return false;
        }
        *result = QJsonDocument::fromJson(file.readAll()).object();
        return !result->isEmpty();
    }

private slots:
    void initTestCase()
    {
        QVERIFY(m_dir.isValid());
        m_marks = m_dir.filePath(QStringLiteral("marks.jsonl"));
        qputenv("PAPERLINE_PERF_MARKS", QFile::encodeName(m_marks));
        QVERIFY(paperline::bridge::perf_init());
        QVERIFY(PerfMarks::enabled());
    }

    // --- the scenario file

    void theScenariosF2bWritesParse_data()
    {
        QTest::addColumn<QByteArray>("json");
        QTest::addColumn<QString>("name");
        QTest::addColumn<int>("steps");
        QTest::newRow("prepare") << QByteArray(kPrepare) << "prepare" << 16;
        QTest::newRow("start") << QByteArray(kStart) << "start" << 4;
        QTest::newRow("interact") << QByteArray(kInteract) << "interact" << 29;
        QTest::newRow("mem") << QByteArray(kMem) << "mem" << 21;
        QTest::newRow("idle") << QByteArray(kIdle) << "idle" << 14;
    }
    void theScenariosF2bWritesParse()
    {
        QFETCH(QByteArray, json);
        QFETCH(QString, name);
        QFETCH(int, steps);
        QString error;
        const std::optional<ScenarioFile> parsed = parseScenario(json, &error);
        QVERIFY2(parsed.has_value(), qPrintable(error));
        QCOMPARE(parsed->name, name);
        QCOMPARE(parsed->steps.size(), steps);
        for (const Step &step : parsed->steps) {
            QCOMPARE(step.opName, QString::fromLatin1(opName(step.op)));
        }
    }

    void theOpsAreTheBriefsTable()
    {
        // Every op has its own name, and the cases below cover every one.
        QSet<QString> names;
        QSet<QString> covered;
        for (const OpCase &c : opCases()) {
            covered.insert(QJsonDocument::fromJson(c.step).object().value("op").toString());
        }
        for (int i = 0; i <= int(Op::Quit); ++i) {
            const QString name = QString::fromLatin1(opName(Op(i)));
            QVERIFY(!name.isEmpty());
            QVERIFY2(!names.contains(name), qPrintable(name));
            names.insert(name);
            QVERIFY2(covered.contains(name), qPrintable(name));
        }
        QCOMPARE(names.size(), 24);
    }

    void everyOpParsesWithItsRequiredFieldsAndNeedsEachOfThem()
    {
        for (const OpCase &c : opCases()) {
            const QByteArray step(c.step);
            QString error;
            const std::optional<ScenarioFile> parsed = parseScenario(wrap(step), &error);
            QVERIFY2(parsed.has_value(), qPrintable(QString::fromUtf8(step) + u' ' + error));
            QCOMPARE(parsed->steps.size(), 1);
            const QJsonObject object = QJsonDocument::fromJson(step).object();
            const QString op = object.value("op").toString();
            QCOMPARE(parsed->steps.at(0).opName, op);
            QCOMPARE(QString::fromLatin1(opName(parsed->steps.at(0).op)), op);
            QCOMPARE(parsed->steps.at(0).fields, object);
            for (const QString &field : c.required) {
                QJsonObject without = object;
                without.remove(field);
                const QByteArray json = wrap(QJsonDocument(without).toJson(QJsonDocument::Compact));
                QCOMPARE(refusal(json), QStringLiteral("step 0: %1 needs %2").arg(op, field));
            }
        }
    }

    void invalidFilesAreRefusedWithTheirReason_data()
    {
        QTest::addColumn<QByteArray>("json");
        QTest::addColumn<QString>("reason");
        // The brief's list.
        QTest::newRow("schema 2") << QByteArray(R"({"schema": 2, "name": "t", "steps": []})")
                                  << "schema must be 1";
        QTest::newRow("no op") << wrap(R"({"timeout_s": 5})") << "step 0: no op";
        QTest::newRow("unknown op")
            << wrap(R"({"op": "dance"})") << R"(step 0: unknown op "dance")";
        QTest::newRow("open without doc")
            << wrap(R"({"op": "open", "expect": "ready"})") << "step 0: open needs doc";
        QTest::newRow("zoom to 10 %")
            << wrap(R"({"op": "zoom", "to_percent": 10, "duration_ms": 500})")
            << "step 0: to_percent must be 25..400";
        QTest::newRow("export as jpeg") << wrap(
            R"({"op": "export", "docs": ["6aa9d614-35db-463e-9241-19f8f5acc27a"], "format": "jpeg", "dest": "d", "dpi": 300})")
                                        << R"(step 0: unknown export format "jpeg")";
        QTest::newRow("negative timeout")
            << wrap(R"({"op": "close", "timeout_s": -1})") << "step 0: timeout_s must be 1..86400";
        QTest::newRow("measure P99")
            << wrap(R"({"op": "close", "measure": "P99"})") << R"(step 0: unknown measure "P99")";
        QTest::newRow("doc not a UUID")
            << wrap(R"({"op": "open", "doc": "not-a-uuid", "expect": "ready"})")
            << "step 0: doc is not a UUID";
        // And the rest of the rules.
        QTest::newRow("upper-case doc") << wrap(
            R"({"op": "open", "doc": "6AA9D614-35DB-463E-9241-19F8F5ACC27A", "expect": "ready"})")
                                        << "step 0: doc is not a UUID";
        QTest::newRow("export doc not a UUID")
            << wrap(R"({"op": "export", "docs": ["x"], "format": "pdf", "dest": "d", "dpi": 300})")
            << "step 0: docs[0] is not a UUID";
        QTest::newRow("export of nothing")
            << wrap(R"({"op": "export", "docs": [], "format": "pdf", "dest": "d", "dpi": 300})")
            << "step 0: docs must hold 1..10000 document ids";
        QTest::newRow("later step") << wrap(R"({"op": "close"}, {"op": "close"}, {"op": "fly"})")
                                    << R"(step 2: unknown op "fly")";
        QTest::newRow("unknown field")
            << wrap(R"({"op": "close", "timeout": 5})") << R"(step 0: unknown field "timeout")";
        QTest::newRow("wrong type")
            << wrap(R"({"op": "page_turns", "count": "10", "interval_ms": 700})")
            << "step 0: count must be an integer";
        QTest::newRow("fraction") << wrap(
            R"({"op": "page_turns", "count": 1.5, "interval_ms": 700})")
                                  << "step 0: count must be an integer";
        QTest::newRow("op not a string") << wrap(R"({"op": 3})") << "step 0: op must be a string";
        QTest::newRow("step not an object") << wrap(R"(7)") << "step 0: not an object";
        QTest::newRow("no turns") << wrap(R"({"op": "page_turns", "count": 0, "interval_ms": 700})")
                                  << "step 0: count must be 1..10000";
        QTest::newRow("jump by 0")
            << wrap(R"({"op": "jump", "by": 0})") << "step 0: by must be -100000..100000 and not 0";
        QTest::newRow("jump too far") << wrap(R"({"op": "jump", "by": 100001})")
                                      << "step 0: by must be -100000..100000 and not 0";
        QTest::newRow("no pixels") << wrap(R"({"op": "fling", "pixels": 0, "duration_ms": 500})")
                                   << "step 0: pixels must be 1..10000000";
        QTest::newRow("short gesture")
            << wrap(R"({"op": "fling", "pixels": 10, "duration_ms": 49})")
            << "step 0: duration_ms must be 50..60000";
        QTest::newRow("long idle")
            << wrap(R"({"op": "idle", "seconds": 3601})") << "step 0: seconds must be 0..3600";
        QTest::newRow("low dpi") << wrap(
            R"({"op": "export_first", "format": "png", "dest": "d", "dpi": 71})")
                                 << "step 0: dpi must be 72..1200";
        QTest::newRow("export kind") << wrap(
            R"({"op": "export_first", "format": "png", "dest": "d", "dpi": 72, "kind": "folder"})")
                                     << R"(step 0: unknown kind "folder")";
        QTest::newRow("open expect") << wrap(
            R"({"op": "open", "doc": "6aa9d614-35db-463e-9241-19f8f5acc27a", "expect": "done"})")
                                     << R"(step 0: unknown expect "done")";
        QTest::newRow("server kind")
            << wrap(R"({"op": "pair", "kind": "official", "server_env": "A", "code_env": "B"})")
            << R"(step 0: unknown server kind "official")";
        QTest::newRow("env name") << wrap(
            R"({"op": "pair", "kind": "rmfakecloud", "server_env": "A B", "code_env": "B"})")
                                  << "step 0: server_env must name an environment variable";
        QTest::newRow("report_account") << wrap(
            R"({"op": "pair", "kind": "rmfakecloud", "server_env": "A", "code_env": "B", "report_account": 1})")
                                        << "step 0: report_account must be true or false";
        QTest::newRow("empty label") << wrap(R"({"op": "sample_proc", "label": ""})")
                                     << "step 0: label must be 1..64 characters";
        QTest::newRow("empty find") << wrap(R"({"op": "find", "text": "", "page_only": true})")
                                    << "step 0: text must be 1..1000 characters";
        QTest::newRow("measure P0")
            << wrap(R"({"op": "close", "measure": "P0"})") << R"(step 0: unknown measure "P0")";
        QTest::newRow("measure P7a")
            << wrap(R"({"op": "close", "measure": "P7a"})") << R"(step 0: unknown measure "P7a")";
        QTest::newRow("seed too large") << wrap(
            R"({"op": "seam_library", "seed": 1e17, "notebooks": 1, "pdfs": 0, "epubs": 0, "folders": 0})")
                                        << "step 0: seed must be 0..9007199254740992";
        QTest::newRow("not JSON") << QByteArray("{") << "not JSON";
        QTest::newRow("not an object") << QByteArray("[]") << "not a JSON object";
        QTest::newRow("no name") << QByteArray(R"({"schema": 1, "steps": []})")
                                 << "name must be a string";
        QTest::newRow("no steps") << QByteArray(R"({"schema": 1, "name": "t"})")
                                  << "steps must be an array";
        QTest::newRow("unknown key")
            << QByteArray(R"({"schema": 1, "name": "t", "steps": [], "extra": 1})")
            << R"(unknown key "extra")";
    }
    void invalidFilesAreRefusedWithTheirReason()
    {
        QFETCH(QByteArray, json);
        QFETCH(QString, reason);
        const QString got = refusal(json);
        if (reason == QLatin1String("not JSON")) {
            QVERIFY2(got.startsWith(QLatin1String("not JSON: ")), qPrintable(got));
        } else {
            QCOMPARE(got, reason);
        }
    }

    void theSizeOfAFileIsBoundedBeforeItIsRead()
    {
        QByteArray steps;
        for (qsizetype i = 0; i <= kMaxSteps; ++i) {
            steps += i == 0 ? QByteArray(R"({"op":"close"})") : QByteArray(R"(,{"op":"close"})");
        }
        QCOMPARE(refusal(wrap(steps)), QStringLiteral("more than 10000 steps"));
        QByteArray big = wrap(R"({"op":"close"})");
        big.append(QByteArray(kMaxFileBytes, ' '));
        QCOMPARE(refusal(big), QStringLiteral("larger than 1048576 bytes"));
    }

    void anEmptyMeasureIsNoneAndTheTimeoutDefaultsTo30s()
    {
        QString error;
        const std::optional<ScenarioFile> parsed = parseScenario(
            wrap(
                R"({"op": "close", "measure": ""}, {"op": "close", "timeout_s": 10, "measure": "P22"})"),
            &error);
        QVERIFY2(parsed.has_value(), qPrintable(error));
        QCOMPARE(parsed->steps.at(0).measure, QString());
        QCOMPARE(parsed->steps.at(0).timeoutMs, 30000);
        QCOMPARE(parsed->steps.at(1).measure, QStringLiteral("P22"));
        QCOMPARE(parsed->steps.at(1).timeoutMs, 10000);
        QCOMPARE(parsed->steps.at(1).op, Op::Close);
    }

    void stepBudgetsCoverWhatTheOpRunsFor()
    {
        QString error;
        const std::optional<ScenarioFile> parsed
            = parseScenario(wrap(R"({"op": "idle", "seconds": 300},)"
                                 R"({"op": "page_turns", "count": 10, "interval_ms": 700},)"
                                 R"({"op": "fling", "pixels": 100, "duration_ms": 40000},)"
                                 R"({"op": "wait_sharp", "timeout_s": 10})"),
                &error);
        QVERIFY2(parsed.has_value(), qPrintable(error));
        QVERIFY(stepBudgetMs(parsed->steps.at(0)) >= 300000);
        QVERIFY(stepBudgetMs(parsed->steps.at(1)) >= 10 * 2 * 700);
        QVERIFY(stepBudgetMs(parsed->steps.at(2)) >= 40000 + 2000);
        QCOMPARE(stepBudgetMs(parsed->steps.at(3)), 10000);
    }

    // --- /proc samples

    void statFieldsAreCountedAfterTheLastParenthesis()
    {
        const StatTimes t = parseStat("1234 (we (i) rd) S 1 2 3 4 5 6 7 8 9 10 42 43 16 17\n");
        QCOMPARE(t.utime, qint64(42));
        QCOMPARE(t.stime, qint64(43));
        const StatTimes none = parseStat("1234 (short) S 1 2");
        QCOMPARE(none.utime, qint64(-1));
        QCOMPARE(none.stime, qint64(-1));
        QCOMPARE(parseStat("no parenthesis").utime, qint64(-1));
    }

    void statusLinesAreMatchedWhole()
    {
        const QByteArray status = "Name:\tpaperline\nVmHWM:\t    2048 kB\nVmRSS:\t1024 kB\n"
                                  "nonvoluntary_ctxt_switches:\t3\nvoluntary_ctxt_switches:\t7\n";
        QCOMPARE(statusValue(status, "VmRSS"), qint64(1024));
        QCOMPARE(statusValue(status, "VmHWM"), qint64(2048));
        QCOMPARE(statusValue(status, "voluntary_ctxt_switches"), qint64(7));
        QCOMPARE(statusValue(status, "nonvoluntary_ctxt_switches"), qint64(3));
        QCOMPARE(statusValue(status, "VmSwap"), qint64(-1));
        QCOMPARE(statusValue(status, "Name"), qint64(-1));
    }

    void aLiveSampleHasTheResultShape()
    {
        const QJsonObject s = sampleProc(QStringLiteral("live"), 123);
        QCOMPARE(s.value("label").toString(), QStringLiteral("live"));
        QCOMPARE(s.value("t").toInteger(), qint64(123));
        QVERIFY(s.value("rss_kib").toInteger() > 0);
        QVERIFY(s.value("hwm_kib").toInteger() >= s.value("rss_kib").toInteger());
        QVERIFY(s.value("utime").toInteger() >= 0);
        QVERIFY(s.value("stime").toInteger() >= 0);
        QVERIFY(s.value("clk_tck").toInteger() > 0);
        const QJsonArray threads = s.value("threads").toArray();
        QVERIFY(threads.size() >= 2); // this thread and the core's
        QFile comm(QStringLiteral("/proc/self/comm"));
        QVERIFY(comm.open(QIODevice::ReadOnly));
        // Thread-id order: the main thread (its id is the process id) comes first.
        QCOMPARE(threads.at(0).toObject().value("name").toString(),
            QString::fromUtf8(comm.readAll().trimmed()));
        // Each thread carries its id (F2d: P22c counts wakeups per thread, not per name, by the
        // controller's ruling): the main thread's is the process id, the rest ascend.
        QCOMPARE(threads.at(0).toObject().value("tid").toInteger(),
            qint64(QCoreApplication::applicationPid()));
        qint64 previous = 0;
        for (qsizetype i = 0; i < threads.size(); ++i) {
            const QJsonObject t = threads.at(i).toObject();
            QVERIFY(t.value("voluntary").toInteger() >= 0);
            QVERIFY(t.value("involuntary").toInteger() >= 0);
            QCOMPARE(t.keys().size(), 4); // involuntary, name, tid, voluntary
            if (i > 0) {
                QVERIFY2(t.value("tid").toInteger() > previous,
                    "thread ids ascend after the main thread");
                previous = t.value("tid").toInteger();
            }
        }
        QCOMPARE(s.keys().size(), 8);
    }

    // --- input synthesis

    void aFlingSendsOneEventPerFrameAndEndsAfterThatFramesMarks()
    {
        Stage stage(Probe::Mode::Scroll, 61);
        const quint64 began = paperline::bridge::perf_now_ns();
        std::unique_ptr<Gesture> gesture(Gesture::fling(&stage.window, 600, 80));
        gesture->setParent(nullptr);
        QSignalSpy done(gesture.get(), &Gesture::done);
        QCOMPARE(gesture->inputUsed(), QStringLiteral("wheel"));
        // Every frame carries a deferred mark, as the canvas queues viewport_sharp during a sync.
        // Every frame is emitted from another thread, as the threaded render loop does (review M2).
        int frames = 0;
        while (stage.probe.sumY() < 600 && frames < 1000) {
            PerfMarks::markAtNextSwap(&stage.window, PerfMarks::ViewportSharp, 5000 + frames);
            stage.frameFromRenderThread();
            ++frames;
            QTest::qWait(8);
        }
        QCOMPARE(stage.probe.sumY(), qint64(600));
        // No frame, no step: waiting sends nothing and ends nothing.
        const qsizetype sent = stage.probe.seen().size();
        QTest::qWait(150);
        QCOMPARE(stage.probe.seen().size(), sent);
        QVERIFY(done.isEmpty());
        const auto endBefore = paperline::bridge::perf_last(PerfMarks::GestureEnd);
        QVERIFY(!endBefore.seen || endBefore.t_ns < began);
        // The next frame sends ScrollEnd and marks gesture_end.
        PerfMarks::markAtNextSwap(&stage.window, PerfMarks::ViewportSharp, 5000 + frames);
        stage.frameFromRenderThread();
        const int last = frames;
        QCOMPARE(done.size(), 1);
        QCOMPARE(done.at(0).at(0).toBool(), true);
        QCOMPARE(gesture->eventsSent(), int(stage.probe.seen().size()));

        // ScrollBegin and ScrollEnd carry no delta; one event per frame, from the first frame on.
        const QList<Probe::Seen> &seen = stage.probe.seen();
        QVERIFY(seen.size() >= 3);
        QCOMPARE(seen.first().phase, Qt::ScrollBegin);
        QCOMPARE(seen.first().pixel, QPoint());
        QCOMPARE(seen.first().frame, 0);
        QCOMPARE(seen.last().phase, Qt::ScrollEnd);
        QCOMPARE(seen.last().pixel, QPoint());
        QCOMPARE(seen.last().frame, last);
        for (qsizetype i = 1; i + 1 < seen.size(); ++i) {
            QCOMPARE(seen.at(i).type, QEvent::Wheel);
            QCOMPARE(seen.at(i).phase, Qt::ScrollUpdate);
            QVERIFY(seen.at(i).pixel.y() < 0); // downwards
            QCOMPARE(seen.at(i).pixel.x(), 0);
            QVERIFY(seen.at(i).frame > seen.at(i - 1).frame);
        }
        // Input only ever on the GUI thread: the step runs from the queued frameSwapped connection,
        // never inside the render thread's emit.
        for (const Probe::Seen &s : seen) {
            QCOMPARE(s.thread, QCoreApplication::instance()->thread());
        }

        // The marks file (QStringList::indexOf takes whole-string matches): gesture_begin after the
        // first frame's marks, gesture_end after the last frame's (the frame whose step sent
        // ScrollEnd), the P8 ordering rule.
        QVERIFY(paperline::bridge::perf_flush(2000));
        const QStringList marks = marksIn(m_marks);
        const qsizetype end
            = marks.lastIndexOf(QRegularExpression(QStringLiteral("gesture_end:-?\\d+")));
        const qsizetype begin
            = marks.lastIndexOf(QRegularExpression(QStringLiteral("gesture_begin:-?\\d+")));
        const qsizetype firstSharp = marks.indexOf(QStringLiteral("viewport_sharp:5000"));
        const qsizetype lastSharp
            = marks.indexOf(QStringLiteral("viewport_sharp:") + QString::number(5000 + last));
        const QByteArray seenMarks
            = marks.mid(std::max<qsizetype>(0, marks.size() - 80)).join(u' ').toUtf8();
        QVERIFY2(firstSharp >= 0, seenMarks.constData());
        QVERIFY2(lastSharp >= 0, seenMarks.constData());
        QVERIFY2(begin >= 0, seenMarks.constData());
        QVERIFY2(end >= 0, seenMarks.constData());
        QVERIFY2(firstSharp < begin, qPrintable(marks.join(u' ')));
        QVERIFY2(lastSharp < end, qPrintable(marks.join(u' ')));
        QVERIFY(begin < end);
    }

    void aFlingThatMovesNothingIsNotReached()
    {
        Stage stage(Probe::Mode::Ignore, 62);
        std::unique_ptr<Gesture> gesture(Gesture::fling(&stage.window, 300, 60));
        gesture->setParent(nullptr);
        QSignalSpy done(gesture.get(), &Gesture::done);
        for (int i = 0; i < 1000 && done.isEmpty(); ++i) {
            stage.frame();
            QTest::qWait(8);
        }
        QCOMPARE(done.size(), 1);
        QCOMPARE(done.at(0).at(0).toBool(), false);
        QCOMPARE(stage.probe.seen().last().phase, Qt::ScrollEnd);
    }

    void aPinchZoomsToItsTarget()
    {
        Stage stage(Probe::Mode::Pinch, 63);
        paperline::bridge::perf_mark(PerfMarks::Viewport, 1000);
        std::unique_ptr<Gesture> gesture(Gesture::zoom(&stage.window, 2000, 200));
        gesture->setParent(nullptr);
        QSignalSpy done(gesture.get(), &Gesture::done);
        for (int i = 0; i < 2000 && done.isEmpty(); ++i) {
            stage.frame();
            QTest::qWait(5);
        }
        QCOMPARE(done.size(), 1);
        QCOMPARE(done.at(0).at(0).toBool(), true);
        QCOMPARE(gesture->inputUsed(), QStringLiteral("pinch"));
        QVERIFY2(std::abs(stage.probe.scale() - 2.0) <= 0.04,
            qPrintable(QString::number(stage.probe.scale())));
        const QList<Probe::Seen> &seen = stage.probe.seen();
        QCOMPARE(seen.first().gesture, Qt::BeginNativeGesture);
        QCOMPARE(seen.last().gesture, Qt::EndNativeGesture);
        for (qsizetype i = 1; i + 1 < seen.size(); ++i) {
            QCOMPARE(seen.at(i).type, QEvent::NativeGesture);
            QCOMPARE(seen.at(i).gesture, Qt::ZoomNativeGesture);
            QVERIFY(seen.at(i).value > 0.0 && seen.at(i).value <= 0.08);
            QVERIFY(seen.at(i).frame > seen.at(i - 1).frame);
        }
        QCOMPARE(paperline::bridge::perf_last(PerfMarks::GestureEnd).seen, true);
    }

    void ctrlWheelTakesOverWhenThePinchNeverArrives()
    {
        Stage stage(Probe::Mode::CtrlWheel, 64);
        paperline::bridge::perf_mark(PerfMarks::Viewport, 1000);
        std::unique_ptr<Gesture> gesture(Gesture::zoom(&stage.window, 250, 300));
        gesture->setParent(nullptr);
        QSignalSpy done(gesture.get(), &Gesture::done);
        for (int i = 0; i < 2000 && done.isEmpty(); ++i) {
            stage.frame();
            QTest::qWait(5);
        }
        QCOMPARE(done.size(), 1);
        QCOMPARE(done.at(0).at(0).toBool(), true);
        QCOMPARE(gesture->inputUsed(), QStringLiteral("ctrl-wheel"));
        QVERIFY2(std::abs(stage.probe.scale() - 0.25) <= 0.005,
            qPrintable(QString::number(stage.probe.scale())));
        const QList<Probe::Seen> &seen = stage.probe.seen();
        // Begin, five zoom events that moved nothing, End; then Ctrl+wheel, a notch at most.
        QCOMPARE(seen.at(0).gesture, Qt::BeginNativeGesture);
        for (int i = 1; i <= 5; ++i) {
            QCOMPARE(seen.at(i).gesture, Qt::ZoomNativeGesture);
        }
        QCOMPARE(seen.at(6).gesture, Qt::EndNativeGesture);
        QVERIFY(seen.size() > 7);
        for (qsizetype i = 7; i < seen.size(); ++i) {
            QCOMPARE(seen.at(i).type, QEvent::Wheel);
            QVERIFY(seen.at(i).modifiers & Qt::ControlModifier);
            QVERIFY(seen.at(i).angle.y() < 0 && seen.at(i).angle.y() >= -120);
        }
    }

    void aZoomThatCannotArriveEndsAfterItsDurationAndTwoSeconds()
    {
        Stage stage(Probe::Mode::Ignore, 65);
        paperline::bridge::perf_mark(PerfMarks::Viewport, 1000);
        QElapsedTimer clock;
        clock.start();
        std::unique_ptr<Gesture> gesture(Gesture::zoom(&stage.window, 4000, 50));
        gesture->setParent(nullptr);
        QSignalSpy done(gesture.get(), &Gesture::done);
        while (done.isEmpty() && clock.elapsed() < 10000) {
            stage.frame();
            QTest::qWait(10);
        }
        QCOMPARE(done.size(), 1);
        QCOMPARE(done.at(0).at(0).toBool(), false);
        QVERIFY(clock.elapsed() >= 2050);
        QVERIFY(clock.elapsed() < 6000);
    }

    // --- the runner

    void aFailedStepEndsTheRunAndNamesIt()
    {
        int exit = -1;
        QJsonObject r;
        QVERIFY(run(
            QByteArrayLiteral(
                R"({"schema": 1, "name": "unit", "steps": [)"
                R"({"op": "seam_library", "seed": 7, "notebooks": 2, "pdfs": 1, "epubs": 0, "folders": 0},)"
                R"({"op": "wait_rows", "min": 3, "timeout_s": 20, "measure": "P1"},)"
                R"({"op": "sample_proc", "label": "unit"},)"
                R"({"op": "idle", "seconds": 0.05},)"
                R"({"op": "find", "text": "x", "page_only": false},)"
                R"({"op": "sample_proc", "label": "never"}]})"),
            &exit, &r));
        QCOMPARE(exit, 3);
        QCOMPARE(r.value("schema").toInt(), 1);
        QCOMPARE(r.value("name").toString(), QStringLiteral("unit"));
        QCOMPARE(r.value("ok").toBool(true), false);
        QCOMPARE(r.value("failed_step").toInt(-1), 4);
        QCOMPARE(r.value("error").toString(), QStringLiteral("find: no open document"));
        const QJsonArray steps = r.value("steps").toArray();
        QCOMPARE(steps.size(), 5);
        qint64 previous = 0;
        for (int i = 0; i < 5; ++i) {
            const QJsonObject s = steps.at(i).toObject();
            QCOMPARE(s.value("index").toInt(-1), i);
            QCOMPARE(s.value("ok").toBool(), i < 4);
            QVERIFY(s.value("t_begin").toInteger() >= previous);
            QVERIFY(s.value("t_end").toInteger() >= s.value("t_begin").toInteger());
            previous = s.value("t_end").toInteger();
        }
        QCOMPARE(steps.at(1).toObject().value("op").toString(), QStringLiteral("wait_rows"));
        QCOMPARE(steps.at(1).toObject().value("measure").toString(), QStringLiteral("P1"));
        QCOMPARE(steps.at(0).toObject().value("measure").toString(), QString());
        const QJsonArray proc = r.value("proc").toArray();
        QCOMPARE(proc.size(), 1);
        QCOMPARE(proc.at(0).toObject().value("label").toString(), QStringLiteral("unit"));
        QVERIFY(!proc.at(0).toObject().value("threads").toArray().isEmpty());
        const QString device = r.value("device_id").toString();
        QVERIFY2(!QUuid::fromString(device).isNull(), qPrintable(device));
        // No pair step asked for the dev-account check, so no account (review M7).
        QVERIFY(!r.contains("account"));
        const QJsonObject transport = r.value("transport").toObject();
        for (const char *key : {"get", "post_token", "ws_upgrade", "other"}) {
            QVERIFY2(transport.contains(QLatin1String(key)), key);
            QCOMPARE(transport.value(QLatin1String(key)).toInteger(-1), qint64(0));
        }
        QVERIFY(r.value("screen").toObject().contains("refresh_mhz"));
        QVERIFY(r.value("screen").toObject().contains("dpr"));
        QVERIFY(r.value("rhi").toObject().value("api").isString());
        QVERIFY(r.value("rhi").toObject().value("device_type").isString());
        QCOMPARE(r.value("zoom_input").toString(QStringLiteral("x")), QString());
        // The step marks: one per step that ran, the failed one last.
        const auto step = paperline::bridge::perf_last(PerfMarks::Step);
        QVERIFY(step.seen);
        QCOMPARE(step.arg, qint64(4));
    }

    void quitEndsTheRunAndTheStepsAfterItNeverRun()
    {
        int exit = -1;
        QJsonObject r;
        QVERIFY(run(wrap(R"({"op": "sample_proc", "label": "a"}, {"op": "quit"},)"
                         R"({"op": "sample_proc", "label": "b"})"),
            &exit, &r));
        QCOMPARE(exit, 0);
        QCOMPARE(r.value("ok").toBool(false), true);
        QVERIFY(r.value("failed_step").isNull());
        QCOMPARE(r.value("error").toString(QStringLiteral("x")), QString());
        QCOMPARE(r.value("steps").toArray().size(), 2);
        QCOMPARE(r.value("proc").toArray().size(), 1);
    }

    void theEndOfTheListWritesTheResultToo()
    {
        int exit = -1;
        QJsonObject r;
        QVERIFY(run(wrap(R"({"op": "idle", "seconds": 0})"), &exit, &r));
        QCOMPARE(exit, 0);
        QCOMPARE(r.value("ok").toBool(false), true);
        QCOMPARE(r.value("steps").toArray().size(), 1);
    }

    void aWaitThatTimesOutSaysWhatItSaw()
    {
        int exit = -1;
        QJsonObject r;
        QVERIFY(run(wrap(R"({"op": "wait_rows", "min": 100000, "timeout_s": 1})"), &exit, &r));
        QCOMPARE(exit, 3);
        QCOMPARE(r.value("failed_step").toInt(-1), 0);
        const QString error = r.value("error").toString();
        QVERIFY2(error.startsWith(QLatin1String("wait_rows: timeout (rows ")), qPrintable(error));
    }

    void anAbortedRunWritesItsResultAndExits3()
    {
        QString error;
        std::optional<ScenarioFile> scenario = parseScenario(
            wrap(R"({"op": "sample_proc", "label": "a"}, {"op": "idle", "seconds": 30},)"
                 R"({"op": "quit"})"),
            &error);
        QVERIFY2(scenario.has_value(), qPrintable(error));
        QTemporaryDir out;
        QQuickWindow library;
        ScenarioRunner runner(
            *std::move(scenario), out.path(), TestCore::current()->instances(), &library);
        QSignalSpy finished(&runner, &ScenarioRunner::finished);
        const quint64 began = paperline::bridge::perf_now_ns();
        runner.start();
        // Into the idle step (its step mark).
        QTRY_VERIFY_WITH_TIMEOUT(paperline::bridge::perf_last(PerfMarks::Step).t_ns > began
                && paperline::bridge::perf_last(PerfMarks::Step).arg == 1,
            10000);
        QVERIFY(!runner.isOver());
        QVERIFY(finished.isEmpty());
        runner.abort(QStringLiteral("scenario: the app quit before the scenario ended"));
        QVERIFY(runner.isOver());
        QCOMPARE(finished.size(), 1);
        QCOMPARE(finished.at(0).at(0).toInt(), 3);
        runner.abort(QStringLiteral("again"));
        QCOMPARE(finished.size(), 1);
        QFile file(out.filePath(QStringLiteral("result.json")));
        QVERIFY(file.open(QIODevice::ReadOnly));
        const QJsonObject r = QJsonDocument::fromJson(file.readAll()).object();
        QCOMPARE(r.value("ok").toBool(true), false);
        QCOMPARE(r.value("failed_step").toInt(-1), 1);
        QCOMPARE(r.value("error").toString(),
            QStringLiteral("scenario: the app quit before the scenario ended"));
        const QJsonArray steps = r.value("steps").toArray();
        QCOMPARE(steps.size(), 2);
        QCOMPARE(steps.at(0).toObject().value("ok").toBool(), true);
        QCOMPARE(steps.at(1).toObject().value("op").toString(), QStringLiteral("idle"));
        QCOMPARE(steps.at(1).toObject().value("ok").toBool(true), false);
    }

    // --- abort edges (G93, F2c re-review N1)

    void anAbortBetweenTheLastStepAndTheEndFinishesTheRun()
    {
        // The app quits after the last step passed and before the end of the list, which that
        // step queued, finishes the run. Every step passed: the run ends as that end ends it (ok,
        // exit 0, which main.cpp now returns), and failed_step never names a step past the list.
        QString error;
        std::optional<ScenarioFile> scenario
            = parseScenario(wrap(R"({"op": "sample_proc", "label": "last"})"), &error);
        QVERIFY2(scenario.has_value(), qPrintable(error));
        QTemporaryDir out;
        QQuickWindow library;
        ScenarioRunner runner(
            *std::move(scenario), out.path(), TestCore::current()->instances(), &library);
        QSignalSpy finished(&runner, &ScenarioRunner::finished);
        runner.start(); // step 0 runs on the next turn and queues the end behind it
        // Queued after step 0's turn and before the end it queues (posted calls run in order).
        QMetaObject::invokeMethod(
            &runner,
            [&runner] {
                runner.abort(QStringLiteral("scenario: the app quit before the scenario ended"));
            },
            Qt::QueuedConnection);
        QVERIFY(finished.wait(10000) || !finished.isEmpty());
        QCOMPARE(finished.size(), 1);
        QFile file(out.filePath(QStringLiteral("result.json")));
        QVERIFY(file.open(QIODevice::ReadOnly));
        const QJsonObject r = QJsonDocument::fromJson(file.readAll()).object();
        const QJsonArray steps = r.value("steps").toArray();
        QCOMPARE(steps.size(), 1); // the abort came after the last step
        QCOMPARE(steps.at(0).toObject().value("ok").toBool(), true);
        QVERIFY2(r.value("failed_step").isNull(),
            qPrintable(QString::number(r.value("failed_step").toInt(-1))));
        QCOMPARE(r.value("ok").toBool(false), true);
        QCOMPARE(r.value("error").toString(QStringLiteral("x")), QString());
        QCOMPARE(finished.at(0).at(0).toInt(), 0);
    }

    void theRhiIsKnownAfterTheLibraryWindowIsGone()
    {
        // As in main.cpp, the runner exists before the library window draws; the window then goes
        // before result.json is written. The device read once its scene graph came up is what
        // result.json says, never "unknown" for want of the window.
        auto library = std::make_unique<QQuickWindow>();
        library->resize(64, 64);
        QString error;
        std::optional<ScenarioFile> scenario
            = parseScenario(wrap(R"({"op": "idle", "seconds": 60})"), &error);
        QVERIFY2(scenario.has_value(), qPrintable(error));
        QTemporaryDir out;
        ScenarioRunner runner(
            *std::move(scenario), out.path(), TestCore::current()->instances(), library.get());
        QSignalSpy finished(&runner, &ScenarioRunner::finished);
        runner.start();
        QSignalSpy swapped(library.get(), &QQuickWindow::frameSwapped);
        library->show();
        if (!QTest::qWaitForWindowExposed(library.get())
            || !(swapped.wait(10000) || !swapped.isEmpty())) {
            QSKIP("no frame on this platform: runs under scripts/test-gpu.sh");
        }
        // What a run writes while the window is there.
        int exit = -1;
        QJsonObject alive;
        QVERIFY(run(wrap(R"({"op": "idle", "seconds": 0})"), &exit, &alive, library.get()));
        const QJsonObject rhi = alive.value("rhi").toObject();
        if (rhi.value("device_type").toString() == QLatin1String("unknown")) {
            QSKIP("no graphics device on this platform: runs under scripts/test-gpu.sh");
        }
        library.reset(); // the window goes
        QVERIFY(!runner.isOver());
        runner.abort(QStringLiteral("scenario: the app quit before the scenario ended"));
        QCOMPARE(finished.size(), 1);
        QFile file(out.filePath(QStringLiteral("result.json")));
        QVERIFY(file.open(QIODevice::ReadOnly));
        const QJsonObject r = QJsonDocument::fromJson(file.readAll()).object();
        QCOMPARE(r.value("rhi").toObject(), rhi);
    }

    // --- the dev-account check (review M7)

    void theAccountIsWrittenOnlyForTheDevAccountCheck()
    {
        qunsetenv("PL_F2C_UNSET_SERVER");
        const QByteArray asked
            = wrap(R"({"op": "pair", "kind": "rmfakecloud", "server_env": "PL_F2C_UNSET_SERVER",)"
                   R"( "code_env": "PL_F2C_UNSET_CODE", "report_account": true})");
        const QByteArray notAsked
            = wrap(R"({"op": "pair", "kind": "rmfakecloud", "server_env": "PL_F2C_UNSET_SERVER",)"
                   R"( "code_env": "PL_F2C_UNSET_CODE", "report_account": false})");
        QString error;
        QVERIFY(reportsAccount(*parseScenario(asked, &error)));
        QVERIFY(!reportsAccount(*parseScenario(notAsked, &error)));
        QVERIFY(!reportsAccount(*parseScenario(QByteArray(kPrepare), &error)));
        int exit = -1;
        QJsonObject r;
        QVERIFY(run(asked, &exit, &r));
        QCOMPARE(exit, 3);
        QCOMPARE(
            r.value("error").toString(), QStringLiteral("pair: PL_F2C_UNSET_SERVER is not set"));
        QVERIFY(r.contains("account"));
        QCOMPARE(r.value("account").toString(QStringLiteral("x")), QString()); // never paired
        QVERIFY(run(notAsked, &exit, &r));
        QCOMPARE(exit, 3);
        QVERIFY(!r.contains("account"));
    }

    // --- wait_sharp (review I1), on synthetic marks

    void afterAZoomOnlyASharpFrameAfterGestureEndCounts()
    {
        const quint64 end = 10'000 * kMs; // the zoom's gesture_end
        // The last pinch frame drew the kept level sharp just before gesture_end; then nothing for
        // a minute (the settle's new epoch still loading the new level's tiles).
        const MarkTime viewport{true, end - 20 * kMs};
        const MarkTime sharp{true, end - 10 * kMs};
        for (const quint64 now : {end + 1, end + 1200 * kMs, end + 5000 * kMs, end + 60000 * kMs}) {
            QVERIFY2(!sharpVerdict(SharpAfter::Zoom, end, sharp, viewport, {}, now),
                qPrintable(QString::number(now - end)));
        }
        // The settle's epoch draws its sharp frame: that one counts.
        const MarkTime settled{true, end + 700 * kMs};
        QCOMPARE(sharpVerdict(SharpAfter::Zoom, end, settled, viewport, {}, end + 701 * kMs),
            std::optional<QString>(QString()));
    }

    void afterAFlingAViewAlreadySharpCountsOnceQuietAfterTheSettle()
    {
        const quint64 end = 10'000 * kMs; // the fling's gesture_end
        const MarkTime viewport{true, end - 20 * kMs};
        const MarkTime sharp{true, end - 10 * kMs};
        const std::optional<QString> before(QStringLiteral("sharp before the step"));
        // The settle (200 ms after gesture_end) and a quiet second after it.
        QVERIFY(!sharpVerdict(SharpAfter::Fling, end, sharp, viewport, {}, end + 1199 * kMs));
        QCOMPARE(
            sharpVerdict(SharpAfter::Fling, end, sharp, viewport, {}, end + 1200 * kMs), before);
        // A sharp frame after gesture_end counts at once, as after a zoom.
        QCOMPARE(sharpVerdict(SharpAfter::Fling, end, MarkTime{true, end + 300 * kMs}, viewport, {},
                     end + 301 * kMs),
            std::optional<QString>(QString()));
        // A view that changed after its last sharp frame never counts by the quiet rule.
        const MarkTime moved{true, end - 5 * kMs};
        QVERIFY(!sharpVerdict(SharpAfter::Fling, end, sharp, moved, {}, end + 60000 * kMs));
        // A mark after the settle starts the quiet second again.
        const MarkTime lateAny{true, end + 900 * kMs};
        QVERIFY(!sharpVerdict(SharpAfter::Fling, end, sharp, viewport, lateAny, end + 1899 * kMs));
        QCOMPARE(sharpVerdict(SharpAfter::Fling, end, sharp, viewport, lateAny, end + 1900 * kMs),
            before);
        // No sharp frame at all: pending.
        QVERIFY(!sharpVerdict(SharpAfter::Fling, end, {}, viewport, {}, end + 60000 * kMs));
    }

    void otherwiseOnlyANewerSharpFrameCounts()
    {
        const quint64 since = 10'000 * kMs; // the step's start, or the open step's
        const MarkTime viewport{true, since - 20 * kMs};
        const MarkTime older{true, since - 10 * kMs};
        for (const SharpAfter after : {SharpAfter::Other, SharpAfter::Open}) {
            QVERIFY(!sharpVerdict(after, since, older, viewport, {}, since + 60000 * kMs));
            QCOMPARE(sharpVerdict(after, since, MarkTime{true, since + 1}, viewport, {}, since + 2),
                std::optional<QString>(QString()));
        }
    }

    // --- page_turns, jump and plain wait_sharp (G93, F2c re-review N2)

    void onlyASharpFrameOfTheTargetPageCounts()
    {
        const quint64 marked = 10'000 * kMs; // the page_turn mark, right before goToPage(5)
        // Page 4, shown before, swaps a late sharp frame just after the mark (a deferred mark takes
        // its swap's time): not the turn's.
        const MarkTime late{true, marked + 3 * kMs, 4};
        QVERIFY(!sharpFrameOf(late, marked, 5));
        const MarkTime target{true, marked + 40 * kMs, 5};
        QVERIFY(sharpFrameOf(target, marked, 5));
        QVERIFY(!sharpFrameOf(MarkTime{true, marked - 1, 5}, marked, 5)); // before the mark
        QVERIFY(!sharpFrameOf(MarkTime{false, marked + 40 * kMs, 5}, marked, 5)); // never seen
        // Plain wait_sharp: a sharp frame of the document's current page, as sharpVerdict's page.
        const MarkTime viewport{true, marked - 20 * kMs, 4};
        QCOMPARE(sharpVerdict(SharpAfter::Other, marked, late, viewport, {}, marked + 60000 * kMs,
                     qint64(5)),
            std::optional<QString>());
        QCOMPARE(sharpVerdict(
                     SharpAfter::Other, marked, target, viewport, {}, marked + 41 * kMs, qint64(5)),
            std::optional<QString>(QString()));
        // Without a page (after open, a zoom or a fling) a sharp frame of any page counts.
        QCOMPARE(sharpVerdict(SharpAfter::Open, marked, late, viewport, {}, marked + 4 * kMs),
            std::optional<QString>(QString()));
    }

    // --- find after an earlier search (G93, F2c re-review N3)

    void anEarlierSearchCannotPassTheNextFind()
    {
        // The earlier search ended with 5 hits, and its last view is still queued when the next
        // find reads its baseline: that view is applied first, so it is the baseline and never the
        // new search's evidence.
        FindSession session;
        session.count = 3;
        session.send(5, 1, QString());
        std::optional<FindProgress> before = findBaseline(&session);
        QVERIFY(before.has_value());
        QCOMPARE(before->countBefore, 5);
        QCOMPARE(before->indexBefore, 1);
        QCoreApplication::processEvents(); // whatever else is queued: nothing of the new search
        FindProgress progress = *before;
        progress.count = session.count;
        progress.index = session.index;
        QCOMPARE(findVerdict(progress), std::optional<QString>()); // no evidence yet
        // An earlier search still scanning is waited out (no baseline, so no call yet); once its
        // scan ended, its result is the baseline.
        session.send(5, 1, QStringLiteral("scanning 2 of 9"));
        QVERIFY(!findBaseline(&session).has_value());
        session.send(6, 1, QString());
        before = findBaseline(&session);
        QVERIFY(before.has_value());
        QCOMPARE(before->countBefore, 6);
        QCOMPARE(before->count, 6);
        QVERIFY(!findBaseline(nullptr).has_value());
    }

    // --- find (review I2)

    void findIsDoneOnAScanThatShowedAndEnded()
    {
        FindProgress p;
        p.scanSeen = true;
        p.scanning = true;
        p.count = 5;
        QVERIFY(!findVerdict(p)); // still scanning
        p.scanning = false;
        QCOMPARE(findVerdict(p), std::optional<QString>(QStringLiteral("hits 5")));
        // A scan that found what the search before found counts too.
        FindProgress same;
        same.scanSeen = true;
        same.countBefore = 3;
        same.count = 3;
        QCOMPARE(findVerdict(same), std::optional<QString>(QStringLiteral("hits 3")));
    }

    void findIsDoneOnChangedCountsWithoutAScan()
    {
        FindProgress count;
        count.count = 4;
        QCOMPARE(findVerdict(count), std::optional<QString>(QStringLiteral("hits 4")));
        FindProgress index;
        index.countBefore = 3;
        index.count = 3;
        index.indexBefore = 2;
        QCOMPARE(findVerdict(index), std::optional<QString>(QStringLiteral("hits 3")));
    }

    void findWithoutEvidenceWaitsTwoSecondsAndSaysSo()
    {
        QCOMPARE(kFindNoEvidenceMs, qint64(2000)); // the session's FIND_RESEND_EVERY
        FindProgress p;
        p.countBefore = 2;
        p.count = 2;
        p.indexBefore = 1;
        p.index = 1;
        for (const qint64 ms : {0, 500, 1999}) {
            p.elapsedMs = ms;
            QVERIFY2(!findVerdict(p), qPrintable(QString::number(ms)));
        }
        p.elapsedMs = 2000;
        QCOMPARE(findVerdict(p), std::optional<QString>(QStringLiteral("hits 2, no scan seen")));
    }

    // --- invoke (review M4)

    void invokeCallsTheOverloadWithTheArgumentsTypes()
    {
        Callee callee;
        QCOMPARE(invoke(&callee, "take", 7), QString());
        QCOMPARE(callee.last, QStringLiteral("int 7"));
        QCOMPARE(invoke(&callee, "take", QStringLiteral("x")), QString());
        QCOMPARE(callee.last, QStringLiteral("text x"));
        QCOMPARE(invoke(&callee, "start", QStringList{QStringLiteral("a"), QStringLiteral("b")},
                     QVariantList(), true),
            QString());
        QCOMPARE(callee.last, QStringLiteral("start 2 0 keep"));
        QCOMPARE(invoke(&callee, "poke"), QString());
        QCOMPARE(callee.last, QStringLiteral("poke"));
    }

    void invokeSaysWhyItCalledNothing()
    {
        Callee callee;
        QCOMPARE(
            invoke(&callee, "take", true), QStringLiteral("Callee.take takes other arguments"));
        QCOMPARE(invoke(&callee, "take"), QStringLiteral("Callee.take takes other arguments"));
        QCOMPARE(invoke(&callee, "start", QStringList(), QVariantList(), 1),
            QStringLiteral("Callee.start takes other arguments"));
        QCOMPARE(invoke(&callee, "gone"), QStringLiteral("Callee.gone is missing"));
        QCOMPARE(invoke(&callee, "rang"), QStringLiteral("Callee.rang is missing")); // a signal
        QCOMPARE(invoke(static_cast<QObject *>(nullptr), "take", 1),
            QStringLiteral("no object for take"));
        QVERIFY(callee.last.isEmpty());
    }

    // --- the app on a held data root (review M3)

    void aScenarioRunOnAHeldDataRootExits2_data()
    {
        QTest::addColumn<bool>("answer");
        QTest::newRow("the other instance answers") << true;
        QTest::newRow("the other instance is silent") << false;
    }
    void aScenarioRunOnAHeldDataRootExits2()
    {
        QFETCH(bool, answer);
        QVERIFY(m_runtime.isValid());
        qputenv("XDG_RUNTIME_DIR", QFile::encodeName(m_runtime.path()));
        QTemporaryDir root;
        QTemporaryDir work;
        paperline::SingleInstance held(paperline::SingleInstance::socketPath(root.path()));
        QVERIFY(held.listen());
        const QString scenario = work.filePath(QStringLiteral("held.json"));
        {
            QFile file(scenario);
            QVERIFY(file.open(QIODevice::WriteOnly));
            QVERIFY(file.write(wrap(R"({"op": "quit"})")) > 0);
        }
        const QString out = work.filePath(QStringLiteral("out"));
        QProcessEnvironment env = QProcessEnvironment::systemEnvironment();
        env.insert(QStringLiteral("QT_QPA_PLATFORM"), QStringLiteral("offscreen"));
        env.insert(QStringLiteral("QT_FORCE_STDERR_LOGGING"), QStringLiteral("1"));
        env.insert(QStringLiteral("XDG_RUNTIME_DIR"), m_runtime.path());
        env.insert(QStringLiteral("XDG_CACHE_HOME"), work.filePath(QStringLiteral("cache")));
        env.remove(QStringLiteral("PAPERLINE_PERF_MARKS")); // this test's own marks file
        QProcess app;
        app.setProcessEnvironment(env);
        app.setProcessChannelMode(QProcess::MergedChannels);
        app.start(QStringLiteral(PAPERLINE_APP_BINARY),
            {QStringLiteral("--data-root"), root.path(), QStringLiteral("--scenario"), scenario,
                QStringLiteral("--scenario-out"), out});
        bool ended = false;
        if (answer) {
            // This event loop serves `held`, so the launch's probe is answered.
            QSignalSpy finished(&app, &QProcess::finished);
            ended = finished.wait(30000) || !finished.isEmpty();
        } else {
            ended = app.waitForFinished(30000); // nothing serves `held`
        }
        if (!ended) {
            app.kill();
            app.waitForFinished(5000);
        }
        const QByteArray output = app.readAll();
        QVERIFY2(ended, output.constData()); // it never waits on the "already running" notice
        QCOMPARE(app.exitStatus(), QProcess::NormalExit);
        QVERIFY2(app.exitCode() == 2, output.constData());
        QVERIFY2(output.contains("paperline: scenario: another instance holds this data root"),
            output.constData());
        QVERIFY(!QFile::exists(out + QStringLiteral("/result.json")));
    }

    // --- the app quits mid-scenario (G93, F2c re-review N4: main.cpp's abort path)

    void anAppClosedMidScenarioWritesItsResultAndExits3()
    {
#ifndef PAPERLINE_HAVE_XCB
        QSKIP("built without libxcb or its headers (xcb/xcb.h not found at configure): "
              "this test closes the app's window through X");
#else
        if (qEnvironmentVariable("PAPERLINE_UNDER_XVFB") != QLatin1String("1")) {
            QSKIP("closes the app's window through X: runs under scripts/test-gpu.sh");
        }
        const XClient x;
        QVERIFY2(x.ok(), "no X display");
        QVERIFY(m_runtime.isValid());
        QTemporaryDir root;
        QTemporaryDir work;
        // Closed in its first step, whenever the window shows: before step 0 or during it.
        const QString scenario = work.filePath(QStringLiteral("quit-midway.json"));
        {
            QFile file(scenario);
            QVERIFY(file.open(QIODevice::WriteOnly));
            QVERIFY(file.write(wrap(R"({"op": "idle", "seconds": 60}, {"op": "quit"})")) > 0);
        }
        const QString out = work.filePath(QStringLiteral("out"));
        QVERIFY(QDir().mkpath(out));
        QProcessEnvironment env = QProcessEnvironment::systemEnvironment();
        env.insert(QStringLiteral("QT_QPA_PLATFORM"), QStringLiteral("xcb"));
        env.insert(QStringLiteral("QT_FORCE_STDERR_LOGGING"), QStringLiteral("1"));
        env.insert(QStringLiteral("XDG_RUNTIME_DIR"), m_runtime.path());
        env.insert(QStringLiteral("XDG_CACHE_HOME"), work.filePath(QStringLiteral("cache")));
        env.remove(QStringLiteral("PAPERLINE_PERF_MARKS")); // the run's own: <out>/marks.jsonl
        QProcess app;
        app.setProcessEnvironment(env);
        app.setProcessChannelMode(QProcess::MergedChannels);
        app.start(QStringLiteral(PAPERLINE_APP_BINARY),
            {QStringLiteral("--data-root"), root.path(), QStringLiteral("--scenario"), scenario,
                QStringLiteral("--scenario-out"), out});
        QVERIFY(app.waitForStarted(10000));
        // Its library window, once mapped, closed as a window manager closes it for the user.
        QList<xcb_window_t> windows;
        QTRY_VERIFY_WITH_TIMEOUT(!(windows = x.windowsOf(app.processId())).isEmpty()
                || app.state() == QProcess::NotRunning,
            60000);
        if (windows.isEmpty()) {
            app.kill();
            app.waitForFinished(5000);
        }
        QVERIFY2(!windows.isEmpty(), app.readAll().constData());
        for (const xcb_window_t window : std::as_const(windows)) {
            x.close(window);
        }
        const bool ended = app.waitForFinished(60000);
        if (!ended) {
            app.kill();
            app.waitForFinished(5000);
        }
        const QByteArray output = app.readAll();
        QVERIFY2(ended, output.constData());
        QCOMPARE(app.exitStatus(), QProcess::NormalExit);
        QVERIFY2(app.exitCode() == 3, output.constData());
        QFile file(out + QStringLiteral("/result.json"));
        QVERIFY2(file.open(QIODevice::ReadOnly), output.constData());
        const QJsonObject r = QJsonDocument::fromJson(file.readAll()).object();
        QCOMPARE(r.value("ok").toBool(true), false);
        QCOMPARE(r.value("failed_step").toInt(-1), 0);
        QCOMPARE(r.value("error").toString(),
            QStringLiteral("scenario: the app quit before the scenario ended"));
        const QJsonArray steps = r.value("steps").toArray();
        QVERIFY(steps.size() <= 1); // idle, failed, if it had begun; never quit
        for (const auto &step : steps) {
            QCOMPARE(step.toObject().value("op").toString(), QStringLiteral("idle"));
            QCOMPARE(step.toObject().value("ok").toBool(true), false);
        }
        QVERIFY(QFile::exists(out + QStringLiteral("/marks.jsonl"))); // flushed after exec()
#endif
    }
};

PAPERLINE_TEST_MAIN(TstScenarioFile)
#include "tst_scenariofile.moc"
