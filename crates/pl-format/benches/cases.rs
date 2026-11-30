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
            rm_parse_page => pl_format::rm::file::RmFile::parse {
                // 64 stroke blocks of 100 v2 points (the P3/P12 input shape), typed views included.
                setup: {
                    let mut v = pl_format::rm::file::HEADER.to_vec();
                    for i in 0..64u64 {
                        let stroke = pl_format::rm::blocks::BlockView::Line(pl_format::rm::blocks::LineItem {
                            envelope: pl_format::rm::blocks::ItemEnvelope {
                                parent: pl_format::crdt::CrdtId { author: 0, counter: 11 },
                                id: pl_format::crdt::CrdtId { author: 1, counter: 20 + i },
                                left: pl_format::crdt::CrdtId { author: 1, counter: 19 + i },
                                right: pl_format::crdt::CrdtId::NULL,
                                deleted_length: 0,
                            },
                            line: Some(pl_format::rm::blocks::Line {
                                tool: 15, color: 0, thickness_scale: 2.0, starting_length: 0.0,
                                points: vec![pl_format::rm::blocks::Point { x: 1.0, y: 2.0, speed: 3, width: 16, direction: 5, pressure: 128 }; 100],
                                argb: None, move_id: None,
                            }),
                        });
                        v.extend_from_slice(&pl_format::rm::blocks::encode_block(&stroke, 0x05, 2, 2).unwrap_or_default());
                    }
                    v
                },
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
                // 64 valid MigrationInfo blocks at the catalogued version: `any` checks every one.
                setup: {
                    let mut v = pl_format::rm::file::HEADER.to_vec();
                    for i in 0..64u64 {
                        let migration = pl_format::rm::blocks::BlockView::Migration(pl_format::rm::blocks::MigrationInfo {
                            migration_id: pl_format::crdt::CrdtId { author: 1, counter: 1 + i },
                            is_device: true,
                            unknown: Some(false),
                        });
                        v.extend_from_slice(&pl_format::rm::blocks::encode_block(&migration, 0x00, 1, 1).unwrap_or_default());
                    }
                    pl_format::rm::file::RmFile::parse(&v)
                },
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
            encode_block => pl_format::rm::blocks::encode_block {
                setup: pl_format::rm::blocks::BlockView::Line(pl_format::rm::blocks::LineItem {
                    envelope: pl_format::rm::blocks::ItemEnvelope {
                        parent: pl_format::crdt::CrdtId { author: 0, counter: 11 },
                        id: pl_format::crdt::CrdtId { author: 1, counter: 20 },
                        left: pl_format::crdt::CrdtId::NULL,
                        right: pl_format::crdt::CrdtId::NULL,
                        deleted_length: 0,
                    },
                    line: Some(pl_format::rm::blocks::Line {
                        tool: 15, color: 0, thickness_scale: 2.0, starting_length: 0.0,
                        points: vec![pl_format::rm::blocks::Point { x: 1.0, y: 2.0, speed: 3, width: 16, direction: 5, pressure: 128 }; 100],
                        argb: None, move_id: None,
                    }),
                }),
                run: |view: pl_format::rm::blocks::BlockView| pl_format::rm::blocks::encode_block(&view, 0x05, 2, 2),
            }
            rm_author_index => pl_format::rm::file::RmFile::author_index {
                setup: {
                    let author = uuid::Uuid::from_u128(0x5a5a5a5a_0000_4000_8000_00000000000a);
                    let table = pl_format::rm::blocks::BlockView::AuthorIds(pl_format::rm::blocks::AuthorIds { authors: vec![(1, author)] });
                    let mut v = pl_format::rm::file::HEADER.to_vec();
                    v.extend_from_slice(&pl_format::rm::blocks::encode_block(&table, 0x09, 1, 1).unwrap_or_default());
                    v
                },
                run: |bytes: Vec<u8>| pl_format::rm::file::RmFile::parse(&bytes).map(|f| pl_format::rm::file::RmFile::author_index(&f, uuid::Uuid::from_u128(0x5a5a5a5a_0000_4000_8000_00000000000a))),
            }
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
