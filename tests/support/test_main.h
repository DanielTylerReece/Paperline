// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once

#include <QtCore/QDir>
#include <QtCore/QFile>
#include <QtCore/QStringList>
#include <QtCore/QTemporaryDir>
#include <QtCore/QTranslator>
#include <QtGui/QFontDatabase>
#include <QtGui/QGuiApplication>
#include <QtQml/qqmlextensionplugin.h>
#include <QtTest/QTest>

#include <memory>
#include <string>

#include "bridgeinstances.h"
#include "pl_bridge/src/ffi_core.cxxqt.h"

#ifndef PAPERLINE_TEST_MAIN_NO_IMPORTS
Q_IMPORT_QML_PLUGIN(PaperlinePlugin)
Q_IMPORT_QML_PLUGIN(Paperline_StylePlugin)
#endif

// A core started in a temporary root (test seams on), plus the bridge singletons (Task E1). Tests
// never touch the real XDG directories, the network or a tablet: the core's data lives under the
// root, and so do Qt's own caches (QML disk cache, RHI pipeline and shader caches), because
// $XDG_CACHE_HOME points there before any QML engine or window exists.
class TestCore
{
public:
    explicit TestCore(bool withInstances = true)
    {
        s_current = this;
        if (!m_root.isValid()) {
            qFatal("TestCore: no temporary directory");
        }
        qputenv("XDG_CACHE_HOME", QFile::encodeName(m_root.path() + QStringLiteral("/qt-cache")));
        paperline::bridge::CoreStartConfig cfg;
        cfg.root = rust::String(m_root.path().toStdString());
        cfg.font_dir = rust::String(std::string(PAPERLINE_DEV_FONT_DIR));
        const auto started = paperline::bridge::core_start(cfg);
        if (!started.ok) {
            qFatal("TestCore: core_start failed: %s", std::string(started.message).c_str());
        }
        if (withInstances) {
            m_instances = std::make_unique<BridgeInstances>();
        }
        // The bundled fonts (E1 Step 8), so QML tests and goldens see the same families as the app
        // (Task E2).
        const QDir fonts(QString::fromUtf8(PAPERLINE_DEV_FONT_DIR));
        const QStringList fontFiles
            = fonts.entryList({QStringLiteral("*.ttf"), QStringLiteral("*.otf")}, QDir::Files);
        if (fontFiles.isEmpty()) {
            qFatal("TestCore: no bundled font in %s", PAPERLINE_DEV_FONT_DIR);
        }
        for (const QString &file : fontFiles) {
            if (QFontDatabase::addApplicationFont(fonts.filePath(file)) < 0) {
                qFatal("TestCore: could not load %s", qPrintable(file));
            }
        }
        // The English catalogue (plural forms), as main.cpp installs it, so tests see "3 pages",
        // not "3 page(s)".
        if (!m_translator.load(QStringLiteral(":/i18n/paperline_en.qm"))) {
            qFatal("TestCore: the English catalogue is missing from the resources");
        }
        QCoreApplication::installTranslator(&m_translator);
    }
    ~TestCore()
    {
        m_instances.reset();
        paperline::bridge::core_shutdown();
        s_current = nullptr;
    }
    TestCore(const TestCore &) = delete;
    TestCore &operator=(const TestCore &) = delete;
    BridgeInstances *instances() const
    {
        return m_instances.get();
    }
    QString root() const
    {
        return m_root.path();
    }
    // The one TestCore of the run (Task E16: a test reaches its bridge instances through it), or
    // null outside its lifetime.
    static TestCore *current()
    {
        return s_current;
    }

private:
    static inline TestCore *s_current = nullptr;
    QTranslator m_translator; // declared first, destroyed last
    QTemporaryDir m_root;
    std::unique_ptr<BridgeInstances> m_instances;
};

// Offscreen unless the caller set a platform. `TestCore` lives for the whole run.
#define PAPERLINE_TEST_MAIN_WITH(TestClass, withInstances)                                         \
    int main(int argc, char **argv)                                                                \
    {                                                                                              \
        if (qEnvironmentVariableIsEmpty("QT_QPA_PLATFORM")) {                                      \
            qputenv("QT_QPA_PLATFORM", "offscreen");                                               \
        }                                                                                          \
        QGuiApplication app(argc, argv);                                                           \
        TestCore core(withInstances);                                                              \
        TestClass test;                                                                            \
        return QTest::qExec(&test, argc, argv);                                                    \
    }
#define PAPERLINE_TEST_MAIN(TestClass) PAPERLINE_TEST_MAIN_WITH(TestClass, true)

// Pixel tests: real rendering only under scripts/test-gpu.sh (PAPERLINE_UNDER_XVFB=1); otherwise
// offscreen, and the test's initTestCase skips (offscreen never draws custom geometry, M0 gotcha).
#define PAPERLINE_GPU_TEST_MAIN(TestClass)                                                         \
    int main(int argc, char **argv)                                                                \
    {                                                                                              \
        const bool gpu = qEnvironmentVariable("PAPERLINE_UNDER_XVFB") == QLatin1String("1");       \
        if (!gpu) {                                                                                \
            qputenv("QT_QPA_PLATFORM", "offscreen");                                               \
        }                                                                                          \
        QGuiApplication app(argc, argv);                                                           \
        TestCore core;                                                                             \
        TestClass test;                                                                            \
        test.setProperty("gpu", gpu);                                                              \
        return QTest::qExec(&test, argc, argv);                                                    \
    }
