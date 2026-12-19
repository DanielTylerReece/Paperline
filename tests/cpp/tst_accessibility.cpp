// SPDX-License-Identifier: AGPL-3.0-or-later
#include <QtCore/QDirIterator>
#include <QtCore/QRegularExpression>
#include <QtCore/QSet>
#include <QtGui/QAccessible>
#include <QtQml/QQmlApplicationEngine>
#include <QtQml/QQmlProperty>
#include <QtQuick/QQuickItem>
#include <QtQuick/QQuickWindow>

#include "pl_bridge/src/library.cxxqt.h"
#include "test_main.h"
#include "thumbprovider.h"
#include "windows.h"

// Spec §4.11 over every M1 screen (Task E16): every interactive item has a role and a name; the tab
// order runs rail → header → content → inspector; the canvas is one image with a text alternative;
// the minimum window is one value.
class TestAccessibility : public QObject
{
    Q_OBJECT

    std::unique_ptr<QQmlApplicationEngine> m_engine;
    std::unique_ptr<WindowManager> m_windows;

    QQuickWindow *mainWindow() const
    {
        return qobject_cast<QQuickWindow *>(m_engine->rootObjects().value(0));
    }

    static bool interactive(QAccessibleInterface *iface)
    {
        static const QList<QAccessible::Role> roles = {QAccessible::Button, QAccessible::CheckBox,
            QAccessible::RadioButton, QAccessible::ComboBox, QAccessible::EditableText,
            QAccessible::PageTab, QAccessible::Link, QAccessible::MenuItem, QAccessible::ListItem,
            QAccessible::Slider};
        return roles.contains(iface->role());
    }

    // Every visible interactive item under root: an accessible role and a non-empty name. A
    // password edit is the one exception Qt makes: it exposes no name for it
    // (QQuickAccessibleAttached), so its label is its description (E2's PlTextField, CA59).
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
            const bool password = iface != nullptr && iface->state().passwordEdit;
            const QString name = iface == nullptr
                ? QString()
                : iface->text(password ? QAccessible::Description : QAccessible::Name);
            if (iface != nullptr && interactive(iface) && name.trimmed().isEmpty()) {
                offenders << QStringLiteral("%1 (%2)")
                                 .arg(item->objectName().isEmpty()
                                         ? QString::fromLatin1(item->metaObject()->className())
                                         : item->objectName())
                                 .arg(int(iface->role()));
            }
            const auto children = item->childItems();
            for (QQuickItem *child : children) {
                stack << child;
            }
        }
        return offenders;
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
        QVERIFY(paperline::bridge::seam_sync_status(
            R"({"paired": true, "connected": true, "serverLabel": "Synthetic server", "serverKind": "rmfakecloud"})"));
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
        auto *library = paperline::bridge::LibraryModelBase::instance();
        QTRY_VERIFY(
            !library->property("loading").toBool() && library->property("count").toInt() > 0);
        qInfo("library root: %d rows (%d folders)", library->property("count").toInt(),
            library->property("countFolders").toInt());
        QVERIFY(library->property("countFolders").toInt() > 0);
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
            QTest::qWait(50);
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
        QObject *flow = find(w->contentItem(), QStringLiteral("firstRun"));
        QVERIFY(flow != nullptr);
        for (int step = 1; step <= 5; ++step) {
            flow->setProperty("step", step);
            QTest::qWait(30);
            const QStringList offenders = unnamed(w->contentItem());
            QVERIFY2(offenders.isEmpty(),
                qPrintable(QStringLiteral("step %1: %2")
                        .arg(step)
                        .arg(offenders.join(QLatin1String(", ")))));
        }
        w->setProperty("route", QStringLiteral("library"));
    }

    void the_editor_and_its_sheets_name_every_control()
    {
        // The library's first notebook, activated in its folder as a double click would.
        auto *library = paperline::bridge::LibraryModelBase::instance();
        const auto [folder, doc] = firstNotebook();
        QVERIFY(!doc.isEmpty());
        settleModel([folder] {
            QMetaObject::invokeMethod(paperline::bridge::LibraryModelBase::instance(), "openFolder",
                Q_ARG(QString, folder));
        });
        const int row = rowOf(doc);
        QVERIFY(row >= 0);
        QMetaObject::invokeMethod(library, "activate", Q_ARG(int, row));
        QTRY_VERIFY(m_windows->openCount() == 1);
        auto *editor = m_windows->windowFor(doc);
        QVERIFY(editor != nullptr && editor != mainWindow());
        QTRY_COMPARE(editor->property("session").value<QObject *>()->property("state").toString(),
            QStringLiteral("ready"));
        for (const char *tray : {"tray", "rail"}) {
            editor->setProperty("trayMode", QString::fromLatin1(tray));
            QTest::qWait(30);
            const QStringList offenders = unnamed(editor->contentItem());
            QVERIFY2(offenders.isEmpty(), qPrintable(offenders.join(QLatin1String(", "))));
        }
        QObject *canvas = find(editor->contentItem(), QStringLiteral("canvas"));
        QVERIFY(canvas != nullptr);
        QAccessibleInterface *iface = QAccessible::queryAccessibleInterface(canvas);
        QCOMPARE(iface->role(), QAccessible::Graphic);
        QVERIFY(iface->text(QAccessible::Name).startsWith(QLatin1String("Page 1 of ")));
        // The text alternative is the page's typed text (spec §4.11; CR-E16-1).
        QObject *session = editor->property("session").value<QObject *>();
        QCOMPARE(iface->text(QAccessible::Description), session->property("pageText").toString());
        QMetaObject::invokeMethod(session, "close");
        QTRY_VERIFY(m_windows->openCount() == 0);
        settleModel([] {
            QMetaObject::invokeMethod(paperline::bridge::LibraryModelBase::instance(), "openFolder",
                Q_ARG(QString, QString()));
        });
    }

    void tab_order_runs_rail_header_content_inspector()
    {
        QQuickWindow *w = mainWindow();
        w->setProperty("route", QStringLiteral("library"));
        // A selected document: the inspector then holds its actions (with nothing selected it shows
        // the folder's summary, text without a control, which the keyboard rightly passes by).
        auto *library = paperline::bridge::LibraryModelBase::instance();
        auto *rows = qobject_cast<QAbstractItemModel *>(library);
        int document = -1;
        for (int row = 0; row < rows->rowCount() && document < 0; ++row) {
            if (rows->data(rows->index(row, 0), Qt::UserRole + 3).toString()
                != QLatin1String("folder")) {
                document = row;
            }
        }
        QVERIFY(document >= 0);
        QMetaObject::invokeMethod(
            library, "select", Q_ARG(int, document), Q_ARG(QString, QStringLiteral("replace")));
        QTRY_COMPARE(library->property("selectionCount").toInt(), 1);
        w->requestActivate();
        QTest::qWait(50);
        int last = -1;
        QList<int> seen;
        QStringList trail; // what each Tab focused, for the failure message
        for (int i = 0; i < 60; ++i) {
            QTest::keyClick(w, Qt::Key_Tab);
            const int r = region(w->activeFocusItem());
            trail << QStringLiteral("%1:%2").arg(describe(w->activeFocusItem())).arg(r);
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
        QMetaObject::invokeMethod(library, "clearSelection");
    }

    void key_caps_are_not_names()
    {
        const auto caps = mainWindow()->contentItem()->findChildren<QQuickItem *>();
        for (QQuickItem *item : caps) {
            if (QByteArray(item->metaObject()->className()).startsWith("KeyCap")) {
                QAccessibleInterface *iface = QAccessible::queryAccessibleInterface(item);
                QVERIFY(iface == nullptr || iface->text(QAccessible::Name).isEmpty());
            }
        }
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
        QTest::qWait(50);
        QObject *menu = find(w->contentItem(), QStringLiteral("splitMenu"));
        QVERIFY(menu != nullptr);
        QVERIFY(QMetaObject::invokeMethod(menu, "open"));
        QTRY_VERIFY(menu->property("opened").toBool());
        QAccessibleInterface *menuIface = QAccessible::queryAccessibleInterface(popupItem(menu));
        QVERIFY(menuIface != nullptr);
        QCOMPARE(menuIface->role(), QAccessible::PopupMenu);
        QVERIFY(QMetaObject::invokeMethod(menu, "close"));
        QTRY_VERIFY(!menu->property("visible").toBool());

        w->setProperty("route", QStringLiteral("settings"));
        QTest::qWait(50);
        QObject *sheet = find(w->contentItem(), QStringLiteral("aboutSheet"));
        QVERIFY(sheet != nullptr);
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
        auto *library = paperline::bridge::LibraryModelBase::instance();
        library->setProperty("filter", QStringLiteral("all"));
        QTest::qWait(50);
        auto *all = qobject_cast<QQuickItem *>(find(w->contentItem(), QStringLiteral("chip-all")));
        auto *pdf = qobject_cast<QQuickItem *>(find(w->contentItem(), QStringLiteral("chip-pdf")));
        QVERIFY(all != nullptr && pdf != nullptr);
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
    // overview, and never an item that is hidden.
    void the_editor_tab_order_reaches_the_edge_strip_and_the_overview()
    {
        const QString doc = firstNotebook().second;
        QVERIFY(!doc.isEmpty());
        m_windows->openDocument(doc);
        QQuickWindow *editor = m_windows->windowFor(doc);
        QVERIFY(editor != nullptr);
        QObject *session = editor->property("session").value<QObject *>();
        QTRY_COMPARE(session->property("state").toString(), QStringLiteral("ready"));
        editor->setProperty("panelsChosen", true);
        editor->setProperty("inspectorMode", QStringLiteral("strip"));
        editor->requestActivate();
        QTRY_VERIFY(editor->isActive());
        QTest::qWait(50);
        const auto visits = [editor](const QString &target) {
            bool reached = false;
            QStringList hidden;
            for (int i = 0; i < 80 && !reached; ++i) {
                QTest::keyClick(editor, Qt::Key_Tab);
                QQuickItem *item = editor->activeFocusItem();
                if (item != nullptr && !item->isVisible()) {
                    hidden << describe(item);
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
        QTest::qWait(50);
        const auto overview = visits(QStringLiteral("pageOverview"));
        QVERIFY2(overview.first, "Tab never reached the page overview");
        QVERIFY2(overview.second.isEmpty(), qPrintable(overview.second.join(QLatin1String(", "))));
        editor->setProperty("overviewOpen", false);
        QMetaObject::invokeMethod(session, "close");
        QTRY_VERIFY(m_windows->openCount() == 0);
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
    // Runs `change` (a query or folder change of the library model) and waits until the model shows
    // its result: the computation runs on a pool, so the first row signal it sends, then the event
    // loop once more. A change whose result equals the rows shown sends none; then it waits at most
    // 3 s.
    static void settleModel(const std::function<void()> &change)
    {
        auto *rows
            = qobject_cast<QAbstractItemModel *>(paperline::bridge::LibraryModelBase::instance());
        bool changed = false;
        const auto mark = [&changed] { changed = true; };
        const QList<QMetaObject::Connection> connections{
            QObject::connect(rows, &QAbstractItemModel::modelReset, mark),
            QObject::connect(rows, &QAbstractItemModel::rowsInserted, mark),
            QObject::connect(rows, &QAbstractItemModel::rowsRemoved, mark),
            QObject::connect(rows, &QAbstractItemModel::dataChanged, mark)};
        change();
        if (QTest::qWaitFor([&changed] { return changed; }, 3000)) {
            QTest::qWait(50);
        }
        for (const auto &c : connections) {
            QObject::disconnect(c);
        }
    }

    // The row of document `doc` in the rows shown, -1 when it is not there.
    static int rowOf(const QString &doc)
    {
        auto *rows
            = qobject_cast<QAbstractItemModel *>(paperline::bridge::LibraryModelBase::instance());
        for (int row = 0; row < rows->rowCount(); ++row) {
            if (rows->data(rows->index(row, 0), Qt::UserRole + 1).toString() == doc) {
                return row;
            }
        }
        return -1;
    }

    // The library's first notebook and the folder it is in ("" for the root), walking the folders
    // breadth first in the order the Files view lists them (at most 64 folders); the view is back
    // at the root afterwards.
    static std::pair<QString, QString> firstNotebook()
    {
        QObject *model = paperline::bridge::LibraryModelBase::instance();
        auto *rows = qobject_cast<QAbstractItemModel *>(model);
        model->setProperty("view", QStringLiteral("files"));
        model->setProperty("filter", QStringLiteral("all"));
        std::pair<QString, QString> found;
        QStringList folders{QString()};
        for (int visited = 0; visited < 64 && !folders.isEmpty() && found.second.isEmpty();
            ++visited) {
            const QString folder = folders.takeFirst();
            settleModel([model, folder] {
                QMetaObject::invokeMethod(model, "openFolder", Q_ARG(QString, folder));
            });
            for (int row = 0; row < rows->rowCount() && found.second.isEmpty(); ++row) {
                const QString kind = rows->data(rows->index(row, 0), Qt::UserRole + 3).toString();
                const QString id = rows->data(rows->index(row, 0), Qt::UserRole + 1).toString();
                if (kind == QLatin1String("folder")) {
                    folders << id;
                } else if (kind == QLatin1String("notebook")) {
                    found = {folder, id};
                }
            }
        }
        settleModel(
            [model] { QMetaObject::invokeMethod(model, "openFolder", Q_ARG(QString, QString())); });
        return found;
    }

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

    static QObject *find(QObject *root, const QString &name)
    {
        QList<QObject *> queue{root};
        QSet<QObject *> seen;
        while (!queue.isEmpty()) {
            QObject *object = queue.takeFirst();
            if (object == nullptr || seen.contains(object)) {
                continue;
            }
            seen.insert(object);
            if (object != root && object->objectName() == name) {
                return object;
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
        return nullptr;
    }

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

    static QString describe(QQuickItem *item)
    {
        if (item == nullptr) {
            return QStringLiteral("nothing");
        }
        return item->objectName().isEmpty() ? QString::fromLatin1(item->metaObject()->className())
                                            : item->objectName();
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
