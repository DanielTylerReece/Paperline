// SPDX-License-Identifier: AGPL-3.0-or-later
//! Task F2b: the reference library (spec §14) and the small end-to-end library.

use pl_testkit::cloud::reference::{REFERENCE_SEED, ReferenceLibrary, Shape};

#[test]
fn the_small_library_has_fifteen_documents_and_every_special_kind() {
    let lib = ReferenceLibrary::build(Shape::Small, 3);
    assert_eq!(lib.docs.len(), 15);
    let ids: std::collections::BTreeSet<_> = lib.docs.iter().map(|d| d.id).collect();
    assert_eq!(ids.len(), 15, "distinct ids");
    let s = &lib.special;
    for id in [s.pdf_long, s.dense_notebook, s.epub, s.notebook] {
        assert!(ids.contains(&id));
    }
    assert_eq!(s.pdf_long_pages, 40);
    assert!(s.doc_2400.is_none());
    assert!(s.encrypted_pdf.is_some_and(|e| ids.contains(&e)));
}

#[test]
fn the_dense_notebook_starts_with_the_20000_point_page() {
    let lib = ReferenceLibrary::build(Shape::Small, 3);
    let doc = lib
        .docs
        .iter()
        .find(|d| d.id == lib.special.dense_notebook)
        .unwrap();
    let first = doc.files.iter().find(|(n, _)| n.ends_with(".rm")).unwrap();
    assert_eq!(first.1, pl_format::fixtures::dense_page(3, 20_000));
}

#[test]
fn the_same_seed_builds_the_same_library() {
    // Both builds run in this process. For the protected PDF that proves the per-process memo, not the generator:
    // MuPDF encrypts it differently in each process (`ReferenceLibrary::build`'s doc). Every other file's bytes come
    // from the seed alone.
    let a = ReferenceLibrary::build(Shape::Small, 5);
    let b = ReferenceLibrary::build(Shape::Small, 5);
    assert_eq!(
        a.docs.iter().map(|d| d.id).collect::<Vec<_>>(),
        b.docs.iter().map(|d| d.id).collect::<Vec<_>>()
    );
    assert!(
        a.docs.iter().zip(&b.docs).all(|(x, y)| x.files == y.files),
        "byte-identical"
    );
}

#[test]
fn the_manifest_and_scenarios_name_the_special_documents() {
    let lib = ReferenceLibrary::build(Shape::Small, 3);
    let m = lib.manifest();
    assert_eq!(m["schema"], 1);
    assert_eq!(m["shape"], "small");
    assert_eq!(m["documents"], 15);
    assert_eq!(m["special"]["pdf_long"], lib.special.pdf_long.0.to_string());
    let names: Vec<&str> = lib.scenarios().iter().map(|(n, _)| *n).collect();
    assert_eq!(names, ["prepare", "start", "interact", "mem", "idle"]);
    let prepare = &lib.scenarios()[0].1;
    assert_eq!(prepare["steps"][0]["op"], "pair");
    assert_eq!(prepare["steps"][1]["op"], "wait_mirror");
    assert_eq!(prepare["steps"][1]["expect_docs"], 15);
    let interact = serde_json::to_string(&lib.scenarios()[2].1).unwrap();
    for measure in ["\"P3\"", "\"P4\"", "\"P5\"", "\"P6\"", "\"P7\""] {
        assert!(interact.contains(measure), "interact measures {measure}");
    }
}

#[test]
fn the_manifest_and_scenarios_need_no_payload() {
    for seed in [3, REFERENCE_SEED] {
        let lib = ReferenceLibrary::build(Shape::Small, seed);
        let (manifest, scenarios) = ReferenceLibrary::manifest_and_scenarios(Shape::Small, seed);
        assert_eq!(manifest, lib.manifest(), "seed {seed}");
        assert_eq!(scenarios, lib.scenarios(), "seed {seed}");
    }
}

#[test]
#[ignore = "slow: builds the full reference library (2,400-page and 500-page PDFs, 1,004 documents)"]
fn the_reference_library_matches_spec_14() {
    let lib = ReferenceLibrary::build(Shape::Reference, REFERENCE_SEED);
    let (manifest, scenarios) =
        ReferenceLibrary::manifest_and_scenarios(Shape::Reference, REFERENCE_SEED);
    assert_eq!(manifest, lib.manifest(), "the payload-free manifest");
    assert_eq!(scenarios, lib.scenarios(), "the payload-free scenarios");
    assert_eq!(lib.docs.len(), 1004);
    assert_eq!(
        lib.docs
            .iter()
            .map(|d| d.id)
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        1004,
        "distinct ids"
    );
    assert_eq!(lib.special.pdf_long_pages, 500);
    assert!(lib.special.doc_2400.is_some());
    assert!(lib.special.encrypted_pdf.is_none());
    // `"fileType":`, optional whitespace, then the quoted kind: matches A9's compact and pretty `.content` forms.
    let file_type_is = |b: &[u8], kind: &str| {
        let text = String::from_utf8_lossy(b);
        text.find("\"fileType\":").is_some_and(|i| {
            text[i + "\"fileType\":".len()..]
                .trim_start()
                .starts_with(&format!("\"{kind}\""))
        })
    };
    let content_of = |kind: &str| {
        lib.docs
            .iter()
            .filter(|d| {
                d.files
                    .iter()
                    .any(|(n, b)| n.ends_with(".content") && file_type_is(b, kind))
            })
            .count()
    };
    assert_eq!(content_of("notebook"), 601, "600 + the dense notebook");
    assert_eq!(
        content_of("pdf"),
        302,
        "300 + the 500-page and the 2,400-page PDFs"
    );
    assert_eq!(content_of("epub"), 101);
}
