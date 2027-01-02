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

#ifdef PAPERLINE_HAS_SCENARIO
// Task F2c: the scenario driver, in test-seams builds only (app/CMakeLists.txt).
#include <memory>
#include <optional>

#include "scenario/scenariofile.h"
#include "scenario/scenariorunner.h"

namespace {
// `--scenario <file> --scenario-out <dir>`, read from argv before anything else: the driver turns
// the marks on before perf_init, and a usage error needs no display (no QGuiApplication yet). The
// forms QCommandLineParser takes: `--name value` and `--name=value`, the last one counting;
// `--data-root` takes the next word as its value; `--` ends the options. Prints the reason and
// returns 2 when the run cannot start (the file and the directory are never printed), else 0, with
// *scenario set when one was asked for; then PAPERLINE_PERF_MARKS names <dir>/marks.jsonl unless it
// was set.
int prepareScenario(int argc, char **argv,
    std::optional<paperline::scenario::ScenarioFile> *scenario, QString *outDir)
{
    const auto refuse = [](const char *reason) {
        std::fprintf(stderr, "paperline: scenario: %s\n", reason);
        return 2;
    };
    const QByteArray fileEq("--scenario=");
    const QByteArray dirEq("--scenario-out=");
    bool asked = false;
    QString file;
    QString dir;
    for (int i = 1; i < argc; ++i) {
        const QByteArray arg(argv[i]);
        if (arg == "--") {
            break;
        }
        if (arg == "--data-root") {
            ++i;
        } else if (arg == "--scenario" || arg == "--scenario-out") {
            if (i + 1 >= argc) {
                return refuse(arg == "--scenario" ? "--scenario needs a file"
                                                  : "--scenario-out needs a directory");
            }
            const QString value = QFile::decodeName(argv[++i]);
            if (arg == "--scenario") {
                file = value;
            } else {
                dir = value;
            }
            asked = true;
        } else if (arg.startsWith(fileEq)) {
            file = QFile::decodeName(arg.mid(fileEq.size()));
            asked = true;
        } else if (arg.startsWith(dirEq)) {
            dir = QFile::decodeName(arg.mid(dirEq.size()));
            asked = true;
        }
    }
    if (!asked) {
        return 0;
    }
    if (file.isEmpty()) {
        return refuse("--scenario needs a file");
    }
    if (dir.isEmpty()) {
        return refuse("--scenario-out needs a directory");
    }
    QFile in(file);
    if (!in.open(QIODevice::ReadOnly)) {
        return refuse("cannot read the file");
    }
    QString error;
    std::optional<paperline::scenario::ScenarioFile> parsed = paperline::scenario::parseScenario(
        in.read(paperline::scenario::kMaxFileBytes + 1), &error);
    if (!parsed) {
        return refuse(qPrintable(error));
    }
    if (!QDir().mkpath(dir)) {
        return refuse("cannot create the output directory");
    }
    if (!qEnvironmentVariableIsSet("PAPERLINE_PERF_MARKS")) {
        qputenv("PAPERLINE_PERF_MARKS",
            QFile::encodeName(QDir(dir).filePath(QStringLiteral("marks.jsonl"))));
    }
    *scenario = std::move(parsed);
    *outDir = std::move(dir);
    return 0;
}
} // namespace
#endif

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
#ifdef PAPERLINE_HAS_SCENARIO
    // Task F2c: before perf_init and QGuiApplication (prepareScenario).
    std::optional<paperline::scenario::ScenarioFile> scenario;
    QString scenarioOut;
    if (const int refused = prepareScenario(argc, argv, &scenario, &scenarioOut); refused != 0) {
        return refused;
    }
#endif
    // Task F2a: the performance marks clock starts here, so `main` is time zero. Inert unless
    // PAPERLINE_PERF_MARKS names a file; one that cannot be created leaves the marks off.
    const bool perfOn = paperline::bridge::perf_init();
    if (qEnvironmentVariableIsSet("PAPERLINE_PERF_MARKS") && !perfOn) {
        std::fputs("paperline: PAPERLINE_PERF_MARKS: cannot create the file\n", stderr);
    }
#ifdef PAPERLINE_HAS_SCENARIO
    if (scenario && !perfOn) {
        std::fputs("paperline: scenario: needs the performance marks\n", stderr);
        return 2;
    }
#endif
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
#ifndef PAPERLINE_HAS_SCENARIO
    if (parser.isSet(scenarioOption) || parser.isSet(scenarioOutOption)) {
        std::fputs("paperline: no scenario driver in this build\n", stderr);
        return 2;
    }
#else
    // Task F2c: --smoke exits 0 after one frame, which would end a scenario without its result.
    if (smoke && scenario) {
        std::fputs("paperline: scenario: --smoke and --scenario exclude each other\n", stderr);
        return 2;
    }
#endif
    const QString dataRoot = parser.value(dataRootOption);

    // One Paperline per user and data root. An instance that is quitting still holds its socket
    // without answering until it exits (engine teardown, core shutdown): when the first one does
    // not answer, try once more to become the first before saying it is running.
    paperline::SingleInstance guard(paperline::SingleInstance::socketPath(dataRoot));
    bool first = guard.listen();
#ifdef PAPERLINE_HAS_SCENARIO
    // Task F2c: a scenario run's exit status is its result, so it neither raises the other
    // instance (exit 0 with no result.json) nor waits on the "already running" notice.
    if (!first && scenario) {
        std::fputs("paperline: scenario: another instance holds this data root\n", stderr);
        return 2;
    }
#endif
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
#ifdef PAPERLINE_HAS_SCENARIO
        // Task F2c: the scenario runs once the library window exists; its end is the exit status
        // (0 every step passed, 3 one failed). Declared after the windows, so it goes first.
        int scenarioExit = -1; // the runner's verdict, as finished() carried it (G93)
        std::unique_ptr<paperline::scenario::ScenarioRunner> runner;
        if (scenario) {
            if (auto *library = qobject_cast<QQuickWindow *>(engine.rootObjects().value(0))) {
                runner = std::make_unique<paperline::scenario::ScenarioRunner>(
                    std::move(*scenario), scenarioOut, &instances, library);
                QObject::connect(runner.get(), &paperline::scenario::ScenarioRunner::finished, &app,
                    [&scenarioExit](int code) {
                        scenarioExit = code;
                        QCoreApplication::exit(code);
                    });
                runner->start();
            } else {
                std::fputs("paperline: scenario: the main window was not created\n", stderr);
                queueExit(EXIT_FAILURE);
            }
        }
#endif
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
#ifdef PAPERLINE_HAS_SCENARIO
        // Task F2c: the app quit before the scenario ended (its window closed, Quit): the result
        // says so and the run exits 3 (0 when every step had passed: ScenarioRunner::abort), never
        // 0 without a result.json. The exit status is the runner's own verdict, never exec()'s (a
        // stray exit() in the runner's last event-loop pass), so it agrees with result.json (G93).
        if (runner) {
            if (!runner->isOver()) {
                runner->abort(QStringLiteral("scenario: the app quit before the scenario ended"));
            }
            result = scenarioExit >= 0 ? scenarioExit : 3;
        }
#endif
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
