// SPDX-License-Identifier: AGPL-3.0-or-later
// The scenario driver's `/proc` samples (Task F2c; test-seams builds only): CPU time, resident
// memory and every thread's context switches of this process, for P20-P22. Thread names are the
// program's own (pl-perf, tokio and rayon workers, Qt's threads), never data.
#pragma once

#include <QtCore/QByteArray>
#include <QtCore/QJsonObject>
#include <QtCore/QString>
#include <QtCore/QtTypes>

namespace paperline::scenario {

// One `proc` entry of result.json: {"label", "t" (tNs), "rss_kib", "hwm_kib", "utime", "stime"
// (clock ticks), "clk_tck", "threads": [{"name", "voluntary", "involuntary"}, ...], the main
// thread first, then by thread id}, read from /proc/self/stat, /proc/self/status and every
// /proc/self/task/<tid>/{comm,status} (at most 4096 threads). A value that cannot be read is -1 (a
// thread that exited while it was read is left out).
QJsonObject sampleProc(const QString &label, quint64 tNs);

// The parts of /proc/self/stat a sample keeps: fields 14 (utime) and 15 (stime), counted after the
// last ')' (field 2, the command name, may hold spaces and parentheses); -1 when absent.
struct StatTimes
{
    qint64 utime = -1;
    qint64 stime = -1;
};
StatTimes parseStat(const QByteArray &stat);

// The number of a "<key>:<spaces><number>[ kB]" line of a /proc status file; -1 when absent.
qint64 statusValue(const QByteArray &status, const QByteArray &key);

} // namespace paperline::scenario
