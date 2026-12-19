// SPDX-License-Identifier: AGPL-3.0-or-later
//! Task C7: page descriptions for notebooks, PDFs and EPUBs (spec §8.6, §8.7).

use pl_format::fixtures::{self, PageSpec};
use pl_format::ids::Hash;
use pl_format::json::Content;
use pl_render::geom::{
    Background, DocKey, FileRef, NOTE_H, NOTE_W, PageKind, PdfInfo, PdfPageBox, TemplateRef,
    UNITS_PER_PT, describe_pages,
};

const KEY: DocKey = DocKey(42);

fn refs(files: &[(String, Vec<u8>)]) -> Vec<(String, Hash)> {
    files
        .iter()
        .map(|(n, b)| (n.clone(), Hash::of(b)))
        .collect()
}

fn as_refs(v: &[(String, Hash)]) -> Vec<FileRef<'_>> {
    v.iter()
        .map(|(n, h)| FileRef { name: n, hash: *h })
        .collect()
}

fn content_of(files: &[(String, Vec<u8>)]) -> Content {
    Content::parse(
        &files
            .iter()
            .find(|(n, _)| n.ends_with(".content"))
            .unwrap()
            .1,
    )
    .unwrap()
}

fn boxes(n: usize) -> PdfInfo {
    let rot = [0_u16, 90, 180, 270];
    PdfInfo {
        pages: (0..n)
            .map(|i| PdfPageBox {
                crop_w_pt: 540.0,
                crop_h_pt: 696.0,
                rotate: rot[i % 4],
            })
            .collect(),
    }
}

#[test]
fn notebook_pages_are_note_pages_with_their_rm_and_template() {
    let doc = fixtures::notebook(
        1,
        3,
        &PageSpec {
            strokes: 5,
            points_per_stroke: 10,
            layers: 1,
            text: false,
            template: "P Lines medium",
        },
    );
    let files = refs(&doc.files);
    let pages = describe_pages(KEY, &content_of(&doc.files), &as_refs(&files), None);
    assert_eq!(pages.len(), 3);
    for (i, p) in pages.iter().enumerate() {
        assert_eq!(
            (p.doc, p.number, p.geometry.kind),
            (KEY, i as u32 + 1, PageKind::Note)
        );
        assert_eq!((p.geometry.width, p.geometry.height), (NOTE_W, NOTE_H));
        let want = files
            .iter()
            .find(|(n, _)| n.ends_with(&format!("/{}.rm", p.page.0.hyphenated())))
            .map(|(_, h)| *h);
        assert_eq!(p.rm, want);
        assert_eq!(p.template.as_deref(), Some("P Lines medium"));
        assert_eq!(
            p.background,
            Background::Template(TemplateRef::Builtin("P Lines medium".to_owned()))
        );
    }
}

#[test]
fn pdf_pages_follow_redir_and_take_rotated_boxes() {
    let doc = fixtures::pdf_shell(2, b"%PDF placeholder".to_vec(), 4, &[1]);
    let files = refs(&doc.files);
    let pdf_hash = files.iter().find(|(n, _)| n.ends_with(".pdf")).unwrap().1;
    let pages = describe_pages(
        KEY,
        &content_of(&doc.files),
        &as_refs(&files),
        Some(&boxes(4)),
    );
    assert_eq!(pages.len(), 4);
    let p1 = &pages[1];
    assert_eq!(
        p1.geometry.kind,
        PageKind::PdfBacked {
            pdf_page: 1,
            rotate: 90
        }
    );
    assert!((p1.geometry.width - 696.0 * UNITS_PER_PT).abs() < 1e-3);
    assert_eq!(
        p1.background,
        Background::Pdf {
            source: pdf_hash,
            page: 1
        }
    );
    assert!(p1.rm.is_some(), "page 1 is annotated");
    assert!(pages[0].rm.is_none(), "page 0 never was");
}

#[test]
fn before_info_arrives_pdf_pages_are_provisional() {
    let doc = fixtures::pdf_shell(2, b"%PDF placeholder".to_vec(), 2, &[]);
    let files = refs(&doc.files);
    let pages = describe_pages(KEY, &content_of(&doc.files), &as_refs(&files), None);
    assert_eq!(pages.len(), 2);
    assert!(
        pages
            .iter()
            .all(|p| matches!(p.geometry.kind, PageKind::PdfBacked { rotate: 0, .. }))
    );
}

#[test]
fn epubs_without_a_generated_pdf_are_pending_or_empty() {
    let never_opened = fixtures::epub_shell(3, b"PK placeholder".to_vec(), None, 0);
    let files = refs(&never_opened.files);
    assert!(
        describe_pages(
            KEY,
            &content_of(&never_opened.files),
            &as_refs(&files),
            None
        )
        .is_empty()
    );
    let laid_out = fixtures::epub_shell(
        3,
        b"PK placeholder".to_vec(),
        Some(b"%PDF placeholder".to_vec()),
        3,
    );
    let files = refs(&laid_out.files);
    let info = PdfInfo {
        pages: vec![
            PdfPageBox {
                crop_w_pt: 445.0,
                crop_h_pt: 594.0,
                rotate: 0
            };
            3
        ],
    };
    let pages = describe_pages(
        KEY,
        &content_of(&laid_out.files),
        &as_refs(&files),
        Some(&info),
    );
    assert_eq!(pages.len(), 3);
    assert!(
        (pages[0].geometry.width - 445.0 * UNITS_PER_PT).abs() < 1e-3,
        "an EPUB page is its generated PDF page"
    );
    let without_pdf: Vec<_> = files
        .iter()
        .filter(|(n, _)| !n.ends_with(".pdf"))
        .cloned()
        .collect();
    let pending = describe_pages(
        KEY,
        &content_of(&laid_out.files),
        &as_refs(&without_pdf),
        None,
    );
    assert!(
        pending
            .iter()
            .all(|p| p.geometry.kind == PageKind::EpubPending)
    );
}

#[test]
fn methods_template_names_are_left_for_the_caller_to_resolve() {
    let doc = fixtures::notebook(
        5,
        1,
        &PageSpec {
            strokes: 1,
            points_per_stroke: 2,
            layers: 1,
            text: false,
            template: "0b4bd1d6-5f2b-4b6b-9b1f-7d1c2b3a4e5f:p",
        },
    );
    let files = refs(&doc.files);
    let p = &describe_pages(KEY, &content_of(&doc.files), &as_refs(&files), None)[0];
    assert_eq!(
        p.template.as_deref(),
        Some("0b4bd1d6-5f2b-4b6b-9b1f-7d1c2b3a4e5f:p")
    );
    assert_eq!(p.background, Background::None);
}

#[test]
fn describing_10000_pages_is_linear_and_quick() {
    // The time grows with the page count, not faster: 10,000 pages against 1,000, each the fastest
    // of five runs, with the fixture, `FileRef`s and Info built outside the timed region. Linear is a
    // ratio near 10; quadratic would be near 100. The small case is about 10 ms even in a debug build,
    // so runner noise cannot dominate it (240 pages took about 1 ms and a CI runner once measured a
    // ratio of 24.5); the bound of 30 leaves room for a loaded runner and still fails quadratic growth.
    let fastest = |n: u32| {
        let doc = fixtures::pdf_shell(6, b"%PDF placeholder".to_vec(), n, &[0, n / 2 - 1, n - 1]);
        let files = refs(&doc.files);
        let file_refs = as_refs(&files);
        let content = content_of(&doc.files);
        let info = boxes(n as usize);
        let mut best = std::time::Duration::MAX;
        for _ in 0..5 {
            let start = std::time::Instant::now();
            let pages = describe_pages(KEY, &content, &file_refs, Some(&info));
            best = best.min(start.elapsed());
            assert_eq!(pages.len(), n as usize);
            assert_eq!(pages.iter().filter(|p| p.rm.is_some()).count(), 3);
        }
        best
    };
    let (small, large) = (fastest(1_000), fastest(10_000));
    assert!(
        large < small * 30,
        "10,000 pages took {large:?}, 1,000 pages {small:?}"
    );
}

// --- Beyond the brief: the remaining rows of the description rules, file matching, and
// hostile content. Page ids below are invented for the tests.

/// Invented page ids.
const IDS: [&str; 6] = [
    "00000000-0000-4000-8000-00000000000a",
    "00000000-0000-4000-8000-00000000000b",
    "00000000-0000-4000-8000-00000000000c",
    "00000000-0000-4000-8000-00000000000d",
    "00000000-0000-4000-8000-00000000000e",
    "00000000-0000-4000-8000-00000000000f",
];

/// A version-2 `.content` of `file_type` whose live pages are `(template, redir)`, in order.
fn v2(file_type: &str, pages: &[(Option<&str>, Option<u64>)]) -> Content {
    let entries: Vec<String> = pages
        .iter()
        .zip(IDS)
        .enumerate()
        .map(|(i, ((template, redir), id))| {
            let mut e =
                format!(r#"{{"id": "{id}", "idx": {{"timestamp": "1:1", "value": "b{i}"}}"#);
            if let Some(t) = template {
                e += &format!(r#", "template": {{"timestamp": "1:2", "value": "{t}"}}"#);
            }
            if let Some(r) = redir {
                e += &format!(r#", "redir": {{"timestamp": "1:1", "value": {r}}}"#);
            }
            e + "}"
        })
        .collect();
    let json = format!(
        r#"{{"fileType": "{file_type}", "formatVersion": 2, "cPages": {{"pages": [{}]}}}}"#,
        entries.join(", ")
    );
    Content::parse(json.as_bytes()).unwrap()
}

/// The invented hash of the file `name`.
fn hash_of(name: &str) -> Hash {
    Hash::of(name.as_bytes())
}

fn note_size(p: &pl_render::geom::PageDescriptor) -> bool {
    (p.geometry.width, p.geometry.height) == (NOTE_W, NOTE_H)
}

#[test]
fn template_names_choose_the_background_of_note_pages() {
    let content = v2(
        "notebook",
        &[
            (Some("P Grid small"), None),
            (Some(""), None),
            (None, None),
            (Some("0B4BD1D6-5F2B-4B6B-9B1F-7D1C2B3A4E5F:p"), None),
            (Some("not-a-uuid:p"), None),
            (Some("0b4bd1d6-5f2b-4b6b-9b1f-7d1c2b3a4e5f:q"), None),
        ],
    );
    let pages = describe_pages(KEY, &content, &[], None);
    let got: Vec<_> = pages
        .iter()
        .map(|p| (p.number, p.template.as_deref(), p.background.clone()))
        .collect();
    let builtin = |n: &str| Background::Template(TemplateRef::Builtin(n.to_owned()));
    assert_eq!(
        got,
        [
            (1, Some("P Grid small"), builtin("P Grid small")),
            (2, None, Background::None), // an empty name is no template
            (3, None, Background::None),
            // A Methods reference in any case the uuid crate parses: the bridge resolves it.
            (
                4,
                Some("0B4BD1D6-5F2B-4B6B-9B1F-7D1C2B3A4E5F:p"),
                Background::None
            ),
            (5, Some("not-a-uuid:p"), builtin("not-a-uuid:p")),
            (
                6,
                Some("0b4bd1d6-5f2b-4b6b-9b1f-7d1c2b3a4e5f:q"),
                builtin("0b4bd1d6-5f2b-4b6b-9b1f-7d1c2b3a4e5f:q")
            ),
        ]
    );
    assert!(
        pages
            .iter()
            .all(|p| p.geometry.kind == PageKind::Note && note_size(p))
    );
    assert!(pages.iter().all(|p| p.doc == KEY && p.rm.is_none()));
}

#[test]
fn rm_and_pdf_files_are_matched_by_their_exact_names() {
    let content = v2("pdf", &[(Some("Blank"), Some(0)), (Some("Blank"), Some(1))]);
    let upper = IDS[0].to_uppercase();
    let names = [
        format!("doc/{upper}.rm"), // not the lowercase hyphenated id
        format!("{}.rm", IDS[0]),  // no '/' before the id
        format!("doc/{}.rm.bak", IDS[0]),
        format!("doc/x{}.rm", IDS[0]), // more than the id after the '/'
        "doc.PDF".to_owned(),          // not `.pdf`
        format!("doc/{}.rm", IDS[0]),  // page 0's .rm
        format!("a/b/{}.rm", IDS[1]),  // page 1's: the text after the last '/'
        "doc.pdf".to_owned(),          // the PDF
        format!("other/{}.rm", IDS[0]), // a second match: the first one wins
        "second.pdf".to_owned(),       // so does the first PDF
    ];
    let files: Vec<FileRef<'_>> = names
        .iter()
        .map(|n| FileRef {
            name: n,
            hash: hash_of(n),
        })
        .collect();
    let pages = describe_pages(KEY, &content, &files, Some(&boxes(2)));
    assert_eq!(pages[0].rm, Some(hash_of(&names[5])));
    assert_eq!(pages[1].rm, Some(hash_of(&names[6])));
    let pdf = hash_of("doc.pdf");
    assert_eq!(
        (pages[0].background.clone(), pages[1].background.clone()),
        (
            Background::Pdf {
                source: pdf,
                page: 0
            },
            Background::Pdf {
                source: pdf,
                page: 1
            }
        )
    );
    assert_eq!(
        pages[0].template.as_deref(),
        Some("Blank"),
        "a PDF page keeps its name"
    );
}

#[test]
fn pdf_pages_without_a_usable_box_or_file_stay_drawable() {
    let pdf_file = ["doc.pdf".to_owned()];
    let with_pdf: Vec<FileRef<'_>> = pdf_file
        .iter()
        .map(|n| FileRef {
            name: n,
            hash: hash_of(n),
        })
        .collect();
    let source = hash_of("doc.pdf");
    let pages_of = [
        (Some("Blank"), Some(0)),
        (Some("Blank"), Some(1)),
        (Some("Blank"), Some(u64::from(u32::MAX))),
        (Some("P Dots S"), None), // an inserted note page
    ];

    // Info covers only page 0: the rest of the PDF's pages are out of its range.
    let pdf = describe_pages(KEY, &v2("pdf", &pages_of), &with_pdf, Some(&boxes(1)));
    assert_eq!(
        pdf.iter().map(|p| p.geometry.kind).collect::<Vec<_>>(),
        [
            PageKind::PdfBacked {
                pdf_page: 0,
                rotate: 0
            },
            PageKind::Note,
            PageKind::Note,
            PageKind::Note
        ]
    );
    assert_eq!(
        pdf.iter().map(|p| p.background.clone()).collect::<Vec<_>>(),
        [
            Background::Pdf { source, page: 0 },
            Background::None,
            Background::None,
            Background::Template(TemplateRef::Builtin("P Dots S".to_owned())),
        ]
    );
    assert!(pdf[1..].iter().all(note_size));

    // The same for an EPUB: its pages past the generated PDF are still pending.
    let epub = describe_pages(KEY, &v2("epub", &pages_of), &with_pdf, Some(&boxes(1)));
    assert_eq!(
        epub.iter().map(|p| p.geometry.kind).collect::<Vec<_>>(),
        [
            PageKind::PdfBacked {
                pdf_page: 0,
                rotate: 0
            },
            PageKind::EpubPending,
            PageKind::EpubPending,
            PageKind::Note
        ]
    );
    assert_eq!(epub[1].background, Background::None);
    assert_eq!(epub[1].template.as_deref(), Some("Blank"));

    // Before Info: provisional PDF pages at note size, over the PDF.
    let provisional = describe_pages(KEY, &v2("pdf", &pages_of), &with_pdf, None);
    for (p, r) in provisional.iter().zip([0, 1, u32::MAX]) {
        assert_eq!(
            p.geometry.kind,
            PageKind::PdfBacked {
                pdf_page: r,
                rotate: 0
            }
        );
        assert!(note_size(p));
        assert_eq!(p.background, Background::Pdf { source, page: r });
    }

    // An Info but no PDF among the files: the box, no background.
    let no_file = describe_pages(KEY, &v2("pdf", &pages_of), &[], Some(&boxes(2)));
    assert_eq!(
        no_file[1].geometry.kind,
        PageKind::PdfBacked {
            pdf_page: 1,
            rotate: 90
        }
    );
    assert_eq!(no_file[1].background, Background::None);

    // Neither an Info nor a PDF: note pages with no background (the session says "Unable to
    // view"); the inserted page keeps its template.
    let nothing = describe_pages(KEY, &v2("pdf", &pages_of), &[], None);
    assert!(
        nothing[..3]
            .iter()
            .all(|p| p.geometry.kind == PageKind::Note
                && p.background == Background::None
                && note_size(p))
    );
    assert_eq!(
        nothing[3].background,
        Background::Template(TemplateRef::Builtin("P Dots S".to_owned()))
    );
}

#[test]
fn documents_without_pages_describe_nothing() {
    for json in [
        &b"{}"[..],
        br#"{"fileType": "pdf", "cPages": {"pages": []}}"#,
        br#"{"fileType": "notebook", "pages": "not a list"}"#,
    ] {
        let content = Content::parse(json).unwrap();
        assert!(describe_pages(KEY, &content, &[], Some(&boxes(3))).is_empty());
    }
}

#[test]
fn a_notebook_page_ignores_a_stray_redir_and_keeps_its_template() {
    // Only PDF and EPUB documents have source pages; a `redir` anywhere else is ignored, even with
    // a `.pdf` among the files and an Info at hand.
    let pdf_file = ["doc.pdf".to_owned()];
    let files: Vec<FileRef<'_>> = pdf_file
        .iter()
        .map(|n| FileRef {
            name: n,
            hash: hash_of(n),
        })
        .collect();
    let pages_of = [
        (Some("P Lines medium"), Some(0)),
        (Some("P Lines medium"), None),
    ];
    for file_type in ["notebook", "", "folder-or-unknown"] {
        for info in [None, Some(boxes(2))] {
            let pages = describe_pages(KEY, &v2(file_type, &pages_of), &files, info.as_ref());
            assert_eq!(pages.len(), 2);
            for p in &pages {
                assert_eq!(
                    p.geometry.kind,
                    PageKind::Note,
                    "{file_type:?} page {}",
                    p.number
                );
                assert!(note_size(p));
                assert_eq!(
                    p.background,
                    Background::Template(TemplateRef::Builtin("P Lines medium".to_owned())),
                    "{file_type:?} page {}",
                    p.number
                );
            }
        }
    }
}
