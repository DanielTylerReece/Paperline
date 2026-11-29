// SPDX-License-Identifier: AGPL-3.0-or-later
#include <QtCore/QCoreApplication>
#include <QtCore/QObject>
#include <QtQml/qqmlextensionplugin.h>
#include <QtQuickTest/quicktest.h>

Q_IMPORT_QML_PLUGIN(PaperlinePlugin)
Q_IMPORT_QML_PLUGIN(Paperline_StylePlugin)

// Hands tst_main.qml the Cargo workspace version as Qt.application.version. PAPERLINE_VERSION is
// the version CMake read with cargo metadata, so the test pins AppInfo.version to Cargo.toml
// instead of to a copy of the number.
class Setup : public QObject
{
    Q_OBJECT

public slots:
    void applicationAvailable()
    {
        QCoreApplication::setApplicationVersion(QStringLiteral(PAPERLINE_VERSION));
    }
};

QUICK_TEST_MAIN_WITH_SETUP(paperline_qml, Setup)

#include "tst_qml.moc"
