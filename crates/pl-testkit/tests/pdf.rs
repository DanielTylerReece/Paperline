// SPDX-License-Identifier: AGPL-3.0-or-later
//! Task C1: MuPDF renders and extracts base-14 text, and every synthetic PDF has the shape the
//! render tests rely on. Without mupdf's `base14-fonts` feature the dark-pixel counts read 0
//! (spike #1), which is what makes the pixel checks discriminating.

use mupdf::{Colorspace, Document, Matrix, Rect, TextPageFlags};
use pl_testkit::pdf;

const PDF: &str = "application/pdf";

fn open(bytes: &[u8]) -> Document {
    // `Document::from_bytes` is deprecated at the pin (clippy -D warnings); this is its new name.
    Document::from_copied_bytes(bytes, PDF).expect("MuPDF opens the synthetic PDF")
}

/// The first text line of page `n`: its bounds (fz page space, points) and its characters.
fn first_line(doc: &Document, n: i32) -> (Rect, String) {
    let page = doc.load_page(n).unwrap();
    let text = page.to_text_page(TextPageFlags::empty()).unwrap();
    for block in text.blocks() {
        if let Some(line) = block.lines().next() {
            let s: String = line.chars().filter_map(|c| c.char()).collect();
            return (line.bounds(), s);
        }
    }
    panic!("page {n} has no text line");
}

/// Pixels darker than mid-grey inside `area` (points) when page `n` renders at 2x (144 dpi).
fn dark_pixels_in(doc: &Document, n: i32, area: Rect) -> (usize, usize) {
    let page = doc.load_page(n).unwrap();
    let pix = page
        .to_pixmap(
            &Matrix::new_scale(2.0, 2.0),
            &Colorspace::device_rgb(),
            false,
            true,
        )
        .unwrap();
    let (w, h) = (pix.width() as usize, pix.height() as usize);
    let n_comp = usize::from(pix.n());
    let stride = pix.stride() as usize;
    let samples = pix.samples();
    let (x0, y0) = (
        (area.x0 * 2.0).max(0.0) as usize,
        (area.y0 * 2.0).max(0.0) as usize,
    );
    let (x1, y1) = (
        ((area.x1 * 2.0) as usize).min(w),
        ((area.y1 * 2.0) as usize).min(h),
    );
    let mut dark = 0;
    for y in y0..y1 {
        for x in x0..x1 {
            if samples[y * stride + x * n_comp] < 128 {
                dark += 1;
            }
        }
    }
    (dark, (x1 - x0) * (y1 - y0))
}

#[test]
fn base14_helvetica_text_renders_as_pixels() {
    let doc = open(&pdf::text_pdf(1, 612.0, 792.0, 1));
    let (bounds, _) = first_line(&doc, 0);
    let (dark, area) = dark_pixels_in(&doc, 0, bounds);
    assert!(area > 0, "the placeholder line has an area");
    assert!(
        dark * 20 > area,
        "at least 5 % of the line's box is ink: {dark} of {area}"
    );
    let blank = Rect::new(0.0, 0.0, 612.0, 60.0); // above the 72 pt top margin
    assert_eq!(
        dark_pixels_in(&doc, 0, blank).0,
        0,
        "nothing is drawn in the top margin"
    );
}

#[test]
fn structured_text_extraction_returns_the_placeholder() {
    let doc = open(&pdf::text_pdf(3, 612.0, 792.0, 1));
    assert_eq!(doc.page_count().unwrap(), 3);
    for n in 0..3 {
        let (_, line) = first_line(&doc, n);
        assert_eq!(line, format!("{} {}", pdf::PLACEHOLDER, n + 1));
    }
}

#[test]
fn text_pdf_is_deterministic_and_seeded() {
    assert_eq!(
        pdf::text_pdf(2, 612.0, 792.0, 9),
        pdf::text_pdf(2, 612.0, 792.0, 9)
    );
    assert_ne!(
        pdf::text_pdf(2, 612.0, 792.0, 9),
        pdf::text_pdf(2, 612.0, 792.0, 10)
    );
}

#[test]
fn a_2400_page_pdf_builds_quickly_and_opens_lazily() {
    let start = std::time::Instant::now();
    let bytes = pdf::text_pdf(2400, 612.0, 792.0, 3);
    let built = start.elapsed();
    let doc = open(&bytes);
    assert_eq!(doc.page_count().unwrap(), 2400);
    assert_eq!(
        first_line(&doc, 2399).1,
        format!("{} 2400", pdf::PLACEHOLDER)
    );
    // Debug-build MuPDF; the generous bound only catches a quadratic builder.
    assert!(built.as_secs() < 30, "2,400 pages took {built:?}");
}

#[test]
fn rotated_and_cropped_pages_report_the_rotated_crop_box() {
    let doc = open(&pdf::rotated_cropped_pdf(1));
    assert_eq!(doc.page_count().unwrap(), 4);
    let expected = [
        (540.0, 696.0),
        (696.0, 540.0),
        (540.0, 696.0),
        (696.0, 540.0),
    ];
    for (n, (w, h)) in expected.iter().enumerate() {
        let b = doc.load_page(n as i32).unwrap().bounds().unwrap();
        assert!(
            ((b.x1 - b.x0) - w).abs() < 0.01 && ((b.y1 - b.y0) - h).abs() < 0.01,
            "page {n}: {b:?}"
        );
        let (_, line) = first_line(&doc, n as i32);
        assert_eq!(
            line,
            format!("{} {}", pdf::PLACEHOLDER, n + 1),
            "text inside the crop box"
        );
    }
}

#[test]
fn epub_style_pages_are_445_by_594_points() {
    let doc = open(&pdf::epub_style_pdf(5, 1));
    assert_eq!(doc.page_count().unwrap(), 5);
    let b = doc.load_page(4).unwrap().bounds().unwrap();
    assert!(
        ((b.x1 - b.x0) - 445.0).abs() < 0.01 && ((b.y1 - b.y0) - 594.0).abs() < 0.01,
        "{b:?}"
    );
}

#[test]
fn linked_pdf_has_one_internal_and_one_uri_link() {
    let doc = open(&pdf::linked_pdf(1));
    let page = doc.load_page(0).unwrap();
    let links: Vec<_> = page.links().unwrap().collect();
    assert_eq!(links.len(), 2, "two links on the first page");
    let internal = links
        .iter()
        .find(|l| l.dest.is_some())
        .expect("an internal link");
    assert_eq!(internal.dest.unwrap().loc.page_number, 2);
    let uri = links.iter().find(|l| l.dest.is_none()).expect("a URI link");
    assert_eq!(uri.uri, pdf::LINK_URI);
}

#[test]
fn encrypted_pdf_needs_its_password() {
    let bytes = pdf::encrypted_pdf("synthetic-pass", 1);
    let mut doc = open(&bytes);
    assert!(doc.needs_password().unwrap());
    assert!(!doc.authenticate("wrong").unwrap());
    assert!(doc.authenticate("synthetic-pass").unwrap());
    assert_eq!(first_line(&doc, 0).1, format!("{} 1", pdf::PLACEHOLDER));
}
