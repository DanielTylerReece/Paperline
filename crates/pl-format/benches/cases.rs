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
            crdt_is_null => pl_format::crdt::CrdtId::is_null {
                setup: pl_format::crdt::CrdtId { author: 1, counter: 7 },
                run: |id: pl_format::crdt::CrdtId| pl_format::crdt::CrdtId::is_null(&id),
            }
            crdt_is_sentinel => pl_format::crdt::CrdtId::is_sentinel {
                setup: pl_format::crdt::CrdtId::ANCHOR_TOP,
                run: |id: pl_format::crdt::CrdtId| pl_format::crdt::CrdtId::is_sentinel(&id),
            }
            rm_parse => pl_format::rm::file::RmFile::parse {
                setup: { let mut v = pl_format::rm::file::HEADER.to_vec(); for i in 0..64u8 { v.extend_from_slice(&[4, 0, 0, 0, 0, 1, 1, 0x7e, i, i, i, i]); } v },
                run: |bytes: Vec<u8>| pl_format::rm::file::RmFile::parse(&bytes).map(|f| f.blocks().len()),
            }
            rm_encode => pl_format::rm::file::RmFile::encode {
                setup: { let mut v = pl_format::rm::file::HEADER.to_vec(); for i in 0..64u8 { v.extend_from_slice(&[4, 0, 0, 0, 0, 1, 1, 0x7e, i, i, i, i]); } pl_format::rm::file::RmFile::parse(&v) },
                run: |f: Result<pl_format::rm::file::RmFile, pl_format::ids::FormatError>| f.map(|f| pl_format::rm::file::RmFile::encode(&f)),
            }
            rm_blocks => pl_format::rm::file::RmFile::blocks {
                setup: pl_format::rm::file::RmFile::parse(pl_format::rm::file::HEADER),
                run: |f: Result<pl_format::rm::file::RmFile, pl_format::ids::FormatError>| f.map(|f| pl_format::rm::file::RmFile::blocks(&f).len()),
            }
            rm_is_newer => pl_format::rm::file::RmFile::is_newer_than_catalogue {
                setup: { let mut v = pl_format::rm::file::HEADER.to_vec(); for i in 0..64u8 { v.extend_from_slice(&[4, 0, 0, 0, 0, 1, 1, 0x00, i, i, i, i]); } pl_format::rm::file::RmFile::parse(&v) },
                run: |f: Result<pl_format::rm::file::RmFile, pl_format::ids::FormatError>| f.map(|f| pl_format::rm::file::RmFile::is_newer_than_catalogue(&f)),
            }
            block_header => pl_format::rm::file::Block::header {
                setup: { let mut v = pl_format::rm::file::HEADER.to_vec(); v.extend_from_slice(&[1, 0, 0, 0, 0, 1, 1, 0x7e, 9]); pl_format::rm::file::RmFile::parse(&v) },
                run: |f: Result<pl_format::rm::file::RmFile, pl_format::ids::FormatError>| f.map(|f| pl_format::rm::file::Block::header(&f.blocks()[0])),
            }
            block_raw => pl_format::rm::file::Block::raw {
                setup: { let mut v = pl_format::rm::file::HEADER.to_vec(); v.extend_from_slice(&[1, 0, 0, 0, 0, 1, 1, 0x7e, 9]); pl_format::rm::file::RmFile::parse(&v) },
                run: |f: Result<pl_format::rm::file::RmFile, pl_format::ids::FormatError>| f.map(|f| pl_format::rm::file::Block::raw(&f.blocks()[0]).len()),
            }
            block_view => pl_format::rm::file::Block::view {
                setup: { let mut v = pl_format::rm::file::HEADER.to_vec(); v.extend_from_slice(&[1, 0, 0, 0, 0, 1, 1, 0x7e, 9]); pl_format::rm::file::RmFile::parse(&v) },
                run: |f: Result<pl_format::rm::file::RmFile, pl_format::ids::FormatError>| f.map(|f| pl_format::rm::file::Block::view(&f.blocks()[0]).is_some()),
            }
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
            // --- end a7 ---
            // --- a8: rmdoc ---
            // --- end a8 ---
            // --- a9: fixtures ---
            // --- end a9 ---
        }
    };
}
