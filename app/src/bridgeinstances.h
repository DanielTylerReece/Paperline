// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once

#include <memory>

namespace paperline::bridge {
class SyncStatus;
class PairingController;
class SettingsModel;
class LibraryModel;
class DeviceController;
class ExportController;
} // namespace paperline::bridge

// Creates and owns the stateful bridge singletons (index rule "Stateful bridge singletons").
// Construct after core_start and before any QML engine loads; destroy after every engine and before
// core_shutdown. Exactly one instance may exist at a time.
class BridgeInstances
{
public:
    BridgeInstances();
    ~BridgeInstances();
    BridgeInstances(const BridgeInstances &) = delete;
    BridgeInstances &operator=(const BridgeInstances &) = delete;

    paperline::bridge::SyncStatus *syncStatus() const;
    paperline::bridge::PairingController *pairing() const;
    paperline::bridge::SettingsModel *settings() const;
    paperline::bridge::LibraryModel *library() const;
    paperline::bridge::DeviceController *device() const;
    paperline::bridge::ExportController *exporter() const;

private:
    std::unique_ptr<paperline::bridge::SyncStatus> m_sync;
    std::unique_ptr<paperline::bridge::PairingController> m_pairing;
    std::unique_ptr<paperline::bridge::SettingsModel> m_settings;
    std::unique_ptr<paperline::bridge::LibraryModel> m_library;
    std::unique_ptr<paperline::bridge::DeviceController> m_device;
    std::unique_ptr<paperline::bridge::ExportController> m_export;
};
