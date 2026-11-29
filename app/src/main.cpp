// SPDX-License-Identifier: AGPL-3.0-or-later
#include <QtCore/QCommandLineOption>
#include <QtCore/QCommandLineParser>
#include <QtCore/QCoreApplication>
#include <QtCore/QMetaObject>
#include <QtCore/QObject>
#include <QtCore/QString>
#include <QtCore/QUrl>
#include <QtCore/QtLogging>
#include <QtGui/QGuiApplication>
#include <QtQml/QQmlApplicationEngine>
#include <QtQml/qqmlextensionplugin.h>
#include <QtQuick/QQuickWindow>

#include <atomic>
#include <cstdlib>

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
            // The first frame also runs PageCanvas::updatePaintNode.
            QObject::connect(
                window, &QQuickWindow::frameSwapped, &engine,
                [] { queueExit(smokeFailed ? EXIT_FAILURE : EXIT_SUCCESS); },
                Qt::SingleShotConnection);
        });
}
} // namespace

int main(int argc, char *argv[])
{
    QGuiApplication app(argc, argv);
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
    parser.addOption(smokeOption);
    parser.process(app);
    const bool smoke = parser.isSet(smokeOption);
    if (smoke) {
        previousMessageHandler = qInstallMessageHandler(smokeMessageHandler);
    }

    int result = EXIT_FAILURE;
    {
        QQmlApplicationEngine engine;
        QObject::connect(
            &engine, &QQmlApplicationEngine::objectCreationFailed, &app,
            [] { QCoreApplication::exit(EXIT_FAILURE); }, Qt::QueuedConnection);
        if (smoke) {
            armSmoke(engine);
        }
        engine.loadFromModule("Paperline", "Main");
        result = QGuiApplication::exec();
    } // the engine and the window are destroyed here, still under the smoke message handler

    if (smoke && smokeFailed) {
        qCritical("paperline --smoke: failed, see the messages above");
        return EXIT_FAILURE;
    }
    return result;
}
