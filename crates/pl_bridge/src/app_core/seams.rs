// SPDX-License-Identifier: AGPL-3.0-or-later
//! Test seams for the C++ and QML tests (feature `test-seams`, CMake `PAPERLINE_TEST_SEAMS`): view
//! state overrides and a synthetic library. Nothing here opens a network connection.
use std::collections::BTreeMap;
use std::sync::Mutex;

use arc_swap::ArcSwapOption;

static SYNC: ArcSwapOption<serde_json::Value> = ArcSwapOption::const_empty();
static DEVICE: ArcSwapOption<serde_json::Value> = ArcSwapOption::const_empty();
static SETTINGS: ArcSwapOption<serde_json::Value> = ArcSwapOption::const_empty();
static CANVAS: ArcSwapOption<serde_json::Value> = ArcSwapOption::const_empty();
static PAIRING: ArcSwapOption<serde_json::Value> = ArcSwapOption::const_empty();
/// `DocumentSession` overrides by document id (CR-E14-2), at most [`MAX_SESSION_OVERRIDES`].
static SESSIONS: Mutex<BTreeMap<String, serde_json::Value>> = Mutex::new(BTreeMap::new());
/// What a test override wakes; a listener that answers `false` is dropped (a session that went).
type Listener = Box<dyn Fn() -> bool + Send + Sync>;
static LISTENERS: Mutex<Vec<Listener>> = Mutex::new(Vec::new());

/// Documents with a session override at once (a test overrides one or two).
pub(crate) const MAX_SESSION_OVERRIDES: usize = 64;

/// The `SyncStatus` override (E4 defines the fields), if a test set one.
pub(crate) fn sync_override() -> Option<serde_json::Value> {
    SYNC.load_full().map(|v| (*v).clone())
}

/// The `DeviceController` override (E9 defines the fields), if a test set one.
pub(crate) fn device_override() -> Option<serde_json::Value> {
    DEVICE.load_full().map(|v| (*v).clone())
}

/// The `SettingsModel` override (E3 applies `loadError`, `saveError`, `saveErrorReason`; E8's
/// tests show the settings-file notices with it), if a test set one.
pub(crate) fn settings_override() -> Option<serde_json::Value> {
    SETTINGS.load_full().map(|v| (*v).clone())
}

/// The canvas override (E11 reads `pagePartial`, so E14's test can show the over-budget notice without a 24 MiB
/// page), if a test set one.
#[allow(dead_code, reason = "read by CanvasBackend::page_partial (Task E11)")]
pub(crate) fn canvas_override() -> Option<serde_json::Value> {
    CANVAS.load_full().map(|v| (*v).clone())
}

/// The `PairingController` override (E7 fix round 1: `pairing.rs` defines the fields), if a test set
/// one.
pub(crate) fn pairing_override() -> Option<serde_json::Value> {
    PAIRING.load_full().map(|v| (*v).clone())
}

/// The `DocumentSession` override of document `doc` (its id as `DocId` displays it), if a test set one (CR-E14-2:
/// `logic::session::apply_session_override` applies it).
#[allow(
    dead_code,
    reason = "read by DocumentSession's drain in test-seams builds"
)]
pub(crate) fn session_override(doc: &str) -> Option<serde_json::Value> {
    SESSIONS.lock().ok()?.get(doc).cloned()
}

/// Sets (`Some`) or clears (`None`) the override of document `doc`, then wakes every listener, so every open session
/// shows it. `false` when seams are off, or for a new document while [`MAX_SESSION_OVERRIDES`] are set.
pub(crate) fn set_session_override(doc: &str, json: Option<serde_json::Value>) -> bool {
    if !cfg!(feature = "test-seams") {
        return false;
    }
    {
        let Ok(mut map) = SESSIONS.lock() else {
            return false;
        };
        match json {
            Some(value) => {
                if !map.contains_key(doc) && map.len() >= MAX_SESSION_OVERRIDES {
                    return false;
                }
                map.insert(doc.to_owned(), value);
            }
            None => {
                map.remove(doc);
            }
        }
    }
    notify();
    true
}

/// Calls `f` whenever a test changes an override.
pub(crate) fn on_override(f: Box<dyn Fn() + Send + Sync>) {
    on_override_while(Box::new(move || {
        f();
        true
    }));
}

/// Calls `f` whenever a test changes an override, until it answers `false` (then it is dropped).
pub(crate) fn on_override_while(f: Listener) {
    if let Ok(mut l) = LISTENERS.lock() {
        l.push(f);
    }
}

/// Wakes every listener, dropping those that are done.
fn notify() {
    if let Ok(mut l) = LISTENERS.lock() {
        l.retain(|f| f());
    }
}

/// Sets an override from JSON text; `false` when seams are off or the text is not a JSON object.
pub(crate) fn set_override(which: Which, json: &str) -> bool {
    if !cfg!(feature = "test-seams") {
        return false;
    }
    let Ok(value @ serde_json::Value::Object(_)) = serde_json::from_str::<serde_json::Value>(json)
    else {
        return false;
    };
    match which {
        Which::Sync => SYNC.store(Some(std::sync::Arc::new(value))),
        Which::Device => DEVICE.store(Some(std::sync::Arc::new(value))),
        Which::Settings => SETTINGS.store(Some(std::sync::Arc::new(value))),
        Which::Canvas => CANVAS.store(Some(std::sync::Arc::new(value))),
        Which::Pairing => PAIRING.store(Some(std::sync::Arc::new(value))),
    }
    notify();
    true
}

/// Which override.
#[derive(Clone, Copy)]
pub(crate) enum Which {
    Sync,
    Device,
    Settings,
    Canvas,
    Pairing,
}

/// A small synthetic PDF: `pages` pages of `width_pt` × `height_pt`, a grey bar near the bottom,
/// optional Helvetica text "Paperline seam page <n>" (base-14, not embedded) and, on page 1,
/// optional links (an `https://example.org/paperline` URI and a jump to the last page).
#[cfg(any(test, feature = "test-seams"))]
pub(crate) fn synthetic_pdf(
    pages: u32,
    width_pt: f32,
    height_pt: f32,
    text: bool,
    links: bool,
) -> Vec<u8> {
    let n = pages.max(1);
    let mut objs: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        format!(
            "<< /Type /Pages /Kids [{}] /Count {n} >>",
            (0..n)
                .map(|i| format!("{} 0 R", 4 + 2 * i))
                .collect::<Vec<_>>()
                .join(" ")
        ),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
    ];
    let last = 4 + 2 * (n - 1);
    for i in 0..n {
        let mut content = format!("0.85 g 36 36 {:.1} 24 re f\n", width_pt - 72.0);
        if text {
            content.push_str(&format!(
                "0 g BT /F1 18 Tf 48 {:.1} Td (Paperline seam page {}) Tj ET\n",
                height_pt - 72.0,
                i + 1
            ));
        }
        let annots = if links && i == 0 {
            let y = height_pt - 120.0;
            format!(
                " /Annots [<< /Type /Annot /Subtype /Link /Rect [48 {y:.1} 300 {:.1}] /Border [0 0 0] /A << /S /URI /URI (https://example.org/paperline) >> >> << /Type /Annot /Subtype /Link /Rect [48 {:.1} 300 {:.1}] /Border [0 0 0] /Dest [{last} 0 R /Fit] >>]",
                y + 20.0,
                y - 40.0,
                y - 20.0
            )
        } else {
            String::new()
        };
        objs.push(format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {width_pt:.1} {height_pt:.1}] /Resources << /Font << /F1 3 0 R >> >> /Contents {} 0 R{annots} >>", 5 + 2 * i));
        objs.push(stream(&content));
    }
    assemble(&objs)
}

/// A PDF stream object holding `content`.
#[cfg(any(test, feature = "test-seams"))]
fn stream(content: &str) -> String {
    format!(
        "<< /Length {} >>\nstream\n{content}endstream",
        content.len()
    )
}

/// A PDF file of `objs` (object `n` is `objs[n - 1]`, object 1 the catalog): the header, the
/// objects, the cross-reference table and the trailer.
#[cfg(any(test, feature = "test-seams"))]
fn assemble(objs: &[String]) -> Vec<u8> {
    let mut out = b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n".to_vec();
    let mut offsets = Vec::with_capacity(objs.len());
    for (i, body) in objs.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for off in &offsets {
        out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objs.len() + 1
        )
        .as_bytes(),
    );
    out
}

/// The seam's password-protected PDF (`seam_encrypted_pdf`): two US-letter pages of
/// pl-testkit's placeholder text, AES-256, user and owner password [`SEAM_PDF_PASSWORD`]. Written
/// by `pl_testkit::pdf::encrypted_pdf(SEAM_PDF_PASSWORD, SEAM_PDF_SEED)` (the ignored test
/// `regenerate_the_encrypted_seam_pdf`). MuPDF's AES output is different on every run, so the file
/// is committed and `the_encrypted_seam_pdf_opens_only_with_its_password` checks its properties
/// instead of its bytes. pl_bridge cannot build it itself: pl-testkit is a dev-dependency only.
#[cfg(any(test, feature = "test-seams"))]
pub(crate) const ENCRYPTED_PDF: &[u8] = include_bytes!("../../fixtures/seam-encrypted.pdf");

/// [`ENCRYPTED_PDF`]'s password (synthetic; the QML test types it).
#[cfg(test)]
const SEAM_PDF_PASSWORD: &str = "open-sesame";

/// The seed `encrypted_pdf` drew [`ENCRYPTED_PDF`]'s placeholder words with.
#[cfg(test)]
const SEAM_PDF_SEED: u64 = 41;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_xref_offset_points_at_its_object() {
        let pdf = synthetic_pdf(3, 612.0, 792.0, true, true);
        let text = String::from_utf8_lossy(&pdf);
        let xref = text.rfind("xref\n").unwrap();
        let entries: Vec<usize> = text[xref..]
            .lines()
            .skip(3)
            .take(9)
            .map(|l| l[..10].parse().unwrap())
            .collect();
        for (i, off) in entries.iter().enumerate() {
            assert!(
                text[*off..].starts_with(&format!("{} 0 obj", i + 1)),
                "object {}",
                i + 1
            );
        }
        assert!(text.ends_with("%%EOF\n"));
    }

    #[test]
    fn the_seam_pdf_bytes_are_the_ones_every_seam_test_was_written_against() {
        // E13 review M11: the PDF writer moved into `stream`/`assemble`; the seam PDFs (and every
        // golden or pinned value drawn from them, E5's thumbnails among them) must not move with
        // it. The value is the sha256 of the 8d171f1 writer's output, worked out independently of
        // this code.
        let pdf = synthetic_pdf(3, 612.0, 792.0, true, true);
        assert_eq!(pdf.len(), 1501);
        assert_eq!(
            pl_format::ids::Hash::of(&pdf).to_hex(),
            "0a9d83641a430739bba816b9a4e3bd497f62ce00e53a00234b290cc06d5d2aab"
        );
    }

    /// The text of page 1 of `pdf` as the render pool extracts it.
    fn page_text_of(pdf: Vec<u8>) -> std::sync::Arc<pl_render::text::PageText> {
        use pl_render::geom::DocKey;
        use pl_render::pool::{RenderEvent, RenderPool};
        use std::time::Duration;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("e13-seam.pdf");
        std::fs::write(&path, pdf).unwrap();
        let (tx, rx) = crossbeam_channel::bounded(16);
        let pool = RenderPool::new(1, 0, tx);
        pool.open(DocKey(13), path, None);
        pool.request_text(DocKey(13), 0, 1);
        let text = loop {
            match rx.recv_timeout(Duration::from_secs(60)).unwrap() {
                RenderEvent::Text { text, .. } => break text,
                RenderEvent::PageError { .. } => panic!("the seam PDF did not render"),
                _ => {}
            }
        };
        pool.shutdown();
        text
    }

    /// The dense-text document `tests/cpp/tst_canvasinput_bench.cpp` opens (E13 review M10).
    const SEAM_DENSE: &str = "73f77caf-2489-4acd-9457-7d9d50f37210";

    #[test]
    fn the_dense_seam_page_holds_just_under_the_text_cap_and_the_bench_names_it() {
        assert_eq!(dense_text_document().id.0.to_string(), SEAM_DENSE);
        assert_eq!(WITH_DENSE_TEXT, 1 << 60);
        let cpp = std::fs::read_to_string(format!(
            "{}/../../tests/cpp/tst_canvasinput_bench.cpp",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap();
        assert!(
            cpp.contains(&format!("\"{SEAM_DENSE}\"")),
            "the bench names it"
        );
        assert!(cpp.contains("kWithDenseText = ") && cpp.contains(") << 60;"));
        // Every character is kept (CA46 keeps at most 262,144 per page), one line per text line.
        let text = page_text_of(dense::dense_text_pdf());
        let chars = u32::try_from(dense::LINES * dense::LINE_CHARS).unwrap();
        assert_eq!(text.char_count(), chars);
        assert!(chars <= 262_144 && chars > 250_000, "near the cap");
        assert_eq!(text.selection_quads(0, u32::MAX).len(), dense::LINES);
    }

    /// The right-to-left document `tests/cpp/tst_canvasinput.cpp` opens (E13): the one a seam
    /// library adds with [`WITH_RTL_TEXT`]. C++ cannot list the seam library, so the test names
    /// it; this fails when the fixture generator changes it.
    const SEAM_RTL: &str = "725dc867-043f-43e0-9b9b-da918fde91cf";

    #[test]
    fn the_cpp_tests_name_the_rtl_seam_document() {
        let doc = rtl_document();
        assert_eq!(doc.id.0.to_string(), SEAM_RTL);
        assert_eq!(
            doc.files
                .iter()
                .filter(|(n, _)| n.ends_with(".pdf"))
                .count(),
            1,
            "a PDF document"
        );
        assert_eq!(WITH_RTL_TEXT, 1 << 61);
        let cpp = std::fs::read_to_string(format!(
            "{}/../../tests/cpp/tst_canvasinput.cpp",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap();
        assert!(
            cpp.contains(&format!("\"{SEAM_RTL}\"")),
            "the test names the document"
        );
        assert!(cpp.contains("kWithRtlText = "), "and its seed bit");
        assert!(cpp.contains(") << 61;"), "the seed bit's value");
    }

    #[test]
    fn the_rtl_seam_pdf_reads_in_reading_order() {
        use pl_render::geom::UNITS_PER_PT;

        // MuPDF's text of the page holds both words in logical order, whichever order they were
        // drawn in, so a selection's characters run in reading order (the C++ test's premise).
        let text = page_text_of(rtl::rtl_pdf());
        assert_eq!(
            text.copy(0, u32::MAX),
            "\u{5E9}\u{5DC}\u{5D5}\u{5DD}\n\u{5EA}\u{5D5}\u{5D3}\u{5D4}"
        );
        // Page units of a point given in points from the page's top-left corner (612 pt wide).
        let at = |x: f32, y: f32| ((x - 306.0) * UNITS_PER_PT, y * UNITS_PER_PT);
        let hit = |x: f32, y: f32| {
            let (x, y) = at(x, y);
            text.hit(x, y)
        };
        // Line 1 was drawn last letter first: its rightmost glyph is its first character.
        assert_eq!(hit(127.6, 185.0), Some(0));
        assert_eq!(hit(108.0, 185.0), Some(1));
        assert_eq!(hit(74.0, 185.0), Some(3));
        // Line 2 was drawn first letter first, right to left.
        assert_eq!(hit(312.0, 285.0), Some(4));
        assert_eq!(hit(259.0, 285.0), Some(7));
    }

    /// Writes `fixtures/seam-encrypted.pdf` again (then commit it). Ignored: it rewrites the
    /// committed fixture, whose bytes differ on every run (AES), and every other test reads it.
    /// `cargo nextest run -p pl_bridge --run-ignored only regenerate_the_encrypted_seam_pdf`.
    #[test]
    #[ignore = "rewrites the committed fixture"]
    fn regenerate_the_encrypted_seam_pdf() {
        let path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/seam-encrypted.pdf");
        let pdf = pl_testkit::pdf::encrypted_pdf(SEAM_PDF_PASSWORD, SEAM_PDF_SEED);
        std::fs::write(path, pdf).unwrap();
    }

    #[test]
    fn the_encrypted_seam_pdf_opens_only_with_its_password() {
        use pl_render::geom::DocKey;
        use pl_render::pool::{RenderEvent, RenderPool};
        use std::time::Duration;
        use zeroize::Zeroizing;

        // Nothing about the host that wrote it (paths, user names): no document information
        // dictionary (the trailer's /Info) and no XMP metadata. MuPDF leaves one stray /Info in the
        // catalog holding only its /Producer, one AES block after the IV: at most 15 bytes of
        // text, its version string. The trailer and the dictionary keys are not encrypted.
        let raw = String::from_utf8_lossy(ENCRYPTED_PDF);
        assert!(raw.starts_with("%PDF-"));
        let trailer = &raw[raw.rfind("trailer").expect("a trailer")..];
        assert!(
            trailer.contains("/Encrypt") && trailer.contains("/V 5"),
            "AES-256"
        );
        assert!(
            !trailer.contains("/Info"),
            "no document information dictionary"
        );
        assert!(!raw.contains("/Metadata"), "no XMP metadata");
        let infos: Vec<&str> = raw.match_indices("/Info").map(|(i, _)| &raw[i..]).collect();
        assert_eq!(infos.len(), 1, "one stray /Info");
        let producer = infos[0]
            .strip_prefix("/Info<</Producer<")
            .expect("holding /Producer only");
        let hex = &producer[..producer.find('>').expect("a hex string")];
        assert_eq!(hex.len(), 64, "16 bytes of IV and one 16-byte block");
        assert!(producer[hex.len()..].starts_with(">>>"), "nothing after it");
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("seam-encrypted.pdf");
        std::fs::write(&path, ENCRYPTED_PDF).unwrap();
        let (tx, rx) = crossbeam_channel::unbounded();
        let pool = RenderPool::new(1, 0, tx);
        let key = DocKey(1);
        let next = || {
            rx.recv_timeout(Duration::from_secs(10))
                .expect("the pool answers")
        };
        // Refused without a password and with a wrong one.
        for password in [None, Some("not-it")] {
            pool.open(
                key,
                path.clone(),
                password.map(|p| Zeroizing::new(p.to_owned())),
            );
            assert!(
                matches!(next(), RenderEvent::NeedsPassword { .. }),
                "{password:?}"
            );
        }
        // Opens with its password: two pages.
        let password = Zeroizing::new(SEAM_PDF_PASSWORD.to_owned());
        pool.open(key, path.clone(), Some(password));
        pool.request_info(key);
        match next() {
            RenderEvent::Info { info: Ok(info), .. } => assert_eq!(info.pages.len(), 2),
            _ => panic!("the Info"),
        }
        // Only placeholder text: each page has its heading, and no text that looks like a path,
        // an address or a home directory.
        for page in 0..2 {
            let heading = format!("{} {}", pl_testkit::pdf::PLACEHOLDER, page + 1);
            for (needle, found) in [(heading.as_str(), true), ("/", false), ("@", false)] {
                pool.request_search(key, page, needle.to_owned(), u64::MAX);
                match next() {
                    RenderEvent::SearchHits { quads, .. } => {
                        assert_eq!(!quads.is_empty(), found, "page {page}: {needle}");
                    }
                    _ => panic!("the search answer"),
                }
            }
        }
    }
}

#[cfg(any(test, feature = "test-seams"))]
pub(crate) use dense::{WITH_DENSE_TEXT, dense_text_document};
#[cfg(test)]
pub(crate) use images::synthetic_png;
#[cfg(any(test, feature = "test-seams"))]
pub(crate) use images::{WITH_IMAGES, image_document};
#[cfg(any(test, feature = "test-seams"))]
pub(crate) use rtl::{WITH_RTL_TEXT, rtl_document};
#[cfg(any(test, feature = "test-seams"))]
pub(crate) use typed::{WITH_TYPED_TEXT, typed_text_document};

/// The right-to-left PDF of the synthetic library (E13: selection over right-to-left text is
/// checked with a synthetic PDF only).
#[cfg(any(test, feature = "test-seams"))]
mod rtl {
    use pl_format::fixtures::FixtureDoc;

    /// The seed bit that adds [`rtl_document`] to a synthetic library, as [`super::WITH_IMAGES`]
    /// adds the image document: a library asked for without it is unchanged.
    pub(crate) const WITH_RTL_TEXT: u64 = 1 << 61;
    /// The document's seed (its id follows from it).
    const SEED: u64 = 0xE13;
    /// The Hebrew letters the Type3 font's codes 1-7 map to: shin, lamed, vav, final mem, tav,
    /// dalet, he.
    const LETTERS: [u32; 7] = [0x05E9, 0x05DC, 0x05D5, 0x05DD, 0x05EA, 0x05D3, 0x05D4];

    /// A one-page 612 x 792 pt PDF of right-to-left text without an RTL font: a Type3 font whose
    /// glyphs are plain boxes (600 units wide: 14.4 pt at 24 pt), mapped to Hebrew by a ToUnicode
    /// CMap. Line 1 is "shalom" (U+05E9 U+05DC U+05D5 U+05DD) drawn in visual order (its last
    /// letter leftmost, as most producers write Hebrew) from x 72 pt on the baseline 192 pt below
    /// the top; line 2 is "todah" (U+05EA U+05D5 U+05D3 U+05D4) drawn in logical order (each glyph
    /// 14.4 pt left of the one before, the first at x 300 pt) on the baseline 292 pt below the top.
    pub(crate) fn rtl_pdf() -> Vec<u8> {
        let pairs: String = LETTERS
            .iter()
            .zip(1..)
            .map(|(u, code)| format!("<{code:02X}> <{u:04X}>\n"))
            .collect();
        let cmap = format!(
            "/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n\
             /CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n\
             /CMapName /Paperline-Seam-UCS def\n/CMapType 2 def\n\
             1 begincodespacerange\n<00> <FF>\nendcodespacerange\n\
             {} beginbfchar\n{pairs}endbfchar\nendcmap\n\
             CMapName currentdict /CMap defineresource pop\nend\nend\n",
            LETTERS.len()
        );
        let glyph = "600 0 60 0 540 680 d1 60 0 480 680 re f\n";
        let content = "BT /F1 24 Tf 72 600 Td <04030201> Tj ET\n\
                       BT /F1 24 Tf 300 500 Td <05> Tj -14.4 0 Td <03> Tj -14.4 0 Td <06> Tj \
                       -14.4 0 Td <07> Tj ET\n";
        let procs: String = (1..=LETTERS.len())
            .map(|n| format!("/g{n} 7 0 R "))
            .collect();
        let names: String = (1..=LETTERS.len()).map(|n| format!("/g{n} ")).collect();
        let objs = vec![
            "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>".to_owned(),
            super::stream(content),
            format!(
                "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 600 680] /FontMatrix [0.001 0 0 0.001 0 0] /CharProcs << {procs}>> /Encoding << /Type /Encoding /Differences [1 {names}] >> /FirstChar 1 /LastChar {} /Widths [{}] /ToUnicode 6 0 R /Resources << >> >>",
                LETTERS.len(),
                vec!["600"; LETTERS.len()].join(" ")
            ),
            super::stream(&cmap),
            super::stream(glyph),
        ];
        super::assemble(&objs)
    }

    /// A one-page PDF document around [`rtl_pdf`]; `tests/cpp/tst_canvasinput.cpp` opens it.
    pub(crate) fn rtl_document() -> FixtureDoc {
        pl_format::fixtures::pdf_shell(SEED, rtl_pdf(), 1, &[])
    }
}

/// The dense-text PDF of the synthetic library (E13 review M10: a selection drag on a page near
/// CA46's 262,144-character cap, benchmarked by `tests/cpp/tst_canvasinput_bench.cpp`).
#[cfg(any(test, feature = "test-seams"))]
mod dense {
    use pl_format::fixtures::FixtureDoc;

    /// The seed bit that adds [`dense_text_document`] to a synthetic library, as
    /// [`super::WITH_IMAGES`] adds the image document: a library asked for without it is unchanged.
    pub(crate) const WITH_DENSE_TEXT: u64 = 1 << 60;
    /// The document's seed (its id follows from it).
    const SEED: u64 = 0xE132;
    /// Lines of the page and characters per line: 260,000 characters, just under CA46's 262,144.
    pub(crate) const LINES: usize = 260;
    pub(crate) const LINE_CHARS: usize = 1000;
    /// The repeated words of every line (printable ASCII; no PDF string delimiter).
    const WORDS: &str = "Paperline dense text 0123456789. ";

    /// A one-page 612 x 792 pt PDF of [`LINES`] lines of [`LINE_CHARS`] characters of 1 pt
    /// Helvetica (base-14, not embedded), 2.9 pt apart from 12 pt below the top, 20 pt in.
    pub(crate) fn dense_text_pdf() -> Vec<u8> {
        let line: String = WORDS.chars().cycle().take(LINE_CHARS).collect();
        let mut content = String::with_capacity(LINES * (LINE_CHARS + 8) + 32);
        content.push_str("0 g BT /F1 1 Tf 2.9 TL 20 780 Td\n");
        for _ in 0..LINES {
            content.push('(');
            content.push_str(&line);
            content.push_str(") Tj T*\n");
        }
        content.push_str("ET\n");
        let objs = vec![
            "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>".to_owned(),
            super::stream(&content),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
        ];
        super::assemble(&objs)
    }

    /// A one-page PDF document around [`dense_text_pdf`].
    pub(crate) fn dense_text_document() -> FixtureDoc {
        pl_format::fixtures::pdf_shell(SEED, dense_text_pdf(), 1, &[])
    }
}

/// The typed-text document of the synthetic library (E12 review: the canvas's typed text end to
/// end, its anchored groups and strike-out included).
#[cfg(any(test, feature = "test-seams"))]
mod typed {
    use pl_format::fixtures::{FixtureDoc, PageSpec};

    /// The seed bit that adds [`typed_text_document`] to a synthetic library, as
    /// [`super::WITH_IMAGES`] adds the image document: a library asked for without it is unchanged.
    pub(crate) const WITH_TYPED_TEXT: u64 = 1 << 62;
    /// The typed-text document's seed (its id and pages follow from it).
    const SEED: u64 = 0x7E47;

    /// A two-page notebook on the blank template: page 1 is `pl_format::fixtures::typed_text_page`
    /// (every paragraph style, bold and italic runs, nested lists, an unchecked and a checked
    /// checkbox, and a group anchored to the bullet paragraph's `\n` at x -460), page 2 the
    /// library's typed-text page (a heading and a body paragraph, no ink). `tests/cpp/
    /// tst_textlayout.cpp` and `tests/cpp/tst_canvas_gpu.cpp` open it; canvas.rs pins its id.
    pub(crate) fn typed_text_document() -> Result<FixtureDoc, String> {
        let spec = PageSpec {
            strokes: 0,
            points_per_stroke: 0,
            layers: 1,
            text: true,
            template: "Blank",
        };
        let mut doc = pl_format::fixtures::notebook(SEED, 2, &spec);
        let first = doc
            .files
            .iter_mut()
            .find(|(name, _)| name.ends_with(".rm"))
            .ok_or("a notebook without a page")?;
        first.1 = pl_format::fixtures::typed_text_page(SEED);
        Ok(doc)
    }
}

/// The image document of the synthetic library (review round 4: the canvas's image path end to
/// end, E11): built from `pl_format::fixtures::image_page`, synthetic assets only.
#[cfg(any(test, feature = "test-seams"))]
mod images {
    use pl_format::crdt::CrdtId;
    use pl_format::fixtures::{FixtureDoc, PageSpec};
    use pl_format::rm::blocks::{BlockView, ImageItem};
    use pl_format::rm::file::RmFile;

    /// The seed bit that adds [`image_document`] to a synthetic library: `seam_library(seed |
    /// WITH_IMAGES, ..)` installs the library of `seed` and that document, so a library asked for
    /// without the bit (every other test's) is unchanged. QML's `int` seeds cannot set it.
    pub(crate) const WITH_IMAGES: u64 = 1 << 63;
    /// The image document's seed (its id, its page and asset A's id follow from it).
    const SEED: u64 = 0x1A6E;
    /// Asset B's id (synthetic, contract C0's prefix).
    const ASSET_B: uuid::Uuid = uuid::Uuid::from_u128(0x5a5a5a5a_1111_4000_8000_00000000000b);
    /// Where B is drawn, as `4 × (x, y, u, v)`: over the lower right quarter of A (A, from the
    /// fixture, spans x -300..300, y 400..800).
    const QUAD_B: [f32; 16] = [
        100.0, 600.0, 0.0, 0.0, 500.0, 600.0, 1.0, 0.0, 500.0, 1000.0, 1.0, 1.0, 100.0, 1000.0,
        0.0, 1.0,
    ];
    /// A second, smaller placement of asset A, lower on the page (one asset drawn twice).
    const QUAD_A2: [f32; 16] = [
        -500.0, 1200.0, 0.0, 0.0, -200.0, 1200.0, 1.0, 0.0, -200.0, 1400.0, 1.0, 1.0, -500.0,
        1400.0, 0.0, 1.0,
    ];
    /// Asset A: left half red, right half green (64 × 64).
    const A_LEFT: [u8; 3] = [220, 40, 40];
    const A_RIGHT: [u8; 3] = [40, 160, 40];
    /// Asset B: top half blue, bottom half yellow (64 × 64).
    const B_TOP: [u8; 3] = [40, 60, 220];
    const B_BOTTOM: [u8; 3] = [230, 200, 30];

    /// A one-page notebook whose page is `pl_format::fixtures::image_page`'s (a stroke, image A,
    /// a stroke) with two more placements after them in z-order: B over A's lower right quarter,
    /// then A again, smaller, lower on the page. Its assets are files
    /// `<doc>/<page>/<asset uuid>.png` beside the page's `.rm`, named as `pl_format`'s library
    /// fixture names an image page's asset.
    /// `tests/cpp/tst_canvas_gpu.cpp` draws it, and canvas.rs checks pl-render's raster of it at
    /// the regions that test samples.
    pub(crate) fn image_document() -> Result<FixtureDoc, String> {
        let spec = PageSpec {
            strokes: 0,
            points_per_stroke: 0,
            layers: 1,
            text: false,
            template: "Blank",
        };
        let mut doc = pl_format::fixtures::notebook(SEED, 1, &spec);
        let page = pl_format::fixtures::image_page(SEED);
        let file = RmFile::parse(&page).map_err(|_| "parse the image page".to_owned())?;
        let (layer, asset_a) = file
            .blocks()
            .iter()
            .find_map(|b| match b.view() {
                Some(BlockView::Image(ImageItem {
                    envelope,
                    image: Some(image),
                })) => Some((envelope.parent, image.asset)),
                _ => None,
            })
            .ok_or("the image page has no image")?;
        let last = file
            .blocks()
            .iter()
            .filter_map(|b| match b.view() {
                Some(BlockView::Line(item)) if item.envelope.parent == layer => {
                    Some(item.envelope.id)
                }
                _ => None,
            })
            .last()
            .ok_or("the image page has no stroke")?;
        let id = |n: u64| CrdtId {
            author: 1,
            counter: file.clock() + n,
        };
        let mut rm = page.clone();
        rm.extend(image_item(
            layer,
            id(2),
            last,
            id(1),
            *ASSET_B.as_bytes(),
            &QUAD_B,
        ));
        rm.extend(image_item(layer, id(4), id(2), id(3), asset_a, &QUAD_A2));
        let slot = doc
            .files
            .iter_mut()
            .find(|(name, _)| name.ends_with(".rm"))
            .ok_or("a notebook without a page")?;
        let dir = slot.0.trim_end_matches(".rm").to_owned();
        slot.1 = rm;
        let a = uuid::Uuid::from_bytes(asset_a);
        doc.files.push((
            format!("{dir}/{a}.png"),
            synthetic_png(64, 64, |x, _| if x < 32 { A_LEFT } else { A_RIGHT }),
        ));
        doc.files.push((
            format!("{dir}/{ASSET_B}.png"),
            synthetic_png(64, 64, |_, y| if y < 32 { B_TOP } else { B_BOTTOM }),
        ));
        Ok(doc)
    }

    /// One `0x0F` image item block in `parent`'s sequence after `left`, laid out as
    /// `pl_format`'s fixture pages write it: `1:id parent, 2:id item, 3:id left, 4:id right (0:0),
    /// 5:b4 0, 6:sub { u8 7, 1:sub { 1:id ts, 2:sub asset }, 2:id ts, 3:sub quad, 4:sub
    /// triangles } }` (the image blocks have no typed encoder).
    fn image_item(
        parent: CrdtId,
        item: CrdtId,
        left: CrdtId,
        ts: CrdtId,
        asset: [u8; 16],
        quad: &[f32; 16],
    ) -> Vec<u8> {
        const ID: u64 = 0xF;
        const BYTE4: u64 = 0x4;
        const SUB: u64 = 0xC;
        fn varuint(out: &mut Vec<u8>, mut v: u64) {
            loop {
                let byte = (v & 0x7f) as u8;
                v >>= 7;
                if v == 0 {
                    out.push(byte);
                    return;
                }
                out.push(byte | 0x80);
            }
        }
        fn id(out: &mut Vec<u8>, index: u64, id: CrdtId) {
            varuint(out, (index << 4) | ID);
            out.push(id.author);
            varuint(out, id.counter);
        }
        fn sub(out: &mut Vec<u8>, index: u64, body: &[u8]) {
            varuint(out, (index << 4) | SUB);
            // Small by construction (ids, 16 bytes, 16 floats).
            out.extend_from_slice(&u32::try_from(body.len()).unwrap_or(u32::MAX).to_le_bytes());
            out.extend_from_slice(body);
        }
        let mut lww = Vec::new();
        id(&mut lww, 1, ts);
        sub(&mut lww, 2, &asset);
        let mut corners = vec![16];
        corners.extend(quad.iter().flat_map(|f| f.to_le_bytes()));
        let mut triangles = vec![6];
        triangles.extend([0_u32, 1, 2, 2, 3, 0].iter().flat_map(|i| i.to_le_bytes()));
        let mut value = vec![0x07];
        sub(&mut value, 1, &lww);
        id(&mut value, 2, ts);
        sub(&mut value, 3, &corners);
        sub(&mut value, 4, &triangles);
        let mut payload = Vec::new();
        id(&mut payload, 1, parent);
        id(&mut payload, 2, item);
        id(&mut payload, 3, left);
        id(&mut payload, 4, CrdtId::default());
        varuint(&mut payload, (5 << 4) | BYTE4);
        payload.extend_from_slice(&0_u32.to_le_bytes());
        sub(&mut payload, 6, &value);
        let mut block = u32::try_from(payload.len())
            .unwrap_or(u32::MAX)
            .to_le_bytes()
            .to_vec();
        block.extend_from_slice(&[0, 2, 2, 0x0F]);
        block.extend_from_slice(&payload);
        block
    }

    /// An opaque PNG of `w × h` whose pixel `(x, y)` is `rgb(x, y)` (8-bit RGBA, stored deflate
    /// blocks, no compression): synthetic image assets for the seams and the canvas tests.
    pub(crate) fn synthetic_png(w: u32, h: u32, rgb: impl Fn(u32, u32) -> [u8; 3]) -> Vec<u8> {
        fn crc32(data: &[u8]) -> u32 {
            let mut c = 0xFFFF_FFFF_u32;
            for &b in data {
                c ^= u32::from(b);
                for _ in 0..8 {
                    c = if c & 1 == 1 {
                        0xEDB8_8320 ^ (c >> 1)
                    } else {
                        c >> 1
                    };
                }
            }
            !c
        }
        fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
            out.extend_from_slice(&u32::try_from(data.len()).unwrap_or(u32::MAX).to_be_bytes());
            let mut body = kind.to_vec();
            body.extend_from_slice(data);
            out.extend_from_slice(&body);
            out.extend_from_slice(&crc32(&body).to_be_bytes());
        }
        // Each row: filter byte 0 (none), then the pixels.
        let raw: Vec<u8> = (0..h)
            .flat_map(|y| {
                let rgb = &rgb;
                std::iter::once(0).chain((0..w).flat_map(move |x| {
                    let [r, g, b] = rgb(x, y);
                    [r, g, b, 255]
                }))
            })
            .collect();
        let (mut a, mut b) = (1_u32, 0_u32);
        for &x in &raw {
            a = (a + u32::from(x)) % 65_521;
            b = (b + a) % 65_521;
        }
        // Stored deflate blocks of at most 65,535 bytes, the last one marked final.
        let mut zlib = vec![0x78, 0x01];
        let blocks: Vec<&[u8]> = raw.chunks(65_535).collect();
        for (i, block) in blocks.iter().enumerate() {
            zlib.push(u8::from(i + 1 == blocks.len()));
            let len = u16::try_from(block.len()).unwrap_or(u16::MAX);
            zlib.extend_from_slice(&len.to_le_bytes());
            zlib.extend_from_slice(&(!len).to_le_bytes());
            zlib.extend_from_slice(block);
        }
        zlib.extend_from_slice(&((b << 16) | a).to_be_bytes());
        let mut ihdr = w.to_be_bytes().to_vec();
        ihdr.extend_from_slice(&h.to_be_bytes());
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
        let mut out = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        chunk(&mut out, b"IHDR", &ihdr);
        chunk(&mut out, b"IDAT", &zlib);
        chunk(&mut out, b"IEND", &[]);
        out
    }
}

#[cfg(feature = "test-seams")]
pub(crate) use synthetic::{
    install_encrypted_pdf, install_export_library, install_library, install_session,
};

// The module is compiled for its unit tests too; the seams (ffi_core) use it with the feature only.
#[cfg(feature = "test-seams")]
pub(crate) use scenario::{account_id, device_id, transport_counts, watch_account};

/// What the scenario driver's `result.json` reports about the run (F-CR4, index CA34; Task F2c):
/// the device id, the engine's request counts and the paired account. Test seams only; compiled for
/// the unit tests as well, so they run in every `cargo nextest` run.
#[cfg(any(test, feature = "test-seams"))]
mod scenario {
    use std::sync::{Mutex, MutexGuard};

    use pl_sync::engine::SyncEvent;
    use pl_sync::http::MethodCounts;

    use super::super::Core;

    /// The account id of the last `SyncEvent::Paired` the hub of the core [`watch_account`] last
    /// watched delivered; `""` before one.
    static ACCOUNT: Mutex<String> = Mutex::new(String::new());

    fn account() -> MutexGuard<'static, String> {
        ACCOUNT
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The core's device id (lowercase, hyphenated), `""` without a core.
    pub(crate) fn device_id(core: Option<&Core>) -> String {
        core.map(|c| c.device_id.hyphenated().to_string())
            .unwrap_or_default()
    }

    /// The running engine's request counts; zeros without a core or an engine (no server
    /// configured yet).
    pub(crate) fn transport_counts(core: Option<&Core>) -> MethodCounts {
        core.and_then(|c| c.sync.handle())
            .map(|h| h.transport_counts())
            .unwrap_or_default()
    }

    /// Forgets the account of an earlier core and remembers the account of every `Paired` event
    /// `core`'s hub delivers from now on (core_start calls it for the process core).
    pub(crate) fn watch_account(core: &Core) {
        account().clear();
        core.sync.on_event(Box::new(|event| {
            if let SyncEvent::Paired(info) = event {
                info.account_id.clone_into(&mut account());
            }
        }));
    }

    /// The account id of the last `Paired` event since [`watch_account`], `""` before one.
    pub(crate) fn account_id() -> String {
        account().clone()
    }

    #[cfg(test)]
    mod tests {
        use std::sync::Arc;
        use std::time::{Duration, Instant};

        use pl_sync::auth::AccountInfo;
        use pl_sync::engine::SyncEvent;

        use super::super::super::CoreConfig;
        use super::*;

        fn core(root: &std::path::Path) -> Arc<Core> {
            Core::start(CoreConfig {
                root: Some(root.to_owned()),
                font_dir: std::path::PathBuf::from("/nonexistent-paperline-fonts"),
                memory_keyring: true,
            })
            .unwrap()
        }

        fn paired(account: &str) -> SyncEvent {
            SyncEvent::Paired(AccountInfo {
                account_id: account.to_owned(),
                scopes: Vec::new(),
                sync15: true,
                level: None,
                expires_ms: 0,
            })
        }

        /// Waits up to 5 s for `account_id()` to read `want` (the hub delivers on its own thread).
        fn account_becomes(want: &str) -> bool {
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(5) {
                if account_id() == want {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            false
        }

        #[test]
        fn the_device_id_is_the_cores_in_its_one_text_form_and_empty_without_a_core() {
            let root = tempfile::tempdir().unwrap();
            let core = core(root.path());
            let id = device_id(Some(&core));
            assert_eq!(id, core.device_id.hyphenated().to_string());
            assert_eq!(uuid::Uuid::parse_str(&id).unwrap(), core.device_id);
            assert_eq!(device_id(None), "");
            core.shutdown(Duration::from_millis(500));
        }

        #[test]
        fn transport_counts_are_zero_without_a_core_or_an_engine() {
            let root = tempfile::tempdir().unwrap();
            let core = core(root.path());
            assert!(core.sync.handle().is_none(), "no server is configured");
            assert_eq!(transport_counts(Some(&core)), MethodCounts::default());
            assert_eq!(transport_counts(None), MethodCounts::default());
            core.shutdown(Duration::from_millis(500));
        }

        #[test]
        fn the_account_is_the_last_paired_events_and_a_new_core_forgets_it() {
            let root = tempfile::tempdir().unwrap();
            let first = core(root.path());
            watch_account(&first);
            assert_eq!(account_id(), "");
            first.sync.inject_event(paired("synthetic-account-1"));
            assert!(account_becomes("synthetic-account-1"), "{:?}", account_id());
            // Another event leaves it; a later Paired replaces it.
            first.sync.inject_event(SyncEvent::Unpaired);
            first.sync.inject_event(paired("synthetic-account-2"));
            assert!(account_becomes("synthetic-account-2"), "{:?}", account_id());
            first.shutdown(Duration::from_millis(500));
            // A new core starts with no account.
            let other = tempfile::tempdir().unwrap();
            let second = core(other.path());
            watch_account(&second);
            assert_eq!(account_id(), "");
            second.shutdown(Duration::from_millis(500));
        }
    }
}

/// The synthetic library and canvas-only sessions (test seams only).
#[cfg(feature = "test-seams")]
mod synthetic {
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::{Arc, Mutex, Weak};
    use std::time::Duration;

    use pl_format::fixtures::{FixtureDoc, LibraryShape, PayloadKind};
    use pl_format::ids::{DocId, Hash};
    use pl_format::index::Schema;
    use pl_format::json::{Content, Metadata};
    use pl_render::error::RenderError;
    use pl_render::geom::{FileRef, PdfInfo, describe_pages};
    use pl_render::pool::RenderEvent;
    use pl_store::blobs::BlobCache;
    use pl_store::catalogue::{
        ContentRows, DocState, DocUpsert, FileRow, GenerationChange, MetadataRows, RootRow,
        StoreHandle,
    };
    use pl_store::paths::AccountKey;

    use super::super::Core;
    use super::super::render_router::RenderSink;
    use super::super::session_link::SessionLink;
    use super::{
        ENCRYPTED_PDF, WITH_DENSE_TEXT, WITH_IMAGES, WITH_RTL_TEXT, WITH_TYPED_TEXT,
        dense_text_document, image_document, rtl_document, synthetic_pdf, typed_text_document,
    };

    /// An empty ZIP archive (only the end-of-central-directory record): the seam's EPUB payload.
    const EMPTY_ZIP: [u8; 22] = [
        b'P', b'K', 5, 6, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    ];
    /// How long `install_session` waits for the pool's Info.
    const INFO_WAIT: Duration = Duration::from_secs(3);

    /// Libraries installed so far: each call opens its own account directory, so a second call in
    /// one process never meets the first catalogue's lock (one writer per account, CA17).
    static LIBRARIES: AtomicU32 = AtomicU32::new(0);
    /// Canvas-only sessions and their render sinks, alive until the process exits (tests).
    static SEAM_SESSIONS: Mutex<Vec<(Arc<SessionLink>, Arc<CanvasForward>)>> =
        Mutex::new(Vec::new());

    /// Installs a synthetic library (`pl_format::fixtures::library`, synthetic PDFs as payloads)
    /// as the account's store, as if a mirror had finished; with [`WITH_IMAGES`],
    /// [`WITH_TYPED_TEXT`], [`WITH_RTL_TEXT`] or [`WITH_DENSE_TEXT`] set in `seed`, the library of
    /// the seed without them plus [`image_document`], [`typed_text_document`], [`rtl_document`] or
    /// [`dense_text_document`].
    pub(crate) fn install_library(
        core: &Core,
        seed: u64,
        shape: LibraryShape,
    ) -> Result<(), String> {
        let n = LIBRARIES.fetch_add(1, Ordering::Relaxed);
        let account = if n == 0 {
            "seam".to_owned()
        } else {
            format!("seam-{n}")
        };
        let mut docs = pl_format::fixtures::library(
            seed & !(WITH_IMAGES | WITH_TYPED_TEXT | WITH_RTL_TEXT | WITH_DENSE_TEXT),
            &shape,
            &|kind, _seed, pages| match kind {
                PayloadKind::Pdf => synthetic_pdf(pages, 612.0, 792.0, true, true),
                PayloadKind::EpubPdf => synthetic_pdf(pages, 445.0, 594.0, true, false),
                PayloadKind::Epub => EMPTY_ZIP.to_vec(),
            },
        );
        if seed & WITH_IMAGES != 0 {
            docs.push(image_document()?);
        }
        if seed & WITH_TYPED_TEXT != 0 {
            docs.push(typed_text_document()?);
        }
        if seed & WITH_RTL_TEXT != 0 {
            docs.push(rtl_document());
        }
        if seed & WITH_DENSE_TEXT != 0 {
            docs.push(dense_text_document());
        }
        install_docs(core, &AccountKey::derive("seam://library", &account), &docs)
    }

    /// Installs a library of one document, the password-protected PDF [`ENCRYPTED_PDF`] (two
    /// pages), as the account's store, in an account of its own (so no other seam library's
    /// documents or counts change); its document id. Logs neither the id nor the password.
    pub(crate) fn install_encrypted_pdf(core: &Core) -> Result<String, String> {
        let n = LIBRARIES.fetch_add(1, Ordering::Relaxed);
        let doc = pl_format::fixtures::pdf_shell(41, ENCRYPTED_PDF.to_vec(), 2, &[]);
        let id = doc.id.0.hyphenated().to_string();
        let account = AccountKey::derive("seam://encrypted", &format!("seam-encrypted-{n}"));
        install_docs(core, &account, std::slice::from_ref(&doc))?;
        Ok(id)
    }

    /// Installs the library the export tests use (Task E15) as the account's store, in an account
    /// of its own: the protected PDF [`ENCRYPTED_PDF`], [`typed_text_document`], a three-page
    /// notebook with ink and a one-page one on a built-in template Paperline has no drawing for;
    /// their ids in that order.
    pub(crate) fn install_export_library(core: &Core) -> Result<Vec<String>, String> {
        let n = LIBRARIES.fetch_add(1, Ordering::Relaxed);
        let spec = pl_format::fixtures::PageSpec {
            strokes: 3,
            points_per_stroke: 12,
            layers: 1,
            text: false,
            template: "P Lines medium",
        };
        let docs = [
            pl_format::fixtures::pdf_shell(41, ENCRYPTED_PDF.to_vec(), 2, &[]),
            typed_text_document()?,
            pl_format::fixtures::notebook(0xE15, 3, &spec),
            pl_format::fixtures::notebook(
                0xE151,
                1,
                &pl_format::fixtures::PageSpec {
                    template: "P Isometric",
                    ..spec
                },
            ),
        ];
        let account = AccountKey::derive("seam://export", &format!("seam-export-{n}"));
        install_docs(core, &account, &docs)?;
        Ok(docs
            .iter()
            .map(|doc| doc.id.0.hyphenated().to_string())
            .collect())
    }

    /// Stores `docs` (one generation, every document `Ready`) in `account`'s catalogue and blob
    /// cache and installs them as the account's store, as if a mirror had finished.
    fn install_docs(core: &Core, account: &AccountKey, docs: &[FixtureDoc]) -> Result<(), String> {
        let paths = core.paths.account_dir(account);
        let store = StoreHandle::open(&paths)
            .map_err(|e| format!("open the catalogue: {}", store_error_kind(&e)))?;
        let blobs = BlobCache::open(&paths.blobs)
            .map_err(|e| format!("open the blob cache: {}", store_error_kind(&e)))?;
        let mut upserts = Vec::with_capacity(docs.len());
        let mut roots = Vec::with_capacity(docs.len());
        for doc in docs {
            let (upsert, files, size) = document(&blobs, doc)?;
            roots.push((doc.id, upsert.index_hash, files, size));
            upserts.push(upsert);
        }
        let (root_hash, root_bytes) = pl_format::fixtures::root_index(&roots, Schema::V3);
        blobs
            .put_index(&root_hash, &root_bytes)
            .map_err(|e| format!("store the root index: {}", store_error_kind(&e)))?;
        let fetched_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX));
        let change = GenerationChange {
            root: RootRow {
                hash: Some(root_hash),
                generation: 1,
                schema: 3,
                fetched_ms,
            },
            upserts,
            removed: vec![],
        };
        store
            .apply_generation(change)
            .map_err(|e| format!("apply the generation: {}", store_error_kind(&e)))?;
        core.sync.install_seam_store(store, Arc::new(blobs), paths);
        Ok(())
    }

    /// Stores one document's files and index; its upsert, file count and total size.
    fn document(blobs: &BlobCache, doc: &FixtureDoc) -> Result<(DocUpsert, u32, u64), String> {
        let mut files = Vec::with_capacity(doc.files.len());
        let mut metadata = None;
        let mut content = None;
        let mut size = 0u64;
        for (name, bytes) in &doc.files {
            let hash = Hash::of(bytes);
            blobs
                .put_verified(&hash, bytes)
                .map_err(|e| format!("store a file: {}", store_error_kind(&e)))?;
            if name.ends_with(".metadata") {
                let parsed = Metadata::parse(bytes).map_err(|_| "parse a .metadata".to_owned())?;
                metadata = Some(MetadataRows::from(&parsed));
            } else if name.ends_with(".content") {
                let parsed = Content::parse(bytes).map_err(|_| "parse a .content".to_owned())?;
                content = Some(ContentRows::from(&parsed));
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
        blobs
            .put_index(&index_hash, &index_bytes)
            .map_err(|e| format!("store a document index: {}", store_error_kind(&e)))?;
        let count = u32::try_from(files.len()).map_err(|_| "too many files".to_owned())?;
        let upsert = DocUpsert {
            id: doc.id,
            index_hash,
            files,
            metadata: Some(metadata.ok_or("a document without .metadata")?),
            content,
            state: DocState::Ready,
            retry: None,
        };
        Ok((upsert, count, size))
    }

    /// Forwards one document's `Info` to `install_session` while it waits.
    struct InfoWait(crossbeam_channel::Sender<Result<PdfInfo, RenderError>>);

    impl RenderSink for InfoWait {
        fn on_render(&self, event: RenderEvent) {
            if let RenderEvent::Info { info, .. } = event {
                let _ = self.0.try_send(info);
            }
        }
    }

    /// Forwards a seam session's `Tile`, `Text`, `Links` and `PageError` events to its canvas.
    struct CanvasForward(Weak<SessionLink>);

    impl RenderSink for CanvasForward {
        fn on_render(&self, event: RenderEvent) {
            if !matches!(
                event,
                RenderEvent::Tile { .. }
                    | RenderEvent::Text { .. }
                    | RenderEvent::Links { .. }
                    | RenderEvent::PageError { .. }
            ) {
                return;
            }
            if let Some(canvas) = self.0.upgrade().and_then(|link| link.canvas()) {
                canvas.on_render(event);
            }
        }
    }

    /// A canvas-only session for `doc_id` of the installed library, so canvas tests (E11-E13) can
    /// draw a document without a `DocumentSession`. No wake closure is installed: tests call
    /// `update()` on the canvas themselves. Returns the session id.
    pub(crate) fn install_session(core: &Core, doc_id: &str) -> Result<u64, String> {
        let doc =
            DocId(uuid::Uuid::parse_str(doc_id).map_err(|_| "parse the document id".to_owned())?);
        let store = core.sync.store().ok_or("no store installed")?;
        let blobs = core.sync.blobs().ok_or("no blob cache installed")?;
        let id = core.sessions.next_id();
        let key = core.render.next_key();
        let link = Arc::new(SessionLink::new(id, doc, key));
        let files = store
            .files_of(doc)
            .map_err(|e| format!("list the files: {}", store_error_kind(&e)))?;
        let content_row = files
            .iter()
            .find(|f| f.name.ends_with(".content"))
            .ok_or("a document without .content")?;
        let content_bytes = blobs
            .get(&content_row.hash)
            .map_err(|e| format!("read the .content: {}", store_error_kind(&e)))?
            .ok_or("the .content is not cached")?;
        let content =
            Content::parse(&content_bytes).map_err(|_| "parse the .content".to_owned())?;
        let refs: Vec<FileRef<'_>> = files
            .iter()
            .map(|f| FileRef {
                name: &f.name,
                hash: f.hash,
            })
            .collect();
        let info = match files.iter().find(|f| f.name.ends_with(".pdf")) {
            Some(pdf) => Some(open_pdf(core, key, blobs.path_of(&pdf.hash))?),
            None => None,
        };
        let forward = Arc::new(CanvasForward(Arc::downgrade(&link)));
        let sink: Arc<dyn RenderSink> = forward.clone();
        core.render.route(key, Arc::downgrade(&sink));
        link.pdf_info.store(info.clone().map(Arc::new));
        link.pages.store(Arc::new(describe_pages(
            key,
            &content,
            &refs,
            info.as_ref(),
        )));
        core.sessions.register(id, &link);
        if let Ok(mut sessions) = SEAM_SESSIONS.lock() {
            sessions.push((link, forward));
        }
        Ok(id)
    }

    /// Opens a PDF in the pool under `key` and waits at most `INFO_WAIT` for its Info.
    fn open_pdf(
        core: &Core,
        key: pl_render::geom::DocKey,
        path: std::path::PathBuf,
    ) -> Result<PdfInfo, String> {
        let (tx, rx) = crossbeam_channel::bounded(1);
        let waiter: Arc<dyn RenderSink> = Arc::new(InfoWait(tx));
        core.render.route(key, Arc::downgrade(&waiter));
        core.render
            .with_pool(|p| {
                p.open(key, path, None);
                p.request_info(key);
            })
            .ok_or("the render pool is shut down")?;
        let answer = rx
            .recv_timeout(INFO_WAIT)
            .map_err(|_| "no PDF info within 3 s".to_owned());
        core.render.unroute(key);
        drop(waiter);
        answer?.map_err(|e| format!("PDF info: {}", render_error_kind(&e)))
    }

    /// The variant name of a store error (its text could name a path).
    fn store_error_kind(error: &pl_store::error::StoreError) -> &'static str {
        use pl_store::error::StoreError;
        match error {
            StoreError::Io(_) => "Io",
            StoreError::Sqlite(_) => "Sqlite",
            StoreError::Corrupt(_) => "Corrupt",
            StoreError::NewerSchema { .. } => "NewerSchema",
            StoreError::HashMismatch => "HashMismatch",
            StoreError::Format(_) => "Format",
        }
    }

    /// The variant name of a render error (MuPDF's text can contain the file path, pre-flight P3).
    fn render_error_kind(error: &RenderError) -> &'static str {
        match error {
            RenderError::MuPdf(_) => "MuPdf",
            RenderError::Password => "Password",
            RenderError::Io(_) => "Io",
            RenderError::Output(_) => "Output",
            RenderError::Format(_) => "Format",
            RenderError::Cancelled => "Cancelled",
            RenderError::BadPenFile(_) => "BadPenFile",
            RenderError::Calibration(_) => "Calibration",
        }
    }

    #[cfg(test)]
    mod tests {
        use super::super::super::CoreConfig;
        use super::*;

        fn core(root: &std::path::Path) -> Arc<Core> {
            let font_dir = std::path::PathBuf::from("/nonexistent-paperline-fonts");
            Core::start(CoreConfig {
                root: Some(root.to_owned()),
                font_dir,
                memory_keyring: true,
            })
            .unwrap()
        }

        /// The first document of the installed library whose file names satisfy `wanted`.
        fn doc_where(core: &Core, wanted: impl Fn(&[String]) -> bool) -> DocId {
            let store = core.sync.store().unwrap();
            let snapshot = store.snapshot();
            let names = |id: DocId| {
                store
                    .files_of(id)
                    .unwrap()
                    .into_iter()
                    .map(|f| f.name)
                    .collect::<Vec<_>>()
            };
            snapshot
                .docs
                .iter()
                .map(|d| d.id)
                .find(|id| wanted(&names(*id)))
                .unwrap()
        }

        #[test]
        fn a_synthetic_library_becomes_the_store_and_a_second_one_replaces_it() {
            let root = tempfile::tempdir().unwrap();
            let core = core(root.path());
            let shape = LibraryShape {
                notebooks: 3,
                pdfs: 2,
                epubs: 1,
                folders: 2,
            };
            install_library(&core, 7, shape).unwrap();
            let first = core.sync.store().unwrap().snapshot();
            assert_eq!(
                first.docs.len(),
                8,
                "3 notebooks, 2 PDFs, 1 EPUB, 2 folders"
            );
            assert_eq!(first.generation, 1);
            assert!(core.sync.blobs().is_some() && core.sync.account_paths().is_some());
            install_library(
                &core,
                8,
                LibraryShape {
                    notebooks: 1,
                    pdfs: 0,
                    epubs: 0,
                    folders: 0,
                },
            )
            .unwrap();
            assert_eq!(
                core.sync.store().unwrap().snapshot().docs.len(),
                1,
                "a second library in one process"
            );
            core.shutdown(Duration::from_millis(500));
        }

        #[test]
        fn a_library_with_images_adds_the_image_document_and_keeps_every_other_id() {
            // Review round 4: the seed bit adds one document; every other id is the plain
            // library's (the C++ tests pin them).
            let root = tempfile::tempdir().unwrap();
            let core = core(root.path());
            let shape = LibraryShape {
                notebooks: 1,
                pdfs: 1,
                epubs: 1,
                folders: 0,
            };
            let ids = |core: &Core| {
                let mut ids: Vec<uuid::Uuid> = core
                    .sync
                    .store()
                    .unwrap()
                    .snapshot()
                    .docs
                    .iter()
                    .map(|d| d.id.0)
                    .collect();
                ids.sort();
                ids
            };
            install_library(&core, 9, shape).unwrap();
            let plain = ids(&core);
            assert_eq!(plain.len(), 3);
            install_library(&core, 9 | WITH_IMAGES, shape).unwrap();
            let image = image_document().unwrap().id;
            let mut expected = plain.clone();
            expected.push(image.0);
            expected.sort();
            assert_eq!(ids(&core), expected);
            // The image document opens as a one-page notebook whose assets are cached.
            let id = install_session(&core, &image.0.to_string()).unwrap();
            let link = core.sessions.get(id).unwrap();
            assert_eq!(link.pages.load().len(), 1);
            assert!(link.pages.load()[0].rm.is_some());
            let files = core.sync.store().unwrap().files_of(image).unwrap();
            assert_eq!(files.iter().filter(|f| f.name.ends_with(".png")).count(), 2);
            assert!(files.iter().all(|f| f.cached));
            core.shutdown(Duration::from_millis(500));
        }

        #[test]
        fn a_seam_session_describes_a_pdf_after_its_info_and_a_notebook_without_one() {
            let root = tempfile::tempdir().unwrap();
            let core = core(root.path());
            install_library(
                &core,
                11,
                LibraryShape {
                    notebooks: 1,
                    pdfs: 1,
                    epubs: 0,
                    folders: 0,
                },
            )
            .unwrap();
            let pdf = doc_where(&core, |names| names.iter().any(|n| n.ends_with(".pdf")));
            let id = install_session(&core, &pdf.0.to_string()).unwrap();
            let link = core
                .sessions
                .get(id)
                .expect("the seam keeps its session alive");
            let info = link
                .pdf_info
                .load_full()
                .expect("a PDF session stores its Info");
            assert!(!info.pages.is_empty());
            assert_eq!(
                link.pages.load().len(),
                info.pages.len(),
                "one page description per PDF page"
            );
            let notebook = doc_where(&core, |names| {
                names.iter().any(|n| n.ends_with(".rm"))
                    && !names.iter().any(|n| n.ends_with(".pdf"))
            });
            let id = install_session(&core, &notebook.0.to_string()).unwrap();
            let link = core.sessions.get(id).unwrap();
            assert!(link.pdf_info.load().is_none());
            assert!(!link.pages.load().is_empty());
            assert!(install_session(&core, "not-a-uuid").is_err());
            core.shutdown(Duration::from_millis(500));
        }
    }
}
