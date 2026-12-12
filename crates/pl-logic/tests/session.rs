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
        let mut extra = Vec::new();
        if with_big {
            extra.push(pl_format::fixtures::notebook(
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
        Rig::with(extra)
    }

    /// The library, then `extra` (`docs[5..]`).
    fn with(extra: Vec<FixtureDoc>) -> Rig {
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
        docs.extend(extra);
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
                    DriverCmd::RecordOpen(open) => {
                        // What the shell does: the write, then the driver reads the row again.
                        open.store
                            .record_local_open(open.doc, open.page, open.at_ms)
                            .expect("the local open record");
                        driver.on_open_recorded();
                    }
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

// --- Fix round 1: publication policy, batching and every limit, each with a positive control. ---

/// A `pages`-page PDF document (real PDF bytes; the tests answer its Info and searches themselves).
fn pdf_doc(seed: u64, pages: u32) -> FixtureDoc {
    pl_format::fixtures::pdf_shell(
        seed,
        pl_testkit::pdf::text_pdf(pages, 612.0, 792.0, seed),
        pages,
        &[],
    )
}

/// A notebook of `pages` pages, every page with typed text ("Synthetic heading", "Synthetic body
/// text.") and `layers` layers.
fn text_notebook(seed: u64, pages: u32, layers: u8) -> FixtureDoc {
    pl_format::fixtures::notebook(
        seed,
        pages,
        &PageSpec {
            strokes: 1,
            points_per_stroke: 4,
            layers,
            text: true,
            template: "P Lines medium",
        },
    )
}

/// A `.rm` holding only typed text `text` (one RootText block).
fn text_rm(text: &str) -> Vec<u8> {
    use pl_format::crdt::CrdtId;
    use pl_format::rm::blocks::{
        BlockView, RootText, TextItem, TextStyle, TextValue, encode_block,
    };
    let zero = CrdtId {
        author: 0,
        counter: 0,
    };
    let block = RootText {
        block_id: zero,
        items: vec![TextItem {
            id: CrdtId {
                author: 1,
                counter: 16,
            },
            left: zero,
            right: zero,
            deleted_length: 0,
            value: TextValue::Text(text.to_owned()),
        }],
        styles: vec![TextStyle {
            char_id: zero,
            ts: CrdtId {
                author: 1,
                counter: 1,
            },
            style: 1,
            f2: None,
            f3: None,
        }],
        pos_x: -468.0,
        pos_y: 234.0,
        width: 936.0,
    };
    let mut out = pl_format::rm::file::HEADER.to_vec();
    out.extend(encode_block(&BlockView::RootText(block), 0x07, 1, 1).unwrap());
    out
}

/// A notebook whose pages' `.rm` files are `rms`, in page order.
fn notebook_with_rms(seed: u64, rms: Vec<Vec<u8>>) -> FixtureDoc {
    let mut doc = text_notebook(seed, u32::try_from(rms.len()).unwrap(), 1);
    let mut rms = rms.into_iter();
    for (name, bytes) in &mut doc.files {
        if name.ends_with(".rm") {
            *bytes = rms.next().unwrap();
        }
    }
    doc
}

/// A driver over PDF document `doc`, made ready with a synthetic Info of `pages` US-letter pages
/// (the pool is not used: every answer comes from the test).
fn ready_pdf(rig: &mut Rig, doc: DocId, pages: usize) -> (SessionDriver, DocKey) {
    let (mut driver, key) = rig.driver(doc);
    let _ = driver.open();
    let letter = pl_render::geom::PdfPageBox {
        crop_w_pt: 612.0,
        crop_h_pt: 792.0,
        rotate: 0,
    };
    let cmds = driver.on_render(RenderEvent::Info {
        doc: key,
        info: Ok(pl_render::geom::PdfInfo {
            pages: vec![letter; pages],
        }),
    });
    assert!(cmds.iter().any(|c| matches!(c, DriverCmd::RecordOpen(_))));
    assert_eq!(driver.view().state, "ready");
    (driver, key)
}

/// The PDF pages a driver asked to search, and the find's epoch.
fn searches(cmds: &[DriverCmd]) -> (Vec<u32>, u64) {
    let mut epoch = 0;
    let pages = cmds
        .iter()
        .filter_map(|c| match c {
            DriverCmd::Pool(PoolCmd::Search { page, epoch: e, .. }) => {
                epoch = *e;
                Some(*page)
            }
            _ => None,
        })
        .collect();
    (pages, epoch)
}

/// Answers every search of the find with `quads(page)` quads until it ends.
fn answer_all(
    driver: &mut SessionDriver,
    key: DocKey,
    cmds: Vec<DriverCmd>,
    quads: impl Fn(u32) -> usize,
) {
    let (mut pending, epoch) = searches(&cmds);
    while let Some(page) = pending.pop() {
        let more = driver.on_render(RenderEvent::SearchHits {
            doc: key,
            page,
            quads: vec![pl_render::text::Quad::default(); quads(page)],
            truncated: false,
            epoch,
        });
        pending.extend(searches(&more).0);
    }
    assert_eq!(driver.view().find_scanning, None, "the find ended");
}

fn kept(driver: &SessionDriver) -> usize {
    driver.find_quads().values().map(Vec::len).sum()
}

#[test]
fn hits_near_the_current_page_show_at_once_and_the_rest_when_the_scan_ends() {
    let mut rig = Rig::with(vec![pdf_doc(61, 30)]);
    let doc = rig.docs[5];
    let (mut driver, key) = ready_pdf(&mut rig, doc, 30);
    let cmds = driver.find("x", false);
    let (first, epoch) = searches(&cmds);
    assert_eq!(first, (0..8).collect::<Vec<u32>>(), "eight in flight");
    let hits = |page: u32, n: usize| RenderEvent::SearchHits {
        doc: key,
        page,
        quads: vec![pl_render::text::Quad::default(); n],
        truncated: false,
        epoch,
    };
    let mut pending = Vec::new();
    pending.extend(searches(&driver.on_render(hits(6, 3))).0);
    assert!(
        driver.find_quads().is_empty(),
        "page 6 is not near page 0: not shown until the scan ends"
    );
    pending.extend(searches(&driver.on_render(hits(1, 2))).0);
    let shown = driver.find_quads();
    assert_eq!(shown.len(), 1, "only the near page");
    assert_eq!(shown.get(&1).map(Vec::len), Some(2));
    driver.go_to_page(6);
    let shown = driver.find_quads();
    assert!(
        shown.contains_key(&6) && !shown.contains_key(&1),
        "a page change shows the hits near the new page"
    );
    // The other pages answer with nothing: the scan ends and every hit is shown.
    pending.extend([0, 2, 3, 4, 5, 7]);
    while let Some(page) = pending.pop() {
        pending.extend(searches(&driver.on_render(hits(page, 0))).0);
    }
    assert_eq!(driver.view().find_scanning, None);
    let all = driver.find_quads();
    assert_eq!(
        (all.get(&1).map(Vec::len), all.get(&6).map(Vec::len)),
        (Some(2), Some(3))
    );
    assert_eq!(driver.view().find_count, 5);
}

#[test]
fn the_hits_kept_are_bounded_per_page_and_across_the_document() {
    let mut rig = Rig::with(vec![pdf_doc(62, 30)]);
    let doc = rig.docs[5];
    let (mut driver, key) = ready_pdf(&mut rig, doc, 30);
    // Over both limits: 600 quads on each of 30 pages.
    let cmds = driver.find("x", false);
    answer_all(&mut driver, key, cmds, |_| 600);
    let view = driver.view();
    assert_eq!(view.find_count, 30 * 512, "a page counts at most 512");
    assert!(driver.find_quads().values().all(|q| q.len() <= 512));
    assert_eq!(kept(&driver), 10_000, "the total kept across the document");
    assert!(view.find_truncated);
    // Positive control: exactly 512 on 19 pages (9,728 in all) is kept whole.
    let cmds = driver.find("x", false);
    answer_all(
        &mut driver,
        key,
        cmds,
        |page| if page < 19 { 512 } else { 0 },
    );
    assert_eq!(kept(&driver), 19 * 512);
    assert_eq!(driver.view().find_count, 19 * 512);
    assert!(!driver.view().find_truncated);
}

#[test]
fn the_needle_is_cut_to_1024_characters() {
    let mut rig = Rig::with(vec![pdf_doc(63, 3)]);
    let doc = rig.docs[5];
    let (mut driver, _) = ready_pdf(&mut rig, doc, 3);
    let needle_of = |cmds: &[DriverCmd]| {
        cmds.iter()
            .find_map(|c| match c {
                DriverCmd::Pool(PoolCmd::Search { needle, .. }) => Some(needle.clone()),
                _ => None,
            })
            .unwrap()
    };
    let long = "é".repeat(1500);
    assert_eq!(needle_of(&driver.find(&long, false)).chars().count(), 1024);
    let exact = "é".repeat(1024);
    assert_eq!(needle_of(&driver.find(&exact, false)), exact, "kept whole");
}

#[test]
fn a_typed_text_find_scans_at_most_eight_pages_per_call() {
    let mut rig = Rig::with(vec![text_notebook(64, 20, 1)]);
    let doc = rig.docs[5];
    let (mut driver, key) = rig.driver(doc);
    let cmds = driver.open();
    rig.run(&mut driver, key, cmds, |v| v.state == "ready");
    let mut cmds = driver.find("synthetic", false);
    assert!(matches!(cmds[..], [DriverCmd::ScanText]), "{cmds:?}");
    let mut calls = 0;
    while cmds.iter().any(|c| matches!(c, DriverCmd::ScanText)) {
        let before = driver.view().find_count;
        cmds = driver.scan_text();
        calls += 1;
        let scanned = (driver.view().find_count - before) / 2;
        assert!(scanned <= 8, "call {calls} scanned {scanned} pages");
    }
    assert_eq!(calls, 3, "8 + 8 + 4 pages");
    assert_eq!(driver.view().find_count, 40, "two hits on each of 20 pages");
    assert_eq!(driver.find_text_hits().len(), 20);
}

#[test]
fn the_layers_panel_lists_at_most_64_layers() {
    let mut rig = Rig::with(vec![text_notebook(65, 1, 100), text_notebook(66, 1, 64)]);
    // 100 layers: 64 listed, then a "more" row saying how many are not; 64: all of them, no cue
    // (positive control).
    for (doc, more) in [(rig.docs[5], Some(36)), (rig.docs[6], None)] {
        let (mut driver, key) = rig.driver(doc);
        let cmds = driver.open();
        rig.run(&mut driver, key, cmds, |v| v.state == "ready");
        let view = driver.view();
        let layers = view.layers.iter().filter(|l| l.kind == "layer").count();
        assert_eq!(layers, 64);
        let cue: Vec<(usize, u32, bool)> = view
            .layers
            .iter()
            .enumerate()
            .filter(|(_, l)| l.kind == "more")
            .map(|(i, l)| (i, l.count, l.toggleable))
            .collect();
        match more {
            Some(count) => assert_eq!(cue, vec![(64, count, false)], "right after the 64 layers"),
            None => assert!(cue.is_empty()),
        }
        assert!(
            view.layers
                .iter()
                .all(|l| (l.kind == "more") == (l.count > 0)),
            "only the cue carries a count"
        );
    }
}

/// `rm` with every layer's name (a non-empty TreeNode label) replaced by `label`; the other
/// blocks are copied as they are.
fn relabel(rm: &[u8], label: &str) -> Vec<u8> {
    use pl_format::rm::blocks::{BlockView, encode_block};
    let file = pl_format::rm::file::RmFile::parse(rm).unwrap();
    let mut out = pl_format::rm::file::HEADER.to_vec();
    for block in file.blocks() {
        let h = block.header();
        match block.view() {
            Some(BlockView::TreeNode(node))
                if node.label.as_ref().is_some_and(|l| !l.value.is_empty()) =>
            {
                let mut node = node.clone();
                if let Some(name) = node.label.as_mut() {
                    name.value = label.to_owned();
                }
                let view = BlockView::TreeNode(node);
                out.extend(encode_block(&view, h.kind, h.min_version, h.cur_version).unwrap());
            }
            _ => {
                out.extend_from_slice(&h.len.to_le_bytes());
                out.extend_from_slice(&[0, h.min_version, h.cur_version, h.kind]);
                out.extend_from_slice(block.raw());
            }
        }
    }
    out
}

#[test]
fn layer_names_are_cut_to_256_characters() {
    let named = |seed: u64, label: &str| {
        let base = text_notebook(seed, 1, 2);
        let rm = base
            .files
            .iter()
            .find(|(n, _)| n.ends_with(".rm"))
            .map(|(_, b)| relabel(b, label))
            .unwrap();
        notebook_with_rms(seed, vec![rm])
    };
    let long = "L".repeat(300);
    let exact = "E".repeat(256);
    let mut rig = Rig::with(vec![named(69, &long), named(70, &exact)]);
    for (doc, expected) in [(rig.docs[5], "L".repeat(256)), (rig.docs[6], exact.clone())] {
        let (mut driver, key) = rig.driver(doc);
        let cmds = driver.open();
        rig.run(&mut driver, key, cmds, |v| v.state == "ready");
        let names: Vec<String> = driver
            .view()
            .layers
            .iter()
            .filter(|l| l.kind == "layer")
            .map(|l| l.name.clone())
            .collect();
        // Positive control (the second document): a name of exactly 256 characters is kept whole.
        assert_eq!(names, vec![expected.clone(); 2]);
    }
}

#[test]
fn typed_text_over_the_scan_limits_is_not_searched_and_says_so() {
    let junk = vec![b'#'; (16 << 20) + 1];
    let mut rig = Rig::with(vec![
        // Each limit alone: a .rm of 16 MiB + 1 byte, then 262,145 characters of typed text.
        notebook_with_rms(67, vec![junk]),
        notebook_with_rms(68, vec![text_rm(&"x".repeat(262_145))]),
        // Positive control: 262,144 characters are searched.
        notebook_with_rms(69, vec![text_rm(&format!("{}q", "x".repeat(262_143)))]),
        // Hits per page: 600 found, 512 kept; positive control: 512 kept whole.
        notebook_with_rms(70, vec![text_rm(&"q".repeat(600))]),
        notebook_with_rms(71, vec![text_rm(&"q".repeat(512))]),
    ]);
    let scan = |rig: &mut Rig, doc: DocId| {
        let (mut driver, key) = rig.driver(doc);
        let cmds = driver.open();
        rig.run(&mut driver, key, cmds, |v| v.state == "ready");
        let cmds = driver.find("q", false);
        rig.run(&mut driver, key, cmds, |v| v.find_scanning.is_none());
        let view = driver.view();
        let kept: usize = driver.find_text_hits().values().map(Vec::len).sum();
        (view, kept)
    };
    for (n, what) in [(5, "a .rm of 16 MiB + 1 byte"), (6, "262,145 characters")] {
        let doc = rig.docs[n];
        let (view, _) = scan(&mut rig, doc);
        assert_eq!(view.find_count, 0, "{what} is not searched");
        assert!(view.find_truncated, "{what}: the find says so");
    }
    let doc = rig.docs[7];
    let (view, _) = scan(&mut rig, doc);
    assert_eq!(view.find_count, 1);
    assert!(!view.find_truncated);
    assert!(view.has_typed_text);
    let doc = rig.docs[8];
    let (view, kept) = scan(&mut rig, doc);
    assert_eq!((view.find_count, kept), (512, 512));
    assert!(view.find_truncated, "600 hits on one page: 512 kept");
    let doc = rig.docs[9];
    let (view, kept) = scan(&mut rig, doc);
    assert_eq!((view.find_count, kept), (512, 512));
    assert!(!view.find_truncated, "512 hits: all kept");
}

// --- E14: the current hit's place on its page (the canvas scrolls to it, E13 report concern 1). ---

#[test]
fn the_view_names_the_current_hit_and_its_place_on_its_page() {
    let mut rig = Rig::with(vec![pdf_doc(65, 30)]);
    let doc = rig.docs[5];
    let (mut driver, key) = ready_pdf(&mut rig, doc, 30);
    assert_eq!(driver.view().find_hit, None, "no find, no hit");
    let cmds = driver.find("x", false);
    // Page 1 has three hits, page 6 two, every other page none.
    answer_all(&mut driver, key, cmds, |page| match page {
        1 => 3,
        6 => 2,
        _ => 0,
    });
    let view = driver.view();
    assert_eq!((view.find_count, view.find_index), (5, Some(1)));
    assert_eq!(
        view.find_hit,
        Some((1, 0)),
        "the first hit from the page the find started on"
    );
    let moves = view.find_moves;
    // Each move names the hit's place among its page's quads, so the canvas can show that one.
    let mut seen = Vec::new();
    for _ in 0..5 {
        driver.find_next();
        let v = driver.view();
        seen.push((v.find_index, v.find_hit));
    }
    assert_eq!(
        seen,
        vec![
            (Some(2), Some((1, 1))),
            (Some(3), Some((1, 2))),
            (Some(4), Some((6, 0))),
            (Some(5), Some((6, 1))),
            (Some(1), Some((1, 0))),
        ]
    );
    driver.find_prev();
    assert_eq!(
        driver.view().find_hit,
        Some((6, 1)),
        "before the first: the last"
    );
    assert_eq!(driver.view().find_moves, moves + 6, "every move counts");
    // The ordinal indexes the quads the page published.
    let quads = driver.find_quads();
    assert_eq!(quads.get(&6).map(Vec::len), Some(2));
    driver.close_find();
    let view = driver.view();
    assert_eq!((view.find_hit, view.find_moves), (None, 0));
}

#[test]
fn a_move_to_the_only_hit_counts_as_a_move() {
    let mut rig = Rig::with(vec![pdf_doc(66, 3)]);
    let doc = rig.docs[5];
    let (mut driver, key) = ready_pdf(&mut rig, doc, 3);
    let cmds = driver.find("x", false);
    answer_all(&mut driver, key, cmds, |page| usize::from(page == 2));
    let before = driver.view();
    assert_eq!(before.find_hit, Some((2, 0)));
    driver.find_next();
    let after = driver.view();
    assert_eq!(after.find_hit, Some((2, 0)), "the same hit");
    assert_eq!(
        after.find_moves,
        before.find_moves + 1,
        "but moved to again"
    );
}

#[test]
fn typed_text_hits_are_named_by_their_place_too() {
    let mut rig = Rig::with(vec![text_notebook(67, 3, 1)]);
    let doc = rig.docs[5];
    let (mut driver, key) = rig.driver(doc);
    let cmds = driver.open();
    rig.run(&mut driver, key, cmds, |v| v.state == "ready");
    // Every page holds "Synthetic heading" and "Synthetic body text.": two hits a page.
    let mut cmds = driver.find("synthetic", false);
    while cmds.iter().any(|c| matches!(c, DriverCmd::ScanText)) {
        cmds = driver.scan_text();
    }
    let view = driver.view();
    assert_eq!(view.find_count, 6);
    assert_eq!(view.find_hit, Some((0, 0)));
    driver.find_next();
    assert_eq!(driver.view().find_hit, Some((0, 1)));
    assert_eq!(
        driver.find_text_hits().get(&0).map(Vec::len),
        Some(2),
        "the ordinal indexes the page's typed-text hits"
    );
    driver.find_next();
    assert_eq!(driver.view().find_hit, Some((1, 0)));
}

#[test]
fn a_new_find_moves_the_hit_even_when_its_first_hit_is_the_old_one() {
    // "Pap" then "Paperline": the new query's first hit is where the old one's current hit was. A
    // GUI that only sees the new run's last view must still be told the hit moved (E14 review M2).
    let mut rig = Rig::with(vec![pdf_doc(68, 3)]);
    let doc = rig.docs[5];
    let (mut driver, key) = ready_pdf(&mut rig, doc, 3);
    let cmds = driver.find("pap", false);
    answer_all(&mut driver, key, cmds, |page| usize::from(page == 1));
    let old = driver.view();
    assert_eq!(old.find_hit, Some((1, 0)));
    let cmds = driver.find("paperline", false);
    answer_all(&mut driver, key, cmds, |page| usize::from(page == 1));
    let new = driver.view();
    assert_eq!(new.find_hit, old.find_hit, "the same hit");
    assert_ne!(new.find_moves, old.find_moves, "a new run counts as a move");
    // Also after the find was closed in between.
    driver.close_find();
    let cmds = driver.find("paperline", false);
    answer_all(&mut driver, key, cmds, |page| usize::from(page == 1));
    assert_ne!(driver.view().find_moves, new.find_moves);
    assert_ne!(driver.view().find_moves, 0);
}
