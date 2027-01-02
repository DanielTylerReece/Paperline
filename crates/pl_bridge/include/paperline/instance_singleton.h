// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once

#include <QtCore/QAbstractListModel>
#include <QtCore/QObject>
#include <QtQml/QJSEngine>
#include <QtQml/QQmlEngine>

#include <atomic>

namespace paperline {

namespace bridge {
class SyncStatusBase;
class PairingControllerBase;
class SettingsModelBase;
class DeviceControllerBase;
class ExportControllerBase;
class LibraryModelBase;
} // namespace bridge

// Base of every stateful bridge singleton (index rule "Stateful bridge singletons").
// BridgeInstances (app/src/bridgeinstances.cpp) creates the one instance after core_start and calls
// setInstance; the QML_SINGLETON registration cxx-qt generates finds this inherited static create()
// (Qt looks up T::create(QQmlEngine *, QJSEngine *) returning T *) and hands that instance to every
// engine, owned by C++. Qt 6.12 calls create() only when T has no default constructor (else it
// builds its own with `new T`), so the bridge types declare one constructor taking the parent. A
// null return makes QML report the singleton as unavailable, which tests catch.
template <typename T, typename Base = QObject> class InstanceSingleton : public Base
{
public:
    static T *create(QQmlEngine *, QJSEngine *)
    {
        T *object = s_instance.load(std::memory_order_acquire);
        if (object != nullptr) {
            QJSEngine::setObjectOwnership(object, QJSEngine::CppOwnership);
        }
        return object;
    }
    static void setInstance(T *object)
    {
        s_instance.store(object, std::memory_order_release);
    }
    static T *instance()
    {
        return s_instance.load(std::memory_order_acquire);
    }

private:
    // Only the Q_OBJECT XBase classes below derive from this template (cxx-qt needs Q_OBJECT on the
    // base of a bridge type, and a template cannot have it), and only they construct it.
    explicit InstanceSingleton(QObject *parent)
        : Base(parent)
    {
    }
    friend T;
    friend class bridge::SyncStatusBase;
    friend class bridge::PairingControllerBase;
    friend class bridge::SettingsModelBase;
    friend class bridge::DeviceControllerBase;
    friend class bridge::ExportControllerBase;
    friend class bridge::LibraryModelBase;

    static inline std::atomic<T *> s_instance{nullptr};
};

namespace bridge {
class SyncStatus;
class PairingController;
class SettingsModel;
class LibraryModel;
class DeviceController;
class ExportController;

// The names the bridge files give to #[base = ...]. Each is a class with its own Q_OBJECT rather
// than an alias of the template: cxx-qt 0.10 generates a qobject_cast downcast for every
// `extern "C++Qt"` #[qobject] type, and qobject_cast refuses a type without Q_OBJECT (a template
// cannot have one). build.rs runs moc over this header. For QML tooling,
// scripts/fix-bridge-qmltypes.sh rewrites their `InstanceSingleton<...>` prototype to the Qt base.
class SyncStatusBase : public InstanceSingleton<SyncStatus>
{
    Q_OBJECT
public:
    explicit SyncStatusBase(QObject *parent = nullptr)
        : InstanceSingleton(parent)
    {
    }
};

class PairingControllerBase : public InstanceSingleton<PairingController>
{
    Q_OBJECT
public:
    explicit PairingControllerBase(QObject *parent = nullptr)
        : InstanceSingleton(parent)
    {
    }
};

class SettingsModelBase : public InstanceSingleton<SettingsModel>
{
    Q_OBJECT
public:
    explicit SettingsModelBase(QObject *parent = nullptr)
        : InstanceSingleton(parent)
    {
    }
};

class DeviceControllerBase : public InstanceSingleton<DeviceController>
{
    Q_OBJECT
public:
    explicit DeviceControllerBase(QObject *parent = nullptr)
        : InstanceSingleton(parent)
    {
    }
};

class ExportControllerBase : public InstanceSingleton<ExportController>
{
    Q_OBJECT
public:
    explicit ExportControllerBase(QObject *parent = nullptr)
        : InstanceSingleton(parent)
    {
    }
};

class LibraryModelBase : public InstanceSingleton<LibraryModel, QAbstractListModel>
{
    Q_OBJECT
public:
    explicit LibraryModelBase(QObject *parent = nullptr)
        : InstanceSingleton(parent)
    {
    }
};
} // namespace bridge
} // namespace paperline
