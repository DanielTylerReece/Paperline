// SPDX-License-Identifier: AGPL-3.0-or-later
#include <QtCore/QByteArrayList>
#include <QtCore/QCoreApplication>
#include <QtCore/QDir>
#include <QtCore/QFile>
#include <QtCore/QLoggingCategory>
#include <QtCore/QMap>
#include <QtCore/QProcess>
#include <QtCore/QProcessEnvironment>
#include <QtCore/QScopeGuard>
#include <QtCore/QStandardPaths>
#include <QtCore/QStringList>
#include <QtCore/QTemporaryDir>
#include <QtCore/QUrl>
#include <QtCore/QVariantMap>
#include <QtDBus/QDBusConnection>
#include <QtDBus/QDBusMessage>
#include <QtDBus/QDBusObjectPath>
#include <QtGui/QGuiApplication>
#include <QtGui/private/qguiapplication_p.h>
#include <QtGui/qpa/qplatformdialoghelper.h>
#include <QtGui/qpa/qplatformtheme.h>
#include <QtQml/QQmlComponent>
#include <QtQml/QQmlEngine>
#include <QtTest/QTest>

#include <algorithm>
#include <cstdio>
#include <memory>
#include <optional>
#include <vector>

#include "pl_bridge/src/export.cxxqt.h"
#include "pl_bridge/src/library.cxxqt.h"
#include "portaltheme.h"
#include "test_main.h"

// G54: when main() asks Qt for the xdgdesktopportal platform theme (the decision table); what the
// dialogs are under that theme without a FileChooser portal (the guard turns native dialogs off and
// Qt Quick's own still work: brief item 3); and, with a FileChooser, that every export opening
// sends its own suggestion and start folder to the portal. The portal cases run this binary again
// as a child with that theme and the case's session bus; this process plays the portal on a private
// dbus-daemon.

namespace {

// The child's mode: "fallback" (no FileChooser portal) or "portal" (one is there).
constexpr char kChildMode[] = "PAPERLINE_G54_CHILD";
// The child's temporary directory.
constexpr char kChildDir[] = "PAPERLINE_G54_DIR";
// What the portal theme logs when the session bus cannot tell it the FileChooser's version (Qt 6.12
// qxdgdesktopportaltheme.cpp). Until that answer arrives the theme offers no portal dialog,
// whatever the bus holds.
constexpr char kVersionCallFailed[]
    = "Call for getting org.freedesktop.portal.FileChooser version failed";
constexpr char kPortalPath[] = "/org/freedesktop/portal/desktop";
constexpr char kPortalService[] = "org.freedesktop.portal.Desktop";

// A private session bus that can activate nothing: its configuration names no service directory, so
// no portal can start on it.
const char kBusConfig[]
    = "<!DOCTYPE busconfig PUBLIC \"-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN\"\n"
      " \"http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd\">\n"
      "<busconfig>\n"
      "  <type>session</type>\n"
      "  <listen>unix:path=@SOCKET@</listen>\n"
      "  <auth>EXTERNAL</auth>\n"
      "  <policy context=\"default\">\n"
      "    <allow send_destination=\"*\" eavesdrop=\"true\"/>\n"
      "    <allow eavesdrop=\"true\"/>\n"
      "    <allow own=\"*\"/>\n"
      "  </policy>\n"
      "</busconfig>\n";

// The fallback child's window: one save dialog and one folder dialog, whose answers go through
// DialogPath as the app's do.
const char kFallbackQml[]
    = "import QtQuick\n"
      "import QtQuick.Dialogs\n"
      "import Paperline\n"
      "\n"
      "Window {\n"
      "    id: window\n"
      "\n"
      "    width: 800\n"
      "    height: 600\n"
      "    visible: true\n"
      "\n"
      "    property string saved: \"\"\n"
      "    property string folder: \"\"\n"
      "\n"
      "    FileDialog {\n"
      "        id: save\n"
      "        objectName: \"save\"\n"
      "        fileMode: FileDialog.SaveFile\n"
      "        nameFilters: [\"PDF files (*.pdf)\"]\n"
      "        onAccepted: window.saved = DialogPath.chosen(save.selectedFile, "
      "save.currentFolder)\n"
      "    }\n"
      "    FolderDialog {\n"
      "        id: folderDialog\n"
      "        objectName: \"folder\"\n"
      "        onAccepted: window.folder = DialogPath.chosen(folderDialog.selectedFolder, "
      "folderDialog.currentFolder)\n"
      "    }\n"
      "}\n";

// The portal child's window: the app's export sheet.
const char kPortalQml[] = "import QtQuick\n"
                          "import Paperline\n"
                          "\n"
                          "Window {\n"
                          "    width: 900\n"
                          "    height: 700\n"
                          "    visible: true\n"
                          "\n"
                          "    ExportDialog {\n"
                          "        objectName: \"export\"\n"
                          "    }\n"
                          "}\n";

QStringList childWarnings;
// Qt Quick's dialog log (qt.quick.dialogs): how each dialog chose its backend.
QStringList childDialogLog;
QtMessageHandler previousHandler = nullptr;

void childMessageHandler(QtMsgType type, const QMessageLogContext &context, const QString &message)
{
    if (type == QtWarningMsg) {
        childWarnings.append(message);
    }
    if (qstrcmp(context.category, "qt.quick.dialogs") == 0) {
        childDialogLog.append(message);
        return;
    }
    if (previousHandler != nullptr) {
        previousHandler(type, context, message);
    }
}

// One line of the child's report; the parent compares them.
void report(const QString &line)
{
    std::printf("child: %s\n", qPrintable(line));
    std::fflush(stdout);
}

int childFailed(const QString &why)
{
    report(QStringLiteral("FAIL ") + why);
    return 1;
}

QString helperName(QPlatformTheme *theme)
{
    const std::unique_ptr<QPlatformDialogHelper> helper(
        theme->createPlatformDialogHelper(QPlatformTheme::FileDialog));
    return QLatin1String(helper != nullptr ? helper->metaObject()->className() : "none");
}

// The first object under `root` named `name` that is visible, within five seconds.
QObject *waitForVisible(QObject *root, const char *name)
{
    QObject *found = nullptr;
    const bool shown = QTest::qWaitFor(
        [&] {
            found = root->findChild<QObject *>(QLatin1String(name));
            return found != nullptr && found->property("visible").toBool();
        },
        5000);
    return shown ? found : nullptr;
}

// A visible button of `root` whose text is `text` (Qt Quick's own dialogs put "&" in some).
QObject *buttonOf(QObject *root, const QString &text)
{
    const QList<QObject *> all = root->findChildren<QObject *>();
    for (QObject *object : all) {
        if (object->metaObject()->indexOfSignal("clicked()") >= 0
            && object->property("visible").toBool()
            && object->property("text").toString().remove(QLatin1Char('&')) == text) {
            return object;
        }
    }
    return nullptr;
}

// Fallback: Qt Quick's own save and folder dialogs, a full path typed into the save dialog's name
// field.
int fallbackChild(QPlatformTheme *theme)
{
    // Wait for the theme's answer about the FileChooser, so the dialog below is not merely too
    // early. Without a session bus no answer ever comes, and the theme never offers the portal.
    if (!QDBusConnection::sessionBus().isConnected()) {
        report(QStringLiteral("no session bus"));
    } else {
        const auto versionCallFailed = [] {
            return std::any_of(childWarnings.cbegin(), childWarnings.cend(),
                [](const QString &w) { return w.startsWith(QLatin1String(kVersionCallFailed)); });
        };
        if (!QTest::qWaitFor(versionCallFailed, 20000)) {
            return childFailed(
                QStringLiteral("the theme never got an answer about the FileChooser portal"));
        }
        report(QStringLiteral("version call failed"));
    }
    // Safe here: offscreen, the base theme gives no dialog (KDE's would abort; the guard is why).
    report(QStringLiteral("helper ") + helperName(theme));
    report(QStringLiteral("portal in use ")
        + QLatin1String(paperline::FileDialogPortal().inUse() ? "yes" : "no"));

    QQmlEngine engine;
    QQmlComponent component(&engine);
    component.setData(QByteArray(kFallbackQml), QUrl());
    const std::unique_ptr<QObject> window(component.create());
    if (window == nullptr) {
        return childFailed(component.errorString());
    }
    const QString dir = qEnvironmentVariable(kChildDir);

    QObject *save = window->findChild<QObject *>(QStringLiteral("save"));
    save->setProperty("currentFolder", QUrl::fromLocalFile(dir));
    save->setProperty(
        "selectedFile", QUrl::fromLocalFile(dir + QStringLiteral("/suggested name.pdf")));
    QMetaObject::invokeMethod(save, "open");
    QObject *field = waitForVisible(window.get(), "fileNameTextField");
    if (field == nullptr) {
        return childFailed(QStringLiteral("no Qt Quick save dialog"));
    }
    report(QStringLiteral("save dialog is Qt Quick's own"));
    const bool nativeAttempted
        = std::any_of(childDialogLog.cbegin(), childDialogLog.cend(), [](const QString &line) {
              return line.contains(QLatin1String("attempting to create a native dialog"));
          });
    report(
        QStringLiteral("native dialog attempted ") + QLatin1String(nativeAttempted ? "yes" : "no"));
    const QString typed = dir + QStringLiteral("/typed folder/a b #1 100%.pdf");
    QMetaObject::invokeMethod(field, "selectAll");
    QMetaObject::invokeMethod(field, "remove", 0, field->property("length").toInt());
    QMetaObject::invokeMethod(field, "insert", 0, typed);
    QMetaObject::invokeMethod(field, "editingFinished");
    QObject *saveButton = buttonOf(window.get(), QStringLiteral("Save"));
    if (saveButton == nullptr) {
        return childFailed(QStringLiteral("no Save button"));
    }
    QMetaObject::invokeMethod(saveButton, "clicked");
    if (!QTest::qWaitFor([&] { return !window->property("saved").toString().isEmpty(); }, 5000)) {
        return childFailed(QStringLiteral("the save dialog did not answer"));
    }
    report(QStringLiteral("saved ") + window->property("saved").toString());

    // The folder dialog: a folder with a space, a '#' and a '%' in its name, chosen in it.
    const QString chosen = dir + QStringLiteral("/backup #2 100%");
    if (!QDir().mkpath(chosen)) {
        return childFailed(QStringLiteral("no folder to choose"));
    }
    QObject *folder = window->findChild<QObject *>(QStringLiteral("folder"));
    folder->setProperty("currentFolder", QUrl::fromLocalFile(dir));
    QMetaObject::invokeMethod(folder, "open");
    if (waitForVisible(window.get(), "folderDialogListView") == nullptr) {
        return childFailed(QStringLiteral("no Qt Quick folder dialog"));
    }
    report(QStringLiteral("folder dialog is Qt Quick's own"));
    folder->setProperty("selectedFolder", QUrl::fromLocalFile(chosen));
    QObject *openButton = buttonOf(window.get(), QStringLiteral("Open"));
    if (openButton == nullptr) {
        return childFailed(QStringLiteral("no Open button"));
    }
    QMetaObject::invokeMethod(openButton, "clicked");
    if (!QTest::qWaitFor([&] { return !window->property("folder").toString().isEmpty(); }, 5000)) {
        return childFailed(QStringLiteral("the folder dialog did not answer"));
    }
    report(QStringLiteral("folder ") + window->property("folder").toString());
    return 0;
}

QString docAt(int row)
{
    auto *model = paperline::bridge::LibraryModelBase::instance();
    return model->data(model->index(row, 0, {}), Qt::UserRole + 1).toString();
}

// Portal: the export sheet opens its save dialog twice, for two documents and formats, then its
// folder dialog; the parent's FileChooser records what each opening asked for.
int portalChild(QPlatformTheme *theme)
{
    // The theme asks the FileChooser for its version without waiting; it offers the portal's dialog
    // once answered.
    if (!QTest::qWaitFor(
            [&] { return helperName(theme) == QLatin1String("QXdgDesktopPortalFileDialog"); },
            20000)) {
        return childFailed(QStringLiteral("the theme never offered the portal's dialog"));
    }
    report(QStringLiteral("helper ") + helperName(theme));
    report(QStringLiteral("portal in use ")
        + QLatin1String(paperline::FileDialogPortal().inUse() ? "yes" : "no"));

    TestCore core;
    if (!paperline::bridge::seam_library(5, 2, 0, 0, 0)
        || !QTest::qWaitFor(
            [] { return paperline::bridge::LibraryModelBase::instance()->rowCount({}) == 2; },
            10000)) {
        return childFailed(QStringLiteral("no synthetic library"));
    }
    QQmlEngine engine;
    QQmlComponent component(&engine);
    component.setData(QByteArray(kPortalQml), QUrl());
    const std::unique_ptr<QObject> window(component.create());
    if (window == nullptr) {
        return childFailed(component.errorString());
    }
    QObject *exportSheet = window->findChild<QObject *>(QStringLiteral("export"));
    QString start;
    QMetaObject::invokeMethod(exportSheet, "startFolder", Q_RETURN_ARG(QString, start));
    report(QStringLiteral("start ") + start);

    // Opens the sheet for `ids` in `format`, then its save or folder dialog, and closes that dialog
    // again.
    const auto choose = [&](const QStringList &ids, const QString &format) {
        QMetaObject::invokeMethod(exportSheet, "openFor", Q_ARG(QVariant, QVariant(ids)),
            Q_ARG(QVariant, QVariant(QVariantList())), Q_ARG(QString, format));
        QMetaObject::invokeMethod(exportSheet, "chooseDestination");
        auto *save = exportSheet->property("saveDialog").value<QObject *>();
        if (save == nullptr) {
            save = exportSheet->findChild<QObject *>(QStringLiteral("saveDialog"));
        }
        auto *folder = exportSheet->findChild<QObject *>(QStringLiteral("folderDialog"));
        for (QObject *dialog : {save, folder}) {
            if (dialog != nullptr && dialog->property("visible").toBool()) {
                QMetaObject::invokeMethod(dialog, "close");
            }
        }
    };
    const QString first = docAt(0);
    const QString second = docAt(1);
    QString name;
    choose({first}, QStringLiteral("pdf"));
    QMetaObject::invokeMethod(paperline::bridge::ExportControllerBase::instance(), "suggestedName",
        Q_RETURN_ARG(QString, name), Q_ARG(QString, first), Q_ARG(QString, QStringLiteral("pdf")));
    report(QStringLiteral("suggested ") + name);
    choose({second}, QStringLiteral("png"));
    QMetaObject::invokeMethod(paperline::bridge::ExportControllerBase::instance(), "suggestedName",
        Q_RETURN_ARG(QString, name), Q_ARG(QString, second), Q_ARG(QString, QStringLiteral("png")));
    report(QStringLiteral("suggested ") + name);
    choose({first, second}, QStringLiteral("pdf"));

    // A barrier: one call is answered after every earlier message on this connection reached the
    // portal.
    const QDBusMessage barrier = QDBusConnection::sessionBus().call(
        QDBusMessage::createMethodCall(QLatin1String(kPortalService), QLatin1String(kPortalPath),
            QStringLiteral("org.freedesktop.DBus.Properties"), QStringLiteral("Get"))
        << QStringLiteral("org.freedesktop.portal.FileChooser") << QStringLiteral("version"));
    if (barrier.type() != QDBusMessage::ReplyMessage) {
        return childFailed(QStringLiteral("the portal did not answer: ") + barrier.errorMessage());
    }
    return 0;
}

// The child: the application is made under the environment the parent chose.
int childMain(int argc, char **argv)
{
    const QByteArray mode = qgetenv(kChildMode);
    previousHandler = qInstallMessageHandler(childMessageHandler);
    QLoggingCategory::setFilterRules(QStringLiteral("qt.quick.dialogs.debug=true"));
    QGuiApplication app(argc, argv);
    QPlatformTheme *theme = QGuiApplicationPrivate::platformTheme();
    report(QStringLiteral("theme ") + theme->name());
    // guardPortalFileDialogs ran in the constructor (a startup function of the UI library).
    report(QStringLiteral("native dialogs off ")
        + QLatin1String(
            QCoreApplication::testAttribute(Qt::AA_DontUseNativeDialogs) ? "yes" : "no"));
    if (!theme->usePlatformNativeDialog(QPlatformTheme::FileDialog)) {
        return childFailed(QStringLiteral("the theme offers no native file dialog"));
    }
    report(QStringLiteral("native file dialogs offered"));
    return mode == "portal" ? portalChild(theme) : fallbackChild(theme);
}

// A private dbus-daemon (killed when this goes); `address` is empty when it could not start.
class PrivateBus
{
public:
    explicit PrivateBus(const QString &dir)
    {
        const QString daemon = QStandardPaths::findExecutable(QStringLiteral("dbus-daemon"));
        if (daemon.isEmpty()) {
            return;
        }
        QFile config(dir + QStringLiteral("/bus.conf"));
        if (!config.open(QIODevice::WriteOnly)) {
            return;
        }
        config.write(QByteArray(kBusConfig)
                .replace("@SOCKET@", QFile::encodeName(dir + QStringLiteral("/bus"))));
        config.close();
        m_daemon.start(daemon,
            {QStringLiteral("--config-file=") + config.fileName(), QStringLiteral("--nofork"),
                QStringLiteral("--nopidfile"), QStringLiteral("--print-address=1")});
        if (m_daemon.waitForStarted(5000) && m_daemon.waitForReadyRead(10000)) {
            m_address = QString::fromUtf8(m_daemon.readLine()).trimmed();
        }
    }
    ~PrivateBus()
    {
        m_daemon.kill();
        m_daemon.waitForFinished(5000);
    }
    PrivateBus(const PrivateBus &) = delete;
    PrivateBus &operator=(const PrivateBus &) = delete;
    QString address() const
    {
        return m_address;
    }

private:
    QProcess m_daemon;
    QString m_address;
};

} // namespace

// A desktop portal without the FileChooser: the object answers for another portal interface only.
class FakeOpenUriPortal : public QObject
{
    Q_OBJECT
    Q_CLASSINFO("D-Bus Interface", "org.freedesktop.portal.OpenURI")
    Q_PROPERTY(uint version READ version CONSTANT)

public:
    uint version() const
    {
        return 4;
    }
};

// A desktop portal with the FileChooser (version 4, as xdg-desktop-portal 1.22 on VM 121). It
// records what every dialog asked for and leaves each one open: its request object never answers.
class FakeFileChooserPortal : public QObject
{
    Q_OBJECT
    Q_CLASSINFO("D-Bus Interface", "org.freedesktop.portal.FileChooser")
    Q_PROPERTY(uint version READ version CONSTANT)

public:
    uint version() const
    {
        return 4;
    }
    QStringList calls;

public slots:
    QDBusObjectPath OpenFile(
        const QString &parentWindow, const QString &title, const QVariantMap &options)
    {
        return record(QStringLiteral("OpenFile"), parentWindow, title, options);
    }
    QDBusObjectPath SaveFile(
        const QString &parentWindow, const QString &title, const QVariantMap &options)
    {
        return record(QStringLiteral("SaveFile"), parentWindow, title, options);
    }

private:
    QDBusObjectPath record(
        const QString &method, const QString &, const QString &, const QVariantMap &options)
    {
        QString call = method;
        if (options.value(QStringLiteral("directory")).toBool()) {
            call += QStringLiteral(" directory");
        }
        if (options.contains(QStringLiteral("current_name"))) {
            call += QStringLiteral(" name=")
                + options.value(QStringLiteral("current_name")).toString();
        }
        QByteArray folder = options.value(QStringLiteral("current_folder")).toByteArray();
        if (folder.endsWith('\0')) {
            folder.chop(1);
        }
        call += QStringLiteral(" folder=") + QFile::decodeName(folder);
        calls.append(call);
        return QDBusObjectPath(QStringLiteral("/org/freedesktop/portal/desktop/request/g54/")
            + QString::number(calls.size()));
    }
};

class TestPortalTheme : public QObject
{
    Q_OBJECT

    // Runs this binary as a child in `mode` with the portal theme and the session bus at
    // `busAddress`; its report.
    static QStringList runChild(const QString &mode, const QString &busAddress, const QString &dir)
    {
        QProcessEnvironment env = QProcessEnvironment::systemEnvironment();
        env.insert(QLatin1String(kChildMode), mode);
        env.insert(QLatin1String(kChildDir), dir);
        env.insert(QStringLiteral("QT_QPA_PLATFORM"), QStringLiteral("offscreen"));
        env.insert(QStringLiteral("QT_QPA_PLATFORMTHEME"), QStringLiteral("xdgdesktopportal"));
        env.insert(QStringLiteral("DBUS_SESSION_BUS_ADDRESS"), busAddress);
        env.insert(QStringLiteral("XDG_CACHE_HOME"), dir + QStringLiteral("/cache"));
        env.remove(QStringLiteral("QT_LOGGING_RULES"));
        env.insert(QStringLiteral("QT_FORCE_STDERR_LOGGING"), QStringLiteral("1"));
        QProcess child;
        child.setProcessEnvironment(env);
        child.setProcessChannelMode(QProcess::MergedChannels);
        child.start(QCoreApplication::applicationFilePath(), {});
        if (!child.waitForStarted(10000)) {
            return {QStringLiteral("not started")};
        }
        // The event loop runs meanwhile: this process answers the child's calls to the fake
        // portals.
        if (!QTest::qWaitFor([&] { return child.state() == QProcess::NotRunning; }, 90000)) {
            child.kill();
            child.waitForFinished(5000);
        }
        const QString output = QString::fromUtf8(child.readAll());
        QStringList lines;
        for (const QString &line : output.split(QLatin1Char('\n'))) {
            if (line.startsWith(QLatin1String("child: "))) {
                lines.append(line.mid(7));
            }
        }
        if (child.exitStatus() != QProcess::NormalExit || child.exitCode() != 0) {
            lines.append(QStringLiteral("exit ") + QString::number(child.exitCode()));
            qWarning().noquote() << "the child's output:\n" << output;
        }
        return lines;
    }

private slots:
    void decision_data()
    {
        QTest::addColumn<QByteArrayList>("environment"); // NAME=value; NAME= is set but empty
        QTest::addColumn<QByteArrayList>("arguments"); // argv, the program first
        QTest::addColumn<bool>("expected");

        const QByteArray app("paperline");
        QTest::newRow("a desktop session") << QByteArrayList{} << QByteArrayList{app} << true;
        QTest::newRow("Plasma Wayland (VM 121's session)")
            << QByteArrayList{"XDG_CURRENT_DESKTOP=KDE", "XDG_SESSION_TYPE=wayland",
                   "QT_QPA_PLATFORM=wayland"}
            << QByteArrayList{app} << true;
        QTest::newRow("GNOME on X11") << QByteArrayList{"XDG_CURRENT_DESKTOP=GNOME", "DISPLAY=:0"}
                                      << QByteArrayList{app} << true;
        QTest::newRow("the app's own options")
            << QByteArrayList{} << QByteArrayList{app, "--data-root", "/tmp/x", "--smoke"} << true;
        // The user chose a theme.
        QTest::newRow("QT_QPA_PLATFORMTHEME=kde")
            << QByteArrayList{"QT_QPA_PLATFORMTHEME=kde"} << QByteArrayList{app} << false;
        QTest::newRow("QT_QPA_PLATFORMTHEME=gtk3")
            << QByteArrayList{"QT_QPA_PLATFORMTHEME=gtk3"} << QByteArrayList{app} << false;
        QTest::newRow("QT_QPA_PLATFORMTHEME set but empty")
            << QByteArrayList{"QT_QPA_PLATFORMTHEME="} << QByteArrayList{app} << false;
        QTest::newRow("QT_QPA_PLATFORMTHEME=xdgdesktopportal")
            << QByteArrayList{"QT_QPA_PLATFORMTHEME=xdgdesktopportal"} << QByteArrayList{app}
            << false;
        QTest::newRow("-platformtheme kde")
            << QByteArrayList{} << QByteArrayList{app, "-platformtheme", "kde"} << false;
        QTest::newRow("--platformtheme kde")
            << QByteArrayList{} << QByteArrayList{app, "--platformtheme", "kde"} << false;
        QTest::newRow("-platformtheme after other options")
            << QByteArrayList{}
            << QByteArrayList{app, "--data-root", "/tmp/x", "-platformtheme", "gtk3"} << false;
        QTest::newRow("-platformtheme without its value")
            << QByteArrayList{} << QByteArrayList{app, "-platformtheme"} << false;
        // Not a desktop session (tests, the --smoke run).
        QTest::newRow("QT_QPA_PLATFORM=offscreen")
            << QByteArrayList{"QT_QPA_PLATFORM=offscreen"} << QByteArrayList{app} << false;
        QTest::newRow("QT_QPA_PLATFORM=minimal")
            << QByteArrayList{"QT_QPA_PLATFORM=minimal"} << QByteArrayList{app} << false;
        QTest::newRow("offscreen with plugin options (tst_windows)")
            << QByteArrayList{"QT_QPA_PLATFORM=offscreen:configfile=/tmp/screens.json"}
            << QByteArrayList{app} << false;
        QTest::newRow("OFFSCREEN (Qt lowercases plugin names)")
            << QByteArrayList{"QT_QPA_PLATFORM=OFFSCREEN"} << QByteArrayList{app} << false;
        QTest::newRow("offscreen as a fallback in a list")
            << QByteArrayList{"QT_QPA_PLATFORM=wayland;offscreen"} << QByteArrayList{app} << false;
        QTest::newRow("the --smoke run (ctest app_smoke)")
            << QByteArrayList{"QT_QPA_PLATFORM=offscreen", "QT_FORCE_STDERR_LOGGING=1"}
            << QByteArrayList{app, "--smoke", "--data-root", "/tmp/smoke"} << false;
        QTest::newRow("-platform offscreen")
            << QByteArrayList{} << QByteArrayList{app, "-platform", "offscreen"} << false;
        QTest::newRow("--platform minimal")
            << QByteArrayList{} << QByteArrayList{app, "--platform", "minimal"} << false;
        QTest::newRow("-platform overrides QT_QPA_PLATFORM (to a desktop)")
            << QByteArrayList{"QT_QPA_PLATFORM=offscreen"}
            << QByteArrayList{app, "-platform", "wayland"} << true;
        QTest::newRow("-platform overrides QT_QPA_PLATFORM (to offscreen)")
            << QByteArrayList{"QT_QPA_PLATFORM=wayland"}
            << QByteArrayList{app, "-platform", "offscreen"} << false;
        QTest::newRow("the last -platform counts")
            << QByteArrayList{} << QByteArrayList{app, "-platform", "offscreen", "-platform", "xcb"}
            << true;
        QTest::newRow("-platform without its value is ignored, as Qt does") << QByteArrayList{
            "QT_QPA_PLATFORM=offscreen"} << QByteArrayList{app, "-platform"} << false;
        // A desktop platform.
        QTest::newRow("QT_QPA_PLATFORM=xcb")
            << QByteArrayList{"QT_QPA_PLATFORM=xcb"} << QByteArrayList{app} << true;
        QTest::newRow("QT_QPA_PLATFORM=wayland;xcb")
            << QByteArrayList{"QT_QPA_PLATFORM=wayland;xcb"} << QByteArrayList{app} << true;
        QTest::newRow("QT_QPA_PLATFORM set but empty (Qt ignores it)")
            << QByteArrayList{"QT_QPA_PLATFORM="} << QByteArrayList{app} << true;
        QTest::newRow("the program's own name is not an argument")
            << QByteArrayList{} << QByteArrayList{"-platformtheme"} << true;
        QTest::newRow("no arguments at all") << QByteArrayList{} << QByteArrayList{} << true;
        // Flatpak and Snap: Qt adds xdgdesktopportal itself (checkNeedPortalSupport); asking for it
        // changes nothing.
        QTest::newRow("a Flatpak")
            << QByteArrayList{"FLATPAK_ID=io.github.DanielTylerReece.Paperline",
                   "container=flatpak"}
            << QByteArrayList{app} << true;
        QTest::newRow("a Snap") << QByteArrayList{"SNAP=/snap/paperline/1"} << QByteArrayList{app}
                                << true;
    }

    void decision()
    {
        QFETCH(QByteArrayList, environment);
        QFETCH(QByteArrayList, arguments);
        QFETCH(bool, expected);

        QMap<QByteArray, QByteArray> variables;
        for (const QByteArray &entry : std::as_const(environment)) {
            const qsizetype eq = entry.indexOf('=');
            variables.insert(entry.left(eq), entry.mid(eq + 1));
        }
        QByteArrayList asked;
        const paperline::EnvLookup env = [&](const char *name) -> std::optional<QByteArray> {
            asked.append(name);
            const auto it = variables.constFind(name);
            if (it == variables.cend()) {
                return std::nullopt;
            }
            return *it;
        };
        std::vector<const char *> argv;
        for (const QByteArray &argument : std::as_const(arguments)) {
            argv.push_back(argument.constData());
        }
        const int argc = static_cast<int>(argv.size());
        argv.push_back(nullptr);
        QCOMPARE(paperline::wantsPortalTheme(env, argc, argv.data()), expected);
        // Only Qt's own two variables decide.
        for (const QByteArray &name : std::as_const(asked)) {
            QVERIFY2(name == "QT_QPA_PLATFORMTHEME" || name == "QT_QPA_PLATFORM", name.constData());
        }
    }

    void the_process_environment_tells_unset_from_empty()
    {
        const char *name = "PAPERLINE_G54_PROBE";
        const QByteArray unset("<unset>");
        qunsetenv(name);
        QCOMPARE(paperline::processEnvironment(name).value_or(unset), unset);
        qputenv(name, "");
        QCOMPARE(paperline::processEnvironment(name).value_or(unset), QByteArray(""));
        qputenv(name, "xdgdesktopportal");
        QCOMPARE(
            paperline::processEnvironment(name).value_or(unset), QByteArray("xdgdesktopportal"));
        qunsetenv(name);
    }

    void offscreen_dialogs_are_qt_quicks_own()
    {
        QCOMPARE(QGuiApplication::platformName(), QStringLiteral("offscreen"));
        QVERIFY(!paperline::FileDialogPortal().inUse());
        // Not the portal theme: the guard leaves native dialogs alone (and asks no bus).
        QVERIFY(!paperline::guardPortalFileDialogs());
        QVERIFY(!QCoreApplication::testAttribute(Qt::AA_DontUseNativeDialogs));
    }

    // Brief item 3: with no FileChooser portal the theme would hand file dialogs to its base theme
    // (KDE's makes a QtWidgets dialog and aborts a QGuiApplication; offscreen's, here, makes none).
    // The UI library's startup guard turns native dialogs off first, so Qt Quick never asks the
    // theme and shows its own, which still answers through DialogPath.
    void without_a_file_chooser_portal_the_dialogs_are_qt_quicks_own_data()
    {
        QTest::addColumn<QString>("bus");
        QTest::newRow("no session bus") << QStringLiteral("none");
        QTest::newRow("a session bus without the portal") << QStringLiteral("empty");
        QTest::newRow("a portal without the FileChooser") << QStringLiteral("openuri");
    }

    void without_a_file_chooser_portal_the_dialogs_are_qt_quicks_own()
    {
        QFETCH(QString, bus);
        QTemporaryDir dir;
        QVERIFY(dir.isValid());
        QString address = QStringLiteral("unix:path=") + dir.path() + QStringLiteral("/no-bus");
        std::optional<PrivateBus> privateBus;
        const QString connection = QStringLiteral("g54-fake-portal");
        FakeOpenUriPortal openUri;
        const auto disconnect
            = qScopeGuard([&] { QDBusConnection::disconnectFromBus(connection); });
        if (bus != QLatin1String("none")) {
            privateBus.emplace(dir.path());
            if (privateBus->address().isEmpty()) {
                QSKIP("dbus-daemon is not available (the dbus package)");
            }
            address = privateBus->address();
        }
        if (bus == QLatin1String("openuri")) {
            QDBusConnection portal = QDBusConnection::connectToBus(address, connection);
            QVERIFY(portal.isConnected());
            QVERIFY(portal.registerObject(
                QLatin1String(kPortalPath), &openUri, QDBusConnection::ExportAllProperties));
            QVERIFY(portal.registerService(QLatin1String(kPortalService)));
        }
        const QString folder = dir.path();
        const QStringList expected{QStringLiteral("theme xdgdesktopportal"),
            QStringLiteral("native dialogs off yes"), QStringLiteral("native file dialogs offered"),
            bus == QLatin1String("none") ? QStringLiteral("no session bus")
                                         : QStringLiteral("version call failed"),
            QStringLiteral("helper none"), QStringLiteral("portal in use no"),
            QStringLiteral("save dialog is Qt Quick's own"),
            QStringLiteral("native dialog attempted no"),
            QStringLiteral("saved ") + folder + QStringLiteral("/typed folder/a b #1 100%.pdf"),
            QStringLiteral("folder dialog is Qt Quick's own"),
            QStringLiteral("folder ") + folder + QStringLiteral("/backup #2 100%")};
        QCOMPARE(runChild(QStringLiteral("fallback"), address, folder), expected);
    }

    // With a FileChooser the dialogs are the portal's, and each opening of the export sheet's save
    // dialog sends its own document's name and the start folder: Qt 6.12's portal dialog suggests
    // the first name its FileDialog was ever given, so the sheet makes a new FileDialog for every
    // opening.
    void with_a_file_chooser_portal_each_export_opening_sends_its_own_suggestion()
    {
        QTemporaryDir dir;
        QVERIFY(dir.isValid());
        PrivateBus bus(dir.path());
        if (bus.address().isEmpty()) {
            QSKIP("dbus-daemon is not available (the dbus package)");
        }
        const QString connection = QStringLiteral("g54-fake-file-chooser");
        const auto disconnect
            = qScopeGuard([&] { QDBusConnection::disconnectFromBus(connection); });
        FakeFileChooserPortal fileChooser;
        QDBusConnection portal = QDBusConnection::connectToBus(bus.address(), connection);
        QVERIFY(portal.isConnected());
        QVERIFY(portal.registerObject(QLatin1String(kPortalPath), &fileChooser,
            QDBusConnection::ExportAllProperties | QDBusConnection::ExportAllSlots));
        QVERIFY(portal.registerService(QLatin1String(kPortalService)));

        const QStringList report = runChild(QStringLiteral("portal"), bus.address(), dir.path());
        QCOMPARE(report.size(), 8);
        QCOMPARE(report.mid(0, 5),
            QStringList(
                {QStringLiteral("theme xdgdesktopportal"), QStringLiteral("native dialogs off no"),
                    QStringLiteral("native file dialogs offered"),
                    QStringLiteral("helper QXdgDesktopPortalFileDialog"),
                    QStringLiteral("portal in use yes")}));
        QVERIFY2(report.at(5).startsWith(QLatin1String("start /")), qPrintable(report.at(5)));
        const QString start = report.at(5).mid(6);
        QVERIFY2(report.at(6).startsWith(QLatin1String("suggested ")), qPrintable(report.at(6)));
        QVERIFY2(report.at(7).startsWith(QLatin1String("suggested ")), qPrintable(report.at(7)));
        const QString firstName = report.at(6).mid(10);
        const QString secondName = report.at(7).mid(10);
        QVERIFY(firstName.endsWith(QLatin1String(".pdf")));
        QVERIFY(secondName.endsWith(QLatin1String(".png")));
        QCOMPARE(fileChooser.calls,
            QStringList({QStringLiteral("SaveFile name=") + firstName + QStringLiteral(" folder=")
                    + start,
                QStringLiteral("SaveFile name=") + secondName + QStringLiteral(" folder=") + start,
                QStringLiteral("OpenFile directory folder=") + start}));
    }
};

int main(int argc, char **argv)
{
    if (qEnvironmentVariableIsSet(kChildMode)) {
        return childMain(argc, argv);
    }
    if (qEnvironmentVariableIsEmpty("QT_QPA_PLATFORM")) {
        qputenv("QT_QPA_PLATFORM", "offscreen");
    }
    QGuiApplication app(argc, argv);
    TestPortalTheme test;
    return QTest::qExec(&test, argc, argv);
}

#include "tst_portaltheme.moc"
