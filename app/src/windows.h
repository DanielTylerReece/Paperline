// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once

#include <QtCore/QHash>
#include <QtCore/QList>
#include <QtCore/QObject>
#include <QtCore/QPointer>
#include <QtCore/QRect>
#include <QtCore/QString>
#include <QtCore/QStringList>
#include <QtQml/QQmlComponent>
#include <QtQml/QQmlEngine>
#include <QtQml/qqmlregistration.h>
#include <QtQuick/QQuickWindow>

#include "pl_bridge/src/session.cxxqt.h"

class QJSEngine;
class BridgeInstances;

// One editor window per document (LIB-13: an open document is raised, not opened again), its
// geometry, and the windows reopened at start (spec §13.2 step 3). A QML singleton owned by C++:
// main.cpp creates the one instance after the engine. Each window is an `EditorWindow` from the
// `Paperline` module with its `DocumentSession` as the initial property `session`; the window is a
// child of the manager and the session a child of the window.
class WindowManager : public QObject
{
    Q_OBJECT
    QML_ELEMENT
    QML_SINGLETON

public:
    // VIEW-14; decision #15: the smallest editor and library window.
    static constexpr int kMinimumWidth = 840;
    static constexpr int kMinimumHeight = 640;

    WindowManager(QQmlEngine *engine, BridgeInstances *instances, QObject *parent = nullptr);
    ~WindowManager() override;
    WindowManager(const WindowManager &) = delete;
    WindowManager &operator=(const WindowManager &) = delete;

    // The QML singleton factory: the instance main.cpp made, owned by C++.
    static WindowManager *create(QQmlEngine *, QJSEngine *);
    static WindowManager *instance();

    // Opens (or raises) the window of a document; an id that is not a document id opens nothing.
    Q_INVOKABLE void openDocument(const QString &docId);
    // Shows and raises the main (library) window.
    Q_INVOKABLE void showLibrary();
    // How many document windows are open.
    Q_INVOKABLE int openCount() const;
    // The window of a document, or null (index CA34: F2c's scenario driver and E14 use it).
    Q_INVOKABLE QQuickWindow *windowFor(const QString &docId) const;
    // The DocumentSession of a document's window, or null (CA34).
    Q_INVOKABLE QObject *sessionFor(const QString &docId) const;
    // Closes every document window (their geometry is saved as each closes).
    Q_INVOKABLE void closeAll();

    // Reopens the documents open at the last exit (spec §13.2 step 3); ids that are not document
    // ids are skipped.
    void reopen(const QStringList &docIds);
    // Saves every window's geometry and the open documents (at quit).
    void saveAll();

    // A saved geometry fitted to the screens' available areas (the primary's first): moved onto the
    // screen it overlaps most (the primary when none: its monitor went away), no larger than that
    // screen and never smaller than the minimum (public for tst_windows).
    static QRect fitToScreens(const QRect &saved, const QList<QRect> &screens);

private:
    // The editor window component, created on first use as a child of the engine (so it never
    // outlives the engine it was compiled for).
    QQmlComponent *component();
    // Forgets a window that closed: saves its geometry, removes it and deletes it later.
    void retire(const QString &docId, QQuickWindow *window);
    // Restores "x,y,w,h" (four integers, the size at least the minimum) saved for a document,
    // fitted to the screens there are now (`fitToScreens`).
    static void restoreGeometry(const QString &docId, QQuickWindow *window);
    static void saveGeometry(const QString &docId, const QQuickWindow *window);

    QPointer<QQmlEngine> m_engine;
    BridgeInstances *m_instances = nullptr;
    QPointer<QQmlComponent> m_component;
    QHash<QString, QPointer<QQuickWindow>> m_open;
    // Performance marks (Task F2a): document windows are numbered from 1 in creation order.
    quint32 m_perfWindowCount = 0;
};
