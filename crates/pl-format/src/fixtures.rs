// SPDX-License-Identifier: AGPL-3.0-or-later
//! Seeded synthetic fixtures (spec §15.2): documents, pages, libraries and indexes built from a
//! seed by an in-crate SplitMix64, with the fixed synthetic author UUIDs of contract C0. Never
//! real data. Pages are built from typed views with `encode_block` in the tablet's canonical
//! block order (spec §7.2 W2). PDF and EPUB payload bytes come from the caller (`pl-testkit`
//! makes them with MuPDF), so this crate stays free of MuPDF. Behind the cargo feature
//! `fixtures`; never compiled into the product.

mod json;
mod page;
mod pdf;
mod rng;

use crate::ids::{DocId, Hash, PageId};
use crate::index::{Index, IndexLine, KIND_FILE, KIND_SUB_INDEX, Schema};
use crate::json::Parent;
use rng::Rng;

/// Author index 1 in every fixture (contract C0).
pub(crate) const AUTHOR_A: uuid::Uuid =
    uuid::Uuid::from_u128(0x5a5a5a5a_0000_4000_8000_00000000000a);
/// Author index 2 in every fixture (contract C0).
pub(crate) const AUTHOR_B: uuid::Uuid =
    uuid::Uuid::from_u128(0x5a5a5a5a_0000_4000_8000_00000000000b);

/// Backgrounds of generated notebooks (stock template names, R3 §5.1).
const TEMPLATES: [&str; 5] = [
    "Blank",
    "P Lines medium",
    "P Grid small",
    "P Dots S",
    "P Checklist",
];

/// One synthetic document.
#[derive(Clone, PartialEq, Eq)]
pub struct FixtureDoc {
    /// The document id.
    pub id: DocId,
    /// `(entry name, bytes)`, named as in a document index.
    pub files: Vec<(String, Vec<u8>)>,
}

/// What every page of a generated notebook contains.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageSpec {
    /// Strokes per page (erase-split pieces come on top).
    pub strokes: u32,
    /// Points per stroke.
    pub points_per_stroke: u32,
    /// Layers per page (0 is read as 1).
    pub layers: u8,
    /// Whether each page has typed text.
    pub text: bool,
    /// Background template name of every page.
    pub template: &'static str,
}

/// How many documents of each kind a library holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LibraryShape {
    /// Notebooks (1-19 pages each, mean 10).
    pub notebooks: u32,
    /// Text PDFs (1-79 pages, mean 40).
    pub pdfs: u32,
    /// EPUBs with a tablet-generated PDF (10-70 pages, mean 40).
    pub epubs: u32,
    /// Folders (the second half nested inside the first).
    pub folders: u32,
}

/// The payload `library` asks its caller for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PayloadKind {
    /// A text PDF.
    Pdf,
    /// An EPUB file.
    Epub,
    /// The PDF the tablet generates from an EPUB (445 × 594 pt pages, spec §15.2).
    EpubPdf,
}

#[derive(Default, Clone, Copy)]
struct Extras {
    image_page: bool,
    pinned: bool,
}

fn notebook_in(
    seed: u64,
    pages: u32,
    spec: &PageSpec,
    parent: Parent,
    extras: Extras,
) -> FixtureDoc {
    let mut rng = Rng::new(seed);
    let id = DocId(rng.uuid());
    let name = json::name(&mut rng, "Notes");
    let times = json::times(&mut rng);
    let page_ids: Vec<PageId> = (0..pages).map(|_| PageId(rng.uuid())).collect();
    let digits = json::key_digits(page_ids.len());
    let mut records: Vec<json::PageRec> = page_ids
        .iter()
        .enumerate()
        .map(|(i, p)| json::PageRec {
            id: *p,
            idx: json::idx_key(i, digits),
            template: spec.template,
            redir: None,
            deleted: false,
        })
        .collect();
    if pages >= 3 {
        // A deleted entry that shares a live page's key (R3 §1.3.4 duplicates).
        records.push(json::PageRec {
            id: PageId(rng.uuid()),
            idx: json::idx_key(1, digits),
            template: spec.template,
            redir: None,
            deleted: true,
        });
    }
    let mut rms = Vec::with_capacity(page_ids.len());
    let mut extra = Vec::new();
    for (i, p) in page_ids.iter().enumerate() {
        let bytes = if extras.image_page && i == 0 {
            let (bytes, file_name) = page::image_page(&mut rng);
            extra.push((
                format!("{}/{}/{file_name}", id.0, p.0),
                b"synthetic image placeholder".to_vec(),
            ));
            bytes
        } else {
            page::notebook_page(&mut rng, spec)
        };
        rms.push((format!("{}/{}.rm", id.0, p.0), bytes));
    }
    let size = rms.iter().chain(&extra).map(|(_, b)| b.len() as u64).sum();
    let content_spec = json::ContentSpec {
        file_type: "notebook",
        original: -1,
        tags: json::TagForm::from_seed(seed),
        title: None,
        size,
        at: times.1,
    };
    let meta = json::Meta {
        name: &name,
        kind: "DocumentType",
        parent,
        times,
        pinned: extras.pinned,
        document: true,
        legacy: false,
    };
    let mut files = vec![
        (
            format!("{}.content", id.0),
            json::content_v2(&content_spec, &records),
        ),
        (format!("{}.metadata", id.0), json::metadata(&meta)),
    ];
    files.extend(rms);
    files.extend(extra);
    FixtureDoc { id, files }
}

/// A notebook of `pages` pages built to `spec`, at the library root.
pub fn notebook(seed: u64, pages: u32, spec: &PageSpec) -> FixtureDoc {
    notebook_in(seed, pages, spec, Parent::Root, Extras::default())
}

/// A folder (`CollectionType`, `.content` = `{}`), created at BASE_MS.
pub fn folder(seed: u64, name: &str, parent: Parent) -> FixtureDoc {
    let mut rng = Rng::new(seed);
    let id = DocId(rng.uuid());
    let meta = json::Meta {
        name,
        kind: "CollectionType",
        parent,
        times: (json::BASE_MS, json::BASE_MS),
        pinned: false,
        document: false,
        legacy: false,
    };
    FixtureDoc {
        id,
        files: vec![
            (format!("{}.content", id.0), b"{}".to_vec()),
            (format!("{}.metadata", id.0), json::metadata(&meta)),
        ],
    }
}

/// A PDF document around `pdf_bytes` with `pages` pages; the 0-based pages in `annotated` get a `.rm`.
pub fn pdf_shell(seed: u64, pdf_bytes: Vec<u8>, pages: u32, annotated: &[u32]) -> FixtureDoc {
    pdf::pdf_doc(seed, pdf_bytes, pages, annotated, Parent::Root, false)
}

/// An EPUB document; with `generated_pdf` it is paginated (`pages` pages), without it it is a fresh upload.
pub fn epub_shell(
    seed: u64,
    epub_bytes: Vec<u8>,
    generated_pdf: Option<Vec<u8>>,
    pages: u32,
) -> FixtureDoc {
    pdf::epub_doc(seed, epub_bytes, generated_pdf, pages, Parent::Root, false)
}

/// One `.rm` with every pen × colour code 0-13 × width preset.
pub fn pen_matrix_page(seed: u64) -> Vec<u8> {
    page::pen_matrix(&mut Rng::new(seed))
}

/// One `.rm` with exactly `points` points in strokes of up to 200 (P3/P12 use 20,000).
pub fn dense_page(seed: u64, points: u32) -> Vec<u8> {
    page::dense(&mut Rng::new(seed), points)
}

/// One `.rm` with `strokes` strokes of `points` points, all of pen `tool` (colour 0, or code 9 with
/// the synthetic ARGB `0xFF12_3456` for the highlighters 18 and 23): the P10/P11 inputs (index CA26).
pub fn pen_page(seed: u64, tool: u32, strokes: u32, points: u32) -> Vec<u8> {
    page::pen_page(&mut Rng::new(seed), tool, strokes, points)
}

/// One `.rm` with typed text in every paragraph style, inline bold and italic, and an anchored group.
pub fn typed_text_page(seed: u64) -> Vec<u8> {
    page::typed_text(&mut Rng::new(seed))
}

/// One `.rm` with 3.27 image blocks between two strokes.
pub fn image_page(seed: u64) -> Vec<u8> {
    page::image_page(&mut Rng::new(seed)).0
}

fn place(rng: &mut Rng, folders: &[DocId]) -> Parent {
    match rng.below(100) {
        0..=4 => Parent::Trash,
        5..=44 => Parent::Root,
        _ => folders
            .get(rng.below(folders.len() as u64) as usize)
            .map_or(Parent::Root, |f| Parent::Folder(*f)),
    }
}

/// A reference library (spec §14 shape when given 600/300/100); payload bytes come from `payload`.
pub fn library(
    seed: u64,
    shape: &LibraryShape,
    payload: &dyn Fn(PayloadKind, u64, u32) -> Vec<u8>,
) -> Vec<FixtureDoc> {
    let mut rng = Rng::new(seed);
    let mut docs = Vec::new();
    let mut folders: Vec<DocId> = Vec::new();
    for i in 0..shape.folders {
        let parent = if i < shape.folders.div_ceil(2) {
            Parent::Root
        } else {
            folders
                .get(rng.below(folders.len() as u64) as usize)
                .map_or(Parent::Root, |f| Parent::Folder(*f))
        };
        let doc = folder(rng.fork(), &format!("Folder {:03}", i + 1), parent);
        folders.push(doc.id);
        docs.push(doc);
    }
    // Consecutive document seeds, so the tag forms (seed % 3) cycle through every encoding.
    let base = rng.fork();
    for i in 0..shape.notebooks {
        let spec = PageSpec {
            strokes: rng.range(5, 30) as u32,
            points_per_stroke: rng.range(20, 60) as u32,
            layers: if rng.chance(10) { 2 } else { 1 },
            text: i == 1 || rng.chance(5),
            template: TEMPLATES
                .get(rng.below(TEMPLATES.len() as u64) as usize)
                .copied()
                .unwrap_or("Blank"),
        };
        let pages = rng.range(1, 19) as u32;
        let parent = place(&mut rng, &folders);
        let extras = Extras {
            image_page: i == 0,
            pinned: rng.chance(10),
        };
        docs.push(notebook_in(
            base.wrapping_add(u64::from(i)),
            pages,
            &spec,
            parent,
            extras,
        ));
    }
    let base = rng.fork();
    for i in 0..shape.pdfs {
        let doc_seed = base.wrapping_add(u64::from(i));
        let pages = rng.range(1, 79) as u32;
        let annotated: Vec<u32> = (0..pages).filter(|_| rng.chance(10)).collect();
        let parent = place(&mut rng, &folders);
        let pinned = rng.chance(10);
        docs.push(pdf::pdf_doc(
            doc_seed,
            payload(PayloadKind::Pdf, doc_seed, pages),
            pages,
            &annotated,
            parent,
            pinned,
        ));
    }
    let base = rng.fork();
    for i in 0..shape.epubs {
        let doc_seed = base.wrapping_add(u64::from(i));
        let pages = rng.range(10, 70) as u32;
        let parent = place(&mut rng, &folders);
        let pinned = rng.chance(10);
        let epub = payload(PayloadKind::Epub, doc_seed, pages);
        let generated = payload(PayloadKind::EpubPdf, doc_seed, pages);
        docs.push(pdf::epub_doc(
            doc_seed,
            epub,
            Some(generated),
            pages,
            parent,
            pinned,
        ));
    }
    docs
}

/// The document index of `doc` in `schema`, and its blob name.
pub fn doc_index(doc: &FixtureDoc, schema: Schema) -> (Hash, Vec<u8>) {
    let lines = doc
        .files
        .iter()
        .map(|(name, bytes)| IndexLine {
            hash: Hash::of(bytes),
            kind: KIND_FILE,
            name: name.clone(),
            subfiles: 0,
            size: bytes.len() as u64,
        })
        .collect();
    let index = Index::build(schema, &doc.id.0.to_string(), lines);
    (index.name(schema), index.serialize(schema))
}

/// The root index over `(doc id, doc index name, file count, size)` entries in `schema`.
pub fn root_index(docs: &[(DocId, Hash, u32, u64)], schema: Schema) -> (Hash, Vec<u8>) {
    let kind = match schema {
        Schema::V3 => KIND_SUB_INDEX,
        Schema::V4 => KIND_FILE,
    };
    let lines = docs
        .iter()
        .map(|(id, hash, files, size)| IndexLine {
            hash: *hash,
            kind,
            name: id.0.to_string(),
            subfiles: *files,
            size: *size,
        })
        .collect();
    let index = Index::build(schema, ".", lines);
    (index.name(schema), index.serialize(schema))
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::json::{Content, DocKind, FileType, Metadata};
    use crate::rm::blocks::BlockView;
    use crate::rm::file::RmFile;
    use crate::rm::scene::{ItemView, ParagraphStyle};
    use std::cell::RefCell;
    use std::collections::{HashMap, HashSet};

    const SPEC: PageSpec = PageSpec {
        strokes: 6,
        points_per_stroke: 20,
        layers: 2,
        text: true,
        template: "P Lines medium",
    };

    fn file<'a>(doc: &'a FixtureDoc, suffix: &str) -> &'a [u8] {
        doc.files
            .iter()
            .find(|(n, _)| n.ends_with(suffix))
            .map(|(_, b)| b.as_slice())
            .unwrap()
    }

    fn rms(doc: &FixtureDoc) -> Vec<&[u8]> {
        doc.files
            .iter()
            .filter(|(n, _)| n.ends_with(".rm"))
            .map(|(_, b)| b.as_slice())
            .collect()
    }

    /// `(tool, colour, thickness, points, argb)` of every live line, groups included.
    fn lines_of(bytes: &[u8]) -> Vec<(u32, u32, f64, usize, Option<u32>)> {
        fn walk(items: &[ItemView<'_>], out: &mut Vec<(u32, u32, f64, usize, Option<u32>)>) {
            for item in items {
                match item {
                    ItemView::Line(l) => out.push((
                        l.line.tool,
                        l.line.color,
                        l.line.thickness_scale,
                        l.line.points.len(),
                        l.line.argb,
                    )),
                    ItemView::Group(g) => walk(&g.items, out),
                    _ => {}
                }
            }
        }
        let f = RmFile::parse(bytes).unwrap();
        let scene = f.scene().unwrap();
        let mut out = Vec::new();
        for layer in scene.layers() {
            walk(&layer.items, &mut out);
        }
        out
    }

    /// Valid, byte-identical, C0 authors, W2 order, ordered without unresolved origins.
    fn check_rm(bytes: &[u8]) {
        let f = RmFile::parse(bytes).unwrap();
        assert!(f.encode() == bytes, "round trip");
        assert!(!f.is_newer_than_catalogue());
        assert_eq!(
            (f.author_index(AUTHOR_A), f.author_index(AUTHOR_B)),
            (Some(1), Some(2))
        );
        let rank = |kind: u8| match kind {
            0x09 => 0,
            0x00 => 1,
            0x0a => 2,
            0x0d => 3,
            0x0e => 4,
            0x01 => 5,
            0x07 => 6,
            0x02 => 7,
            _ => 8,
        };
        let ranks: Vec<u8> = f.blocks().iter().map(|b| rank(b.header().kind)).collect();
        assert!(
            ranks.windows(2).all(|w| w[0] <= w[1]),
            "W2 block order: {ranks:?}"
        );
        assert_eq!(ranks.get(..4), Some(&[0, 1, 2, 3][..]));
        let scene = f.scene().unwrap();
        assert!(!scene.flags().unresolved_origins && !scene.flags().deep_groups_skipped);
        assert_eq!(scene.paper_size(), Some((1404, 1872)));
    }

    fn deleted_runs(bytes: &[u8]) -> usize {
        let f = RmFile::parse(bytes).unwrap();
        f.blocks().iter().filter(|b| matches!(b.view(), Some(BlockView::Line(l)) if l.line.is_none() && l.envelope.deleted_length == 3)).count()
    }

    #[test]
    #[cfg_attr(miri, ignore = "builds three libraries, slow under miri")]
    fn the_same_seed_gives_the_same_bytes() {
        assert!(notebook(7, 3, &SPEC) == notebook(7, 3, &SPEC));
        assert!(notebook(7, 3, &SPEC) != notebook(8, 3, &SPEC));
        assert_eq!(pen_matrix_page(1), pen_matrix_page(1));
        assert_eq!(typed_text_page(2), typed_text_page(2));
        assert_eq!(image_page(3), image_page(3));
        assert_ne!(image_page(3), image_page(4));
        assert_eq!(dense_page(3, 500), dense_page(3, 500));
        assert_ne!(dense_page(3, 500), dense_page(4, 500));
        assert_eq!(pen_page(3, 18, 4, 20), pen_page(3, 18, 4, 20));
        assert_ne!(pen_page(3, 18, 4, 20), pen_page(4, 18, 4, 20));
        let pdf = || b"%PDF-1.7 synthetic placeholder".to_vec();
        assert!(pdf_shell(5, pdf(), 6, &[1, 4]) == pdf_shell(5, pdf(), 6, &[1, 4]));
        assert!(pdf_shell(5, pdf(), 6, &[1, 4]) != pdf_shell(6, pdf(), 6, &[1, 4]));
        let epub = || b"PK synthetic epub".to_vec();
        assert!(epub_shell(5, epub(), Some(pdf()), 6) == epub_shell(5, epub(), Some(pdf()), 6));
        assert!(epub_shell(5, epub(), Some(pdf()), 6) != epub_shell(6, epub(), Some(pdf()), 6));
        let payload = |_: PayloadKind, seed: u64, pages: u32| {
            format!("%PDF placeholder {seed} {pages}").into_bytes()
        };
        let shape = LibraryShape {
            notebooks: 3,
            pdfs: 2,
            epubs: 1,
            folders: 2,
        };
        let lib = library(9, &shape, &payload);
        assert!(lib == library(9, &shape, &payload));
        assert!(lib != library(10, &shape, &payload));
        let doc = notebook(7, 3, &SPEC);
        for schema in [Schema::V3, Schema::V4] {
            assert_eq!(
                doc_index(&doc, schema),
                doc_index(&notebook(7, 3, &SPEC), schema)
            );
            assert_ne!(
                doc_index(&doc, schema),
                doc_index(&notebook(8, 3, &SPEC), schema)
            );
        }
    }

    #[test]
    fn notebooks() {
        let doc = notebook(11, 4, &SPEC);
        let id = doc.id.0.to_string();
        assert_eq!(doc.files.len(), 2 + 4);
        let content = Content::parse(file(&doc, ".content")).unwrap();
        assert_eq!(
            (content.file_type(), content.format_version()),
            (FileType::Notebook, 2)
        );
        let pages = content.pages();
        assert_eq!(pages.len(), 4);
        let names: Vec<String> = pages
            .iter()
            .map(|p| format!("{id}/{}.rm", p.id.0))
            .collect();
        let stored: Vec<String> = doc
            .files
            .iter()
            .filter(|(n, _)| n.ends_with(".rm"))
            .map(|(n, _)| n.clone())
            .collect();
        assert_eq!(names, stored, "one .rm per live page, in reading order");
        assert!(
            pages
                .iter()
                .all(|p| p.template.as_deref() == Some("P Lines medium") && p.redir.is_none())
        );
        let text = String::from_utf8(file(&doc, ".content").to_vec()).unwrap();
        assert!(
            text.contains(r#""deleted":{"timestamp":"1:3","value":1}"#),
            "a deleted entry stays in the list"
        );
        assert!(text.contains(&format!(r#""uuids":[{{"first":"{AUTHOR_A}","second":1}}]"#)));
        let meta = Metadata::parse(file(&doc, ".metadata")).unwrap();
        assert_eq!(
            (meta.kind(), meta.parent()),
            (DocKind::Document, Parent::Root)
        );
        assert!(meta.created_ms().is_some_and(|t| t >= json::BASE_MS));
        for rm in rms(&doc) {
            check_rm(rm);
            let f = RmFile::parse(rm).unwrap();
            let scene = f.scene().unwrap();
            assert_eq!(scene.layers().len(), 2);
            assert!(scene.text().is_some());
            assert!(lines_of(rm).len() >= 6);
            assert!(
                deleted_runs(rm) >= 1,
                "stroke 4 is followed by a deleted run"
            );
        }
    }

    #[test]
    #[cfg_attr(miri, ignore = "378 strokes are slow under miri")]
    fn the_pen_matrix_covers_every_pen_colour_and_width() {
        let bytes = pen_matrix_page(1);
        check_rm(&bytes);
        let lines = lines_of(&bytes);
        assert_eq!(lines.len(), 9 * 14 * 3);
        let seen: HashSet<(u32, u32, u64)> =
            lines.iter().map(|l| (l.0, l.1, l.2.to_bits())).collect();
        for tool in [12, 13, 14, 15, 16, 17, 18, 21, 23] {
            for color in 0..=13 {
                for thickness in [1.0f64, 2.0, 3.0] {
                    assert!(
                        seen.contains(&(tool, color, thickness.to_bits())),
                        "{tool}/{color}/{thickness}"
                    );
                }
            }
        }
        assert!(
            lines
                .iter()
                .all(|l| (l.1 == 9) == (l.4 == Some(0xff12_3456))),
            "ARGB exactly with colour 9 (W9)"
        );
    }

    #[test]
    #[cfg_attr(miri, ignore = "20,000 points are slow under miri")]
    fn dense_pages_hold_exactly_the_requested_points_mostly_ballpoint() {
        let bytes = dense_page(3, 20_000);
        check_rm(&bytes);
        let lines = lines_of(&bytes);
        assert_eq!(lines.iter().map(|l| l.3).sum::<usize>(), 20_000);
        assert!(
            lines.iter().filter(|l| l.0 == 15).count() * 20 >= lines.len() * 17,
            "at least 85 % ballpoint"
        );
        assert!(lines_of(&dense_page(3, 0)).is_empty());
        assert_eq!(
            lines_of(&dense_page(3, 250))
                .iter()
                .map(|l| l.3)
                .collect::<Vec<_>>(),
            vec![200, 50]
        );
    }

    #[test]
    fn pen_pages_hold_one_pen_only() {
        let bytes = pen_page(5, 17, 12, 30);
        check_rm(&bytes);
        let lines = lines_of(&bytes);
        assert_eq!(lines.len(), 12);
        assert!(
            lines.iter().all(|l| l.0 == 17
                && l.1 == 0
                && l.2.to_bits() == 2.0f64.to_bits()
                && l.3 == 30
                && l.4.is_none()),
            "fineliner, colour 0"
        );
        let marker = lines_of(&pen_page(5, 18, 3, 10));
        assert!(
            marker
                .iter()
                .all(|l| l.0 == 18 && l.1 == 9 && l.4 == Some(0xff12_3456)),
            "highlighter: code 9 with ARGB (W9)"
        );
        assert!(lines_of(&pen_page(5, 15, 0, 30)).is_empty());
        assert_eq!(pen_page(5, 17, 12, 30), bytes, "deterministic");
    }

    #[test]
    fn the_typed_text_page_has_every_style_formatting_and_an_anchored_group() {
        let bytes = typed_text_page(4);
        check_rm(&bytes);
        let f = RmFile::parse(&bytes).unwrap();
        let scene = f.scene().unwrap();
        let text = scene.text().unwrap();
        use ParagraphStyle::*;
        assert_eq!(
            text.paragraphs.iter().map(|p| p.style).collect::<Vec<_>>(),
            vec![
                Title,
                Heading,
                Subheading,
                Body,
                Bullet { level: 0 },
                Bullet { level: 1 },
                Numbered { level: 0 },
                Numbered { level: 1 },
                Checkbox {
                    level: 0,
                    checked: false
                },
                Checkbox {
                    level: 0,
                    checked: true
                },
            ]
        );
        let body = &text.paragraphs[3];
        assert_eq!(
            body.runs.iter().map(|r| r.text()).collect::<String>(),
            "Plain synthetic body text with bold and italic words."
        );
        assert!(
            body.runs
                .iter()
                .any(|r| r.text() == "bold" && r.bold() && !r.italic())
        );
        assert!(
            body.runs
                .iter()
                .any(|r| r.text() == "italic" && r.italic() && !r.bold())
        );
        assert!(
            body.runs
                .iter()
                .any(|r| r.text() == "synthetic " && r.first_id().author == 2),
            "a second author's insertion inside a run"
        );
        let bullet = text.paragraphs[4].start_id;
        let group = scene.layers()[0]
            .items
            .iter()
            .find_map(|i| {
                if let ItemView::Group(g) = i {
                    Some(g)
                } else {
                    None
                }
            })
            .unwrap();
        assert_eq!(
            group.anchor.map(|a| (a.char_id, a.origin_x)),
            Some((bullet, -460.0))
        );
        assert_eq!(group.items.len(), 2);
    }

    #[test]
    fn the_image_page_passes_through_and_is_flagged() {
        let bytes = image_page(5);
        check_rm(&bytes);
        let f = RmFile::parse(&bytes).unwrap();
        assert!(
            f.blocks().iter().any(|b| b.header().kind == 0x0e)
                && f.blocks().iter().any(|b| b.header().kind == 0x0f)
        );
        for b in f
            .blocks()
            .iter()
            .filter(|b| matches!(b.header().kind, 0x0e | 0x0f))
        {
            assert!(
                matches!(
                    b.view(),
                    Some(BlockView::ImageInfo(_) | BlockView::Image(_))
                ),
                "kind {:#04x} parses to a typed image view, not the raw fallback",
                b.header().kind
            );
        }
        let scene = f.scene().unwrap();
        assert!(scene.flags().has_images);
        assert_eq!(
            lines_of(&bytes).len(),
            2,
            "the strokes on either side of the image"
        );
    }

    #[test]
    fn pdf_shells() {
        let pdf = b"%PDF-1.7 synthetic placeholder".to_vec();
        let doc = pdf_shell(4, pdf.clone(), 5, &[0, 3, 3, 9]);
        assert_eq!(file(&doc, ".pdf"), pdf.as_slice());
        assert_eq!(file(&doc, ".pagedata"), "Blank\n".repeat(5).as_bytes());
        let content = Content::parse(file(&doc, ".content")).unwrap();
        assert_eq!(
            (content.file_type(), content.format_version()),
            (FileType::Pdf, 2)
        );
        assert_eq!(
            content.pages().iter().map(|p| p.redir).collect::<Vec<_>>(),
            (0..5).map(Some).collect::<Vec<_>>()
        );
        assert!(content.document_title().is_some());
        let annotated = rms(&doc);
        assert_eq!(
            annotated.len(),
            2,
            "pages 0 and 3; 9 is out of range; 3 is listed once"
        );
        for rm in annotated {
            check_rm(rm);
            let f = RmFile::parse(rm).unwrap();
            let scene = f.scene().unwrap();
            assert!(
                scene.layers()[0]
                    .items
                    .iter()
                    .any(|i| matches!(i, ItemView::Glyph(_)))
            );
        }
        let legacy = pdf_shell(3, pdf, 4, &[]);
        let content = Content::parse(file(&legacy, ".content")).unwrap();
        assert_eq!(
            content.format_version(),
            1,
            "seed % 4 == 3 writes formatVersion 1"
        );
        assert_eq!(
            content.pages().iter().map(|p| p.redir).collect::<Vec<_>>(),
            (0..4).map(Some).collect::<Vec<_>>()
        );
        assert!(Metadata::parse(file(&legacy, ".metadata")).is_ok_and(|m| !m.deleted()));
        assert!(
            String::from_utf8_lossy(file(&legacy, ".metadata")).contains(r#""synced":false"#),
            "legacy-generation keys"
        );
    }

    #[test]
    #[cfg_attr(miri, ignore = "2,400 pages are slow under miri")]
    fn the_2400_page_shapes() {
        let doc = pdf_shell(9, Vec::new(), 2400, &[]);
        let content = Content::parse(file(&doc, ".content")).unwrap();
        let pages = content.pages();
        assert_eq!(pages.len(), 2400);
        assert!(
            pages.iter().zip(0..).all(|(p, i)| p.redir == Some(i)),
            "reading order is page order"
        );
        let light = PageSpec {
            strokes: 1,
            points_per_stroke: 4,
            layers: 1,
            text: false,
            template: "Blank",
        };
        let big = notebook(9, 2400, &light);
        assert_eq!(rms(&big).len(), 2400);
        let content = Content::parse(file(&big, ".content")).unwrap();
        let keys: HashSet<String> = content.pages().into_iter().map(|p| p.idx).collect();
        assert_eq!(keys.len(), 2400, "distinct keys");
    }

    #[test]
    fn epub_shells() {
        let doc = epub_shell(
            6,
            b"PK synthetic epub".to_vec(),
            Some(b"%PDF-1.7 generated".to_vec()),
            7,
        );
        assert_eq!(file(&doc, ".epub"), b"PK synthetic epub");
        assert_eq!(file(&doc, ".pdf"), b"%PDF-1.7 generated");
        let content = Content::parse(file(&doc, ".content")).unwrap();
        assert_eq!(
            (content.file_type(), content.pages().len()),
            (FileType::Epub, 7)
        );
        assert!(content.document_title().is_some() && !content.document_authors().is_empty());
        let fresh = epub_shell(6, b"PK synthetic epub".to_vec(), None, 7);
        assert!(fresh.files.iter().all(|(n, _)| !n.ends_with(".pdf")));
        let content = Content::parse(file(&fresh, ".content")).unwrap();
        assert_eq!(
            (
                content.file_type(),
                content.format_version(),
                content.pages().len()
            ),
            (FileType::Epub, 1, 0),
            "R2 §4.3 upload shape"
        );
        assert_eq!(file(&fresh, ".pagedata"), b"\n");
    }

    #[test]
    fn a_folder_and_its_indexes_reproduce_the_r2_vectors() {
        let f = folder(1, "Test", Parent::Root);
        let metadata = file(&f, ".metadata").to_vec();
        assert_eq!(
            metadata,
            br#"{"createdTime":"1767225600000","lastModified":"1767225600000","parent":"","pinned":false,"type":"CollectionType","visibleName":"Test"}"#.to_vec()
        );
        assert_eq!(file(&f, ".content"), b"{}");
        let doc = "11111111-2222-4333-8444-555555555555";
        let test_doc = FixtureDoc {
            id: DocId(uuid::Uuid::parse_str(doc).unwrap()),
            files: vec![
                (format!("{doc}.content"), b"{}".to_vec()),
                (format!("{doc}.metadata"), metadata),
            ],
        };
        let hex = |h: &str| Hash::from_hex(h).unwrap();
        let (v3, _) = doc_index(&test_doc, Schema::V3);
        let (v4, v4_bytes) = doc_index(&test_doc, Schema::V4);
        assert_eq!(
            v3,
            hex("2e2dd8c0b2103771c6ec4e45a3dd074c582aa1edd087d7412f338a850a6ff971")
        );
        assert_eq!(
            v4,
            hex("6d52ffa8c511ed3d751adc149e5e301dffff0d6b40e829734dbc26a1ac39989a")
        );
        assert_eq!(Hash::of(&v4_bytes), v4);
        assert_eq!(
            root_index(&[(test_doc.id, v3, 2, 136)], Schema::V3).0,
            hex("d9dee6c719f4d08ac8b63ec8f94c50918156c953a38af0bc188681bc9d78b8ed")
        );
        assert_eq!(
            root_index(&[(test_doc.id, v4, 2, 136)], Schema::V4).0,
            hex("a1d00a876eda7c3b2fd18a71201e5f607be30731b279370ff9a5213efa315d2d")
        );
    }

    #[test]
    #[cfg_attr(miri, ignore = "a library is slow under miri")]
    fn libraries() {
        let calls: RefCell<Vec<(PayloadKind, u32)>> = RefCell::new(Vec::new());
        let payload = |kind: PayloadKind, _seed: u64, pages: u32| {
            calls.borrow_mut().push((kind, pages));
            format!("%PDF placeholder {pages}").into_bytes()
        };
        let docs = library(
            21,
            &LibraryShape {
                notebooks: 4,
                pdfs: 3,
                epubs: 2,
                folders: 3,
            },
            &payload,
        );
        assert_eq!(docs.len(), 12);
        assert_eq!(
            docs.iter().map(|d| d.id).collect::<HashSet<_>>().len(),
            12,
            "unique ids"
        );
        let kinds: HashMap<DocId, DocKind> = docs
            .iter()
            .map(|d| (d.id, Metadata::parse(file(d, ".metadata")).unwrap().kind()))
            .collect();
        for d in &docs {
            match Metadata::parse(file(d, ".metadata")).unwrap().parent() {
                Parent::Root | Parent::Trash => {}
                Parent::Folder(f) => assert_eq!(
                    kinds.get(&f),
                    Some(&DocKind::Collection),
                    "parents are existing folders"
                ),
            }
            for rm in rms(d) {
                check_rm(rm);
            }
        }
        let calls = calls.into_inner();
        assert_eq!(calls.iter().filter(|c| c.0 == PayloadKind::Pdf).count(), 3);
        assert_eq!(calls.iter().filter(|c| c.0 == PayloadKind::Epub).count(), 2);
        assert_eq!(
            calls.iter().filter(|c| c.0 == PayloadKind::EpubPdf).count(),
            2
        );
        let notebooks: Vec<&FixtureDoc> = docs
            .iter()
            .filter(|d| {
                Content::parse(file(d, ".content"))
                    .is_ok_and(|c| c.file_type() == FileType::Notebook)
            })
            .collect();
        assert_eq!(notebooks.len(), 4);
        let forms: HashSet<u8> = notebooks
            .iter()
            .map(|d| {
                let tags = Content::parse(file(d, ".content")).unwrap().tags();
                match tags.first() {
                    None => 0,
                    Some(t) if t.timestamp_ms.is_some() => 1,
                    Some(_) => 2,
                }
            })
            .collect();
        assert_eq!(
            forms,
            HashSet::from([0, 1, 2]),
            "no tags, object tags and legacy string tags all occur"
        );
        let first = notebooks[0];
        assert!(
            first.files.iter().any(|(n, _)| n.ends_with(".png")),
            "the first notebook carries the image page"
        );
        assert!(rms(first).iter().any(|rm| {
            RmFile::parse(rm)
                .unwrap()
                .scene()
                .unwrap()
                .flags()
                .has_images
        }));
        assert!(
            rms(notebooks[1]).iter().all(|rm| RmFile::parse(rm)
                .unwrap()
                .scene()
                .unwrap()
                .text()
                .is_some()),
            "the second has typed text"
        );
    }
}
