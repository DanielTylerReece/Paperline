// SPDX-License-Identifier: AGPL-3.0-or-later
#include "portaltheme.h"

#include <QtCore/QByteArrayList>
#include <QtCore/QCoreApplication>
#include <QtCore/QString>
#include <QtCore/QtEnvironmentVariables>
#include <QtCore/QtLogging>
#include <QtDBus/QDBusConnection>
#include <QtDBus/QDBusMessage>
#include <QtDBus/QDBusVariant>
#include <QtGui/private/qguiapplication_p.h>
#include <QtGui/qpa/qplatformtheme.h>

#include <cstring>

namespace paperline {

namespace {

// Whether a Qt platform list ("name[:option...][;name...]", from QT_QPA_PLATFORM or -platform)
// names a platform that is not a desktop session in any entry. Qt splits it so, skips empty parts
// and lowercases the name (init_platform).
bool namesNonDesktopPlatform(const QByteArray &platforms)
{
    const QList<QByteArray> entries = platforms.split(';');
    for (const QByteArray &entry : entries) {
        const QList<QByteArray> parts = entry.split(':');
        for (const QByteArray &part : parts) {
            if (part.isEmpty()) {
                continue;
            }
            const QByteArray name = part.toLower();
            if (name == "offscreen" || name == "minimal") {
                return true;
            }
            break; // the rest are the plugin's options
        }
    }
    return false;
}

// Qt's xdgdesktopportal theme plugin answers to these keys (QXdgDesktopPortalTheme::isXdgPlugin).
bool isPortalTheme(const QString &name)
{
    for (const char *key : {"xdgdesktopportal", "flatpak", "snap"}) {
        if (name.compare(QLatin1String(key), Qt::CaseInsensitive) == 0) {
            return true;
        }
    }
    return false;
}

// How long the FileChooser has to answer the guard. The theme has already waited for the portal
// while the QGuiApplication was constructed (its Settings.ReadAll call blocks), so a running portal
// answers at once (G54 review M1).
constexpr qint64 kFileChooserTimeoutMs = 1000;

// The theme's own call for the FileChooser's version has Qt D-Bus's default timeout, 25 s
// (libdbus's; QDBusConnection::asyncCall: "generally, 25 seconds"). An answer to the guard within
// 24 s of the moment before the theme's call proves that call was answered too, a second before it
// gave up.
constexpr qint64 kThemeAnswerWindowMs = 24000;

// Whether the session bus has the XDG desktop portal's FileChooser: its version property answers,
// as it does for the theme (Properties.Get org.freedesktop.portal.FileChooser version), within 1 s
// and before `deadline`.
bool fileChooserAnswersBefore(const QDeadlineTimer &deadline)
{
    const qint64 left = deadline.remainingTime();
    if (left == 0) {
        return false;
    }
    QDBusConnection bus = QDBusConnection::sessionBus();
    if (!bus.isConnected()) {
        return false;
    }
    QDBusMessage get
        = QDBusMessage::createMethodCall(QStringLiteral("org.freedesktop.portal.Desktop"),
            QStringLiteral("/org/freedesktop/portal/desktop"),
            QStringLiteral("org.freedesktop.DBus.Properties"), QStringLiteral("Get"));
    get << QStringLiteral("org.freedesktop.portal.FileChooser") << QStringLiteral("version");
    // remainingTime() is -1 for a deadline that never expires.
    const qint64 timeout = left < 0 ? kFileChooserTimeoutMs : qMin(left, kFileChooserTimeoutMs);
    const QDBusMessage reply = bus.call(get, QDBus::Block, static_cast<int>(timeout));
    return !deadline.hasExpired() && reply.type() == QDBusMessage::ReplyMessage
        && !reply.arguments().isEmpty()
        && qvariant_cast<QDBusVariant>(reply.arguments().constFirst()).variant().toUInt() > 0;
}

} // namespace

std::optional<QByteArray> processEnvironment(const char *name)
{
    if (!qEnvironmentVariableIsSet(name)) {
        return std::nullopt;
    }
    return qgetenv(name);
}

bool wantsPortalTheme(const EnvLookup &env, int argc, const char *const *argv)
{
    if (env("QT_QPA_PLATFORMTHEME").has_value()) {
        return false;
    }
    QByteArray platforms = env("QT_QPA_PLATFORM").value_or(QByteArray());
    // As QGuiApplicationPrivate::createPlatformIntegration reads them: from argv[1], "--x" as "-x",
    // and -platform takes the next argument, which overrides QT_QPA_PLATFORM.
    for (int i = 1; i < argc; ++i) {
        const char *arg = argv[i];
        if (arg == nullptr || arg[0] != '-') {
            continue;
        }
        if (arg[1] == '-') {
            ++arg;
        }
        if (std::strcmp(arg, "-platformtheme") == 0) {
            return false;
        }
        if (std::strcmp(arg, "-platform") == 0 && i + 1 < argc) {
            platforms = argv[++i];
        }
    }
    return !namesNonDesktopPlatform(platforms);
}

QDeadlineTimer portalAnswerDeadline()
{
    return QDeadlineTimer(kThemeAnswerWindowMs);
}

bool guardPortalFileDialogs(const QDeadlineTimer &deadline)
{
    const QPlatformTheme *theme = QGuiApplicationPrivate::platformTheme();
    if (theme == nullptr || !isPortalTheme(theme->name()) || fileChooserAnswersBefore(deadline)) {
        return false;
    }
    QCoreApplication::setAttribute(Qt::AA_DontUseNativeDialogs);
    qInfo("paperline: no FileChooser portal answered in time on the session bus; file dialogs are "
          "Qt Quick's own");
    return true;
}

bool FileDialogPortal::inUse() const
{
    // Never by asking the theme for a dialog: without the FileChooser that reaches the base theme
    // (see guardPortalFileDialogs).
    if (QCoreApplication::testAttribute(Qt::AA_DontUseNativeDialogs)) {
        return false;
    }
    const QPlatformTheme *theme = QGuiApplicationPrivate::platformTheme();
    return theme != nullptr && isPortalTheme(theme->name());
}

} // namespace paperline
