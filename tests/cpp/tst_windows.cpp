// SPDX-License-Identifier: AGPL-3.0-or-later
#include <QtCore/QRegularExpression>
#include <QtGui/QGuiApplication>
#include <QtGui/QScreen>
#include <QtQml/QQmlApplicationEngine>
#include <QtQuick/QQuickWindow>

#include "pl_bridge/src/ffi_core.cxxqt.h"
#include "pl_bridge/src/library.cxxqt.h"
#include "test_main.h"
#include "windows.h"

// One window per document, title, minimum size, geometry persistence, reopen (LIB-13, VIEW-14).
class TestWindows : public QObject
{
    Q_OBJECT

    QQmlApplicationEngine m_engine;
    std::unique_ptr<WindowManager> m_windows;

    QString docAt(int row) const
    {
        auto *model = paperline::bridge::LibraryModelBase::instance();
        return model->data(model->index(row, 0, {}), Qt::UserRole + 1).toString();
    }

private slots:
    void initTestCase()
    {
        QVERIFY(paperline::bridge::seam_library(3, 3, 0, 0, 0));
        QTRY_VERIFY_WITH_TIMEOUT(
            paperline::bridge::LibraryModelBase::instance()->rowCount({}) == 3, 10000);
        m_windows = std::make_unique<WindowManager>(&m_engine, nullptr);
    }

    void opening_twice_focuses_the_same_window()
    {
        // The offscreen platform warns on raise(); the manager does not call it there.
        QTest::failOnWarning(QRegularExpression(QStringLiteral("raise")));
        m_windows->openDocument(docAt(0));
        m_windows->openDocument(docAt(0));
        QCOMPARE(m_windows->openCount(), 1);
        m_windows->openDocument(docAt(1));
        QCOMPARE(m_windows->openCount(), 2);
    }

    void the_window_has_the_title_and_minimum_size()
    {
        const auto windows = m_windows->findChildren<QQuickWindow *>();
        QVERIFY(!windows.isEmpty());
        QQuickWindow *w = windows.first();
        QTRY_VERIFY_WITH_TIMEOUT(
            w->title().startsWith(QStringLiteral("Paperline — ")) && w->title().size() > 12, 10000);
        QCOMPARE(
            w->minimumSize(), QSize(WindowManager::kMinimumWidth, WindowManager::kMinimumHeight));
    }

    void geometry_is_saved_and_restored()
    {
        const QString doc = docAt(2);
        m_windows->openDocument(doc);
        auto *w = m_windows->windowFor(doc);
        QVERIFY(w != nullptr);
        QVERIFY(qobject_cast<paperline::bridge::DocumentSession *>(m_windows->sessionFor(doc))
            != nullptr);
        QCOMPARE(m_windows->sessionFor(QStringLiteral("not-open")), nullptr);
        w->setGeometry(100, 120, 1000, 900);
        m_windows->saveAll();
        // The settings actor applies writes asynchronously (core_set_window_geometry only
        // enqueues).
        QTRY_COMPARE(QString::fromStdString(std::string(
                         paperline::bridge::core_window_geometry(rust::Str(doc.toStdString())))),
            QStringLiteral("100,120,1000,900"));
        w->close();
        QTRY_VERIFY(m_windows->windowFor(doc) == nullptr);
        m_windows->openDocument(doc);
        QCOMPARE(m_windows->windowFor(doc)->size(), QSize(1000, 900));
    }

    void a_saved_geometry_is_fitted_to_the_screens()
    {
        const QList<QRect> screens{QRect(0, 0, 1920, 1080), QRect(1920, 0, 1280, 1024)};
        const auto fit = [&screens](const QRect &saved) {
            return WindowManager::fitToScreens(saved, screens);
        };
        // On a screen: kept, on either screen.
        QCOMPARE(fit(QRect(100, 120, 1000, 900)), QRect(100, 120, 1000, 900));
        QCOMPARE(fit(QRect(2000, 50, 900, 700)), QRect(2000, 50, 900, 700));
        // Its monitor went away: onto the primary screen, with its size.
        QCOMPARE(fit(QRect(5000, 3000, 1000, 900)), QRect(920, 180, 1000, 900));
        QCOMPARE(fit(QRect(-3000, -2000, 1000, 900)), QRect(0, 0, 1000, 900));
        // Partly off the screen it is mostly on: pulled inside that screen.
        QCOMPARE(fit(QRect(2800, 100, 900, 700)), QRect(2300, 100, 900, 700));
        // Larger than its screen: no larger than the screen.
        QCOMPARE(fit(QRect(10, 10, 2500, 1500)), QRect(0, 0, 1920, 1080));
        // A screen smaller than the minimum: the minimum, the top-left corner on the screen.
        QCOMPARE(WindowManager::fitToScreens(QRect(0, 0, 900, 700), {QRect(0, 0, 800, 600)}),
            QRect(0, 0, WindowManager::kMinimumWidth, WindowManager::kMinimumHeight));
        // No screen at all: as saved.
        QCOMPARE(WindowManager::fitToScreens(QRect(5, 6, 900, 700), {}), QRect(5, 6, 900, 700));
    }

    void a_window_whose_monitor_went_away_opens_on_a_screen()
    {
        // The test's two screens (tst_windows-screens.json).
        QCOMPARE(QGuiApplication::screens().size(), 2);
        QCOMPARE(QGuiApplication::primaryScreen()->availableGeometry(), QRect(0, 0, 1920, 1080));
        const QString doc = docAt(1);
        if (QQuickWindow *open = m_windows->windowFor(doc)) {
            open->close();
            QTRY_VERIFY(m_windows->windowFor(doc) == nullptr);
        }
        const std::string id = doc.toStdString();
        const auto saved = [&id] {
            return QString::fromStdString(
                std::string(paperline::bridge::core_window_geometry(rust::Str(id))));
        };
        // Saved on a monitor to the right of the second screen, which is gone now.
        paperline::bridge::core_set_window_geometry(rust::Str(id), rust::Str("5000,3000,1000,900"));
        QTRY_COMPARE(saved(), QStringLiteral("5000,3000,1000,900"));
        m_windows->openDocument(doc);
        QCOMPARE(m_windows->windowFor(doc)->geometry(), QRect(920, 180, 1000, 900));
        // Positive control: one saved on the second screen opens there.
        m_windows->windowFor(doc)->close();
        QTRY_VERIFY(m_windows->windowFor(doc) == nullptr);
        paperline::bridge::core_set_window_geometry(rust::Str(id), rust::Str("2000,50,900,700"));
        QTRY_COMPARE(saved(), QStringLiteral("2000,50,900,700"));
        m_windows->openDocument(doc);
        QCOMPARE(m_windows->windowFor(doc)->geometry(), QRect(2000, 50, 900, 700));
    }

    void the_open_set_is_saved_for_reopen()
    {
        m_windows->saveAll();
        m_windows->closeAll();
        QCOMPARE(m_windows->openCount(), 0);
        m_windows->reopen({docAt(0), QStringLiteral("not-a-uuid")});
        QCOMPARE(m_windows->openCount(), 1);
    }
};

PAPERLINE_TEST_MAIN(TestWindows)
#include "tst_windows.moc"
