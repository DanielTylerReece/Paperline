// SPDX-License-Identifier: AGPL-3.0-or-later
#include <QtCore/QDir>
#include <QtCore/QElapsedTimer>
#include <QtCore/QFile>
#include <QtCore/QFileInfo>
#include <QtCore/QLockFile>
#include <QtCore/QProcess>
#include <QtCore/QProcessEnvironment>
#include <QtCore/QRegularExpression>
#include <QtCore/QScopeGuard>
#include <QtCore/QTemporaryDir>
#include <QtTest/QSignalSpy>

#include <algorithm>
#include <chrono>
#include <cstring>
#include <latch>
#include <optional>
#include <thread>
#include <vector>

#include <fcntl.h>
#include <poll.h>
#include <sys/resource.h>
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
    // As if the instance quit: accepts `count` connections without answering them (or gives up
    // after `timeoutMs`), then closes them and itself and removes the socket file. Returns how many
    // connections it accepted.
    int acceptThenQuit(int count, int timeoutMs)
    {
        std::vector<int> accepted;
        QElapsedTimer timer;
        timer.start();
        while (static_cast<int>(accepted.size()) < count && timer.elapsed() < timeoutMs) {
            pollfd ready = {m_fd, POLLIN, 0};
            if (::poll(&ready, 1, 100) > 0) {
                const int fd = ::accept4(m_fd, nullptr, nullptr, SOCK_CLOEXEC);
                if (fd >= 0) {
                    accepted.push_back(fd);
                }
            }
        }
        for (const int fd : accepted) {
            ::close(fd);
        }
        close();
        ::unlink(m_address.sun_path);
        m_owner = false;
        return static_cast<int>(accepted.size());
    }
    // As if the process died: the descriptor goes, the socket file stays.
    void abandon()
    {
        close();
        m_owner = false;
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

    void the_socket_of_a_crashed_instance_is_replaced()
    {
        QTemporaryDir root;
        const QString path = pathFor(root);
        RawSocket crashed = RawSocket::listening(path);
        QVERIFY(crashed.ok());
        crashed.abandon(); // the process died: a socket file nobody listens on
        struct stat st = {};
        QCOMPARE(::lstat(QFile::encodeName(path).constData(), &st), 0);
        QVERIFY(S_ISSOCK(st.st_mode));
        SingleInstance first(path);
        QVERIFY(first.listen());
        SingleInstance second(path);
        QVERIFY(second.notifyRunning(2000));
    }

    void the_socket_is_private_to_the_user()
    {
        QTemporaryDir root;
        const QString path = pathFor(root);
        SingleInstance first(path);
        QVERIFY(first.listen());
        struct stat st = {};
        QCOMPARE(::lstat(QFile::encodeName(path).constData(), &st), 0);
        QVERIFY(S_ISSOCK(st.st_mode));
        QCOMPARE(st.st_mode & 0777U, 0600U);
        QCOMPARE(st.st_uid, ::geteuid());
    }

    // main.cpp: a launch whose first try finds a silent instance (one that is quitting holds its
    // socket without answering until it exits) tries listen() once more after notifyRunning fails.
    void a_relaunch_while_the_first_is_quitting_becomes_the_first()
    {
        QTemporaryDir root;
        const QString path = pathFor(root);
        std::optional<RawSocket> quitting(RawSocket::listening(path));
        QVERIFY(quitting->ok());
        SingleInstance next(path);
        QVERIFY(!next.listen());
        QVERIFY(!next.notifyRunning(200));
        quitting.reset(); // it exits
        QVERIFY(next.listen());
        SingleInstance later(path);
        QVERIFY(later.notifyRunning(2000));
    }

    // Two launches at once (a double click): the other one holds the lock between its probe and its
    // listen. This one waits for the lock and then finds it, instead of replacing its socket.
    void two_launches_at_once_meet_at_the_lock()
    {
        QTemporaryDir root;
        const QString path = pathFor(root);
        QLockFile otherLock(path + QStringLiteral(".lock"));
        QVERIFY(otherLock.tryLock(0));
        // The other launch starts counting only when this one is about to call listen(), so the
        // timing below does not depend on how fast the thread starts.
        std::latch go(1);
        std::optional<RawSocket> other;
        std::thread otherLaunch([&] {
            go.wait();
            std::this_thread::sleep_for(std::chrono::milliseconds(300));
            other.emplace(RawSocket::listening(path));
            otherLock.unlock();
        });
        SingleInstance second(path);
        QElapsedTimer timer;
        timer.start();
        go.count_down();
        const bool first = second.listen();
        const qint64 waited = timer.elapsed();
        otherLaunch.join();
        QVERIFY2(!first, "the second launch replaced the socket of the first");
        // listen() returned only after the other launch released the lock, 300 ms after `go`.
        QVERIFY2(waited >= 300, qPrintable(QString::number(waited)));
        QVERIFY(other.has_value() && other->ok());
    }

    // Out of descriptors, accept fails with EMFILE while the connection stays queued: accepting
    // pauses (one warning, no busy loop) and resumes a second later.
    void accepting_pauses_when_out_of_descriptors_and_resumes()
    {
        QTemporaryDir root;
        const QString path = pathFor(root);
        SingleInstance first(path);
        QVERIFY(first.listen());
        QSignalSpy raised(&first, &SingleInstance::raiseRequested);
        const RawSocket client = RawSocket::connected(path);
        QVERIFY(client.ok());
        QVERIFY(client.send("raise\n"));
        // The lowest free descriptor number becomes the limit: no new descriptor can be made.
        const int lowest = ::open("/dev/null", O_RDONLY | O_CLOEXEC);
        QVERIFY(lowest >= 0);
        ::close(lowest);
        rlimit saved = {};
        QCOMPARE(::getrlimit(RLIMIT_NOFILE, &saved), 0);
        rlimit tight = saved;
        tight.rlim_cur = static_cast<rlim_t>(lowest);
        QTest::ignoreMessage(
            QtWarningMsg, QRegularExpression(QStringLiteral("cannot accept a connection")));
        QCOMPARE(::setrlimit(RLIMIT_NOFILE, &tight), 0);
        const auto restore = qScopeGuard([&saved] { ::setrlimit(RLIMIT_NOFILE, &saved); });
        rusage before = {};
        ::getrusage(RUSAGE_THREAD, &before);
        QTest::qWait(400);
        rusage after = {};
        ::getrusage(RUSAGE_THREAD, &after);
        QCOMPARE(::setrlimit(RLIMIT_NOFILE, &saved), 0);
        const auto ms = [](const rusage &u) {
            return (u.ru_utime.tv_sec + u.ru_stime.tv_sec) * 1000
                + (u.ru_utime.tv_usec + u.ru_stime.tv_usec) / 1000;
        };
        QCOMPARE(raised.count(), 0);
        QVERIFY2(ms(after) - ms(before) < 200,
            qPrintable(QStringLiteral("%1 ms of CPU while paused").arg(ms(after) - ms(before))));
        QTRY_COMPARE_WITH_TIMEOUT(raised.count(), 1, 3000);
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
        QCOMPARE(st.st_mode & 0777U, 0700U);
        QCOMPARE(st.st_uid, ::geteuid());
        QVERIFY(::chmod(QFile::encodeName(dir).constData(), 0755) == 0);
        QCOMPARE(SingleInstance::socketPath(QString()), QString());
    }

    // main.cpp itself: a launch that finds a silent instance (one that is quitting holds its socket
    // without answering until it exits) gets no answer, tries listen() once more and runs once the
    // holder is gone, instead of reporting "already running" (E1b review M-3, M-11).
    void the_app_starts_when_the_first_instance_quits_during_its_launch()
    {
        QTemporaryDir root;
        RawSocket quitting = RawSocket::listening(pathFor(root));
        QVERIFY(quitting.ok());
        // The launch's two attempts to reach it: the probe inside listen(), then notifyRunning.
        int reached = 0;
        std::thread holder([&] { reached = quitting.acceptThenQuit(2, 30000); });
        QProcessEnvironment env = QProcessEnvironment::systemEnvironment();
        env.insert(QStringLiteral("QT_QPA_PLATFORM"), QStringLiteral("offscreen"));
        env.insert(QStringLiteral("QT_FORCE_STDERR_LOGGING"), QStringLiteral("1"));
        env.insert(QStringLiteral("XDG_RUNTIME_DIR"), m_runtime.path());
        env.insert(QStringLiteral("XDG_CACHE_HOME"), root.path() + QStringLiteral("/qt-cache"));
        env.insert(QStringLiteral("PAPERLINE_FONT_DIR"), QStringLiteral(PAPERLINE_DEV_FONT_DIR));
        QProcess app;
        app.setProcessEnvironment(env);
        app.setProcessChannelMode(QProcess::MergedChannels);
        app.start(QStringLiteral(PAPERLINE_APP_BINARY),
            {QStringLiteral("--smoke"), QStringLiteral("--data-root"), root.path()});
        const bool finished = app.waitForFinished(60000);
        holder.join();
        const QByteArray output = app.readAll();
        QVERIFY2(finished, output.constData());
        QCOMPARE(reached, 2);
        QVERIFY2(!output.contains("already running"), output.constData());
        QCOMPARE(app.exitStatus(), QProcess::NormalExit);
        QVERIFY2(app.exitCode() == 0, output.constData());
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
