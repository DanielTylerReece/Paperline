// SPDX-License-Identifier: AGPL-3.0-or-later
//! Canary-log test (spec §13.3, §16.3 `canary-logs`; Task F3a). Plants canaries — a fake API key, a document name,
//! typed text, PDF text, a file name in the tablet's store, the SSH password and the pairing code — runs the real
//! app through pairing, a full mirror, every document, a find, an export and a verified SSH backup against the
//! in-process fixture (CA12), and fails if any canary or anything shaped like a token appears in the captured
//! logs, stdout or stderr. Run with scripts/app-tests.sh canary.

use std::path::Path;
use std::time::Duration;

use mupdf::TextPageFlags;
use pl_format::index::Schema;
use pl_format::rm::file::RmFile;
use pl_testkit::cloud::FakeCloud;
use pl_testkit::cloud::app::{AppLaunch, AppRoot, WRAPPER_ENV, launch, require_app_env, scenario};
use pl_testkit::cloud::reference::{ReferenceLibrary, SEED_DEVICE, Shape};
use pl_testkit::seed::SeedClient;
use pl_testkit::ssh::{SshFixture, tablet_tree};
use serde_json::{Value, json};

const DOC_NAME_CANARY: &str = "Canary Notebook Zq7Wx";
const FILE_NAME_CANARY: &str = "canary-file-Rk3Vb.txt";
/// Most directory entries [`holds_file_named`] visits: the backup of the 3-document fixture tree holds a few dozen.
const MAX_WALK: usize = 10_000;

fn wrapper() -> Vec<String> {
    std::env::var(WRAPPER_ENV)
        .unwrap_or_default()
        .split_whitespace()
        .map(str::to_owned)
        .collect()
}

/// The fake API key: "sk-or-v1-" and 64 hex digits, built at runtime so the source holds no key-shaped literal
/// (gitleaks in the pre-commit hook; `.gitleaksignore` is refused).
fn api_key_canary() -> String {
    format!("sk-or-v1-{}1", "0".repeat(63))
}

/// The longest typed-text paragraph (≥ 12 characters) in the library.
fn typed_text(lib: &ReferenceLibrary) -> String {
    let mut best = String::new();
    for doc in &lib.docs {
        for (name, bytes) in &doc.files {
            if !name.ends_with(".rm") {
                continue;
            }
            let Ok(file) = RmFile::parse(bytes) else {
                continue;
            };
            let Ok(scene) = file.scene() else { continue };
            if let Some(text) = scene.text() {
                for p in &text.paragraphs {
                    let s: String = p.runs.iter().map(|r| r.text()).collect();
                    if s.trim().len() > best.len() {
                        best = s.trim().to_owned();
                    }
                }
            }
        }
    }
    assert!(
        best.len() >= 12,
        "the small library has typed text (A9: notebook 1)"
    );
    best
}

/// The first line of page 1 of the first text PDF of the library, extracted with MuPDF.
fn pdf_text(lib: &ReferenceLibrary) -> String {
    let pdf = lib
        .docs
        .iter()
        .flat_map(|d| d.files.iter())
        .find(|(n, b)| n.ends_with(".pdf") && b.starts_with(b"%PDF"))
        .map(|(_, b)| b.clone())
        .expect("a text PDF");
    // mupdf-rs at the pin (80e7792b): `Document::from_bytes` is deprecated for `from_copied_bytes`, and there is no
    // `Page::to_text`, so the text comes from the page's structured-text page.
    let doc = mupdf::Document::from_copied_bytes(&pdf, "application/pdf").expect("PDF opens");
    let text = doc
        .load_page(0)
        .and_then(|p| p.to_text_page(TextPageFlags::empty()))
        .and_then(|t| t.to_text())
        .expect("page text");
    text.lines()
        .map(str::trim)
        .find(|l| l.len() >= 12)
        .expect("a line of placeholder text")
        .to_owned()
}

/// How many strings are shaped like a JWT: "eyJ" + ≥ 8 base64url chars + "." + ≥ 8 + ".".
fn jwt_like(text: &str) -> usize {
    let b = text.as_bytes();
    let url = |c: u8| c.is_ascii_alphanumeric() || c == b'-' || c == b'_';
    let mut hits = 0;
    let mut i = 0;
    while let Some(off) = text.get(i..).and_then(|t| t.find("eyJ")) {
        let start = i + off;
        let mut j = start;
        let mut ok = true;
        for _ in 0..2 {
            let seg = j;
            while j < b.len() && url(b[j]) {
                j += 1;
            }
            if j - seg < 8 || j >= b.len() || b[j] != b'.' {
                ok = false;
                break;
            }
            j += 1;
        }
        hits += usize::from(ok);
        i = start + 3;
    }
    hits
}

/// Where the lines `matches` picks came from, never the lines themselves: each JSON log event's `target`, or
/// `stdout or stderr` for a line that is not a JSON event (a debug build's plain stderr copy of an event is in the
/// log file as JSON too). The task whose log call printed a canary fixes that call (Task F3a Step 3).
fn sources(logs: &str, matches: impl Fn(&str) -> bool) -> Vec<String> {
    let mut found: Vec<String> = logs
        .lines()
        .filter(|l| matches(l))
        .map(|l| match serde_json::from_str::<Value>(l) {
            Ok(event) => event["target"]
                .as_str()
                .unwrap_or("a JSON line without a target")
                .to_owned(),
            Err(_) => "stdout or stderr".to_owned(),
        })
        .collect();
    found.sort();
    found.dedup();
    found
}

/// What `logs` gives away: one line per canary kind found (with the log targets that printed it), then one for
/// token-shaped text. Never a canary's value. Empty when the logs are clean.
fn findings(logs: &str, canaries: &[(&str, &str)]) -> Vec<String> {
    let mut found = Vec::new();
    for (kind, canary) in canaries {
        if logs.contains(canary) {
            let from = sources(logs, |l| l.contains(canary));
            found.push(format!("{kind} found in the logs, from {from:?}"));
        }
    }
    let tokens = jwt_like(logs);
    if tokens > 0 {
        let from = sources(logs, |l| jwt_like(l) > 0);
        found.push(format!(
            "{tokens} token-shaped strings in the logs, from {from:?}"
        ));
    }
    found
}

/// Whether a regular file named `name` is anywhere below `dir`; at most [`MAX_WALK`] entries are visited.
fn holds_file_named(dir: &Path, name: &str) -> bool {
    let mut pending = vec![dir.to_path_buf()];
    let mut visited = 0;
    while let Some(d) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else {
            continue;
        };
        for entry in entries.flatten() {
            visited += 1;
            if visited > MAX_WALK {
                return false;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                pending.push(entry.path());
            } else if kind.is_file() && entry.file_name() == name {
                return true;
            }
        }
    }
    false
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs the app and a container engine: scripts/app-tests.sh canary"]
async fn no_canary_reaches_the_logs() {
    let app = require_app_env();
    let mut lib = ReferenceLibrary::build(Shape::Small, 31);
    let named = lib.special.notebook;
    let doc = lib.docs.iter_mut().find(|d| d.id == named).unwrap();
    let meta = doc
        .files
        .iter_mut()
        .find(|(n, _)| n.ends_with(".metadata"))
        .unwrap();
    let mut value: Value = serde_json::from_slice(&meta.1).unwrap();
    value["visibleName"] = json!(DOC_NAME_CANARY);
    meta.1 = serde_json::to_vec_pretty(&value).unwrap();
    let typed = typed_text(&lib);
    let pdf_line = pdf_text(&lib);
    let api_key = api_key_canary();

    let cloud = FakeCloud::start().await.unwrap();
    let user = cloud.add_user("plcanary", true).await.unwrap();
    SeedClient::pair(&cloud, &user, SEED_DEVICE)
        .await
        .unwrap()
        .upload_library(&lib.docs, Schema::V3)
        .await
        .unwrap();
    let code = cloud.mint_code(&user).await.unwrap();

    let tree = tempfile::tempdir().unwrap();
    tablet_tree(tree.path(), 3, 81).unwrap();
    let store = tree
        .path()
        .join("home/root/.local/share/remarkable/xochitl");
    std::fs::create_dir_all(&store).unwrap();
    std::fs::write(store.join(FILE_NAME_CANARY), b"synthetic").unwrap();
    let ssh_password = format!("ssh-canary-{}", uuid::Uuid::new_v4().simple());
    let fixture = SshFixture::start(tree.path(), &ssh_password).await;

    // One run. E1's logging reads no RUST_LOG (DEBUG in debug builds): the CI canary runs a Debug build, whose DEBUG
    // level is the most verbose the product has.
    let root = AppRoot::new().unwrap();
    let backups = root.path().join("backups");
    let steps = vec![
        json!({"op": "pair", "kind": "rmfakecloud", "server_env": "PAPERLINE_SCENARIO_SERVER", "code_env": "PAPERLINE_SCENARIO_CODE"}),
        json!({"op": "wait_mirror", "expect_docs": lib.docs.len(), "timeout_s": 300}),
        json!({"op": "open_all", "password": pl_testkit::cloud::reference::ENCRYPTED_PDF_PASSWORD, "timeout_s": 600}),
        json!({"op": "open", "doc": lib.special.pdf_long.0.to_string(), "expect": "ready"}),
        json!({"op": "find", "text": pdf_line, "page_only": false, "timeout_s": 60}),
        json!({"op": "close"}),
        // A notebook exported as PDF: without `kind` the first row could be the protected PDF, whose export waits on
        // `passwordNeeded` (CA35) until the step times out.
        json!({"op": "export_first", "kind": "notebook", "format": "pdf", "dest": root.path().join("export").display().to_string(), "dpi": 150, "timeout_s": 120}),
        json!({"op": "tablet_backup", "address": fixture.addr().ip().to_string(), "password_env": "PL_CANARY_SSH_PASSWORD", "dest": backups.display().to_string(), "timeout_s": 300}),
        json!({"op": "quit"}),
    ];
    let env = vec![
        (
            "PAPERLINE_SCENARIO_SERVER".to_owned(),
            cloud.base.to_string(),
        ),
        ("PAPERLINE_SCENARIO_CODE".to_owned(), code.clone()),
        (
            "PAPERLINE_SEAM_SSH_PORT".to_owned(),
            fixture.addr().port().to_string(),
        ),
        ("PL_CANARY_SSH_PASSWORD".to_owned(), ssh_password.clone()),
        ("OPENROUTER_API_KEY".to_owned(), api_key.clone()),
        ("ANTHROPIC_API_KEY".to_owned(), api_key.clone()),
        ("OPENAI_API_KEY".to_owned(), api_key.clone()),
    ];
    let run = launch(
        &root,
        &AppLaunch {
            app,
            scenario: scenario("canary", steps),
            env,
            timeout: Duration::from_secs(1800),
            wrapper: wrapper(),
        },
    )
    .await
    .unwrap();
    assert!(
        run.ok(),
        "canary scenario failed at step {} ({})",
        run.result["failed_step"],
        run.result["error"]
    );
    let logs = run.logs(&root);
    // Vacuity: the logs saw the run.
    assert!(
        logs.lines().count() >= 20,
        "too few log lines: is logging on?"
    );
    assert!(
        logs.contains("transport counts at shutdown"),
        "the shutdown event is missing"
    );
    assert!(
        logs.contains("backup-manifest"),
        "the SSH step left no template name in the logs"
    );
    // Vacuity: the planted tablet file went through the app (the verified backup copied it).
    assert!(
        holds_file_named(&backups, FILE_NAME_CANARY),
        "the backup holds no copy of the planted tablet file"
    );
    // The canaries. Findings name the canary kind and the log targets that printed it, never its value.
    let found = findings(
        &logs,
        &[
            ("fake API key", api_key.as_str()),
            ("document name", DOC_NAME_CANARY),
            ("typed text", typed.as_str()),
            ("PDF text", pdf_line.as_str()),
            ("tablet file name", FILE_NAME_CANARY),
            ("SSH password", ssh_password.as_str()),
            ("pairing code", code.as_str()),
        ],
    );
    assert!(found.is_empty(), "{}", found.join("; "));
    assert_eq!(
        fixture.write_attempts(),
        0,
        "no write reached the SSH fixture"
    );
    cloud.stop().await;
}

#[test]
fn the_jwt_detector_finds_tokens_and_ignores_prose() {
    assert_eq!(jwt_like("x eyJhbGciOiJIUzI1.eyJzdWIiOiIxMjM0.sig y"), 1);
    assert_eq!(jwt_like("eyJ short.eyJ.x and eyJhbGciOiJIUzI1 alone"), 0);
}

#[test]
fn each_planted_canary_is_found_with_its_source_and_never_its_value() {
    let password = format!("ssh-canary-{}", "ab".repeat(16));
    let canaries = [
        ("document name", DOC_NAME_CANARY),
        ("SSH password", password.as_str()),
    ];
    let event = |target: &str, message: &str| {
        json!({"timestamp": "t", "level": "INFO", "fields": {"message": message}, "target": target})
            .to_string()
    };
    let clean = [
        event("pl_sync::engine", "mirror finished"),
        event("pl_device::ssh", "ssh step"),
        "  INFO pl_device::ssh: ssh step template=\"backup-manifest\"".to_owned(),
    ]
    .join("\n");
    assert_eq!(findings(&clean, &canaries), Vec::<String>::new());

    let leaky = [
        clean.clone(),
        event(
            "pl_logic::logic::library",
            &format!("renamed {DOC_NAME_CANARY}"),
        ),
        format!("  DEBUG pl_device::ssh: login with {password}"),
        event(
            "pl_sync::http",
            "bearer eyJhbGciOiJIUzI1.eyJzdWIiOiIxMjM0.sig",
        ),
    ]
    .join("\n");
    let found = findings(&leaky, &canaries);
    assert_eq!(found.len(), 3, "{found:?}");
    assert!(
        found[0].starts_with("document name") && found[0].contains("pl_logic::logic::library"),
        "{}",
        found[0]
    );
    assert!(
        found[1].starts_with("SSH password") && found[1].contains("stdout or stderr"),
        "{}",
        found[1]
    );
    assert!(
        found[2].contains("token") && found[2].contains("pl_sync::http"),
        "{}",
        found[2]
    );
    for f in &found {
        assert!(
            !f.contains(DOC_NAME_CANARY) && !f.contains(&password) && !f.contains("eyJ"),
            "a finding repeats what it found"
        );
    }
}

#[test]
fn the_backup_walk_finds_a_nested_file_and_skips_a_directory_of_that_name() {
    let dir = tempfile::tempdir().unwrap();
    assert!(!holds_file_named(dir.path(), FILE_NAME_CANARY));
    std::fs::create_dir_all(dir.path().join("a").join(FILE_NAME_CANARY)).unwrap();
    assert!(
        !holds_file_named(dir.path(), FILE_NAME_CANARY),
        "a directory is no file"
    );
    let deep = dir.path().join("b/home/root/xochitl");
    std::fs::create_dir_all(&deep).unwrap();
    std::fs::write(deep.join(FILE_NAME_CANARY), b"synthetic").unwrap();
    assert!(holds_file_named(dir.path(), FILE_NAME_CANARY));
}
