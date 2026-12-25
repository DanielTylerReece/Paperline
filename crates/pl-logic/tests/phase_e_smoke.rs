// SPDX-License-Identifier: AGPL-3.0-or-later
//! Phase E end gate: the bridge logic against the pinned rmfakecloud container and the in-process SSH fixture.
//! `#[ignore]`d: runs only with `PAPERLINE_PROTOCOL=1 cargo nextest run -p pl-logic --test phase_e_smoke --run-ignored only`
//! (CI's `phase-e-smoke` job, a privileged Arch Qt container with rootful podman; the build host has no container
//! engine and the bare-runner `protocol` job has no Qt 6.12). `require_protocol_env` panics without
//! PAPERLINE_PROTOCOL=1. Synthetic data only; no other server.
use std::sync::Arc;
use std::time::Duration;

use pl_format::fixtures::{LibraryShape, PayloadKind, library};
use pl_format::index::Schema;
use pl_logic::logic::MemorySettings;
use pl_logic::logic::device::DeviceCore;
use pl_logic::logic::export::{DEFAULT_DPI, ExportPlanner, Format, Request};
use pl_logic::logic::library::{Filter, Query, compute};
use pl_logic::logic::pairing::{choose_server, normalize_code};
use pl_logic::logic::session::SessionDriver;
use pl_sync::engine::{SyncEngine, SyncEvent};
use pl_sync::http::MethodCounts;
use pl_testkit::cloud::FakeCloud;
use pl_testkit::seed::SeedClient;

mod rig;

/// Bytes one root write adds to rmfakecloud's `.root.history`: a 20-character RFC 3339 time, a space, 64 hex and a
/// newline (R2 §3.1; pl-testkit's `seeding_writes_exactly_one_history_line`, pl-sync's protocol `readonly.rs`).
const ONE_ROOT: usize = 86;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "container test: CI's phase-e-smoke job runs it with PAPERLINE_PROTOCOL=1"]
async fn the_app_logic_pairs_mirrors_opens_finds_exports_and_backs_up_without_writing()
-> Result<(), Box<dyn std::error::Error>> {
    pl_testkit::cloud::require_protocol_env();
    // 1. A fresh container with a synthetic library, seeded by the test-only writer (index rule "Test writers").
    let cloud = FakeCloud::start().await.expect("container");
    // pl-testkit's user names are lowercase letters and digits only (`valid_user_name`): no hyphen.
    let user = cloud.add_user("e2euser", true).await.expect("user");
    let seeder = SeedClient::pair(&cloud, &user, uuid::Uuid::from_u128(0xE2E0))
        .await
        .expect("seeder");
    let shape = LibraryShape {
        notebooks: 3,
        pdfs: 2,
        epubs: 1,
        folders: 1,
    };
    let docs = library(81, &shape, &|kind, seed, pages| match kind {
        PayloadKind::Pdf => pl_testkit::pdf::text_pdf(pages, 612.0, 792.0, seed),
        PayloadKind::Epub | PayloadKind::EpubPdf => pl_testkit::pdf::epub_style_pdf(pages, seed),
    });
    seeder
        .upload_library(&docs, Schema::V3)
        .await
        .expect("seed");
    let history_before = cloud.root_history(&user);

    // 2. Pair exactly as PairingController does (E4): choose the server, normalise the code, pair, mirror.
    let choice = choose_server("rmfakecloud", cloud.base.as_str()).expect("server choice");
    let code = normalize_code(&cloud.mint_code(&user).await.expect("code"));
    let app = rig::App::new(&choice); // temp Paths, MemoryStore secrets, the engine config E1 builds
    // pl-sync's test rule: the product engine with a client that ignores the proxy environment.
    let handle =
        SyncEngine::start_without_proxy(&tokio::runtime::Handle::current(), app.engine_config());
    let events = handle.events();
    handle.pair(code);
    let paired = rig::wait_for(&events, Duration::from_secs(60), |e| {
        matches!(e, SyncEvent::Paired(_) | SyncEvent::PairFailed(_))
    });
    let Some(SyncEvent::Paired(account)) = paired else {
        panic!(
            "not paired: {}",
            paired.as_ref().map_or("no answer", rig::event_kind)
        );
    };
    println!("smoke: paired ({})", account.account_id);
    rig::wait_for(&events, Duration::from_secs(120), |e| {
        matches!(e, SyncEvent::MirrorDone(_))
    })
    .expect("mirrored");
    let store = handle.store().expect("store");
    let blobs = handle.blobs().expect("blobs");
    let snapshot = store.snapshot();
    println!("smoke: mirrored {} documents", snapshot.docs.len());
    assert_eq!(snapshot.docs.len(), docs.len(), "every seeded document");

    // 3. Browse as LibraryModel does (E5).
    let all = compute(&snapshot, &Query::default());
    let pdfs = compute(
        &snapshot,
        &Query {
            filter: Filter::Pdf,
            ..Query::default()
        },
    );
    println!(
        "smoke: library rows {}, pdf {}",
        all.rows.len(),
        pdfs.rows.len()
    );
    assert_eq!(pdfs.counts.pdf, 2);

    // 4. Open a notebook, a PDF and the EPUB-style document as DocumentSession does (E10), then 5. find.
    let render = rig::render_pool(app.cpu());
    let shell = rig::Shell {
        sync: &handle,
        events: &events,
        render: &render,
    };
    for (label, doc) in [
        ("notebook", rig::first(&snapshot, "notebook")),
        ("pdf", rig::first(&snapshot, "pdf")),
        ("epub-style", rig::first(&snapshot, "epub")),
    ] {
        let key = render.next_key();
        let mut driver = SessionDriver::new(doc, key, store.clone(), blobs.clone(), render.cpu());
        let view = shell.open(&mut driver, doc, key, Duration::from_secs(60));
        assert_eq!(view.state, "ready", "{label}");
        println!("smoke: opened {label}: ready, {} pages", view.page_count);
        if label == "pdf" {
            let hits = shell.find(
                &mut driver,
                doc,
                key,
                "placeholder",
                Duration::from_secs(30),
            );
            println!("smoke: find \"placeholder\": {hits} hits");
            assert!(hits > 0);
        }
    }

    // 6. Export as ExportController does (E15): PNG pages of a notebook, a PDF, an .rmdoc.
    let planner = ExportPlanner::new(
        store.clone(),
        blobs.clone(),
        pl_render::vector::FontSet::default(),
    );
    let out = tempfile::tempdir().expect("out");
    let notebook = rig::first(&snapshot, "notebook");
    shell.fetch_whole(&planner, notebook, Duration::from_secs(60));
    let req = Request {
        docs: vec![notebook],
        format: Format::Png,
        pages: None,
        dest: out.path().join("nb.png"),
        dpi: DEFAULT_DPI,
        keep_password: false,
        replace: None,
    };
    let job = planner
        .job(notebook, &req, req.dest.clone(), None, None, &|_| None)
        .expect("png job");
    let pngs = pl_render::export::export(
        &job,
        &pl_render::pens::PenRegistry::builtin(),
        &|_, _| {},
        &std::sync::atomic::AtomicBool::new(false),
    )
    .expect("png");
    let rmdoc = out.path().join("nb.rmdoc");
    pl_render::export::export_rmdoc(
        &planner.rmdoc_files(notebook).expect("rmdoc files"),
        &rmdoc,
        None,
    )
    .expect("rmdoc");
    println!("smoke: exported png {} files, rmdoc 1 file", pngs.len());
    assert!(!pngs.is_empty() && rmdoc.is_file());

    // 7. Back up the tablet as DeviceController does (E9), against the in-process SSH server.
    let tree = out.path().join("tablet");
    pl_testkit::ssh::tablet_tree(&tree, 3, 81)?;
    let ssh = pl_testkit::ssh::SshFixture::start(&tree, "synthetic-root-pass").await;
    let device = DeviceCore::new(rig::device_env(
        &ssh,
        Arc::new(MemorySettings::new()),
        out.path().join("backups"),
    ));
    let receipt = rig::backup_once(
        &device,
        &ssh,
        "synthetic-root-pass",
        Duration::from_secs(120),
    );
    println!(
        "smoke: backup {} ({} files), tablet writes {}",
        receipt.state,
        receipt.files,
        ssh.write_attempts()
    );
    assert_eq!(receipt.state, "verified");
    assert_eq!(ssh.write_attempts(), 0);

    // 8. Read-only proof (spec §18.2 M1): only GETs, the two token POSTs and websocket upgrades left the
    // transport (`MethodCounts.other` counts anything else and is structurally 0), and the root history did not move.
    let counts = handle.transport_counts();
    println!("smoke: server writes {}", counts.other);
    assert_read_only(&history_before, &cloud.root_history(&user), &counts);
    handle.shutdown();
    cloud.stop().await;
    Ok(())
}

/// The read-only proof's checks, apart from the container run so the tests below can show what they refuse. Neither
/// half may pass vacuously (as pl-sync's protocol `readonly.rs` guards its own): the history compared is the seeded
/// one, and the counts are the live transport's (pairing POSTs a token, mirroring GETs).
fn assert_read_only(before: &[u8], after: &[u8], counts: &MethodCounts) {
    assert_eq!(before.len(), ONE_ROOT, "the seed wrote exactly one root");
    assert!(
        counts.get > 0 && counts.post_token >= 1,
        "the counts are the live transport's"
    );
    assert_eq!(
        counts.other, 0,
        "a request other than a read left the transport"
    );
    assert_eq!(after, before, "the root history moved");
}

/// `n` lines of `.root.history`: one line per root write.
fn history(n: usize) -> Vec<u8> {
    vec![b'h'; ONE_ROOT * n]
}

/// The transport counts of a run that paired (a token POST) and mirrored (GETs).
fn live() -> MethodCounts {
    MethodCounts {
        get: 40,
        post_token: 2,
        ws_upgrade: 1,
        other: 0,
    }
}

#[test]
fn the_read_only_proof_accepts_a_live_run_that_wrote_nothing() {
    assert_read_only(&history(1), &history(1), &live());
}

#[test]
#[should_panic(expected = "the seed wrote exactly one root")]
fn the_read_only_proof_refuses_an_empty_history() {
    assert_read_only(&[], &[], &live());
}

#[test]
#[should_panic(expected = "the counts are the live transport's")]
fn the_read_only_proof_refuses_counts_that_are_not_the_live_transports() {
    assert_read_only(&history(1), &history(1), &MethodCounts::default());
}

#[test]
#[should_panic(expected = "the root history moved")]
fn the_read_only_proof_refuses_a_moved_root_history() {
    assert_read_only(&history(1), &history(2), &live());
}

#[test]
#[should_panic(expected = "a request other than a read")]
fn the_read_only_proof_refuses_a_counted_write() {
    let counts = MethodCounts { other: 1, ..live() };
    assert_read_only(&history(1), &history(1), &counts);
}
