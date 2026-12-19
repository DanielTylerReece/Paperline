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
