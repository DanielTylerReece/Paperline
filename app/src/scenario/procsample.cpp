// SPDX-License-Identifier: AGPL-3.0-or-later
#include "scenario/procsample.h"

#include <QtCore/QDir>
#include <QtCore/QFile>
#include <QtCore/QJsonArray>
#include <QtCore/QList>
#include <QtCore/QStringList>

#include <unistd.h>

#include <algorithm>
#include <limits>

namespace paperline::scenario {
namespace {

// The most read of one /proc file (they report size 0, so the read is bounded instead), and the
// most threads listed.
constexpr qint64 kMaxProcFile = qint64{64} * 1024;
constexpr qsizetype kMaxThreads = 4096;

QByteArray readProc(const QString &path)
{
    QFile file(path);
    if (!file.open(QIODevice::ReadOnly)) {
        return {};
    }
    return file.read(kMaxProcFile);
}

} // namespace

StatTimes parseStat(const QByteArray &stat)
{
    StatTimes times;
    const qsizetype close = stat.lastIndexOf(')');
    if (close < 0) {
        return times;
    }
    // After the command name: field 3 (the state) first, so field n is fields[n - 3].
    const QList<QByteArray> fields = stat.mid(close + 1).simplified().split(' ');
    if (fields.size() < 13) {
        return times;
    }
    bool utimeOk = false;
    bool stimeOk = false;
    const qint64 utime = fields.at(14 - 3).toLongLong(&utimeOk);
    const qint64 stime = fields.at(15 - 3).toLongLong(&stimeOk);
    if (utimeOk && stimeOk) {
        times.utime = utime;
        times.stime = stime;
    }
    return times;
}

qint64 statusValue(const QByteArray &status, const QByteArray &key)
{
    const QByteArray prefix = key + ':';
    const QList<QByteArray> lines = status.split('\n');
    for (const QByteArray &line : lines) {
        if (!line.startsWith(prefix)) {
            continue;
        }
        const QList<QByteArray> words = line.mid(prefix.size()).simplified().split(' ');
        bool ok = false;
        const qint64 value = words.value(0).toLongLong(&ok);
        return ok ? value : -1;
    }
    return -1;
}

QJsonObject sampleProc(const QString &label, quint64 tNs)
{
    QJsonObject sample;
    sample.insert(QStringLiteral("label"), label);
    sample.insert(QStringLiteral("t"),
        static_cast<qint64>(std::min<quint64>(tNs, std::numeric_limits<qint64>::max())));
    const StatTimes times = parseStat(readProc(QStringLiteral("/proc/self/stat")));
    sample.insert(QStringLiteral("utime"), times.utime);
    sample.insert(QStringLiteral("stime"), times.stime);
    const QByteArray status = readProc(QStringLiteral("/proc/self/status"));
    sample.insert(QStringLiteral("rss_kib"), statusValue(status, "VmRSS"));
    sample.insert(QStringLiteral("hwm_kib"), statusValue(status, "VmHWM"));
    sample.insert(QStringLiteral("clk_tck"), static_cast<qint64>(sysconf(_SC_CLK_TCK)));

    // The main thread (its id is the process id) first, then by thread id.
    const qint64 mainTid = getpid();
    QList<qint64> tids;
    const QStringList entries
        = QDir(QStringLiteral("/proc/self/task")).entryList(QDir::Dirs | QDir::NoDotAndDotDot);
    for (const QString &entry : entries) {
        bool ok = false;
        const qint64 tid = entry.toLongLong(&ok);
        if (ok) {
            tids.append(tid);
        }
    }
    std::sort(tids.begin(), tids.end(), [mainTid](qint64 a, qint64 b) {
        return (a == mainTid) != (b == mainTid) ? a == mainTid : a < b;
    });
    if (tids.size() > kMaxThreads) {
        tids.resize(kMaxThreads);
    }
    QJsonArray threads;
    for (const qint64 tid : std::as_const(tids)) {
        const QString dir = QStringLiteral("/proc/self/task/") + QString::number(tid);
        const QByteArray comm = readProc(dir + QStringLiteral("/comm")).trimmed();
        const QByteArray threadStatus = readProc(dir + QStringLiteral("/status"));
        if (comm.isEmpty() || threadStatus.isEmpty()) {
            continue; // the thread exited while it was read
        }
        QJsonObject thread;
        thread.insert(QStringLiteral("name"), QString::fromUtf8(comm));
        thread.insert(QStringLiteral("tid"), tid);
        thread.insert(
            QStringLiteral("voluntary"), statusValue(threadStatus, "voluntary_ctxt_switches"));
        thread.insert(
            QStringLiteral("involuntary"), statusValue(threadStatus, "nonvoluntary_ctxt_switches"));
        threads.append(thread);
    }
    sample.insert(QStringLiteral("threads"), threads);
    return sample;
}

} // namespace paperline::scenario
