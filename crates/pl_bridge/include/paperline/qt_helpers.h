// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once

#include <QtCore/QDateTime>
#include <QtCore/QLocale>
#include <QtCore/QString>
#include <QtCore/QtGlobal>

#include <cstdint>

namespace paperline {
// The Qt library the process runs with (About, SET-05).
inline QString qt_runtime_version()
{
    return QString::fromLatin1(qVersion());
}
// A local wall-clock time in the user's short format ("seen 14:03"), from ms since the epoch.
inline QString format_local_time(std::int64_t ms)
{
    return QLocale().toString(QDateTime::fromMSecsSinceEpoch(ms).time(), QLocale::ShortFormat);
}
} // namespace paperline
