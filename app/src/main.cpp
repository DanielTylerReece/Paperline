// SPDX-License-Identifier: AGPL-3.0-or-later
#include <QtCore/QCommandLineOption>
#include <QtCore/QCommandLineParser>
#include <QtCore/QCoreApplication>
#include <QtCore/QList>
#include <QtCore/QMetaObject>
#include <QtCore/QObject>
#include <QtCore/QUrl>
#include <QtCore/QtLogging>
#include <QtGui/QGuiApplication>
#include <QtQml/QQmlApplicationEngine>
#include <QtQml/QQmlError>
#include <QtQml/qqmlextensionplugin.h>
#include <QtQuick/QQuickWindow>

#include <cstdlib>

Q_IMPORT_QML_PLUGIN(PaperlinePlugin)
Q_IMPORT_QML_PLUGIN(Paperline_StylePlugin)

namespace {
// exit() is ignored before exec() runs, and loadFromModule() reports synchronously: queue it.
void queueExit(int code)
{
    QMetaObject::invokeMethod(
        QCoreApplication::instance(), [code] { QCoreApplication::exit(code); },
        Qt::QueuedConnection);
}
} // namespace

int main(int argc, char *argv[])
{
    QGuiApplication app(argc, argv);
    QGuiApplication::setApplicationName(QStringLiteral("Paperline"));
    QGuiApplication::setDesktopFileName(QStringLiteral("io.github.DanielTylerReece.Paperline"));

    QCommandLineParser parser;
    parser.addHelpOption();
    const QCommandLineOption smokeOption(QStringLiteral("smoke"),
        QStringLiteral(
            "Exit after the main window has rendered its first frame; exit non-zero if it "
            "cannot be created or QML reports any warning (ctest app_smoke)."));
    parser.addOption(smokeOption);
    parser.process(app);

    // Declared before the engine, which can still report warnings while it is destroyed.
    bool smokeFailed = false;
    QQmlApplicationEngine engine;
    QObject::connect(
        &engine, &QQmlApplicationEngine::objectCreationFailed, &app,
        [] { QCoreApplication::exit(EXIT_FAILURE); }, Qt::QueuedConnection);
    if (parser.isSet(smokeOption)) {
        QObject::connect(
            &engine, &QQmlEngine::warnings, &app, [&smokeFailed](const QList<QQmlError> &warnings) {
                qCritical("paperline --smoke: QML reported %lld warning(s)",
                    static_cast<long long>(warnings.size()));
                smokeFailed = true;
                queueExit(EXIT_FAILURE);
            });
        QObject::connect(&engine, &QQmlApplicationEngine::objectCreated, &app,
            [&app, &smokeFailed](QObject *root, const QUrl &) {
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
                // The first frame also runs PageCanvas::updatePaintNode.
                QObject::connect(
                    window, &QQuickWindow::frameSwapped, &app,
                    [&smokeFailed] { queueExit(smokeFailed ? EXIT_FAILURE : EXIT_SUCCESS); },
                    Qt::SingleShotConnection);
            });
    }
    engine.loadFromModule("Paperline", "Main");
    return QGuiApplication::exec();
}
