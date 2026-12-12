// SPDX-License-Identifier: AGPL-3.0-or-later
#include <QtQml/QQmlComponent>
#include <QtQml/QQmlEngine>
#include <QtQuick/QQuickItem>
#include <QtQuick/QQuickWindow>
#include <QtQuick/QSGRendererInterface>

#include "test_main.h"

// Proves the pixel-test harness (scripts/test-gpu.sh): a hardware-style RHI backend draws, and a
// grab returns the drawn pixels. Every later pixel test relies on this.
class TestGpuSmoke : public QObject
{
    Q_OBJECT

private slots:
    void initTestCase()
    {
        if (!property("gpu").toBool()) {
            QSKIP("pixel tests run under scripts/test-gpu.sh");
        }
    }

    void a_red_rectangle_grabs_red_through_rhi()
    {
        QQmlEngine engine;
        QQmlComponent component(&engine);
        component.setData(
            "import QtQuick\nRectangle { width: 64; height: 64; color: \"#ff0000\" }", QUrl());
        std::unique_ptr<QQuickItem> item(qobject_cast<QQuickItem *>(component.create()));
        QVERIFY2(item != nullptr, qPrintable(component.errorString()));
        QQuickWindow window;
        window.resize(64, 64);
        item->setParentItem(window.contentItem());
        window.show();
        QVERIFY(QTest::qWaitForWindowExposed(&window));
        const QImage image = window.grabWindow();
        QCOMPARE(image.pixelColor(32, 32), QColor(255, 0, 0));
        // The backend scripts/test-gpu.sh asked for, not a fallback (and never the software
        // renderer).
        const QByteArray requested = qgetenv("QSG_RHI_BACKEND");
        const auto api = window.rendererInterface()->graphicsApi();
        if (requested == "vulkan") {
            QCOMPARE(api, QSGRendererInterface::Vulkan);
        } else if (requested == "opengl") {
            QCOMPARE(api, QSGRendererInterface::OpenGL);
        } else {
            QFAIL(qPrintable(QStringLiteral("QSG_RHI_BACKEND must be vulkan or opengl, not '%1'")
                    .arg(QString::fromLatin1(requested))));
        }
    }
};

PAPERLINE_GPU_TEST_MAIN(TestGpuSmoke)
#include "tst_gpu_smoke.moc"
