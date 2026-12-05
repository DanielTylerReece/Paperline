// SPDX-License-Identifier: AGPL-3.0-or-later
//! Writes fuzz corpora seeded from the synthetic fixture generator (spec §15.1).
//! Usage: cargo run -p pl-format --example fuzz_seed -- <corpus root>
//! Creates <root>/rm_parse, <root>/index_parse, <root>/template_eval and <root>/rmdoc_read.

use pl_format::fixtures::{self, LibraryShape, PageSpec};
use pl_format::index::Schema;
use std::fs;
use std::path::PathBuf;

/// Invented Methods templates (never device files; index Global Constraints, "Templates").
const TEMPLATES: [&str; 3] = [
    r#"{"formatVersion":1,"constants":[{"margin":"templateWidth < 1000 ? 60 : 120"},{"pitch":52}],"items":[{"type":"text","text":"Synthetic","fontSize":32,"position":{"x":"margin","y":40}},{"type":"path","data":["M","margin",0,"L","margin","templateHeight"]},{"type":"group","boundingBox":{"x":0,"y":120,"width":"templateWidth","height":"pitch"},"repeat":{"rows":"down"},"children":[{"type":"path","strokeWidth":1,"data":["M",0,0,"L","templateWidth",0]}]}]}"#,
    r#"{"formatVersion":1,"constants":[{"cell":"parentWidth / 26"}],"items":[{"type":"group","boundingBox":{"x":0,"y":0,"width":"cell","height":"cell"},"repeat":{"rows":"down","columns":"right"},"children":[{"type":"path","data":["M",0,0,"L","cell",0,"L","cell","cell","Z"]}]}]}"#,
    r#"{"formatVersion":1,"constants":[{"d":"templateWidth > 1500 && templateHeight > 2000 ? 64 : 48"}],"items":[{"type":"group","visible":"d > 0","boundingBox":{"x":"d / 2","y":"d / 2","width":"d","height":"d"},"repeat":{"rows":"down","columns":"right"},"children":[{"type":"path","strokeWidth":3,"data":["M",0,0,"L",1,0]}]}]}"#,
];

/// Expression sources for `template_eval`, which also reads each input as one expression.
const EXPRESSIONS: [&str; 8] = [
    "templateWidth < 1000 ? 60 : 120",
    "parentWidth / 26",
    "templateWidth > 1500 && templateHeight > 2000 ? 64 : 48",
    "-(templateHeight - 2 * 52) % 7 + !0",
    "templateWidth == 1404 || templateHeight != 1872 ? +3.5 : -0.5",
    "((1 <= 2) >= 0) * (3 / 0)",
    "neverDefined ? 1 : e",
    "1e308 * 10",
];

/// Drawing environments (template width, template height, parent width) for `template_eval`
/// seeds in its environment form: a 0x00 byte, three little-endian f64, then the template.
const ENVS: [(f64, f64, f64); 5] = [
    (1872.0, 1404.0, 1872.0),
    (1600.0, 2200.0, 1600.0),
    (0.0, 0.0, 0.0),
    (-1e300, 1e300, 0.5),
    (f64::NAN, 1.0, f64::INFINITY),
];

fn main() -> std::io::Result<()> {
    let root = PathBuf::from(
        std::env::args()
            .nth(1)
            .ok_or_else(|| std::io::Error::other("usage: fuzz_seed <corpus root>"))?,
    );
    let (rm, index, template, rmdoc) = (
        root.join("rm_parse"),
        root.join("index_parse"),
        root.join("template_eval"),
        root.join("rmdoc_read"),
    );
    for dir in [&rm, &index, &template, &rmdoc] {
        fs::create_dir_all(dir)?;
    }
    let pages = [
        fixtures::pen_matrix_page(1),
        fixtures::dense_page(2, 2_000),
        fixtures::typed_text_page(3),
        fixtures::image_page(4),
        pl_format::rm::file::HEADER.to_vec(),
    ];
    for (i, bytes) in pages.iter().enumerate() {
        fs::write(rm.join(format!("page-{i}.rm")), bytes)?;
    }
    let spec = PageSpec {
        strokes: 6,
        points_per_stroke: 12,
        layers: 2,
        text: true,
        template: "Blank",
    };
    let mut docs = fixtures::library(
        5,
        &LibraryShape {
            notebooks: 3,
            pdfs: 2,
            epubs: 1,
            folders: 2,
        },
        &|_, _, pages| format!("%PDF-1.7 placeholder {pages}").into_bytes(),
    );
    docs.push(fixtures::notebook(6, 2, &spec));
    let mut n = 0;
    let mut entries = Vec::new();
    for doc in &docs {
        for (name, bytes) in &doc.files {
            if name.ends_with(".rm") {
                fs::write(rm.join(format!("doc-{n}.rm")), bytes)?;
                n += 1;
            }
        }
        for schema in [Schema::V3, Schema::V4] {
            let (hash, bytes) = fixtures::doc_index(doc, schema);
            fs::write(index.join(hash.to_hex()), bytes)?;
        }
        let zip = pl_format::rmdoc::write_rmdoc(&doc.files).map_err(std::io::Error::other)?;
        fs::write(rmdoc.join(format!("doc-{}.rmdoc", entries.len())), zip)?;
        let (v4, _) = fixtures::doc_index(doc, Schema::V4);
        entries.push((
            doc.id,
            v4,
            doc.files.len() as u32,
            doc.files.iter().map(|(_, b)| b.len() as u64).sum::<u64>(),
        ));
    }
    for schema in [Schema::V3, Schema::V4] {
        let (hash, bytes) = fixtures::root_index(&entries, schema);
        fs::write(index.join(hash.to_hex()), bytes)?;
    }
    for (i, json) in TEMPLATES.iter().enumerate() {
        fs::write(template.join(format!("template-{i}.json")), json)?;
    }
    for (i, src) in EXPRESSIONS.iter().enumerate() {
        fs::write(template.join(format!("expression-{i}.txt")), src)?;
    }
    for (i, (w, h, p)) in ENVS.iter().enumerate() {
        for (j, json) in TEMPLATES.iter().enumerate() {
            let mut seed = vec![0u8];
            for v in [w, h, p] {
                seed.extend_from_slice(&v.to_le_bytes());
            }
            seed.extend_from_slice(json.as_bytes());
            fs::write(template.join(format!("env-{i}-template-{j}.bin")), seed)?;
        }
    }
    println!(
        "fuzz corpora: {} pages, {} indexes, {} templates, {} expressions, {} environment seeds, {} archives in {}",
        n + pages.len(),
        2 * docs.len() + 2,
        TEMPLATES.len(),
        EXPRESSIONS.len(),
        ENVS.len() * TEMPLATES.len(),
        docs.len(),
        root.display()
    );
    Ok(())
}
