// SPDX-License-Identifier: AGPL-3.0-or-later
#include "windows.h"

#include <QtQml/QJSEngine>

namespace {
WindowManager *s_instance = nullptr;
}

WindowManager::WindowManager(QQmlEngine *engine, BridgeInstances *instances, QObject *parent)
    : QObject(parent)
    , m_engine(engine)
    , m_instances(instances)
{
    s_instance = this;
}

WindowManager::~WindowManager()
{
    if (s_instance == this) {
        s_instance = nullptr;
    }
}

WindowManager *WindowManager::create(QQmlEngine *, QJSEngine *)
{
    if (s_instance != nullptr) {
        QJSEngine::setObjectOwnership(s_instance, QJSEngine::CppOwnership);
    }
    return s_instance;
}

WindowManager *WindowManager::instance()
{
    return s_instance;
}

void WindowManager::openDocument(const QString &docId)
{
    Q_UNUSED(docId);
}

void WindowManager::showLibrary()
{
}

int WindowManager::openCount() const
{
    return 0;
}

void WindowManager::reopen(const QStringList &docIds)
{
    Q_UNUSED(docIds);
}

void WindowManager::saveAll()
{
}
