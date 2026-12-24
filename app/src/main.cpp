// SPDX-License-Identifier: AGPL-3.0-or-later
#include <QtCore/QCommandLineOption>
#include <QtCore/QCommandLineParser>
#include <QtCore/QCoreApplication>
#include <QtCore/QDeadlineTimer>
#include <QtCore/QDir>
#include <QtCore/QFile>
#include <QtCore/QFileInfo>
#include <QtCore/QLocale>
#include <QtCore/QMetaObject>
#include <QtCore/QObject>
#include <QtCore/QString>
#include <QtCore/QStringList>
#include <QtCore/QTimer>
#include <QtCore/QTranslator>
#include <QtCore/QUrl>
#include <QtCore/QtEnvironmentVariables>
#include <QtCore/QtLogging>
#include <QtGui/QFontDatabase>
#include <QtGui/QGuiApplication>
#include <QtGui/QScreen>
#include <QtGui/QWindow>
#include <QtQml/QQmlApplicationEngine>
#include <QtQml/qqmlextensionplugin.h>
#include <QtQuick/QQuickWindow>

#include <atomic>
#include <cstdio>
#include <cstdlib>
#include <string>

#include "bridgeinstances.h"
#include "perfmarks.h"
#include "pl_bridge/src/ffi_core.cxxqt.h"
#include "pl_bridge/src/library.cxxqt.h"
#include "pl_bridge/src/settings.cxxqt.h"
#include "portaltheme.h"
#include "singleinstance.h"
#include "thumbprovider.h"
#include "windows.h"

Q_IMPORT_QML_PLUGIN(PaperlinePlugin)
Q_IMPORT_QML_PLUGIN(Paperline_StylePlugin)

namespace {
// --smoke (ctest app_smoke) fails once anything logs a warning, critical or fatal message: QML
// (binding errors, console.warn, console.error) and C++ (qWarning, qCritical, the scene graph,
// RHI) alike. Messages can come from the render thread.
std::atomic<bool> smokeFailed{false};
QtMessageHandler previousMessageHandler = nullptr;

void smokeMessageHandler(QtMsgType type, const QMessageLogContext &context, const QString &message)
{
    if (type == QtWarningMsg || type == QtCriticalMsg || type == QtFatalMsg) {
        smokeFailed = true;
    }
    if (previousMessageHandler != nullptr) {
        previousMessageHandler(type, context, message);
    }
}

// exit() is ignored before exec() runs, and loadFromModule() reports synchronously: queue it.
void queueExit(int code)
{
    QMetaObject::invokeMethod(
        QCoreApplication::instance(), [code] { QCoreApplication::exit(code); },
        Qt::QueuedConnection);
}

// Smoke mode: after the first frame, exit 0 unless something was logged or the window or
// AppInfo is wrong.
void armSmoke(QQmlApplicationEngine &engine)
{
    // Counted here too, in case logging rules filter the engine's own output.
    QObject::connect(&engine, &QQmlEngine::warnings, &engine, [] {
        smokeFailed = true;
        queueExit(EXIT_FAILURE);
    });
    QObject::connect(&engine, &QQmlApplicationEngine::objectCreated, &engine,
        [&engine](QObject *root, const QUrl &) {
            if (root == nullptr) {
                return; // objectCreationFailed exits
            }
            auto *window = qobject_cast<QQuickWindow *>(root);
            if (window == nullptr) {
                qCritical("paperline --smoke: the root object is not a window");
                smokeFailed = true;
                queueExit(EXIT_FAILURE);
                return;
            }
            const auto *appInfo
                = engine.singletonInstance<QObject *>("Paperline.Bridge", "AppInfo");
            const QString rustVersion
                = appInfo != nullptr ? appInfo->property("version").toString() : QString();
            if (rustVersion != QCoreApplication::applicationVersion()) {
                qCritical("paperline --smoke: Qt.application.version '%s' differs from "
                          "AppInfo.version '%s'",
                    qPrintable(QCoreApplication::applicationVersion()), qPrintable(rustVersion));
                smokeFailed = true;
            }
            QObject::connect(
                window, &QQuickWindow::frameSwapped, &engine,
                [] { queueExit(smokeFailed ? EXIT_FAILURE : EXIT_SUCCESS); },
                Qt::SingleShotConnection);
        });
}

// The bundled fonts (spec §8.9): $PAPERLINE_FONT_DIR, else an installed tree's
// ../share/paperline/fonts, else (development builds only) the copy next to the build.
QString fontDir()
{
    QString dir = qEnvironmentVariable("PAPERLINE_FONT_DIR");
    if (!dir.isEmpty()) {
        return dir;
    }
    const QFileInfo installed(
        QCoreApplication::applicationDirPath() + QStringLiteral("/../share/paperline/fonts"));
    if (installed.isDir()) {
        dir = installed.canonicalFilePath();
    }
#ifdef PAPERLINE_DEV_FONT_DIR
    else {
        dir = QStringLiteral(PAPERLINE_DEV_FONT_DIR);
    }
#endif
    return dir;
}

// Registers every font file of `dir` with Qt; returns how many loaded.
int loadFonts(const QString &dir)
{
    int loaded = 0;
    const QFileInfoList files = QDir(dir).entryInfoList(
        {QStringLiteral("*.ttf"), QStringLiteral("*.otf")}, QDir::Files, QDir::Name);
    for (const QFileInfo &file : files) {
        if (QFontDatabase::addApplicationFont(file.filePath()) >= 0) {
            ++loaded;
        }
    }
    if (loaded == 0) {
        qWarning("paperline: no bundled font could be loaded");
    }
    return loaded;
}

// Shown when another Paperline holds this user's (and data root's) socket but does not answer.
const char kAlreadyRunningQml[] = R"(
import QtQuick
import QtQuick.Controls

Window {
    width: 360
    height: 140
    visible: true
    title: qsTr("Paperline")

    Column {
        anchors.centerIn: parent
        spacing: 16

        Text {
            text: qsTr("Paperline is already running")
            textFormat: Text.PlainText
        }
        Button {
            text: qsTr("Close")
            onClicked: Qt.quit()
        }
    }
}
)";
} // namespace

int main(int argc, char *argv[])
{
    // Task F2a: the performance marks clock starts here, so `main` is time zero. Inert unless
    // PAPERLINE_PERF_MARKS names a file; one that cannot be created leaves the marks off.
    const bool perfOn = paperline::bridge::perf_init();
    if (qEnvironmentVariableIsSet("PAPERLINE_PERF_MARKS") && !perfOn) {
        std::fputs("paperline: PAPERLINE_PERF_MARKS: cannot create the file\n", stderr);
    }
    // G54: file and folder dialogs are the desktop's own, through the XDG desktop portal, unless
    // the user chose a platform theme or this is no desktop session (portaltheme.h). Qt picks the
    // theme while the QGuiApplication is constructed
    // (QGuiApplicationPrivate::createPlatformIntegration), so the variable is set for that moment
    // only: programs Paperline starts (xdg-open, a browser) do not inherit it.
    const bool portalTheme = paperline::wantsPortalTheme(paperline::processEnvironment, argc, argv);
    if (portalTheme) {
        qputenv("QT_QPA_PLATFORMTHEME", "xdgdesktopportal");
    }
    // Taken before the theme asks the portal anything: the guard below trusts only an answer that
    // proves the theme had its own (G54 review M1).
    const QDeadlineTimer portalDeadline = paperline::portalAnswerDeadline();
    QGuiApplication app(argc, argv);
    if (portalTheme) {
        qunsetenv("QT_QPA_PLATFORMTHEME");
    }
    // With the portal theme (asked for here or chosen by the user) but no FileChooser to use, file
    // dialogs are Qt Quick's own (G54 review M2: called here, not left to the static UI library).
    paperline::guardPortalFileDialogs(portalDeadline);
    QGuiApplication::setApplicationName(QStringLiteral("Paperline"));
    // The Cargo workspace version; CMake checks it against project(VERSION) at configure time.
    QGuiApplication::setApplicationVersion(QStringLiteral(PAPERLINE_VERSION));
    QGuiApplication::setDesktopFileName(QStringLiteral("io.github.DanielTylerReece.Paperline"));

    QCommandLineParser parser;
    parser.addHelpOption();
    parser.addVersionOption();
    const QCommandLineOption smokeOption(QStringLiteral("smoke"),
        QStringLiteral(
            "Exit after the main window has rendered its first frame; exit non-zero if it "
            "cannot be created or anything logs a warning, also during teardown (ctest "
            "app_smoke)."));
    const QCommandLineOption dataRootOption(QStringLiteral("data-root"),
        QStringLiteral("Keep settings, caches and logs under <dir> instead of the XDG directories "
                       "(tests, smoke runs; tokens are kept in memory only)."),
        QStringLiteral("dir"));
    // Reserved for the scenario driver (index CA34, Task F2c).
    const QCommandLineOption scenarioOption(QStringLiteral("scenario"),
        QStringLiteral("Run the scenario in <file> (test builds only)."), QStringLiteral("file"));
    const QCommandLineOption scenarioOutOption(QStringLiteral("scenario-out"),
        QStringLiteral("Write the scenario's results to <dir> (test builds only)."),
        QStringLiteral("dir"));
    parser.addOption(smokeOption);
    parser.addOption(dataRootOption);
    parser.addOption(scenarioOption);
    parser.addOption(scenarioOutOption);
    parser.process(app);
    const bool smoke = parser.isSet(smokeOption);
    if (smoke) {
        previousMessageHandler = qInstallMessageHandler(smokeMessageHandler);
    }
    if (parser.isSet(scenarioOption) || parser.isSet(scenarioOutOption)) {
        std::fputs("paperline: no scenario driver in this build\n", stderr);
        return 2;
    }
    const QString dataRoot = parser.value(dataRootOption);

    // One Paperline per user and data root. An instance that is quitting still holds its socket
    // without answering until it exits (engine teardown, core shutdown): when the first one does
    // not answer, try once more to become the first before saying it is running.
    paperline::SingleInstance guard(paperline::SingleInstance::socketPath(dataRoot));
    bool first = guard.listen();
    if (!first) {
        if (guard.notifyRunning(2000)) {
            return EXIT_SUCCESS; // the first instance raises its window
        }
        first = guard.listen();
    }
    if (!first) {
        qCritical("paperline: Paperline is already running");
        if (!smoke) {
            QQmlApplicationEngine notice;
            notice.loadData(QByteArray(kAlreadyRunningQml));
            QGuiApplication::exec();
        }
        return EXIT_FAILURE;
    }

    paperline::bridge::CoreStartConfig cfg;
    cfg.root = rust::String(dataRoot.toStdString());
    cfg.font_dir = rust::String(fontDir().toStdString());
    const paperline::bridge::CoreStartResult started = paperline::bridge::core_start(cfg);
    if (!started.ok) {
        qCritical("paperline: the core did not start: %s", std::string(started.message).c_str());
        return EXIT_FAILURE;
    }
    loadFonts(QString::fromStdString(std::string(cfg.font_dir)));
    QStringList reopenIds;
    for (const rust::String &id : started.reopen) {
        reopenIds.append(QString::fromUtf8(id.data(), static_cast<qsizetype>(id.size())));
    }

    int result = EXIT_FAILURE;
    {
        // Declaration order is destruction order in reverse: windows, then the engine, then the
        // singletons, so no QObject outlives its engine's use and QML deletes none of them.
        BridgeInstances instances;
        // SET-02: the UI follows the system locale unless the Appearance setting names a language.
        // English is the source language; its catalogue carries the plural forms, so it must always
        // be in the resources, and it is the fallback for a language without a catalogue (else
        // plurals would show as "3 page(s)").
        const QString english = QStringLiteral(":/i18n/paperline_en.qm");
        if (!QFile::exists(english)) {
            qWarning("paperline: the English catalogue is missing from the resources");
        }
        QTranslator translator;
        const QString language = instances.settings()->property("language").toString();
        const QLocale locale = language.isEmpty() ? QLocale::system() : QLocale(language);
        if (translator.load(
                locale, QStringLiteral("paperline"), QStringLiteral("_"), QStringLiteral(":/i18n"))
            || translator.load(english)) {
            QCoreApplication::installTranslator(&translator);
        }
        QQmlApplicationEngine engine;
        engine.addImageProvider(QStringLiteral("thumb"), new ThumbnailProvider);
        WindowManager windows(&engine, &instances);
        QObject::connect(instances.library(), &paperline::bridge::LibraryModel::openDocument,
            &windows, &WindowManager::openDocument);
        QObject::connect(
            &engine, &QQmlApplicationEngine::objectCreationFailed, &app,
            [] { QCoreApplication::exit(EXIT_FAILURE); }, Qt::QueuedConnection);
        if (smoke) {
            armSmoke(engine);
        }
        engine.loadFromModule("Paperline", "Main");
        // F2a: the library window is window 0; attached before its first frame (the loop has not
        // run yet).
        if (paperline::PerfMarks::enabled()) {
            if (auto *library = qobject_cast<QQuickWindow *>(engine.rootObjects().value(0))) {
                paperline::PerfMarks::attach(library, 0);
                if (const QScreen *screen = library->screen()) {
                    paperline::PerfMarks::mark(
                        paperline::PerfMarks::Screen, qRound64(screen->refreshRate() * 1000.0));
                }
            }
        }
        QObject::connect(&guard, &paperline::SingleInstance::raiseRequested, &engine, [&engine] {
            if (auto *window = qobject_cast<QWindow *>(engine.rootObjects().value(0))) {
                window->show();
                window->raise();
                window->requestActivate();
            }
        });
        if (!smoke) {
            // After the first frame is queued (P1): spec §13.2 step 3.
            QTimer::singleShot(0, &windows, [&windows, reopenIds] { windows.reopen(reopenIds); });
        }
        QObject::connect(&app, &QCoreApplication::aboutToQuit, &windows, &WindowManager::saveAll);
        result = QGuiApplication::exec();
        // F2a: no frame follows; everything marked so far is written before the teardown (2 s in
        // all). A flush that fails (a write error such as a full disk, or a writer that does not
        // answer) leaves an incomplete file: said on stderr, without the path.
        if (paperline::PerfMarks::enabled()) {
            paperline::PerfMarks::mark(paperline::PerfMarks::Quit);
            if (!paperline::bridge::perf_flush(2000)) {
                std::fputs(
                    "paperline: PAPERLINE_PERF_MARKS: the marks file is incomplete\n", stderr);
            }
        }
    } // windows, engine and singletons are destroyed here, still under the smoke message handler

    paperline::bridge::core_shutdown(); // P23

    if (smoke && smokeFailed) {
        qCritical("paperline --smoke: failed, see the messages above");
        return EXIT_FAILURE;
    }
    return result;
}
