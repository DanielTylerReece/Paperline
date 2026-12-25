// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once

#include <QtCore/QAbstractItemModel>
#include <QtCore/QList>
#include <QtCore/QSet>
#include <QtCore/QStringList>
#include <QtQuick/QQuickItem>
#include <QtTest/QTest>

#include <functional>
#include <utility>

#include "pl_bridge/src/library.cxxqt.h"

// What the screen tests share (Task E16, tst_accessibility and tst_ui_goldens): finding an object
// by name, and driving the library model, whose queries are computed on a pool. Every wait here
// ends on a condition (a row signal, or the breadcrumb that comes with a folder's rows), never on a
// fixed time.
namespace scenetools {

// The longest a library query may take to show (a fresh library is computed in a few ms).
inline constexpr int kModelMs = 20000;
// LibraryModel roles (crates/pl_bridge/src/library.rs): the document id and its kind.
inline constexpr int kDocIdRole = Qt::UserRole + 1;
inline constexpr int kKindRole = Qt::UserRole + 3;

// The first object named `name` under `root`, breadth first: its QObject children and, for
// items, its child items (a Loader's item and an open popup's items are child items, not QObject
// children). Each object is visited once.
inline QObject *find(QObject *root, const QString &name)
{
    if (root == nullptr) {
        return nullptr;
    }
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

inline QObject *library()
{
    return paperline::bridge::LibraryModelBase::instance();
}

inline QAbstractItemModel *libraryRows()
{
    return qobject_cast<QAbstractItemModel *>(library());
}

// The ids of the rows the library shows, in order.
inline QStringList rowIds()
{
    QAbstractItemModel *rows = libraryRows();
    QStringList ids;
    for (int row = 0; row < rows->rowCount(); ++row) {
        ids << rows->data(rows->index(row, 0), kDocIdRole).toString();
    }
    return ids;
}

// The row of document `doc` in the rows shown, -1 when it is not there.
inline int rowOf(const QString &doc)
{
    return int(rowIds().indexOf(doc));
}

// Runs `change`, which must change the rows the library shows (another query, another library),
// and waits for the first row signal of its result. The rest of the result is applied in the same
// call, before the event loop runs again, so the rows and the model's properties are final when
// this returns. False when no row signal came within kModelMs: then the change left the rows as
// they were, and the caller waited on the wrong thing.
inline bool settleRows(const std::function<void()> &change)
{
    QAbstractItemModel *rows = libraryRows();
    bool changed = false;
    const auto mark = [&changed] { changed = true; };
    const QList<QMetaObject::Connection> connections{
        QObject::connect(rows, &QAbstractItemModel::modelReset, mark),
        QObject::connect(rows, &QAbstractItemModel::rowsInserted, mark),
        QObject::connect(rows, &QAbstractItemModel::rowsRemoved, mark),
        QObject::connect(rows, &QAbstractItemModel::dataChanged, mark)};
    change();
    const bool arrived = QTest::qWaitFor([&changed] { return changed; }, kModelMs);
    for (const auto &c : connections) {
        QObject::disconnect(c);
    }
    return arrived;
}

// Opens folder `id` ("" for the root) while the library shows the Files view, and waits until it
// shows that folder: its breadcrumb, published with the folder's rows (the root's is empty). A
// folder already open requests nothing and returns at once. False outside the Files view or when
// the folder did not show within kModelMs.
inline bool openFolder(const QString &id)
{
    QObject *model = library();
    if (model->property("view").toString() != QLatin1String("files")) {
        return false;
    }
    if (model->property("folderId").toString() == id) {
        return true;
    }
    QMetaObject::invokeMethod(model, "openFolder", Q_ARG(QString, id));
    return QTest::qWaitFor(
        [model, id] {
            const QStringList path = model->property("breadcrumbIds").toStringList();
            return id.isEmpty() ? path.isEmpty() : (!path.isEmpty() && path.last() == id);
        },
        kModelMs);
}

// Every notebook of the library with the folder it is in ("" for the root), the folders walked
// breadth first in the order the Files view lists them (at most 64 folders). The library must show
// the Files view with every type (the filter "all"); it is back at the root afterwards. Empty when
// a folder did not show.
inline QList<std::pair<QString, QString>> notebooks()
{
    QObject *model = library();
    QAbstractItemModel *rows = libraryRows();
    QList<std::pair<QString, QString>> found;
    if (model->property("filter").toString() != QLatin1String("all")) {
        return found;
    }
    QStringList folders{QString()};
    for (int visited = 0; visited < 64 && !folders.isEmpty(); ++visited) {
        const QString folder = folders.takeFirst();
        if (!openFolder(folder)) {
            return {};
        }
        for (int row = 0; row < rows->rowCount(); ++row) {
            const QString kind = rows->data(rows->index(row, 0), kKindRole).toString();
            const QString id = rows->data(rows->index(row, 0), kDocIdRole).toString();
            if (kind == QLatin1String("folder")) {
                folders << id;
            } else if (kind == QLatin1String("notebook")) {
                found << std::make_pair(folder, id);
            }
        }
    }
    if (!openFolder(QString())) {
        return {};
    }
    return found;
}

} // namespace scenetools
