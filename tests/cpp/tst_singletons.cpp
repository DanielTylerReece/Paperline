// SPDX-License-Identifier: AGPL-3.0-or-later
#include <QtCore/QAbstractListModel>
#include <QtCore/QMetaMethod>
#include <QtCore/QMetaObject>
#include <QtCore/QMetaType>
#include <QtCore/QSet>
#include <QtCore/QStringList>
#include <QtCore/QVariantList>
#include <QtQml/QJSValue>
#include <QtQml/QQmlComponent>
#include <QtQml/QQmlEngine>

#include "pl_bridge/src/app_info.cxxqt.h"
#include "pl_bridge/src/device.cxxqt.h"
#include "pl_bridge/src/export.cxxqt.h"
#include "pl_bridge/src/library.cxxqt.h"
#include "pl_bridge/src/pairing.cxxqt.h"
#include "pl_bridge/src/session.cxxqt.h"
#include "pl_bridge/src/settings.cxxqt.h"
#include "pl_bridge/src/sync_status.cxxqt.h"
#include "test_main.h"

using namespace paperline::bridge;

// The index rule "Stateful bridge singletons": QML sees exactly the instances BridgeInstances made.
class TestSingletons : public QObject
{
    Q_OBJECT

    struct Case
    {
        const char *name;
        QObject *expected;
    };
    static QList<Case> cases()
    {
        return {{"SyncStatus", SyncStatusBase::instance()},
            {"PairingController", PairingControllerBase::instance()},
            {"SettingsModel", SettingsModelBase::instance()},
            {"LibraryModel", LibraryModelBase::instance()},
            {"DeviceController", DeviceControllerBase::instance()},
            {"ExportController", ExportControllerBase::instance()}};
    }

private slots:
    void every_engine_gets_the_registered_instance_owned_by_cpp()
    {
        QQmlEngine first;
        QQmlEngine second;
        for (const Case &c : cases()) {
            QVERIFY2(c.expected != nullptr, c.name);
            QCOMPARE(first.singletonInstance<QObject *>("Paperline.Bridge", c.name), c.expected);
            QCOMPARE(second.singletonInstance<QObject *>("Paperline.Bridge", c.name), c.expected);
            QCOMPARE(QJSEngine::objectOwnership(c.expected), QJSEngine::CppOwnership);
        }
    }

    void instances_outlive_an_engine()
    {
        {
            QQmlEngine engine;
            QVERIFY(
                engine.singletonInstance<QObject *>("Paperline.Bridge", "SyncStatus") != nullptr);
        }
        QCOMPARE(QByteArray(SyncStatusBase::instance()->metaObject()->className()),
            QByteArray("paperline::bridge::SyncStatus"));
    }

    void qml_reads_the_same_object()
    {
        QQmlEngine engine;
        QQmlComponent component(&engine);
        component.setData("import QtQml\nimport Paperline.Bridge\nQtObject { property QtObject s: "
                          "SyncStatus; property QtObject l: LibraryModel }",
            QUrl());
        std::unique_ptr<QObject> object(component.create());
        QVERIFY2(object != nullptr, qPrintable(component.errorString()));
        QCOMPARE(object->property("s").value<QObject *>(),
            static_cast<QObject *>(SyncStatusBase::instance()));
        QCOMPARE(object->property("l").value<QObject *>(),
            static_cast<QObject *>(LibraryModelBase::instance()));
    }

    // QStringList and QVariantList bridge properties cross `--exclude-libs` (C1): the bridge
    // archive and the executable must share one metatype per list type, or QML would see an opaque
    // type (C1 re-review minor).
    void list_metatypes_are_shared_with_the_bridge()
    {
        QCOMPARE(
            QMetaType::fromName("QList<QString>").id(), QMetaType::fromType<QList<QString>>().id());
        QCOMPARE(QMetaType::fromName("QList<QVariant>").id(),
            QMetaType::fromType<QList<QVariant>>().id());
        // A bridge QStringList property, read through the meta-object cxx-qt generated inside the
        // archive.
        QCOMPARE(LibraryModelBase::instance()->property("breadcrumb").metaType(),
            QMetaType::fromType<QStringList>());
        // A QVariantList round trip through the engine keeps its values and types.
        QQmlEngine engine;
        const QVariantList list{QStringLiteral("a"), 2, true};
        engine.globalObject().setProperty(QStringLiteral("probe"), engine.toScriptValue(list));
        QCOMPARE(engine.evaluate(QStringLiteral("probe")).toVariant().toList(), list);
    }

    // No bridge signal or invokable shares a name with a method of its Qt base class:
    // LibraryModel's `layout` property once had the NOTIFY signal layoutChanged(), which hid
    // QAbstractItemModel::layoutChanged (E1b review I-1). The declarations are frozen after E1.
    void no_bridge_method_hides_a_base_class_method()
    {
        const QList<const QMetaObject *> types{&SyncStatus::staticMetaObject,
            &PairingController::staticMetaObject, &SettingsModel::staticMetaObject,
            &LibraryModel::staticMetaObject, &DeviceController::staticMetaObject,
            &ExportController::staticMetaObject, &DocumentSession::staticMetaObject,
            &AppInfo::staticMetaObject};
        const auto methodNames = [](const QMetaObject *meta) {
            QSet<QByteArray> names;
            for (int i = 0; i < meta->methodCount(); ++i) {
                names.insert(meta->method(i).name());
            }
            return names;
        };
        // The check catches the old name: QAbstractListModel has a method `layoutChanged`.
        QVERIFY(methodNames(&QAbstractListModel::staticMetaObject).contains("layoutChanged"));
        int checked = 0;
        for (const QMetaObject *type : types) {
            // The first Qt class above the bridge's own: QObject or QAbstractListModel.
            const QMetaObject *base = type->superClass();
            while (base != nullptr && QByteArray(base->className()).startsWith("paperline::")) {
                base = base->superClass();
            }
            if (base == nullptr) {
                QFAIL(type->className());
            }
            const QSet<QByteArray> inherited = methodNames(base);
            for (int i = type->methodOffset(); i < type->methodCount(); ++i) {
                const QByteArray name = type->method(i).name();
                QVERIFY2(!inherited.contains(name),
                    qPrintable(QStringLiteral("%1::%2 hides %3::%2")
                            .arg(QLatin1StringView(type->className()), QLatin1StringView(name),
                                QLatin1StringView(base->className()))));
                ++checked;
            }
        }
        QVERIFY(checked > 100); // the declarations were really read
        QVERIFY(LibraryModel::staticMetaObject.indexOfSignal("layoutModeChanged()") >= 0);
    }
};

PAPERLINE_TEST_MAIN(TestSingletons)
#include "tst_singletons.moc"
