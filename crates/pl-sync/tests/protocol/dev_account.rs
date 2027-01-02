// SPDX-License-Identifier: AGPL-3.0-or-later
//! The read-only subset against the disposable dev account named in PAPERLINE_DEV_ACCOUNT_FILE
//! (index Global Constraints, "Accounts"). Skips with a message when the variable is unset.
//! Never seeds (SeedClient refuses non-loopback servers), never names or prints the account or
//! the URL, and checks the paired account against the file before any /sync request. Failures
//! print error kinds and statuses only (`common::kind`), never an error's payload.

use pl_sync::transport::Transport;
use pl_testkit::cloud::dev::DevAccount;
use pl_testkit::cloud::require_protocol_env;

use crate::common::{assert_read_only, kind, reader, testkit_kind};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "network access to the dev account: scripts/protocol-tests.sh --dev"]
async fn dev_account_read_only_subset() {
    require_protocol_env();
    let Some(dev) = DevAccount::from_env().unwrap_or_else(|e| {
        panic!(
            "the dev account file is unusable ({}; see pl_testkit::cloud::dev for its format)",
            testkit_kind(&e)
        )
    }) else {
        eprintln!("skipped: PAPERLINE_DEV_ACCOUNT_FILE is not set");
        return;
    };
    let code = dev.mint_code().await.unwrap_or_else(|e| {
        panic!(
            "could not mint a code for the dev account: {}",
            testkit_kind(&e)
        )
    });
    let device = uuid::Uuid::new_v4();
    let r = reader(dev.base(), &code, device, |account| {
        if dev.check_account(account).is_err() {
            panic!("the paired account is not the one the dev account file names: stopping before any /sync request");
        }
    })
    .await;
    let first = r
        .transport
        .get_root()
        .await
        .unwrap_or_else(|e| panic!("root pointer read failed: {}", kind(&e)));
    r.mirror
        .poll()
        .await
        .unwrap_or_else(|e| panic!("mirror failed: {}", kind(&e)));
    r.fetch_everything().await;
    let last = r
        .transport
        .get_root()
        .await
        .unwrap_or_else(|e| panic!("root pointer read failed: {}", kind(&e)));
    assert!(
        first == last,
        "the dev account's root pointer changed during a read-only run"
    );
    assert_read_only(&r.http, &r.server, 2);
    let counts = r.http.log().counts();
    eprintln!(
        "dev account subset: {} documents, {} GETs, {} token POSTs",
        r.store.snapshot().docs.len(),
        counts.get,
        counts.post_token
    );
}
