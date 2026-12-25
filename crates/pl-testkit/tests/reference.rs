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
    assert_eq!(
        names,
        ["pair", "prepare", "start", "interact", "mem", "idle"]
    );
    let pair = &lib.scenarios()[0].1;
    assert_eq!(pair["steps"][1]["op"], "wait_mirror");
    assert_eq!(pair["steps"][1]["expect_docs"], 15);
    let interact = serde_json::to_string(&lib.scenarios()[3].1).unwrap();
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

/// What the library's Files view shows at the root, counted from each document's metadata as the app reads it (not
/// trashed, not in a folder, not a template).
fn shown_at_root(lib: &ReferenceLibrary) -> usize {
    use pl_format::json::{DocKind, Metadata, Parent};
    lib.docs
        .iter()
        .filter(|d| {
            let meta = d
                .files
                .iter()
                .find(|(name, _)| name.ends_with(".metadata"))
                .map(|(_, bytes)| Metadata::parse(bytes).unwrap())
                .unwrap();
            meta.parent() == Parent::Root && meta.kind() != DocKind::Template && !meta.deleted()
        })
        .count()
}

/// `wait_mirror` waits until the library's `countAll` equals `expect_docs`, and `countAll` counts the Files view at
/// the root (pl-logic `library::compute`), which never shows the trash: `fixtures::place` puts about 5 % of the
/// generated documents there. CI's first `scenario-mem` run (run 51653592127) mirrored every document within 2 s of
/// pairing, then waited out 600 s at `countAll 948` for an `expect_docs` of 1004.
#[test]
fn wait_mirror_expects_what_the_library_shows_at_the_root() {
    // The reference shape from its outline (no payloads): the count the real app reached in CI.
    let (manifest, scenarios) =
        ReferenceLibrary::manifest_and_scenarios(Shape::Reference, REFERENCE_SEED);
    assert_eq!(manifest["documents"], 1004);
    assert_eq!(scenarios[0].0, "pair");
    assert_eq!(scenarios[0].1["steps"][1]["op"], "wait_mirror");
    assert_eq!(scenarios[0].1["steps"][1]["expect_docs"], 948);
    // The small shape, counted here from the metadata.
    for seed in [3, REFERENCE_SEED] {
        let lib = ReferenceLibrary::build(Shape::Small, seed);
        let pair = &lib.scenarios()[0].1;
        assert_eq!(
            pair["steps"][1]["expect_docs"],
            shown_at_root(&lib),
            "seed {seed}"
        );
    }
}

/// The driver pairs through the pairing bridge, not first run's screens, so the main window stays on first run for the
/// rest of that launch and nothing there asks for library thumbnails: CI's second `scenario-mem` run (run
/// 51664680251) paired and mirrored, then timed out in `wait_thumbs` with "no thumbnails drawn". Pairing and the
/// mirror are therefore a launch of their own that ends there; `prepare` starts paired, on the library screen, as
/// every later launch does, and no other scenario pairs.
#[test]
fn pairing_is_a_launch_of_its_own_and_prepare_starts_paired() {
    let ops = |scenario: &serde_json::Value| -> Vec<String> {
        scenario["steps"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["op"].as_str().unwrap().to_owned())
            .collect()
    };
    for shape in [Shape::Small, Shape::Reference] {
        let (_, scenarios) = ReferenceLibrary::manifest_and_scenarios(shape, REFERENCE_SEED);
        assert_eq!(scenarios[0].0, "pair");
        assert_eq!(
            ops(&scenarios[0].1),
            ["pair", "wait_mirror", "quit"],
            "{shape:?}"
        );
        assert_eq!(scenarios[1].0, "prepare");
        let prepare = ops(&scenarios[1].1);
        assert_eq!(
            prepare[..2],
            ["wait_first_frame", "wait_thumbs"],
            "{shape:?}"
        );
        assert_eq!(prepare.last().map(String::as_str), Some("quit"));
        for (name, scenario) in &scenarios[1..] {
            assert!(
                !ops(scenario).iter().any(|op| op == "pair"),
                "{shape:?}: {name} pairs"
            );
        }
    }
}

/// A `wait_sharp` after a `zoom` waits for a sharp frame newer than the zoom's end (index CA109), and a zoom that
/// stays within one 1.25× tile level keeps the tiles it has, so no such frame ever comes. The document opens at its
/// fit zoom, which depends on the window: 23.5 % for the long PDF in CI's Xvfb window, so the old first zoom "to 25 %"
/// ended at 24.5 % and CI's third `scenario-mem` run (run 51674493022) timed out in that `wait_sharp`. So the first
/// zoom of a gesture block goes to at least 200 % (at least 2× any fit zoom up to 100 %), and each zoom with a
/// `wait_sharp` after it differs from the zoom before it by at least 2×.
#[test]
fn every_zoom_with_a_wait_sharp_after_it_leaves_its_tile_level() {
    for shape in [Shape::Small, Shape::Reference] {
        let (_, scenarios) = ReferenceLibrary::manifest_and_scenarios(shape, REFERENCE_SEED);
        for (name, scenario) in &scenarios {
            let steps = scenario["steps"].as_array().unwrap();
            // The zoom the document is at before each step: unknown (its fit zoom) after an open.
            let mut current: Option<f64> = None;
            for (i, step) in steps.iter().enumerate() {
                match step["op"].as_str().unwrap() {
                    "open" => current = None,
                    "zoom" => {
                        let target = step["to_percent"].as_f64().unwrap();
                        let waits = steps.get(i + 1).is_some_and(|s| s["op"] == "wait_sharp");
                        if waits {
                            match current {
                                None => assert!(
                                    target >= 200.0,
                                    "{shape:?} {name} step {i}: the first zoom after an open goes to {target} %"
                                ),
                                Some(from) => assert!(
                                    target / from >= 2.0 || from / target >= 2.0,
                                    "{shape:?} {name} step {i}: {from} % to {target} % stays near its tile level"
                                ),
                            }
                        }
                        current = Some(target);
                    }
                    _ => {}
                }
            }
        }
    }
}
