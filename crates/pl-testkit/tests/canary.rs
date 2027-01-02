// SPDX-License-Identifier: AGPL-3.0-or-later
//! Canary-log test (spec §13.3, §16.3 `canary-logs`; Task F3a). Plants canaries — a fake API key, a document name,
//! typed text, PDF text, a file name in the tablet's store, the SSH password, the protected PDF's password and the
//! pairing code — runs the real app through pairing, a full mirror, every document, a find, an export and a verified
//! SSH backup against the in-process fixture (CA12), and fails if any canary or anything shaped like a token appears
//! in the captured logs, stdout or stderr (as written, percent-decoded, and the names' own tokens in any case), or in
//! `result.json` and the marks file. Run with scripts/app-tests.sh canary.

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::path::Path;
use std::time::Duration;

use mupdf::TextPageFlags;
use pl_format::fixtures::FixtureDoc;
use pl_format::index::Schema;
use pl_format::json::{DocKind, Metadata, Parent};
use pl_format::rm::file::RmFile;
use pl_testkit::cloud::FakeCloud;
use pl_testkit::cloud::app::{
    AppLaunch, AppRoot, AppRun, WRAPPER_ENV, launch, require_app_env, scenario,
};
use pl_testkit::cloud::reference::{ENCRYPTED_PDF_PASSWORD, ReferenceLibrary, SEED_DEVICE, Shape};
use pl_testkit::seed::SeedClient;
use pl_testkit::ssh::{SshFixture, tablet_tree};
use serde_json::{Value, json};

/// Seed of the small library the test seeds.
const SEED: u64 = 31;
const DOC_NAME_CANARY: &str = "Canary Notebook Zq7Wx";
/// The document name's own token, searched in any case: a lowercased, slugged or cut copy of the name keeps it.
const DOC_NAME_TOKEN: &str = "Zq7Wx";
const FILE_NAME_CANARY: &str = "canary-file-Rk3Vb.txt";
/// The tablet file name's own token, searched in any case.
const FILE_NAME_TOKEN: &str = "Rk3Vb";
/// Most directory entries [`holds_file_named`] visits: the backup of the 3-document fixture tree holds a few dozen.
const MAX_WALK: usize = 10_000;
/// The line pl-testkit's app harness writes where it cut a stream or log file at its 64 MiB limit (`cloud/app.rs`'s
/// private `CUT`); `a_log_file_over_the_harness_limit_is_reported_as_cut` fails if the two drift apart.
const CUT_LINE: &str = "[pl-testkit: the rest was cut]";
/// Largest marks file searched (the harness's cap for every other output).
const MAX_MARKS_BYTES: u64 = 64 << 20;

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

/// The small library of [`SEED`] with its first notebook renamed to [`DOC_NAME_CANARY`]: what the test seeds.
fn canary_library() -> ReferenceLibrary {
    let mut lib = ReferenceLibrary::build(Shape::Small, SEED);
    let named = lib.special.notebook;
    let doc = lib
        .docs
        .iter_mut()
        .find(|d| d.id == named)
        .expect("the first notebook");
    let meta = doc
        .files
        .iter_mut()
        .find(|(n, _)| n.ends_with(".metadata"))
        .expect("its metadata");
    let mut value: Value = serde_json::from_slice(&meta.1).expect("metadata JSON");
    value["visibleName"] = json!(DOC_NAME_CANARY);
    meta.1 = serde_json::to_vec_pretty(&value).expect("metadata JSON");
    lib
}

/// The count `wait_mirror` waits for: F2b's `pair` scenario's, which counts what the Files view shows at the root
/// (the app's `countAll`). The trash is never shown there, and `fixtures::place` trashes about 5 % of the generated
/// documents, so expecting every document fails (CI's first `scenario-mem` run waited out 948 of 1004).
fn expect_docs(lib: &ReferenceLibrary) -> u64 {
    let scenarios = lib.scenarios();
    let (_, pair) = scenarios
        .iter()
        .find(|(name, _)| *name == "pair")
        .expect("F2b's pair scenario");
    assert_eq!(pair["steps"][1]["op"], "wait_mirror");
    pair["steps"][1]["expect_docs"]
        .as_u64()
        .expect("a document count")
}

/// Every typed-text paragraph of at least 12 characters in the library, sorted, each once.
fn typed_texts(lib: &ReferenceLibrary) -> Vec<String> {
    let mut all = BTreeSet::new();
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
                    let s = s.trim();
                    if s.chars().count() >= 12 {
                        all.insert(s.to_owned());
                    }
                }
            }
        }
    }
    assert!(
        !all.is_empty(),
        "the small library has typed text (A9: notebook 1)"
    );
    all.into_iter().collect()
}

/// The first document of the library with a text PDF (one that starts with the PDF signature).
fn first_text_pdf(lib: &ReferenceLibrary) -> &FixtureDoc {
    lib.docs
        .iter()
        .find(|d| {
            d.files
                .iter()
                .any(|(n, b)| n.ends_with(".pdf") && b.starts_with(b"%PDF"))
        })
        .expect("a text PDF")
}

/// The first line of page 1 of the first text PDF of the library, extracted with MuPDF.
fn pdf_text(lib: &ReferenceLibrary) -> String {
    let pdf = first_text_pdf(lib)
        .files
        .iter()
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

/// Whether `canary` is non-empty and uses only `[A-Za-z0-9 ,.-]`: characters that no log format here escapes (JSON
/// escapes quotes, backslashes and control characters; Debug formatting escapes those and non-printable ones), so
/// a plain search finds every copy. A canary outside it could hide behind an escape.
fn in_alphabet(canary: &str) -> bool {
    !canary.is_empty()
        && canary
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b" ,.-".contains(&c))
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

/// `line` with every `%XX` decoded (Qt prints a URL's path percent-encoded: `Canary%20Notebook%20Zq7Wx`); the line
/// itself when it holds no `%`.
fn percent_decoded(line: &str) -> Cow<'_, str> {
    if !line.contains('%') {
        return Cow::Borrowed(line);
    }
    let b = line.as_bytes();
    let hex = |i: usize| b.get(i).and_then(|c| char::from(*c).to_digit(16));
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while let Some(&c) = b.get(i) {
        if c == b'%'
            && let (Some(high), Some(low)) = (hex(i + 1), hex(i + 2))
        {
            out.extend(u8::try_from(high * 16 + low).ok());
            i += 3;
            continue;
        }
        out.push(c);
        i += 1;
    }
    Cow::Owned(String::from_utf8_lossy(&out).into_owned())
}

/// Where the lines `matches` picks came from, never the lines themselves: each JSON log event's `target`, `stdout or
/// stderr` for a line that is not a JSON event (a debug build's plain stderr copy of an event is in the log file as
/// JSON too), or a line cut at the capture limit. The task whose log call printed a canary fixes that call (Task
/// F3a Step 3).
fn sources(text: &str, matches: impl Fn(&str) -> bool) -> Vec<String> {
    let mut found = Vec::new();
    let mut lines = text.lines().peekable();
    while let Some(line) = lines.next() {
        if line == CUT_LINE || !matches(line) {
            continue;
        }
        found.push(if lines.peek() == Some(&CUT_LINE) {
            "a line cut at the 64 MiB capture limit".to_owned()
        } else {
            match serde_json::from_str::<Value>(line) {
                Ok(event) => event["target"]
                    .as_str()
                    .unwrap_or("a JSON line without a target")
                    .to_owned(),
                Err(_) => "stdout or stderr".to_owned(),
            }
        });
    }
    found.sort();
    found.dedup();
    found
}

/// What `text` (named `place` in the messages) gives away, one line per kind found with the sources that printed
/// it, never a value: each canary as written or percent-decoded, each token in any case, then token-shaped text.
/// Empty when the text is clean.
fn findings(
    place: &str,
    text: &str,
    canaries: &[(&str, &str)],
    tokens: &[(&str, &str)],
) -> Vec<String> {
    let mut found = Vec::new();
    for (kind, canary) in canaries {
        let from = sources(text, |l| {
            l.contains(canary) || percent_decoded(l).contains(canary)
        });
        if !from.is_empty() {
            found.push(format!("{kind} found in {place}, from {from:?}"));
        }
    }
    for (kind, token) in tokens {
        let token = token.to_ascii_lowercase();
        let from = sources(text, |l| {
            l.to_ascii_lowercase().contains(&token)
                || percent_decoded(l).to_ascii_lowercase().contains(&token)
        });
        if !from.is_empty() {
            found.push(format!("{kind} (any case) found in {place}, from {from:?}"));
        }
    }
    let from = sources(text, |l| {
        jwt_like(l) > 0 || jwt_like(&percent_decoded(l)) > 0
    });
    if !from.is_empty() {
        found.push(format!("token-shaped text found in {place}, from {from:?}"));
    }
    found
}

/// Why the captured `logs` may not hold everything the app logged; empty when they do. A debug build writes every
/// tracing event both to its JSON log file and to stderr, so a `backup-manifest` event seen from both proves the log
/// directory was read and stderr captured; nothing may be cut at the 64 MiB capture limit or rotated toward deletion
/// (the fifth file, `paperline.log.4`, is deleted at the next rotation).
fn capture_problems(logs: &str, logs_dir: &Path) -> Vec<String> {
    let mut problems = Vec::new();
    let seen = sources(logs, |l| l.contains("backup-manifest"));
    if !seen.iter().any(|s| s == "pl_device::ssh") {
        problems.push("no SSH step event from a log file: was the log directory read?".to_owned());
    }
    if !seen.iter().any(|s| s == "stdout or stderr") {
        // Only a Debug build logs to stderr, and it logs at DEBUG; any other build logs at INFO, to the file only.
        let debug_build = logs.lines().any(|l| {
            l.contains("\"DEBUG\"")
                && serde_json::from_str::<Value>(l).is_ok_and(|event| event["level"] == "DEBUG")
        });
        problems.push(if debug_build {
            "no SSH step event on stderr: was stderr captured?".to_owned()
        } else {
            "no SSH step event on stderr and no DEBUG event in the log files: PAPERLINE_APP is not a Debug build, \
             which has no stderr log layer (canary-logs needs the Debug build)"
                .to_owned()
        });
    }
    if logs.lines().any(|l| l == CUT_LINE) {
        problems.push("output was cut at the 64 MiB capture limit".to_owned());
    }
    match std::fs::read_dir(logs_dir) {
        Ok(entries) => {
            for entry in entries {
                if let Err(e) = entry {
                    problems.push(format!(
                        "a log directory entry cannot be read: {:?}",
                        e.kind()
                    ));
                }
            }
        }
        Err(e) => problems.push(format!("the log directory cannot be read: {:?}", e.kind())),
    }
    if !logs_dir.join("paperline.log").is_file() {
        problems.push("no paperline.log where AppRoot looks for it".to_owned());
    }
    // `.4` copies logging.rs's private `FILES = 5`; G116 (E1/F2b) exports it so a new depth cannot skip this check.
    if logs_dir.join("paperline.log.4").exists() {
        problems.push("the log rotated four times: the next rotation deletes lines".to_owned());
    }
    problems
}

/// Whether a regular file named `name` is anywhere below `dir` (`Ok(false)` when `dir` does not exist); an error
/// when a folder cannot be read or more than `limit` entries were visited first.
fn holds_file_named(dir: &Path, name: &str, limit: usize) -> Result<bool, String> {
    let mut pending = vec![dir.to_path_buf()];
    let mut visited = 0;
    while let Some(d) = pending.pop() {
        let entries = match std::fs::read_dir(&d) {
            Ok(entries) => entries,
            Err(e) if d == dir && e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(format!("a backup folder cannot be read: {:?}", e.kind())),
        };
        for entry in entries {
            let entry = entry
                .map_err(|e| format!("a backup folder entry cannot be read: {:?}", e.kind()))?;
            visited += 1;
            if visited > limit {
                return Err(format!(
                    "the backup walk gave up after {limit} entries without finding the planted file"
                ));
            }
            let kind = entry
                .file_type()
                .map_err(|e| format!("a backup entry's type cannot be read: {:?}", e.kind()))?;
            if kind.is_dir() {
                pending.push(entry.path());
            } else if kind.is_file() && entry.file_name() == name {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs the app and a container engine: scripts/app-tests.sh canary"]
async fn no_canary_reaches_the_logs() {
    let app = require_app_env();
    let lib = canary_library();
    let typed = typed_texts(&lib);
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
        json!({"op": "wait_mirror", "expect_docs": expect_docs(&lib), "timeout_s": 300}),
        json!({"op": "open_all", "password": ENCRYPTED_PDF_PASSWORD, "timeout_s": 600}),
        // F2b's scenarios give `open … ready` 300 s too; this is a Debug build under lavapipe on a shared runner.
        json!({"op": "open", "doc": lib.special.pdf_long.0.to_string(), "expect": "ready", "timeout_s": 300}),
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
    // Vacuity: the logs saw the run, from both streams, whole.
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
    let problems = capture_problems(&logs, &root.logs_dir());
    assert!(problems.is_empty(), "{}", problems.join("; "));
    // Vacuity: the planted tablet file went through the app (the verified backup copied it).
    match holds_file_named(&backups, FILE_NAME_CANARY, MAX_WALK) {
        Ok(true) => {}
        Ok(false) => panic!("the backup holds no copy of the planted tablet file"),
        Err(why) => panic!("{why}"),
    }
    // The canaries. Findings name the canary kind and the sources that printed it, never its value.
    let mut canaries: Vec<(&str, &str)> = vec![
        ("fake API key", api_key.as_str()),
        ("document name", DOC_NAME_CANARY),
        ("PDF text", pdf_line.as_str()),
        ("tablet file name", FILE_NAME_CANARY),
        ("SSH password", ssh_password.as_str()),
        ("PDF password", ENCRYPTED_PDF_PASSWORD),
        ("pairing code", code.as_str()),
    ];
    canaries.extend(typed.iter().map(|t| ("typed text", t.as_str())));
    for (kind, canary) in &canaries {
        assert!(
            in_alphabet(canary),
            "the {kind} canary leaves [A-Za-z0-9 ,.-], so an escaped copy could hide it"
        );
    }
    let tokens = [
        ("document name", DOC_NAME_TOKEN),
        ("tablet file name", FILE_NAME_TOKEN),
    ];
    // A passing run writes its marks (launch sets PAPERLINE_PERF_MARKS): a missing file would be searched as empty.
    assert!(run.marks.is_file(), "the run left no marks file to search");
    let marks_len = std::fs::metadata(&run.marks)
        .expect("the marks file's size")
        .len();
    assert!(
        marks_len <= MAX_MARKS_BYTES,
        "the marks file is larger than 64 MiB"
    );
    let marks = String::from_utf8_lossy(&std::fs::read(&run.marks).expect("the marks file reads"))
        .into_owned();
    let result = serde_json::to_string(&run.result).unwrap();
    let mut found = findings("the logs", &logs, &canaries, &tokens);
    found.extend(findings("result.json", &result, &canaries, &tokens));
    found.extend(findings("the marks file", &marks, &canaries, &tokens));
    assert!(found.is_empty(), "{}", found.join("; "));
    assert_eq!(
        fixture.write_attempts(),
        0,
        "no write reached the SSH fixture"
    );
    cloud.stop().await;
}

/// The setup the ignored test seeds, checked on every pull request (no container): the canaries it plants and the
/// count `wait_mirror` waits for.
#[test]
fn the_canary_library_plants_what_the_run_searches_for() {
    let lib = canary_library();
    assert_eq!(lib.docs.len(), 15);
    assert_eq!(
        expect_docs(&lib),
        14,
        "seed 31 trashes one of its 15 documents, and the root view never shows the trash"
    );
    let doc = lib
        .docs
        .iter()
        .find(|d| d.id == lib.special.notebook)
        .unwrap();
    let bytes = &doc
        .files
        .iter()
        .find(|(n, _)| n.ends_with(".metadata"))
        .unwrap()
        .1;
    let meta = Metadata::parse(bytes).unwrap();
    assert!(
        meta.parent() == Parent::Root && !meta.deleted() && meta.kind() != DocKind::Template,
        "the renamed notebook is shown at the root"
    );
    let value: Value = serde_json::from_slice(bytes).unwrap();
    assert_eq!(value["visibleName"], DOC_NAME_CANARY);
    assert!(DOC_NAME_CANARY.contains(DOC_NAME_TOKEN) && FILE_NAME_CANARY.contains(FILE_NAME_TOKEN));
    for canary in [
        DOC_NAME_CANARY,
        FILE_NAME_CANARY,
        ENCRYPTED_PDF_PASSWORD,
        &api_key_canary(),
        "ssh-canary-0123456789abcdef0123456789abcdef",
    ] {
        assert!(in_alphabet(canary), "{canary}");
    }
}

/// The text canaries of the seeded library: every typed paragraph (the heading too, not only the longest one) and
/// the first line of a plain PDF.
#[test]
fn the_text_canaries_are_every_typed_paragraph_and_a_plain_pdfs_first_line() {
    let lib = canary_library();
    assert_eq!(
        typed_texts(&lib),
        ["Synthetic body text.", "Synthetic heading"]
    );
    assert_eq!(pdf_text(&lib), "Paperline placeholder text, page 1");
    assert_ne!(
        Some(first_text_pdf(&lib).id),
        lib.special.encrypted_pdf,
        "the PDF text comes from a plain PDF"
    );
}

#[test]
fn the_canary_alphabet_has_no_character_a_log_format_escapes() {
    assert!(in_alphabet("Paperline placeholder text, page 1"));
    assert!(!in_alphabet(""));
    assert!(!in_alphabet("quote\"d"));
    assert!(!in_alphabet("back\\slash"));
    assert!(!in_alphabet("tab\there"));
    assert!(!in_alphabet("Gr\u{f6}\u{df}e"));
}

#[test]
fn the_jwt_detector_finds_tokens_and_ignores_prose() {
    assert_eq!(jwt_like("x eyJhbGciOiJIUzI1.eyJzdWIiOiIxMjM0.sig y"), 1);
    assert_eq!(jwt_like("eyJ short.eyJ.x and eyJhbGciOiJIUzI1 alone"), 0);
}

fn event(target: &str, message: &str) -> String {
    json!({"timestamp": "t", "level": "INFO", "fields": {"message": message}, "target": target})
        .to_string()
}

#[test]
fn each_planted_canary_is_found_with_its_source_and_never_its_value() {
    let password = format!("ssh-canary-{}", "ab".repeat(16));
    let canaries = [
        ("document name", DOC_NAME_CANARY),
        ("SSH password", password.as_str()),
    ];
    let tokens = [("document name", DOC_NAME_TOKEN)];
    let clean = [
        event("pl_sync::engine", "mirror finished"),
        event("pl_device::ssh", "ssh step"),
        "  INFO pl_device::ssh: ssh step template=\"backup-manifest\"".to_owned(),
        "qt.qpa: 100% of frames, 20%2 is not an escape".to_owned(),
    ]
    .join("\n");
    assert_eq!(
        findings("the logs", &clean, &canaries, &tokens),
        Vec::<String>::new()
    );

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
    let found = findings("the logs", &leaky, &canaries, &tokens);
    assert_eq!(found.len(), 4, "{found:?}");
    assert!(
        found[0].starts_with("document name found in the logs")
            && found[0].contains("pl_logic::logic::library"),
        "{}",
        found[0]
    );
    assert!(
        found[1].starts_with("SSH password") && found[1].contains("stdout or stderr"),
        "{}",
        found[1]
    );
    assert!(
        found[2].starts_with("document name (any case)"),
        "{}",
        found[2]
    );
    assert!(
        found[3].contains("token") && found[3].contains("pl_sync::http"),
        "{}",
        found[3]
    );
    for f in &found {
        assert!(
            !f.contains(DOC_NAME_CANARY) && !f.contains(&password) && !f.contains("eyJ"),
            "a finding repeats what it found"
        );
    }
}

#[test]
fn encoded_and_case_changed_copies_are_found_and_cut_lines_are_labelled() {
    let canaries = [("document name", DOC_NAME_CANARY)];
    let tokens = [("document name", DOC_NAME_TOKEN)];
    // Qt prints a file URL's path percent-encoded.
    let qt = "qt.core: file:///tmp/Canary%20Notebook%20Zq7Wx.pdf not found";
    let found = findings("the logs", qt, &canaries, &tokens);
    assert!(
        found[0].starts_with("document name found") && found[0].contains("stdout or stderr"),
        "{found:?}"
    );
    // A lowercased slug keeps only the token.
    let slug = event("pl_render::export", "wrote canary-notebook-zq7wx.pdf");
    let found = findings("the logs", &slug, &canaries, &tokens);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].starts_with("document name (any case)") && found[0].contains("pl_render::export"),
        "{}",
        found[0]
    );
    // A JSON line cut at the capture limit does not parse: it is named as cut, not as stderr.
    let cut = format!("{{\"target\":\"pl_sync::engine\",\"msg\":\"{DOC_NAME_CANARY}\n{CUT_LINE}\n");
    let found = findings("the logs", &cut, &canaries, &[]);
    assert!(
        found[0].contains("a line cut at the 64 MiB capture limit"),
        "{found:?}"
    );
}

#[test]
fn the_capture_is_whole_only_with_both_streams_no_cut_and_no_deep_rotation() {
    let dir = tempfile::tempdir().unwrap();
    let logs_dir = dir.path().join("logs");
    std::fs::create_dir(&logs_dir).unwrap();
    std::fs::write(logs_dir.join("paperline.log"), b"{}\n").unwrap();
    let file_line = event("pl_device::ssh", "ssh step backup-manifest");
    let stderr_line = "  INFO pl_device::ssh: ssh step template=\"backup-manifest\"";
    let both = format!("{file_line}\n{stderr_line}\n");
    assert_eq!(capture_problems(&both, &logs_dir), Vec::<String>::new());

    let only_stderr = capture_problems(stderr_line, &logs_dir);
    assert!(
        only_stderr.len() == 1 && only_stderr[0].contains("log directory"),
        "{only_stderr:?}"
    );
    // A file with INFO events only: a build without the stderr layer, and the message says so.
    let only_file = capture_problems(&file_line, &logs_dir);
    assert!(
        only_file.len() == 1
            && only_file[0].contains("not a Debug build")
            && only_file[0].contains("no stderr log layer"),
        "{only_file:?}"
    );
    // A Debug build's file (it holds DEBUG events) without the stderr copy: stderr was not captured.
    let debug_line =
        json!({"timestamp": "t", "level": "DEBUG", "fields": {"message": "x"}, "target": "pl_sync::engine"})
            .to_string();
    let uncaptured = capture_problems(&format!("{debug_line}\n{file_line}\n"), &logs_dir);
    assert!(
        uncaptured.len() == 1 && uncaptured[0].contains("was stderr captured?"),
        "{uncaptured:?}"
    );
    // Cut after another line: the line just before the marker is the one the limit cut.
    let cut = capture_problems(&format!("{both}a long line\n{CUT_LINE}\n"), &logs_dir);
    assert!(cut.len() == 1 && cut[0].contains("cut"), "{cut:?}");
    std::fs::write(logs_dir.join("paperline.log.4"), b"{}\n").unwrap();
    let rotated = capture_problems(&both, &logs_dir);
    assert!(
        rotated.len() == 1 && rotated[0].contains("rotated"),
        "{rotated:?}"
    );
    let missing = capture_problems(&both, &dir.path().join("elsewhere"));
    assert!(
        missing.iter().any(|p| p.contains("cannot be read"))
            && missing.iter().any(|p| p.contains("no paperline.log")),
        "{missing:?}"
    );
}

/// The cut check reads the harness's own marker, not only this file's copy of it: a log file one byte over the
/// harness's 64 MiB limit, read through `AppRun::logs`, must be reported as cut, so a reworded `CUT` in
/// `cloud/app.rs` fails here.
#[test]
fn a_log_file_over_the_harness_limit_is_reported_as_cut() {
    let root = AppRoot::new().unwrap();
    let logs_dir = root.logs_dir();
    std::fs::create_dir_all(&logs_dir).unwrap();
    // Sparse: 64 MiB + 1 byte of zeros that take no disk blocks.
    std::fs::File::create(logs_dir.join("paperline.log"))
        .unwrap()
        .set_len((64 << 20) + 1)
        .unwrap();
    let out = root.path().join("out");
    let run = AppRun {
        exit: Some(0),
        result: Value::Null,
        marks: out.join("marks.jsonl"),
        out_dir: out,
        stdout: String::new(),
        stderr: String::new(),
    };
    let problems = capture_problems(&run.logs(&root), &logs_dir);
    assert!(
        problems
            .iter()
            .any(|p| p.contains("cut at the 64 MiB capture limit")),
        "{problems:?}"
    );
}

#[test]
fn the_backup_walk_finds_a_nested_file_skips_a_directory_of_that_name_and_names_its_limit() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(
        holds_file_named(&dir.path().join("none"), FILE_NAME_CANARY, MAX_WALK),
        Ok(false),
        "no backup folder, no copy"
    );
    assert_eq!(
        holds_file_named(dir.path(), FILE_NAME_CANARY, MAX_WALK),
        Ok(false)
    );
    std::fs::create_dir_all(dir.path().join("a").join(FILE_NAME_CANARY)).unwrap();
    assert_eq!(
        holds_file_named(dir.path(), FILE_NAME_CANARY, MAX_WALK),
        Ok(false),
        "a directory is no file"
    );
    let deep = dir.path().join("b/home/root/xochitl");
    std::fs::create_dir_all(&deep).unwrap();
    std::fs::write(deep.join(FILE_NAME_CANARY), b"synthetic").unwrap();
    assert_eq!(
        holds_file_named(dir.path(), FILE_NAME_CANARY, MAX_WALK),
        Ok(true)
    );
    let stopped = holds_file_named(dir.path(), FILE_NAME_CANARY, 1);
    assert!(
        stopped
            .as_ref()
            .is_err_and(|why| why.contains("gave up after 1 entries")),
        "{stopped:?}"
    );
}
