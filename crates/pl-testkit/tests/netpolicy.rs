// SPDX-License-Identifier: AGPL-3.0-or-later
//! Network-policy test (spec §12.3, §16.3 `network-policy`; Task F3b). The real app runs in a fresh network
//! namespace whose only exit is the configured server, beside a LAN with no host on it (scripts/netpolicy/inside.sh).
//! Two runs, each under the same policy:
//! - the pairing launch: pair, mirror, open every document, export, then idle (PAPERLINE_NETPOLICY_SOAK_S, default
//!   600 s);
//! - the already-paired launch (scripts/netpolicy/paired.sh): it starts paired, on the library screen, and idles as long.
//!
//! Every connection attempt or other packet the app sends from its own sockets to anything but the server, a DNS query
//! or an unrequested LAN scan included, is recorded by nftables and fails the test. Not covered: work handed over a
//! filesystem Unix socket to a daemon outside the namespace (systemd-resolved behind glibc's `resolve` NSS module,
//! nscd, system-bus services such as Avahi) happens outside, unseen. CI's container runs none of them, so there name
//! lookups use the namespace's own sockets and are recorded. Run with scripts/app-tests.sh netpolicy.

use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use pl_format::index::Schema;
use pl_testkit::cloud::FakeCloud;
use pl_testkit::cloud::app::{
    AppLaunch, AppRoot, AppRun, WRAPPER_ENV, launch, require_app_env, scenario,
};
use pl_testkit::cloud::reference::{ENCRYPTED_PDF_PASSWORD, ReferenceLibrary, SEED_DEVICE, Shape};
use pl_testkit::seed::SeedClient;
use serde_json::{Value, json};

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

/// The lines inside.sh, paired.sh and the bridge wrote about themselves (never a path or an id), for a failure message.
fn own_messages(stderr: &str) -> String {
    stderr
        .lines()
        .filter(|l| {
            ["netpolicy-inside:", "netpolicy-paired:", "ns-bridge:"]
                .iter()
                .any(|p| l.starts_with(p))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The count `wait_mirror` waits for: F2b's `pair` scenario's, which counts what the Files view shows at the root (the
/// trash is never shown there, and `fixtures::place` trashes about 5 % of the generated documents).
fn expect_docs(lib: &ReferenceLibrary) -> u64 {
    let scenarios = lib.scenarios();
    let (_, pair) = scenarios
        .iter()
        .find(|(name, _)| *name == "pair")
        .expect("F2b's pair scenario");
    assert_eq!(pair["steps"][1]["op"], "wait_mirror");
    pair["steps"][1]["expect_docs"]
        .as_u64()
        .filter(|n| *n > 0)
        .expect("a document count")
}

/// The recorded attempts and the refused-packet counter of one namespace run, as inside.sh wrote them; a file it did
/// not write reads as a line saying so. The listings hold destination addresses, protocols and ports only.
struct Policy {
    seen4: String,
    seen6: String,
    refused: String,
}

impl Policy {
    fn read(dir: &Path) -> Policy {
        let read = |name: &str| {
            std::fs::read_to_string(dir.join(name))
                .unwrap_or_else(|_| format!("(inside.sh wrote no {name})\n"))
        };
        Policy {
            seen4: read("seen4"),
            seen6: read("seen6"),
            refused: read("refused"),
        }
    }

    /// What breaks the policy, one line each: a set that is no nft listing or holds elements, a counter that is no
    /// listing or not 0.
    fn findings(&self) -> Vec<String> {
        let mut found = Vec::new();
        for (name, listed) in [("seen4", &self.seen4), ("seen6", &self.seen6)] {
            if !listed.contains("table inet plnet") {
                found.push(format!("{name} is not an nft listing"));
            } else if listed.contains("elements") {
                found.push(format!("connection attempts outside the policy ({name})"));
            }
        }
        if !self.refused.contains("table inet plnet") {
            found.push("refused is not an nft listing".to_owned());
        } else if !self.refused.contains("packets 0 ") {
            found.push("packets outside the policy (refused)".to_owned());
        }
        found
    }

    /// The three listings, for every failure message of the run.
    fn evidence(&self) -> String {
        format!("{}{}{}", self.seen4, self.seen6, self.refused)
    }
}

/// How long the result's completed `idle` step lasted, in nanoseconds (F2c's `t_begin` and `t_end`); None without one.
fn idle_ns(result: &Value) -> Option<u64> {
    let step = result["steps"]
        .as_array()?
        .iter()
        .find(|s| s["op"] == "idle" && s["ok"] == json!(true))?;
    step["t_end"]
        .as_u64()?
        .checked_sub(step["t_begin"].as_u64()?)
}

/// The outside end of the bridge: every connection on the Unix socket is counted in `connections` and piped to the
/// container.
fn serve_bridge(listener: tokio::net::UnixListener, target: String, connections: Arc<AtomicU32>) {
    tokio::spawn(async move {
        while let Ok((mut inner, _)) = listener.accept().await {
            connections.fetch_add(1, Ordering::Relaxed);
            let target = target.clone();
            tokio::spawn(async move {
                if let Ok(mut outer) = tokio::net::TcpStream::connect(&target).await {
                    let _ = tokio::io::copy_bidirectional(&mut inner, &mut outer).await;
                }
            });
        }
    });
}

/// The namespace and the bridge's outside end, shared by the runs.
struct Netns {
    bridge: PathBuf,
    sock: PathBuf,
    port: u16,
    connections: Arc<AtomicU32>,
}

/// What one run under the policy left: the app's run, the recorded policy, and the connections that crossed the bridge
/// besides inside.sh's readiness probe.
struct Policed {
    run: AppRun,
    policy: Policy,
    app_connections: u32,
}

impl Netns {
    /// Runs `launch_spec` in a fresh namespace under the policy, results in `results`. PAPERLINE_APP_WRAPPER (empty in
    /// CI) goes first, outside the namespace: under scripts/test-gpu.sh the app inside reaches Xvfb by its socket file
    /// (filesystems cross namespaces) and draws on X instead of offscreen.
    async fn run(
        &self,
        root: &AppRoot,
        mut launch_spec: AppLaunch,
        results: &Path,
        label: &str,
    ) -> Policed {
        std::fs::create_dir(results).unwrap();
        let is_root = std::fs::metadata("/proc/self").unwrap().uid() == 0;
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
            self.bridge.display().to_string(),
            self.sock.display().to_string(),
            self.port.to_string(),
            repo()
                .join("scripts/netpolicy/rules.nft.in")
                .display()
                .to_string(),
            results.display().to_string(),
            "--".into(),
        ]);
        launch_spec.wrapper = wrapper;
        let before = self.connections.load(Ordering::Relaxed);
        let launched = launch(root, &launch_spec).await;
        // Read first: every failure message below carries what the namespace recorded.
        let policy = Policy::read(results);
        let run = launched.unwrap_or_else(|e| {
            panic!(
                "{label}: launch failed: {e}\npolicy:\n{}",
                policy.evidence()
            )
        });
        let crossed = self.connections.load(Ordering::Relaxed) - before;
        Policed {
            run,
            policy,
            app_connections: crossed.saturating_sub(1),
        }
    }
}

/// The checks every run passes: the scenario succeeded, its idle step lasted the whole soak, the app reached the server
/// through the bridge, and the policy recorded nothing.
fn check(label: &str, policed: &Policed, soak: u64) {
    let evidence = policed.policy.evidence();
    let run = &policed.run;
    assert!(
        run.ok(),
        "{label}: scenario failed at step {} ({}), exit {:?}\n{}\npolicy:\n{evidence}",
        run.result["failed_step"],
        run.result["error"],
        run.exit,
        own_messages(&run.stderr)
    );
    let idle = idle_ns(&run.result);
    assert!(
        idle.is_some_and(|ns| ns + 1_000_000 >= soak * 1_000_000_000),
        "{label}: the idle step lasted {idle:?} ns, not the {soak} s soak\npolicy:\n{evidence}"
    );
    assert!(
        policed.app_connections >= 1,
        "{label}: the app made no connection through the bridge (besides inside.sh's readiness probe)"
    );
    let found = policed.policy.findings();
    assert!(
        found.is_empty(),
        "{label}: {}\npolicy:\n{evidence}",
        found.join("; ")
    );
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
    let shown = expect_docs(&lib);
    let cloud = FakeCloud::start().await.unwrap();
    let user = cloud.add_user("plnetpolicy", true).await.unwrap();
    SeedClient::pair(&cloud, &user, SEED_DEVICE)
        .await
        .unwrap()
        .upload_library(&lib.docs, Schema::V3)
        .await
        .unwrap();
    let port = cloud.base.port().unwrap();
    let bridge = bridge_binary();
    assert!(
        bridge.is_file(),
        "build the bridge first: cargo build -p pl-testkit --example ns_bridge"
    );

    let work = tempfile::tempdir().unwrap();
    let sock = work.path().join("server.sock");
    let connections = Arc::new(AtomicU32::new(0));
    serve_bridge(
        tokio::net::UnixListener::bind(&sock).unwrap(),
        format!("127.0.0.1:{port}"),
        connections.clone(),
    );
    let netns = Netns {
        bridge,
        sock,
        port,
        connections,
    };
    let pair_steps = || {
        vec![
            json!({"op": "pair", "kind": "rmfakecloud", "server_env": "PAPERLINE_SCENARIO_SERVER", "code_env": "PAPERLINE_SCENARIO_CODE"}),
            json!({"op": "wait_mirror", "expect_docs": shown, "timeout_s": 300}),
        ]
    };
    let env = |code: String| {
        vec![
            (
                "PAPERLINE_SCENARIO_SERVER".to_owned(),
                format!("http://127.0.0.1:{port}/"),
            ),
            ("PAPERLINE_SCENARIO_CODE".to_owned(), code),
            ("QT_QPA_PLATFORM".to_owned(), "offscreen".to_owned()),
        ]
    };

    // 1. The pairing launch.
    let root = AppRoot::new().unwrap();
    let mut steps = pair_steps();
    steps.extend([
        json!({"op": "open_all", "password": ENCRYPTED_PDF_PASSWORD, "timeout_s": 600}),
        // A notebook exported as PDF (without `kind` the protected PDF could come first and wait on its password).
        json!({"op": "export_first", "kind": "notebook", "format": "pdf", "dest": root.path().join("export").display().to_string(), "dpi": 150, "timeout_s": 120}),
        json!({"op": "idle", "seconds": soak}),
        json!({"op": "quit"}),
    ]);
    let spec = AppLaunch {
        app: app.clone(),
        scenario: scenario("netpolicy", steps),
        env: env(cloud.mint_code(&user).await.unwrap()),
        timeout: Duration::from_secs(soak + 1800),
        wrapper: Vec::new(),
    };
    let pairing = netns
        .run(
            &root,
            spec,
            &work.path().join("results-pairing"),
            "pairing launch",
        )
        .await;
    check("pairing launch", &pairing, soak);

    // 2. The already-paired launch: paired.sh pairs a second device (pair and mirror) and relaunches the app, which
    // starts paired on the library screen, waits for its rows and idles.
    let root = AppRoot::new().unwrap();
    let mut pair = pair_steps();
    pair.push(json!({"op": "quit"}));
    let pair_file = root.path().join("pair-scenario.json");
    std::fs::write(
        &pair_file,
        serde_json::to_vec(&scenario("netpolicy-pair", pair)).unwrap(),
    )
    .unwrap();
    let mut paired_env = env(cloud.mint_code(&user).await.unwrap());
    paired_env.push((
        "PAPERLINE_NETPOLICY_APP".to_owned(),
        app.display().to_string(),
    ));
    paired_env.push((
        "PAPERLINE_NETPOLICY_PAIR".to_owned(),
        pair_file.display().to_string(),
    ));
    let spec = AppLaunch {
        app: repo().join("scripts/netpolicy/paired.sh"),
        scenario: scenario(
            "netpolicy-paired",
            vec![
                // Rows come from the mirror the pairing launch left; the transport check below shows it started paired.
                json!({"op": "wait_rows", "min": 1, "timeout_s": 120}),
                json!({"op": "idle", "seconds": soak}),
                json!({"op": "quit"}),
            ],
        ),
        env: paired_env,
        timeout: Duration::from_secs(soak + 1200),
        wrapper: Vec::new(),
    };
    let paired = netns
        .run(
            &root,
            spec,
            &work.path().join("results-paired"),
            "already-paired launch",
        )
        .await;
    let pair_result: Value = std::fs::read(paired.run.out_dir.join("pair/result.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or(Value::Null);
    assert!(
        pair_result["ok"] == json!(true),
        "already-paired launch: its pairing launch failed at step {} ({})\n{}\npolicy:\n{}",
        pair_result["failed_step"],
        pair_result["error"],
        own_messages(&paired.run.stderr),
        paired.policy.evidence()
    );
    check("already-paired launch", &paired, soak);
    // A relaunch whose pairing was lost would show the same rows from the mirror, but its sync engine would make no
    // authorised request: GETs prove it started paired.
    assert!(
        paired.run.result["transport"]["get"]
            .as_u64()
            .is_some_and(|n| n > 0),
        "already-paired launch: the relaunch made no GET, so it did not start paired (transport {})",
        paired.run.result["transport"]
    );
    cloud.stop().await;
}

/// A set listing as nft prints it, for the unit tests below.
fn listing(set: &str, elements: Option<&str>) -> String {
    let elements = elements
        .map(|e| format!("\t\telements = {{ {e} }}\n"))
        .unwrap_or_default();
    format!(
        "table inet plnet {{\n\tset {set} {{\n\t\ttype ipv4_addr . inet_proto . inet_service\n{elements}\t}}\n}}\n"
    )
}

/// A counter listing as nft prints it.
fn counter(packets: u64) -> String {
    format!(
        "table inet plnet {{\n\tcounter refused {{\n\t\tpackets {packets} bytes {}\n\t}}\n}}\n",
        packets * 60
    )
}

fn clean_policy() -> Policy {
    Policy {
        seen4: listing("seen4", None),
        seen6: listing("seen6", None),
        refused: counter(0),
    }
}

#[test]
fn findings_name_every_breach_and_nothing_else() {
    assert_eq!(clean_policy().findings(), Vec::<String>::new());
    let attempt = Policy {
        seen4: listing("seen4", Some("192.0.2.53 . udp . 53")),
        ..clean_policy()
    };
    assert_eq!(
        attempt.findings(),
        ["connection attempts outside the policy (seen4)"]
    );
    let counted = Policy {
        refused: counter(10),
        ..clean_policy()
    };
    assert_eq!(counted.findings(), ["packets outside the policy (refused)"]);
    let missing = Policy::read(Path::new("/nonexistent-netpolicy-results"));
    assert_eq!(
        missing.findings(),
        [
            "seen4 is not an nft listing",
            "seen6 is not an nft listing",
            "refused is not an nft listing"
        ]
    );
    assert!(missing.evidence().contains("(inside.sh wrote no refused)"));
}

#[test]
fn the_idle_step_is_timed_from_the_result() {
    let result = |idle_ok: bool| {
        json!({"schema": 1, "ok": idle_ok, "steps": [
            {"index": 0, "op": "wait_rows", "ok": true, "t_begin": 5, "t_end": 900},
            {"index": 1, "op": "idle", "ok": idle_ok, "t_begin": 1_000, "t_end": 60_000_001_000_u64},
        ]})
    };
    assert_eq!(idle_ns(&result(true)), Some(60_000_000_000));
    assert_eq!(
        idle_ns(&result(false)),
        None,
        "a failed idle step is no soak"
    );
    assert_eq!(
        idle_ns(&json!({"schema": 1, "ok": false})),
        None,
        "no steps"
    );
    assert_eq!(
        idle_ns(&json!({"steps": [{"op": "idle", "ok": true, "t_begin": 9, "t_end": 3}]})),
        None
    );
}
