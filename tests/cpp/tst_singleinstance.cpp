// SPDX-License-Identifier: AGPL-3.0-or-later
#include <QtCore/QDir>
#include <QtCore/QElapsedTimer>
#include <QtCore/QFile>
#include <QtCore/QFileInfo>
#include <QtCore/QScopeGuard>
#include <QtCore/QTemporaryDir>
#include <QtTest/QSignalSpy>

#include <algorithm>
#include <cstring>

#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/un.h>
#include <unistd.h>

#include "singleinstance.h"
#include "test_main.h"

using paperline::SingleInstance;

namespace {
// An AF_UNIX stream socket at `path`: listening (and never accepting) or connected.
class RawSocket
{
public:
    static RawSocket listening(const QString &path)
    {
        RawSocket s(path);
        if (s.m_fd >= 0
            && (::bind(s.m_fd, s.address(), sizeof s.m_address) != 0 || ::listen(s.m_fd, 4) != 0)) {
            s.close();
        }
        s.m_owner = true;
        return s;
    }
    static RawSocket connected(const QString &path)
    {
        RawSocket s(path);
        if (s.m_fd >= 0 && ::connect(s.m_fd, s.address(), sizeof s.m_address) != 0) {
            s.close();
        }
        return s;
    }
    RawSocket(RawSocket &&other) noexcept
        : m_fd(other.m_fd)
        , m_owner(other.m_owner)
        , m_address(other.m_address)
    {
        other.m_fd = -1;
        other.m_owner = false;
    }
    ~RawSocket()
    {
        close();
        if (m_owner) {
            ::unlink(m_address.sun_path);
        }
    }
    bool ok() const
    {
        return m_fd >= 0;
    }
    bool send(const char *text) const
    {
        const auto size = std::strlen(text);
        return ::send(m_fd, text, size, MSG_NOSIGNAL) == static_cast<ssize_t>(size);
    }

private:
    explicit RawSocket(const QString &path)
        : m_fd(::socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0))
    {
        std::memset(&m_address, 0, sizeof m_address);
        m_address.sun_family = AF_UNIX;
        const QByteArray name = QFile::encodeName(path);
        std::memcpy(m_address.sun_path, name.constData(),
            std::min(static_cast<size_t>(name.size()), sizeof m_address.sun_path - 1));
    }
    const sockaddr *address() const
    {
        return reinterpret_cast<const sockaddr *>(&m_address);
    }
    void close()
    {
        if (m_fd >= 0) {
            ::close(m_fd);
        }
        m_fd = -1;
    }

    int m_fd = -1;
    bool m_owner = false;
    sockaddr_un m_address = {};
};
} // namespace

// One Paperline per user and data root. Every slot runs with $XDG_RUNTIME_DIR pointed at a private
// temporary directory, and every data root is a QTemporaryDir path, so no slot touches the user's
// real runtime directory or socket.
class TestSingleInstance : public QObject
{
    Q_OBJECT

    QTemporaryDir m_runtime;

    static QString pathFor(const QTemporaryDir &root)
    {
        return SingleInstance::socketPath(root.path());
    }

private slots:
    void initTestCase()
    {
        QVERIFY(m_runtime.isValid());
        // For the rest of this test process.
        qputenv("XDG_RUNTIME_DIR", QFile::encodeName(m_runtime.path()));
    }

    void first_listener_wins()
    {
        QTemporaryDir root;
        SingleInstance first(pathFor(root));
        QVERIFY(first.listen());
        SingleInstance second(pathFor(root));
        QVERIFY(!second.listen());
    }

    void a_second_launch_raises_the_first()
    {
        QTemporaryDir root;
        SingleInstance first(pathFor(root));
        QVERIFY(first.listen());
        QSignalSpy raised(&first, &SingleInstance::raiseRequested);
        SingleInstance second(pathFor(root));
        QVERIFY(second.notifyRunning(2000));
        QTRY_COMPARE(raised.count(), 1);
        QTest::qWait(50);
        QCOMPARE(raised.count(), 1);
    }

    void a_stale_socket_is_replaced()
    {
        QTemporaryDir root;
        const QString path = pathFor(root);
        QFile stale(path);
        QVERIFY(stale.open(QIODevice::WriteOnly));
        stale.close();
        SingleInstance first(path);
        QVERIFY(first.listen());
        SingleInstance second(path);
        QVERIFY(second.notifyRunning(2000));
    }

    void an_unresponsive_first_instance_is_reported()
    {
        QTemporaryDir root;
        const QString path = pathFor(root);
        const RawSocket silent = RawSocket::listening(path); // queues connections, never answers
        QVERIFY(silent.ok());
        SingleInstance second(path);
        QElapsedTimer timer;
        timer.start();
        QVERIFY(!second.notifyRunning(200));
        QVERIFY2(timer.elapsed() < 1000, qPrintable(QString::number(timer.elapsed())));
        // A launch never takes the socket of a live instance, even a silent one.
        SingleInstance third(path);
        QVERIFY(!third.listen());
        QVERIFY(QFileInfo::exists(path));
        QVERIFY(RawSocket::connected(path).ok()); // still the silent listener
    }

    void a_second_request_on_one_connection_is_ignored()
    {
        QTemporaryDir root;
        SingleInstance first(pathFor(root));
        QVERIFY(first.listen());
        QSignalSpy raised(&first, &SingleInstance::raiseRequested);
        const RawSocket client = RawSocket::connected(pathFor(root));
        QVERIFY(client.ok());
        QVERIFY(client.send("raise\nraise\n"));
        QTRY_COMPARE(raised.count(), 1);
        QTest::qWait(50);
        QCOMPARE(raised.count(), 1);
    }

    void paths_differ_per_data_root()
    {
        QTemporaryDir a;
        QTemporaryDir b;
        QCOMPARE(pathFor(a), pathFor(a));
        QVERIFY(pathFor(a) != pathFor(b));
        const QString user = SingleInstance::socketPath(QString());
        QCOMPARE(user, m_runtime.path() + QStringLiteral("/paperline-%1.sock").arg(::getuid()));
        for (const QString &path : {pathFor(a), pathFor(b), user}) {
            QCOMPARE(QFileInfo(path).absolutePath(), m_runtime.path());
            QVERIFY(path.endsWith(QStringLiteral(".sock")));
        }
        QVERIFY(pathFor(a) != user);
    }

    // Without $XDG_RUNTIME_DIR (a container, a session without logind) the guard keeps a private
    // directory of its own under the temporary directory, quietly, and refuses one anybody else
    // could reach.
    void without_xdg_runtime_dir_a_private_directory_is_used()
    {
        QTemporaryDir tmp;
        const bool hadTmp = qEnvironmentVariableIsSet("TMPDIR");
        const QByteArray savedTmp = qgetenv("TMPDIR");
        const auto restore = qScopeGuard([this, hadTmp, savedTmp] {
            if (hadTmp) {
                qputenv("TMPDIR", savedTmp);
            } else {
                qunsetenv("TMPDIR");
            }
            qputenv("XDG_RUNTIME_DIR", QFile::encodeName(m_runtime.path()));
        });
        qunsetenv("XDG_RUNTIME_DIR");
        qputenv("TMPDIR", QFile::encodeName(tmp.path()));
        QTest::failOnWarning();
        const QString dir = tmp.path() + QStringLiteral("/paperline-runtime-%1").arg(::getuid());
        const QString path = SingleInstance::socketPath(QString());
        QCOMPARE(QFileInfo(path).absolutePath(), dir);
        struct stat st = {};
        QCOMPARE(::lstat(QFile::encodeName(dir).constData(), &st), 0);
        QCOMPARE(st.st_mode & 0777, mode_t(0700));
        QCOMPARE(st.st_uid, ::geteuid());
        QVERIFY(::chmod(QFile::encodeName(dir).constData(), 0755) == 0);
        QCOMPARE(SingleInstance::socketPath(QString()), QString());
    }

    void without_a_private_directory_the_guard_is_off()
    {
        SingleInstance guard{QString()};
        QTest::ignoreMessage(QtWarningMsg,
            "paperline: no private runtime directory; a second Paperline is not detected");
        QVERIFY(guard.listen());
        QVERIFY(!guard.notifyRunning(100));
    }
};

PAPERLINE_TEST_MAIN_WITH(TestSingleInstance, false)
#include "tst_singleinstance.moc"
