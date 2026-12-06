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

use crate::common::{DEVICE, SEED_DEVICE, assert_read_only, placeholder, reader};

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
    assert_read_only(&r.http, &r.server, 2);
    cloud.stop().await;
}
