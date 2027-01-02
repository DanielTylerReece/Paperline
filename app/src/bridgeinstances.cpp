// SPDX-License-Identifier: AGPL-3.0-or-later
#include "bridgeinstances.h"

#include <QtCore/QtGlobal>

#include "pl_bridge/src/device.cxxqt.h"
#include "pl_bridge/src/export.cxxqt.h"
#include "pl_bridge/src/library.cxxqt.h"
#include "pl_bridge/src/pairing.cxxqt.h"
#include "pl_bridge/src/settings.cxxqt.h"
#include "pl_bridge/src/sync_status.cxxqt.h"

using namespace paperline::bridge;

BridgeInstances::BridgeInstances()
{
    Q_ASSERT(SyncStatusBase::instance() == nullptr);
    // cxx-qt constructs the Rust side and runs `initialize` inside each constructor. The argument
    // is the QObject parent (none: BridgeInstances owns them); the types have no default
    // constructor, so QML can only obtain these instances, through InstanceSingleton::create.
    m_sync = std::make_unique<SyncStatus>(nullptr);
    SyncStatusBase::setInstance(m_sync.get());
    m_pairing = std::make_unique<PairingController>(nullptr);
    PairingControllerBase::setInstance(m_pairing.get());
    m_settings = std::make_unique<SettingsModel>(nullptr);
    SettingsModelBase::setInstance(m_settings.get());
    m_library = std::make_unique<LibraryModel>(nullptr);
    LibraryModelBase::setInstance(m_library.get());
    m_device = std::make_unique<DeviceController>(nullptr);
    DeviceControllerBase::setInstance(m_device.get());
    m_export = std::make_unique<ExportController>(nullptr);
    ExportControllerBase::setInstance(m_export.get());
}

BridgeInstances::~BridgeInstances()
{
    // Unregister first, so no engine created from here on can obtain a dying object; the
    // unique_ptr members then delete the objects in reverse declaration order.
    ExportControllerBase::setInstance(nullptr);
    DeviceControllerBase::setInstance(nullptr);
    LibraryModelBase::setInstance(nullptr);
    SettingsModelBase::setInstance(nullptr);
    PairingControllerBase::setInstance(nullptr);
    SyncStatusBase::setInstance(nullptr);
}

SyncStatus *BridgeInstances::syncStatus() const
{
    return m_sync.get();
}

PairingController *BridgeInstances::pairing() const
{
    return m_pairing.get();
}

SettingsModel *BridgeInstances::settings() const
{
    return m_settings.get();
}

LibraryModel *BridgeInstances::library() const
{
    return m_library.get();
}

DeviceController *BridgeInstances::device() const
{
    return m_device.get();
}

ExportController *BridgeInstances::exporter() const
{
    return m_export.get();
}
