// SPDX-License-Identifier: AGPL-3.0-or-later
//! P17: initial metadata mirror of the 1,000-document reference library (spec §14). The budget is
//! 15 s on the reference machine over a 1 Gbit LAN (checked in F7); this test asserts a generous
//! 45 s so CI runners and the build host pass, and prints the measured time.

use std::time::{Duration, Instant};

use pl_format::fixtures::{self, LibraryShape};
use pl_format::index::Schema;
use pl_sync::mirror::MirrorOutcome;
use pl_testkit::cloud::{FakeCloud, require_protocol_env};
use pl_testkit::seed::SeedClient;

use crate::common::{
    DEVICE, SEED_DEVICE, assert_server_saw_only_reads, log_mark, placeholder, reader,
    requests_between,
};

const CI_BOUND: Duration = Duration::from_secs(45);

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs a container engine: scripts/protocol-tests.sh"]
async fn p17_metadata_mirror_of_1000_documents() {
    require_protocol_env();
    let cloud = FakeCloud::start().await.unwrap();
    let user = cloud.add_user("plpseventeen", true).await.unwrap();
    let docs = fixtures::library(
        17,
        &LibraryShape {
            notebooks: 600,
            pdfs: 300,
            epubs: 100,
            folders: 0,
        },
        &placeholder,
    );
    SeedClient::pair(&cloud, &user, SEED_DEVICE)
        .await
        .unwrap()
        .upload_library(&docs, Schema::V3)
        .await
        .unwrap();
    let start = log_mark(&cloud).await;
    let r = reader(
        &cloud.base,
        &cloud.mint_code(&user).await.unwrap(),
        DEVICE,
        |_| {},
    )
    .await;
    let started = Instant::now();
    let outcome = r.mirror.poll().await.unwrap();
    let took = started.elapsed();
    println!(
        "P17 metadata mirror of {} documents: {} ms (budget 15000 ms on the reference machine)",
        docs.len(),
        took.as_millis()
    );
    assert_eq!(
        outcome,
        MirrorOutcome::Updated {
            docs_changed: 1000,
            docs_removed: 0
        }
    );
    assert!(
        took <= CI_BOUND,
        "P17 took {took:?}, above the CI bound {CI_BOUND:?}"
    );
    // The read-only rule. The client's transport log keeps only the last 4,096 requests and this run sends about
    // 3,000 (one root, one root index, then an index, a `.metadata` and a `.content` per document), so the
    // per-request path rule runs on the server's own log, which keeps every request: a mirror that one day reads
    // more per document cannot turn P17 red by overflowing the client's log. The client's counts are still checked,
    // and the server must have logged exactly the GETs the client counted. (`assert_read_only` still refuses a
    // partial log in the cases that use it.)
    let counts = r.http.log().counts();
    assert_eq!(
        (counts.other, counts.post_token, counts.ws_upgrade),
        (0, 2, 0),
        "(other, token POSTs, websockets) the client sent"
    );
    let end = log_mark(&cloud).await;
    let seen = assert_server_saw_only_reads(
        &requests_between(&cloud.server_log().await.unwrap(), &start, &end),
        2,
    );
    assert_eq!(
        seen.sync_gets, counts.get,
        "the server logged exactly the GETs the client counted"
    );
    cloud.stop().await;
}
