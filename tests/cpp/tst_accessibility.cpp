// SPDX-License-Identifier: AGPL-3.0-or-later
#include <QtCore/QDirIterator>
#include <QtCore/QHash>
#include <QtCore/QJsonDocument>
#include <QtCore/QJsonObject>
#include <QtCore/QPointer>
#include <QtCore/QRegularExpression>
#include <QtCore/QSet>
#include <QtGui/QAccessible>
#include <QtQml/QQmlApplicationEngine>
#include <QtQml/QQmlProperty>
#include <QtQuick/QQuickItem>
#include <QtQuick/QQuickWindow>

#include <string>

#include "pl_bridge/src/library.cxxqt.h"
#include "scene_tools.h"
#include "test_main.h"
#include "thumbprovider.h"
#include "windows.h"

using scenetools::find;

namespace {

rust::Str rustStr(const std::string &text)
{
    return rust::Str(text.data(), text.size());
}

bool syncStatus(const QString &json)
{
    const std::string text = json.toStdString();
    return paperline::bridge::seam_sync_status(rustStr(text));
}

bool device(const QString &json)
{
    const std::string text = json.toStdString();
    return paperline::bridge::seam_device(rustStr(text));
}

bool sessionState(const QString &docId, const QString &json)
{
    const std::string id = docId.toStdString();
    const std::string text = json.toStdString();
    return paperline::bridge::seam_session_state(rustStr(id), rustStr(text));
}

// `base` with the keys of `extra` replaced (both JSON objects).
QString merged(const char *base, const char *extra)
{
    QJsonObject object = QJsonDocument::fromJson(QByteArray(base)).object();
    const QJsonObject more = QJsonDocument::fromJson(QByteArray(extra)).object();
    for (auto it = more.begin(); it != more.end(); ++it) {
        object.insert(it.key(), it.value());
    }
    return QString::fromUtf8(QJsonDocument(object).toJson(QJsonDocument::Compact));
}

const char kSyncOnline[] = R"({"paired": true, "connected": true, "serverLabel": "Synthetic server",
    "serverKind": "rmfakecloud", "notice": ""})";
const char kDeviceIdle[] = R"({"state": "idle", "ssh": "notChecked", "address": "", "foundBy": "",
    "hostKeyFingerprint": "", "previousHostKeyFingerprint": "", "model": "", "software": "", "infoReadMs": null,
    "hasPassword": false, "message": "", "backupState": "idle", "backupPhase": "", "backupPass": 0, "backupDone": 0,
    "backupTotal": 0, "backupPath": "", "backupChanged": [], "candidates": []})";

bool derivesFrom(const QObject *object, const char *className)
{
    for (const QMetaObject *mo = object->metaObject(); mo != nullptr; mo = mo->superClass()) {
        if (qstrcmp(mo->className(), className) == 0) {
            return true;
        }
    }
    return false;
}

// Every popup under `root` (menus, sheets, dialogs, select lists), tool tips left out: they hold
// no control. Breadth first over QObject children and child items, so a popup declared inside an
// item, a Loader's screen or another popup is found too.
QList<QObject *> popupsUnder(QObject *root)
{
    QList<QObject *> popups;
    QList<QObject *> queue{root};
    QSet<QObject *> seen;
    while (!queue.isEmpty()) {
        QObject *object = queue.takeFirst();
        if (object == nullptr || seen.contains(object)) {
            continue;
        }
        seen.insert(object);
        if (object != root && derivesFrom(object, "QQuickPopup")
            && !derivesFrom(object, "QQuickToolTip")) {
            popups << object;
        }
        const auto children = object->children();
        for (QObject *child : children) {
            queue << child;
        }
        if (auto *item = qobject_cast<QQuickItem *>(object)) {
            const auto items = item->childItems();
            for (QQuickItem *child : items) {
                queue << child;
            }
        }
    }
    return popups;
}

} // namespace

// Spec §4.11 over every M1 screen (Task E16): every interactive item has a role and a name, in
// every state a screen shows and with every menu, sheet and dialog open; the tab order runs rail
// → header → content → inspector and stops only on named controls; key caps are never names;
// the canvas is one image with a text alternative; the minimum window is one value.
class TestAccessibility : public QObject
{
    Q_OBJECT

    std::unique_ptr<QQmlApplicationEngine> m_engine;
    std::unique_ptr<WindowManager> m_windows;
    // The library's notebooks (folder, id), folders walked breadth first.
    QList<std::pair<QString, QString>> m_notebooks;

    QQuickWindow *mainWindow() const
    {
        return qobject_cast<QQuickWindow *>(m_engine->rootObjects().value(0));
    }

    // The roles of controls a user acts on (a button that opens a menu included).
    static bool interactive(QAccessibleInterface *iface)
    {
        static const QList<QAccessible::Role> roles = {QAccessible::Button, QAccessible::ButtonMenu,
            QAccessible::ButtonDropDown, QAccessible::CheckBox, QAccessible::RadioButton,
            QAccessible::ComboBox, QAccessible::EditableText, QAccessible::SpinBox,
            QAccessible::PageTab, QAccessible::Link, QAccessible::MenuItem, QAccessible::ListItem,
            QAccessible::TreeItem, QAccessible::Cell, QAccessible::Slider, QAccessible::Dial};
        return roles.contains(iface->role());
    }

    // A control's accessible name. A password edit is the one exception Qt makes: it exposes no
    // name for it (QQuickAccessibleAttached), so its label is its description (E2's PlTextField,
    // CA59).
    static QString nameOf(QAccessibleInterface *iface)
    {
        return iface->text(
            iface->state().passwordEdit ? QAccessible::Description : QAccessible::Name);
    }

    static QString describe(QQuickItem *item)
    {
        if (item == nullptr) {
            return QStringLiteral("nothing");
        }
        return item->objectName().isEmpty() ? QString::fromLatin1(item->metaObject()->className())
                                            : item->objectName();
    }

    // Every visible interactive item under root: an accessible role and a non-empty name.
    static QStringList unnamed(QQuickItem *root)
    {
        QStringList offenders;
        QList<QQuickItem *> stack{root};
        while (!stack.isEmpty()) {
            QQuickItem *item = stack.takeLast();
            if (!item->isVisible()) {
                continue;
            }
            QAccessibleInterface *iface = QAccessible::queryAccessibleInterface(item);
            if (iface != nullptr && interactive(iface) && nameOf(iface).trimmed().isEmpty()) {
                offenders << QStringLiteral("%1 (%2)").arg(describe(item)).arg(int(iface->role()));
            }
            const auto children = item->childItems();
            for (QQuickItem *child : children) {
                stack << child;
            }
        }
        return offenders;
    }

    // A Tab stop is a control a screen reader can name (M3: an interactive item without any
    // Accessible.role would escape unnamed()): an interactive role, or the canvas's one image
    // (spec §4.11), with a name. "" when it is.
    static QString tabStopProblem(QQuickItem *item)
    {
        if (item == nullptr) {
            return {};
        }
        QAccessibleInterface *iface = QAccessible::queryAccessibleInterface(item);
        if (iface == nullptr) {
            return QStringLiteral("%1: no accessible interface").arg(describe(item));
        }
        if (!interactive(iface) && iface->role() != QAccessible::Graphic) {
            return QStringLiteral("%1: role %2").arg(describe(item)).arg(int(iface->role()));
        }
        if (nameOf(iface).trimmed().isEmpty()) {
            return QStringLiteral("%1: no name").arg(describe(item));
        }
        return {};
    }

    // The KeyCap an item belongs to (itself or an ancestor), or null.
    static QQuickItem *keyCapOf(QQuickItem *item)
    {
        for (QQuickItem *p = item; p != nullptr; p = p->parentItem()) {
            if (QByteArray(p->metaObject()->className()).startsWith("KeyCap")) {
                return p;
            }
        }
        return nullptr;
    }

    // Spec §4.11: key caps are shortcut descriptions, not names. What a screen reader is given,
    // the accessibility tree from the window down, never holds a name from inside a key cap (the
    // cap or its label announced on its own), and the control that shows a cap (its nearest
    // interactive ancestor in that tree) is there and not named by the cap's keys. `caps` gets the
    // number of key caps shown.
    static QStringList keyCapProblems(QQuickWindow *w, int *caps)
    {
        QStringList problems;
        QList<QQuickItem *> shown;
        QList<QQuickItem *> stack{w->contentItem()};
        while (!stack.isEmpty()) {
            QQuickItem *item = stack.takeLast();
            if (!item->isVisible()) {
                continue;
            }
            if (QByteArray(item->metaObject()->className()).startsWith("KeyCap")) {
                shown << item;
            }
            const auto children = item->childItems();
            for (QQuickItem *child : children) {
                stack << child;
            }
        }
        *caps = int(shown.size());
        // The tree a screen reader walks: each item in it with its interface.
        QHash<QQuickItem *, QAccessibleInterface *> tree;
        QList<QAccessibleInterface *> queue{QAccessible::queryAccessibleInterface(w)};
        QSet<QAccessibleInterface *> seen;
        while (!queue.isEmpty() && seen.size() < 50000) {
            QAccessibleInterface *iface = queue.takeFirst();
            if (iface == nullptr || seen.contains(iface)) {
                continue;
            }
            seen.insert(iface);
            if (auto *item = qobject_cast<QQuickItem *>(iface->object()); item != nullptr) {
                tree.insert(item, iface);
                const QString name = iface->text(QAccessible::Name).trimmed();
                if (QQuickItem *cap = keyCapOf(item);
                    cap != nullptr && item->isVisible() && !name.isEmpty()) {
                    problems << QStringLiteral("key cap \"%1\" announced as \"%2\"")
                                    .arg(cap->property("keys").toString(), name);
                }
            }
            for (int i = 0; i < iface->childCount(); ++i) {
                queue << iface->child(i);
            }
        }
        for (QQuickItem *cap : std::as_const(shown)) {
            const QString keys = cap->property("keys").toString().trimmed();
            QQuickItem *holder = cap->parentItem();
            while (
                holder != nullptr && !(tree.contains(holder) && interactive(tree.value(holder)))) {
                holder = holder->parentItem();
            }
            if (holder == nullptr) {
                problems << QStringLiteral("no control in the accessibility tree shows key cap "
                                           "\"%1\"")
                                .arg(keys);
            } else if (!keys.isEmpty() && nameOf(tree.value(holder)).trimmed() == keys) {
                problems
                    << QStringLiteral("%1 named by its key cap \"%2\"").arg(describe(holder), keys);
            }
        }
        return problems;
    }

    // The whole window as it is now: unnamed controls and key caps used as names.
    static QStringList scan(QQuickWindow *w, const QString &where)
    {
        QStringList problems;
        int caps = 0;
        const QStringList found = unnamed(w->contentItem()) + keyCapProblems(w, &caps);
        for (const QString &p : found) {
            problems << where + QStringLiteral(": ") + p;
        }
        return problems;
    }

    // Whether the user can reach `popup` now: the item that declares it (its nearest QObject
    // ancestor that is an item) shows, or it belongs to the window itself. Not its `parent`: a
    // sheet's is the window's overlay, which shows only while a popup is open.
    static bool reachable(QObject *popup)
    {
        QObject *p = popup->parent();
        while (p != nullptr && qobject_cast<QQuickItem *>(p) == nullptr) {
            p = p->parent();
        }
        return p == nullptr || static_cast<QQuickItem *>(p)->isVisible();
    }

    // Opens, one at a time, every popup under `root` (the window, or an open popup) the user can
    // reach (menus, sheets, dialogs, select lists), scans window `w` while it is open and closes it
    // again; the popups inside an open one are swept while it is open. A popup the state opened
    // already (a sheet) is scanned and left open. `opened` gets each popup's objectName; `doc` is
    // the document an export dialog is opened for (as the editor and the library open it).
    QStringList sweepPopups(QQuickWindow *w, QObject *root, const QString &where,
        const QString &doc, QStringList *opened, QSet<QObject *> *done = nullptr)
    {
        QSet<QObject *> own;
        done = done != nullptr ? done : &own;
        QStringList problems;
        QList<QPointer<QObject>> popups;
        for (QObject *popup : popupsUnder(root)) {
            popups << popup;
        }
        for (const QPointer<QObject> &guarded : std::as_const(popups)) {
            QObject *popup = guarded.data();
            // A popup can go with what made it while another was open (a step, a delegate).
            if (popup == nullptr || done->contains(popup) || !reachable(popup)) {
                continue;
            }
            done->insert(popup);
            const QString name = popup->objectName().isEmpty()
                ? QString::fromLatin1(popup->metaObject()->className())
                : popup->objectName();
            const bool wasOpen = popup->property("visible").toBool();
            if (!wasOpen) {
                QObject *owner = popup->parent();
                if (popup->objectName() == QLatin1String("exportDialog")) {
                    QMetaObject::invokeMethod(popup, "openFor",
                        Q_ARG(QVariant, QVariant(QVariantList{doc})),
                        Q_ARG(QVariant, QVariant(QVariantList{})),
                        Q_ARG(QString, QStringLiteral("pdf")));
                } else if (popup->objectName() == QLatin1String("contextMenu") && owner != nullptr
                    && scenetools::library()->property("currentRow").toInt() >= 0) {
                    // Its items are set for the row it opens on (LibraryScreen.openContextMenu).
                    QMetaObject::invokeMethod(owner, "openContextMenuAtCurrent");
                } else {
                    QMetaObject::invokeMethod(popup, "open");
                }
                if (!QTest::qWaitFor(
                        [popup] { return popup->property("opened").toBool(); }, 5000)) {
                    problems << QStringLiteral("%1: %2 did not open").arg(where, name);
                    continue;
                }
            }
            *opened << name;
            const QString inside = where + QStringLiteral(" / ") + name;
            problems += scan(w, inside);
            problems += sweepPopups(w, popup, inside, doc, opened, done);
            if (!wasOpen) {
                QMetaObject::invokeMethod(popup, "close");
                if (!QTest::qWaitFor(
                        [popup] { return !popup->property("visible").toBool(); }, 5000)) {
                    problems << QStringLiteral("%1: %2 did not close").arg(where, name);
                }
            }
        }
        return problems;
    }

    // Logs each distinct problem once, with how often and where it was first seen (a failure
    // message is cut short, and QTest stops logging after 2,000 warnings), and says whether there
    // were none. A problem is "<where>: <what>".
    static bool reported(const QStringList &problems)
    {
        QStringList order;
        QHash<QString, std::pair<int, QString>> seen; // what → (count, first where)
        for (const QString &p : problems) {
            const qsizetype cut = p.lastIndexOf(QLatin1String(": "));
            const QString what = cut < 0 ? p : p.mid(cut + 2);
            const QString where = cut < 0 ? QString() : p.left(cut);
            auto it = seen.find(what);
            if (it == seen.end()) {
                order << what;
                seen.insert(what, {1, where});
            } else {
                ++it->first;
            }
        }
        for (const QString &what : std::as_const(order)) {
            const auto &[count, where] = seen.value(what);
            qWarning("%s (%d times; first in %s)", qPrintable(what), count, qPrintable(where));
        }
        return problems.isEmpty();
    }

    // The window, then the window with each of its popups open.
    QStringList scanAll(
        QQuickWindow *w, const QString &where, const QString &doc, QStringList *opened)
    {
        return scan(w, where) + sweepPopups(w, w, where, doc, opened);
    }

    // The editor window of notebook `doc`, ready, at `size`.
    QQuickWindow *openEditor(const QString &doc, QSize size = QSize(1100, 800))
    {
        m_windows->openDocument(doc);
        QQuickWindow *editor = m_windows->windowFor(doc);
        if (editor == nullptr) {
            return nullptr;
        }
        QObject *session = editor->property("session").value<QObject *>();
        if (!QTest::qWaitFor(
                [session] {
                    return session->property("state").toString() == QLatin1String("ready");
                },
                20000)) {
            return nullptr;
        }
        editor->resize(size);
        return QTest::qWaitFor([editor, size] { return editor->size() == size; }, 5000) ? editor
                                                                                        : nullptr;
    }

    bool closeEditor(QQuickWindow *editor)
    {
        QMetaObject::invokeMethod(editor->property("session").value<QObject *>(), "close");
        return QTest::qWaitFor([this] { return m_windows->openCount() == 0; }, 5000);
    }

    static int region(QQuickItem *item)
    {
        // 0 rail, 1 header, 2 filter row, 3 content, 4 inspector; -1 elsewhere.
        for (QQuickItem *p = item; p != nullptr; p = p->parentItem()) {
            const QString n = p->objectName();
            if (QByteArray(p->metaObject()->className()).startsWith("IconRail")) {
                return 0;
            }
            if (n == QLatin1String("searchPill") || n == QLatin1String("splitMain")
                || n == QLatin1String("splitChevron")) {
                return 1;
            }
            if (n == QLatin1String("filterRow")) {
                return 2;
            }
            if (n == QLatin1String("libraryGrid") || n == QLatin1String("libraryList")) {
                return 3;
            }
            if (n == QLatin1String("libraryInspector")) {
                return 4;
            }
        }
        return -1;
    }

private slots:
    void initTestCase()
    {
        QAccessible::setActive(true);
        QVERIFY(paperline::bridge::seam_library(61, 4, 2, 1, 2));
        QVERIFY(syncStatus(QString::fromLatin1(kSyncOnline)));
        m_engine = std::make_unique<QQmlApplicationEngine>();
        m_engine->addImageProvider(QStringLiteral("thumb"), new ThumbnailProvider);
        m_windows
            = std::make_unique<WindowManager>(m_engine.get(), TestCore::current()->instances());
        // As main.cpp wires it: an activated document opens its window.
        QObject::connect(TestCore::current()->instances()->library(),
            &paperline::bridge::LibraryModel::openDocument, m_windows.get(),
            &WindowManager::openDocument);
        m_engine->loadFromModule("Paperline", "Main");
        QVERIFY(mainWindow() != nullptr);
        mainWindow()->resize(1100, 800);
        mainWindow()->show();
        QVERIFY(QTest::qWaitForWindowExposed(mainWindow()));
        // The library's root: its folders, and the documents that are neither in a folder nor in
        // the trash.
        QObject *library = scenetools::library();
        QTRY_VERIFY(
            !library->property("loading").toBool() && library->property("count").toInt() > 0);
        qInfo("library root: %d rows (%d folders)", library->property("count").toInt(),
            library->property("countFolders").toInt());
        QVERIFY(library->property("countFolders").toInt() > 0);
        m_notebooks = scenetools::notebooks();
        QVERIFY(!m_notebooks.isEmpty());
    }

    // A slot that failed half way leaves no document window or session override behind, and the
    // next one starts on the library.
    void cleanup()
    {
        for (const auto &notebook : std::as_const(m_notebooks)) {
            sessionState(notebook.second, QString());
        }
        if (m_windows->openCount() > 0) {
            m_windows->closeAll();
            QTRY_COMPARE(m_windows->openCount(), 0);
        }
        mainWindow()->setProperty("route", QStringLiteral("library"));
    }

    void cleanupTestCase()
    {
        m_windows.reset();
        m_engine.reset();
    }

    void library_settings_and_first_run_name_every_control()
    {
        QQuickWindow *w = mainWindow();
        for (const char *route : {"library", "settings", "firstrun"}) {
            w->setProperty("route", QString::fromLatin1(route));
            QTRY_VERIFY(find(w, QStringLiteral("screen")) != nullptr);
            const QStringList offenders = unnamed(w->contentItem());
            QVERIFY2(offenders.isEmpty(),
                qPrintable(QStringLiteral("%1: %2").arg(
                    QLatin1String(route), offenders.join(QLatin1String(", ")))));
        }
        w->setProperty("route", QStringLiteral("library"));
    }

    void every_first_run_step_names_every_control()
    {
        QQuickWindow *w = mainWindow();
        w->setProperty("route", QStringLiteral("firstrun"));
        // The Loader's item is not a QObject child of the window's items: found through the item
        // tree.
        QObject *flow = nullptr;
        QTRY_VERIFY((flow = find(w->contentItem(), QStringLiteral("firstRun"))) != nullptr);
        QStringList problems;
        QStringList opened;
        for (int step = 1; step <= 5; ++step) {
            flow->setProperty("step", step);
            QTRY_COMPARE(flow->property("step").toInt(), step);
            problems += scanAll(w, QStringLiteral("step %1").arg(step), QString(), &opened);
        }
        // The tablet step in each state that shows other controls (the candidates' list, retry).
        flow->setProperty("step", 4);
        for (const char *state :
            {R"({"state": "discovering", "ssh": "waiting"})",
                R"({"state": "found", "address": "192.0.2.40", "foundBy": "lanScan", "ssh": "reachable"})",
                R"({"state": "notFound", "message": "notFound"})",
                R"({"state": "multiple", "candidates": [
                     {"address": "192.0.2.40", "banner": "SSH-2.0-dropbear", "foundBy": "lanScan"},
                     {"address": "192.0.2.41", "banner": "SSH-2.0-dropbear", "foundBy": "lanScan"}]})"}) {
            QVERIFY(device(merged(kDeviceIdle, state)));
            QTest::qWait(0);
            problems += scan(w, QStringLiteral("tablet step %1").arg(QLatin1String(state)));
        }
        QVERIFY(device(QString::fromLatin1(kDeviceIdle)));
        w->setProperty("route", QStringLiteral("library"));
        QVERIFY2(reported(problems), "the problems are listed above");
    }

    // I2: the library in each state that shows other controls, with every menu open.
    void the_library_names_every_control_in_every_state_and_menu()
    {
        QQuickWindow *w = mainWindow();
        w->setProperty("route", QStringLiteral("library"));
        QTRY_VERIFY(find(w, QStringLiteral("library")) != nullptr);
        QObject *library = scenetools::library();
        const QString doc = m_notebooks.first().second;
        QStringList problems;
        QStringList opened;
        // A selected document (the inspector's actions) and a current card (the context menu acts
        // on it).
        const int row = [] {
            QAbstractItemModel *rows = scenetools::libraryRows();
            for (int r = 0; r < rows->rowCount(); ++r) {
                if (rows->data(rows->index(r, 0), scenetools::kKindRole).toString()
                    != QLatin1String("folder")) {
                    return r;
                }
            }
            return -1;
        }();
        QVERIFY(row >= 0);
        QMetaObject::invokeMethod(
            library, "select", Q_ARG(int, row), Q_ARG(QString, QStringLiteral("replace")));
        library->setProperty("currentRow", row);
        QTRY_COMPARE(library->property("selectionCount").toInt(), 1);
        problems += scanAll(w, QStringLiteral("library grid"), doc, &opened);
        library->setProperty("layoutMode", QStringLiteral("list"));
        QTRY_VERIFY(find(w, QStringLiteral("libraryList")) != nullptr);
        problems += scan(w, QStringLiteral("library list"));
        library->setProperty("layoutMode", QStringLiteral("grid"));
        QMetaObject::invokeMethod(library, "clearSelection");
        library->setProperty("currentRow", -1);
        // The notices: the offline bar and the banner with its action.
        for (const char *notice : {R"({"connected": false, "notice": "offline"})",
                 R"({"notice": "sync10"})", R"({"notice": "keyringLocked"})"}) {
            QVERIFY(syncStatus(merged(kSyncOnline, notice)));
            QTest::qWait(0);
            problems += scan(w, QStringLiteral("library %1").arg(QLatin1String(notice)));
        }
        QVERIFY(syncStatus(QString::fromLatin1(kSyncOnline)));
        // The other views: tags (tabs and the tag strip), favourites, trash.
        for (const char *view : {"tags", "favorites", "trash"}) {
            QVERIFY(scenetools::settleRows(
                [library, view] { library->setProperty("view", QString::fromLatin1(view)); }));
            problems
                += scanAll(w, QStringLiteral("library %1").arg(QLatin1String(view)), doc, &opened);
        }
        QVERIFY(scenetools::settleRows(
            [library] { library->setProperty("view", QStringLiteral("files")); }));
        opened.removeDuplicates();
        opened.sort();
        qInfo("opened: %s", qPrintable(opened.join(QLatin1String(", "))));
        QVERIFY2(reported(problems), "the problems are listed above");
        for (const char *name : {"splitMenu", "contextMenu", "selectMenu", "exportDialog"}) {
            QVERIFY2(opened.contains(QLatin1String(name)), name);
        }
    }

    // I2: Settings with a tablet in each state that shows other controls, with every sheet,
    // dialog and select list open.
    void settings_name_every_control_in_every_state_and_sheet()
    {
        QQuickWindow *w = mainWindow();
        w->setProperty("route", QStringLiteral("settings"));
        QTRY_VERIFY(find(w, QStringLiteral("settingsFlick")) != nullptr);
        QStringList problems;
        QStringList opened;
        for (const char *state :
            {"{}",
                R"({"state": "found", "ssh": "reachable", "address": "192.0.2.40", "foundBy": "lanScan",
                     "hostKeyFingerprint": "SHA256:synthetic-host-key", "model": "reMarkable 2",
                     "software": "3.0.0.0", "infoReadMs": 1767173400000, "hasPassword": true})",
                R"({"state": "found", "ssh": "hostKeyUnknown", "address": "192.0.2.40",
                     "hostKeyFingerprint": "SHA256:synthetic-host-key"})",
                R"({"state": "found", "ssh": "reachable", "address": "192.0.2.40", "hasPassword": true,
                     "backupState": "running", "backupPhase": "copying", "backupDone": 50, "backupTotal": 200})"}) {
            QVERIFY(device(merged(kDeviceIdle, state)));
            QTest::qWait(0);
            problems += scanAll(
                w, QStringLiteral("settings %1").arg(QLatin1String(state)), QString(), &opened);
        }
        QVERIFY(device(QString::fromLatin1(kDeviceIdle)));
        w->setProperty("route", QStringLiteral("library"));
        opened.removeDuplicates();
        opened.sort();
        qInfo("opened: %s", qPrintable(opened.join(QLatin1String(", "))));
        QVERIFY2(reported(problems), "the problems are listed above");
        for (const char *name :
            {"aboutSheet", "unpairSheet", "hostKeySheet", "backupDialog", "selectMenu"}) {
            QVERIFY2(opened.contains(QLatin1String(name)), name);
        }
    }

    // I2: the editor with tray or rail, at the minimum width (the filmstrip's page-actions menu),
    // with the find bar and the overview, with every menu, sheet and dialog open, and in each
    // state other than ready (§4.4.7).
    void the_editor_names_every_control_in_every_state_sheet_and_menu()
    {
        const QString doc = m_notebooks.first().second;
        QQuickWindow *editor = openEditor(doc);
        QVERIFY(editor != nullptr && editor != mainWindow());
        editor->setProperty("panelsChosen", true);
        QStringList problems;
        QStringList opened;
        for (const char *tray : {"tray", "rail"}) {
            editor->setProperty("trayMode", QString::fromLatin1(tray));
            QTRY_COMPARE(editor->property("trayMode").toString(), QString::fromLatin1(tray));
            problems += scanAll(
                editor, QStringLiteral("editor %1").arg(QLatin1String(tray)), doc, &opened);
        }
        editor->setProperty("trayMode", QStringLiteral("tray"));
        editor->setProperty("findOpen", true);
        QTRY_VERIFY(find(editor, QStringLiteral("findBar"))->property("visible").toBool());
        problems += scan(editor, QStringLiteral("editor find bar"));
        editor->setProperty("findOpen", false);
        editor->setProperty("overviewOpen", true);
        QTRY_VERIFY(find(editor, QStringLiteral("pageOverview"))->property("visible").toBool());
        problems += scanAll(editor, QStringLiteral("editor overview"), doc, &opened);
        editor->setProperty("overviewOpen", false);
        // The minimum window: the filmstrip's operations in one page-actions menu.
        editor->resize(840, 640);
        QTRY_COMPARE(editor->size(), QSize(840, 640));
        problems += scanAll(editor, QStringLiteral("editor 840"), doc, &opened);
        editor->resize(1100, 800);
        QTRY_COMPARE(editor->size(), QSize(1100, 800));
        // The states other than ready, as the goldens show them (a session in them has no page).
        for (const char *json :
            {R"({"state": "downloading", "downloadDone": 2, "downloadTotal": 5})",
                R"({"state": "needsPassword"})",
                R"({"state": "epubPending", "messageId": "epubPending"})",
                R"({"state": "error", "messageId": "downloadFailed"})",
                R"({"state": "error", "messageId": "newerFormat"})"}) {
            const QJsonObject wanted = QJsonDocument::fromJson(QByteArray(json)).object();
            QVERIFY(sessionState(
                doc, merged(R"({"pageCount": 0, "pageInfo": {}, "layers": []})", json)));
            QObject *session = editor->property("session").value<QObject *>();
            // The state and its message both show (one error follows another).
            QTRY_VERIFY(session->property("state").toString()
                    == wanted.value(QLatin1String("state")).toString()
                && session->property("messageId").toString()
                    == wanted.value(QLatin1String("messageId")).toString());
            problems += scanAll(
                editor, QStringLiteral("editor %1").arg(QLatin1String(json)), doc, &opened);
        }
        QVERIFY(sessionState(doc, QString()));
        QTRY_COMPARE(editor->property("session").value<QObject *>()->property("state").toString(),
            QStringLiteral("ready"));
        QVERIFY(closeEditor(editor));
        opened.removeDuplicates();
        opened.sort();
        qInfo("opened: %s", qPrintable(opened.join(QLatin1String(", "))));
        QVERIFY2(reported(problems), "the problems are listed above");
        for (const char *name : {"fitMenu", "pageMenu", "pageOperationsMenu", "exportDialog",
                 "passwordSheet", "selectMenu"}) {
            QVERIFY2(opened.contains(QLatin1String(name)), name);
        }
    }

    // M2: the canvas's text alternative is the typed text of the page it shows (spec §4.11;
    // CR-E16-1), on a page that has some.
    void the_canvas_is_one_image_described_by_its_typed_text()
    {
        bool checked = false;
        for (const auto &[folder, doc] : std::as_const(m_notebooks)) {
            QQuickWindow *editor = openEditor(doc);
            QVERIFY(editor != nullptr);
            QObject *session = editor->property("session").value<QObject *>();
            if (session->property("hasTypedText").toBool()) {
                QObject *canvas = find(editor->contentItem(), QStringLiteral("canvas"));
                QVERIFY(canvas != nullptr);
                QAccessibleInterface *iface = QAccessible::queryAccessibleInterface(canvas);
                QCOMPARE(iface->role(), QAccessible::Graphic);
                QVERIFY(iface->text(QAccessible::Name).startsWith(QLatin1String("Page 1 of ")));
                QTRY_VERIFY(!session->property("pageText").toString().isEmpty());
                QCOMPARE(iface->text(QAccessible::Description),
                    session->property("pageText").toString());
                checked = true;
            }
            QVERIFY(closeEditor(editor));
            if (checked) {
                break;
            }
        }
        QVERIFY2(checked, "no notebook of the library has typed text on its first page");
    }

    void tab_order_runs_rail_header_content_inspector()
    {
        QQuickWindow *w = mainWindow();
        w->setProperty("route", QStringLiteral("library"));
        QTRY_VERIFY(find(w, QStringLiteral("library")) != nullptr);
        // A selected document: the inspector then holds its actions (with nothing selected it shows
        // the folder's summary, text without a control, which the keyboard rightly passes by).
        QObject *library = scenetools::library();
        auto *rows = scenetools::libraryRows();
        int document = -1;
        for (int row = 0; row < rows->rowCount() && document < 0; ++row) {
            if (rows->data(rows->index(row, 0), scenetools::kKindRole).toString()
                != QLatin1String("folder")) {
                document = row;
            }
        }
        QVERIFY(document >= 0);
        QMetaObject::invokeMethod(
            library, "select", Q_ARG(int, document), Q_ARG(QString, QStringLiteral("replace")));
        QTRY_COMPARE(library->property("selectionCount").toInt(), 1);
        w->requestActivate();
        QTRY_VERIFY(w->isActive());
        int last = -1;
        QList<int> seen;
        QStringList trail; // what each Tab focused, for the failure message
        QStringList stops; // M3: Tab stops a screen reader cannot name
        for (int i = 0; i < 60; ++i) {
            QTest::keyClick(w, Qt::Key_Tab);
            const int r = region(w->activeFocusItem());
            trail << QStringLiteral("%1:%2").arg(describe(w->activeFocusItem())).arg(r);
            if (const QString p = tabStopProblem(w->activeFocusItem()); !p.isEmpty()) {
                stops << p;
            }
            if (r < 0) {
                continue;
            }
            if (!seen.isEmpty() && r < last) {
                break; // wrapped around to the start
            }
            if (seen.isEmpty() || r != last) {
                seen << r;
            }
            last = r;
        }
        QVERIFY2(seen == (QList<int>{0, 1, 2, 3, 4}), qPrintable(trail.join(QLatin1String(" "))));
        QVERIFY2(stops.isEmpty(), qPrintable(stops.join(QLatin1String(", "))));
        QMetaObject::invokeMethod(library, "clearSelection");
    }

    // I1: key caps are never names, where key caps show: the search pill's (library, 1100 px), the
    // shortcut rows (Settings) and the Return hints (first run); the editor shows none.
    void key_caps_are_not_names()
    {
        QQuickWindow *w = mainWindow();
        QStringList problems;
        const auto check = [w, &problems](const QString &where, bool expectCaps) {
            int caps = 0;
            const QStringList found = keyCapProblems(w, &caps);
            qInfo("%s: %d key caps", qPrintable(where), caps);
            for (const QString &p : found) {
                problems << where + QStringLiteral(": ") + p;
            }
            if (expectCaps && caps == 0) {
                problems << where + QStringLiteral(": no key cap shown");
            }
        };
        w->setProperty("route", QStringLiteral("library"));
        QTRY_VERIFY(find(w, QStringLiteral("searchKeys")) != nullptr);
        check(QStringLiteral("library"), true);
        w->setProperty("route", QStringLiteral("settings"));
        QTRY_VERIFY(find(w, QStringLiteral("shortcutsCard")) != nullptr);
        check(QStringLiteral("settings"), true);
        w->setProperty("route", QStringLiteral("firstrun"));
        QObject *flow = nullptr;
        QTRY_VERIFY((flow = find(w->contentItem(), QStringLiteral("firstRun"))) != nullptr);
        flow->setProperty("step", 1);
        QTRY_COMPARE(flow->property("step").toInt(), 1);
        check(QStringLiteral("first run"), true);
        w->setProperty("route", QStringLiteral("library"));
        QVERIFY2(reported(problems), "the problems are listed above");
    }

    void the_minimum_window_is_one_value()
    {
        QObject *theme = m_engine->singletonInstance<QObject *>("Paperline.Style", "Theme");
        QCOMPARE(theme->property("minWindowWidth").toInt(), WindowManager::kMinimumWidth);
        QCOMPARE(theme->property("minWindowHeight").toInt(), WindowManager::kMinimumHeight);
        QCOMPARE(mainWindow()->minimumWidth(), WindowManager::kMinimumWidth);
        QCOMPARE(mainWindow()->minimumHeight(), WindowManager::kMinimumHeight);
    }

    // E2's hand-off (CA59): a menu's popup is announced as a popup menu, a sheet as a dialog named
    // by its title.
    void menus_are_popup_menus_and_sheets_are_dialogs_named_by_their_title()
    {
        QQuickWindow *w = mainWindow();
        w->setProperty("route", QStringLiteral("library"));
        QObject *menu = nullptr;
        QTRY_VERIFY((menu = find(w->contentItem(), QStringLiteral("splitMenu"))) != nullptr);
        QVERIFY(QMetaObject::invokeMethod(menu, "open"));
        QTRY_VERIFY(menu->property("opened").toBool());
        QAccessibleInterface *menuIface = QAccessible::queryAccessibleInterface(popupItem(menu));
        QVERIFY(menuIface != nullptr);
        QCOMPARE(menuIface->role(), QAccessible::PopupMenu);
        QVERIFY(QMetaObject::invokeMethod(menu, "close"));
        QTRY_VERIFY(!menu->property("visible").toBool());

        w->setProperty("route", QStringLiteral("settings"));
        QObject *sheet = nullptr;
        QTRY_VERIFY((sheet = find(w->contentItem(), QStringLiteral("aboutSheet"))) != nullptr);
        QVERIFY(QMetaObject::invokeMethod(sheet, "open"));
        QTRY_VERIFY(sheet->property("opened").toBool());
        QAccessibleInterface *sheetIface = QAccessible::queryAccessibleInterface(popupItem(sheet));
        QVERIFY(sheetIface != nullptr);
        QCOMPARE(sheetIface->role(), QAccessible::Dialog);
        QCOMPARE(sheetIface->text(QAccessible::Name), sheet->property("title").toString());
        QVERIFY(!sheetIface->text(QAccessible::Name).isEmpty());

        // Spec §4.11: a sheet traps the keyboard focus.
        w->requestActivate();
        QTRY_VERIFY(w->isActive());
        QTRY_VERIFY(inside(w->activeFocusItem(), popupItem(sheet)));
        for (int i = 0; i < 12; ++i) {
            QTest::keyClick(w, Qt::Key_Tab);
            QVERIFY2(inside(w->activeFocusItem(), popupItem(sheet)),
                qPrintable(QStringLiteral("Tab %1 left the sheet for %2")
                        .arg(i + 1)
                        .arg(describe(w->activeFocusItem()))));
        }
        QVERIFY(QMetaObject::invokeMethod(sheet, "close"));
        QTRY_VERIFY(!sheet->property("visible").toBool());
        w->setProperty("route", QStringLiteral("library"));
    }

    // E6's hand-off (CA74): the type chips are checkable and say which one is checked; the current
    // card is announced as focused.
    void filter_chips_are_checkable_and_the_current_card_has_the_focus()
    {
        QQuickWindow *w = mainWindow();
        w->setProperty("route", QStringLiteral("library"));
        QObject *library = scenetools::library();
        library->setProperty("filter", QStringLiteral("all"));
        QQuickItem *all = nullptr;
        QQuickItem *pdf = nullptr;
        QTRY_VERIFY(
            (all = qobject_cast<QQuickItem *>(find(w->contentItem(), QStringLiteral("chip-all"))))
            != nullptr);
        QTRY_VERIFY(
            (pdf = qobject_cast<QQuickItem *>(find(w->contentItem(), QStringLiteral("chip-pdf"))))
            != nullptr);
        QAccessibleInterface *allIface = QAccessible::queryAccessibleInterface(all);
        QAccessibleInterface *pdfIface = QAccessible::queryAccessibleInterface(pdf);
        QVERIFY(allIface->state().checkable && allIface->state().checked);
        QVERIFY(pdfIface->state().checkable && !pdfIface->state().checked);

        w->requestActivate();
        QTRY_VERIFY(w->isActive());
        library->setProperty("currentRow", 0);
        QObject *screen = find(w->contentItem(), QStringLiteral("library"));
        QVERIFY(screen != nullptr && QMetaObject::invokeMethod(screen, "focusView"));
        auto *grid = find(w->contentItem(), QStringLiteral("libraryGrid"));
        QVERIFY(grid != nullptr);
        QTRY_VERIFY(grid->property("currentItem").value<QQuickItem *>() != nullptr);
        auto *card = grid->property("currentItem").value<QQuickItem *>();
        QTRY_VERIFY(card->hasActiveFocus());
        QAccessibleInterface *cardIface = QAccessible::queryAccessibleInterface(card);
        QCOMPARE(cardIface->role(), QAccessible::ListItem);
        QVERIFY(cardIface->state().focusable && cardIface->state().focused);
        library->setProperty("currentRow", -1);
    }

    // E14's hand-off (CA73): the keyboard reaches the collapsed inspector's edge strip and the page
    // overview, never an item that is hidden, and stops only on named controls (M3).
    void the_editor_tab_order_reaches_the_edge_strip_and_the_overview()
    {
        const QString doc = m_notebooks.first().second;
        QQuickWindow *editor = openEditor(doc);
        QVERIFY(editor != nullptr);
        editor->setProperty("panelsChosen", true);
        editor->setProperty("inspectorMode", QStringLiteral("strip"));
        editor->requestActivate();
        QTRY_VERIFY(editor->isActive());
        QTRY_VERIFY(find(editor, QStringLiteral("inspectorStrip")) != nullptr);
        QStringList stops;
        const auto visits = [editor, &stops](const QString &target) {
            bool reached = false;
            QStringList hidden;
            for (int i = 0; i < 80 && !reached; ++i) {
                QTest::keyClick(editor, Qt::Key_Tab);
                QQuickItem *item = editor->activeFocusItem();
                if (item != nullptr && !item->isVisible()) {
                    hidden << describe(item);
                }
                if (const QString p = tabStopProblem(item); !p.isEmpty()) {
                    stops << p;
                }
                for (QQuickItem *p = item; p != nullptr && !reached; p = p->parentItem()) {
                    reached = p->objectName() == target;
                }
            }
            return std::make_pair(reached, hidden);
        };
        const auto strip = visits(QStringLiteral("inspectorStrip"));
        QVERIFY2(strip.first, "Tab never reached the inspector's edge strip");
        QVERIFY2(strip.second.isEmpty(), qPrintable(strip.second.join(QLatin1String(", "))));
        editor->setProperty("overviewOpen", true);
        QTRY_VERIFY(find(editor, QStringLiteral("pageOverview"))->property("visible").toBool());
        const auto overview = visits(QStringLiteral("pageOverview"));
        QVERIFY2(overview.first, "Tab never reached the page overview");
        QVERIFY2(overview.second.isEmpty(), qPrintable(overview.second.join(QLatin1String(", "))));
        QVERIFY2(stops.isEmpty(), qPrintable(stops.join(QLatin1String(", "))));
        editor->setProperty("overviewOpen", false);
        QVERIFY(closeEditor(editor));
    }

    // Plain text for outside strings (global-constraints.md, D3 review; CA51, CA57; dispatch note
    // for E16). A static check over every QML file of the app: each Text, Label, TextEdit or
    // TextArea whose `text` binding is anything but one qsTr("…") literal (a name, a value from the
    // bridge, a Gates text, a .arg() that can carry a name) declares `textFormat: Text.PlainText`,
    // so no string from outside the app is ever read as rich text (which renders markup and can
    // fetch URLs from <img>). The app's own literals may stay AutoText. Elements whose text is set
    // only from elsewhere (no `text:` binding of their own) are out of reach of this check; the
    // shared controls of E2 set the format themselves (tst_controls).
    void outside_strings_are_plain_text()
    {
        const QDir root(QStringLiteral(PAPERLINE_SOURCE_DIR "/app/qml"));
        QVERIFY(root.exists());
        QStringList files;
        QDirIterator it(
            root.path(), {QStringLiteral("*.qml")}, QDir::Files, QDirIterator::Subdirectories);
        while (it.hasNext()) {
            files << it.next();
        }
        QVERIFY(files.size() > 20);
        QStringList offenders;
        int checked = 0;
        for (const QString &path : std::as_const(files)) {
            QFile file(path);
            QVERIFY(file.open(QIODevice::ReadOnly));
            // A QML file of the app is small; a huge one is a mistake, not something to parse.
            QVERIFY2(file.size() <= 1 << 20, qPrintable(path));
            const QString source = QString::fromUtf8(file.readAll());
            const QString relative = root.relativeFilePath(path);
            for (const TextElement &element : textElements(withoutComments(source))) {
                ++checked;
                if (!element.plain && !ownLiteral(element.text)) {
                    offenders << QStringLiteral("%1:%2 text: %3")
                                     .arg(relative)
                                     .arg(element.line)
                                     .arg(element.text.simplified().left(80));
                }
            }
        }
        QVERIFY(checked > 100);
        QVERIFY2(offenders.isEmpty(),
            qPrintable(QStringLiteral("set textFormat: Text.PlainText on\n")
                + offenders.join(QLatin1Char('\n'))));
    }

    // The check itself finds an element it must refuse and passes the ones it must keep.
    void the_plain_text_check_finds_what_it_must()
    {
        const QString qml = QStringLiteral(
            "Item {\n"
            "    // Text { text: commented.out }\n"
            "    Text { text: qsTr(\"Own words\") }\n"
            "    Text { text: qsTr(\"%n page(s)\", \"\", count) }\n"
            "    Text {\n        text: model.name\n        textFormat: Text.PlainText\n    }\n"
            "    Text {\n        text: qsTr(\"Found %1\").arg(device.model)\n        Rectangle { "
            "property string textFormat: \"}\" }\n    }\n"
            "    contentItem: Label { text: tip.text }\n"
            "    Text { text: \"{ brace in a string\"; color: \"red\" }\n"
            "    Text { text: qsTr(\"Reads only; changes nothing\"); color: \"red\" }\n"
            "}\n");
        const QList<TextElement> elements = textElements(withoutComments(qml));
        QCOMPARE(elements.size(), 7);
        QList<bool> refused;
        for (const TextElement &e : elements) {
            refused << (!e.plain && !ownLiteral(e.text));
        }
        QCOMPARE(refused, (QList<bool>{false, false, false, true, true, true, false}));
        QCOMPARE(elements.at(3).line, 9);
    }

private:
    // A binding's statement: `value` up to the first `;` outside a string literal.
    static QString statement(const QString &value)
    {
        QChar quote;
        for (qsizetype i = 0; i < value.size(); ++i) {
            const QChar c = value.at(i);
            if (!quote.isNull()) {
                if (c == QLatin1Char('\\')) {
                    ++i;
                } else if (c == quote) {
                    quote = QChar();
                }
            } else if (c == QLatin1Char('"') || c == QLatin1Char('\'') || c == QLatin1Char('`')) {
                quote = c;
            } else if (c == QLatin1Char(';')) {
                return value.left(i);
            }
        }
        return value;
    }

    struct TextElement
    {
        int line = 0;
        QString text;
        bool plain = false;
    };

    // The item that stands for a popup on screen (its content item's parent): the one a screen
    // reader sees.
    static QQuickItem *popupItem(QObject *popup)
    {
        auto *content = popup->property("contentItem").value<QQuickItem *>();
        return content != nullptr ? content->parentItem() : nullptr;
    }

    static bool inside(QQuickItem *item, QQuickItem *ancestor)
    {
        for (QQuickItem *p = item; p != nullptr; p = p->parentItem()) {
            if (p == ancestor) {
                return true;
            }
        }
        return false;
    }

    // `source` with every comment blanked (newlines kept, so line numbers stay); string literals
    // are left alone.
    static QString withoutComments(const QString &source)
    {
        QString out = source;
        QChar quote;
        for (qsizetype i = 0; i < out.size(); ++i) {
            const QChar c = out.at(i);
            if (!quote.isNull()) {
                if (c == QLatin1Char('\\')) {
                    ++i;
                } else if (c == quote) {
                    quote = QChar();
                }
                continue;
            }
            if (c == QLatin1Char('"') || c == QLatin1Char('\'') || c == QLatin1Char('`')) {
                quote = c;
            } else if (out.mid(i, 2) == QLatin1String("//")) {
                for (; i < out.size() && out.at(i) != QLatin1Char('\n'); ++i) {
                    out[i] = QLatin1Char(' ');
                }
            } else if (out.mid(i, 2) == QLatin1String("/*")) {
                for (; i < out.size() && out.mid(i, 2) != QLatin1String("*/"); ++i) {
                    if (out.at(i) != QLatin1Char('\n')) {
                        out[i] = QLatin1Char(' ');
                    }
                }
                if (i < out.size()) {
                    out[i] = QLatin1Char(' ');
                    out[i + 1] = QLatin1Char(' ');
                    ++i;
                }
            }
        }
        return out;
    }

    // Every Text, Label, TextEdit and TextArea element of `source` (comments removed): its line,
    // its own `text:` binding (the statement at the element's own level) and whether it declares
    // `textFormat: Text.PlainText` there.
    static QList<TextElement> textElements(const QString &source)
    {
        static const QRegularExpression start(
            QStringLiteral(R"((?<![\w.])(Text|Label|TextEdit|TextArea)\s*\{)"));
        QList<TextElement> elements;
        auto match = start.globalMatch(source);
        while (match.hasNext()) {
            const QRegularExpressionMatch m = match.next();
            if (inString(source, m.capturedStart())) {
                continue;
            }
            TextElement element;
            element.line = int(source.left(m.capturedStart()).count(QLatin1Char('\n'))) + 1;
            // The element's own statements: its body with the inside of every nested block (a
            // child, an object or a JS block) left out; the block's opening brace stays, so `text:
            // {` reads as the binding "{".
            QString own;
            int depth = 1;
            QChar quote;
            for (qsizetype i = m.capturedEnd(); i < source.size() && depth > 0; ++i) {
                const QChar c = source.at(i);
                if (!quote.isNull()) {
                    if (depth == 1) {
                        own += c;
                    }
                    if (c == QLatin1Char('\\') && i + 1 < source.size()) {
                        ++i;
                        if (depth == 1) {
                            own += source.at(i);
                        }
                    } else if (c == quote) {
                        quote = QChar();
                    }
                    continue;
                }
                if (c == QLatin1Char('{')) {
                    if (depth == 1) {
                        own += c;
                    }
                    ++depth;
                    continue;
                }
                if (c == QLatin1Char('}')) {
                    --depth;
                    continue;
                }
                if (c == QLatin1Char('"') || c == QLatin1Char('\'') || c == QLatin1Char('`')) {
                    quote = c;
                }
                if (depth == 1) {
                    own += c;
                }
            }
            static const QRegularExpression text(
                QStringLiteral(R"((?:^|[\n;])\s*text:\s*([^\n]*))"));
            static const QRegularExpression plain(
                QStringLiteral(R"((?:^|[\n;])\s*textFormat:\s*Text\.PlainText\b)"));
            const QRegularExpressionMatch t = text.match(own);
            if (!t.hasMatch()) {
                continue;
            }
            element.text = statement(t.captured(1)).trimmed();
            element.plain = plain.match(own).hasMatch();
            elements << element;
        }
        return elements;
    }

    // Whether position `at` of `source` lies inside a string literal.
    static bool inString(const QString &source, qsizetype at)
    {
        QChar quote;
        for (qsizetype i = 0; i < at; ++i) {
            const QChar c = source.at(i);
            if (!quote.isNull()) {
                if (c == QLatin1Char('\\')) {
                    ++i;
                } else if (c == quote) {
                    quote = QChar();
                }
            } else if (c == QLatin1Char('"') || c == QLatin1Char('\'') || c == QLatin1Char('`')) {
                quote = c;
            }
        }
        return !quote.isNull();
    }

    // One qsTr("…") of a literal (with a plural count) and nothing else: the app's own words.
    static bool ownLiteral(const QString &binding)
    {
        // A plain literal, not a raw one: moc misreads a raw string that holds a backslash before a
        // quote.
        static const QRegularExpression literal(
            QStringLiteral("^qsTr\\(\"(?:[^\"\\\\]|\\\\.)*\"(?:\\s*,\\s*\"(?:[^\"\\\\]|\\\\.)*"
                           "\"\\s*,\\s*[\\w.]+)?\\)$"));
        return literal.match(binding).hasMatch();
    }
};

PAPERLINE_TEST_MAIN(TestAccessibility)
#include "tst_accessibility.moc"
