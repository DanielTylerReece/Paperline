// SPDX-License-Identifier: AGPL-3.0-or-later
// Benchmark cases for every pub fn in pl-format; included by divan.rs and gungraun.rs.
// Each task adds cases only between its own two marker lines.
macro_rules! cases {
    ($harness:ident) => {
        pl_bench::benches! { $harness;
            // --- a1: ids ---
            hash_of => pl_format::ids::Hash::of {
                setup: vec![0x5au8; 4096],
                run: |bytes: Vec<u8>| pl_format::ids::Hash::of(&bytes),
            }
            hash_from_hex => pl_format::ids::Hash::from_hex {
                setup: "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855".to_owned(),
                run: |s: String| pl_format::ids::Hash::from_hex(&s),
            }
            hash_to_hex => pl_format::ids::Hash::to_hex {
                setup: pl_format::ids::Hash::EMPTY_SHA256,
                run: |h: pl_format::ids::Hash| pl_format::ids::Hash::to_hex(&h),
            }
            doc_name_new => pl_format::ids::DocName::new::<String> {
                setup: "Synthetic notebook".to_owned(),
                run: |s: String| pl_format::ids::DocName::new::<String>(s),
            }
            doc_name_as_str => pl_format::ids::DocName::as_str {
                setup: pl_format::ids::DocName::new("Synthetic notebook"),
                run: |n: pl_format::ids::DocName| pl_format::ids::DocName::as_str(&n).len(),
            }
            // --- end a1 ---
            // --- a2: rm container ---
            // --- end a2 ---
            // --- a3: block views ---
            // --- end a3 ---
            // --- a4: scene ---
            // --- end a4 ---
            // --- a5: indexes ---
            // --- end a5 ---
            // --- a6: json ---
            // --- end a6 ---
            // --- a7: template ---
            template_parse => pl_format::template::Template::parse {
                setup: br#"{"formatVersion":1,"constants":[{"margin":"templateWidth < 1000 ? 60 : 120"},{"pitch":52}],"items":[{"type":"text","text":"Synthetic","fontSize":32,"position":{"x":"margin","y":40}},{"type":"path","data":["M","margin",0,"L","margin","templateHeight"]},{"type":"group","boundingBox":{"x":0,"y":120,"width":"templateWidth","height":"pitch"},"repeat":{"rows":"down"},"children":[{"type":"path","strokeWidth":1,"data":["M",0,0,"L","templateWidth",0]}]}]}"#.to_vec(),
                run: |bytes: Vec<u8>| pl_format::template::Template::parse(&bytes).is_ok(),
            }
            template_evaluate => pl_format::template::Template::evaluate {
                setup: pl_format::template::Template::parse(br#"{"formatVersion":1,"constants":[{"margin":"templateWidth < 1000 ? 60 : 120"},{"pitch":52}],"items":[{"type":"text","text":"Synthetic","fontSize":32,"position":{"x":"margin","y":40}},{"type":"path","data":["M","margin",0,"L","margin","templateHeight"]},{"type":"group","boundingBox":{"x":0,"y":120,"width":"templateWidth","height":"pitch"},"repeat":{"rows":"down"},"children":[{"type":"path","strokeWidth":1,"data":["M",0,0,"L","templateWidth",0]}]}]}"#),
                run: |t: Result<pl_format::template::Template, pl_format::ids::FormatError>| t.and_then(|t| pl_format::template::Template::evaluate(&t, &pl_format::template::TemplateEnv { template_width: 1404.0, template_height: 1872.0, parent_width: 1404.0 }).map(|p| p.len())),
            }
            // --- end a7 ---
            // --- a8: rmdoc ---
            // --- end a8 ---
            // --- a9: fixtures ---
            // --- end a9 ---
        }
    };
}
