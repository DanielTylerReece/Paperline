// SPDX-License-Identifier: AGPL-3.0-or-later
//! The synthetic cached library the integration tests share (Task E10's rig, moved here by Task
//! E15): a pl-store catalogue and blob cache in a temporary directory holding documents from
//! `pl_format::fixtures` with PDFs from `pl_testkit::pdf`, installed as a mirror would. Every
//! document is synthetic; nothing reaches a network or a tablet.
//!
//! `tests/session.rs` builds E10's library with [`library`] and [`install`]; `tests/export.rs`
//! uses [`Rig`]. Each test binary uses part of this module.
#![allow(
    dead_code,
    reason = "each integration-test binary uses part of the shared rig"
)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use pl_format::fixtures::{FixtureDoc, LibraryShape, PageSpec, PayloadKind};
use pl_format::ids::{DocId, Hash};
use pl_format::index::Schema;
use pl_format::json::{Content, Metadata};
use pl_render::geom::{DocKey, PdfInfo};
use pl_render::pool::{RenderEvent, RenderPool};
use pl_store::blobs::BlobCache;
use pl_store::catalogue::{
    ContentRows, DocState, DocUpsert, FileRow, GenerationChange, MetadataRows, RootRow, StoreHandle,
};
use pl_store::paths::{AccountKey, AccountPaths, Paths};
use zeroize::Zeroizing;

/// The password of the library's encrypted PDF.
pub const PASSWORD: &str = "open-sesame";
/// An empty ZIP archive (only the end-of-central-directory record): the EPUB file itself.
pub const EMPTY_ZIP: [u8; 22] = [
    b'P', b'K', 5, 6, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
];
/// How long a test waits for the render pool before it fails.
pub const WAIT: Duration = Duration::from_secs(30);

/// The account directory of a test catalogue under `root`.
pub fn account(root: &Path) -> AccountPaths {
    Paths::for_tests(root).account_dir(&AccountKey::derive("https://sync.example.test", "reader"))
}

/// Starts and drops one render pool on the calling thread. `RenderPool::new` prepares MuPDF's
/// lazily built global state once per process (G15), the AES tables included, and every thread
/// that starts a pool waits for that preparation; so the AES that this thread then uses
/// (`pl_testkit::pdf::encrypted_pdf`, an encrypted open) comes after it. Without it two test
/// threads that build the library at once both build the AES tables, and ThreadSanitizer reports
/// them in the nightly `tsan` job (G47).
pub fn prepare_mupdf() {
    drop(RenderPool::new(1, 0, crossbeam_channel::bounded(1).0));
}

/// E10's synthetic library: two notebooks, two PDFs (the second encrypted with [`PASSWORD`]) and
/// one EPUB with its generated PDF, in that order. Prepares MuPDF first ([`prepare_mupdf`]).
pub fn library(seed: u64) -> Vec<FixtureDoc> {
    prepare_mupdf();
    let pdfs = std::cell::Cell::new(0_u32);
    pl_format::fixtures::library(
        seed,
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
    )
}

/// The document a render event is about.
pub fn key_of(event: &RenderEvent) -> DocKey {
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
/// (the recipe of pl_bridge's `seams::install_library`). The files of the documents in `uncached`
/// are listed in the catalogue but not stored: they are not downloaded.
pub fn install(store: &StoreHandle, blobs: &BlobCache, docs: &[FixtureDoc], uncached: &[DocId]) {
    let mut upserts = Vec::with_capacity(docs.len());
    let mut roots = Vec::with_capacity(docs.len());
    for doc in docs {
        let cache = !uncached.contains(&doc.id);
        let mut files = Vec::with_capacity(doc.files.len());
        let (mut metadata, mut content, mut size) = (None, None, 0_u64);
        for (name, bytes) in &doc.files {
            let hash = Hash::of(bytes);
            if cache {
                blobs.put_verified(&hash, bytes).unwrap();
            }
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
                cached: cache,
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
            state: if cache {
                DocState::Ready
            } else {
                DocState::MetadataOnly
            },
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

/// A notebook of `pages` pages, every page with typed text ("Synthetic heading", "Synthetic body
/// text.") and `layers` layers.
pub fn text_notebook(seed: u64, pages: u32, layers: u8) -> FixtureDoc {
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
pub fn text_rm(text: &str) -> Vec<u8> {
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
pub fn notebook_with_rms(seed: u64, rms: Vec<Vec<u8>>) -> FixtureDoc {
    let mut doc = text_notebook(seed, u32::try_from(rms.len()).unwrap(), 1);
    let mut rms = rms.into_iter();
    for (name, bytes) in &mut doc.files {
        if name.ends_with(".rm") {
            *bytes = rms.next().unwrap();
        }
    }
    doc
}

/// A synthetic cached library for the export tests (Task E15).
pub struct Rig {
    _root: tempfile::TempDir,
    /// The catalogue.
    pub store: StoreHandle,
    /// The blob cache.
    pub blobs: Arc<BlobCache>,
    /// An empty directory to export into.
    pub out: PathBuf,
    /// A 3-page notebook with ink on every page.
    pub notebook: DocId,
    /// A 2-page notebook with typed text on every page.
    pub typed_notebook: DocId,
    /// A 2-page PDF encrypted with [`PASSWORD`].
    pub encrypted_pdf: DocId,
    /// A 2-page notebook whose files are listed but not downloaded.
    pub uncached: DocId,
    /// A 2,400-page notebook (index "Scale").
    pub long_notebook: DocId,
    /// A notebook whose first page places an image asset (`fixtures::library`'s first notebook).
    pub image_notebook: DocId,
    /// The documents given to [`Rig::with`], in order.
    pub extra: Vec<DocId>,
}

impl Rig {
    /// The library for `seed`.
    pub fn new(seed: u64) -> Rig {
        Rig::with(seed, Vec::new())
    }

    /// The library for `seed`, then `extra` (all downloaded; their seeds must not be `seed` to
    /// `seed + 5`, which the library's own documents use: one document id twice is refused).
    /// Prepares MuPDF first ([`prepare_mupdf`]).
    pub fn with(seed: u64, extra: Vec<FixtureDoc>) -> Rig {
        prepare_mupdf();
        let root = tempfile::tempdir().unwrap();
        let paths = account(root.path());
        let store = StoreHandle::open(&paths).unwrap();
        let blobs = BlobCache::open(&paths.blobs).unwrap();
        let spec = |text| PageSpec {
            strokes: 3,
            points_per_stroke: 12,
            layers: 1,
            text,
            template: "P Lines medium",
        };
        let notebook = pl_format::fixtures::notebook(seed, 3, &spec(false));
        let typed = pl_format::fixtures::notebook(seed + 1, 2, &spec(true));
        let encrypted = pl_format::fixtures::pdf_shell(
            seed + 2,
            pl_testkit::pdf::encrypted_pdf(PASSWORD, seed),
            2,
            &[],
        );
        let uncached = pl_format::fixtures::notebook(seed + 3, 2, &spec(false));
        let long = pl_format::fixtures::notebook(
            seed + 4,
            2400,
            &PageSpec {
                strokes: 1,
                points_per_stroke: 4,
                layers: 1,
                text: false,
                template: "P Lines medium",
            },
        );
        let images = pl_format::fixtures::library(
            seed + 5,
            &LibraryShape {
                notebooks: 1,
                pdfs: 0,
                epubs: 0,
                folders: 0,
            },
            &|_, _, _| Vec::new(),
        );
        let ids = [
            notebook.id,
            typed.id,
            encrypted.id,
            uncached.id,
            long.id,
            images[0].id,
        ];
        let extra_ids = extra.iter().map(|d| d.id).collect();
        let mut docs = vec![notebook, typed, encrypted, uncached, long];
        docs.extend(images);
        docs.extend(extra);
        install(&store, &blobs, &docs, &[ids[3]]);
        let out = root.path().join("out");
        std::fs::create_dir(&out).unwrap();
        Rig {
            _root: root,
            store,
            blobs: Arc::new(blobs),
            out,
            notebook: ids[0],
            typed_notebook: ids[1],
            encrypted_pdf: ids[2],
            uncached: ids[3],
            long_notebook: ids[4],
            image_notebook: ids[5],
            extra: extra_ids,
        }
    }

    /// The Info of PDF document `doc` opened with `password`, read by a one-worker render pool.
    pub fn pdf_info(&self, doc: DocId, password: &str) -> PdfInfo {
        let pdf = self
            .store
            .files_of(doc)
            .unwrap()
            .into_iter()
            .find(|f| !f.name.contains('/') && f.name.ends_with(".pdf"))
            .expect("a PDF document");
        let (tx, events) = crossbeam_channel::unbounded();
        let pool = RenderPool::new(1, 0, tx);
        let key = DocKey(1);
        pool.open(
            key,
            self.blobs.path_of(&pdf.hash),
            Some(Zeroizing::new(password.to_owned())),
        );
        pool.request_info(key);
        let deadline = Instant::now() + WAIT;
        let info = loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match events.recv_timeout(left) {
                Ok(RenderEvent::Info { doc, info }) if doc == key => {
                    break info.expect("the PDF opens with its password");
                }
                Ok(_) => {}
                Err(_) => panic!("no Info within {WAIT:?}"),
            }
        };
        pool.shutdown();
        info
    }
}

// --- The phase E end gate's executors (tests/phase_e_smoke.rs) ---
//
// What the bridge's shells do around the logic, as thin wrappers: E1's sync hub (the engine config), E10's
// DocumentSession (the driver's commands against the sync engine and a render pool), E15's ExportController (the
// whole payload before an export) and E9's DeviceController (first contact with a tablet, then a backup). Failure
// messages name states, kinds and counts only: never a path, a document id or a name.

/// Paperline's device id in the end gate (synthetic).
pub const APP_DEVICE: uuid::Uuid = uuid::uuid!("22222222-0000-4000-8000-0000000000e2");

/// The app's sync side as E1's sync hub starts it: the server the pairing screen chose (stored and
/// read back as the hub reads it), temporary data directories, a memory keyring and the CPU pool.
pub struct App {
    _dir: tempfile::TempDir,
    paths: Paths,
    server: pl_sync::server::ServerKind,
    cpu: Arc<rayon::ThreadPool>,
}

impl App {
    /// The app after the pairing screen chose `choice`.
    pub fn new(choice: &pl_logic::logic::pairing::ServerChoice) -> App {
        let mut settings = pl_store::settings::Settings::default();
        pl_logic::logic::pairing::apply_server(&mut settings, choice);
        let server = pl_logic::logic::pairing::configured_server(&settings)
            .expect("the chosen server is configured");
        let dir = tempfile::tempdir().expect("app directory");
        App {
            paths: Paths::for_tests(dir.path()),
            _dir: dir,
            server,
            cpu: Arc::new(
                rayon::ThreadPoolBuilder::new()
                    .num_threads(2)
                    .build()
                    .expect("CPU pool"),
            ),
        }
    }

    /// The engine config the sync hub builds (its user agent and timeout), polling only when asked.
    pub fn engine_config(&self) -> pl_sync::engine::EngineConfig {
        pl_sync::engine::EngineConfig {
            server: self.server.clone(),
            http: pl_sync::http::HttpConfig {
                user_agent: format!("Paperline/{}", env!("CARGO_PKG_VERSION")),
                extra_ca_pem: None,
                timeout: Duration::from_secs(30),
            },
            paths: self.paths.clone(),
            secrets: Arc::new(pl_secrets::memory::MemoryStore::new()),
            device_id: APP_DEVICE,
            schedule: pl_sync::notify::PollSchedule {
                interval: None,
                at_startup: false,
            },
            cpu: Some(Arc::clone(&self.cpu)),
        }
    }

    /// The CPU pool, shared with the sessions as in the app.
    pub fn cpu(&self) -> Arc<rayon::ThreadPool> {
        Arc::clone(&self.cpu)
    }
}

/// The variant of a sync event, never its payload (an account or a document id).
pub fn event_kind(event: &pl_sync::engine::SyncEvent) -> &'static str {
    use pl_sync::engine::SyncEvent as E;
    match event {
        E::Paired(_) => "Paired",
        E::PairFailed(_) => "PairFailed",
        E::Unpaired => "Unpaired",
        E::UnpairFailed => "UnpairFailed",
        E::RemoteChanged => "RemoteChanged",
        E::MirrorDone(_) => "MirrorDone",
        E::Offline => "Offline",
        E::Online => "Online",
        E::AuthNeeded { .. } => "AuthNeeded",
        E::Sync10Refused => "Sync10Refused",
        E::PayloadReady(_) => "PayloadReady",
        E::PayloadFailed(_) => "PayloadFailed",
        E::Verified(_) => "Verified",
        E::VerifyFailed => "VerifyFailed",
        E::Progress => "Progress",
    }
}

/// The first event `want` accepts within `limit`; `None` after logging the kinds of the others.
pub fn wait_for(
    events: &crossbeam_channel::Receiver<pl_sync::engine::SyncEvent>,
    limit: Duration,
    want: impl Fn(&pl_sync::engine::SyncEvent) -> bool,
) -> Option<pl_sync::engine::SyncEvent> {
    let deadline = Instant::now() + limit;
    let mut seen = Vec::new();
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        match events.recv_timeout(left) {
            Ok(event) if want(&event) => return Some(event),
            Ok(event) => seen.push(event_kind(&event)),
            Err(_) => break,
        }
    }
    eprintln!("no matching sync event within {limit:?}; saw {seen:?}");
    None
}

/// The first catalogued document of `kind` (`notebook`, `pdf` or `epub`) in id order, outside the
/// trash.
pub fn first(snapshot: &pl_store::catalogue::CatalogueSnapshot, kind: &str) -> DocId {
    use pl_format::json::{DocKind, FileType, Parent};
    let file_type = match kind {
        "notebook" => FileType::Notebook,
        "pdf" => FileType::Pdf,
        "epub" => FileType::Epub,
        _ => panic!("unknown document kind {kind}"),
    };
    snapshot
        .docs
        .iter()
        .find(|d| {
            d.kind == DocKind::Document && d.file_type == file_type && d.parent != Parent::Trash
        })
        .unwrap_or_else(|| panic!("the library has no {kind} outside the trash"))
        .id
}

/// A render pool and its events, and the CPU pool sessions use, as E1's render core holds them.
pub struct RenderRig {
    pool: RenderPool,
    events: crossbeam_channel::Receiver<RenderEvent>,
    cpu: Arc<rayon::ThreadPool>,
    keys: std::cell::Cell<u64>,
}

/// A two-worker render pool sharing `cpu` with the sessions. Prepares MuPDF first ([`prepare_mupdf`]).
pub fn render_pool(cpu: Arc<rayon::ThreadPool>) -> RenderRig {
    prepare_mupdf();
    let (tx, events) = crossbeam_channel::unbounded();
    RenderRig {
        pool: RenderPool::new(2, 0, tx),
        events,
        cpu,
        keys: std::cell::Cell::new(0),
    }
}

impl RenderRig {
    /// A render-pool key no session used before.
    pub fn next_key(&self) -> DocKey {
        self.keys.set(self.keys.get() + 1);
        DocKey(self.keys.get())
    }

    /// The CPU pool.
    pub fn cpu(&self) -> Arc<rayon::ThreadPool> {
        Arc::clone(&self.cpu)
    }

    fn execute(&self, key: DocKey, cmd: pl_logic::logic::session::PoolCmd) {
        use pl_logic::logic::session::PoolCmd;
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

/// What a DocumentSession shell talks to: the sync engine and its events, and the render pool.
pub struct Shell<'a> {
    /// The engine (payload downloads).
    pub sync: &'a pl_sync::engine::SyncHandle,
    /// Its events.
    pub events: &'a crossbeam_channel::Receiver<pl_sync::engine::SyncEvent>,
    /// The render pool.
    pub render: &'a RenderRig,
}

impl Shell<'_> {
    /// Runs `cmds` as DocumentSession's `execute` does, and the commands the answers bring, until
    /// `done` holds for the driver's view; panics with the state after `limit`.
    fn drive(
        &self,
        driver: &mut pl_logic::logic::session::SessionDriver,
        doc: DocId,
        key: DocKey,
        cmds: Vec<pl_logic::logic::session::DriverCmd>,
        limit: Duration,
        done: impl Fn(&pl_logic::logic::session::SessionView) -> bool,
    ) -> pl_logic::logic::session::SessionView {
        use pl_logic::logic::session::DriverCmd;
        use pl_sync::engine::SyncEvent;
        let deadline = Instant::now() + limit;
        let mut queue: std::collections::VecDeque<DriverCmd> = cmds.into();
        loop {
            while let Some(cmd) = queue.pop_front() {
                match cmd {
                    DriverCmd::Fetch(pages) => self.sync.fetch_payload(doc, pages),
                    DriverCmd::Pool(cmd) => self.render.execute(key, cmd),
                    DriverCmd::ScanText => queue.extend(driver.scan_text()),
                    DriverCmd::RecordOpen(open) => {
                        // The local open record (LIB-16: never sent to the server).
                        open.store
                            .record_local_open(open.doc, open.page, open.at_ms)
                            .expect("the local open record");
                        driver.on_open_recorded();
                    }
                }
            }
            let view = driver.view();
            if done(&view) {
                return view;
            }
            let left = deadline
                .checked_duration_since(Instant::now())
                .unwrap_or_else(|| panic!("the session is still {} after {limit:?}", view.state));
            crossbeam_channel::select! {
                recv(self.render.events) -> event => {
                    let event = event.expect("the render pool stopped");
                    if key_of(&event) == key {
                        queue.extend(driver.on_render(event));
                    }
                }
                recv(self.events) -> event => match event.expect("the sync engine stopped") {
                    SyncEvent::PayloadReady(d) if d == doc => queue.extend(driver.on_payload(true)),
                    SyncEvent::PayloadFailed(d) if d == doc => queue.extend(driver.on_payload(false)),
                    _ => {}
                },
                default(left) => panic!("the session is still {} after {limit:?}", view.state),
            }
        }
    }

    /// Opens `doc` in `driver` (key `key`) and runs it until it is no longer loading or downloading.
    pub fn open(
        &self,
        driver: &mut pl_logic::logic::session::SessionDriver,
        doc: DocId,
        key: DocKey,
        limit: Duration,
    ) -> pl_logic::logic::session::SessionView {
        let cmds = driver.open();
        self.drive(driver, doc, key, cmds, limit, |v| {
            !matches!(v.state, "" | "loading" | "downloading")
        })
    }

    /// Finds `needle` in the whole open document; the hits once the scan ended.
    pub fn find(
        &self,
        driver: &mut pl_logic::logic::session::SessionDriver,
        doc: DocId,
        key: DocKey,
        needle: &str,
        limit: Duration,
    ) -> u32 {
        let cmds = driver.find(needle, false);
        self.drive(driver, doc, key, cmds, limit, |v| v.find_scanning.is_none())
            .find_count
    }

    /// Downloads the whole of `doc` as ExportController does before an export (E15: `fetch_payload` of every
    /// page), until every file a `.rmdoc` holds is cached.
    pub fn fetch_whole(
        &self,
        planner: &pl_logic::logic::export::ExportPlanner,
        doc: DocId,
        limit: Duration,
    ) {
        use pl_logic::logic::export::PlanError;
        use pl_sync::engine::SyncEvent;
        let deadline = Instant::now() + limit;
        loop {
            match planner.rmdoc_files(doc) {
                Ok(_) => return,
                Err(PlanError::NotCached(missing)) => {
                    self.sync.fetch_payload(doc, Vec::new());
                    let left = deadline.saturating_duration_since(Instant::now());
                    let outcome = wait_for(
                        self.events,
                        left,
                        |e| matches!(e, SyncEvent::PayloadReady(d) | SyncEvent::PayloadFailed(d) if *d == doc),
                    );
                    match outcome {
                        Some(SyncEvent::PayloadReady(_)) => {}
                        Some(_) => panic!("the download of {} files failed", missing.len()),
                        None => panic!("{} files not downloaded within {limit:?}", missing.len()),
                    }
                }
                Err(_) => panic!("the document cannot be exported"),
            }
        }
    }
}

/// What a backup ended with.
pub struct BackupOutcome {
    /// `DeviceView::backup_state`: `verified`, `failed` or `incomplete`.
    pub state: &'static str,
    /// Regular files copied into the backup's `files` folder.
    pub files: u64,
}

/// A DeviceController environment for the in-process tablet `ssh`: the address the user typed (loopback), the
/// fixture's port, `settings`, a memory keyring, no LAN (an empty fake network) and `backups` as the backup
/// folder. Runs on the calling runtime.
pub fn device_env(
    ssh: &pl_testkit::ssh::SshFixture,
    settings: Arc<pl_logic::logic::MemorySettings>,
    backups: PathBuf,
) -> pl_logic::logic::device::DeviceEnv {
    use pl_logic::logic::SettingsAccess;
    settings.set_str(pl_logic::logic::device::ADDRESS_KEY, "127.0.0.1");
    pl_logic::logic::device::DeviceEnv {
        settings,
        secrets: Arc::new(pl_secrets::memory::MemoryStore::new()),
        rt: tokio::runtime::Handle::current(),
        on_change: Box::new(|| {}),
        network: Some(Arc::new(pl_device::discover::FakeNetwork::new())),
        ssh_port: ssh.addr().port(),
        default_backup_dir: backups,
        discovery: pl_device::discover::DiscoveryConfig::default(),
    }
}

/// `device`'s view once `f` accepts it; panics with the view's states after `limit`.
fn wait_device(
    device: &pl_logic::logic::device::DeviceCore,
    limit: Duration,
    what: &str,
    f: impl Fn(&pl_logic::logic::device::DeviceView) -> bool,
) -> pl_logic::logic::device::DeviceView {
    let deadline = Instant::now() + limit;
    loop {
        let v = device.view();
        if f(&v) {
            return v;
        }
        assert!(
            Instant::now() < deadline,
            "no {what} within {limit:?}: ssh {}, backup {}, message {}",
            v.ssh,
            v.backup_state,
            v.message
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Regular files under `dir`, links not followed.
fn regular_files(dir: &Path) -> u64 {
    let mut count = 0;
    let mut todo = vec![dir.to_owned()];
    while let Some(dir) = todo.pop() {
        for entry in std::fs::read_dir(&dir).expect("a backup folder") {
            let entry = entry.expect("a backup entry");
            let kind = entry.file_type().expect("an entry's type");
            if kind.is_dir() {
                todo.push(entry.path());
            } else if kind.is_file() {
                count += 1;
            }
        }
    }
    count
}

/// First contact as the first-run and Settings screens drive DeviceController (E7, E8, E9): check the
/// address, see the unknown host key (it must be the tablet's), give the password, accept the key; then
/// one backup. Every step is the core's own; the fixture is the tablet.
pub fn backup_once(
    device: &Arc<pl_logic::logic::device::DeviceCore>,
    ssh: &pl_testkit::ssh::SshFixture,
    password: &str,
    limit: Duration,
) -> BackupOutcome {
    device.check();
    let v = wait_device(device, limit, "host key to confirm", |v| {
        v.ssh == "hostKeyUnknown"
    });
    assert_eq!(
        v.host_key_fingerprint,
        ssh.fingerprint(),
        "the key shown is the tablet's"
    );
    device.set_password(pl_secrets::secret::Secret::new(
        password.as_bytes().to_vec(),
    ));
    wait_device(device, limit, "password kept", |v| v.has_password);
    device.accept_host_key(&v.host_key_fingerprint);
    wait_device(device, limit, "reachable tablet", |v| v.ssh == "reachable");
    device.backup();
    let v = wait_device(device, limit, "backup end", |v| {
        matches!(v.backup_state, "verified" | "failed" | "incomplete")
    });
    BackupOutcome {
        state: v.backup_state,
        files: regular_files(&Path::new(&v.backup_path).join("files")),
    }
}
