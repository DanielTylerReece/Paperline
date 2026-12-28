// SPDX-License-Identifier: AGPL-3.0-or-later
//! The same acceptance against the disposable dev account named in PAPERLINE_DEV_ACCOUNT_FILE (Task F4; index
//! "Accounts"). Skips with a one-line message when the variable is unset, before anything else, so it needs neither
//! the app nor a network then. A harness reader (its own synthetic device id, the read-only pl-sync code) reads the
//! root pointer before and after the app's run; the account is checked against the file before anything else is
//! read. Each run registers two devices on the dev account, the harness reader's and the app's. Never prints the URL,
//! the account, a secret, a certificate fingerprint or anything of the result but step numbers and counts: failures
//! name error kinds only, as the protocol suite's dev case does.

use std::sync::Arc;
use std::time::Duration;

use pl_secrets::memory::MemoryStore;
use pl_sync::auth::Auth;
use pl_sync::error::SyncError;
use pl_sync::http::{Http, HttpConfig};
use pl_sync::server::ServerKind;
use pl_sync::transport::{HttpTransport, Transport};
use pl_testkit::cloud::TestkitError;
use pl_testkit::cloud::app::{AppLaunch, AppRoot, launch, require_app_env, scenario};
use pl_testkit::cloud::dev::DevAccount;
use serde_json::json;

const HARNESS_DEVICE: uuid::Uuid = uuid::uuid!("44444444-0000-4000-8000-000000000001");

/// The kind of a pl-sync error, without its payload (`Tls` carries the server certificate's fingerprint).
fn sync_kind(error: &SyncError) -> String {
    match error {
        SyncError::Network => "Network".to_owned(),
        SyncError::Tls { .. } => "Tls".to_owned(),
        SyncError::Status(status) => format!("Status({status})"),
        SyncError::TooManyRequests { .. } => "TooManyRequests".to_owned(),
        SyncError::Unauthorized => "Unauthorized".to_owned(),
        SyncError::HashMismatch => "HashMismatch".to_owned(),
        SyncError::CrcMismatch => "CrcMismatch".to_owned(),
        SyncError::TooLarge => "TooLarge".to_owned(),
        SyncError::WriteBlocked => "WriteBlocked".to_owned(),
        SyncError::Format(_) => "Format".to_owned(),
        SyncError::Store(_) => "Store".to_owned(),
        SyncError::Secret(_) => "Secret".to_owned(),
        SyncError::NotPaired => "NotPaired".to_owned(),
        SyncError::Sync10 => "Sync10".to_owned(),
    }
}

/// The kind of a harness error (`Engine` and `Io` can carry local text).
fn testkit_kind(error: &TestkitError) -> String {
    match error {
        TestkitError::NoEngine => "NoEngine".to_owned(),
        TestkitError::Engine(_) => "Engine".to_owned(),
        TestkitError::Timeout(what) => format!("Timeout({what})"),
        TestkitError::Http(status) => format!("Http({status})"),
        TestkitError::Network => "Network".to_owned(),
        TestkitError::Refused(why) => format!("Refused({why})"),
        TestkitError::Io(error) => format!("Io({:?})", error.kind()),
        TestkitError::Format(what) => format!("Format({what})"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs the app and PAPERLINE_DEV_ACCOUNT_FILE: scripts/app-tests.sh acceptance-dev"]
async fn the_app_reads_the_dev_account_and_writes_nothing() {
    let Some(dev) = DevAccount::from_env().unwrap_or_else(|e| {
        panic!(
            "the dev account file is unusable ({}; see pl_testkit::cloud::dev for its format)",
            testkit_kind(&e)
        )
    }) else {
        println!("skipped: PAPERLINE_DEV_ACCOUNT_FILE is not set");
        return;
    };
    let app = require_app_env();
    // Test and harness clients ignore proxy variables (global-constraints 2026-12-04): `new_without_proxy`, feature `fake`.
    let http = Arc::new(
        Http::new_without_proxy(&HttpConfig {
            user_agent: "Paperline-acceptance/0 (Linux)".to_owned(),
            extra_ca_pem: None,
            timeout: Duration::from_secs(30),
        })
        .unwrap_or_else(|e| panic!("the harness HTTP client: {}", sync_kind(&e))),
    );
    let server = ServerKind::rmfakecloud(dev.base().as_str())
        .unwrap_or_else(|e| panic!("the dev account's base URL: {}", sync_kind(&e)));
    let auth = Arc::new(Auth::new(
        http.clone(),
        server.clone(),
        Arc::new(MemoryStore::new()),
        "acceptance".to_owned(),
        HARNESS_DEVICE,
    ));
    let code = dev.mint_code().await.unwrap_or_else(|e| {
        panic!(
            "could not mint the harness reader's code: {}",
            testkit_kind(&e)
        )
    });
    let info = auth
        .pair(&code)
        .await
        .unwrap_or_else(|e| panic!("the harness reader could not pair: {}", sync_kind(&e)));
    assert!(
        dev.check_account(&info.account_id).is_ok(),
        "the harness reader paired an account the dev account file does not name: stopping before any /sync request"
    );
    let reader = HttpTransport::new(http.clone(), server, auth.clone());
    let before = reader
        .get_root()
        .await
        .unwrap_or_else(|e| panic!("the root pointer read failed: {}", sync_kind(&e)));

    let root = AppRoot::new().expect("a private app root");
    // A folder per format, and the destination a file in it: one document's export is written to that file (PDF,
    // .rmdoc) or beside it (PNG, SVG), and never creates a folder.
    let dest = |fmt: &str| {
        let dir = root.path().join("export").join(fmt);
        std::fs::create_dir_all(&dir).expect("an export folder");
        dir.join(format!("acceptance.{fmt}")).display().to_string()
    };
    // report_account: result.json names the paired account only when a pair step asks (index CA109).
    let steps = vec![
        json!({"op": "pair", "kind": "rmfakecloud", "server_env": "PAPERLINE_SCENARIO_SERVER", "code_env": "PAPERLINE_SCENARIO_CODE", "report_account": true}),
        json!({"op": "wait_mirror", "timeout_s": 600}),
        json!({"op": "open_all", "timeout_s": 1800}),
        json!({"op": "export_first", "format": "pdf", "dest": dest("pdf"), "dpi": 150, "timeout_s": 300}),
        json!({"op": "export_first", "format": "png", "dest": dest("png"), "dpi": 150, "timeout_s": 300}),
        json!({"op": "export_first", "format": "svg", "dest": dest("svg"), "dpi": 150, "timeout_s": 300}),
        json!({"op": "export_first", "format": "rmdoc", "dest": dest("rmdoc"), "dpi": 150, "timeout_s": 300}),
        json!({"op": "quit"}),
    ];
    let app_code = dev
        .mint_code()
        .await
        .unwrap_or_else(|e| panic!("could not mint the app's code: {}", testkit_kind(&e)));
    let env = vec![
        (
            "PAPERLINE_SCENARIO_SERVER".to_owned(),
            dev.base().to_string(),
        ),
        ("PAPERLINE_SCENARIO_CODE".to_owned(), app_code),
    ];
    let wrapper = std::env::var("PAPERLINE_APP_WRAPPER")
        .unwrap_or_default()
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    let run = launch(
        &root,
        &AppLaunch {
            app,
            scenario: scenario("acceptance-dev", steps),
            env,
            timeout: Duration::from_secs(5400),
            wrapper,
        },
    )
    .await
    .unwrap_or_else(|e| panic!("the app run did not complete: {}", testkit_kind(&e)));
    // Step numbers only: the result's error can name a state.
    assert!(
        run.ok(),
        "the dev-account scenario failed at step {} (exit {:?})",
        run.result["failed_step"],
        run.exit
    );
    assert!(
        dev.check_account(run.result["account"].as_str().unwrap_or_default())
            .is_ok(),
        "the app paired the dev account and no other"
    );
    let t = &run.result["transport"];
    assert_eq!(
        t["other"], 0,
        "no request other than GET, the token POSTs and the websocket"
    );
    // So the run proves the app read the account, also with the export steps left out for an empty one. Counts only.
    assert!(
        t["post_token"].as_u64().is_some_and(|n| n >= 2),
        "pairing used the device and user token endpoints"
    );
    assert!(
        t["get"].as_u64().is_some_and(|n| n > 0),
        "the app read from the server"
    );
    println!(
        "dev account run: {} GETs, {} token POSTs",
        t["get"], t["post_token"]
    );
    let after = reader
        .get_root()
        .await
        .unwrap_or_else(|e| panic!("the root pointer read failed: {}", sync_kind(&e)));
    // Compared without printing either pointer: they describe the account's library.
    assert!(
        after.hash == before.hash && after.generation == before.generation,
        "the root pointer is unchanged"
    );
}
