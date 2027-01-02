// SPDX-License-Identifier: AGPL-3.0-or-later
#include "pl_bridge/src/device.cxxqt.h"
#include "pl_bridge/src/export.cxxqt.h"
#include "pl_bridge/src/library.cxxqt.h"
#include "pl_bridge/src/pairing.cxxqt.h"
#include "pl_bridge/src/settings.cxxqt.h"
#include "pl_bridge/src/sync_status.cxxqt.h"
#include "test_main.h"

using namespace paperline::bridge;

// One QBENCHMARK slot per public method of BridgeInstances (index "Benchmarks"); each checks its
// result. The core runs without instances, so every slot makes its own.
class BenchBridgeInstances : public QObject
{
    Q_OBJECT

private slots:
    void construct_and_destroy()
    {
        QBENCHMARK {
            BridgeInstances instances;
            QVERIFY(SyncStatusBase::instance() != nullptr);
            QCOMPARE(SyncStatusBase::instance(), instances.syncStatus());
        }
        QVERIFY(SyncStatusBase::instance() == nullptr);
        QVERIFY(LibraryModelBase::instance() == nullptr);
    }

    void syncStatus()
    {
        BridgeInstances instances;
        SyncStatus *object = nullptr;
        QBENCHMARK {
            object = instances.syncStatus();
        }
        QCOMPARE(object, SyncStatusBase::instance());
    }

    void pairing()
    {
        BridgeInstances instances;
        PairingController *object = nullptr;
        QBENCHMARK {
            object = instances.pairing();
        }
        QCOMPARE(object, PairingControllerBase::instance());
    }

    void settings()
    {
        BridgeInstances instances;
        SettingsModel *object = nullptr;
        QBENCHMARK {
            object = instances.settings();
        }
        QCOMPARE(object, SettingsModelBase::instance());
    }

    void library()
    {
        BridgeInstances instances;
        LibraryModel *object = nullptr;
        QBENCHMARK {
            object = instances.library();
        }
        QCOMPARE(object, LibraryModelBase::instance());
    }

    void device()
    {
        BridgeInstances instances;
        DeviceController *object = nullptr;
        QBENCHMARK {
            object = instances.device();
        }
        QCOMPARE(object, DeviceControllerBase::instance());
    }

    void exporter()
    {
        BridgeInstances instances;
        ExportController *object = nullptr;
        QBENCHMARK {
            object = instances.exporter();
        }
        QCOMPARE(object, ExportControllerBase::instance());
    }
};

PAPERLINE_TEST_MAIN_WITH(BenchBridgeInstances, false)
#include "tst_bridgeinstances_bench.moc"
