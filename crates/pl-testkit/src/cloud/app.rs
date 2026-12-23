// SPDX-License-Identifier: AGPL-3.0-or-later
//! Launching the real app binary with a scenario (Task F2b): the end-to-end, canary and network-policy tests start
//! Paperline this way. The app gets `--data-root <root>`, so its tokens stay in memory (E1's memory keyring for a
//! `--data-root` core) and its single-instance socket is its own (launches never collide with each other or with
//! the developer's own Paperline); it runs under `dbus-run-session` (a private bus without a Secret Service), with
//! the four XDG directories in the same private root, marks on (`<out>/marks.jsonl`) and its output captured. It
//! never talks to anything the scenario does not name.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;

use super::TestkitError;

/// Path of the `paperline` binary of a `-DPAPERLINE_TEST_SEAMS=ON` build.
pub const APP_ENV: &str = "PAPERLINE_APP";
/// Optional wrapper command, whitespace-separated (scripts/app-tests.sh sets it to scripts/test-gpu.sh).
pub const WRAPPER_ENV: &str = "PAPERLINE_APP_WRAPPER";

/// Most bytes of stdout, of stderr and of each log file kept from one run; the rest is read and dropped (so the app
/// never blocks on a full pipe), and a cut is marked with [`CUT`].
const OUTPUT_CAP: usize = 64 << 20;
/// The line that ends a stream or file cut at its limit.
const CUT: &str = "\n[pl-testkit: the rest was cut]\n";
/// Largest `result.json` read; a larger one reads as no result.
const RESULT_CAP: usize = 16 << 20;
/// `NO_PROXY` for the app, as `scripts/test-gpu.sh` sets it: a proxy configured on the host never sees a request.
const NO_PROXY: &str = "*,0.0.0.0/0,::/0";
/// How long a timed-out run's process group has between SIGTERM and SIGKILL (Xvfb removes its lock and socket), and
/// then the most `launch` waits to reap the leader. [`launch`] and [`AppLaunch::timeout`] state twice this (4 s) as
/// a timed-out launch's tail: change them with it.
const KILL_GRACE: Duration = Duration::from_secs(2);

/// The process group of one launch (the spawned command leads it: `process_group(0)`, so the group id is the
/// leader's pid). Dropping it SIGKILLs the whole group, so a `launch` that is cancelled, unwinds or returns early
/// leaves nothing running; [`disarm`] it once the leader has exited normally and been reaped.
///
/// The kernel does not hand the id to a new group while any process of this one lives, the leader's zombie
/// included, and `launch` signals the group before it reaps the leader. Only after a leader that exited and was
/// reaped on its own, with every member gone too (output held open by a process outside the group), could the id
/// in principle name a new group by then: a recycled pid that made itself a group leader within the timeout.
///
/// [`disarm`]: ProcessGroup::disarm
struct ProcessGroup {
    pgid: Option<libc::pid_t>,
}

impl ProcessGroup {
    /// Sends `signal` to every process of the group; a group that is already gone (`ESRCH`) is fine.
    fn signal(&self, signal: libc::c_int) {
        if let Some(pgid) = self.pgid {
            // SAFETY: killpg only sends a signal: it takes no pointers and touches no memory of this process.
            unsafe { libc::killpg(pgid, signal) };
        }
    }

    /// Stops the drop from signalling the group.
    fn disarm(&mut self) {
        self.pgid = None;
    }
}

impl Drop for ProcessGroup {
    fn drop(&mut self) {
        self.signal(libc::SIGKILL);
    }
}

/// Panics unless PAPERLINE_PROTOCOL=1 and PAPERLINE_APP names an executable: app tests run only through
/// scripts/app-tests.sh.
pub fn require_app_env() -> PathBuf {
    super::require_protocol_env();
    let app = std::env::var_os(APP_ENV)
        .map(PathBuf::from)
        .expect("app test: set PAPERLINE_APP (scripts/app-tests.sh)");
    assert!(app.is_file(), "PAPERLINE_APP is not a file");
    app
}

/// A private root for one app instance's configuration, cache, state and data.
pub struct AppRoot {
    dir: tempfile::TempDir,
}

impl AppRoot {
    /// A new empty root.
    pub fn new() -> std::io::Result<AppRoot> {
        let dir = tempfile::Builder::new().prefix("pl-app-").tempdir()?;
        for sub in ["config", "cache", "state", "data", "out"] {
            std::fs::create_dir(dir.path().join(sub))?;
        }
        Ok(AppRoot { dir })
    }

    /// The root directory.
    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    /// The XDG variables that point the app at this root.
    pub fn env(&self) -> Vec<(String, String)> {
        [
            ("XDG_CONFIG_HOME", "config"),
            ("XDG_CACHE_HOME", "cache"),
            ("XDG_STATE_HOME", "state"),
            ("XDG_DATA_HOME", "data"),
        ]
        .iter()
        .map(|(k, sub)| ((*k).to_owned(), self.path().join(sub).display().to_string()))
        .collect()
    }

    /// Where the app writes its JSON-lines logs (spec §13.3).
    pub fn logs_dir(&self) -> PathBuf {
        self.path().join("state").join("paperline").join("logs")
    }
}

/// How to start the app.
pub struct AppLaunch {
    /// The `paperline` binary ([`require_app_env`]).
    pub app: PathBuf,
    /// The scenario document ([`scenario`]).
    pub scenario: Value,
    /// Extra environment (pairing variables, PAPERLINE_SEAM_SSH_PORT, …), set last so it wins.
    pub env: Vec<(String, String)>,
    /// How long the run may take, output included; then the app's whole process group is killed, and a timed-out
    /// [`launch`] returns up to 4 s later. Keep `timeout` + 4 s, plus what the test spends outside `launch`, below
    /// the suite's nextest termination, slow-timeout × terminate-after ([`launch`] says why).
    pub timeout: Duration,
    /// Command placed before `dbus-run-session` (e.g. `["scripts/test-gpu.sh"]` or a heaptrack line); empty = none.
    pub wrapper: Vec<String>,
}

/// What a run left behind.
pub struct AppRun {
    /// The exit code (`None` when a signal ended the process).
    pub exit: Option<i32>,
    /// `result.json` (Null when the app wrote none).
    pub result: Value,
    /// `<root>/out`, the scenario's output directory.
    pub out_dir: PathBuf,
    /// `<root>/out/marks.jsonl` (`PAPERLINE_PERF_MARKS`); it exists only when the app wrote marks.
    pub marks: PathBuf,
    /// Standard output, up to 64 MiB.
    pub stdout: String,
    /// Standard error, up to 64 MiB.
    pub stderr: String,
}

impl AppRun {
    /// Exit 0 and `"ok": true` in the result.
    pub fn ok(&self) -> bool {
        self.exit == Some(0) && self.result["ok"] == json!(true)
    }

    /// Every log file of the root, then stdout and stderr: what the canary test searches. Each file is read up to
    /// 64 MiB (a longer one ends with the cut line).
    pub fn logs(&self, root: &AppRoot) -> String {
        let mut text = String::new();
        if let Ok(entries) = std::fs::read_dir(root.logs_dir()) {
            let mut paths: Vec<PathBuf> =
                entries.filter_map(|e| e.ok().map(|e| e.path())).collect();
            paths.sort();
            for p in paths {
                if let Some((bytes, longer)) = read_limited(&p, OUTPUT_CAP) {
                    text.push_str(&String::from_utf8_lossy(&bytes));
                    text.push_str(if longer { CUT } else { "\n" });
                }
            }
        }
        text.push_str(&self.stdout);
        text.push('\n');
        text.push_str(&self.stderr);
        text
    }
}

/// A regular file's first `cap` bytes, and whether it is longer; `None` when it cannot be read.
fn read_limited(path: &Path, cap: usize) -> Option<(Vec<u8>, bool)> {
    let file = std::fs::File::open(path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(cap as u64 + 1).read_to_end(&mut bytes).ok()?;
    let longer = bytes.len() > cap;
    bytes.truncate(cap);
    Some((bytes, longer))
}

/// `result.json`, or Null when it is missing, unreadable, longer than `cap` bytes or not JSON.
fn read_result(path: &Path, cap: usize) -> Value {
    match read_limited(path, cap) {
        Some((bytes, false)) => serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        _ => Value::Null,
    }
}

/// Reads `stream` to its end, keeping the first `cap` bytes (then [`CUT`] when there were more) and dropping the
/// rest, so the writer never blocks on a full pipe.
async fn drain(mut stream: impl AsyncRead + Unpin, cap: usize) -> String {
    let mut kept = Vec::new();
    let mut buf = vec![0_u8; 64 << 10];
    let mut cut = false;
    while let Ok(n @ 1..) = stream.read(&mut buf).await {
        let room = cap - kept.len();
        kept.extend_from_slice(buf.get(..n.min(room)).unwrap_or_default());
        cut |= n > room;
    }
    let mut text = String::from_utf8_lossy(&kept).into_owned();
    if cut {
        text.push_str(CUT);
    }
    text
}

/// A scenario document (F2c schema 1).
pub fn scenario(name: &str, steps: Vec<Value>) -> Value {
    json!({"schema": 1, "name": name, "steps": steps})
}

/// Runs the app once with `launch.scenario` in `root`, waits for it and for its output to close and collects the
/// result, marks and output. A previous run's `result.json` and `marks.jsonl` are removed first, so what is
/// collected is this run's.
///
/// The command runs in a process group of its own, which holds the wrapper (xvfb-run and its Xvfb),
/// `dbus-run-session` and its `dbus-daemon`, and the app with everything it starts. At the timeout (then an error
/// [`TestkitError::Timeout`]) the whole group gets SIGTERM, 2 s later SIGKILL, and the leader is reaped within
/// another 2 s: a timed-out `launch` returns up to [`AppLaunch::timeout`] + 4 s after the spawn. A `launch` that is
/// cancelled or unwinds SIGKILLs the group at once. A process that leaves the group (`setsid`) is out of reach. So
/// is the group itself when the test process is killed (nextest's `terminate-after`) or a terminal's Ctrl-C reaches
/// only the test's group. A test killed inside those 4 s leaves a group that got SIGTERM and never SIGKILL, so keep
/// every [`AppLaunch::timeout`] + 4 s, plus what the test spends outside `launch`, below the suite's nextest
/// termination (slow-timeout × terminate-after). For the kill and Ctrl-C cases only, GNU `timeout -k <grace> <secs>`
/// as the first words of [`AppLaunch::wrapper`] is a belt that survives the test process.
pub async fn launch(root: &AppRoot, launch: &AppLaunch) -> Result<AppRun, TestkitError> {
    let scenario_file = root.path().join("scenario.json");
    std::fs::write(
        &scenario_file,
        serde_json::to_vec(&launch.scenario).map_err(|_| TestkitError::Format("scenario"))?,
    )?;
    let out_dir = root.path().join("out");
    let marks = out_dir.join("marks.jsonl");
    for stale in [out_dir.join("result.json"), marks.clone()] {
        match std::fs::remove_file(stale) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
    }
    let mut argv: Vec<String> = launch.wrapper.clone();
    argv.extend([
        "dbus-run-session".to_owned(),
        "--".to_owned(),
        launch.app.display().to_string(),
    ]);
    // E1: a --data-root core keeps tokens in memory and has a per-root single-instance socket (index CA55).
    argv.extend(["--data-root".to_owned(), root.path().display().to_string()]);
    argv.extend([
        "--scenario".to_owned(),
        scenario_file.display().to_string(),
        "--scenario-out".to_owned(),
        out_dir.display().to_string(),
    ]);
    let (program, args) = argv
        .split_first()
        .ok_or(TestkitError::Format("empty command"))?;
    let mut cmd = Command::new(program);
    cmd.args(args)
        .envs(root.env())
        .env("PAPERLINE_PERF_MARKS", &marks)
        .env("NO_PROXY", NO_PROXY)
        .env("no_proxy", NO_PROXY)
        .envs(launch.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .kill_on_drop(true);
    let mut child = cmd.spawn()?;
    // Declared after `child`, so it is dropped first: the group dies before kill_on_drop's reaping of the leader.
    let mut group = ProcessGroup {
        pgid: child.id().and_then(|id| libc::pid_t::try_from(id).ok()),
    };
    let stdout = child.stdout.take().ok_or(TestkitError::Format("stdout"))?;
    let stderr = child.stderr.take().ok_or(TestkitError::Format("stderr"))?;
    // The timeout covers the output too: a process the app leaves behind holding a pipe open is a hang as well.
    let finished = tokio::time::timeout(launch.timeout, async {
        tokio::join!(
            child.wait(),
            drain(stdout, OUTPUT_CAP),
            drain(stderr, OUTPUT_CAP)
        )
    })
    .await;
    let Ok((status, stdout, stderr)) = finished else {
        // The whole group: the wrapper (xvfb-run and its Xvfb), dbus-run-session and its dbus-daemon, the app and
        // whatever it started. SIGTERM lets them clean up; SIGKILL ends the rest; then the leader is reaped.
        group.signal(libc::SIGTERM);
        tokio::time::sleep(KILL_GRACE).await;
        group.signal(libc::SIGKILL);
        let _ = child.start_kill(); // the leader at least, should its pid not have fitted a group id
        if let Ok(Ok(_)) = tokio::time::timeout(KILL_GRACE, child.wait()).await {
            group.disarm();
        }
        return Err(TestkitError::Timeout("app scenario"));
    };
    let status = status?;
    // The leader ended by itself and is reaped: from here on its id may name another group.
    group.disarm();
    let result = read_result(&out_dir.join("result.json"), RESULT_CAP);
    Ok(AppRun {
        exit: status.code(),
        result,
        out_dir,
        marks,
        stdout,
        stderr,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn output_past_the_cap_is_read_dropped_and_marked() {
        assert_eq!(drain(&b"0123456789"[..], 10).await, "0123456789");
        assert_eq!(
            drain(&b"0123456789abc"[..], 10).await,
            format!("0123456789{CUT}")
        );
    }

    #[test]
    fn files_are_read_up_to_their_cap_and_an_oversized_result_is_no_result() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("result.json");
        std::fs::write(&file, br#"{"ok":true}"#).unwrap();
        assert_eq!(
            read_limited(&file, 11),
            Some((br#"{"ok":true}"#.to_vec(), false))
        );
        assert_eq!(read_limited(&file, 4), Some((br#"{"ok"#.to_vec(), true)));
        assert_eq!(read_result(&file, 11), json!({"ok": true}));
        assert_eq!(read_result(&file, 10), Value::Null);
        assert_eq!(read_limited(dir.path(), 11), None, "a directory is no file");
    }
}
