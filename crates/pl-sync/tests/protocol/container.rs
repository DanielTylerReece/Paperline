// SPDX-License-Identifier: AGPL-3.0-or-later
//! Cases against the pinned rmfakecloud container (spec §15.5).

use std::sync::Arc;
use std::time::Duration;

use pl_format::index::Schema;
use pl_format::json::Metadata;
use pl_secrets::memory::MemoryStore;
use pl_store::catalogue::DocState;
use pl_sync::engine::{SyncEvent, SyncNotice};
use pl_sync::error::SyncError;
use pl_sync::mirror::MirrorOutcome;
use pl_sync::transport::{BlobKind, Transport};
use pl_testkit::cloud::{FakeCloud, require_protocol_env};
use pl_testkit::fault::{Fault, FaultProxy};
use pl_testkit::seed::SeedClient;

use crate::common::{self, DEVICE, SEED_DEVICE, assert_read_only, reader, small_library};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs a container engine: scripts/protocol-tests.sh"]
async fn empty_root_is_generation_0_without_a_hash() {
    require_protocol_env();
    let cloud = FakeCloud::start().await.unwrap();
    let user = cloud.add_user("plempty", true).await.unwrap();
    let r = reader(
        &cloud.base,
        &cloud.mint_code(&user).await.unwrap(),
        DEVICE,
        |_| {},
    )
    .await;
    let root = r.transport.get_root().await.unwrap();
    assert_eq!((root.hash, root.generation, root.schema), (None, 0, 3));
    assert_eq!(r.mirror.poll().await.unwrap(), MirrorOutcome::EmptyAccount);
    cloud.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs a container engine: scripts/protocol-tests.sh"]
async fn a_seeded_library_mirrors_with_every_payload() {
    require_protocol_env();
    let cloud = FakeCloud::start().await.unwrap();
    let user = cloud.add_user("plmirror", true).await.unwrap();
    let docs = small_library(61);
    SeedClient::pair(&cloud, &user, SEED_DEVICE)
        .await
        .unwrap()
        .upload_library(&docs, Schema::V3)
        .await
        .unwrap();
    let r = reader(
        &cloud.base,
        &cloud.mint_code(&user).await.unwrap(),
        DEVICE,
        |_| {},
    )
    .await;
    assert_eq!(
        r.mirror.poll().await.unwrap(),
        MirrorOutcome::Updated {
            docs_changed: 5,
            docs_removed: 0
        }
    );
    let mut expected: Vec<String> = docs
        .iter()
        .map(|doc| {
            let (_, bytes) = doc
                .files
                .iter()
                .find(|(n, _)| n.ends_with(".metadata"))
                .unwrap();
            Metadata::parse(bytes)
                .unwrap()
                .visible_name()
                .as_str()
                .to_owned()
        })
        .collect();
    let mut mirrored: Vec<String> = r
        .store
        .snapshot()
        .docs
        .iter()
        .map(|row| row.name.as_str().to_owned())
        .collect();
    expected.sort();
    mirrored.sort();
    assert_eq!(mirrored, expected);
    r.fetch_everything().await;
    assert!(
        r.store
            .snapshot()
            .docs
            .iter()
            .all(|row| row.state == DocState::Ready)
    );
    cloud.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs a container engine: scripts/protocol-tests.sh"]
async fn a_v4_root_reads_like_a_v3_root() {
    require_protocol_env();
    let cloud = FakeCloud::start().await.unwrap();
    let user = cloud.add_user("plvfour", true).await.unwrap();
    let root = SeedClient::pair(&cloud, &user, SEED_DEVICE)
        .await
        .unwrap()
        .upload_library(&small_library(62), Schema::V4)
        .await
        .unwrap();
    let r = reader(
        &cloud.base,
        &cloud.mint_code(&user).await.unwrap(),
        DEVICE,
        |_| {},
    )
    .await;
    let blob = r
        .transport
        .get_blob(&root, "root.docSchema", BlobKind::Index)
        .await
        .unwrap();
    assert!(blob.bytes.starts_with(b"4\n"));
    assert_eq!(
        r.mirror.poll().await.unwrap(),
        MirrorOutcome::Updated {
            docs_changed: 5,
            docs_removed: 0
        }
    );
    r.fetch_everything().await;
    cloud.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs a container engine: scripts/protocol-tests.sh"]
async fn the_hash_schema_4_quirk_root_verifies() {
    require_protocol_env();
    let cloud = FakeCloud::start_with_env(&[("HASH_SCHEMA_VERSION", "4")])
        .await
        .unwrap();
    let user = cloud.add_user("plquirk", true).await.unwrap();
    SeedClient::pair(&cloud, &user, SEED_DEVICE)
        .await
        .unwrap()
        .simple_upload("Quirk", common::MINIMAL_PDF)
        .await
        .unwrap();
    let r = reader(
        &cloud.base,
        &cloud.mint_code(&user).await.unwrap(),
        DEVICE,
        |_| {},
    )
    .await;
    let root = r.transport.get_root().await.unwrap().hash.unwrap();
    let blob = r
        .transport
        .get_blob(&root, "root.docSchema", BlobKind::Index)
        .await
        .unwrap();
    assert!(
        blob.bytes.starts_with(b"4\n"),
        "the server wrote a schema-4 root"
    );
    assert_ne!(
        pl_format::ids::Hash::of(&blob.bytes),
        root,
        "named by hash-of-hashes, not by its bytes (R2 §3.3 quirk)"
    );
    assert_eq!(
        r.mirror.poll().await.unwrap(),
        MirrorOutcome::Updated {
            docs_changed: 1,
            docs_removed: 0
        }
    );
    cloud.stop().await;
}

#[test]
#[ignore = "needs a container engine: scripts/protocol-tests.sh"]
fn foreign_sync_complete_arrives_and_self_is_skipped() {
    require_protocol_env();
    let rt = common::runtime();
    let cloud = rt.block_on(FakeCloud::start()).unwrap();
    let user = rt.block_on(cloud.add_user("plnotify", true)).unwrap();
    let docs = small_library(63);
    let tablet = rt
        .block_on(SeedClient::pair(&cloud, &user, SEED_DEVICE))
        .unwrap();
    rt.block_on(tablet.upload_library(&docs, Schema::V3))
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let handle = common::start_engine(
        &rt,
        common::engine_config(
            cloud.base.as_str(),
            dir.path(),
            Arc::new(MemoryStore::new()),
        ),
    );
    let events = handle.events();
    handle.pair(rt.block_on(cloud.mint_code(&user)).unwrap());
    common::wait(&events, Duration::from_secs(20), |e| {
        matches!(e, SyncEvent::MirrorDone(_))
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while handle.transport_counts().ws_upgrade == 0 {
        assert!(
            std::time::Instant::now() < deadline,
            "the notification socket did not connect"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    rt.block_on(tablet.touch_doc(&docs[0])).unwrap();
    common::wait(&events, Duration::from_secs(10), |e| {
        matches!(e, SyncEvent::RemoteChanged)
    });
    assert_eq!(
        common::wait(&events, Duration::from_secs(10), |e| matches!(
            e,
            SyncEvent::MirrorDone(_)
        )),
        SyncEvent::MirrorDone(MirrorOutcome::Updated {
            docs_changed: 1,
            docs_removed: 0
        })
    );
    let same_device = rt
        .block_on(SeedClient::pair(&cloud, &user, DEVICE))
        .unwrap();
    rt.block_on(same_device.touch_doc(&docs[1])).unwrap();
    common::quiet(&events, Duration::from_secs(3), |e| {
        matches!(e, SyncEvent::RemoteChanged)
    });
    handle.shutdown();
    rt.block_on(cloud.stop());
}

#[test]
#[ignore = "needs a container engine: scripts/protocol-tests.sh"]
fn a_restart_with_the_same_secret_keeps_every_token() {
    require_protocol_env();
    let rt = common::runtime();
    let mut cloud = rt.block_on(FakeCloud::start()).unwrap();
    let user = rt.block_on(cloud.add_user("plstable", true)).unwrap();
    rt.block_on(
        rt.block_on(SeedClient::pair(&cloud, &user, SEED_DEVICE))
            .unwrap()
            .upload_library(&small_library(64), Schema::V3),
    )
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let handle = common::start_engine(
        &rt,
        common::engine_config(
            cloud.base.as_str(),
            dir.path(),
            Arc::new(MemoryStore::new()),
        ),
    );
    let events = handle.events();
    handle.pair(rt.block_on(cloud.mint_code(&user)).unwrap());
    common::wait(&events, Duration::from_secs(20), |e| {
        matches!(e, SyncEvent::MirrorDone(_))
    });
    rt.block_on(cloud.restart(false)).unwrap();
    handle.sync_now();
    common::wait(&events, Duration::from_secs(20), |e| {
        matches!(e, SyncEvent::MirrorDone(_))
    });
    assert_eq!(handle.status().notice, None);
    assert_eq!(
        handle.transport_counts().post_token,
        2,
        "the user token survived; no refresh was needed"
    );
    handle.shutdown();
    rt.block_on(cloud.stop());
}

#[test]
#[ignore = "needs a container engine: scripts/protocol-tests.sh"]
fn a_restart_with_a_new_secret_asks_to_re_pair_and_keeps_the_device_token() {
    require_protocol_env();
    let rt = common::runtime();
    let mut cloud = rt.block_on(FakeCloud::start()).unwrap();
    let user = rt.block_on(cloud.add_user("plrotate", true)).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let secrets = Arc::new(MemoryStore::new());
    let handle = common::start_engine(
        &rt,
        common::engine_config(cloud.base.as_str(), dir.path(), secrets.clone()),
    );
    let events = handle.events();
    handle.pair(rt.block_on(cloud.mint_code(&user)).unwrap());
    common::wait(&events, Duration::from_secs(20), |e| {
        matches!(e, SyncEvent::MirrorDone(_))
    });
    rt.block_on(cloud.restart(true)).unwrap();
    handle.sync_now();
    assert_eq!(
        common::wait(&events, Duration::from_secs(20), |e| matches!(
            e,
            SyncEvent::AuthNeeded { .. }
        )),
        SyncEvent::AuthNeeded {
            after_restart_hint: true
        }
    );
    assert_eq!(handle.status().notice, Some(SyncNotice::RePairNeeded));
    let server = pl_sync::server::ServerKind::rmfakecloud(cloud.base.as_str()).unwrap();
    let key = pl_secrets::secret::SecretKey {
        kind: pl_secrets::secret::SecretKind::DeviceToken,
        scope: common::scope_of(&server),
    };
    assert!(
        rt.block_on(pl_secrets::store::SecretStore::get(secrets.as_ref(), &key))
            .unwrap()
            .is_some(),
        "S12: the device token is kept"
    );
    handle.shutdown();
    rt.block_on(cloud.stop());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs a container engine: scripts/protocol-tests.sh"]
async fn a_sync_1_0_user_is_refused_without_a_sync_request() {
    require_protocol_env();
    let cloud = FakeCloud::start().await.unwrap();
    let user = cloud.add_user("plsyncten", false).await.unwrap();
    let r = reader(
        &cloud.base,
        &cloud.mint_code(&user).await.unwrap(),
        DEVICE,
        |_| {},
    )
    .await;
    assert!(!r.info.sync15, "the server granted sync:default");
    assert!(matches!(r.auth.user_token().await, Err(SyncError::Sync10)));
    // The log must hold exactly the two token POSTs (so an empty log cannot pass) and no GET at all.
    assert_read_only(&r.http, &r.server, 2);
    assert_eq!(
        r.http.log().counts().get,
        0,
        "nothing under /sync was requested"
    );
    cloud.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs a container engine: scripts/protocol-tests.sh"]
async fn truncated_and_corrupted_blobs_are_caught() {
    require_protocol_env();
    let cloud = FakeCloud::start().await.unwrap();
    let user = cloud.add_user("plfaults", true).await.unwrap();
    let docs = small_library(65);
    SeedClient::pair(&cloud, &user, SEED_DEVICE)
        .await
        .unwrap()
        .upload_library(&docs, Schema::V3)
        .await
        .unwrap();
    let hash_of = |doc: usize, suffix: &str| {
        pl_format::ids::Hash::of(
            &docs[doc]
                .files
                .iter()
                .find(|(n, _)| n.ends_with(suffix))
                .unwrap()
                .1,
        )
    };
    let pdf = docs
        .iter()
        .position(|d| d.files.iter().any(|(n, _)| n.ends_with(".pdf")))
        .unwrap();
    let (a, b) = ((pdf + 1) % docs.len(), (pdf + 2) % docs.len());
    let faults = vec![
        Fault::TruncateBlob {
            hash: hash_of(a, ".content"),
            keep: 1,
        },
        Fault::CorruptBlob {
            hash: hash_of(b, ".content"),
        },
        Fault::CorruptBlob {
            hash: hash_of(pdf, ".pdf"),
        },
    ];
    let proxy = FaultProxy::start(&cloud.base, faults).await;
    let r = reader(
        &proxy.url(),
        &cloud.mint_code(&user).await.unwrap(),
        DEVICE,
        |_| {},
    )
    .await;
    r.mirror.poll().await.unwrap();
    let state = |i: usize| {
        r.store
            .snapshot()
            .docs
            .iter()
            .find(|row| row.id == docs[i].id)
            .map(|row| row.state)
            .unwrap()
    };
    assert_eq!(
        (state(a), state(b)),
        (DocState::DownloadFailed, DocState::DownloadFailed)
    );
    assert!(r.mirror.fetch_payload(docs[pdf].id, &[]).await.is_err());
    assert_eq!(state(pdf), DocState::DownloadFailed);
    assert!(
        !r.blobs.contains(&hash_of(a, ".content"))
            && !r.blobs.contains(&hash_of(b, ".content"))
            && !r.blobs.contains(&hash_of(pdf, ".pdf"))
    );
    assert_eq!(
        proxy.fired(),
        6,
        "each bad blob was fetched twice: one retry, then give up"
    );
    cloud.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs a container engine: scripts/protocol-tests.sh"]
async fn a_503_and_a_dropped_connection_recover() {
    require_protocol_env();
    let cloud = FakeCloud::start().await.unwrap();
    let user = cloud.add_user("plflaky", true).await.unwrap();
    let faults = vec![
        Fault::Status {
            path_prefix: "/sync/v4/root".to_owned(),
            status: 503,
            times: 1,
        },
        Fault::DropConnection {
            path_prefix: "/sync/v4/root".to_owned(),
            times: 1,
        },
    ];
    let proxy = FaultProxy::start(&cloud.base, faults).await;
    let r = reader(
        &proxy.url(),
        &cloud.mint_code(&user).await.unwrap(),
        DEVICE,
        |_| {},
    )
    .await;
    assert!(
        matches!(r.transport.get_root().await, Err(SyncError::Status(503))),
        "a 503 is returned, not retried by the transport"
    );
    assert_eq!(
        r.transport.get_root().await.unwrap().generation,
        0,
        "a dropped connection is retried once"
    );
    assert_eq!(proxy.fired(), 2);
    cloud.stop().await;
}
