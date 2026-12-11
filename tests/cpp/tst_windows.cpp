// SPDX-License-Identifier: AGPL-3.0-or-later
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
