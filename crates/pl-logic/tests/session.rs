// SPDX-License-Identifier: AGPL-3.0-or-later
//! `logic::session::SessionDriver` against a real pl-store catalogue and blob cache, a real MuPDF
//! render pool and a synthetic library (Task E10 Step 3). Every document is synthetic
//! (`pl_format::fixtures`, `pl_testkit::pdf`); nothing reaches a network or a tablet.
use std::cell::Cell;
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossbeam_channel::Receiver;
use pl_format::fixtures::{FixtureDoc, LibraryShape, PageSpec, PayloadKind};
use pl_format::ids::{DocId, Hash};
use pl_format::index::Schema;
use pl_format::json::{Content, Metadata};
use pl_logic::logic::session::{DriverCmd, PoolCmd, SessionDriver, SessionView};
use pl_render::geom::{DocKey, PageKind};
use pl_render::pool::{RenderEvent, RenderPool};
use pl_store::blobs::BlobCache;
use pl_store::catalogue::{
    CatalogueClaim, ContentRows, DocRow, DocState, DocUpsert, FileRow, GenerationChange,
    MetadataRows, RootRow, StoreHandle,
};
use pl_store::paths::{AccountKey, AccountPaths, Paths};
use zeroize::Zeroizing;

/// The second PDF's password.
const PASSWORD: &str = "open-sesame";
/// How long a test waits for the pool before it fails.
const WAIT: Duration = Duration::from_secs(30);
/// An empty ZIP archive (only the end-of-central-directory record): the EPUB file itself.
const EMPTY_ZIP: [u8; 22] = [
    b'P', b'K', 5, 6, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
];

/// A catalogue, blob cache, CPU pool and render pool in a temporary directory.
struct Rig {
    _root: tempfile::TempDir,
    paths: AccountPaths,
    store: Option<StoreHandle>,
    blobs: Arc<BlobCache>,
    cpu: Arc<rayon::ThreadPool>,
    pool: RenderPool,
    events: Receiver<RenderEvent>,
    /// Notebook, notebook, text PDF, encrypted PDF, EPUB (the library's order), then the
    /// 2,400-page notebook when asked for.
    docs: Vec<DocId>,
    keys: u64,
}

impl Rig {
    fn new(with_big: bool) -> Rig {
        let root = tempfile::tempdir().unwrap();
        let paths = Paths::for_tests(root.path())
            .account_dir(&AccountKey::derive("https://sync.example.test", "reader"));
        let store = StoreHandle::open(&paths).unwrap();
        let blobs = BlobCache::open(&paths.blobs).unwrap();
        let pdfs = Cell::new(0_u32);
        let mut docs = pl_format::fixtures::library(
            31,
            &LibraryShape {
                notebooks: 2,
                pdfs: 2,
                epubs: 1,
                folders: 0,
            },
            &|kind, seed, pages| match kind {
                PayloadKind::Pdf => {
                    pdfs.set(pdfs.get() + 1);
                    if pdfs.get() == 2 {
                        pl_testkit::pdf::encrypted_pdf(PASSWORD, seed)
                    } else {
                        pl_testkit::pdf::text_pdf(pages, 612.0, 792.0, seed)
                    }
                }
                PayloadKind::EpubPdf => pl_testkit::pdf::epub_style_pdf(pages, seed),
                PayloadKind::Epub => EMPTY_ZIP.to_vec(),
            },
        );
        if with_big {
            docs.push(pl_format::fixtures::notebook(
                47,
                2400,
                &PageSpec {
                    strokes: 1,
                    points_per_stroke: 4,
                    layers: 1,
                    text: false,
                    template: "P Lines medium",
                },
            ));
        }
        install(&store, &blobs, &docs);
        let (tx, events) = crossbeam_channel::unbounded();
        let cpu = rayon::ThreadPoolBuilder::new()
            .num_threads(2)
            .build()
            .unwrap();
        Rig {
            _root: root,
            paths,
            store: Some(store),
            blobs: Arc::new(blobs),
            cpu: Arc::new(cpu),
            pool: RenderPool::new(2, 0, tx),
            events,
            docs: docs.iter().map(|d| d.id).collect(),
            keys: 0,
        }
    }

    fn store(&self) -> &StoreHandle {
        self.store.as_ref().unwrap()
    }

    fn row(&self, doc: DocId) -> DocRow {
        let snapshot = self.store().snapshot();
        snapshot.docs.iter().find(|d| d.id == doc).unwrap().clone()
    }

    /// A driver for `doc` under a fresh key.
    fn driver(&mut self, doc: DocId) -> (SessionDriver, DocKey) {
        self.keys += 1;
        let key = DocKey(self.keys);
        let driver = SessionDriver::new(
            doc,
            key,
            self.store().clone(),
            Arc::clone(&self.blobs),
            Arc::clone(&self.cpu),
        );
        (driver, key)
    }

    /// Runs `cmds` (and what the answers ask for) until `done` holds for the driver's view; the
    /// payload fetches the driver asked for.
    fn run(
        &self,
        driver: &mut SessionDriver,
        key: DocKey,
        cmds: Vec<DriverCmd>,
        done: impl Fn(&SessionView) -> bool,
    ) -> Vec<Vec<pl_format::ids::PageId>> {
        let deadline = Instant::now() + WAIT;
        let mut fetches = Vec::new();
        let mut queue: VecDeque<DriverCmd> = cmds.into();
        loop {
            while let Some(cmd) = queue.pop_front() {
                match cmd {
                    DriverCmd::Fetch(pages) => fetches.push(pages),
                    DriverCmd::ScanText => queue.extend(driver.scan_text()),
                    DriverCmd::Pool(cmd) => self.execute(key, cmd),
                }
            }
            if done(&driver.view()) {
                return fetches;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            let event = self.events.recv_timeout(left).unwrap_or_else(|_| {
                panic!(
                    "no render event within {WAIT:?}; state {}",
                    driver.view().state
                )
            });
            if key_of(&event) == key {
                queue.extend(driver.on_render(event));
            }
        }
    }

    fn execute(&self, key: DocKey, cmd: PoolCmd) {
        match cmd {
            PoolCmd::Open { path, password } => self.pool.open(key, path, password),
            PoolCmd::Close => self.pool.close(key),
            PoolCmd::Info => self.pool.request_info(key),
            PoolCmd::Search {
                page,
                needle,
                epoch,
            } => self.pool.request_search(key, page, needle, epoch),
        }
    }
}

fn key_of(event: &RenderEvent) -> DocKey {
    match event {
        RenderEvent::Tile { key, .. } => key.doc,
        RenderEvent::Info { doc, .. }
        | RenderEvent::NeedsPassword { doc }
        | RenderEvent::Text { doc, .. }
        | RenderEvent::SearchHits { doc, .. }
        | RenderEvent::Links { doc, .. }
        | RenderEvent::PageError { doc, .. } => *doc,
    }
}

/// Stores the documents' files and indexes and applies them as one generation, as a mirror would
/// (the recipe of pl_bridge's `seams::install_library`).
fn install(store: &StoreHandle, blobs: &BlobCache, docs: &[FixtureDoc]) {
    let mut upserts = Vec::with_capacity(docs.len());
    let mut roots = Vec::with_capacity(docs.len());
    for doc in docs {
        let mut files = Vec::with_capacity(doc.files.len());
        let (mut metadata, mut content, mut size) = (None, None, 0_u64);
        for (name, bytes) in &doc.files {
            let hash = Hash::of(bytes);
            blobs.put_verified(&hash, bytes).unwrap();
            if name.ends_with(".metadata") {
                metadata = Some(MetadataRows::from(&Metadata::parse(bytes).unwrap()));
            } else if name.ends_with(".content") {
                content = Some(ContentRows::from(&Content::parse(bytes).unwrap()));
            }
            size += bytes.len() as u64;
            files.push(FileRow {
                name: name.clone(),
                hash,
                size: bytes.len() as u64,
                cached: true,
            });
        }
        let (index_hash, index_bytes) = pl_format::fixtures::doc_index(doc, Schema::V3);
        blobs.put_index(&index_hash, &index_bytes).unwrap();
        roots.push((
            doc.id,
            index_hash,
            u32::try_from(files.len()).unwrap(),
            size,
        ));
        upserts.push(DocUpsert {
            id: doc.id,
            index_hash,
            files,
            metadata,
            content,
            state: DocState::Ready,
            retry: None,
        });
    }
    let (root_hash, root_bytes) = pl_format::fixtures::root_index(&roots, Schema::V3);
    blobs.put_index(&root_hash, &root_bytes).unwrap();
    store
        .apply_generation(GenerationChange {
            root: RootRow {
                hash: Some(root_hash),
                generation: 1,
                schema: 3,
                fetched_ms: 1,
            },
            upserts,
            removed: vec![],
        })
        .unwrap();
}

#[test]
fn a_notebook_reaches_ready_with_one_descriptor_per_page() {
    let mut rig = Rig::new(false);
    let doc = rig.docs[0];
    let (mut driver, key) = rig.driver(doc);
    let cmds = driver.open();
    let fetches = rig.run(&mut driver, key, cmds, |v| v.state != "loading");
    assert!(fetches.is_empty(), "everything is cached: no payload fetch");
    let view = driver.view();
    assert_eq!(view.state, "ready");
    assert_eq!(view.message, "");
    let pages = rig.row(doc).page_count;
    assert!(pages > 0);
    assert_eq!(driver.descriptors().len(), pages as usize);
    assert_eq!(view.page_count, pages);
    assert_eq!(view.current_page, 0);
    assert!(driver.pdf_info().is_none(), "a notebook has no Info");
    assert!(
        view.layers.iter().any(|l| l.kind == "layer"),
        "the first page's ink layers are listed"
    );
    assert_eq!(view.title, rig.row(doc).name.as_str());
}

#[test]
fn a_pdf_reaches_ready_with_pdf_backed_pages() {
    let mut rig = Rig::new(false);
    let doc = rig.docs[2];
    let (mut driver, key) = rig.driver(doc);
    let cmds = driver.open();
    assert!(
        cmds.iter()
            .any(|c| matches!(c, DriverCmd::Pool(PoolCmd::Open { password: None, .. }))),
        "the PDF is opened in the pool"
    );
    assert!(
        cmds.iter()
            .any(|c| matches!(c, DriverCmd::Pool(PoolCmd::Info)))
    );
    rig.run(&mut driver, key, cmds, |v| v.state == "ready");
    let info = driver
        .pdf_info()
        .expect("the Info is kept for the canvas (CA43)");
    let pages = driver.descriptors();
    assert_eq!(pages.len(), rig.row(doc).page_count as usize);
    assert_eq!(info.pages.len(), pages.len());
    for (i, desc) in pages.iter().enumerate() {
        assert!(
            matches!(desc.geometry.kind, PageKind::PdfBacked { pdf_page, .. } if pdf_page as usize == i),
            "page {i}: {:?}",
            desc.geometry.kind
        );
    }
    let page_info = driver.view().page_info;
    assert!(page_info.contains(&("kind", "pdf".to_owned())));
    assert!(page_info.contains(&("pdfPage", "1".to_owned())));
    assert!(
        driver
            .view()
            .layers
            .iter()
            .any(|l| l.kind == "pdf" && !l.toggleable)
    );
}

#[test]
fn an_encrypted_pdf_asks_for_the_password_and_opens_with_it() {
    let mut rig = Rig::new(false);
    let doc = rig.docs[3];
    let (mut driver, key) = rig.driver(doc);
    let cmds = driver.open();
    rig.run(&mut driver, key, cmds, |v| v.state == "needsPassword");
    assert_eq!(driver.view().message, "", "not rejected yet");
    let cmds = driver.submit_password(Zeroizing::new("not-the-password".to_owned()));
    assert!(cmds.iter().any(|c| matches!(
        c,
        DriverCmd::Pool(PoolCmd::Open {
            password: Some(_),
            ..
        })
    )));
    rig.run(&mut driver, key, cmds, |v| {
        v.state == "needsPassword" && v.message == "passwordRejected"
    });
    let cmds = driver.submit_password(Zeroizing::new(PASSWORD.to_owned()));
    rig.run(&mut driver, key, cmds, |v| v.state == "ready");
    assert_eq!(
        driver.pdf_info().map(|i| i.pages.len()),
        Some(2),
        "the encrypted fixture's two pages"
    );
}

#[test]
fn the_2400_page_document_is_described_off_thread_and_publishes_counts_only() {
    let mut rig = Rig::new(true);
    let doc = rig.docs[5];
    let (mut driver, key) = rig.driver(doc);
    let start = Instant::now();
    let cmds = driver.open();
    rig.run(&mut driver, key, cmds, |v| v.state == "ready");
    println!(
        "open and describe of 2,400 pages: {:?} (informational; the bench owns the number)",
        start.elapsed()
    );
    assert_eq!(driver.descriptors().len(), 2400);
    let view = driver.view();
    assert_eq!(view.page_count, 2400);
    assert!(
        view.page_info.len() <= 9 && view.doc_info.len() <= 14 && view.layers.len() <= 8,
        "the view holds the current page's values, never one entry per page"
    );
    driver.go_to_page(2399);
    assert_eq!(driver.view().current_page, 2399);
    driver.go_to_page(5000);
    assert_eq!(driver.view().current_page, 2399, "clamped to the last page");
}

#[test]
fn find_scans_a_pdf_and_reports_hits() {
    let mut rig = Rig::new(false);
    let doc = rig.docs[2];
    let (mut driver, key) = rig.driver(doc);
    let cmds = driver.open();
    rig.run(&mut driver, key, cmds, |v| v.state == "ready");
    // text_pdf writes pl_testkit::pdf::PLACEHOLDER ("Paperline placeholder text, page") on every page.
    let cmds = driver.find("placeholder", false);
    assert!(
        driver.view().find_scanning.is_some(),
        "scanning until the pool answers"
    );
    rig.run(&mut driver, key, cmds, |v| v.find_scanning.is_none());
    let view = driver.view();
    let pages = driver.descriptors().len() as u32;
    assert_eq!(view.find_count, pages, "one hit per page");
    assert_eq!(view.find_index, Some(1));
    assert!(!view.find_truncated);
    assert_eq!(driver.find_quads().len(), pages as usize, "quads by page");
    assert_eq!(driver.find_next(), Some(1.min(pages - 1)));
    driver.close_find();
    assert_eq!(driver.view().find_count, 0);
    assert!(driver.find_quads().is_empty());
}

/// The catalogue values the server owns (LIB-16: viewing never changes them).
fn server_side(row: &DocRow) -> impl PartialEq + std::fmt::Debug {
    (
        (row.id, row.index_hash, row.parent, row.kind, row.file_type),
        (row.pinned, row.deleted, row.page_count, row.size_bytes),
        (row.created_ms, row.modified_ms, row.tags.clone(), row.state),
        (
            row.name.as_str().to_owned(),
            row.page_tags
                .iter()
                .map(|(p, t)| (*p, t.clone()))
                .collect::<Vec<_>>(),
        ),
    )
}

#[test]
fn nothing_is_written_to_the_store_except_the_local_open_record() {
    let mut rig = Rig::new(false);
    let doc = rig.docs[1];
    let before = rig.row(doc);
    let root = rig.store().root().unwrap();
    let generation = rig.store().snapshot().generation;
    let started_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    let (mut driver, key) = rig.driver(doc);
    let cmds = driver.open();
    rig.run(&mut driver, key, cmds, |v| v.state == "ready");
    let after = rig.row(doc);
    assert_eq!(server_side(&after), server_side(&before));
    assert_eq!(rig.store().root().unwrap(), root, "the root is unchanged");
    assert_eq!(rig.store().snapshot().generation, generation);
    let opened = after
        .last_opened_ms
        .expect("the local open record (LIB-16)");
    assert!(opened >= started_ms, "{opened} >= {started_ms}");
    // This notebook has typed text on every page (fixtures: a "Synthetic heading" and "Synthetic body text.").
    let view = driver.view();
    assert!(view.has_typed_text);
    assert!(
        view.doc_info
            .contains(&("approximateTextLayout", "true".to_owned()))
    );
    assert!(view.layers.iter().any(|l| l.kind == "text" && l.toggleable));
    // Paging, a typed-text find and asking for the view again record nothing more.
    driver.go_to_page(1);
    let cmds = driver.find("synthetic", false);
    rig.run(&mut driver, key, cmds, |v| v.find_scanning.is_none());
    let pages = driver.descriptors().len() as u32;
    assert_eq!(
        driver.view().find_count,
        2 * pages,
        "two typed-text hits per page"
    );
    assert_eq!(driver.find_text_hits().len(), pages as usize);
    assert_eq!(rig.row(doc).last_opened_ms, Some(opened), "recorded once");
}

#[test]
fn dropping_the_driver_releases_the_store() {
    let mut rig = Rig::new(false);
    let doc = rig.docs[0];
    let (mut driver, key) = rig.driver(doc);
    let cmds = driver.open();
    rig.run(&mut driver, key, cmds, |v| v.state == "ready");
    drop(rig.store.take());
    assert!(
        CatalogueClaim::take(&rig.paths).is_err(),
        "the driver still holds the store"
    );
    drop(driver);
    CatalogueClaim::take(&rig.paths)
        .expect("no handle left: an unpair wipe never waits on a session");
}

/// The render pool keeps one epoch per document, which the canvas raises on every page change
/// (`RenderPool::set_epoch`, E11), and drops a search made under an older epoch without an answer.
/// A find's epochs stay above any page epoch, so its searches are answered after page changes.
#[test]
fn a_find_after_page_changes_is_not_dropped_as_stale() {
    let mut rig = Rig::new(false);
    let doc = rig.docs[2];
    let (mut driver, key) = rig.driver(doc);
    let cmds = driver.open();
    rig.run(&mut driver, key, cmds, |v| v.state == "ready");
    // What E11 does on page changes: thousands of them, far more than any test would make.
    for epoch in [1, 2, 500, 1_000_000] {
        rig.pool.set_epoch(key, epoch);
    }
    driver.go_to_page(1);
    let cmds = driver.find("placeholder", false);
    rig.run(&mut driver, key, cmds, |v| v.find_scanning.is_none());
    assert_eq!(
        driver.view().find_count,
        driver.descriptors().len() as u32,
        "every page answered"
    );
}
