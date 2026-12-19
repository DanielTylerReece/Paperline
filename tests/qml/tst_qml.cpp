// SPDX-License-Identifier: AGPL-3.0-or-later
#include <QtCore/QCoreApplication>
#include <QtCore/QObject>
#include <QtQml/QQmlEngine>
#include <QtQml/qqmlextensionplugin.h>
#include <QtQuickTest/quicktest.h>

#include <memory>

// tst_qml defines its own main (QUICK_TEST_MAIN_WITH_SETUP) and imports the plugins itself.
#define PAPERLINE_TEST_MAIN_NO_IMPORTS
#include "test_main.h"
#include "thumbprovider.h"
#include "windows.h"

Q_IMPORT_QML_PLUGIN(PaperlinePlugin)
Q_IMPORT_QML_PLUGIN(Paperline_StylePlugin)
Q_IMPORT_QML_PLUGIN(Paperline_TestSeamsPlugin)

// Hands tst_main.qml the Cargo workspace version as Qt.application.version. PAPERLINE_VERSION is
// the version CMake read with cargo metadata, so the test pins AppInfo.version to Cargo.toml
// instead of to a copy of the number. Then starts a core in a temporary root with the bridge
// singletons (TestCore), and gives every QML test engine the thumbnail provider and a
// WindowManager, as main.cpp does.
class Setup : public QObject
{
    Q_OBJECT

public slots:
    void applicationAvailable()
    {
        QCoreApplication::setApplicationVersion(QStringLiteral(PAPERLINE_VERSION));
        m_core = std::make_unique<TestCore>();
    }

    void qmlEngineAvailable(QQmlEngine *engine)
    {
        engine->addImageProvider(QStringLiteral("thumb"), new ThumbnailProvider);
        m_windows.reset();
        m_windows = std::make_unique<WindowManager>(engine, m_core->instances());
    }

    void cleanupTestCase()
    {
        m_windows.reset();
        m_core.reset();
    }

private:
    std::unique_ptr<TestCore> m_core;
    std::unique_ptr<WindowManager> m_windows;
};

QUICK_TEST_MAIN_WITH_SETUP(paperline_qml, Setup)

#include "tst_qml.moc"
