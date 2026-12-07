// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once

#include <QtCore/QObject>
#include <QtCore/QString>

#include <sys/types.h>

#include <cstdint>

class QSocketNotifier;

namespace paperline {

// One Paperline per user and data root (E1b). Two processes on one account would otherwise meet
// inside the core (Catalogue::open flocks across processes, A12) and the second would fail deep in
// startup. The first instance listens on a local (AF_UNIX) socket in the per-user runtime
// directory; a second launch asks it to raise its window and exits.
//
// The socket is a plain AF_UNIX stream socket driven by QtCore's QSocketNotifier, not
// QLocalServer: the app links no Qt Network module at all (readonly-gate rule `app-network`; every
// server request goes through pl-sync). Nothing here can reach another machine.
class SingleInstance : public QObject
{
    Q_OBJECT

public:
    // $XDG_RUNTIME_DIR/paperline-<uid>[-<16 hex digits of SHA-256 of the absolute data root>].sock:
    // one name per user for the real XDG directories, another per --data-root (tests, smoke and
    // scenario runs never collide with it or with each other). Empty when there is no private
    // runtime directory (then the guard is off).
    static QString socketPath(const QString &dataRoot);

    explicit SingleInstance(const QString &path, QObject *parent = nullptr);
    ~SingleInstance() override;

    // True when this process is the first: no live instance answered or held the socket, and this
    // one now listens. A socket file left by a crash is replaced. With an empty path the guard is
    // off and this returns true without listening.
    bool listen();
    // Asks a running instance to raise its window; true only when it answered within timeoutMs.
    // Waits in a local event loop, so a server in the same thread is still served.
    bool notifyRunning(int timeoutMs);

signals:
    // A second launch asked this (first) instance to show its window.
    void raiseRequested();

private:
    enum class Probe : std::uint8_t { Answered, NoListener, Silent };
    Probe probe(int timeoutMs);
    void acceptPending();
    void stopListening();

    QString m_path;
    int m_listenFd = -1;
    QSocketNotifier *m_listenNotifier = nullptr;
    bool m_acceptErrorLogged = false;
    // The socket file this instance created (removed at exit only if it is still that file).
    dev_t m_dev = 0;
    ino_t m_ino = 0;
};

} // namespace paperline
