// SPDX-License-Identifier: AGPL-3.0-or-later
// The scenario driver (Task F2c; test-seams builds only): runs a ScenarioFile against the real
// bridge objects, through their QML-visible names (contract C7: QObject::property and
// invoke(), scenario/invoke.h), with input synthesised into the real windows, and writes
// <outDir>/result.json.
//
// - Steps run strictly in order on the GUI thread, each on its own event-loop turn. Before each
//   step: mark `step` (arg = index), t_begin = perf_now_ns(); success records t_end.
// - A wait polls its condition every 5 ms with one QTimer that runs only while a wait is pending;
//   `idle` arms one single-shot timer and nothing else (the driver causes no wakeups while idle);
//   gestures finish on their own signal.
// - A failed step writes ok false, failed_step and error "<op>: <reason>" and ends the run
//   (exit 3); the remaining steps do not run. A watchdog ends the run with
//   "scenario: overall timeout" after the sum of the steps' budgets (stepBudgetMs) plus 60 s
//   (open_all extends it once it knows how many documents it opens).
// - The current document is the one the last `open` opened; close, page_turns, jump, fling, zoom,
//   find and wait_sharp act on it (they fail with "no open document" when there is none).
// - A bridge method that is missing or takes other arguments fails the step with invoke()'s reason
//   ("DocumentSession.find is missing").
// - Where the op table leaves a race, the rule is closed here: `open` fails at once on a settled
//   state other than the one expected; `wait_sharp` and `find` decide as sharpVerdict and
//   findVerdict below say; page_turns, jump and plain wait_sharp take only a sharp frame of their
//   page (sharpFrameOf); `find` calls the session only once findBaseline has a baseline; the
//   tablet backup only takes an answer that changed after the password's check.
// - `quit`, or the end of the list, writes result.json (device id, transport counts, screen, rhi,
//   zoom input, steps, samples, and `account` only when a `pair` step asks for it), flushes the
//   marks (2 s) and emits finished(0). An abort or the watchdog between the last step and the end
//   of the list ends the run the same way (every step passed). The rhi is read once the library
//   window's scene graph exists, so a window that closed or went still has its device written.
// - result.json holds counts and states only: never a document name, an address, a path or a
//   secret.
#pragma once

#include <QtCore/QJsonArray>
#include <QtCore/QMetaObject>
#include <QtCore/QObject>
#include <QtCore/QPointer>
#include <QtCore/QString>
#include <QtCore/QStringList>
#include <QtCore/QTimer>
#include <QtCore/QtTypes>

#include <cstdint>
#include <functional>
#include <optional>
#include <utility>

#include "scenario/scenariofile.h"

class BridgeInstances;
class QQuickWindow;

namespace paperline::scenario {

class Gesture;

// --- wait_sharp (F2c review I1)

// The step `wait_sharp` follows, which sets what counts as its sharp frame.
enum class SharpAfter : std::uint8_t {
    Other, // a sharp frame newer than the wait_sharp step's start
    Open, // a sharp frame newer than the open step's start (it may land before `open` sees ready)
    Zoom, // a sharp frame newer than the zoom's gesture_end (P8's own definition): its settle
          // changes the tile level, so a new epoch draws one
    Fling, // the same, or the view sharp and quiet (below): its settle keeps the level, so a view
           // already sharp at gesture_end starts no new epoch and draws no newer sharp frame
};

// One performance mark's latest occurrence, as perf_last reports it.
struct MarkTime
{
    bool seen = false;
    quint64 tNs = 0;
    qint64 arg = 0; // viewport_sharp's: the page shown, 0-based like currentPage (F2a, CA104)
};

// A viewport_sharp of `page` newer than `sinceNs` (G93, F2c re-review N2): page_turns and jump
// take their target's, so a late sharp frame of the page shown before (a deferred mark takes its
// swap's time, which can come just after goToPage) never ends a turn.
bool sharpFrameOf(MarkTime sharp, quint64 sinceNs, qint64 page);

// After a fling, the canvas ends its gesture 100 ms after the last wheel event (CanvasInput's
// wheel-end timer) and settles 100 ms later (PageCanvas::kSettleMs): marks before then may still
// change the view.
inline constexpr quint64 kFlingSettleNs = 200'000'000;
// After a fling, a sharp view counts once no viewport, viewport_any or viewport_sharp mark came for
// this long after the settle.
inline constexpr quint64 kSharpQuietNs = 1'000'000'000;

// One poll of `wait_sharp`: std::nullopt while pending, else the step's detail ("" for a sharp
// frame newer than `sinceNs`; "sharp before the step" for the fling's quiet rule: the last
// viewport_sharp is newer than the last viewport mark, and no viewport, viewport_any or
// viewport_sharp mark came for kSharpQuietNs after max(gesture_end + kFlingSettleNs, the last
// mark)). `sinceNs` is the step's start (Other), the open step's start (Open) or gesture_end
// (Zoom, Fling). With `page` (Other: the document's currentPage), only a sharp frame of that page
// counts (sharpFrameOf).
std::optional<QString> sharpVerdict(SharpAfter after, quint64 sinceNs, MarkTime sharp,
    MarkTime viewport, MarkTime viewportAny, quint64 nowNs,
    std::optional<qint64> page = std::nullopt);

// --- find (F2c review I2)

// A running `find` step as the polls saw it. The search runs on the session's job queue, after
// every job submitted before it, so findScanning, findCount and findIndex may still show the
// previous search right after the call.
struct FindProgress
{
    bool scanSeen = false; // findScanning was not "" at some point since the call
    bool scanning = false; // findScanning is not "" now
    int countBefore = 0; // findCount and findIndex right before the call
    int indexBefore = 0;
    int count = 0; // and now
    int index = 0;
    qint64 elapsedMs = 0; // since the call
};

// No evidence of the search for this long passes the step as "no scan seen" (the session's
// FIND_RESEND_EVERY, session.rs: by then a search the pool dropped has been sent again).
inline constexpr qint64 kFindNoEvidenceMs = 2000;

// One poll of `find`: std::nullopt while pending, else the step's detail. Done on positive evidence
// only, once no scan shows: a scan that showed and ended, or findCount or findIndex changed
// ("hits <count>"); without either, after kFindNoEvidenceMs ("hits <count>, no scan seen").
std::optional<QString> findVerdict(const FindProgress &progress);

// A `find` step's baseline, read right before it calls DocumentSession.find (G93, F2c re-review
// N3): the session's view as of now, with every view its workers already sent applied first (the
// session applies them on a queued call to itself, drain_gui), so an earlier search's late result
// is in the baseline rather than taken for the new search's. One case remains: an earlier
// inline-scanned search whose job is still queued or unpublished (see the definition).
// std::nullopt while a scan still shows (an earlier search is running: ask again), or without a
// session. The progress has countBefore and indexBefore (and count and index) set.
std::optional<FindProgress> findBaseline(QObject *session);

class ScenarioRunner : public QObject
{
    Q_OBJECT
public:
    ScenarioRunner(ScenarioFile scenario, QString outDir, BridgeInstances *bridge,
        QQuickWindow *libraryWindow, QObject *parent = nullptr);
    ~ScenarioRunner() override;
    ScenarioRunner(const ScenarioRunner &) = delete;
    ScenarioRunner &operator=(const ScenarioRunner &) = delete;

    void start(); // queued: runs step 0 on the next event-loop turn
    // True once result.json was written (or could not be) and finished() emitted.
    bool isOver() const;
    // Ends a run that is still going as failed, with `error` as it is: the step running (or the one
    // about to run) is the failed one; writes result.json and emits finished(3). Between the last
    // step and the end of the list, every step passed: the run ends as that end ends it
    // (finished(0)). main.cpp calls it when the app quit before the scenario ended (its window
    // closed, Quit).
    void abort(const QString &error);

signals:
    void finished(int exitCode); // 0 all steps ok, 3 a step failed

private slots:
    // ExportController.finished and DeviceController.backupFinished, connected by name.
    void exportFinished(bool ok, const QString &message);
    void backupFinished(bool verified, const QString &path);
    // DocumentSession.findScanningChanged of the document a `find` step searches.
    void findScanningChanged();

private:
    // What a wait's condition says on one poll.
    struct Poll
    {
        enum class State : std::uint8_t { Pending, Ok, Failed };
        State state = State::Pending;
        QString text; // the detail on Ok, the reason on Failed
        static Poll pending()
        {
            return {};
        }
        static Poll ok(QString detail = {})
        {
            return {State::Ok, std::move(detail)};
        }
        static Poll failed(QString reason)
        {
            return {State::Failed, std::move(reason)};
        }
    };
    using Condition = std::function<Poll()>;

    void runStep(qsizetype index);
    void beginStep(const Step &step);
    // Ends the current step: succeeded (with its detail), failed ("<op>: <reason>"), or the run
    // failed with `error` as it is (the watchdog).
    void succeed(const QString &detail = {});
    void fail(const QString &reason);
    void failRun(const QString &error);
    // Polls `condition` every 5 ms until it is no longer pending; the step fails with
    // "timeout (<timeoutText()>)" after timeoutMs.
    void wait(Condition condition, qint64 timeoutMs, std::function<QString()> timeoutText = {});
    void poll();
    void stopWaiting();
    void finishRun();
    bool writeResult() const;
    // Reads the library window's graphics API and device class into m_rhiApi and m_rhiDevice once
    // its scene graph exists (a device, or the software renderer); later calls do nothing.
    void readRhi();
    // Fails the step with "no open document" and returns false when there is no current document.
    bool needDocument();

    // The ops that take more than one line.
    void beginPair(const Step &step);
    void beginWaitMirror(const Step &step);
    void beginOpen(
        const QString &doc, const QString &expect, const QString &password, qint64 timeoutMs);
    void beginOpenAll(const Step &step);
    void beginClose(qint64 timeoutMs);
    void beginPageTurns(const Step &step);
    void beginJump(const Step &step);
    void beginGesture(const Step &step);
    void beginExport(const QStringList &docs, const Step &step);
    void beginExportFirst(const Step &step);
    void beginTabletBackup(const Step &step);
    void beginFind(const Step &step);
    void beginWaitSharp(const Step &step);

    QObject *sessionOf(const QString &doc) const;
    QQuickWindow *windowOf(const QString &doc) const;
    // The library model's rows: their count, a role's value ("docId", "kind"), the row of a
    // document (-1 when it is not in the model).
    int rowCount() const;
    QString rowValue(int row, const QByteArray &role) const;
    int rowOf(const QString &doc) const;

    ScenarioFile m_scenario;
    QString m_outDir;
    QObject *m_sync = nullptr;
    QObject *m_pairing = nullptr;
    QObject *m_settings = nullptr;
    QObject *m_library = nullptr;
    QObject *m_device = nullptr;
    QObject *m_exporter = nullptr;
    QPointer<QQuickWindow> m_libraryWindow;
    QString m_rhiApi = QStringLiteral("unknown"); // result.json's rhi, as readRhi read it
    QString m_rhiDevice = QStringLiteral("unknown");
    bool m_rhiRead = false;
    bool m_exportConnected = false;
    bool m_backupConnected = false;

    qsizetype m_index = -1;
    bool m_stepOpen = false; // a step began and has not ended
    qsizetype m_failedStep = -1;
    quint64 m_serial = 0; // counts steps; a late callback of an earlier step sees another value
    bool m_over = false;
    bool m_ok = true;
    QString m_error;
    QJsonArray m_steps;
    QJsonArray m_proc;
    QString m_zoomInput;
    quint64 m_stepBegin = 0;
    quint64 m_openBegin = 0; // the start of the last `open` step (wait_sharp after it)
    quint64 m_gestureEnd = 0; // the last fling's or zoom's gesture_end (wait_sharp after it)

    QString m_current; // the current document (the last `open`)

    QTimer m_poll;
    QTimer m_deadline;
    QTimer m_idle;
    QTimer m_watchdog;
    Condition m_condition;
    std::function<QString()> m_timeoutText;
    QPointer<Gesture> m_gesture;

    // Signals the current step waits for.
    bool m_exportDone = false;
    bool m_exportOk = false;
    QString m_exportMessage;
    bool m_backupDone = false;
    bool m_backupOk = false;
    // The session a `find` step searches, and its findScanningChanged connection.
    QPointer<QObject> m_findSession;
    QMetaObject::Connection m_findWatch;
    bool m_findScanSeen = false;
};

} // namespace paperline::scenario
