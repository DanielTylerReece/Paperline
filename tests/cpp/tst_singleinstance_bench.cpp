// SPDX-License-Identifier: AGPL-3.0-or-later
#include <QtCore/QFile>
#include <QtCore/QTemporaryDir>

#include "singleinstance.h"
#include "test_main.h"

using paperline::SingleInstance;

// One QBENCHMARK slot per public method of SingleInstance (index "Benchmarks"); each checks its
// result. $XDG_RUNTIME_DIR points at a private temporary directory for the whole run.
class BenchSingleInstance : public QObject
{
    Q_OBJECT

    QTemporaryDir m_runtime;
    QTemporaryDir m_root;

private slots:
    void initTestCase()
    {
        QVERIFY(m_runtime.isValid() && m_root.isValid());
        // For the rest of this benchmark process.
        qputenv("XDG_RUNTIME_DIR", QFile::encodeName(m_runtime.path()));
    }

    void construct_and_destroy()
    {
        const QString path = SingleInstance::socketPath(m_root.path());
        QBENCHMARK {
            SingleInstance guard(path);
            QVERIFY(guard.parent() == nullptr);
        }
    }

    void socketPath()
    {
        QString path;
        QBENCHMARK {
            path = SingleInstance::socketPath(m_root.path());
        }
        QVERIFY(path.startsWith(m_runtime.path() + QLatin1Char('/')));
        QVERIFY(path.endsWith(QStringLiteral(".sock")));
    }

    void listen()
    {
        const QString path = SingleInstance::socketPath(m_root.path());
        bool first = false;
        QBENCHMARK {
            SingleInstance guard(path);
            first = guard.listen();
        }
        QVERIFY(first);
    }

    void notifyRunning()
    {
        const QString path = SingleInstance::socketPath(m_root.path());
        SingleInstance first(path);
        QVERIFY(first.listen());
        SingleInstance second(path);
        bool answered = false;
        QBENCHMARK {
            answered = second.notifyRunning(2000);
        }
        QVERIFY(answered);
    }
};

PAPERLINE_TEST_MAIN_WITH(BenchSingleInstance, false)
#include "tst_singleinstance_bench.moc"
