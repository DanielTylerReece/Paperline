// SPDX-License-Identifier: AGPL-3.0-or-later
#include "windows.h"

#include <QtCore/QList>
#include <QtCore/QLoggingCategory>
#include <QtCore/QStringView>
#include <QtCore/QUuid>
#include <QtCore/QVariantMap>
#include <QtGui/QGuiApplication>
#include <QtGui/QScreen>
#include <QtQml/QJSEngine>
#include <QtQml/QQmlApplicationEngine>
#include <QtQml/QQmlError>

#include <algorithm>
#include <string>

#include "bridgeinstances.h"
#include "paperline/instance_singleton.h"
#include "perfmarks.h"
#include "pl_bridge/src/ffi_core.cxxqt.h"
#include "pl_bridge/src/sync_status.cxxqt.h"

namespace {
WindowManager *s_instance = nullptr;

Q_LOGGING_CATEGORY(lcWindows, "paperline.windows")

// A document id in its one text form (lowercase, hyphenated, no braces), as `DocId` prints it
// and as the settings keys `window.<id>.*` use it (ffi_core's is_doc_id).
bool isDocId(const QString &id)
{
    const QUuid uuid = QUuid::fromString(QStringView(id));
    return !uuid.isNull() && uuid.toString(QUuid::WithoutBraces) == id;
}

rust::Str rustStr(const std::string &text)
{
    return rust::Str(text.data(), text.size());
}

// Shows a window and brings it to the front. The offscreen platform (tests, `--smoke`) stacks no
// windows and warns on every raise(), so it is only activated there.
void bringToFront(QWindow *window)
{
    window->show();
    if (QGuiApplication::platformName() != QLatin1String("offscreen")) {
        window->raise();
    }
    window->requestActivate();
}
} // namespace

WindowManager::WindowManager(QQmlEngine *engine, BridgeInstances *instances, QObject *parent)
    : QObject(parent)
    , m_engine(engine)
    , m_instances(instances)
{
    s_instance = this;
}

WindowManager::~WindowManager()
{
    // The windows go before the manager: no signal of theirs reaches a half-destroyed manager.
    for (const QPointer<QQuickWindow> &window : std::as_const(m_open)) {
        if (window) {
            window->disconnect(this);
            delete window.data();
        }
    }
    m_open.clear();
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

QQmlComponent *WindowManager::component()
{
    if (!m_component && m_engine) {
        m_component = new QQmlComponent(m_engine, QStringLiteral("Paperline"),
            QStringLiteral("EditorWindow"), QQmlComponent::PreferSynchronous, m_engine);
    }
    return m_component;
}

void WindowManager::openDocument(const QString &docId)
{
    if (QQuickWindow *open = windowFor(docId)) {
        bringToFront(open);
        return;
    }
    if (!isDocId(docId)) {
        return;
    }
    QQmlComponent *editor = component();
    if (editor == nullptr) {
        return;
    }
    auto *session = new paperline::bridge::DocumentSession();
    QJSEngine::setObjectOwnership(session, QJSEngine::CppOwnership);
    session->open(docId);
    QObject *created = editor->createWithInitialProperties(
        {{QStringLiteral("session"), QVariant::fromValue(static_cast<QObject *>(session))}});
    auto *window = qobject_cast<QQuickWindow *>(created);
    if (window == nullptr) {
        // The component's errors name QML files of the app, never document content.
        const QList<QQmlError> errors = editor->errors();
        for (const QQmlError &error : errors) {
            qCWarning(lcWindows) << "the editor window could not be created:" << error.toString();
        }
        delete created;
        delete session;
        return;
    }
    QJSEngine::setObjectOwnership(window, QJSEngine::CppOwnership);
    // The QObject parent (QWindow::setParent would make it a child window).
    window->QObject::setParent(this);
    session->setParent(window);
    window->setMinimumSize(QSize(kMinimumWidth, kMinimumHeight));
    restoreGeometry(docId, window);
    m_open.insert(docId, window);
    connect(session, &paperline::bridge::DocumentSession::closeRequested, window, &QWindow::close);
    connect(window, &QWindow::visibleChanged, this, [this, docId, window](bool visible) {
        if (!visible) {
            retire(docId, window);
        }
    });
    connect(window, &QWindow::activeChanged, this, [this, window] {
        if (!window->isActive()) {
            return;
        }
        paperline::bridge::SyncStatus *sync = m_instances != nullptr
            ? m_instances->syncStatus()
            : paperline::bridge::SyncStatusBase::instance();
        if (sync != nullptr) {
            sync->windowFocused();
        }
    });
    // Before the first frame, so every frame of the window is timed (inert without
    // PAPERLINE_PERF_MARKS).
    paperline::PerfMarks::attach(window, ++m_perfWindowCount);
    window->show();
}

void WindowManager::retire(const QString &docId, QQuickWindow *window)
{
    const auto it = m_open.constFind(docId);
    if (it == m_open.cend() || it.value() != window) {
        return;
    }
    saveGeometry(docId, window);
    m_open.erase(it);
    window->disconnect(this);
    window->deleteLater();
}

void WindowManager::showLibrary()
{
    auto *app = qobject_cast<QQmlApplicationEngine *>(m_engine.data());
    if (app == nullptr) {
        return;
    }
    if (auto *window = qobject_cast<QWindow *>(app->rootObjects().value(0))) {
        bringToFront(window);
    }
}

int WindowManager::openCount() const
{
    int count = 0;
    for (const QPointer<QQuickWindow> &window : m_open) {
        if (window) {
            ++count;
        }
    }
    return count;
}

QQuickWindow *WindowManager::windowFor(const QString &docId) const
{
    return m_open.value(docId).data();
}

QObject *WindowManager::sessionFor(const QString &docId) const
{
    QQuickWindow *window = windowFor(docId);
    if (window == nullptr) {
        return nullptr;
    }
    return window->findChild<paperline::bridge::DocumentSession *>(
        QString(), Qt::FindDirectChildrenOnly);
}

void WindowManager::closeAll()
{
    const QHash<QString, QPointer<QQuickWindow>> open = m_open;
    for (auto it = open.cbegin(); it != open.cend(); ++it) {
        QQuickWindow *window = it.value();
        if (window == nullptr) {
            m_open.remove(it.key());
            continue;
        }
        window->close();
        // A window that refused to close (its onClosing said no) stays open and listed.
        if (!window->isVisible()) {
            retire(it.key(), window);
        }
    }
}

void WindowManager::reopen(const QStringList &docIds)
{
    for (const QString &id : docIds) {
        if (isDocId(id)) {
            openDocument(id);
        }
    }
}

void WindowManager::saveAll()
{
    rust::Vec<rust::String> ids;
    for (auto it = m_open.cbegin(); it != m_open.cend(); ++it) {
        if (it.value()) {
            saveGeometry(it.key(), it.value());
            ids.push_back(rust::String(it.key().toStdString()));
        }
    }
    paperline::bridge::core_set_open_documents(ids);
}

void WindowManager::restoreGeometry(const QString &docId, QQuickWindow *window)
{
    const std::string id = docId.toStdString();
    const rust::String saved = paperline::bridge::core_window_geometry(rustStr(id));
    const QStringList parts
        = QString::fromUtf8(saved.data(), static_cast<qsizetype>(saved.size())).split(u',');
    if (parts.size() != 4) {
        return;
    }
    int values[4] = {};
    for (qsizetype i = 0; i < 4; ++i) {
        bool ok = false;
        values[i] = parts.at(i).toInt(&ok);
        if (!ok) {
            return;
        }
    }
    if (values[2] < kMinimumWidth || values[3] < kMinimumHeight) {
        return;
    }
    // The screens as they are now (a monitor may have gone since): the primary screen first.
    QList<QRect> screens;
    if (const QScreen *primary = QGuiApplication::primaryScreen()) {
        screens.append(primary->availableGeometry());
    }
    const QList<QScreen *> all = QGuiApplication::screens();
    for (const QScreen *screen : all) {
        if (screen != QGuiApplication::primaryScreen()) {
            screens.append(screen->availableGeometry());
        }
    }
    window->setGeometry(fitToScreens(QRect(values[0], values[1], values[2], values[3]), screens));
}

QRect WindowManager::fitToScreens(const QRect &saved, const QList<QRect> &screens)
{
    if (screens.isEmpty()) {
        return saved;
    }
    // The screen the window overlaps most; the first (primary) when it overlaps none.
    QRect area = screens.first();
    qint64 best = 0;
    for (const QRect &screen : screens) {
        const QRect common = screen.intersected(saved);
        const qint64 overlap = qint64(common.width()) * common.height();
        if (overlap > best) {
            best = overlap;
            area = screen;
        }
    }
    // No larger than the screen, never below the minimum; inside the screen, and a window larger
    // than the screen keeps its top-left corner (its title bar) on it.
    const int width = std::max(std::min(saved.width(), area.width()), int(kMinimumWidth));
    const int height = std::max(std::min(saved.height(), area.height()), int(kMinimumHeight));
    const int x = std::max(area.left(), std::min(saved.x(), area.x() + area.width() - width));
    const int y = std::max(area.top(), std::min(saved.y(), area.y() + area.height() - height));
    return {x, y, width, height};
}

void WindowManager::saveGeometry(const QString &docId, const QQuickWindow *window)
{
    const QRect g = window->geometry();
    const std::string id = docId.toStdString();
    const std::string text = QStringLiteral("%1,%2,%3,%4")
                                 .arg(g.x())
                                 .arg(g.y())
                                 .arg(g.width())
                                 .arg(g.height())
                                 .toStdString();
    paperline::bridge::core_set_window_geometry(rustStr(id), rustStr(text));
}
