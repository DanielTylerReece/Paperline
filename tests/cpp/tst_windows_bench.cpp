// SPDX-License-Identifier: AGPL-3.0-or-later
#include <QtQml/QQmlApplicationEngine>
#include <QtQuick/QQuickWindow>

#include "pl_bridge/src/ffi_core.cxxqt.h"
#include "pl_bridge/src/library.cxxqt.h"
#include "test_main.h"
#include "windows.h"

// One QBENCHMARK slot per public method of WindowManager (M0 N5: each asserts its result). Run with
// -iterations 1 (ctest label bench); the methods that open or close windows measure the O(1) focus
// path or re-open inside the loop, so every iteration starts from the same state.
class BenchWindows : public QObject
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
        // A root window for showLibrary.
        m_engine.loadData("import QtQuick\nWindow { width: 200; height: 100 }");
        QCOMPARE(m_engine.rootObjects().size(), 1);
        m_windows = std::make_unique<WindowManager>(&m_engine, nullptr);
        m_windows->openDocument(docAt(0));
        m_windows->openDocument(docAt(1));
        QCOMPARE(m_windows->openCount(), 2);
    }

    void cleanupTestCase()
    {
        m_windows.reset();
    }

    void bench_create_returns_the_instance()
    {
        WindowManager *made = nullptr;
        QBENCHMARK {
            made = WindowManager::create(&m_engine, &m_engine);
        }
        QCOMPARE(made, m_windows.get());
    }

    void bench_instance()
    {
        WindowManager *found = nullptr;
        QBENCHMARK {
            found = WindowManager::instance();
        }
        QCOMPARE(found, m_windows.get());
    }

    void bench_open_document_of_an_open_document_focuses_it()
    {
        const QString doc = docAt(0);
        QBENCHMARK {
            m_windows->openDocument(doc);
        }
        QCOMPARE(m_windows->openCount(), 2);
    }

    void bench_show_library()
    {
        auto *root = qobject_cast<QWindow *>(m_engine.rootObjects().value(0));
        QVERIFY(root != nullptr);
        QBENCHMARK {
            m_windows->showLibrary();
        }
        QVERIFY(root->isVisible());
    }

    void bench_open_count()
    {
        int count = 0;
        QBENCHMARK {
            count = m_windows->openCount();
        }
        QCOMPARE(count, 2);
    }

    void bench_window_for()
    {
        const QString doc = docAt(1);
        QQuickWindow *window = nullptr;
        QBENCHMARK {
            window = m_windows->windowFor(doc);
        }
        QVERIFY(window != nullptr);
    }

    void bench_session_for()
    {
        const QString doc = docAt(1);
        QObject *session = nullptr;
        QBENCHMARK {
            session = m_windows->sessionFor(doc);
        }
        QVERIFY(qobject_cast<paperline::bridge::DocumentSession *>(session) != nullptr);
    }

    void bench_save_all_with_two_windows()
    {
        QBENCHMARK {
            m_windows->saveAll();
        }
        const QString doc = docAt(0);
        QTRY_VERIFY(!QString::fromStdString(
            std::string(paperline::bridge::core_window_geometry(rust::Str(doc.toStdString()))))
                .isEmpty());
    }

    void bench_reopen_of_an_open_id()
    {
        const QStringList ids{docAt(0)};
        QBENCHMARK {
            m_windows->reopen(ids);
        }
        QCOMPARE(m_windows->openCount(), 2);
    }

    void bench_fit_to_screens_of_a_window_whose_monitor_went_away()
    {
        const QList<QRect> screens{QRect(0, 0, 1920, 1080), QRect(1920, 0, 1280, 1024)};
        QRect fitted;
        QBENCHMARK {
            fitted = WindowManager::fitToScreens(QRect(5000, 3000, 1000, 900), screens);
        }
        QCOMPARE(fitted, QRect(920, 180, 1000, 900));
    }

    void bench_close_all()
    {
        const QString doc = docAt(2);
        QBENCHMARK {
            m_windows->openDocument(doc);
            m_windows->closeAll();
        }
        QCOMPARE(m_windows->openCount(), 0);
    }

    // E17: a manager becomes instance() when constructed, and its destruction leaves no instance,
    // as after main()'s teardown. The fixture's manager is then made anew with the documents the
    // old one had open, so the slots after this one, in any order, find it as instance() (E17 fix
    // round 1, review M4).
    void bench_constructor()
    {
        bool current = true;
        QBENCHMARK {
            WindowManager made(&m_engine, nullptr);
            current = current && WindowManager::instance() == &made && made.openCount() == 0;
        }
        QVERIFY(current);
        QVERIFY(WindowManager::instance() == nullptr);
        QStringList open;
        for (int row = 0; row < 3; ++row) {
            if (m_windows->windowFor(docAt(row)) != nullptr) {
                open << docAt(row);
            }
        }
        QCOMPARE(open.size(), m_windows->openCount());
        m_windows = std::make_unique<WindowManager>(&m_engine, nullptr);
        for (const QString &doc : std::as_const(open)) {
            m_windows->openDocument(doc);
        }
        QCOMPARE(m_windows->openCount(), open.size());
        QCOMPARE(WindowManager::instance(), m_windows.get());
    }
};

PAPERLINE_TEST_MAIN(BenchWindows)
#include "tst_windows_bench.moc"
