// SPDX-License-Identifier: AGPL-3.0-or-later
//! Task F2b: AppRoot and launch() against a stand-in "app" (a shell script), so the harness is tested without Qt.

use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use pl_testkit::cloud::TestkitError;
use pl_testkit::cloud::app::{AppLaunch, AppRoot, launch, scenario};
use serde_json::json;

fn fake_app(dir: &std::path::Path, body: &str) -> std::path::PathBuf {
    let path = dir.join("fake-paperline");
    std::fs::write(&path, format!("#!/bin/sh\nset -eu\n{body}\n")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

#[tokio::test]
async fn launch_passes_the_scenario_and_a_private_root_and_collects_the_result() {
    let root = AppRoot::new().unwrap();
    let bin = tempfile::tempdir().unwrap();
    // Arguments: --data-root <root> --scenario <file> --scenario-out <dir>.
    let app = fake_app(
        bin.path(),
        r#"
case "$XDG_STATE_HOME" in */state) ;; *) exit 9 ;; esac
root_dir=${XDG_STATE_HOME%/state}
case "$*" in *"--data-root $root_dir "*) ;; *) exit 9 ;; esac
scenario=$4; out=$6
test -f "$scenario"
grep -q '"name":"probe"' "$scenario"
test -n "${DBUS_SESSION_BUS_ADDRESS:-}"
mkdir -p "$XDG_STATE_HOME/paperline/logs"
echo '{"level":"INFO","msg":"from the log file"}' > "$XDG_STATE_HOME/paperline/logs/paperline.log"
echo '{"t":1,"m":"main","a":0}' > "$PAPERLINE_PERF_MARKS"
echo '{"schema":1,"ok":true,"device_id":"22222222-0000-4000-8000-000000000001"}' > "$out/result.json"
echo "to stdout"; echo "to stderr" >&2
"#,
    );
    let run = launch(
        &root,
        &AppLaunch {
            app,
            scenario: scenario("probe", vec![json!({"op": "quit"})]),
            env: vec![],
            timeout: Duration::from_secs(30),
            wrapper: vec![],
        },
    )
    .await
    .unwrap();
    assert_eq!(run.exit, Some(0));
    assert!(run.ok());
    assert_eq!(
        run.result["device_id"],
        "22222222-0000-4000-8000-000000000001"
    );
    assert!(
        std::fs::read_to_string(&run.marks)
            .unwrap()
            .contains("\"main\"")
    );
    let logs = run.logs(&root);
    assert!(
        logs.contains("from the log file")
            && logs.contains("to stdout")
            && logs.contains("to stderr")
    );
}

#[tokio::test]
async fn a_failed_scenario_is_not_ok_and_a_hung_app_is_killed() {
    let root = AppRoot::new().unwrap();
    let bin = tempfile::tempdir().unwrap();
    let failing = fake_app(
        bin.path(),
        r#"echo '{"schema":1,"ok":false,"failed_step":2,"error":"timeout"}' > "$6/result.json"; exit 3"#,
    );
    let run = launch(
        &root,
        &AppLaunch {
            app: failing,
            scenario: scenario("f", vec![]),
            env: vec![],
            timeout: Duration::from_secs(30),
            wrapper: vec![],
        },
    )
    .await
    .unwrap();
    assert_eq!(run.exit, Some(3));
    assert!(!run.ok());
    let bin2 = tempfile::tempdir().unwrap();
    let started = std::time::Instant::now();
    let err = launch(&root, &hung_launch(bin2.path(), Duration::from_secs(2))).await;
    assert!(
        matches!(err, Err(TestkitError::Timeout(_))),
        "a hung app is a timeout"
    );
    assert!(
        started.elapsed() < Duration::from_secs(20),
        "killed at the timeout"
    );
    assert_group_gone(&root).await;
}

#[tokio::test]
async fn a_cancelled_launch_kills_the_app_group() {
    let root = AppRoot::new().unwrap();
    let bin = tempfile::tempdir().unwrap();
    let hung = hung_launch(bin.path(), Duration::from_secs(60));
    // The caller gives up first (its own timeout, a select, a panic elsewhere): the launch future is dropped.
    let cancelled = tokio::time::timeout(Duration::from_millis(1500), launch(&root, &hung)).await;
    assert!(cancelled.is_err(), "the hung app is still running");
    assert_group_gone(&root).await;
}

/// A stand-in for a hung app: it notes its process group in `<root>/pgid` and leaves a background child behind, as
/// a real app's helpers (and dbus-run-session's dbus-daemon, and Xvfb under the wrapper) would.
fn hung_launch(dir: &std::path::Path, timeout: Duration) -> AppLaunch {
    let app = fake_app(
        dir,
        r#"ps -o pgid= -p $$ > "${XDG_STATE_HOME%/state}/pgid"
sleep 60 &
sleep 60"#,
    );
    AppLaunch {
        app,
        scenario: scenario("h", vec![]),
        env: vec![],
        timeout,
        wrapper: vec![],
    }
}

/// Asserts that no live process is left in the group the hung app noted. The killed processes' new parent reaps them a
/// moment later (until then they show as zombies of the group), so this allows 1 s; a zombie counts as gone, because
/// when the group's leader dies first its children are reparented to PID 1, and the PID 1 of a CI job container
/// (`tail -f /dev/null`) never reaps them (CI run 51288397175: every process left was `Z`).
async fn assert_group_gone(root: &AppRoot) {
    let pgid: i32 = std::fs::read_to_string(root.path().join("pgid"))
        .expect("the hung app noted its process group")
        .trim()
        .parse()
        .unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(1);
    let mut left = group_members(pgid);
    while !left.is_empty() && std::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
        left = group_members(pgid);
    }
    assert!(
        left.is_empty(),
        "processes left in the app's group {pgid}: {left:?}"
    );
}

/// Every live process (other than this test; zombies, state `Z`, left out) whose process group is `pgid`, as
/// `pid comm`, read from `/proc/<pid>/stat`.
fn group_members(pgid: i32) -> Vec<String> {
    let me = std::process::id().to_string();
    let pgid = pgid.to_string();
    let mut members = Vec::new();
    for entry in std::fs::read_dir("/proc").unwrap().flatten() {
        let pid = entry.file_name().to_string_lossy().into_owned();
        if !pid.bytes().all(|b| b.is_ascii_digit()) || pid == me {
            continue;
        }
        // `pid (comm) state ppid pgrp …`; comm may hold spaces and parentheses, so cut at the last `)`.
        let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
            continue; // it ended while being read
        };
        let Some((head, tail)) = stat.rsplit_once(')') else {
            continue;
        };
        let mut fields = tail.split_whitespace();
        let (state, pgrp) = (fields.next(), fields.nth(1));
        if pgrp == Some(pgid.as_str()) && state != Some("Z") {
            let comm = head.split_once('(').map_or("", |(_, comm)| comm);
            members.push(format!("{pid} {comm}"));
        }
    }
    members
}

#[test]
fn the_root_exports_the_four_xdg_directories() {
    let root = AppRoot::new().unwrap();
    let env = root.env();
    for var in [
        "XDG_CONFIG_HOME",
        "XDG_CACHE_HOME",
        "XDG_STATE_HOME",
        "XDG_DATA_HOME",
    ] {
        let (_, v) = env.iter().find(|(k, _)| k == var).unwrap();
        assert!(v.starts_with(&root.path().display().to_string()));
    }
    assert_eq!(
        root.logs_dir(),
        root.path().join("state").join("paperline").join("logs")
    );
}

#[tokio::test]
async fn a_run_reports_only_its_own_result_and_marks_and_gets_its_environment() {
    let root = AppRoot::new().unwrap();
    let bin = tempfile::tempdir().unwrap();
    let first = fake_app(
        bin.path(),
        r#"echo '{"schema":1,"ok":true}' > "$6/result.json"; echo '{"m":"main"}' > "$PAPERLINE_PERF_MARKS""#,
    );
    let launch_first = AppLaunch {
        app: first,
        scenario: scenario("first", vec![]),
        env: vec![],
        timeout: Duration::from_secs(30),
        wrapper: vec![],
    };
    let run = launch(&root, &launch_first).await.unwrap();
    assert!(run.ok() && run.marks.exists());
    // The second app writes neither file; the wrapper goes before dbus-run-session; the host's proxy is bypassed.
    let bin2 = tempfile::tempdir().unwrap();
    let second = fake_app(
        bin2.path(),
        r#"test "$NO_PROXY" = '*,0.0.0.0/0,::/0' && test "$no_proxy" = "$NO_PROXY"
test "$PL_EXTRA" = yes && test "$PL_WRAPPED" = 1"#,
    );
    let launch_second = AppLaunch {
        app: second,
        scenario: scenario("second", vec![]),
        env: vec![("PL_EXTRA".to_owned(), "yes".to_owned())],
        timeout: Duration::from_secs(30),
        wrapper: vec!["env".to_owned(), "PL_WRAPPED=1".to_owned()],
    };
    let run = launch(&root, &launch_second).await.unwrap();
    assert_eq!(run.exit, Some(0), "{}", run.stderr);
    assert_eq!(run.result, serde_json::Value::Null);
    assert!(!run.marks.exists(), "the first run's marks are gone");
}
