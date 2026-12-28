// SPDX-License-Identifier: AGPL-3.0-or-later
//! End-to-end read-only acceptance against the pinned container (Task F4; M1 exit criterion "Read-only proof").
//! Run with scripts/app-tests.sh acceptance.
//!
//! The app pairs, mirrors the whole small library, opens every document (the protected PDF with its password) and
//! exports one PDF, PNG, SVG and `.rmdoc`. Through all of it (1) the user's `.root.history` stays byte-identical,
//! (2) the app's transport counts have `other == 0`, the two token POSTs and some GETs, and (3) the server's own log,
//! from the moment seeding and code minting ended, shows only GET and POST, POST only to the two token paths, and
//! only Paperline's device id on authenticated requests, and (4) the same log, without parsing request lines, records
//! no blob or root stored after seeding. Every value here is synthetic, so failures print freely.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use pl_format::fixtures::FixtureDoc;
use pl_format::index::Schema;
use pl_format::json::{DocKind, Metadata, Parent};
use pl_testkit::cloud::FakeCloud;
use pl_testkit::cloud::app::{AppLaunch, AppRoot, AppRun, launch, require_app_env, scenario};
use pl_testkit::cloud::reference::{ENCRYPTED_PDF_PASSWORD, ReferenceLibrary, SEED_DEVICE, Shape};
use pl_testkit::cloud::serverlog::{ServerLogLine, parse_server_log, read_only_violations};
use pl_testkit::seed::SeedClient;
use serde_json::{Value, json};

/// Seed of the acceptance library.
const SEED: u64 = 21;
/// Lines of the run's output a failed run prints: the end of the app's stderr, where an ASan or UBSan report is.
const OUTPUT_TAIL: usize = 120;
/// Bytes of one `.root.history` line: a 20-character RFC 3339 time, a space, the root hash in 64 hex digits and a
/// newline (R2 §3.1). Seeding commits one root (pl-testkit `seeding_writes_exactly_one_history_line`).
const ONE_HISTORY_LINE: usize = 20 + 1 + 64 + 1;
/// The app run's backstop. The scenario's own step timeouts end an ordinary hang first; this ends a wedged event loop
/// with a test failure well before the e2e job's 90 minutes run out (a cancelled job prints nothing of the test).
const APP_TIMEOUT: Duration = Duration::from_secs(2400);

fn wrapper() -> Vec<String> {
    std::env::var("PAPERLINE_APP_WRAPPER")
        .unwrap_or_default()
        .split_whitespace()
        .map(str::to_owned)
        .collect()
}

fn split(lines: Vec<ServerLogLine>) -> (Vec<ServerLogLine>, Vec<ServerLogLine>) {
    lines
        .into_iter()
        .partition(|l| matches!(l, ServerLogLine::Request { .. }))
}

/// Whether the library's Files view shows `doc` at the root once it is mirrored: what `wait_mirror` counts and
/// `open_all` walks (pl-logic `library::compute`: not trashed, not in a folder, not a template). The small library
/// has no folders, but `fixtures::place` sends about 5 % of the generated documents to the trash.
fn shown_at_root(doc: &FixtureDoc) -> bool {
    doc.files
        .iter()
        .find(|(name, _)| name.ends_with(".metadata"))
        .and_then(|(_, bytes)| Metadata::parse(bytes).ok())
        .is_some_and(|m| {
            m.parent() == Parent::Root && m.kind() != DocKind::Template && !m.deleted()
        })
}

/// Whether `line` is rmfakecloud's own record of storing a file: `StoreBlob` logs `Write: <blob path>` at Info for
/// every blob and for the root it stores (v0.0.32 `internal/storage/fs/blobstore.go`), whatever the request looked
/// like, so this signal does not depend on parsing request lines.
fn is_storage_write(line: &str) -> bool {
    line.contains("Write: ")
}

/// The first 8 bytes of the first `.<ext>` file (by name) in `dir`. One document's export is written to `dest`
/// itself (PDF, `.rmdoc`) or as `<dest stem>-001.<ext>`, … beside it (PNG, SVG; pl-render export), and its folder
/// must exist: the export never creates one.
fn first_bytes(dir: &Path, ext: &str) -> Vec<u8> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_file() && p.extension().is_some_and(|e| e == ext))
        .collect();
    files.sort();
    let first = files
        .first()
        .unwrap_or_else(|| panic!("no .{ext} file was exported"));
    let mut head = Vec::new();
    std::fs::File::open(first)
        .unwrap()
        .take(8)
        .read_to_end(&mut head)
        .unwrap();
    head
}

/// The acceptance scenario's steps: pair, wait until every document is mirrored, open each (the protected PDF with
/// its password), export one PDF, PNG, SVG and `.rmdoc` (the format names are E15's `ExportController` spellings),
/// quit. Each export gets a folder of its own under `export`, made here, and a destination file in it (see
/// [`first_bytes`]).
fn acceptance_steps(lib: &ReferenceLibrary, export: &Path) -> Vec<Value> {
    let dest = |fmt: &str| {
        let dir = export.join(fmt);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join(format!("acceptance.{fmt}")).display().to_string()
    };
    vec![
        json!({"op": "pair", "kind": "rmfakecloud", "server_env": "PAPERLINE_SCENARIO_SERVER", "code_env": "PAPERLINE_SCENARIO_CODE"}),
        json!({"op": "wait_mirror", "expect_docs": lib.docs.len(), "timeout_s": 300}),
        json!({"op": "open_all", "password": ENCRYPTED_PDF_PASSWORD, "timeout_s": 900}),
        json!({"op": "export", "docs": [lib.special.pdf_long.0.to_string()], "format": "pdf", "dest": dest("pdf"), "dpi": 150, "timeout_s": 300}),
        json!({"op": "export", "docs": [lib.special.notebook.0.to_string()], "format": "png", "dest": dest("png"), "dpi": 150, "timeout_s": 300}),
        json!({"op": "export", "docs": [lib.special.dense_notebook.0.to_string()], "format": "svg", "dest": dest("svg"), "dpi": 150, "timeout_s": 300}),
        json!({"op": "export", "docs": [lib.special.notebook.0.to_string()], "format": "rmdoc", "dest": dest("rmdoc"), "dpi": 150, "timeout_s": 300}),
        json!({"op": "quit"}),
    ]
}

/// What a failed run says: the failed step, its error and the exit status, then the end of the run's logs and
/// output (the app's JSON-lines logs, stdout, stderr). A run that crashed or refused its scenario file writes no
/// `result.json`; its reason is in that tail.
fn failure(run: &AppRun, root: &AppRoot) -> String {
    let logs = run.logs(root);
    let lines: Vec<&str> = logs.lines().collect();
    let tail = lines
        .get(lines.len().saturating_sub(OUTPUT_TAIL)..)
        .unwrap_or_default()
        .join("\n");
    format!(
        "acceptance scenario failed at step {} ({}), exit {:?}; the end of the run's logs and output:\n{tail}",
        run.result["failed_step"], run.result["error"], run.exit
    )
}

/// The acceptance claims every document of the library: mirrored (`expect_docs`), opened (`opened <n>`). That holds
/// only while the seed puts none in the trash, so a change of the fixture generator fails here, in the ordinary
/// suite, and not as a `wait_mirror` timeout in the e2e job (as the reference library's trash did to scenario-mem).
#[test]
fn every_document_of_the_acceptance_library_is_shown_at_the_root() {
    let lib = ReferenceLibrary::build(Shape::Small, SEED);
    let hidden: Vec<String> = lib
        .docs
        .iter()
        .filter(|d| !shown_at_root(d))
        .map(|d| d.id.0.to_string())
        .collect();
    assert!(
        hidden.is_empty(),
        "seed {SEED}: the small library hides {hidden:?} from the root; pick a seed that shows every document"
    );
    assert!(
        lib.special.encrypted_pdf.is_some(),
        "the small library has the protected PDF"
    );
    // The same count from F2b's own rule: what the measurement runs' pair scenario waits for.
    let scenarios = lib.scenarios();
    let pair_expects = scenarios
        .iter()
        .find(|(name, _)| *name == "pair")
        .and_then(|(_, s)| s["steps"].as_array())
        .and_then(|steps| steps.iter().find(|s| s["op"] == "wait_mirror"))
        .and_then(|s| s["expect_docs"].as_u64())
        .expect("the reference scenarios' pair step waits for a document count");
    assert_eq!(
        usize::try_from(pair_expects).ok(),
        Some(lib.docs.len()),
        "the shown count of F2b's pair scenario is every document"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs the app and a container engine: scripts/app-tests.sh acceptance"]
async fn the_app_mirrors_opens_and_exports_and_writes_nothing() {
    let app = require_app_env();
    let lib = ReferenceLibrary::build(Shape::Small, SEED);
    assert!(
        lib.docs.iter().all(shown_at_root),
        "every document is shown at the root (every_document_of_the_acceptance_library_is_shown_at_the_root)"
    );
    let cloud = FakeCloud::start().await.unwrap();
    let user = cloud.add_user("placceptance", true).await.unwrap();
    let seeded_root = SeedClient::pair(&cloud, &user, SEED_DEVICE)
        .await
        .unwrap()
        .upload_library(&lib.docs, Schema::V3)
        .await
        .unwrap();
    let code = cloud.mint_code(&user).await.unwrap();
    let history_before = cloud.root_history(&user);
    // So the byte-identical check below can never compare two empty reads of a file that is not there.
    assert_eq!(
        history_before.len(),
        ONE_HISTORY_LINE,
        "the seed committed one root: .root.history is read from the right file"
    );
    assert!(
        String::from_utf8_lossy(&history_before).contains(&seeded_root.to_hex()),
        ".root.history names the seeded root"
    );
    let log_before = cloud.server_log().await.unwrap();
    // Seeding stored every blob and the root, so the server's own storage record is live before it is relied on.
    let writes_before = log_before.lines().filter(|l| is_storage_write(l)).count();
    assert!(
        writes_before > 0,
        "seeding shows as rmfakecloud `Write: ` lines in the server log (none in its {} lines)",
        log_before.lines().count()
    );
    let (requests_before, auth_before) = split(parse_server_log(&log_before));

    let root = AppRoot::new().unwrap();
    let export = root.path().join("export");
    let steps = acceptance_steps(&lib, &export);
    let env = vec![
        (
            "PAPERLINE_SCENARIO_SERVER".to_owned(),
            cloud.base.to_string(),
        ),
        ("PAPERLINE_SCENARIO_CODE".to_owned(), code),
    ];
    let run = launch(
        &root,
        &AppLaunch {
            app,
            scenario: scenario("acceptance", steps),
            env,
            timeout: APP_TIMEOUT,
            wrapper: wrapper(),
        },
    )
    .await
    .unwrap();
    assert!(run.ok(), "{}", failure(&run, &root));
    // Read by op, so a change of the step order cannot point this at another step.
    let opened = run.result["steps"]
        .as_array()
        .and_then(|steps| steps.iter().find(|s| s["op"] == "open_all"))
        .and_then(|s| s["detail"].as_str())
        .unwrap_or_default()
        .to_owned();
    assert_eq!(
        opened,
        format!("opened {}", lib.docs.len()),
        "every document opened"
    );

    // Exports exist, with the right file signatures.
    assert!(first_bytes(&export.join("pdf"), "pdf").starts_with(b"%PDF"));
    assert!(first_bytes(&export.join("png"), "png").starts_with(b"\x89PNG\r\n\x1a\n"));
    let svg = first_bytes(&export.join("svg"), "svg");
    assert!(svg.starts_with(b"<?xml") || svg.windows(4).any(|w| w == b"<svg"));
    assert!(first_bytes(&export.join("rmdoc"), "rmdoc").starts_with(b"PK\x03\x04"));

    // Read-only, four independent ways.
    assert_eq!(
        cloud.root_history(&user),
        history_before,
        ".root.history is byte-identical"
    );
    let t = &run.result["transport"];
    assert_eq!(
        t["other"], 0,
        "no request other than GET, the token POSTs and the websocket"
    );
    assert!(
        t["post_token"].as_u64().is_some_and(|n| n >= 2),
        "pairing used the device and user token endpoints"
    );
    assert!(t["get"].as_u64().is_some_and(|n| n > 0));
    let device = run.result["device_id"]
        .as_str()
        .filter(|d| !d.is_empty())
        .expect("the app's device id (a test-seams build)");
    let log_after = cloud.server_log().await.unwrap();
    // The raw form of the first request line (container addresses and synthetic paths only), printed so the e2e job
    // log shows gin's layout when the parse below finds no request (v0.0.32 wraps it in a logrus msg field).
    let sample = log_after
        .lines()
        .find(|l| l.contains("[GIN]"))
        .unwrap_or("<no [GIN] line>")
        .to_owned();
    println!("server log sample: {sample}");
    // The raw form of the first auth-middleware line, for the same reason.
    let auth_sample = log_after
        .lines()
        .find(|l| l.contains("[auth-middleware]"))
        .unwrap_or("<no [auth-middleware] line>")
        .to_owned();
    println!("server log auth sample: {auth_sample}");
    // The fourth signal, independent of parsing request lines: rmfakecloud stored no blob and no root while the app
    // ran (the log only grows, so the run's part follows the seeding's writes).
    let new_writes: Vec<&str> = log_after
        .lines()
        .filter(|l| is_storage_write(l))
        .skip(writes_before)
        .collect();
    assert!(
        new_writes.is_empty(),
        "rmfakecloud stored {} file(s) during the app's run, the first: {}",
        new_writes.len(),
        new_writes.first().copied().unwrap_or_default()
    );
    let (requests, auth) = split(parse_server_log(&log_after));
    // A request line the parser cannot read would otherwise drop out unseen (protocol/common.rs requests_between).
    assert_eq!(
        log_after.lines().filter(|l| l.contains("[GIN]")).count(),
        requests.len(),
        "every [GIN] line of the server log parsed (sample: {sample})"
    );
    let mut after: Vec<ServerLogLine> = requests.into_iter().skip(requests_before.len()).collect();
    assert!(
        after.iter().any(|l| matches!(l, ServerLogLine::Request { method, path, .. } if method == "GET" && path.starts_with("/sync/"))),
        "the server saw the mirror (server log sample: {sample})"
    );
    let requests_after = after.len();
    after.extend(auth.into_iter().skip(auth_before.len()));
    // So "only Paperline's device id" can never pass on zero auth lines (a changed or dropped auth-middleware line).
    let app_auth = after
        .iter()
        .filter(|l| matches!(l, ServerLogLine::Auth { device_id } if device_id == device))
        .count();
    assert!(
        app_auth > 0,
        "the server logged the app's authenticated requests (auth-middleware lines parsed; auth sample: {auth_sample})"
    );
    println!(
        "app transport: {} GETs, {} token POSTs, {} websocket upgrades; server log after seeding: {requests_after} \
         requests, {app_auth} authenticated as the app, no storage write ({writes_before} while seeding)",
        t["get"], t["post_token"], t["ws_upgrade"]
    );
    let violations = read_only_violations(&after, device);
    assert!(
        violations.is_empty(),
        "the server's own log contradicts read-only: {violations:#?}"
    );
    cloud.stop().await;
}
