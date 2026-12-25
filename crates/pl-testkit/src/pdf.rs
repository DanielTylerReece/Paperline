// SPDX-License-Identifier: AGPL-3.0-or-later
//! Synthetic PDFs written with MuPDF's PDF writer (spec §15.2): base-14 Helvetica placeholder text,
//! never a real document. Test support (index CA13): every function panics with its name when
//! MuPDF fails, because a fixture that cannot be built is a broken test. Filled by Task C1.

use mupdf::pdf::{Encryption, PdfDocument, PdfObject, PdfPage, PdfWriteOptions, Permission};
use mupdf::{Font, SimpleFontEncoding};

/// First line of every placeholder page, followed by a space and the 1-based page number.
pub const PLACEHOLDER: &str = "Paperline placeholder text, page";

/// Target of the URI link in [`linked_pdf`]; `.invalid` never resolves (RFC 2606).
pub const LINK_URI: &str = "https://example.invalid/paperline";

const WORDS: [&str; 32] = [
    "cedar", "river", "lantern", "harbor", "meadow", "copper", "willow", "summit", "ember",
    "quartz", "falcon", "tundra", "orchid", "basalt", "glacier", "prairie", "beacon", "canyon",
    "delta", "fjord", "grove", "heron", "island", "juniper", "kelp", "lagoon", "marsh", "nectar",
    "onyx", "pebble", "quill", "reef",
];

/// SplitMix64 (the generator `pl_format::fixtures` uses), so one seed means one output everywhere.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn word(&mut self) -> &'static str {
        WORDS[(self.next() % WORDS.len() as u64) as usize]
    }
}

/// A PDF string literal with `(`, `)` and `\` escaped. Every input here is ASCII.
fn literal(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('(');
    for c in s.chars() {
        if matches!(c, '(' | ')' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push(')');
    out
}

/// One page's content stream: the placeholder line at 14 pt, then seeded word lines at 12 pt.
/// `left` and `top` are the user-space position of the first baseline.
fn page_content(
    n: u32,
    left: f32,
    top: f32,
    width_pt: f32,
    height_pt: f32,
    rng: &mut Rng,
) -> Vec<u8> {
    let lines = (((height_pt - 144.0) / 15.0).floor() as i32 - 1).clamp(0, 40);
    let words_per_line = (((width_pt - 144.0) / 42.0).floor() as i32).max(1);
    let mut s = format!(
        "BT /F1 14 Tf {left:.2} {top:.2} Td {} Tj /F1 12 Tf 15 TL",
        literal(&format!("{PLACEHOLDER} {n}"))
    );
    for _ in 0..lines {
        let words: Vec<&str> = (0..words_per_line).map(|_| rng.word()).collect();
        s.push_str(" T* ");
        s.push_str(&literal(&words.join(" ")));
        s.push_str(" Tj");
    }
    s.push_str(" ET\n");
    s.into_bytes()
}

/// A new document whose one shared resources object maps `/F1` to base-14 Helvetica.
fn new_doc() -> (PdfDocument, PdfObject) {
    let mut doc = PdfDocument::new();
    let font = Font::new("Helvetica").expect("pdf: base-14 Helvetica (mupdf feature base14-fonts)");
    let font_obj = doc
        .add_simple_font(&font, SimpleFontEncoding::Latin)
        .expect("pdf: add Helvetica");
    let mut fonts = doc.new_dict().expect("pdf: font dict");
    fonts.dict_put("F1", font_obj).expect("pdf: /F1");
    let mut resources = doc.new_dict().expect("pdf: resources dict");
    resources.dict_put("Font", fonts).expect("pdf: /Font");
    let resources = doc.add_object(&resources).expect("pdf: resources object");
    (doc, resources)
}

/// Appends a `width_pt` × `height_pt` page that uses the shared resources and draws `content`.
fn add_page(
    doc: &mut PdfDocument,
    resources: &PdfObject,
    width_pt: f32,
    height_pt: f32,
    content: &[u8],
) -> PdfPage {
    let mut page = doc.new_page((width_pt, height_pt)).expect("pdf: new page");
    let mut dict = page.object();
    dict.dict_put(
        "Resources",
        resources.try_clone().expect("pdf: clone resources"),
    )
    .expect("pdf: /Resources");
    page.insert_contents(doc, content, true)
        .expect("pdf: page contents");
    page
}

/// Writer options of every generator: garbage collection with compaction (level 2). MuPDF's `new_page` gives each
/// page its own empty `/Resources` object, which [`add_page`] replaces with the shared one; the collector drops those
/// unreferenced objects and numbers the rest densely, so a page costs exactly a page object and a content stream.
fn write_options() -> PdfWriteOptions {
    let mut options = PdfWriteOptions::default();
    options.set_garbage_level(2);
    options
}

fn bytes(doc: &PdfDocument) -> Vec<u8> {
    let mut out = Vec::new();
    doc.write_to_with_options(&mut out, write_options())
        .expect("pdf: write");
    out
}

/// `pages` pages of placeholder text, `width_pt` × `height_pt`, Helvetica, 72 pt margins.
pub fn text_pdf(pages: u32, width_pt: f32, height_pt: f32, seed: u64) -> Vec<u8> {
    let (mut doc, resources) = new_doc();
    let mut rng = Rng(seed);
    for n in 1..=pages {
        let content = page_content(n, 72.0, height_pt - 72.0, width_pt, height_pt, &mut rng);
        add_page(&mut doc, &resources, width_pt, height_pt, &content);
    }
    bytes(&doc)
}

/// Four 612×792 pt pages with `/CropBox [36 48 576 744]` and `/Rotate` 0, 90, 180 and 270. The
/// boxes are written into the page dictionaries directly, so their meaning is plain PDF.
pub fn rotated_cropped_pdf(seed: u64) -> Vec<u8> {
    let (mut doc, resources) = new_doc();
    let mut rng = Rng(seed);
    for (i, rotate) in [0, 90, 180, 270].into_iter().enumerate() {
        // Text starts inside the crop box (x 36..576, y 48..744), 36 pt in from its corner.
        let content = page_content(i as u32 + 1, 72.0, 708.0, 540.0, 696.0, &mut rng);
        let page = add_page(&mut doc, &resources, 612.0, 792.0, &content);
        let mut dict = page.object();
        let crop = doc
            .new_object_from_str("[36 48 576 744]")
            .expect("pdf: crop box");
        dict.dict_put("CropBox", crop).expect("pdf: /CropBox");
        dict.dict_put("Rotate", PdfObject::new_int(rotate).expect("pdf: int"))
            .expect("pdf: /Rotate");
    }
    bytes(&doc)
}

/// `pages` pages of 445×594 pt, the size of a tablet-generated EPUB PDF (research note R3 §4.2).
pub fn epub_style_pdf(pages: u32, seed: u64) -> Vec<u8> {
    text_pdf(pages, 445.0, 594.0, seed)
}

/// Three text pages; the first carries an internal link to page index 2 and a URI link.
pub fn linked_pdf(seed: u64) -> Vec<u8> {
    let (mut doc, resources) = new_doc();
    let mut rng = Rng(seed);
    let mut pages = Vec::new();
    for n in 1..=3 {
        let content = page_content(n, 72.0, 720.0, 612.0, 792.0, &mut rng);
        pages.push(add_page(&mut doc, &resources, 612.0, 792.0, &content));
    }
    let target = pages[2]
        .object()
        .as_indirect()
        .expect("pdf: page 3 object number");
    assert!(target > 0, "pdf: page objects are indirect");
    let internal = format!(
        "<< /Type /Annot /Subtype /Link /Rect [72 560 300 590] /Border [0 0 0] /Dest [{target} 0 R /Fit] >>"
    );
    let uri = format!(
        "<< /Type /Annot /Subtype /Link /Rect [72 600 300 630] /Border [0 0 0] /A << /S /URI /URI {} >> >>",
        literal(LINK_URI)
    );
    let mut annots = doc.new_array().expect("pdf: annots");
    for src in [internal, uri] {
        let obj = doc.new_object_from_str(&src).expect("pdf: link annotation");
        annots
            .array_push(doc.add_object(&obj).expect("pdf: add annotation"))
            .expect("pdf: push");
    }
    pages[0]
        .object()
        .dict_put("Annots", annots)
        .expect("pdf: /Annots");
    bytes(&doc)
}

/// Two text pages encrypted with AES-256; user and owner password are both `password`.
///
/// Writing it is AES use, and MuPDF builds its AES tables on the process's first AES use with no
/// lock. In a test binary the nightly runs under ThreadSanitizer, start a pool first: create (or
/// start and drop) a `pl_render::pool::RenderPool` on the calling thread before this call. Its
/// one-time preparation builds the tables (G15); otherwise two test threads that call this at
/// once race on them (G47).
pub fn encrypted_pdf(password: &str, seed: u64) -> Vec<u8> {
    let (mut doc, resources) = new_doc();
    let mut rng = Rng(seed);
    for n in 1..=2 {
        let content = page_content(n, 72.0, 720.0, 612.0, 792.0, &mut rng);
        add_page(&mut doc, &resources, 612.0, 792.0, &content);
    }
    let mut options = write_options();
    options
        .set_encryption(Encryption::Aes256)
        .set_user_password(password)
        .set_owner_password(password)
        .set_permissions(Permission::all());
    let mut out = Vec::new();
    doc.write_to_with_options(&mut out, options)
        .expect("pdf: write encrypted");
    out
}
