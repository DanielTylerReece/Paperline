// SPDX-License-Identifier: AGPL-3.0-or-later
//! PDF and EPUB document shells around caller-supplied payload bytes (R3 §1.3, §4; R2 §4.3).

use super::rng::Rng;
use super::{FixtureDoc, json, page};
use crate::ids::{DocId, PageId};
use crate::json::Parent;
use std::collections::BTreeSet;

fn paged_content(spec: &json::ContentSpec<'_>, pages: &[PageId], legacy: bool) -> Vec<u8> {
    if legacy {
        return json::content_v1(spec, pages);
    }
    let digits = json::key_digits(pages.len()).max(2); // PDF keys are 3 characters (R3 §1.3.4)
    let records: Vec<json::PageRec> = pages
        .iter()
        .enumerate()
        .map(|(i, p)| json::PageRec {
            id: *p,
            idx: json::idx_key(i, digits),
            template: "Blank",
            redir: u32::try_from(i).ok(),
            deleted: false,
        })
        .collect();
    json::content_v2(spec, &records)
}

pub(crate) fn pdf_doc(
    seed: u64,
    pdf_bytes: Vec<u8>,
    pages: u32,
    annotated: &[u32],
    parent: Parent,
    pinned: bool,
) -> FixtureDoc {
    let mut rng = Rng::new(seed);
    let id = DocId(rng.uuid());
    let legacy = seed % 4 == 3;
    let name = json::name(&mut rng, "Paper");
    let times = json::times(&mut rng);
    let page_ids: Vec<PageId> = (0..pages).map(|_| PageId(rng.uuid())).collect();
    let title = format!("Synthetic Paper {:04}", seed % 10_000);
    let spec = json::ContentSpec {
        file_type: "pdf",
        original: i64::from(pages),
        tags: json::TagForm::from_seed(seed),
        title: Some(&title),
        size: pdf_bytes.len() as u64,
        at: times.1,
    };
    let meta = json::Meta {
        name: &name,
        kind: "DocumentType",
        parent,
        times,
        pinned,
        document: true,
        legacy,
    };
    let mut files = vec![
        (
            format!("{}.content", id.0),
            paged_content(&spec, &page_ids, legacy),
        ),
        (format!("{}.metadata", id.0), json::metadata(&meta)),
        (
            format!("{}.pagedata", id.0),
            "Blank\n".repeat(page_ids.len()).into_bytes(),
        ),
        (format!("{}.pdf", id.0), pdf_bytes),
    ];
    for p in annotated.iter().copied().collect::<BTreeSet<u32>>() {
        if let Some(page) = page_ids.get(p as usize) {
            files.push((
                format!("{}/{}.rm", id.0, page.0),
                page::annotated_page(&mut rng),
            ));
        }
    }
    FixtureDoc { id, files }
}

pub(crate) fn epub_doc(
    seed: u64,
    epub_bytes: Vec<u8>,
    generated_pdf: Option<Vec<u8>>,
    pages: u32,
    parent: Parent,
    pinned: bool,
) -> FixtureDoc {
    let mut rng = Rng::new(seed);
    let id = DocId(rng.uuid());
    let legacy = seed % 4 == 3;
    let name = json::name(&mut rng, "Book");
    let times = json::times(&mut rng);
    let meta = json::Meta {
        name: &name,
        kind: "DocumentType",
        parent,
        times,
        pinned,
        document: true,
        legacy,
    };
    let (content, pagedata) = match &generated_pdf {
        // Not yet opened on the tablet: no pages, no generated PDF (R2 §4.3, W19).
        None => (json::content_upload("epub"), b"\n".to_vec()),
        Some(pdf) => {
            let page_ids: Vec<PageId> = (0..pages).map(|_| PageId(rng.uuid())).collect();
            let title = format!("Synthetic Book {:04}", seed % 10_000);
            let spec = json::ContentSpec {
                file_type: "epub",
                original: i64::from(pages),
                tags: json::TagForm::from_seed(seed),
                title: Some(&title),
                size: (epub_bytes.len() + pdf.len()) as u64,
                at: times.1,
            };
            (
                paged_content(&spec, &page_ids, legacy),
                "Blank\n".repeat(page_ids.len()).into_bytes(),
            )
        }
    };
    let mut files = vec![
        (format!("{}.content", id.0), content),
        (format!("{}.metadata", id.0), json::metadata(&meta)),
        (format!("{}.pagedata", id.0), pagedata),
        (format!("{}.epub", id.0), epub_bytes),
    ];
    if let Some(pdf) = generated_pdf {
        files.push((format!("{}.pdf", id.0), pdf));
    }
    FixtureDoc { id, files }
}
