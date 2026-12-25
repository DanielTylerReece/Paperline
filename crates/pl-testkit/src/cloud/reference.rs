// SPDX-License-Identifier: AGPL-3.0-or-later
//! The synthetic libraries of phase F (Task F2b). `Shape::Reference` is the spec §14 reference data: 1,000
//! documents from the fixture generator (600 notebooks averaging 10 pages, 300 text PDFs averaging 40 pages, 100
//! EPUBs with tablet-style generated PDFs) plus the special documents the budgets name: a 500-page text PDF, a
//! notebook whose first page holds 20,000 points, a 60-page EPUB and a 2,400-page PDF (index Scale). `Shape::Small`
//! is the end-to-end library: 11 generated documents, a 40-page PDF, the dense notebook, a 20-page EPUB and a
//! password-protected PDF. Everything is seeded and synthetic (spec §15.2); `scenarios()` writes the scenario
//! files the harness runs against a library.

use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock, PoisonError};

use pl_format::fixtures::{self, FixtureDoc, LibraryShape, PageSpec, PayloadKind};
use pl_format::ids::DocId;
use pl_format::json::{DocKind, Metadata, Parent};
use serde_json::{Value, json};

use crate::pdf;

/// Seed of the reference library.
pub const REFERENCE_SEED: u64 = 14;
/// The one user of a reference server.
pub const REFERENCE_USER: &str = "plreference";
/// The seeding client's device id (a "tablet"; B7's value).
pub const SEED_DEVICE: uuid::Uuid = uuid::uuid!("33333333-0000-4000-8000-000000000001");
/// Password of the small library's protected PDF.
pub const ENCRYPTED_PDF_PASSWORD: &str = "synthetic-pdf-password";
/// Pages of [`pdf::encrypted_pdf`]: two, as its doc comment states (Task C1).
const ENCRYPTED_PDF_PAGES: u32 = 2;
/// The EPUB payload: M1 renders EPUBs only from the generated PDF, so the EPUB itself is never parsed.
const EPUB_PLACEHOLDER: &[u8] =
    b"PK\x03\x04 synthetic EPUB placeholder; Paperline renders the generated PDF";

/// Which library.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    /// The spec §14 reference data: 1,004 documents.
    Reference,
    /// The end-to-end library: 15 documents.
    Small,
}

/// The documents the scenarios open by id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpecialDocs {
    /// The long text PDF (500 pages in the reference library, 40 in the small one).
    pub pdf_long: DocId,
    /// Its page count.
    pub pdf_long_pages: u32,
    /// The 2,400-page PDF (reference library only).
    pub doc_2400: Option<DocId>,
    /// The 3-page notebook whose first page holds 20,000 points.
    pub dense_notebook: DocId,
    /// The EPUB with its generated PDF (60 pages, or 20 in the small library).
    pub epub: DocId,
    /// The first generated notebook.
    pub notebook: DocId,
    /// The password-protected PDF (small library only; password [`ENCRYPTED_PDF_PASSWORD`]).
    pub encrypted_pdf: Option<DocId>,
}

/// A generated library.
pub struct ReferenceLibrary {
    /// Which library it is.
    pub shape: Shape,
    /// Every document, the generated ones first, then the special ones.
    pub docs: Vec<FixtureDoc>,
    /// The documents the scenarios name.
    pub special: SpecialDocs,
}

#[cfg(test)]
thread_local! {
    /// Payloads asked of [`payload`] and [`encrypted_pdf`] on this thread, in unit tests only: `tests` proves with
    /// it that [`ReferenceLibrary::manifest_and_scenarios`] generates none.
    static PAYLOADS_MADE: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Counts one payload in `PAYLOADS_MADE` in unit tests; does nothing otherwise.
fn count_payload() {
    #[cfg(test)]
    PAYLOADS_MADE.with(|n| n.set(n.get() + 1));
}

/// Payload bytes for `fixtures::library`: MuPDF-generated placeholder-text PDFs (612 × 792 pt), tablet-style EPUB
/// PDFs (445 × 594 pt) and the EPUB placeholder.
pub fn payload(kind: PayloadKind, seed: u64, pages: u32) -> Vec<u8> {
    count_payload();
    match kind {
        PayloadKind::Pdf => pdf::text_pdf(pages, 612.0, 792.0, seed),
        PayloadKind::EpubPdf => pdf::epub_style_pdf(pages, seed),
        PayloadKind::Epub => EPUB_PLACEHOLDER.to_vec(),
    }
}

/// [`pdf::encrypted_pdf`] with [`ENCRYPTED_PDF_PASSWORD`], memoised by seed for the life of the process. MuPDF's
/// AES-256 writer draws random values, so a second call with the same seed gives other bytes (seen in F2b's run):
/// the memo keeps a library byte-identical for every build in one process (a test may seed a server from one build
/// and check the app against another). Across processes the protected PDF differs; every other document is
/// byte-identical across processes too. Generating under the lock also keeps two threads from taking MuPDF's
/// first AES use at once (the unlocked AES tables `encrypted_pdf`'s doc comment warns about).
fn encrypted_pdf(seed: u64) -> Vec<u8> {
    static MEMO: OnceLock<Mutex<BTreeMap<u64, Vec<u8>>>> = OnceLock::new();
    count_payload();
    let mut memo = MEMO
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    memo.entry(seed)
        .or_insert_with(|| pdf::encrypted_pdf(ENCRYPTED_PDF_PASSWORD, seed))
        .clone()
}

fn dense_notebook(seed: u64) -> FixtureDoc {
    let spec = PageSpec {
        strokes: 10,
        points_per_stroke: 30,
        layers: 1,
        text: false,
        template: "Blank",
    };
    let mut doc = fixtures::notebook(seed, 3, &spec);
    if let Some(first) = doc.files.iter_mut().find(|(name, _)| name.ends_with(".rm")) {
        first.1 = fixtures::dense_page(seed, 20_000);
    }
    doc
}

impl ReferenceLibrary {
    /// Builds the library of `shape` from `seed`.
    ///
    /// What is the same in every process: the documents, their order and ids, the special documents, and every
    /// file's bytes except the small library's protected PDF. That one PDF is the same only within one process
    /// ([`encrypted_pdf`] memoises it, because MuPDF's AES-256 writer draws random values), so a comparison across
    /// processes (a library seeded by `gen_library`, checked against one built elsewhere) must not expect its bytes.
    pub fn build(shape: Shape, seed: u64) -> ReferenceLibrary {
        Self::generate(shape, seed, true)
    }

    /// What [`build`](Self::build)`(shape, seed)`'s [`manifest`](Self::manifest) and
    /// [`scenarios`](Self::scenarios) return, without generating a payload. pl-format's fixtures draw every id from
    /// the seed, ahead of and never from a payload's bytes, so a library with empty PDFs and EPUBs has the same ids,
    /// document count and special documents; it never leaves this function, so it cannot be seeded by mistake.
    /// `gen_library --scenarios-only` uses it: the reference shape's payloads are 400 generated PDFs and the 500-,
    /// 60- and 2,400-page ones, all through MuPDF.
    pub fn manifest_and_scenarios(shape: Shape, seed: u64) -> (Value, Vec<(&'static str, Value)>) {
        let outline = Self::generate(shape, seed, false);
        (outline.manifest(), outline.scenarios())
    }

    /// The library of `shape` from `seed`; without `payloads` every PDF and EPUB is empty (`bytes` gives them).
    fn generate(shape: Shape, seed: u64, payloads: bool) -> ReferenceLibrary {
        let bytes: &dyn Fn(PayloadKind, u64, u32) -> Vec<u8> = if payloads {
            &payload
        } else {
            &|_, _, _| Vec::new()
        };
        let lib_shape = match shape {
            Shape::Reference => LibraryShape {
                notebooks: 600,
                pdfs: 300,
                epubs: 100,
                folders: 0,
            },
            Shape::Small => LibraryShape {
                notebooks: 6,
                pdfs: 3,
                epubs: 2,
                folders: 0,
            },
        };
        let mut docs = fixtures::library(seed, &lib_shape, bytes);
        let notebook = docs
            .first()
            .map(|d| d.id)
            .unwrap_or(DocId(uuid::Uuid::nil()));
        let (long_pages, epub_pages) = match shape {
            Shape::Reference => (500, 60),
            Shape::Small => (40, 20),
        };
        // The special documents' payloads are the generated ones' kinds too: [`payload`]`(Pdf, …)` is the
        // 612 × 792 pt text PDF and `payload(EpubPdf, …)` the tablet-style EPUB PDF.
        let pdf_long = fixtures::pdf_shell(
            seed ^ 0x500,
            bytes(PayloadKind::Pdf, seed ^ 0x500, long_pages),
            long_pages,
            &[0, 1, 2, long_pages / 2],
        );
        let dense = dense_notebook(seed);
        let epub = fixtures::epub_shell(
            seed ^ 0xE9,
            EPUB_PLACEHOLDER.to_vec(),
            Some(bytes(PayloadKind::EpubPdf, seed ^ 0xE9, epub_pages)),
            epub_pages,
        );
        let mut special = SpecialDocs {
            pdf_long: pdf_long.id,
            pdf_long_pages: long_pages,
            doc_2400: None,
            dense_notebook: dense.id,
            epub: epub.id,
            notebook,
            encrypted_pdf: None,
        };
        docs.extend([pdf_long, dense, epub]);
        match shape {
            Shape::Reference => {
                let big = fixtures::pdf_shell(
                    seed ^ 0x2400,
                    bytes(PayloadKind::Pdf, seed ^ 0x2400, 2400),
                    2400,
                    &[0, 1200, 2399],
                );
                special.doc_2400 = Some(big.id);
                docs.push(big);
            }
            Shape::Small => {
                let protected = fixtures::pdf_shell(
                    seed ^ 0xE7,
                    if payloads {
                        encrypted_pdf(seed ^ 0xE7)
                    } else {
                        Vec::new()
                    },
                    ENCRYPTED_PDF_PAGES,
                    &[],
                );
                special.encrypted_pdf = Some(protected.id);
                docs.push(protected);
            }
        }
        ReferenceLibrary {
            shape,
            docs,
            special,
        }
    }

    fn shape_name(&self) -> &'static str {
        match self.shape {
            Shape::Reference => "reference",
            Shape::Small => "small",
        }
    }

    /// What `gen_library` writes to `manifest.json`: counts and the special documents' ids (synthetic).
    pub fn manifest(&self) -> Value {
        let s = &self.special;
        json!({
            "schema": 1,
            "shape": self.shape_name(),
            "documents": self.docs.len(),
            "image": crate::cloud::IMAGE,
            "user": REFERENCE_USER,
            "special": {
                "pdf_long": s.pdf_long.0.to_string(),
                "pdf_long_pages": s.pdf_long_pages,
                "doc_2400": s.doc_2400.map(|d| d.0.to_string()),
                "dense_notebook": s.dense_notebook.0.to_string(),
                "epub": s.epub.0.to_string(),
                "notebook": s.notebook.0.to_string(),
                "encrypted_pdf": s.encrypted_pdf.map(|d| d.0.to_string()),
            },
        })
    }

    /// What the library's Files view shows at the root once every document is mirrored: the count `wait_mirror`
    /// waits for, since the app's `countAll` counts that view (pl-logic `library::compute`: not trashed, not in a
    /// folder, not a template). `fixtures::place` puts about 5 % of the generated documents in the trash, which the
    /// view never shows: expecting every document made CI's first `scenario-mem` run wait out 600 s at 948 of 1004.
    fn shown_at_root(&self) -> usize {
        self.docs
            .iter()
            .filter(|d| {
                d.files
                    .iter()
                    .find(|(name, _)| name.ends_with(".metadata"))
                    .and_then(|(_, bytes)| Metadata::parse(bytes).ok())
                    .is_some_and(|m| {
                        m.parent() == Parent::Root && m.kind() != DocKind::Template && !m.deleted()
                    })
            })
            .count()
    }

    /// The scenario files of a measurement run, by name (F2d runs them; F2c defines the operations).
    pub fn scenarios(&self) -> Vec<(&'static str, Value)> {
        let s = &self.special;
        let id = |d: DocId| d.0.to_string();
        let n = self.shown_at_root();
        let pdf = id(s.pdf_long);
        let dense = id(s.dense_notebook);
        // In to 400 % first, then out to 25 %. A document opens at its fit zoom, which depends on the window (23.5 % for
        // the long PDF in CI's Xvfb window), and a wait_sharp after a zoom that stays within one tile level never sees
        // a newer sharp frame (index CA109): "to 25 %" first ended at 24.5 % there and timed out (CI's third
        // scenario-mem run). 400 % is far from any fit zoom, and 400 % to 25 % crosses every level.
        let gestures = |measure: &str| {
            vec![
                json!({"op": "fling", "pixels": 24000, "duration_ms": 1500, "measure": measure}),
                json!({"op": "wait_sharp", "timeout_s": 10, "measure": "P8"}),
                json!({"op": "zoom", "to_percent": 400, "duration_ms": 2500, "measure": measure}),
                json!({"op": "wait_sharp", "timeout_s": 10, "measure": "P8"}),
                json!({"op": "zoom", "to_percent": 25, "duration_ms": 2500, "measure": measure}),
                json!({"op": "wait_sharp", "timeout_s": 10, "measure": "P8"}),
                json!({"op": "zoom", "to_percent": 100, "duration_ms": 800}),
            ]
        };
        // Pairing is a launch of its own. The driver pairs through the pairing bridge, not first run's screens, so the
        // main window stays on first run for the rest of that launch and nothing there asks for library thumbnails
        // (CI's second scenario-mem run timed out in wait_thumbs: "no thumbnails drawn"). prepare then starts paired,
        // on the library screen, as every later launch does.
        let pair = vec![
            json!({"op": "pair", "kind": "rmfakecloud", "server_env": "PAPERLINE_SCENARIO_SERVER", "code_env": "PAPERLINE_SCENARIO_CODE"}),
            json!({"op": "wait_mirror", "expect_docs": n, "timeout_s": 600}),
            json!({"op": "quit"}),
        ];
        let mut prepare = vec![
            json!({"op": "wait_first_frame", "timeout_s": 30}),
            json!({"op": "wait_thumbs", "timeout_s": 120}),
        ];
        let mut opened = vec![s.pdf_long, s.dense_notebook, s.epub, s.notebook];
        opened.extend(s.doc_2400);
        for d in opened {
            prepare.push(json!({"op": "open", "doc": id(d), "expect": "ready", "timeout_s": 300}));
            prepare.push(json!({"op": "wait_sharp", "timeout_s": 60}));
            prepare.push(json!({"op": "close"}));
        }
        prepare.push(json!({"op": "quit"}));
        let start = vec![
            json!({"op": "wait_first_frame", "timeout_s": 30}),
            json!({"op": "wait_thumbs", "timeout_s": 30}),
            json!({"op": "idle", "seconds": 2}),
            json!({"op": "quit"}),
        ];
        let mut interact = vec![
            json!({"op": "wait_first_frame", "timeout_s": 30}),
            json!({"op": "open", "doc": dense, "expect": "ready", "timeout_s": 30, "measure": "P3"}),
            json!({"op": "wait_sharp", "timeout_s": 10, "measure": "P3"}),
            json!({"op": "close"}),
            json!({"op": "open", "doc": pdf, "expect": "ready", "timeout_s": 30, "measure": "P4"}),
            json!({"op": "wait_sharp", "timeout_s": 10, "measure": "P4"}),
            json!({"op": "page_turns", "count": 10, "interval_ms": 700, "measure": "P5"}),
            json!({"op": "jump", "by": 50, "timeout_s": 10, "measure": "P6"}),
            json!({"op": "jump", "by": 50, "timeout_s": 10, "measure": "P6"}),
            json!({"op": "jump", "by": 50, "timeout_s": 10, "measure": "P6"}),
        ];
        interact.extend(gestures("P7"));
        interact.push(json!({"op": "close"}));
        interact.push(json!({"op": "open", "doc": dense, "expect": "ready", "timeout_s": 30}));
        interact.push(json!({"op": "wait_sharp", "timeout_s": 10}));
        interact.extend(gestures("P7"));
        interact.push(json!({"op": "close"}));
        interact.push(json!({"op": "quit"}));
        let mut mem = vec![
            json!({"op": "wait_first_frame", "timeout_s": 30}),
            json!({"op": "open", "doc": pdf, "expect": "ready", "timeout_s": 60}),
            json!({"op": "wait_sharp", "timeout_s": 30}),
        ];
        mem.extend(gestures(""));
        mem.push(json!({"op": "open", "doc": dense, "expect": "ready", "timeout_s": 60}));
        mem.push(json!({"op": "wait_sharp", "timeout_s": 30}));
        mem.extend(gestures(""));
        mem.push(json!({"op": "sample_proc", "label": "p21_peak"}));
        mem.push(json!({"op": "quit"}));
        let idle = vec![
            json!({"op": "wait_first_frame", "timeout_s": 30}),
            json!({"op": "wait_thumbs", "timeout_s": 30}),
            json!({"op": "idle", "seconds": 60}),
            json!({"op": "sample_proc", "label": "p20"}),
            json!({"op": "sample_proc", "label": "idle_visible_begin"}),
            json!({"op": "idle", "seconds": 300}),
            json!({"op": "sample_proc", "label": "idle_visible_end"}),
            json!({"op": "minimise"}),
            json!({"op": "idle", "seconds": 5}),
            json!({"op": "sample_proc", "label": "idle_min_begin"}),
            json!({"op": "idle", "seconds": 300}),
            json!({"op": "sample_proc", "label": "idle_min_end"}),
            json!({"op": "restore"}),
            json!({"op": "quit"}),
        ];
        let wrap = |name: &str, steps: Vec<Value>| crate::cloud::app::scenario(name, steps);
        vec![
            ("pair", wrap("pair", pair)),
            ("prepare", wrap("prepare", prepare)),
            ("start", wrap("start", start)),
            ("interact", wrap("interact", interact)),
            ("mem", wrap("mem", mem)),
            ("idle", wrap("idle", idle)),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn payloads_made() -> usize {
        PAYLOADS_MADE.with(std::cell::Cell::get)
    }

    /// `manifest_and_scenarios` is equal to `build`'s manifest and scenarios (tests/reference.rs), so going back to
    /// `build` there would pass every equality test and bring back the MuPDF cost. The counter is per thread and the
    /// library is generated on the calling thread, so tests running alongside cannot move it.
    #[test]
    fn the_manifest_and_scenarios_generate_no_payload() {
        let before = payloads_made();
        let _ = ReferenceLibrary::build(Shape::Small, 3);
        assert!(
            payloads_made() > before,
            "the counter sees build's payloads"
        );
        for shape in [Shape::Small, Shape::Reference] {
            let before = payloads_made();
            let _ = ReferenceLibrary::manifest_and_scenarios(shape, REFERENCE_SEED);
            assert_eq!(payloads_made(), before, "{shape:?}: no payload generated");
        }
    }

    /// The scenarios open the special documents from the library's Files view at the root (`open` finds a document's
    /// row there), so none of them may be in the trash or a folder; the first generated notebook is placed at random
    /// (`fixtures::place`). Checked on both shapes' outlines at the seed every measurement run uses.
    #[test]
    fn every_special_document_is_shown_at_the_root() {
        for shape in [Shape::Small, Shape::Reference] {
            let lib = ReferenceLibrary::generate(shape, REFERENCE_SEED, false);
            let at_root = |id: DocId| {
                lib.docs.iter().any(|d| {
                    d.id == id
                        && d.files
                            .iter()
                            .find(|(name, _)| name.ends_with(".metadata"))
                            .is_some_and(|(_, bytes)| {
                                Metadata::parse(bytes).unwrap().parent() == Parent::Root
                            })
                })
            };
            let s = &lib.special;
            let mut special = vec![s.pdf_long, s.dense_notebook, s.epub, s.notebook];
            special.extend(s.doc_2400);
            special.extend(s.encrypted_pdf);
            for id in special {
                assert!(at_root(id), "{shape:?}: {id:?} is not shown at the root");
            }
        }
    }
}
