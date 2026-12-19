// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once

#include <QtCore/QByteArray>
#include <QtCore/QDeadlineTimer>
#include <QtCore/QObject>
#include <QtQml/qqmlregistration.h>

#include <functional>
#include <optional>

// Native file and folder dialogs on Linux desktops through the XDG desktop portal (G54).

namespace paperline {

// The value of the environment variable `name`; nothing when it is not set (set but empty is "").
using EnvLookup = std::function<std::optional<QByteArray>(const char *name)>;

// The environment of this process, as an EnvLookup.
std::optional<QByteArray> processEnvironment(const char *name);

// Whether main() asks Qt for its `xdgdesktopportal` platform theme: file and folder dialogs are
// then the desktop's own (Plasma, GNOME) through the XDG desktop portal, without QtWidgets. That
// theme loads the theme Qt would have chosen (KDE's, gtk3) as its base and leaves it everything but
// file dialogs: palette, fonts, icons, cursor settings. With no FileChooser portal on the session
// bus, guardPortalFileDialogs turns native dialogs off and Qt Quick shows its own dialog.
//
// Arguments are read as QGuiApplication reads them: argv[0] is the program, `--x` counts as `-x`,
// and -platform takes the next argument. No when the user chose a theme: QT_QPA_PLATFORMTHEME is
// set, even empty, or -platformtheme is an argument. No when the platform is not a desktop session:
// the platform list in effect (the last -platform value, else a non-empty QT_QPA_PLATFORM) names
// offscreen or minimal in any entry, in any case, with or without plugin options (tests, the
// --smoke run). Otherwise yes. In a Flatpak or a Snap Qt adds the same theme itself, so the answer
// changes nothing there.
bool wantsPortalTheme(const EnvLookup &env, int argc, const char *const *argv);

// The deadline for guardPortalFileDialogs, taken right before the QGuiApplication is constructed.
// Qt's portal theme asks the FileChooser for its version while the application is constructed, so
// after this moment, and gives up 25 s after asking (Qt D-Bus's default timeout; the theme sets
// none). The bus delivers one connection's calls in order and the portal answers them as they come,
// so a FileChooser answer the guard gets within 24 s of this moment proves the theme's earlier call
// was answered in time too (a second's margin).
QDeadlineTimer portalAnswerDeadline();

// Right after the QGuiApplication is constructed, with the deadline taken right before (main()
// calls it; a startup function of this static library could be dropped by the linker): with Qt's
// xdgdesktopportal theme (also under its flatpak and snap keys) but no FileChooser portal answering
// on the session bus within 1 s and before `deadline`, turns Qt's native dialogs off
// (Qt::AA_DontUseNativeDialogs), so Qt Quick shows its own; returns whether it did. Without the
// FileChooser's version the theme hands file dialogs to its base theme, and KDE's then makes a
// QtWidgets dialog, which aborts a QGuiApplication ("Cannot create a QWidget without
// QApplication"; Qt 6.12 QXdgDesktopPortalTheme::createPlatformDialogHelper). An answer after the
// deadline does not prove the theme had one, so it counts as none. With any other theme it returns
// at once and asks no bus.
bool guardPortalFileDialogs(const QDeadlineTimer &deadline);

// QML singleton: whether Qt Quick's FileDialog and FolderDialog open through the XDG desktop
// portal: the platform theme is Qt's xdgdesktopportal theme and native dialogs are on (so
// guardPortalFileDialogs found the FileChooser). False with any other theme, without that portal
// and offscreen: Qt Quick's own dialog then.
class FileDialogPortal : public QObject
{
    Q_OBJECT
    QML_ELEMENT
    QML_SINGLETON

public:
    using QObject::QObject;

    Q_INVOKABLE bool inUse() const;
};

} // namespace paperline
