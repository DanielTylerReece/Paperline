// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once

#include <QtCore/QObject>
#include <QtCore/QPointer>
#include <QtCore/QString>
#include <QtCore/QStringList>
#include <QtQml/QQmlEngine>
#include <QtQml/qqmlregistration.h>

class QJSEngine;
class BridgeInstances;

// One editor window per document, its geometry, and the windows reopened at start (Task E10 fills
// it; Task E1 declares the interface main.cpp and QML use). A QML singleton owned by C++: main.cpp
// creates the one instance after the engine.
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

    // The QML singleton factory: the instance main.cpp made, owned by C++.
    static WindowManager *create(QQmlEngine *, QJSEngine *);
    static WindowManager *instance();

    // Opens (or raises) the window of a document.
    Q_INVOKABLE void openDocument(const QString &docId);
    // Shows and raises the main (library) window.
    Q_INVOKABLE void showLibrary();
    // How many document windows are open.
    Q_INVOKABLE int openCount() const;

    // Reopens the documents open at the last exit (spec §13.2 step 3).
    void reopen(const QStringList &docIds);
    // Saves every window's geometry and the open documents (at quit).
    void saveAll();

private:
    QPointer<QQmlEngine> m_engine;
    BridgeInstances *m_instances = nullptr;
};
