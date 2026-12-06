// SPDX-License-Identifier: AGPL-3.0-or-later
//! M1 exit criterion "Read-only proof" on the container: no root-history line from Paperline and
//! zero write requests in the transport log (index "M1 exit criteria"). Each proof also checks the
//! server's side, so it does not rest on the client grading itself: the user's whole storage on the
//! server (every file's path, size and SHA-256, read from the container's bind-mounted data
//! directory) is identical before and after, and the server's own request log (CA34) shows nothing
//! between two marker requests but reads, the two token POSTs and the harness's one code.

use std::sync::Arc;
use std::time::Duration;

use pl_format::fixtures::{self, LibraryShape};
use pl_format::index::Schema;
use pl_secrets::memory::MemoryStore;
use pl_sync::engine::SyncEvent;
use pl_sync::mirror::MirrorOutcome;
use pl_sync::transport::Transport;
use pl_testkit::cloud::require_protocol_env;
use pl_testkit::seed::SeedClient;

use crate::common::{
    self, DEVICE, SEED_DEVICE, assert_read_only, assert_same_storage, assert_server_saw_only_reads,
    log_mark, placeholder, reader, requests_between, storage_snapshot,
};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs a container engine: scripts/protocol-tests.sh"]
async fn mirror_writes_nothing() {
    require_protocol_env();
    let owned = common::owned_cloud().await;
    let cloud = &owned.cloud;
    let user = cloud.add_user("plreadonly", true).await.unwrap();
    let docs = fixtures::library(
        71,
        &LibraryShape {
            notebooks: 4,
            pdfs: 2,
            epubs: 2,
            folders: 2,
        },
        &placeholder,
    );
    SeedClient::pair(cloud, &user, SEED_DEVICE)
        .await
        .unwrap()
        .upload_library(&docs, Schema::V3)
        .await
        .unwrap();
    let before = cloud.root_history(&user);
    assert_eq!(before.len(), 86, "the seed wrote exactly one root");
    let stored = storage_snapshot(owned.data.path(), &user.name);
    let start = log_mark(cloud).await;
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
            docs_changed: 10,
            docs_removed: 0
        }
    );
    r.fetch_everything().await;
    assert_eq!(r.mirror.poll().await.unwrap(), MirrorOutcome::Unchanged);
    assert_eq!(
        r.transport.get_root().await.unwrap().generation,
        1,
        "no root write happened"
    );
    assert_read_only(&r.http, &r.server, 2);
    let counts = r.http.log().counts();
    assert!(counts.get > 10);
    let end = log_mark(cloud).await;
    let seen = assert_server_saw_only_reads(
        &requests_between(&cloud.server_log().await.unwrap(), &start, &end),
        2,
    );
    assert_eq!(
        seen.sync_gets, counts.get,
        "the server logged exactly the GETs the client counted"
    );
    assert_eq!(
        cloud.root_history(&user),
        before,
        ".root.history is byte-identical"
    );
    assert_same_storage(&stored, &storage_snapshot(owned.data.path(), &user.name));
    owned.cloud.stop().await;
}

#[test]
#[ignore = "needs a container engine: scripts/protocol-tests.sh"]
fn engine_writes_nothing() {
    require_protocol_env();
    let rt = common::runtime();
    let owned = rt.block_on(common::owned_cloud());
    let cloud = &owned.cloud;
    let user = rt.block_on(cloud.add_user("plengineread", true)).unwrap();
    let docs = fixtures::library(
        72,
        &LibraryShape {
            notebooks: 3,
            pdfs: 2,
            epubs: 1,
            folders: 2,
        },
        &placeholder,
    );
    rt.block_on(
        rt.block_on(SeedClient::pair(cloud, &user, SEED_DEVICE))
            .unwrap()
            .upload_library(&docs, Schema::V3),
    )
    .unwrap();
    let before = cloud.root_history(&user);
    assert_eq!(before.len(), 86, "the seed wrote exactly one root");
    let stored = storage_snapshot(owned.data.path(), &user.name);
    let start = rt.block_on(log_mark(cloud));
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
    for doc in &docs {
        handle.fetch_payload(doc.id, Vec::new());
        let outcome = common::wait(
            &events,
            Duration::from_secs(20),
            |e| matches!(e, SyncEvent::PayloadReady(d) | SyncEvent::PayloadFailed(d) if *d == doc.id),
        );
        assert_eq!(
            outcome,
            SyncEvent::PayloadReady(doc.id),
            "every payload downloads"
        );
    }
    handle.verify_library();
    let SyncEvent::Verified(report) = common::wait(&events, Duration::from_secs(20), |e| {
        matches!(e, SyncEvent::Verified(_) | SyncEvent::VerifyFailed)
    }) else {
        panic!("verify_library ended without a report");
    };
    assert!(
        report.missing.is_empty() && report.corrupt.is_empty(),
        "verify_library: {} missing, {} corrupt",
        report.missing.len(),
        report.corrupt.len()
    );
    handle.sync_now();
    common::wait(&events, Duration::from_secs(20), |e| {
        matches!(e, SyncEvent::MirrorDone(_))
    });
    let counts = handle.transport_counts();
    assert_eq!((counts.other, counts.post_token), (0, 2));
    assert!(
        counts.ws_upgrade >= 1,
        "notifications were on during the run"
    );
    // Stop the engine first, so the server-side checks also cover anything it still had in flight.
    handle.shutdown();
    std::thread::sleep(Duration::from_millis(500));
    let end = rt.block_on(log_mark(cloud));
    assert_server_saw_only_reads(
        &requests_between(&rt.block_on(cloud.server_log()).unwrap(), &start, &end),
        2,
    );
    assert_eq!(
        cloud.root_history(&user),
        before,
        ".root.history is byte-identical"
    );
    assert_same_storage(&stored, &storage_snapshot(owned.data.path(), &user.name));
    rt.block_on(owned.cloud.stop());
}
