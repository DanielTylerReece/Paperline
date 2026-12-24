// SPDX-License-Identifier: AGPL-3.0-or-later
// The scenario driver (Task F2c; test-seams builds only): runs a ScenarioFile against the real
// bridge objects, through their QML-visible names (contract C7: QObject::property and
// QMetaObject::invokeMethod), with input synthesised into the real windows, and writes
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
// - Where the op table leaves a race, the rule is closed here: `open` fails at once on a settled
//   state other than the one expected; `wait_sharp` right after `open` counts sharp frames from the
//   open's start, and a view that was sharp before the step and stays unchanged for 1 s counts
//   ("sharp before the step"); `find` waits for its page scan to show and end, or 500 ms without
//   one; the tablet backup only takes an answer that changed after the password's check.
// - `quit`, or the end of the list, writes result.json (device id, account, transport counts,
//   screen, rhi, zoom input, steps, samples), flushes the marks (2 s) and emits finished(0).
// - result.json holds counts and states only: never a document name, an address, a path or a
//   secret.
#pragma once

#include <QtCore/QJsonArray>
#include <QtCore/QObject>
#include <QtCore/QPointer>
#include <QtCore/QString>
#include <QtCore/QStringList>
#include <QtCore/QTimer>
#include <QtCore/QtTypes>

#include <cstdint>
#include <functional>
#include <utility>

#include "scenario/scenariofile.h"

class BridgeInstances;
class QQuickWindow;

namespace paperline::scenario {

class Gesture;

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

signals:
    void finished(int exitCode); // 0 all steps ok, 3 a step failed

private slots:
    // ExportController.finished and DeviceController.backupFinished, connected by name.
    void exportFinished(bool ok, const QString &message);
    void backupFinished(bool verified, const QString &path);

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
};

} // namespace paperline::scenario
