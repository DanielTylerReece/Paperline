// SPDX-License-Identifier: AGPL-3.0-or-later
// Benchmark cases for every pub fn in pl-format; included by divan.rs and gungraun.rs.
// Each task adds cases only between its own two marker lines.
macro_rules! cases {
    ($harness:ident) => {
        pl_bench::benches! { $harness;
            // --- a1: ids ---
            hash_of => pl_format::ids::Hash::of {
                setup: vec![0x5au8; 4096],
                run: |bytes: &Vec<u8>| pl_format::ids::Hash::of(bytes),
            }
            hash_from_hex => pl_format::ids::Hash::from_hex {
                setup: "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855".to_owned(),
                run: |s: &String| pl_format::ids::Hash::from_hex(s),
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
                setup: { static N: std::sync::OnceLock<pl_format::ids::DocName> = std::sync::OnceLock::new(); N.get_or_init(|| pl_format::ids::DocName::new("Synthetic notebook")) },
                run: |n: &'static pl_format::ids::DocName| pl_format::ids::DocName::as_str(n),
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
                        v.extend_from_slice(&pl_format::rm::blocks::encode_block(&stroke, 0x05, 2, 2).expect("encode_block"));
                    }
                    v
                },
                run: |bytes: &Vec<u8>| pl_format::rm::file::RmFile::parse(bytes),
            }
            rm_encode => pl_format::rm::file::RmFile::encode {
                setup: { let mut v = pl_format::rm::file::HEADER.to_vec(); for i in 0..64u8 { v.extend_from_slice(&[4, 0, 0, 0, 0, 1, 1, 0x7e, i, i, i, i]); } pl_format::rm::file::RmFile::parse(&v) },
                run: |f: &Result<pl_format::rm::file::RmFile, pl_format::ids::FormatError>| f.as_ref().ok().map(|f| pl_format::rm::file::RmFile::encode(f)),
            }
            rm_blocks => pl_format::rm::file::RmFile::blocks {
                // Returns the slice itself: the file is built once in a `static`, so the result may
                // borrow it and there is nothing to drop.
                setup: { static F: std::sync::OnceLock<Result<pl_format::rm::file::RmFile, pl_format::ids::FormatError>> = std::sync::OnceLock::new(); F.get_or_init(|| pl_format::rm::file::RmFile::parse(pl_format::rm::file::HEADER)) },
                run: |f: &'static Result<pl_format::rm::file::RmFile, pl_format::ids::FormatError>| f.as_ref().ok().map(|f| pl_format::rm::file::RmFile::blocks(f)),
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
                        v.extend_from_slice(&pl_format::rm::blocks::encode_block(&migration, 0x00, 1, 1).expect("encode_block"));
                    }
                    pl_format::rm::file::RmFile::parse(&v)
                },
                run: |f: &Result<pl_format::rm::file::RmFile, pl_format::ids::FormatError>| f.as_ref().ok().map(|f| pl_format::rm::file::RmFile::is_newer_than_catalogue(f)),
            }
            block_header => pl_format::rm::file::Block::header {
                setup: { let mut v = pl_format::rm::file::HEADER.to_vec(); v.extend_from_slice(&[1, 0, 0, 0, 0, 1, 1, 0x7e, 9]); pl_format::rm::file::RmFile::parse(&v) },
                run: |f: &Result<pl_format::rm::file::RmFile, pl_format::ids::FormatError>| f.as_ref().ok().map(|f| pl_format::rm::file::Block::header(&f.blocks()[0])),
            }
            block_raw => pl_format::rm::file::Block::raw {
                // Returns the payload slice itself, borrowed from a file built once in a `static`.
                setup: { static F: std::sync::OnceLock<Result<pl_format::rm::file::RmFile, pl_format::ids::FormatError>> = std::sync::OnceLock::new(); F.get_or_init(|| { let mut v = pl_format::rm::file::HEADER.to_vec(); v.extend_from_slice(&[1, 0, 0, 0, 0, 1, 1, 0x7e, 9]); pl_format::rm::file::RmFile::parse(&v) }) },
                run: |f: &'static Result<pl_format::rm::file::RmFile, pl_format::ids::FormatError>| f.as_ref().ok().map(|f| pl_format::rm::file::Block::raw(&f.blocks()[0])),
            }
            block_view => pl_format::rm::file::Block::view {
                // Returns the `Option<&BlockView>` itself, borrowed from a file built once in a `static`.
                setup: { static F: std::sync::OnceLock<Result<pl_format::rm::file::RmFile, pl_format::ids::FormatError>> = std::sync::OnceLock::new(); F.get_or_init(|| { let mut v = pl_format::rm::file::HEADER.to_vec(); v.extend_from_slice(&[1, 0, 0, 0, 0, 1, 1, 0x7e, 9]); pl_format::rm::file::RmFile::parse(&v) }) },
                run: |f: &'static Result<pl_format::rm::file::RmFile, pl_format::ids::FormatError>| f.as_ref().ok().map(|f| pl_format::rm::file::Block::view(&f.blocks()[0])),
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
                run: |view: &pl_format::rm::blocks::BlockView| pl_format::rm::blocks::encode_block(view, 0x05, 2, 2),
            }
            rm_author_index => pl_format::rm::file::RmFile::author_index {
                // Setup parses a one-author file and builds the UUID; only the lookup is measured.
                setup: {
                    let author = uuid::Uuid::from_u128(0x5a5a5a5a_0000_4000_8000_00000000000a);
                    let table = pl_format::rm::blocks::BlockView::AuthorIds(pl_format::rm::blocks::AuthorIds { authors: vec![(1, author)] });
                    let mut v = pl_format::rm::file::HEADER.to_vec();
                    v.extend_from_slice(&pl_format::rm::blocks::encode_block(&table, 0x09, 1, 1).expect("encode_block"));
                    (pl_format::rm::file::RmFile::parse(&v), author)
                },
                run: |c: &(Result<pl_format::rm::file::RmFile, pl_format::ids::FormatError>, uuid::Uuid)| c.0.as_ref().ok().map(|f| pl_format::rm::file::RmFile::author_index(f, c.1)),
            }
            // --- end a3 ---
            // --- a4: scene ---
            rm_scene => pl_format::rm::file::RmFile::scene {
                // 200 chained strokes of 50 points in one layer. The scene borrows the file, so the
                // file is built once in a `static` and the case returns the scene itself.
                setup: {
                    static F: std::sync::OnceLock<Result<pl_format::rm::file::RmFile, pl_format::ids::FormatError>> = std::sync::OnceLock::new();
                    F.get_or_init(|| {
                        let c = |counter: u64| pl_format::crdt::CrdtId { author: 1, counter };
                        let layer = pl_format::crdt::CrdtId { author: 0, counter: 11 };
                        let mut v = pl_format::rm::file::HEADER.to_vec();
                        let root = pl_format::rm::blocks::BlockView::GroupItem(pl_format::rm::blocks::GroupItem {
                            envelope: pl_format::rm::blocks::ItemEnvelope { parent: pl_format::crdt::CrdtId { author: 0, counter: 1 }, id: pl_format::crdt::CrdtId { author: 0, counter: 13 }, left: pl_format::crdt::CrdtId::NULL, right: pl_format::crdt::CrdtId::NULL, deleted_length: 0 },
                            node: Some(layer),
                        });
                        v.extend_from_slice(&pl_format::rm::blocks::encode_block(&root, 0x04, 1, 1).expect("encode_block"));
                        for i in 0..200u64 {
                            let left = if i == 0 { pl_format::crdt::CrdtId::NULL } else { c(99 + i) };
                            let stroke = pl_format::rm::blocks::BlockView::Line(pl_format::rm::blocks::LineItem {
                                envelope: pl_format::rm::blocks::ItemEnvelope { parent: layer, id: c(100 + i), left, right: pl_format::crdt::CrdtId::NULL, deleted_length: 0 },
                                line: Some(pl_format::rm::blocks::Line { tool: 15, color: 0, thickness_scale: 2.0, starting_length: 0.0, points: vec![pl_format::rm::blocks::Point { x: 1.0, y: 2.0, speed: 3, width: 16, direction: 0, pressure: 128 }; 50], argb: None, move_id: None }),
                            });
                            v.extend_from_slice(&pl_format::rm::blocks::encode_block(&stroke, 0x05, 2, 2).expect("encode_block"));
                        }
                        pl_format::rm::file::RmFile::parse(&v)
                    })
                },
                run: |f: &'static Result<pl_format::rm::file::RmFile, pl_format::ids::FormatError>| f.as_ref().ok().map(|f| pl_format::rm::file::RmFile::scene(f)),
            }
            rm_clock => pl_format::rm::file::RmFile::clock {
                // The same 200-stroke page; the clock is a `u64`, so the file is only borrowed.
                setup: {
                    let c = |counter: u64| pl_format::crdt::CrdtId { author: 1, counter };
                    let layer = pl_format::crdt::CrdtId { author: 0, counter: 11 };
                    let mut v = pl_format::rm::file::HEADER.to_vec();
                    for i in 0..200u64 {
                        let left = if i == 0 { pl_format::crdt::CrdtId::NULL } else { c(99 + i) };
                        let stroke = pl_format::rm::blocks::BlockView::Line(pl_format::rm::blocks::LineItem {
                            envelope: pl_format::rm::blocks::ItemEnvelope { parent: layer, id: c(100 + i), left, right: pl_format::crdt::CrdtId::NULL, deleted_length: 0 },
                            line: Some(pl_format::rm::blocks::Line { tool: 15, color: 0, thickness_scale: 2.0, starting_length: 0.0, points: vec![pl_format::rm::blocks::Point { x: 1.0, y: 2.0, speed: 3, width: 16, direction: 0, pressure: 128 }; 50], argb: None, move_id: None }),
                        });
                        v.extend_from_slice(&pl_format::rm::blocks::encode_block(&stroke, 0x05, 2, 2).expect("encode_block"));
                    }
                    pl_format::rm::file::RmFile::parse(&v)
                },
                run: |f: &Result<pl_format::rm::file::RmFile, pl_format::ids::FormatError>| f.as_ref().ok().map(|f| pl_format::rm::file::RmFile::clock(f)),
            }
            // SceneView accessors read a scene built once in a `static` (it borrows its file, also a
            // `static`): a header-only page, since each accessor is a field read.
            scene_layers => pl_format::rm::scene::SceneView::layers {
                setup: { static F: std::sync::OnceLock<Result<pl_format::rm::file::RmFile, pl_format::ids::FormatError>> = std::sync::OnceLock::new(); static S: std::sync::OnceLock<Option<pl_format::rm::scene::SceneView<'static>>> = std::sync::OnceLock::new(); S.get_or_init(|| F.get_or_init(|| pl_format::rm::file::RmFile::parse(pl_format::rm::file::HEADER)).as_ref().ok().and_then(|f| f.scene().ok())) },
                run: |s: &'static Option<pl_format::rm::scene::SceneView<'static>>| s.as_ref().map(|s| pl_format::rm::scene::SceneView::layers(s)),
            }
            scene_text => pl_format::rm::scene::SceneView::text {
                setup: { static F: std::sync::OnceLock<Result<pl_format::rm::file::RmFile, pl_format::ids::FormatError>> = std::sync::OnceLock::new(); static S: std::sync::OnceLock<Option<pl_format::rm::scene::SceneView<'static>>> = std::sync::OnceLock::new(); S.get_or_init(|| F.get_or_init(|| pl_format::rm::file::RmFile::parse(pl_format::rm::file::HEADER)).as_ref().ok().and_then(|f| f.scene().ok())) },
                run: |s: &'static Option<pl_format::rm::scene::SceneView<'static>>| s.as_ref().map(|s| pl_format::rm::scene::SceneView::text(s)),
            }
            scene_paper_size => pl_format::rm::scene::SceneView::paper_size {
                setup: { static F: std::sync::OnceLock<Result<pl_format::rm::file::RmFile, pl_format::ids::FormatError>> = std::sync::OnceLock::new(); static S: std::sync::OnceLock<Option<pl_format::rm::scene::SceneView<'static>>> = std::sync::OnceLock::new(); S.get_or_init(|| F.get_or_init(|| pl_format::rm::file::RmFile::parse(pl_format::rm::file::HEADER)).as_ref().ok().and_then(|f| f.scene().ok())) },
                run: |s: &'static Option<pl_format::rm::scene::SceneView<'static>>| s.as_ref().map(|s| pl_format::rm::scene::SceneView::paper_size(s)),
            }
            scene_background_visible => pl_format::rm::scene::SceneView::background_visible {
                setup: { static F: std::sync::OnceLock<Result<pl_format::rm::file::RmFile, pl_format::ids::FormatError>> = std::sync::OnceLock::new(); static S: std::sync::OnceLock<Option<pl_format::rm::scene::SceneView<'static>>> = std::sync::OnceLock::new(); S.get_or_init(|| F.get_or_init(|| pl_format::rm::file::RmFile::parse(pl_format::rm::file::HEADER)).as_ref().ok().and_then(|f| f.scene().ok())) },
                run: |s: &'static Option<pl_format::rm::scene::SceneView<'static>>| s.as_ref().map(|s| pl_format::rm::scene::SceneView::background_visible(s)),
            }
            scene_root_document_visible => pl_format::rm::scene::SceneView::root_document_visible {
                setup: { static F: std::sync::OnceLock<Result<pl_format::rm::file::RmFile, pl_format::ids::FormatError>> = std::sync::OnceLock::new(); static S: std::sync::OnceLock<Option<pl_format::rm::scene::SceneView<'static>>> = std::sync::OnceLock::new(); S.get_or_init(|| F.get_or_init(|| pl_format::rm::file::RmFile::parse(pl_format::rm::file::HEADER)).as_ref().ok().and_then(|f| f.scene().ok())) },
                run: |s: &'static Option<pl_format::rm::scene::SceneView<'static>>| s.as_ref().map(|s| pl_format::rm::scene::SceneView::root_document_visible(s)),
            }
            scene_flags => pl_format::rm::scene::SceneView::flags {
                setup: { static F: std::sync::OnceLock<Result<pl_format::rm::file::RmFile, pl_format::ids::FormatError>> = std::sync::OnceLock::new(); static S: std::sync::OnceLock<Option<pl_format::rm::scene::SceneView<'static>>> = std::sync::OnceLock::new(); S.get_or_init(|| F.get_or_init(|| pl_format::rm::file::RmFile::parse(pl_format::rm::file::HEADER)).as_ref().ok().and_then(|f| f.scene().ok())) },
                run: |s: &'static Option<pl_format::rm::scene::SceneView<'static>>| s.as_ref().map(|s| pl_format::rm::scene::SceneView::flags(s)),
            }
            // TextRun accessors read the one run of a synthetic text page, built once in `static`s.
            text_run_text => pl_format::rm::scene::TextRun::text {
                setup: { static F: std::sync::OnceLock<Result<pl_format::rm::file::RmFile, pl_format::ids::FormatError>> = std::sync::OnceLock::new(); static S: std::sync::OnceLock<Option<pl_format::rm::scene::SceneView<'static>>> = std::sync::OnceLock::new(); S.get_or_init(|| F.get_or_init(|| { let block = pl_format::rm::blocks::encode_block(&pl_format::rm::blocks::BlockView::RootText(pl_format::rm::blocks::RootText { block_id: pl_format::crdt::CrdtId::NULL, items: vec![pl_format::rm::blocks::TextItem { id: pl_format::crdt::CrdtId { author: 1, counter: 1 }, left: pl_format::crdt::CrdtId::NULL, right: pl_format::crdt::CrdtId::NULL, deleted_length: 0, value: pl_format::rm::blocks::TextValue::Text("Synthetic text".to_owned()) }], styles: Vec::new(), pos_x: -468.0, pos_y: 234.0, width: 936.0 }), 0x07, 1, 1).expect("encode_block"); let mut v = pl_format::rm::file::HEADER.to_vec(); v.extend_from_slice(&block); pl_format::rm::file::RmFile::parse(&v) }).as_ref().ok().and_then(|f| f.scene().ok())).as_ref().and_then(|s| s.text()).and_then(|t| t.paragraphs.first()).and_then(|p| p.runs.first()).expect("a text run") },
                run: |r: &'static pl_format::rm::scene::TextRun<'static>| pl_format::rm::scene::TextRun::text(r),
            }
            text_run_first_id => pl_format::rm::scene::TextRun::first_id {
                setup: { static F: std::sync::OnceLock<Result<pl_format::rm::file::RmFile, pl_format::ids::FormatError>> = std::sync::OnceLock::new(); static S: std::sync::OnceLock<Option<pl_format::rm::scene::SceneView<'static>>> = std::sync::OnceLock::new(); S.get_or_init(|| F.get_or_init(|| { let block = pl_format::rm::blocks::encode_block(&pl_format::rm::blocks::BlockView::RootText(pl_format::rm::blocks::RootText { block_id: pl_format::crdt::CrdtId::NULL, items: vec![pl_format::rm::blocks::TextItem { id: pl_format::crdt::CrdtId { author: 1, counter: 1 }, left: pl_format::crdt::CrdtId::NULL, right: pl_format::crdt::CrdtId::NULL, deleted_length: 0, value: pl_format::rm::blocks::TextValue::Text("Synthetic text".to_owned()) }], styles: Vec::new(), pos_x: -468.0, pos_y: 234.0, width: 936.0 }), 0x07, 1, 1).expect("encode_block"); let mut v = pl_format::rm::file::HEADER.to_vec(); v.extend_from_slice(&block); pl_format::rm::file::RmFile::parse(&v) }).as_ref().ok().and_then(|f| f.scene().ok())).as_ref().and_then(|s| s.text()).and_then(|t| t.paragraphs.first()).and_then(|p| p.runs.first()).expect("a text run") },
                run: |r: &'static pl_format::rm::scene::TextRun<'static>| pl_format::rm::scene::TextRun::first_id(r),
            }
            text_run_bold => pl_format::rm::scene::TextRun::bold {
                setup: { static F: std::sync::OnceLock<Result<pl_format::rm::file::RmFile, pl_format::ids::FormatError>> = std::sync::OnceLock::new(); static S: std::sync::OnceLock<Option<pl_format::rm::scene::SceneView<'static>>> = std::sync::OnceLock::new(); S.get_or_init(|| F.get_or_init(|| { let block = pl_format::rm::blocks::encode_block(&pl_format::rm::blocks::BlockView::RootText(pl_format::rm::blocks::RootText { block_id: pl_format::crdt::CrdtId::NULL, items: vec![pl_format::rm::blocks::TextItem { id: pl_format::crdt::CrdtId { author: 1, counter: 1 }, left: pl_format::crdt::CrdtId::NULL, right: pl_format::crdt::CrdtId::NULL, deleted_length: 0, value: pl_format::rm::blocks::TextValue::Text("Synthetic text".to_owned()) }], styles: Vec::new(), pos_x: -468.0, pos_y: 234.0, width: 936.0 }), 0x07, 1, 1).expect("encode_block"); let mut v = pl_format::rm::file::HEADER.to_vec(); v.extend_from_slice(&block); pl_format::rm::file::RmFile::parse(&v) }).as_ref().ok().and_then(|f| f.scene().ok())).as_ref().and_then(|s| s.text()).and_then(|t| t.paragraphs.first()).and_then(|p| p.runs.first()).expect("a text run") },
                run: |r: &'static pl_format::rm::scene::TextRun<'static>| pl_format::rm::scene::TextRun::bold(r),
            }
            text_run_italic => pl_format::rm::scene::TextRun::italic {
                setup: { static F: std::sync::OnceLock<Result<pl_format::rm::file::RmFile, pl_format::ids::FormatError>> = std::sync::OnceLock::new(); static S: std::sync::OnceLock<Option<pl_format::rm::scene::SceneView<'static>>> = std::sync::OnceLock::new(); S.get_or_init(|| F.get_or_init(|| { let block = pl_format::rm::blocks::encode_block(&pl_format::rm::blocks::BlockView::RootText(pl_format::rm::blocks::RootText { block_id: pl_format::crdt::CrdtId::NULL, items: vec![pl_format::rm::blocks::TextItem { id: pl_format::crdt::CrdtId { author: 1, counter: 1 }, left: pl_format::crdt::CrdtId::NULL, right: pl_format::crdt::CrdtId::NULL, deleted_length: 0, value: pl_format::rm::blocks::TextValue::Text("Synthetic text".to_owned()) }], styles: Vec::new(), pos_x: -468.0, pos_y: 234.0, width: 936.0 }), 0x07, 1, 1).expect("encode_block"); let mut v = pl_format::rm::file::HEADER.to_vec(); v.extend_from_slice(&block); pl_format::rm::file::RmFile::parse(&v) }).as_ref().ok().and_then(|f| f.scene().ok())).as_ref().and_then(|s| s.text()).and_then(|t| t.paragraphs.first()).and_then(|p| p.runs.first()).expect("a text run") },
                run: |r: &'static pl_format::rm::scene::TextRun<'static>| pl_format::rm::scene::TextRun::italic(r),
            }
            // --- end a4 ---
            // --- a5: indexes ---
            // Getter cases borrow one Index built on first use (a `static` in `setup`), so neither
            // harness measures dropping a 1,000-entry Index inside the case.
            index_parse => pl_format::index::Index::parse {
                setup: { let mut s = String::from("4\n0:.:1000:1000\n"); for i in 0..1000u32 { s.push_str(&format!("{i:064x}:0:{i:08x}-0000-4000-8000-000000000000:3:1\n")); } s.into_bytes() },
                run: |bytes: &Vec<u8>| pl_format::index::Index::parse(bytes),
            }
            index_parse_verified => pl_format::index::Index::parse_verified {
                setup: { let mut s = String::from("4\n0:.:1000:1000\n"); for i in 0..1000u32 { s.push_str(&format!("{i:064x}:0:{i:08x}-0000-4000-8000-000000000000:3:1\n")); } let bytes = s.into_bytes(); let name = pl_format::ids::Hash::of(&bytes); (bytes, name) },
                run: |input: &(Vec<u8>, pl_format::ids::Hash)| pl_format::index::Index::parse_verified(&input.0, &input.1),
            }
            index_schema => pl_format::index::Index::schema {
                setup: { static I: std::sync::OnceLock<Result<pl_format::index::Index, pl_format::ids::FormatError>> = std::sync::OnceLock::new(); I.get_or_init(|| { let mut s = String::from("4\n0:.:1000:1000\n"); for i in 0..1000u32 { s.push_str(&format!("{i:064x}:0:{i:08x}-0000-4000-8000-000000000000:3:1\n")); } pl_format::index::Index::parse(s.as_bytes()) }) },
                run: |i: &'static Result<pl_format::index::Index, pl_format::ids::FormatError>| i.as_ref().map(|i| pl_format::index::Index::schema(i)),
            }
            index_lines => pl_format::index::Index::lines {
                setup: { static I: std::sync::OnceLock<Result<pl_format::index::Index, pl_format::ids::FormatError>> = std::sync::OnceLock::new(); I.get_or_init(|| { let mut s = String::from("4\n0:.:1000:1000\n"); for i in 0..1000u32 { s.push_str(&format!("{i:064x}:0:{i:08x}-0000-4000-8000-000000000000:3:1\n")); } pl_format::index::Index::parse(s.as_bytes()) }) },
                run: |i: &'static Result<pl_format::index::Index, pl_format::ids::FormatError>| i.as_ref().map(|i| pl_format::index::Index::lines(i)),
            }
            index_serialize => pl_format::index::Index::serialize {
                setup: { static I: std::sync::OnceLock<Result<pl_format::index::Index, pl_format::ids::FormatError>> = std::sync::OnceLock::new(); I.get_or_init(|| { let mut s = String::from("4\n0:.:1000:1000\n"); for i in 0..1000u32 { s.push_str(&format!("{i:064x}:0:{i:08x}-0000-4000-8000-000000000000:3:1\n")); } pl_format::index::Index::parse(s.as_bytes()) }) },
                run: |i: &'static Result<pl_format::index::Index, pl_format::ids::FormatError>| i.as_ref().map(|i| pl_format::index::Index::serialize(i, pl_format::index::Schema::V3)),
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
                run: |bytes: &Vec<u8>| pl_format::index::crc32c_header(bytes),
            }
            index_check_crc32c_header => pl_format::index::check_crc32c_header {
                setup: vec![0x5au8; 1 << 16],
                run: |bytes: &Vec<u8>| pl_format::index::check_crc32c_header("md5=AAAA, crc32c=AAAAAA==", bytes),
            }
            // --- end a5 ---
            // --- a6: json ---
            metadata_parse => pl_format::json::Metadata::parse {
                setup: br#"{"createdTime":"1767225600000","lastModified":"1767225600000","lastOpened":"1767225600000","lastOpenedPage":3,"parent":"","pinned":true,"type":"DocumentType","visibleName":"Synthetic"}"#.to_vec(),
                run: |bytes: &Vec<u8>| pl_format::json::Metadata::parse(bytes),
            }
            metadata_to_bytes => pl_format::json::Metadata::to_bytes {
                setup: { static M: std::sync::OnceLock<Result<pl_format::json::Metadata, pl_format::ids::FormatError>> = std::sync::OnceLock::new(); M.get_or_init(|| pl_format::json::Metadata::parse(br#"{"createdTime":"1767225600000","lastModified":"1767225600000","lastOpened":"1767225600000","lastOpenedPage":3,"parent":"","pinned":true,"type":"DocumentType","visibleName":"Synthetic"}"#)) },
                run: |m: &'static Result<pl_format::json::Metadata, pl_format::ids::FormatError>| m.as_ref().ok().map(|m| pl_format::json::Metadata::to_bytes(m)),
            }
            metadata_visible_name => pl_format::json::Metadata::visible_name {
                setup: pl_format::json::Metadata::parse(br#"{"createdTime":"1767225600000","lastModified":"1767225600000","lastOpened":"1767225600000","lastOpenedPage":3,"parent":"","pinned":true,"type":"DocumentType","visibleName":"Synthetic"}"#),
                run: |m: &Result<pl_format::json::Metadata, pl_format::ids::FormatError>| m.as_ref().ok().map(|m| pl_format::json::Metadata::visible_name(m)),
            }
            metadata_parent => pl_format::json::Metadata::parent {
                setup: pl_format::json::Metadata::parse(br#"{"parent":"bbbbbbbb-0000-4000-8000-000000000001"}"#),
                run: |m: &Result<pl_format::json::Metadata, pl_format::ids::FormatError>| m.as_ref().ok().map(|m| pl_format::json::Metadata::parent(m)),
            }
            metadata_kind => pl_format::json::Metadata::kind {
                setup: pl_format::json::Metadata::parse(br#"{"type":"CollectionType"}"#),
                run: |m: &Result<pl_format::json::Metadata, pl_format::ids::FormatError>| m.as_ref().ok().map(|m| pl_format::json::Metadata::kind(m)),
            }
            metadata_pinned => pl_format::json::Metadata::pinned {
                setup: pl_format::json::Metadata::parse(br#"{"pinned":true}"#),
                run: |m: &Result<pl_format::json::Metadata, pl_format::ids::FormatError>| m.as_ref().ok().map(|m| pl_format::json::Metadata::pinned(m)),
            }
            metadata_deleted => pl_format::json::Metadata::deleted {
                setup: pl_format::json::Metadata::parse(br#"{"deleted":false}"#),
                run: |m: &Result<pl_format::json::Metadata, pl_format::ids::FormatError>| m.as_ref().ok().map(|m| pl_format::json::Metadata::deleted(m)),
            }
            metadata_is_new => pl_format::json::Metadata::is_new {
                setup: pl_format::json::Metadata::parse(br#"{"new":true}"#),
                run: |m: &Result<pl_format::json::Metadata, pl_format::ids::FormatError>| m.as_ref().ok().map(|m| pl_format::json::Metadata::is_new(m)),
            }
            metadata_last_modified_ms => pl_format::json::Metadata::last_modified_ms {
                setup: pl_format::json::Metadata::parse(br#"{"lastModified":"1767225600000"}"#),
                run: |m: &Result<pl_format::json::Metadata, pl_format::ids::FormatError>| m.as_ref().ok().map(|m| pl_format::json::Metadata::last_modified_ms(m)),
            }
            metadata_created_ms => pl_format::json::Metadata::created_ms {
                setup: pl_format::json::Metadata::parse(br#"{"createdTime":"1767225600000"}"#),
                run: |m: &Result<pl_format::json::Metadata, pl_format::ids::FormatError>| m.as_ref().ok().map(|m| pl_format::json::Metadata::created_ms(m)),
            }
            metadata_last_opened_ms => pl_format::json::Metadata::last_opened_ms {
                setup: pl_format::json::Metadata::parse(br#"{"lastOpened":"1767225600000"}"#),
                run: |m: &Result<pl_format::json::Metadata, pl_format::ids::FormatError>| m.as_ref().ok().map(|m| pl_format::json::Metadata::last_opened_ms(m)),
            }
            metadata_last_opened_page => pl_format::json::Metadata::last_opened_page {
                setup: pl_format::json::Metadata::parse(br#"{"lastOpenedPage":3}"#),
                run: |m: &Result<pl_format::json::Metadata, pl_format::ids::FormatError>| m.as_ref().ok().map(|m| pl_format::json::Metadata::last_opened_page(m)),
            }
            content_parse => pl_format::json::Content::parse {
                setup: { let pages: Vec<String> = (0..500u32).map(|i| format!(r#"{{"id":"cccccccc-0000-4000-8000-{i:012}","idx":{{"timestamp":"1:2","value":"b{}{}"}},"redir":{{"timestamp":"1:2","value":{i}}},"template":{{"timestamp":"1:2","value":"Blank"}}}}"#, char::from(b'a' + (i / 26 % 26) as u8), char::from(b'a' + (i % 26) as u8))).collect(); format!(r#"{{"cPages":{{"pages":[{}]}},"fileType":"pdf","formatVersion":2,"pageCount":500}}"#, pages.join(",")).into_bytes() },
                run: |bytes: &Vec<u8>| pl_format::json::Content::parse(bytes),
            }
            content_to_bytes => pl_format::json::Content::to_bytes {
                setup: { static C: std::sync::OnceLock<Result<pl_format::json::Content, pl_format::ids::FormatError>> = std::sync::OnceLock::new(); C.get_or_init(|| pl_format::json::Content::parse(br#"{"fileType":"notebook"}"#)) },
                run: |c: &'static Result<pl_format::json::Content, pl_format::ids::FormatError>| c.as_ref().ok().map(|c| pl_format::json::Content::to_bytes(c)),
            }
            content_file_type => pl_format::json::Content::file_type {
                setup: pl_format::json::Content::parse(br#"{"fileType":"pdf"}"#),
                run: |c: &Result<pl_format::json::Content, pl_format::ids::FormatError>| c.as_ref().ok().map(|c| pl_format::json::Content::file_type(c)),
            }
            content_format_version => pl_format::json::Content::format_version {
                setup: pl_format::json::Content::parse(br#"{"formatVersion":2}"#),
                run: |c: &Result<pl_format::json::Content, pl_format::ids::FormatError>| c.as_ref().ok().map(|c| pl_format::json::Content::format_version(c)),
            }
            content_pages => pl_format::json::Content::pages {
                setup: { let pages: Vec<String> = (0..500u32).map(|i| format!(r#"{{"id":"cccccccc-0000-4000-8000-{i:012}","idx":{{"timestamp":"1:2","value":"b{}{}"}},"redir":{{"timestamp":"1:2","value":{i}}},"template":{{"timestamp":"1:2","value":"Blank"}}}}"#, char::from(b'a' + (i / 26 % 26) as u8), char::from(b'a' + (i % 26) as u8))).collect(); pl_format::json::Content::parse(format!(r#"{{"cPages":{{"pages":[{}]}},"fileType":"pdf","formatVersion":2,"pageCount":500}}"#, pages.join(",")).as_bytes()) },
                run: |c: &Result<pl_format::json::Content, pl_format::ids::FormatError>| c.as_ref().ok().map(|c| pl_format::json::Content::pages(c)),
            }
            content_tags => pl_format::json::Content::tags {
                setup: pl_format::json::Content::parse(br#"{"tags":[{"name":"Reading","timestamp":1767225600000},"Legacy"]}"#),
                run: |c: &Result<pl_format::json::Content, pl_format::ids::FormatError>| c.as_ref().ok().map(|c| pl_format::json::Content::tags(c)),
            }
            content_page_tags => pl_format::json::Content::page_tags {
                setup: pl_format::json::Content::parse(br#"{"pageTags":[{"name":"Marked","pageId":"aaaaaaaa-0000-4000-8000-000000000001","timestamp":1767225600000}]}"#),
                run: |c: &Result<pl_format::json::Content, pl_format::ids::FormatError>| c.as_ref().ok().map(|c| pl_format::json::Content::page_tags(c)),
            }
            content_orientation => pl_format::json::Content::orientation {
                setup: pl_format::json::Content::parse(br#"{"orientation":"portrait"}"#),
                run: |c: &Result<pl_format::json::Content, pl_format::ids::FormatError>| c.as_ref().ok().map(|c| pl_format::json::Content::orientation(c)),
            }
            content_size_in_bytes => pl_format::json::Content::size_in_bytes {
                setup: pl_format::json::Content::parse(br#"{"sizeInBytes":"123456"}"#),
                run: |c: &Result<pl_format::json::Content, pl_format::ids::FormatError>| c.as_ref().ok().map(|c| pl_format::json::Content::size_in_bytes(c)),
            }
            content_document_title => pl_format::json::Content::document_title {
                setup: pl_format::json::Content::parse(br#"{"documentMetadata":{"title":"Placeholder Title"}}"#),
                run: |c: &Result<pl_format::json::Content, pl_format::ids::FormatError>| c.as_ref().ok().map(|c| pl_format::json::Content::document_title(c)),
            }
            content_document_authors => pl_format::json::Content::document_authors {
                setup: pl_format::json::Content::parse(br#"{"documentMetadata":{"authors":["A. Writer","B. Writer"]}}"#),
                run: |c: &Result<pl_format::json::Content, pl_format::ids::FormatError>| c.as_ref().ok().map(|c| pl_format::json::Content::document_authors(c)),
            }
            content_cover_page => pl_format::json::Content::cover_page {
                setup: pl_format::json::Content::parse(br#"{"coverPageNumber":-1}"#),
                run: |c: &Result<pl_format::json::Content, pl_format::ids::FormatError>| c.as_ref().ok().map(|c| pl_format::json::Content::cover_page(c)),
            }
            // --- end a6 ---
            // --- a7: template ---
            template_parse => pl_format::template::Template::parse {
                setup: br#"{"formatVersion":1,"constants":[{"margin":"templateWidth < 1000 ? 60 : 120"},{"pitch":52}],"items":[{"type":"text","text":"Synthetic","fontSize":32,"position":{"x":"margin","y":40}},{"type":"path","data":["M","margin",0,"L","margin","templateHeight"]},{"type":"group","boundingBox":{"x":0,"y":120,"width":"templateWidth","height":"pitch"},"repeat":{"rows":"down"},"children":[{"type":"path","strokeWidth":1,"data":["M",0,0,"L","templateWidth",0]}]}]}"#.to_vec(),
                run: |bytes: &Vec<u8>| pl_format::template::Template::parse(bytes),
            }
            template_evaluate => pl_format::template::Template::evaluate {
                setup: pl_format::template::Template::parse(br#"{"formatVersion":1,"constants":[{"margin":"templateWidth < 1000 ? 60 : 120"},{"pitch":52}],"items":[{"type":"text","text":"Synthetic","fontSize":32,"position":{"x":"margin","y":40}},{"type":"path","data":["M","margin",0,"L","margin","templateHeight"]},{"type":"group","boundingBox":{"x":0,"y":120,"width":"templateWidth","height":"pitch"},"repeat":{"rows":"down"},"children":[{"type":"path","strokeWidth":1,"data":["M",0,0,"L","templateWidth",0]}]}]}"#),
                run: |t: &Result<pl_format::template::Template, pl_format::ids::FormatError>| t.as_ref().ok().map(|t| pl_format::template::Template::evaluate(t, &pl_format::template::TemplateEnv { template_width: 1404.0, template_height: 1872.0, parent_width: 1404.0 })),
            }
            // --- end a7 ---
            // --- a8: rmdoc ---
            rmdoc_read => pl_format::rmdoc::read_rmdoc {
                setup: pl_format::rmdoc::write_rmdoc(&(0..20u8).map(|i| (format!("doc/{i:02}.rm"), vec![i; 16 << 10])).collect::<Vec<_>>()).expect("writer"),
                run: |bytes: &Vec<u8>| pl_format::rmdoc::read_rmdoc(bytes),
            }
            rmdoc_write => pl_format::rmdoc::write_rmdoc {
                setup: (0..20u8).map(|i| (format!("doc/{i:02}.rm"), vec![i; 16 << 10])).collect::<Vec<(String, Vec<u8>)>>(),
                run: |entries: &Vec<(String, Vec<u8>)>| pl_format::rmdoc::write_rmdoc(entries),
            }
            // --- end a8 ---
            // --- a9: fixtures ---
            fx_notebook => pl_format::fixtures::notebook {
                setup: pl_format::fixtures::PageSpec { strokes: 20, points_per_stroke: 40, layers: 1, text: false, template: "Blank" },
                run: |spec: pl_format::fixtures::PageSpec| pl_format::fixtures::notebook(7, 10, &spec),
            }
            fx_folder => pl_format::fixtures::folder {
                setup: "Synthetic folder".to_owned(),
                run: |name: &String| pl_format::fixtures::folder(7, name, pl_format::json::Parent::Root),
            }
            fx_pdf_shell => pl_format::fixtures::pdf_shell {
                // 2,400 pages (index Global Constraints, "Scale and device assumptions").
                setup: b"%PDF-1.7 placeholder".to_vec(),
                run: |pdf: Vec<u8>| pl_format::fixtures::pdf_shell(7, pdf, 2400, &[0, 1200, 2399]),
            }
            fx_epub_shell => pl_format::fixtures::epub_shell {
                setup: (b"PK placeholder epub".to_vec(), b"%PDF-1.7 placeholder".to_vec()),
                run: |pair: (Vec<u8>, Vec<u8>)| pl_format::fixtures::epub_shell(7, pair.0, Some(pair.1), 40),
            }
            fx_pen_matrix_page => pl_format::fixtures::pen_matrix_page {
                setup: 7u64,
                run: |seed: u64| pl_format::fixtures::pen_matrix_page(seed),
            }
            fx_dense_page => pl_format::fixtures::dense_page {
                setup: 20_000u32,
                run: |points: u32| pl_format::fixtures::dense_page(7, points),
            }
            fx_pen_page => pl_format::fixtures::pen_page {
                setup: 200u32,
                run: |strokes: u32| pl_format::fixtures::pen_page(7, 15, strokes, 100),
            }
            fx_typed_text_page => pl_format::fixtures::typed_text_page {
                setup: 7u64,
                run: |seed: u64| pl_format::fixtures::typed_text_page(seed),
            }
            fx_image_page => pl_format::fixtures::image_page {
                setup: 7u64,
                run: |seed: u64| pl_format::fixtures::image_page(seed),
            }
            fx_library => pl_format::fixtures::library {
                setup: pl_format::fixtures::LibraryShape { notebooks: 10, pdfs: 5, epubs: 2, folders: 3 },
                run: |shape: pl_format::fixtures::LibraryShape| pl_format::fixtures::library(7, &shape, &|_, _, _| b"%PDF-1.7 placeholder".to_vec()),
            }
            fx_doc_index => pl_format::fixtures::doc_index {
                setup: pl_format::fixtures::notebook(7, 10, &pl_format::fixtures::PageSpec { strokes: 20, points_per_stroke: 40, layers: 1, text: false, template: "Blank" }),
                run: |doc: &pl_format::fixtures::FixtureDoc| pl_format::fixtures::doc_index(doc, pl_format::index::Schema::V4),
            }
            fx_root_index => pl_format::fixtures::root_index {
                setup: (0..1000u128).map(|i| (pl_format::ids::DocId(uuid::Uuid::from_u128(i)), pl_format::ids::Hash::EMPTY_SHA256, 3u32, 1000u64)).collect::<Vec<_>>(),
                run: |docs: &Vec<(pl_format::ids::DocId, pl_format::ids::Hash, u32, u64)>| pl_format::fixtures::root_index(docs, pl_format::index::Schema::V3),
            }
            // --- end a9 ---
        }
    };
}
