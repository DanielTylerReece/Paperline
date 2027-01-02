// SPDX-License-Identifier: AGPL-3.0-or-later
//! Round-trip byte identity over every fixture (spec §15.1, M1 exit criterion): every `.rm`
//! parses and encodes to its own bytes; untouched `.content` and `.metadata` pass through;
//! canonical indexes parse and serialise identically; `.rmdoc` keeps every entry.

use pl_format::fixtures::{self, FixtureDoc, LibraryShape, PageSpec};
use pl_format::ids::FormatError;
use pl_format::index::{Index, Schema};
use pl_format::json::{Content, Metadata};
use pl_format::rm::blocks::{BlockView, encode_block};
use pl_format::rm::file::{HEADER, RmFile};
use pl_format::rmdoc::{read_rmdoc, write_rmdoc};
use std::collections::BTreeSet;

fn library() -> Vec<FixtureDoc> {
    fixtures::library(
        7,
        &LibraryShape {
            notebooks: 6,
            pdfs: 3,
            epubs: 2,
            folders: 3,
        },
        &|kind, seed, pages| format!("%PDF-1.7 placeholder {kind:?} {seed} {pages}").into_bytes(),
    )
}

fn every_document() -> Vec<FixtureDoc> {
    let spec = PageSpec {
        strokes: 12,
        points_per_stroke: 30,
        layers: 2,
        text: true,
        template: "P Grid small",
    };
    let mut docs = library();
    docs.push(fixtures::notebook(5, 3, &spec));
    docs.push(fixtures::pdf_shell(
        6,
        b"%PDF-1.7 placeholder".to_vec(),
        6,
        &[0, 2, 5],
    ));
    docs.push(fixtures::pdf_shell(
        3,
        b"%PDF-1.7 placeholder".to_vec(),
        4,
        &[1],
    )); // formatVersion 1
    docs.push(fixtures::epub_shell(8, b"PK placeholder".to_vec(), None, 9));
    docs.push(fixtures::folder(
        9,
        "Synthetic folder",
        pl_format::json::Parent::Root,
    ));
    docs
}

fn every_rm() -> Vec<(String, Vec<u8>)> {
    let mut out = vec![
        ("pen matrix".to_owned(), fixtures::pen_matrix_page(1)),
        ("dense".to_owned(), fixtures::dense_page(2, 20_000)),
        ("typed text".to_owned(), fixtures::typed_text_page(3)),
        ("image".to_owned(), fixtures::image_page(4)),
        ("header only".to_owned(), HEADER.to_vec()),
    ];
    for doc in every_document() {
        out.extend(doc.files.into_iter().filter(|(n, _)| n.ends_with(".rm")));
    }
    out
}

/// The catalogue's block types (R3 §2.3): every one appears in the fixtures.
const CATALOGUE: [u8; 13] = [
    0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x07, 0x08, 0x09, 0x0a, 0x0d, 0x0e, 0x0f,
];

#[test]
fn every_rm_fixture_encodes_to_its_own_bytes() {
    let all = every_rm();
    assert!(all.len() > 50, "the fixtures produce many pages");
    let mut kinds = BTreeSet::new();
    for (name, bytes) in all {
        let file = RmFile::parse(&bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(
            file.encode() == bytes,
            "{name}: parse then encode must give the same bytes"
        );
        // `encode` copies the raw blocks, so the identity above holds by construction. The
        // typed views must also hold every byte: re-encoding a view gives its block exactly.
        for block in file.blocks() {
            let h = block.header();
            kinds.insert(h.kind);
            match block.view() {
                // `encode_block` does not write the 3.27 image blocks (unverified layout).
                Some(BlockView::ImageInfo(_) | BlockView::Image(_)) => {}
                Some(BlockView::Unknown) | None => {
                    panic!("{name}: block {:#04x} has no view", h.kind)
                }
                Some(view) => {
                    let encoded = encode_block(view, h.kind, h.min_version, h.cur_version)
                        .unwrap_or_else(|e| panic!("{name}: block {:#04x}: {e}", h.kind));
                    let mut want = h.len.to_le_bytes().to_vec();
                    want.extend_from_slice(&[0, h.min_version, h.cur_version, h.kind]);
                    want.extend_from_slice(block.raw());
                    assert!(
                        encoded == want,
                        "{name}: block {:#04x} re-encodes from its view",
                        h.kind
                    );
                }
            }
        }
        let scene = file.scene().unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(
            !scene.flags().unresolved_origins,
            "{name}: every origin resolves"
        );
        assert!(!file.is_newer_than_catalogue(), "{name}");
    }
    assert_eq!(
        kinds,
        CATALOGUE.into_iter().collect(),
        "the fixtures cover every catalogued block type"
    );
}

#[test]
fn unknown_blocks_survive_and_a_partial_trailing_block_is_an_error() {
    let mut bytes = fixtures::typed_text_page(3);
    bytes.extend_from_slice(&[3, 0, 0, 0, 0, 1, 1, 0x7e, 0xde, 0xad, 0x01]); // an unknown block type
    let file = RmFile::parse(&bytes).unwrap();
    assert!(file.encode() == bytes);
    assert!(
        file.is_newer_than_catalogue(),
        "an unknown block makes the page read-only (VIEW-12)"
    );
    assert!(file.scene().is_ok());
    // Trailing bytes that are not a whole block: a cut header, or a payload shorter than its
    // length. Lossless passthrough cannot keep a block it cannot frame, so the file is refused.
    for tail in [&[3u8, 0, 0][..], &[5, 0, 0, 0, 0, 1, 1, 0x7e, 0xaa]] {
        let mut cut = bytes.clone();
        cut.extend_from_slice(tail);
        assert!(
            matches!(RmFile::parse(&cut), Err(FormatError::Truncated { .. })),
            "{} trailing bytes",
            tail.len()
        );
    }
}

#[test]
fn untouched_json_passes_through() {
    for doc in every_document() {
        for (name, bytes) in &doc.files {
            if name.ends_with(".metadata") {
                assert!(
                    Metadata::parse(bytes).unwrap().to_bytes() == bytes.as_slice(),
                    "{name}"
                );
            } else if name.ends_with(".content") {
                assert!(
                    Content::parse(bytes).unwrap().to_bytes() == bytes.as_slice(),
                    "{name}"
                );
            }
        }
    }
}

#[test]
fn canonical_indexes_parse_and_serialise_identically() {
    let docs = every_document();
    for schema in [Schema::V3, Schema::V4] {
        let mut entries = Vec::new();
        for doc in &docs {
            let (name, bytes) = fixtures::doc_index(doc, schema);
            let index = Index::parse(&bytes).unwrap();
            assert_eq!(index.serialize(schema), bytes);
            assert_eq!(index.name(schema), name);
            assert!(index.verify_name(&bytes, &name));
            assert_eq!(
                index.lines().len(),
                doc.files.len(),
                "every entry is kept, unknown file types included"
            );
            let size = doc.files.iter().map(|(_, b)| b.len() as u64).sum();
            entries.push((doc.id, name, doc.files.len() as u32, size));
        }
        let (name, bytes) = fixtures::root_index(&entries, schema);
        let root = Index::parse(&bytes).unwrap();
        assert_eq!(root.serialize(schema), bytes);
        assert_eq!(root.name(schema), name);
        assert_eq!(root.lines().len(), docs.len());
    }
}

#[test]
fn rmdoc_keeps_every_entry_in_order() {
    for doc in every_document() {
        let zip = write_rmdoc(&doc.files).unwrap();
        assert!(read_rmdoc(&zip).unwrap() == doc.files);
    }
}

#[test]
fn the_2400_page_document_reads_in_order() {
    let doc = fixtures::pdf_shell(10, b"%PDF-1.7 placeholder".to_vec(), 2400, &[0, 1199, 2399]);
    let content = doc
        .files
        .iter()
        .find(|(n, _)| n.ends_with(".content"))
        .map(|(_, b)| Content::parse(b).unwrap())
        .unwrap();
    let pages = content.pages();
    assert_eq!(pages.len(), 2400);
    assert!(pages.iter().zip(0u32..).all(|(p, i)| p.redir == Some(i)));
    assert_eq!(
        doc.files.iter().filter(|(n, _)| n.ends_with(".rm")).count(),
        3
    );
}
