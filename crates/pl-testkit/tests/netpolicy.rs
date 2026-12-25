// SPDX-License-Identifier: AGPL-3.0-or-later
//! Network-policy test (spec §12.3, §16.3 `network-policy`; Task F3b). The real app runs in a fresh network
//! namespace whose only exit is the configured server; it pairs, mirrors, opens every document, exports, then sits
//! idle (PAPERLINE_NETPOLICY_SOAK_S, default 600 s). Any other connection attempt, DNS query or packet is recorded
//! by nftables and fails the test. Run with scripts/app-tests.sh netpolicy.

use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use pl_format::index::Schema;
use pl_testkit::cloud::FakeCloud;
use pl_testkit::cloud::app::{AppLaunch, AppRoot, WRAPPER_ENV, launch, require_app_env, scenario};
use pl_testkit::cloud::reference::{ENCRYPTED_PDF_PASSWORD, ReferenceLibrary, SEED_DEVICE, Shape};
use pl_testkit::seed::SeedClient;
use serde_json::json;

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The bridge binary: `cargo build -p pl-testkit --example ns_bridge` puts it under the target directory
/// (scripts/app-tests.sh exports CARGO_TARGET_DIR; a relative one is the repository's).
fn bridge_binary() -> PathBuf {
    let target =
        std::env::var_os("CARGO_TARGET_DIR").map_or_else(|| repo().join("target"), PathBuf::from);
    let target = if target.is_relative() {
        repo().join(target)
    } else {
        target
    };
    target.join("debug/examples/ns_bridge")
}

/// The lines inside.sh and the bridge wrote about themselves (never a path or an id), for a failure message.
fn own_messages(stderr: &str) -> String {
    stderr
        .lines()
        .filter(|l| l.starts_with("netpolicy-inside:") || l.starts_with("ns-bridge:"))
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs the app, a container engine and network namespaces: scripts/app-tests.sh netpolicy"]
async fn the_app_talks_only_to_the_configured_server() {
    let app = require_app_env();
    let soak: u64 = std::env::var("PAPERLINE_NETPOLICY_SOAK_S")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(600);
    let lib = ReferenceLibrary::build(Shape::Small, 41);
    // What the library shows at the root once mirrored (wait_mirror's count: the trash is never shown), as the
    // library's own pairing scenario expects it.
    let shown = lib.scenarios()[0].1["steps"][1]["expect_docs"].clone();
    assert!(
        shown.as_u64().is_some_and(|n| n > 0),
        "the pairing scenario names a document count"
    );
    let cloud = FakeCloud::start().await.unwrap();
    let user = cloud.add_user("plnetpolicy", true).await.unwrap();
    SeedClient::pair(&cloud, &user, SEED_DEVICE)
        .await
        .unwrap()
        .upload_library(&lib.docs, Schema::V3)
        .await
        .unwrap();
    let code = cloud.mint_code(&user).await.unwrap();
    let port = cloud.base.port().unwrap();

    // Outside end of the bridge: Unix socket -> the container.
    let work = tempfile::tempdir().unwrap();
    let sock = work.path().join("server.sock");
    let listener = tokio::net::UnixListener::bind(&sock).unwrap();
    let connections = Arc::new(AtomicU32::new(0));
    let counted = connections.clone();
    let target = format!("127.0.0.1:{port}");
    tokio::spawn(async move {
        while let Ok((mut inner, _)) = listener.accept().await {
            counted.fetch_add(1, Ordering::Relaxed);
            let target = target.clone();
            tokio::spawn(async move {
                if let Ok(mut outer) = tokio::net::TcpStream::connect(&target).await {
                    let _ = tokio::io::copy_bidirectional(&mut inner, &mut outer).await;
                }
            });
        }
    });

    let root = AppRoot::new().unwrap();
    let steps = vec![
        json!({"op": "pair", "kind": "rmfakecloud", "server_env": "PAPERLINE_SCENARIO_SERVER", "code_env": "PAPERLINE_SCENARIO_CODE"}),
        json!({"op": "wait_mirror", "expect_docs": shown, "timeout_s": 300}),
        json!({"op": "open_all", "password": ENCRYPTED_PDF_PASSWORD, "timeout_s": 600}),
        // A notebook exported as PDF (without `kind` the protected PDF could come first and wait on its password).
        json!({"op": "export_first", "kind": "notebook", "format": "pdf", "dest": root.path().join("export").display().to_string(), "dpi": 150, "timeout_s": 120}),
        json!({"op": "idle", "seconds": soak}),
        json!({"op": "quit"}),
    ];
    let bridge = bridge_binary();
    assert!(
        bridge.is_file(),
        "build the bridge first: cargo build -p pl-testkit --example ns_bridge"
    );
    let results = work.path().join("results");
    std::fs::create_dir(&results).unwrap();
    let is_root = std::fs::metadata("/proc/self").unwrap().uid() == 0;
    // PAPERLINE_APP_WRAPPER (empty in CI) goes first, outside the namespace: under scripts/test-gpu.sh the app inside
    // reaches Xvfb by its socket file (filesystems cross namespaces) and draws on X instead of offscreen.
    let mut wrapper: Vec<String> = std::env::var(WRAPPER_ENV)
        .unwrap_or_default()
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    wrapper.push("unshare".into());
    if !is_root {
        wrapper.extend(["--user".into(), "--map-root-user".into()]);
    }
    wrapper.push("--net".into());
    wrapper.push(
        repo()
            .join("scripts/netpolicy/inside.sh")
            .display()
            .to_string(),
    );
    wrapper.extend([
        bridge.display().to_string(),
        sock.display().to_string(),
        port.to_string(),
        repo()
            .join("scripts/netpolicy/rules.nft.in")
            .display()
            .to_string(),
        results.display().to_string(),
        "--".into(),
    ]);
    let env = vec![
        (
            "PAPERLINE_SCENARIO_SERVER".to_owned(),
            format!("http://127.0.0.1:{port}/"),
        ),
        ("PAPERLINE_SCENARIO_CODE".to_owned(), code),
        ("QT_QPA_PLATFORM".to_owned(), "offscreen".to_owned()),
    ];
    let run = launch(
        &root,
        &AppLaunch {
            app,
            scenario: scenario("netpolicy", steps),
            env,
            timeout: Duration::from_secs(soak + 1800),
            wrapper,
        },
    )
    .await
    .unwrap();
    assert!(
        run.ok(),
        "netpolicy scenario failed at step {} ({}), exit {:?}\n{}",
        run.result["failed_step"],
        run.result["error"],
        run.exit,
        own_messages(&run.stderr)
    );
    assert!(
        connections.load(Ordering::Relaxed) >= 2,
        "the app reached the server through the bridge (vacuity)"
    );
    for set in ["seen4", "seen6"] {
        let listed = std::fs::read_to_string(results.join(set))
            .unwrap_or_else(|_| panic!("inside.sh wrote no {set}"));
        assert!(
            listed.contains("table inet plnet"),
            "{set} is not an nft listing:\n{listed}"
        );
        assert!(
            !listed.contains("elements"),
            "connection attempts outside the policy ({set}):\n{listed}"
        );
    }
    let refused = std::fs::read_to_string(results.join("refused"))
        .expect("inside.sh wrote no refused counter");
    assert!(
        refused.contains("packets 0 "),
        "packets outside the policy: {refused}"
    );
    cloud.stop().await;
}
