// SPDX-License-Identifier: AGPL-3.0-or-later
// The scenario file of `paperline --scenario <file>` (Task F2c; test-seams builds only), schema 1:
// {"schema": 1, "name": "<text>", "steps": [<step>, ...]}. A step is an object with "op", the
// fields of its op, an optional "measure" (P1..P22, or "" for none: perf-report's label) and an
// optional "timeout_s" (1..86400, default 30). Every field is checked here, so a scenario that
// parses runs without a format error: unknown keys, unknown ops, missing required fields, wrong
// types and values out of range make the file invalid. Bounded before anything is allocated per
// step: at most kMaxFileBytes of JSON and kMaxSteps steps.
#pragma once

#include <QtCore/QByteArray>
#include <QtCore/QJsonObject>
#include <QtCore/QList>
#include <QtCore/QString>
#include <QtCore/QtTypes>

#include <optional>

namespace paperline::scenario {

enum class Op {
    Pair,
    WaitMirror,
    WaitFirstFrame,
    WaitThumbs,
    WaitRows,
    SeamLibrary,
    Open,
    OpenAll,
    WaitSharp,
    PageTurns,
    Jump,
    Fling,
    Zoom,
    Close,
    Export,
    ExportFirst,
    TabletBackup,
    Find,
    SampleProc,
    Idle,
    Minimise,
    Restore,
    Unpair,
    Quit
};

struct Step
{
    Op op = Op::Quit;
    QString opName;
    QString measure; // "" or P1..P22
    int timeoutMs = 30000; // timeout_s * 1000, default 30000
    QJsonObject fields; // the step object as written
};

struct ScenarioFile
{
    QString name;
    QList<Step> steps;
};

// The largest scenario file read, and the most steps one may hold.
inline constexpr qsizetype kMaxFileBytes = 1 << 20;
inline constexpr qsizetype kMaxSteps = 10000;

// Parses and validates; on failure returns std::nullopt and sets *error to "step <i>: <reason>" or
// "<reason>". The reasons name keys, ops and limits; they repeat a value of the file only for an
// unknown key, field, op, measure or choice (cut at 40 characters), never an id, a path, an
// address, a password or a text.
std::optional<ScenarioFile> parseScenario(const QByteArray &json, QString *error);

// The op's name as a scenario writes it ("wait_first_frame").
const char *opName(Op op);

// The longest the step may take before the run counts it as hung, for the run's watchdog: its
// timeout, or what its op runs for (idle, page turns, gestures) when that is longer.
qint64 stepBudgetMs(const Step &step);

// True when a `pair` step asks for the dev-account check ("report_account": true, F4): only then
// does result.json carry `account`.
bool reportsAccount(const ScenarioFile &scenario);

} // namespace paperline::scenario
