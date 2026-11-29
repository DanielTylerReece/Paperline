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
            // Getter cases borrow one Index built on first use (a `static` in `setup`), so neither
            // harness measures dropping a 1,000-entry Index inside the case.
            index_parse => pl_format::index::Index::parse {
                setup: { let mut s = String::from("4\n0:.:1000:1000\n"); for i in 0..1000u32 { s.push_str(&format!("{i:064x}:0:{i:08x}-0000-4000-8000-000000000000:3:1\n")); } s.into_bytes() },
                run: |bytes: Vec<u8>| pl_format::index::Index::parse(&bytes).map(|i| i.lines().len()),
            }
            index_parse_verified => pl_format::index::Index::parse_verified {
                setup: { let mut s = String::from("4\n0:.:1000:1000\n"); for i in 0..1000u32 { s.push_str(&format!("{i:064x}:0:{i:08x}-0000-4000-8000-000000000000:3:1\n")); } let bytes = s.into_bytes(); let name = pl_format::ids::Hash::of(&bytes); (bytes, name) },
                run: |input: (Vec<u8>, pl_format::ids::Hash)| pl_format::index::Index::parse_verified(&input.0, &input.1).map(|i| i.lines().len()),
            }
            index_schema => pl_format::index::Index::schema {
                setup: { static I: std::sync::OnceLock<Result<pl_format::index::Index, pl_format::ids::FormatError>> = std::sync::OnceLock::new(); I.get_or_init(|| { let mut s = String::from("4\n0:.:1000:1000\n"); for i in 0..1000u32 { s.push_str(&format!("{i:064x}:0:{i:08x}-0000-4000-8000-000000000000:3:1\n")); } pl_format::index::Index::parse(s.as_bytes()) }) },
                run: |i: &'static Result<pl_format::index::Index, pl_format::ids::FormatError>| i.as_ref().map(|i| pl_format::index::Index::schema(i) == pl_format::index::Schema::V4),
            }
            index_lines => pl_format::index::Index::lines {
                setup: { static I: std::sync::OnceLock<Result<pl_format::index::Index, pl_format::ids::FormatError>> = std::sync::OnceLock::new(); I.get_or_init(|| { let mut s = String::from("4\n0:.:1000:1000\n"); for i in 0..1000u32 { s.push_str(&format!("{i:064x}:0:{i:08x}-0000-4000-8000-000000000000:3:1\n")); } pl_format::index::Index::parse(s.as_bytes()) }) },
                run: |i: &'static Result<pl_format::index::Index, pl_format::ids::FormatError>| i.as_ref().map(|i| pl_format::index::Index::lines(i).len()),
            }
            index_serialize => pl_format::index::Index::serialize {
                setup: { static I: std::sync::OnceLock<Result<pl_format::index::Index, pl_format::ids::FormatError>> = std::sync::OnceLock::new(); I.get_or_init(|| { let mut s = String::from("4\n0:.:1000:1000\n"); for i in 0..1000u32 { s.push_str(&format!("{i:064x}:0:{i:08x}-0000-4000-8000-000000000000:3:1\n")); } pl_format::index::Index::parse(s.as_bytes()) }) },
                run: |i: &'static Result<pl_format::index::Index, pl_format::ids::FormatError>| i.as_ref().map(|i| pl_format::index::Index::serialize(i, pl_format::index::Schema::V3).len()),
            }
            index_name => pl_format::index::Index::name {
                setup: { static I: std::sync::OnceLock<Result<pl_format::index::Index, pl_format::ids::FormatError>> = std::sync::OnceLock::new(); I.get_or_init(|| { let mut s = String::from("4\n0:.:1000:1000\n"); for i in 0..1000u32 { s.push_str(&format!("{i:064x}:0:{i:08x}-0000-4000-8000-000000000000:3:1\n")); } pl_format::index::Index::parse(s.as_bytes()) }) },
                run: |i: &'static Result<pl_format::index::Index, pl_format::ids::FormatError>| i.as_ref().map(|i| pl_format::index::Index::name(i, pl_format::index::Schema::V4)),
            }
            index_verify_name => pl_format::index::Index::verify_name {
                setup: { static I: std::sync::OnceLock<(Vec<u8>, Result<pl_format::index::Index, pl_format::ids::FormatError>)> = std::sync::OnceLock::new(); I.get_or_init(|| { let mut s = String::from("4\n0:.:1000:1000\n"); for i in 0..1000u32 { s.push_str(&format!("{i:064x}:0:{i:08x}-0000-4000-8000-000000000000:3:1\n")); } let index = pl_format::index::Index::parse(s.as_bytes()); (s.into_bytes(), index) }) },
                run: |s: &'static (Vec<u8>, Result<pl_format::index::Index, pl_format::ids::FormatError>)| s.1.as_ref().map(|i| pl_format::index::Index::verify_name(i, &s.0, &pl_format::ids::Hash::EMPTY_SHA256)),
            }
            index_crc32c_header => pl_format::index::crc32c_header {
                setup: vec![0x5au8; 1 << 16],
                run: |bytes: Vec<u8>| pl_format::index::crc32c_header(&bytes),
            }
            index_check_crc32c_header => pl_format::index::check_crc32c_header {
                setup: vec![0x5au8; 1 << 16],
                run: |bytes: Vec<u8>| pl_format::index::check_crc32c_header("md5=AAAA, crc32c=AAAAAA==", &bytes),
            }
            // --- end a5 ---
            // --- a6: json ---
            // --- end a6 ---
            // --- a7: template ---
            // --- end a7 ---
            // --- a8: rmdoc ---
            // --- end a8 ---
            // --- a9: fixtures ---
            // --- end a9 ---
        }
    };
}
