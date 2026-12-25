// SPDX-License-Identifier: AGPL-3.0-or-later
#include "singleinstance.h"

#include <QtCore/QByteArray>
#include <QtCore/QByteArrayView>
#include <QtCore/QCryptographicHash>
#include <QtCore/QDir>
#include <QtCore/QEventLoop>
#include <QtCore/QFile>
#include <QtCore/QFileInfo>
#include <QtCore/QLockFile>
#include <QtCore/QSocketNotifier>
#include <QtCore/QStandardPaths>
#include <QtCore/QTimer>
#include <QtCore/QtLogging>

#include <cerrno>
#include <cstring>

#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/un.h>
#include <unistd.h>

namespace paperline {

namespace {

constexpr QByteArrayView kRaise("raise\n");
constexpr QByteArrayView kOk("ok\n");
// A request or a reply is one short line; a peer that sends more without a newline is dropped.
constexpr qsizetype kMaxLine = 64;
// How long a launch waits for another launch that is between its probe and its listen.
constexpr int kLockWaitMs = 3000;
// How long listen() waits for a running instance's answer before it decides.
constexpr int kProbeMs = 500;
// A connection that has not sent its request after this long is closed.
constexpr int kRequestTimeoutMs = 5000;
// How long accepting pauses after the socket ran out of descriptors or memory.
constexpr int kAcceptRetryMs = 1000;

// Owns a file descriptor.
class Fd
{
public:
    explicit Fd(int fd = -1)
        : m_fd(fd)
    {
    }
    ~Fd()
    {
        reset();
    }
    Fd(const Fd &) = delete;
    Fd &operator=(const Fd &) = delete;
    int get() const
    {
        return m_fd;
    }
    int release()
    {
        const int fd = m_fd;
        m_fd = -1;
        return fd;
    }
    void reset()
    {
        if (m_fd >= 0) {
            ::close(m_fd);
        }
        m_fd = -1;
    }

private:
    int m_fd;
};

// The AF_UNIX address of `path`; false when the path is empty or does not fit `sun_path`.
bool unixAddress(const QString &path, sockaddr_un &address)
{
    const QByteArray name = QFile::encodeName(path);
    std::memset(&address, 0, sizeof address);
    address.sun_family = AF_UNIX;
    if (name.isEmpty() || static_cast<size_t>(name.size()) >= sizeof address.sun_path) {
        return false;
    }
    std::memcpy(address.sun_path, name.constData(), static_cast<size_t>(name.size()));
    return true;
}

// Reads what `fd` (non-blocking) has into `line`, up to about kMaxLine bytes. True when the peer
// will send nothing more that matters: a full line, the limit, end of stream or an error.
bool readLine(int fd, QByteArray &line)
{
    char buffer[kMaxLine];
    while (line.size() < kMaxLine) {
        const ssize_t n = ::recv(fd, buffer, sizeof buffer, 0);
        if (n > 0) {
            line.append(buffer, static_cast<qsizetype>(n));
            continue;
        }
        if (n < 0 && errno == EINTR) {
            continue;
        }
        if (n < 0 && (errno == EAGAIN || errno == EWOULDBLOCK)) {
            return line.contains('\n');
        }
        return true; // end of stream or an error
    }
    return true;
}

// The per-user runtime directory. With $XDG_RUNTIME_DIR set, QStandardPaths checks that it is this
// user's and mode 0700. Without it (a container, a session without logind) Qt would fall back to
// /tmp/runtime-<user> and log a warning on every start; this does the same quietly with a directory
// of its own, accepted only when it is a real directory of this user with no group or other access.
QString runtimeDirectory()
{
    if (!qEnvironmentVariableIsEmpty("XDG_RUNTIME_DIR")) {
        return QStandardPaths::writableLocation(QStandardPaths::RuntimeLocation);
    }
    QString dir = QDir::tempPath() + QStringLiteral("/paperline-runtime-%1").arg(::getuid());
    QDir().mkdir(dir, QFileDevice::ReadOwner | QFileDevice::WriteOwner | QFileDevice::ExeOwner);
    struct stat st = {};
    if (::lstat(QFile::encodeName(dir).constData(), &st) != 0 || !S_ISDIR(st.st_mode)
        || st.st_uid != ::geteuid() || (st.st_mode & 077U) != 0) {
        return {};
    }
    return dir;
}

// One accepted connection: reads one request line, answers `raise`, closes.
class Connection : public QObject
{
public:
    Connection(int fd, SingleInstance *owner)
        : QObject(owner)
        , m_fd(fd)
        , m_owner(owner)
        , m_notifier(new QSocketNotifier(fd, QSocketNotifier::Read))
    {
        connect(m_notifier, &QSocketNotifier::activated, this, [this] { readRequest(); });
        QTimer::singleShot(kRequestTimeoutMs, this, [this] { finish(); });
    }
    ~Connection() override
    {
        delete m_notifier; // before the descriptor closes (member destruction, after this body)
    }
    Connection(const Connection &) = delete;
    Connection &operator=(const Connection &) = delete;

private:
    void readRequest()
    {
        if (m_done || !readLine(m_fd.get(), m_request)) {
            return; // finished, or the rest of the line is still to come
        }
        const qsizetype end = m_request.indexOf('\n');
        const bool raise = end >= 0 && m_request.first(end + 1) == kRaise;
        if (raise) {
            (void)::send(m_fd.get(), kOk.data(), static_cast<size_t>(kOk.size()), MSG_NOSIGNAL);
        }
        finish(); // one request per connection: whatever follows it is not read
        if (raise) {
            emit m_owner->raiseRequested();
        }
    }

    // Called from the notifier's own signal (or the timeout): the notifier is only disabled here,
    // and the object, the notifier and the descriptor go when the event loop deletes it.
    void finish()
    {
        if (m_done) {
            return;
        }
        m_done = true;
        m_notifier->setEnabled(false);
        deleteLater();
    }

    Fd m_fd;
    SingleInstance *m_owner;
    QSocketNotifier *m_notifier;
    QByteArray m_request;
    bool m_done = false;
};

} // namespace

QString SingleInstance::socketPath(const QString &dataRoot)
{
    const QString dir = runtimeDirectory();
    if (dir.isEmpty()) {
        return {};
    }
    QString name = QStringLiteral("/paperline-%1").arg(::getuid());
    if (!dataRoot.isEmpty()) {
        const QByteArray root = QFileInfo(dataRoot).absoluteFilePath().toUtf8();
        const QByteArray digest
            = QCryptographicHash::hash(root, QCryptographicHash::Sha256).toHex().left(16);
        name += QLatin1Char('-') + QString::fromLatin1(digest);
    }
    const QString path = dir + name + QStringLiteral(".sock");
    sockaddr_un address{};
    return unixAddress(path, address) ? path : QString(); // too long for an AF_UNIX address
}

SingleInstance::SingleInstance(const QString &path, QObject *parent)
    : QObject(parent)
    , m_path(path)
{
}

SingleInstance::~SingleInstance()
{
    stopListening();
}

bool SingleInstance::listen()
{
    if (m_listenFd >= 0) {
        return true;
    }
    if (m_path.isEmpty()) {
        qWarning("paperline: no private runtime directory; a second Paperline is not detected");
        return true;
    }
    // Two launches at once (a double click): the lock makes the second wait until the first
    // listens, so it finds the first instead of replacing its socket. A lock left by a crashed
    // process is stale (its PID is gone) and taken over. On a timeout (a launch stuck between its
    // probe and its listen) go on without it.
    QLockFile lock(m_path + QStringLiteral(".lock"));
    (void)lock.tryLock(kLockWaitMs);
    if (probe(kProbeMs) != Probe::NoListener) {
        return false; // a live instance holds the socket, even if it does not answer
    }
    sockaddr_un address{};
    if (!unixAddress(m_path, address)) {
        return false;
    }
    const QByteArray name = QFile::encodeName(m_path);
    ::unlink(name.constData()); // a socket file left by a crash: nothing listens on it
    Fd fd(::socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC | SOCK_NONBLOCK, 0));
    if (fd.get() < 0
        || ::bind(fd.get(), reinterpret_cast<const sockaddr *>(&address), sizeof address) != 0) {
        return false;
    }
    struct stat st = {};
    if (::chmod(name.constData(), 0600) != 0 || ::listen(fd.get(), 8) != 0
        || ::lstat(name.constData(), &st) != 0) {
        ::unlink(name.constData());
        return false;
    }
    m_dev = st.st_dev;
    m_ino = st.st_ino;
    m_listenFd = fd.release();
    m_listenNotifier = new QSocketNotifier(m_listenFd, QSocketNotifier::Read, this);
    connect(m_listenNotifier, &QSocketNotifier::activated, this, &SingleInstance::acceptPending);
    return true;
}

bool SingleInstance::notifyRunning(int timeoutMs)
{
    return !m_path.isEmpty() && probe(timeoutMs) == Probe::Answered;
}

void SingleInstance::acceptPending()
{
    for (;;) {
        const int fd = ::accept4(m_listenFd, nullptr, nullptr, SOCK_CLOEXEC | SOCK_NONBLOCK);
        if (fd >= 0) {
            new Connection(fd, this);
            continue;
        }
        const int error = errno;
        if (error == EINTR || error == ECONNABORTED || error == EPROTO) {
            continue; // interrupted, or one connection went away before it was taken
        }
        if (error == EAGAIN || error == EWOULDBLOCK) {
            return; // none left
        }
        // Out of descriptors or memory (EMFILE, ENFILE, ENOBUFS, ENOMEM): the pending connection
        // stays queued and the level-triggered notifier would fire again at once, so pause it.
        if (!m_acceptErrorLogged) {
            m_acceptErrorLogged = true;
            qWarning("paperline: the single-instance socket cannot accept a connection (%s); "
                     "retrying every second",
                std::strerror(error));
        }
        m_listenNotifier->setEnabled(false);
        QTimer::singleShot(kAcceptRetryMs, this, [this] {
            if (m_listenNotifier != nullptr) {
                m_listenNotifier->setEnabled(true);
            }
        });
        return;
    }
}

void SingleInstance::stopListening()
{
    if (m_listenFd < 0) {
        return;
    }
    delete m_listenNotifier;
    m_listenNotifier = nullptr;
    ::close(m_listenFd);
    m_listenFd = -1;
    // Only the file this instance created: another launch may have replaced a stale one.
    const QByteArray name = QFile::encodeName(m_path);
    struct stat st = {};
    if (::lstat(name.constData(), &st) == 0 && st.st_dev == m_dev && st.st_ino == m_ino) {
        ::unlink(name.constData());
    }
}

SingleInstance::Probe SingleInstance::probe(int timeoutMs)
{
    sockaddr_un address{};
    if (!unixAddress(m_path, address)) {
        return Probe::NoListener;
    }
    Fd fd(::socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC | SOCK_NONBLOCK, 0));
    if (fd.get() < 0) {
        return Probe::NoListener;
    }
    if (::connect(fd.get(), reinterpret_cast<const sockaddr *>(&address), sizeof address) != 0) {
        // No file, a stale socket file, or not a socket: nothing listens. Anything else (EAGAIN: a
        // live listener whose queue is full) is a live instance that does not answer.
        const int error = errno;
        return error == ENOENT || error == ECONNREFUSED || error == ENOTSOCK ? Probe::NoListener
                                                                             : Probe::Silent;
    }
    if (::send(fd.get(), kRaise.data(), static_cast<size_t>(kRaise.size()), MSG_NOSIGNAL)
        != static_cast<ssize_t>(kRaise.size())) {
        return Probe::Silent;
    }
    // Wait in a local loop, never in a blocking call: a server in this thread is still served.
    QByteArray reply;
    bool answered = false;
    QEventLoop loop;
    QSocketNotifier notifier(fd.get(), QSocketNotifier::Read);
    QTimer timer;
    timer.setSingleShot(true);
    connect(&timer, &QTimer::timeout, &loop, &QEventLoop::quit);
    connect(&notifier, &QSocketNotifier::activated, &loop, [&] {
        if (readLine(fd.get(), reply)) {
            answered = reply.startsWith(kOk);
            loop.quit();
        }
    });
    timer.start(timeoutMs);
    loop.exec(QEventLoop::ExcludeUserInputEvents);
    notifier.setEnabled(false);
    return answered ? Probe::Answered : Probe::Silent;
}

} // namespace paperline
