// SPDX-License-Identifier: AGPL-3.0-or-later
//! Task C4: text, search and links from real MuPDF pages, in page units (VIEW-09, VIEW-10, VIEW-15).

use std::sync::Arc;
use std::time::Duration;

use crossbeam_channel::bounded;
use pl_render::geom::{DocKey, UNITS_PER_PT};
use pl_render::pool::{RenderEvent, RenderPool};
use pl_render::text::{LinkTarget, PageLink, PageText, Quad};
use pl_testkit::pdf;

const DOC: DocKey = DocKey(3);

fn open(
    bytes: Vec<u8>,
) -> (
    tempfile::TempDir,
    RenderPool,
    crossbeam_channel::Receiver<RenderEvent>,
) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.pdf");
    std::fs::write(&path, bytes).unwrap();
    let (tx, rx) = bounded(64);
    let pool = RenderPool::new(2, 32 << 20, tx);
    pool.open(DOC, path, None);
    (dir, pool, rx)
}

fn text_of(
    pool: &RenderPool,
    rx: &crossbeam_channel::Receiver<RenderEvent>,
    page: u32,
) -> Arc<PageText> {
    pool.request_text(DOC, page, 1);
    loop {
        match rx.recv_timeout(Duration::from_secs(20)).unwrap() {
            RenderEvent::Text { page: p, text, .. } if p == page => return text,
            RenderEvent::PageError { reason, .. } => panic!("{reason}"),
            _ => {}
        }
    }
}

/// The quads of a search and whether hits were left out.
fn search_hits(
    pool: &RenderPool,
    rx: &crossbeam_channel::Receiver<RenderEvent>,
    needle: &str,
) -> (Vec<Quad>, bool) {
    pool.request_search(DOC, 0, needle.to_owned(), 1);
    loop {
        match rx.recv_timeout(Duration::from_secs(20)).unwrap() {
            RenderEvent::SearchHits {
                quads, truncated, ..
            } => return (quads, truncated),
            RenderEvent::PageError { reason, .. } => panic!("{reason}"),
            _ => {}
        }
    }
}

/// The quads of a search that must not have been cut short.
fn search(
    pool: &RenderPool,
    rx: &crossbeam_channel::Receiver<RenderEvent>,
    needle: &str,
) -> Vec<Quad> {
    let (quads, truncated) = search_hits(pool, rx, needle);
    assert!(!truncated, "an ordinary search is not truncated");
    quads
}

fn links_of(pool: &RenderPool, rx: &crossbeam_channel::Receiver<RenderEvent>) -> Vec<PageLink> {
    pool.request_links(DOC, 0);
    loop {
        match rx.recv_timeout(Duration::from_secs(20)).unwrap() {
            RenderEvent::Links { links, .. } => return links,
            RenderEvent::PageError { reason, .. } => panic!("{reason}"),
            _ => {}
        }
    }
}

#[test]
fn copy_hit_and_selection_on_a_real_page() {
    let (_d, pool, rx) = open(pdf::text_pdf(1, 612.0, 792.0, 1));
    let t = text_of(&pool, &rx, 0);
    let all = t.copy(0, t.char_count() - 1);
    assert!(
        all.starts_with(&format!("{} 1\n", pdf::PLACEHOLDER)),
        "{:?}",
        &all[..40.min(all.len())]
    );
    // The placeholder starts 72 pt from the left and its baseline 72 pt from the top.
    let page_w = 612.0 * UNITS_PER_PT;
    let x = 72.0 * UNITS_PER_PT - page_w / 2.0 + 3.0;
    let y = 72.0 * UNITS_PER_PT - 10.0;
    assert_eq!(
        t.hit(x, y),
        Some(0),
        "the first character sits where the PDF put it, in page units"
    );
    assert_eq!(t.selection_quads(0, 8).len(), 1);
    assert_eq!(t.copy(0, 8), "Paperline");
}

#[test]
fn search_quads_are_case_insensitive_and_inside_the_page() {
    let (_d, pool, rx) = open(pdf::text_pdf(1, 612.0, 792.0, 1));
    let quads = search(&pool, &rx, "PLACEHOLDER");
    assert_eq!(quads.len(), 1);
    let half = 612.0 * UNITS_PER_PT / 2.0;
    assert!(
        quads[0]
            .p
            .chunks(2)
            .all(|c| c[0] >= -half && c[0] <= half && c[1] >= 0.0 && c[1] <= 792.0 * UNITS_PER_PT)
    );
}

#[test]
fn an_empty_needle_or_one_with_a_nul_finds_nothing_without_an_error() {
    let (_d, pool, rx) = open(pdf::text_pdf(1, 612.0, 792.0, 1));
    assert!(search(&pool, &rx, "").is_empty());
    assert!(search(&pool, &rx, "Paper\0line").is_empty());
    assert_eq!(
        search(&pool, &rx, "paperline").len(),
        1,
        "the worker still answers"
    );
}

#[test]
fn links_become_page_and_uri_targets_in_page_units() {
    let (_d, pool, rx) = open(pdf::linked_pdf(1));
    let links = links_of(&pool, &rx);
    assert_eq!(links.len(), 2);
    let uri = links
        .iter()
        .find(|l| matches!(l.target, LinkTarget::Uri(_)))
        .unwrap();
    assert_eq!(uri.target, LinkTarget::Uri(pdf::LINK_URI.to_owned()));
    // User space [72 600 300 630] on a 792 pt page = fz y 162..192 pt.
    assert!(
        (uri.rect.y - 162.0 * UNITS_PER_PT).abs() < 1.0
            && (uri.rect.h - 30.0 * UNITS_PER_PT).abs() < 1.0,
        "{:?}",
        uri.rect
    );
    assert!((uri.rect.x - (72.0 * UNITS_PER_PT - 612.0 * UNITS_PER_PT / 2.0)).abs() < 1.0);
    assert!(links.iter().any(|l| l.target == LinkTarget::Page(2)));
}

/// One blank 612 × 792 pt page whose `/Annots` are these annotation dictionaries (PDF source).
fn pdf_with_annotations(annots: &[String]) -> Vec<u8> {
    use mupdf::pdf::PdfDocument;
    let mut doc = PdfDocument::new();
    let page = doc.new_page((612.0, 792.0)).unwrap();
    let mut array = doc.new_array().unwrap();
    for src in annots {
        let obj = doc.new_object_from_str(src).unwrap();
        array.array_push(doc.add_object(&obj).unwrap()).unwrap();
    }
    page.object().dict_put("Annots", array).unwrap();
    let mut out = Vec::new();
    doc.write_to(&mut out).unwrap();
    out
}

#[test]
fn only_web_and_mail_links_and_pages_inside_the_document_survive() {
    // Each link gets its own 30 pt band, so the survivors can be told apart by position too.
    // A /URI written as a UTF-16BE text string reaches the filter decoded, any code point
    // included: MuPDF decodes it (pdf-link.c), mupdf-rs passes it on.
    let utf16 = |uri: &str| {
        let hex: String = uri.encode_utf16().map(|u| format!("{u:04X}")).collect();
        format!("/A << /S /URI /URI <FEFF{hex}> >>")
    };
    let actions = [
        "/A << /S /URI /URI (javascript:void 0) >>".to_owned(),
        "/A << /S /URI /URI (file:///etc/hostname) >>".to_owned(),
        "/A << /S /URI /URI (paperline-made-up-scheme:x) >>".to_owned(),
        "/A << /S /URI /URI (https://example.invalid/a\\nb) >>".to_owned(), // a newline inside
        "/A << /S /URI /URI (HTTPS://example.invalid/upper) >>".to_owned(),
        "/A << /S /URI /URI (mailto:someone@example.invalid) >>".to_owned(),
        "/A << /S /URI /URI (no-scheme-here) >>".to_owned(),
        "/Dest [99 /Fit]".to_owned(), // page 100 of a one-page document
        utf16("https://example.invalid/\u{202e}gpj.exe"), // a right-to-left override
        utf16("https://example.invalid/\u{85}x"), // a C1 control (NEL)
        utf16("https://example.invalid/utf16"),
    ];
    let annots: Vec<String> = actions
        .iter()
        .enumerate()
        .map(|(i, action)| {
            let y = 700 - 40 * i as i32;
            format!(
                "<< /Type /Annot /Subtype /Link /Rect [72 {y} 300 {}] /Border [0 0 0] {action} >>",
                y + 30
            )
        })
        .collect();
    let (_d, pool, rx) = open(pdf_with_annotations(&annots));
    let links = links_of(&pool, &rx);
    let targets: Vec<&LinkTarget> = links.iter().map(|l| &l.target).collect();
    assert_eq!(
        targets,
        vec![
            &LinkTarget::Uri("HTTPS://example.invalid/upper".to_owned()),
            &LinkTarget::Uri("mailto:someone@example.invalid".to_owned()),
            &LinkTarget::Uri("https://example.invalid/utf16".to_owned()),
        ]
    );
    // The HTTPS link is the fifth annotation: user y 540..570 = fz y 222..252 pt.
    assert!(
        (links[0].rect.y - 222.0 * UNITS_PER_PT).abs() < 1.0,
        "{:?}",
        links[0].rect
    );
}

#[test]
fn text_on_a_rotated_cropped_page_stays_inside_the_rotated_box() {
    let (_d, pool, rx) = open(pdf::rotated_cropped_pdf(1));
    let t = text_of(&pool, &rx, 1); // /Rotate 90: 696 × 540 pt displayed
    assert!(t.char_count() > 30);
    let (w, h) = (696.0 * UNITS_PER_PT, 540.0 * UNITS_PER_PT);
    for i in 0..t.char_count() {
        for q in t.selection_quads(i, i) {
            assert!(q.p.chunks(2).all(|c| c[0] >= -w / 2.0 - 1.0
                && c[0] <= w / 2.0 + 1.0
                && c[1] >= -1.0
                && c[1] <= h + 1.0));
        }
    }
    assert!(t.copy(0, t.char_count() - 1).starts_with(pdf::PLACEHOLDER));
}

#[test]
fn hit_and_selection_follow_text_that_runs_down_a_rotated_page() {
    let (_d, pool, rx) = open(pdf::rotated_cropped_pdf(1));
    let t = text_of(&pool, &rx, 1);
    // The placeholder line runs down the page; its first word's quads are one column.
    let word = t.selection_quads(0, 8);
    assert_eq!(word.len(), 1, "one quad for 'Paperline'");
    let p = word[0].p;
    let (xs, ys): (Vec<f32>, Vec<f32>) = p.chunks(2).map(|c| (c[0], c[1])).unzip();
    let (x0, x1) = (
        xs.iter().copied().fold(f32::INFINITY, f32::min),
        xs.iter().copied().fold(f32::NEG_INFINITY, f32::max),
    );
    let (y0, y1) = (
        ys.iter().copied().fold(f32::INFINITY, f32::min),
        ys.iter().copied().fold(f32::NEG_INFINITY, f32::max),
    );
    assert!(
        y1 - y0 > 2.0 * (x1 - x0),
        "the word is taller than wide: {p:?}"
    );
    // Points inside the word hit its characters, further down the page further along the word.
    let near = t.hit((x0 + x1) / 2.0, y0 + (y1 - y0) * 0.1).unwrap();
    let far = t.hit((x0 + x1) / 2.0, y0 + (y1 - y0) * 0.9).unwrap();
    assert!(near < far && far <= 8, "{near} {far}");
    // The next line sits to the left over the same stretch of the page: a point on its first
    // word hits that word, not the placeholder line.
    let all = t.copy(0, t.char_count() - 1);
    let second = all.chars().position(|c| c == '\n').unwrap() as u32;
    let q = t.selection_quads(second, second + 2);
    assert_eq!(q.len(), 1);
    let (cx, cy) = (
        q[0].p.chunks(2).map(|c| c[0]).sum::<f32>() / 4.0,
        q[0].p.chunks(2).map(|c| c[1]).sum::<f32>() / 4.0,
    );
    assert!(cx < x0, "the second line is left of the first");
    let hit = t.hit(cx, cy).unwrap();
    assert!(
        (second..=second + 2).contains(&hit),
        "{hit} not in {second}..={}",
        second + 2
    );
}

#[test]
fn text_outside_the_crop_box_or_clipped_away_is_neither_text_nor_a_search_hit() {
    use mupdf::pdf::PdfDocument;
    let mut doc = PdfDocument::new();
    let mut page = doc.new_page((612.0, 792.0)).unwrap();
    let resources = doc
        .new_object_from_str(
            "<< /Font << /F1 << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> >> >>",
        )
        .unwrap();
    page.object().dict_put("Resources", resources).unwrap();
    let crop = doc.new_object_from_str("[0 0 300 300]").unwrap();
    page.object().dict_put("CropBox", crop).unwrap();
    // One word inside the crop box, one outside it, one inside it but under a 1 pt clip.
    let content = b"BT /F1 12 Tf 72 100 Td (Visible) Tj ET \
        BT /F1 12 Tf 72 700 Td (Offpage) Tj ET \
        q 0 0 1 1 re W n BT /F1 12 Tf 72 200 Td (Clipped) Tj ET Q";
    page.insert_contents(&mut doc, content, true).unwrap();
    let mut bytes = Vec::new();
    doc.write_to(&mut bytes).unwrap();

    let (_d, pool, rx) = open(bytes);
    let t = text_of(&pool, &rx, 0);
    assert_eq!(t.copy(0, t.char_count() - 1), "Visible");
    assert!(search(&pool, &rx, "offpage").is_empty());
    assert!(search(&pool, &rx, "clipped").is_empty());
    assert_eq!(search(&pool, &rx, "VISIBLE").len(), 1);
}

#[test]
fn a_search_past_512_quads_keeps_whole_hits_and_says_it_was_truncated() {
    use mupdf::pdf::PdfDocument;
    // 2 pt Helvetica on a 2.5 pt leading: "a b", then 300 lines of "b a". Searching "a b" finds
    // one hit inside the first line (one quad) and one across every later line break (two quads,
    // one per line): 1 + 2 × 299 = 599 quads, more than the 512 a search keeps.
    let mut content = String::from("BT /F1 2 Tf 2.5 TL 20 780 Td (a b) Tj");
    for _ in 0..300 {
        content.push_str(" T* (b a) Tj");
    }
    content.push_str(" ET");
    let mut doc = PdfDocument::new();
    let mut page = doc.new_page((612.0, 792.0)).unwrap();
    let resources = doc
        .new_object_from_str(
            "<< /Font << /F1 << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> >> >>",
        )
        .unwrap();
    page.object().dict_put("Resources", resources).unwrap();
    page.insert_contents(&mut doc, content.as_bytes(), true)
        .unwrap();
    let mut bytes = Vec::new();
    doc.write_to(&mut bytes).unwrap();

    let (_d, pool, rx) = open(bytes);
    let (quads, truncated) = search_hits(&pool, &rx, "a b");
    assert!(truncated);
    // Whole hits only: the one-quad hit and 255 two-quad hits (511 quads); the 256th two-quad hit
    // would pass 512 and is left out with every later one, never cut in half.
    assert_eq!(quads.len(), 511);
    let top = |q: &Quad| q.p[1];
    for pair in quads[1..].chunks(2) {
        assert!(
            top(&pair[1]) > top(&pair[0]),
            "each kept pair spans a line break"
        );
    }
    // A search with fewer quads than the cap on the same page is complete.
    let (few, cut) = search_hits(&pool, &rx, "b a");
    assert!(
        !cut && few.len() <= 512 && !few.is_empty(),
        "{} {cut}",
        few.len()
    );
}
