// SPDX-License-Identifier: AGPL-3.0-or-later
// Benchmark cases for every pub fn in pl-store; included by divan.rs and gungraun.rs.
// Each task adds cases only between its own two marker lines.
macro_rules! cases {
    ($harness:ident) => {
        pl_bench::benches! { $harness;
            // --- a11: blob cache ---
            // Inputs: 64 KiB blobs (a 64 KiB schema-3 index named by its hash of hashes for the
            // index namespace; 64 × 1 KiB for the walks), each in a fresh temp directory. Each run
            // borrows its input (commit consumes its writer and returns the rest), so the temp
            // directory is removed outside the measurement.
            blobs_open => pl_store::blobs::BlobCache::open {
                setup: { let dir = tempfile::tempdir().unwrap(); let path = dir.path().join("blobs"); (dir, path) },
                run: |s: &(tempfile::TempDir, std::path::PathBuf)| pl_store::blobs::BlobCache::open(&s.1),
            }
            blobs_path_of => pl_store::blobs::BlobCache::path_of {
                setup: { let dir = tempfile::tempdir().unwrap(); let cache = pl_store::blobs::BlobCache::open(dir.path()).unwrap(); (dir, cache) },
                run: |s: &(tempfile::TempDir, pl_store::blobs::BlobCache)| pl_store::blobs::BlobCache::path_of(&s.1, &pl_format::ids::Hash::EMPTY_SHA256),
            }
            blobs_contains => pl_store::blobs::BlobCache::contains {
                setup: { let dir = tempfile::tempdir().unwrap(); let cache = pl_store::blobs::BlobCache::open(dir.path()).unwrap(); let b = vec![7u8; 65_536]; let h = pl_format::ids::Hash::of(&b); cache.put_verified(&h, &b).unwrap(); (dir, cache, h) },
                run: |s: &(tempfile::TempDir, pl_store::blobs::BlobCache, pl_format::ids::Hash)| pl_store::blobs::BlobCache::contains(&s.1, &s.2),
            }
            blobs_get => pl_store::blobs::BlobCache::get {
                setup: { let dir = tempfile::tempdir().unwrap(); let cache = pl_store::blobs::BlobCache::open(dir.path()).unwrap(); let b = vec![7u8; 65_536]; let h = pl_format::ids::Hash::of(&b); cache.put_verified(&h, &b).unwrap(); (dir, cache, h) },
                run: |s: &(tempfile::TempDir, pl_store::blobs::BlobCache, pl_format::ids::Hash)| pl_store::blobs::BlobCache::get(&s.1, &s.2),
            }
            blobs_get_index => pl_store::blobs::BlobCache::get_index {
                setup: { let dir = tempfile::tempdir().unwrap(); let cache = pl_store::blobs::BlobCache::open(dir.path()).unwrap(); let text: Vec<u8> = std::iter::once(String::from("3\n")).chain((0..800u32).map(|i| format!("{}:0:f{i:04}.rm:0:100\n", pl_format::ids::Hash::of(&i.to_le_bytes()).to_hex()))).collect::<String>().into_bytes(); let name = pl_format::index::Index::parse(&text).unwrap().name(pl_format::index::Schema::V3); cache.put_index(&name, &text).unwrap(); (dir, cache, name) },
                run: |s: &(tempfile::TempDir, pl_store::blobs::BlobCache, pl_format::ids::Hash)| pl_store::blobs::BlobCache::get_index(&s.1, &s.2),
            }
            blobs_put_verified => pl_store::blobs::BlobCache::put_verified {
                setup: { let dir = tempfile::tempdir().unwrap(); let cache = pl_store::blobs::BlobCache::open(dir.path()).unwrap(); let b = vec![7u8; 65_536]; let h = pl_format::ids::Hash::of(&b); (dir, cache, b, h) },
                run: |s: &(tempfile::TempDir, pl_store::blobs::BlobCache, Vec<u8>, pl_format::ids::Hash)| pl_store::blobs::BlobCache::put_verified(&s.1, &s.3, &s.2),
            }
            blobs_put_index => pl_store::blobs::BlobCache::put_index {
                setup: { let dir = tempfile::tempdir().unwrap(); let cache = pl_store::blobs::BlobCache::open(dir.path()).unwrap(); let text: Vec<u8> = std::iter::once(String::from("3\n")).chain((0..800u32).map(|i| format!("{}:0:f{i:04}.rm:0:100\n", pl_format::ids::Hash::of(&i.to_le_bytes()).to_hex()))).collect::<String>().into_bytes(); let name = pl_format::index::Index::parse(&text).unwrap().name(pl_format::index::Schema::V3); (dir, cache, text, name) },
                run: |s: &(tempfile::TempDir, pl_store::blobs::BlobCache, Vec<u8>, pl_format::ids::Hash)| pl_store::blobs::BlobCache::put_index(&s.1, &s.3, &s.2),
            }
            blobs_put_stream => pl_store::blobs::BlobCache::put_stream {
                setup: { let dir = tempfile::tempdir().unwrap(); let cache = pl_store::blobs::BlobCache::open(dir.path()).unwrap(); (dir, cache, pl_format::ids::Hash::of(b"stream")) },
                run: |s: &(tempfile::TempDir, pl_store::blobs::BlobCache, pl_format::ids::Hash)| pl_store::blobs::BlobCache::put_stream(&s.1, &s.2),
            }
            blobs_writer_write => pl_store::blobs::BlobWriter::write {
                setup: { let dir = tempfile::tempdir().unwrap(); let cache = pl_store::blobs::BlobCache::open(dir.path()).unwrap(); let b = vec![7u8; 65_536]; let w = cache.put_stream(&pl_format::ids::Hash::of(&b)).unwrap(); (dir, cache, w, b) },
                run: |s: &mut (tempfile::TempDir, pl_store::blobs::BlobCache, pl_store::blobs::BlobWriter, Vec<u8>)| pl_store::blobs::BlobWriter::write(&mut s.2, &s.3),
            }
            blobs_writer_commit => pl_store::blobs::BlobWriter::commit {
                setup: { let dir = tempfile::tempdir().unwrap(); let cache = pl_store::blobs::BlobCache::open(dir.path()).unwrap(); let b = vec![7u8; 65_536]; let mut w = cache.put_stream(&pl_format::ids::Hash::of(&b)).unwrap(); w.write(&b).unwrap(); (dir, cache, w) },
                run: |s: (tempfile::TempDir, pl_store::blobs::BlobCache, pl_store::blobs::BlobWriter)| { let (dir, cache, w) = s; (dir, cache, pl_store::blobs::BlobWriter::commit(w)) },
            }
            blobs_quarantine => pl_store::blobs::BlobCache::quarantine {
                setup: { let dir = tempfile::tempdir().unwrap(); let cache = pl_store::blobs::BlobCache::open(&dir.path().join("blobs")).unwrap(); let b = vec![7u8; 65_536]; let h = pl_format::ids::Hash::of(&b); cache.put_verified(&h, &b).unwrap(); let q = dir.path().join("quarantine"); (dir, cache, h, q) },
                run: |s: &(tempfile::TempDir, pl_store::blobs::BlobCache, pl_format::ids::Hash, std::path::PathBuf)| pl_store::blobs::BlobCache::quarantine(&s.1, &s.2, "block 3: bad tag at byte 17", &s.3),
            }
            blobs_quarantine_index => pl_store::blobs::BlobCache::quarantine_index {
                setup: { let dir = tempfile::tempdir().unwrap(); let cache = pl_store::blobs::BlobCache::open(&dir.path().join("blobs")).unwrap(); let text: Vec<u8> = std::iter::once(String::from("3\n")).chain((0..800u32).map(|i| format!("{}:0:f{i:04}.rm:0:100\n", pl_format::ids::Hash::of(&i.to_le_bytes()).to_hex()))).collect::<String>().into_bytes(); let name = pl_format::index::Index::parse(&text).unwrap().name(pl_format::index::Schema::V3); cache.put_index(&name, &text).unwrap(); let q = dir.path().join("quarantine"); (dir, cache, name, q) },
                run: |s: &(tempfile::TempDir, pl_store::blobs::BlobCache, pl_format::ids::Hash, std::path::PathBuf)| pl_store::blobs::BlobCache::quarantine_index(&s.1, &s.2, "document index does not parse", &s.3),
            }
            blobs_evict_to => pl_store::blobs::BlobCache::evict_to {
                setup: { let dir = tempfile::tempdir().unwrap(); let cache = pl_store::blobs::BlobCache::open(dir.path()).unwrap(); for i in 0..64u8 { let b = vec![i; 1024]; cache.put_verified(&pl_format::ids::Hash::of(&b), &b).unwrap(); } (dir, cache) },
                run: |s: &(tempfile::TempDir, pl_store::blobs::BlobCache)| pl_store::blobs::BlobCache::evict_to(&s.1, 32 * 1024, &|_: &pl_format::ids::Hash| false),
            }
            blobs_size_bytes => pl_store::blobs::BlobCache::size_bytes {
                setup: { let dir = tempfile::tempdir().unwrap(); let cache = pl_store::blobs::BlobCache::open(dir.path()).unwrap(); for i in 0..64u8 { let b = vec![i; 1024]; cache.put_verified(&pl_format::ids::Hash::of(&b), &b).unwrap(); } (dir, cache) },
                run: |s: &(tempfile::TempDir, pl_store::blobs::BlobCache)| pl_store::blobs::BlobCache::size_bytes(&s.1),
            }
            // --- end a11 ---
            // --- a12: catalogue ---
            catalogue_open => pl_store::catalogue::StoreHandle::open {
                setup: { let dir = tempfile::tempdir().unwrap(); let paths = pl_store::paths::Paths::for_tests(dir.path()).account_dir(&pl_store::paths::AccountKey::derive("https://bench.invalid", "bench")); (dir, paths) },
                run: |s: &(tempfile::TempDir, pl_store::paths::AccountPaths)| pl_store::catalogue::StoreHandle::open(&s.1),
            }
            catalogue_open_1000 => pl_store::catalogue::StoreHandle::open {
                setup: {
                    let dir = tempfile::tempdir().unwrap();
                    let paths = pl_store::paths::Paths::for_tests(dir.path()).account_dir(&pl_store::paths::AccountKey::derive("https://bench.invalid", "bench"));
                    let store = pl_store::catalogue::StoreHandle::open(&paths).unwrap();
                    let upserts = (1..=1000u128).map(|i| pl_store::catalogue::DocUpsert { id: pl_format::ids::DocId(uuid::Uuid::from_u128(i)), index_hash: pl_format::ids::Hash::of(&i.to_le_bytes()), files: vec![pl_store::catalogue::FileRow { name: format!("{i}.metadata"), hash: pl_format::ids::Hash::of(&i.to_be_bytes()), size: 300, cached: false }], metadata: pl_format::json::Metadata::parse(format!(r#"{{"visibleName":"Doc {i}","type":"DocumentType","parent":"","lastModified":"1700000000000"}}"#).as_bytes()).ok().map(|m| pl_store::catalogue::MetadataRows::from(&m)), content: pl_format::json::Content::parse(br#"{"fileType":"notebook","formatVersion":2,"cPages":{"pages":[]}}"#).ok().map(|c| pl_store::catalogue::ContentRows::from(&c)), state: pl_store::catalogue::DocState::MetadataOnly, retry: None }).collect();
                    store.apply_generation(pl_store::catalogue::GenerationChange { root: pl_store::catalogue::RootRow { hash: Some(pl_format::ids::Hash::of(b"root")), generation: 1, schema: 4, fetched_ms: 1 }, upserts, removed: Vec::new() }).unwrap();
                    drop(store);
                    (dir, paths)
                },
                run: |s: &(tempfile::TempDir, pl_store::paths::AccountPaths)| pl_store::catalogue::StoreHandle::open(&s.1),
            }
            // The same 1,000 documents with 10 pages each, so the integrity_check every open runs
            // walks a populated pages table.
            catalogue_open_1000_with_pages => pl_store::catalogue::StoreHandle::open {
                setup: {
                    let dir = tempfile::tempdir().unwrap();
                    let paths = pl_store::paths::Paths::for_tests(dir.path()).account_dir(&pl_store::paths::AccountKey::derive("https://bench.invalid", "bench"));
                    let store = pl_store::catalogue::StoreHandle::open(&paths).unwrap();
                    let pages: Vec<String> = (0..10u32).map(|i| format!(r#"{{"id":"00000000-0000-4000-8000-{i:012x}","idx":{{"timestamp":"1:2","value":"a{i:06}"}}}}"#)).collect();
                    let content = pl_format::json::Content::parse(format!(r#"{{"fileType":"notebook","formatVersion":2,"cPages":{{"pages":[{}]}}}}"#, pages.join(",")).as_bytes()).ok().map(|c| pl_store::catalogue::ContentRows::from(&c));
                    let upserts = (1..=1000u128).map(|i| pl_store::catalogue::DocUpsert { id: pl_format::ids::DocId(uuid::Uuid::from_u128(i)), index_hash: pl_format::ids::Hash::of(&i.to_le_bytes()), files: vec![pl_store::catalogue::FileRow { name: format!("{i}.metadata"), hash: pl_format::ids::Hash::of(&i.to_be_bytes()), size: 300, cached: false }], metadata: pl_format::json::Metadata::parse(format!(r#"{{"visibleName":"Doc {i}","type":"DocumentType","parent":"","lastModified":"1700000000000"}}"#).as_bytes()).ok().map(|m| pl_store::catalogue::MetadataRows::from(&m)), content: content.clone(), state: pl_store::catalogue::DocState::MetadataOnly, retry: None }).collect();
                    store.apply_generation(pl_store::catalogue::GenerationChange { root: pl_store::catalogue::RootRow { hash: Some(pl_format::ids::Hash::of(b"root")), generation: 1, schema: 4, fetched_ms: 1 }, upserts, removed: Vec::new() }).unwrap();
                    drop(store);
                    (dir, paths)
                },
                run: |s: &(tempfile::TempDir, pl_store::paths::AccountPaths)| pl_store::catalogue::StoreHandle::open(&s.1),
            }
            catalogue_snapshot => pl_store::catalogue::StoreHandle::snapshot {
                setup: {
                    let dir = tempfile::tempdir().unwrap();
                    let paths = pl_store::paths::Paths::for_tests(dir.path()).account_dir(&pl_store::paths::AccountKey::derive("https://bench.invalid", "bench"));
                    let store = pl_store::catalogue::StoreHandle::open(&paths).unwrap();
                    let upserts = (1..=1000u128).map(|i| pl_store::catalogue::DocUpsert { id: pl_format::ids::DocId(uuid::Uuid::from_u128(i)), index_hash: pl_format::ids::Hash::of(&i.to_le_bytes()), files: vec![pl_store::catalogue::FileRow { name: format!("{i}.metadata"), hash: pl_format::ids::Hash::of(&i.to_be_bytes()), size: 300, cached: false }], metadata: pl_format::json::Metadata::parse(format!(r#"{{"visibleName":"Doc {i}","type":"DocumentType","parent":"","lastModified":"1700000000000"}}"#).as_bytes()).ok().map(|m| pl_store::catalogue::MetadataRows::from(&m)), content: pl_format::json::Content::parse(br#"{"fileType":"notebook","formatVersion":2,"cPages":{"pages":[]}}"#).ok().map(|c| pl_store::catalogue::ContentRows::from(&c)), state: pl_store::catalogue::DocState::MetadataOnly, retry: None }).collect();
                    store.apply_generation(pl_store::catalogue::GenerationChange { root: pl_store::catalogue::RootRow { hash: Some(pl_format::ids::Hash::of(b"root")), generation: 1, schema: 4, fetched_ms: 1 }, upserts, removed: Vec::new() }).unwrap();
                    (dir, store)
                },
                run: |s: &(tempfile::TempDir, pl_store::catalogue::StoreHandle)| pl_store::catalogue::StoreHandle::snapshot(&s.1),
            }
            catalogue_apply_1000 => pl_store::catalogue::StoreHandle::apply_generation {
                setup: {
                    let dir = tempfile::tempdir().unwrap();
                    let paths = pl_store::paths::Paths::for_tests(dir.path()).account_dir(&pl_store::paths::AccountKey::derive("https://bench.invalid", "bench"));
                    let store = pl_store::catalogue::StoreHandle::open(&paths).unwrap();
                    let upserts = (1..=1000u128).map(|i| pl_store::catalogue::DocUpsert { id: pl_format::ids::DocId(uuid::Uuid::from_u128(i)), index_hash: pl_format::ids::Hash::of(&i.to_le_bytes()), files: vec![pl_store::catalogue::FileRow { name: format!("{i}.metadata"), hash: pl_format::ids::Hash::of(&i.to_be_bytes()), size: 300, cached: false }], metadata: pl_format::json::Metadata::parse(format!(r#"{{"visibleName":"Doc {i}","type":"DocumentType","parent":"","lastModified":"1700000000000"}}"#).as_bytes()).ok().map(|m| pl_store::catalogue::MetadataRows::from(&m)), content: pl_format::json::Content::parse(br#"{"fileType":"notebook","formatVersion":2,"cPages":{"pages":[]}}"#).ok().map(|c| pl_store::catalogue::ContentRows::from(&c)), state: pl_store::catalogue::DocState::MetadataOnly, retry: None }).collect();
                    (dir, store, pl_store::catalogue::GenerationChange { root: pl_store::catalogue::RootRow { hash: Some(pl_format::ids::Hash::of(b"root")), generation: 1, schema: 4, fetched_ms: 1 }, upserts, removed: Vec::new() })
                },
                run: |s: (tempfile::TempDir, pl_store::catalogue::StoreHandle, pl_store::catalogue::GenerationChange)| { let (dir, store, change) = s; let applied = pl_store::catalogue::StoreHandle::apply_generation(&store, change); (dir, store, applied) },
                worker: "*::catalogue::writer::job_batch",
            }
            catalogue_apply_2400_pages => pl_store::catalogue::StoreHandle::apply_generation {
                setup: {
                    let dir = tempfile::tempdir().unwrap();
                    let paths = pl_store::paths::Paths::for_tests(dir.path()).account_dir(&pl_store::paths::AccountKey::derive("https://bench.invalid", "bench"));
                    let store = pl_store::catalogue::StoreHandle::open(&paths).unwrap();
                    let pages: Vec<String> = (0..2400u32).map(|i| format!(r#"{{"id":"00000000-0000-4000-8000-{i:012x}","idx":{{"timestamp":"1:2","value":"a{i:06}"}}}}"#)).collect();
                    let content = pl_format::json::Content::parse(format!(r#"{{"fileType":"pdf","formatVersion":2,"cPages":{{"pages":[{}]}}}}"#, pages.join(",")).as_bytes()).ok().map(|c| pl_store::catalogue::ContentRows::from(&c));
                    let big = pl_store::catalogue::DocUpsert { id: pl_format::ids::DocId(uuid::Uuid::from_u128(1)), index_hash: pl_format::ids::Hash::of(b"big"), files: Vec::new(), metadata: pl_format::json::Metadata::parse(br#"{"visibleName":"Big","type":"DocumentType","parent":""}"#).ok().map(|m| pl_store::catalogue::MetadataRows::from(&m)), content, state: pl_store::catalogue::DocState::MetadataOnly, retry: None };
                    (dir, store, pl_store::catalogue::GenerationChange { root: pl_store::catalogue::RootRow { hash: Some(pl_format::ids::Hash::of(b"root")), generation: 1, schema: 4, fetched_ms: 1 }, upserts: vec![big], removed: Vec::new() })
                },
                run: |s: (tempfile::TempDir, pl_store::catalogue::StoreHandle, pl_store::catalogue::GenerationChange)| { let (dir, store, change) = s; let applied = pl_store::catalogue::StoreHandle::apply_generation(&store, change); (dir, store, applied) },
                worker: "*::catalogue::writer::job_batch",
            }
            catalogue_apply_one_beside_2400_pages => pl_store::catalogue::StoreHandle::apply_generation {
                setup: {
                    let dir = tempfile::tempdir().unwrap();
                    let paths = pl_store::paths::Paths::for_tests(dir.path()).account_dir(&pl_store::paths::AccountKey::derive("https://bench.invalid", "bench"));
                    // The 2,400-page document goes in with SQL, not apply_generation: a writer job run in setup
                    // would be counted with the measured one (worker:).
                    drop(pl_store::catalogue::StoreHandle::open(&paths).unwrap());
                    let mut conn = pl_store::sqlite::open(&paths.catalogue, rusqlite::OpenFlags::default()).unwrap();
                    let tx = conn.transaction().unwrap();
                    tx.execute("INSERT INTO documents (id, index_hash, name, file_type, page_count) VALUES (?1, ?2, 'Big', 1, 2400)", rusqlite::params![uuid::Uuid::from_u128(1).as_bytes(), pl_format::ids::Hash::of(b"big").0]).unwrap();
                    for i in 0..2400u32 { tx.execute("INSERT INTO pages (doc_id, ord, page_id, idx) VALUES (?1, ?2, ?3, ?4)", rusqlite::params![uuid::Uuid::from_u128(1).as_bytes(), i, uuid::Uuid::from_u128(u128::from(i)).as_bytes(), format!("a{i:06}")]).unwrap(); }
                    tx.execute("INSERT INTO root (id, hash, generation, index_schema, fetched_ms) VALUES (1, ?1, 1, 4, 1)", [pl_format::ids::Hash::of(b"root").0]).unwrap();
                    tx.commit().unwrap();
                    drop(conn);
                    let store = pl_store::catalogue::StoreHandle::open(&paths).unwrap();
                    let small = pl_store::catalogue::DocUpsert { id: pl_format::ids::DocId(uuid::Uuid::from_u128(2)), index_hash: pl_format::ids::Hash::of(b"small"), files: Vec::new(), metadata: pl_format::json::Metadata::parse(br#"{"visibleName":"Small","type":"DocumentType","parent":""}"#).ok().map(|m| pl_store::catalogue::MetadataRows::from(&m)), content: None, state: pl_store::catalogue::DocState::MetadataOnly, retry: None };
                    (dir, store, pl_store::catalogue::GenerationChange { root: pl_store::catalogue::RootRow { hash: Some(pl_format::ids::Hash::of(b"root 2")), generation: 2, schema: 4, fetched_ms: 2 }, upserts: vec![small], removed: Vec::new() })
                },
                run: |s: (tempfile::TempDir, pl_store::catalogue::StoreHandle, pl_store::catalogue::GenerationChange)| { let (dir, store, change) = s; let applied = pl_store::catalogue::StoreHandle::apply_generation(&store, change); (dir, store, applied) },
                worker: "*::catalogue::writer::job_batch",
            }
            catalogue_set_doc_state => pl_store::catalogue::StoreHandle::set_doc_state {
                setup: {
                    let dir = tempfile::tempdir().unwrap();
                    let paths = pl_store::paths::Paths::for_tests(dir.path()).account_dir(&pl_store::paths::AccountKey::derive("https://bench.invalid", "bench"));
                    // The documents go in with SQL, not apply_generation: a writer job run in setup would be
                    // counted with the measured one (worker:).
                    drop(pl_store::catalogue::StoreHandle::open(&paths).unwrap());
                    let mut conn = pl_store::sqlite::open(&paths.catalogue, rusqlite::OpenFlags::default()).unwrap();
                    let tx = conn.transaction().unwrap();
                    for i in 1..=1000u128 { tx.execute("INSERT INTO documents (id, index_hash, name, size_bytes, modified_ms) VALUES (?1, ?2, ?3, 300, 1700000000000)", rusqlite::params![uuid::Uuid::from_u128(i).as_bytes(), pl_format::ids::Hash::of(&i.to_le_bytes()).0, format!("Doc {i}")]).unwrap(); }
                    tx.execute("INSERT INTO root (id, hash, generation, index_schema, fetched_ms) VALUES (1, ?1, 1, 4, 1)", [pl_format::ids::Hash::of(b"root").0]).unwrap();
                    tx.commit().unwrap();
                    drop(conn);
                    let store = pl_store::catalogue::StoreHandle::open(&paths).unwrap();
                    (dir, store, pl_format::ids::DocId(uuid::Uuid::from_u128(500)))
                },
                run: |s: &(tempfile::TempDir, pl_store::catalogue::StoreHandle, pl_format::ids::DocId)| pl_store::catalogue::StoreHandle::set_doc_state(&s.1, s.2, pl_store::catalogue::DocState::Downloading { done: 1, total: 10 }),
                worker: "*::catalogue::writer::job_batch",
            }
            catalogue_record_local_open => pl_store::catalogue::StoreHandle::record_local_open {
                setup: {
                    let dir = tempfile::tempdir().unwrap();
                    let paths = pl_store::paths::Paths::for_tests(dir.path()).account_dir(&pl_store::paths::AccountKey::derive("https://bench.invalid", "bench"));
                    // The documents go in with SQL, not apply_generation: a writer job run in setup would be
                    // counted with the measured one (worker:).
                    drop(pl_store::catalogue::StoreHandle::open(&paths).unwrap());
                    let mut conn = pl_store::sqlite::open(&paths.catalogue, rusqlite::OpenFlags::default()).unwrap();
                    let tx = conn.transaction().unwrap();
                    for i in 1..=1000u128 { tx.execute("INSERT INTO documents (id, index_hash, name, size_bytes, modified_ms) VALUES (?1, ?2, ?3, 300, 1700000000000)", rusqlite::params![uuid::Uuid::from_u128(i).as_bytes(), pl_format::ids::Hash::of(&i.to_le_bytes()).0, format!("Doc {i}")]).unwrap(); }
                    tx.execute("INSERT INTO root (id, hash, generation, index_schema, fetched_ms) VALUES (1, ?1, 1, 4, 1)", [pl_format::ids::Hash::of(b"root").0]).unwrap();
                    tx.commit().unwrap();
                    drop(conn);
                    let store = pl_store::catalogue::StoreHandle::open(&paths).unwrap();
                    (dir, store, pl_format::ids::DocId(uuid::Uuid::from_u128(500)))
                },
                run: |s: &(tempfile::TempDir, pl_store::catalogue::StoreHandle, pl_format::ids::DocId)| pl_store::catalogue::StoreHandle::record_local_open(&s.1, s.2, 3, 1_800_000_000_000),
                worker: "*::catalogue::writer::job_batch",
            }
            catalogue_files_of => pl_store::catalogue::StoreHandle::files_of {
                setup: {
                    let dir = tempfile::tempdir().unwrap();
                    let paths = pl_store::paths::Paths::for_tests(dir.path()).account_dir(&pl_store::paths::AccountKey::derive("https://bench.invalid", "bench"));
                    let store = pl_store::catalogue::StoreHandle::open(&paths).unwrap();
                    let files = (0..8u8).map(|i| pl_store::catalogue::FileRow { name: format!("00000000-0000-4000-8000-000000000001/{i}.rm"), hash: pl_format::ids::Hash::of(&[i]), size: 4096, cached: false }).collect();
                    let one = pl_store::catalogue::DocUpsert { id: pl_format::ids::DocId(uuid::Uuid::from_u128(1)), index_hash: pl_format::ids::Hash::of(b"one"), files, metadata: None, content: None, state: pl_store::catalogue::DocState::MetadataOnly, retry: None };
                    store.apply_generation(pl_store::catalogue::GenerationChange { root: pl_store::catalogue::RootRow { hash: Some(pl_format::ids::Hash::of(b"root")), generation: 1, schema: 4, fetched_ms: 1 }, upserts: vec![one], removed: Vec::new() }).unwrap();
                    (dir, store, pl_format::ids::DocId(uuid::Uuid::from_u128(1)))
                },
                run: |s: &(tempfile::TempDir, pl_store::catalogue::StoreHandle, pl_format::ids::DocId)| pl_store::catalogue::StoreHandle::files_of(&s.1, s.2),
            }
            catalogue_root => pl_store::catalogue::StoreHandle::root {
                setup: {
                    let dir = tempfile::tempdir().unwrap();
                    let paths = pl_store::paths::Paths::for_tests(dir.path()).account_dir(&pl_store::paths::AccountKey::derive("https://bench.invalid", "bench"));
                    let store = pl_store::catalogue::StoreHandle::open(&paths).unwrap();
                    store.apply_generation(pl_store::catalogue::GenerationChange { root: pl_store::catalogue::RootRow { hash: Some(pl_format::ids::Hash::of(b"root")), generation: 1, schema: 4, fetched_ms: 1 }, upserts: Vec::new(), removed: Vec::new() }).unwrap();
                    (dir, store)
                },
                run: |s: &(tempfile::TempDir, pl_store::catalogue::StoreHandle)| pl_store::catalogue::StoreHandle::root(&s.1),
            }
            catalogue_install_author => pl_store::catalogue::StoreHandle::install_author {
                setup: { let dir = tempfile::tempdir().unwrap(); let paths = pl_store::paths::Paths::for_tests(dir.path()).account_dir(&pl_store::paths::AccountKey::derive("https://bench.invalid", "bench")); let store = pl_store::catalogue::StoreHandle::open(&paths).unwrap(); (dir, store) },
                run: |s: &(tempfile::TempDir, pl_store::catalogue::StoreHandle)| pl_store::catalogue::StoreHandle::install_author(&s.1),
                worker: "*::catalogue::writer::job_batch",
            }
            catalogue_subscribe => pl_store::catalogue::StoreHandle::subscribe {
                setup: { let dir = tempfile::tempdir().unwrap(); let paths = pl_store::paths::Paths::for_tests(dir.path()).account_dir(&pl_store::paths::AccountKey::derive("https://bench.invalid", "bench")); let store = pl_store::catalogue::StoreHandle::open(&paths).unwrap(); (dir, store) },
                run: |s: &(tempfile::TempDir, pl_store::catalogue::StoreHandle)| pl_store::catalogue::StoreHandle::subscribe(&s.1),
            }
            catalogue_was_rebuilt => pl_store::catalogue::StoreHandle::was_rebuilt {
                setup: { let dir = tempfile::tempdir().unwrap(); let paths = pl_store::paths::Paths::for_tests(dir.path()).account_dir(&pl_store::paths::AccountKey::derive("https://bench.invalid", "bench")); let store = pl_store::catalogue::StoreHandle::open(&paths).unwrap(); (dir, store) },
                run: |s: &(tempfile::TempDir, pl_store::catalogue::StoreHandle)| pl_store::catalogue::StoreHandle::was_rebuilt(&s.1),
            }
            catalogue_wipe => pl_store::catalogue::StoreHandle::wipe {
                setup: {
                    let dir = tempfile::tempdir().unwrap();
                    let paths = pl_store::paths::Paths::for_tests(dir.path()).account_dir(&pl_store::paths::AccountKey::derive("https://bench.invalid", "bench"));
                    let store = pl_store::catalogue::StoreHandle::open(&paths).unwrap();
                    let one = pl_store::catalogue::DocUpsert { id: pl_format::ids::DocId(uuid::Uuid::from_u128(1)), index_hash: pl_format::ids::Hash::of(b"one"), files: Vec::new(), metadata: None, content: None, state: pl_store::catalogue::DocState::MetadataOnly, retry: None };
                    store.apply_generation(pl_store::catalogue::GenerationChange { root: pl_store::catalogue::RootRow { hash: Some(pl_format::ids::Hash::of(b"root")), generation: 1, schema: 4, fetched_ms: 1 }, upserts: vec![one], removed: Vec::new() }).unwrap();
                    (dir, paths, store)
                },
                run: |s: (tempfile::TempDir, pl_store::paths::AccountPaths, pl_store::catalogue::StoreHandle)| { let (dir, paths, store) = s; let wiped = pl_store::catalogue::StoreHandle::wipe(store, &paths); (dir, paths, wiped) },
            }
            // --- end a12 ---
            // --- a14: paths and settings ---
            paths_for_tests => pl_store::paths::Paths::for_tests {
                setup: std::path::PathBuf::from("/bench/root"),
                run: |root: &std::path::PathBuf| pl_store::paths::Paths::for_tests(root),
            }
            paths_account_dir => pl_store::paths::Paths::account_dir {
                setup: (pl_store::paths::Paths::for_tests(std::path::Path::new("/bench/root")), pl_store::paths::AccountKey::derive("https://bench.invalid", "bench")),
                run: |s: &(pl_store::paths::Paths, pl_store::paths::AccountKey)| pl_store::paths::Paths::account_dir(&s.0, &s.1),
            }
            paths_quarantine_dir => pl_store::paths::Paths::quarantine_dir {
                setup: pl_store::paths::Paths::for_tests(std::path::Path::new("/bench/root")),
                run: |p: &pl_store::paths::Paths| pl_store::paths::Paths::quarantine_dir(p),
            }
            paths_logs_dir => pl_store::paths::Paths::logs_dir {
                setup: pl_store::paths::Paths::for_tests(std::path::Path::new("/bench/root")),
                run: |p: &pl_store::paths::Paths| pl_store::paths::Paths::logs_dir(p),
            }
            paths_settings_file => pl_store::paths::Paths::settings_file {
                setup: pl_store::paths::Paths::for_tests(std::path::Path::new("/bench/root")),
                run: |p: &pl_store::paths::Paths| pl_store::paths::Paths::settings_file(p),
            }
            account_key_derive => pl_store::paths::AccountKey::derive {
                setup: (String::from("https://cloud.example.test"), String::from("user-0001")),
                run: |s: &(String, String)| pl_store::paths::AccountKey::derive(&s.0, &s.1),
            }
            settings_load => pl_store::settings::Settings::load {
                setup: { let dir = tempfile::tempdir().unwrap(); let path = dir.path().join("settings.toml"); std::fs::write(&path, "[server]\nkind = \"rmfakecloud\"\nurl = \"https://cloud.example.test\"\n\n[sync]\ninterval_min = 15\nat_startup = true\n\n[ui]\ntheme = \"dark\"   # dark\nreopen_windows = true\n\n[library]\nlayout = \"grid\"\ngrid_zoom = 100\n\n[library.view.files]\nsort = \"modified\"\ndescending = true\n\n[shortcuts]\nfind = \"Ctrl+F\"\n").unwrap(); (dir, path) },
                run: |s: &(tempfile::TempDir, std::path::PathBuf)| pl_store::settings::Settings::load(&s.1),
            }
            settings_save => pl_store::settings::Settings::save {
                setup: { let dir = tempfile::tempdir().unwrap(); let mut st = pl_store::settings::Settings::default(); st.set_str("server.url", "https://cloud.example.test"); st.set_i64("sync.interval_min", 15); st.set_str("ui.theme", "dark"); st.set_str("library.view.files.sort", "modified"); st.set_shortcut("find", Some("Ctrl+F")); let path = dir.path().join("settings.toml"); (dir, st, path) },
                run: |s: &(tempfile::TempDir, pl_store::settings::Settings, std::path::PathBuf)| pl_store::settings::Settings::save(&s.1, &s.2),
            }
            settings_save_over_existing => pl_store::settings::Settings::save {
                setup: { let dir = tempfile::tempdir().unwrap(); let path = dir.path().join("settings.toml"); std::fs::write(&path, "[server]\nkind = \"rmfakecloud\"\nurl = \"https://cloud.example.test\"\n\n[sync]\ninterval_min = 15\nat_startup = true\n\n[ui]\ntheme = \"dark\"   # dark\nreopen_windows = true\n\n[library]\nlayout = \"grid\"\ngrid_zoom = 100\n\n[library.view.files]\nsort = \"modified\"\ndescending = true\n\n[shortcuts]\nfind = \"Ctrl+F\"\n").unwrap(); let mut st = pl_store::settings::Settings::load(&path).unwrap(); st.set_str("ui.theme", "light"); (dir, st, path) },
                run: |s: &(tempfile::TempDir, pl_store::settings::Settings, std::path::PathBuf)| pl_store::settings::Settings::save(&s.1, &s.2),
            }
            settings_get_str => pl_store::settings::Settings::get_str {
                setup: { let mut st = pl_store::settings::Settings::default(); st.set_str("ui.theme", "dark"); st.set_str("library.view.files.sort", "modified"); st },
                run: |st: &pl_store::settings::Settings| pl_store::settings::Settings::get_str(st, "library.view.files.sort"),
            }
            settings_set_str => pl_store::settings::Settings::set_str {
                setup: { let mut st = pl_store::settings::Settings::default(); st.set_str("ui.theme", "dark"); st },
                run: |st: &mut pl_store::settings::Settings| pl_store::settings::Settings::set_str(st, "ui.theme", "light"),
            }
            settings_get_bool => pl_store::settings::Settings::get_bool {
                setup: { let mut st = pl_store::settings::Settings::default(); st.set_bool("sync.at_startup", false); st },
                run: |st: &pl_store::settings::Settings| pl_store::settings::Settings::get_bool(st, "sync.at_startup"),
            }
            settings_set_bool => pl_store::settings::Settings::set_bool {
                setup: pl_store::settings::Settings::default(),
                run: |st: &mut pl_store::settings::Settings| pl_store::settings::Settings::set_bool(st, "ui.reopen_windows", false),
            }
            settings_get_i64 => pl_store::settings::Settings::get_i64 {
                setup: { let mut st = pl_store::settings::Settings::default(); st.set_i64("sync.interval_min", 15); st },
                run: |st: &pl_store::settings::Settings| pl_store::settings::Settings::get_i64(st, "sync.interval_min"),
            }
            settings_set_i64 => pl_store::settings::Settings::set_i64 {
                setup: pl_store::settings::Settings::default(),
                run: |st: &mut pl_store::settings::Settings| pl_store::settings::Settings::set_i64(st, "tablet.info_read_ms", 1_800_000_000_000),
            }
            settings_shortcut => pl_store::settings::Settings::shortcut {
                setup: { let mut st = pl_store::settings::Settings::default(); st.set_shortcut("find", Some("Ctrl+F")); st },
                run: |st: &pl_store::settings::Settings| pl_store::settings::Settings::shortcut(st, "find"),
            }
            settings_set_shortcut => pl_store::settings::Settings::set_shortcut {
                setup: pl_store::settings::Settings::default(),
                run: |st: &mut pl_store::settings::Settings| pl_store::settings::Settings::set_shortcut(st, "find", Some("Ctrl+Shift+F")),
            }
            // --- end a14 ---
            // --- b6: claim and delete without opening ---
            // B6 fix round 2: the claim `open` takes, without opening the catalogue, and the deletion under it. Each
            // iteration gets its own account in a fresh temp directory; the claim and the directory are returned, so
            // they are dropped outside the measurement.
            catalogue_claim_take => pl_store::catalogue::CatalogueClaim::take {
                setup: { let dir = tempfile::tempdir().unwrap(); let paths = pl_store::paths::Paths::for_tests(dir.path()).account_dir(&pl_store::paths::AccountKey::derive("https://bench.invalid", "bench")); (dir, paths) },
                run: |s: &(tempfile::TempDir, pl_store::paths::AccountPaths)| pl_store::catalogue::CatalogueClaim::take(&s.1),
            }
            catalogue_claim_wipe => pl_store::catalogue::CatalogueClaim::wipe {
                setup: {
                    let dir = tempfile::tempdir().unwrap();
                    let paths = pl_store::paths::Paths::for_tests(dir.path()).account_dir(&pl_store::paths::AccountKey::derive("https://bench.invalid", "bench"));
                    let store = pl_store::catalogue::StoreHandle::open(&paths).unwrap();
                    let one = pl_store::catalogue::DocUpsert { id: pl_format::ids::DocId(uuid::Uuid::from_u128(1)), index_hash: pl_format::ids::Hash::of(b"one"), files: Vec::new(), metadata: None, content: None, state: pl_store::catalogue::DocState::MetadataOnly, retry: None };
                    store.apply_generation(pl_store::catalogue::GenerationChange { root: pl_store::catalogue::RootRow { hash: Some(pl_format::ids::Hash::of(b"root")), generation: 1, schema: 4, fetched_ms: 1 }, upserts: vec![one], removed: Vec::new() }).unwrap();
                    drop(store);
                    let claim = pl_store::catalogue::CatalogueClaim::take(&paths).unwrap();
                    (dir, paths, claim)
                },
                run: |s: (tempfile::TempDir, pl_store::paths::AccountPaths, pl_store::catalogue::CatalogueClaim)| { let (dir, paths, claim) = s; let wiped = pl_store::catalogue::CatalogueClaim::wipe(claim, &paths); (dir, paths, wiped) },
            }
            // --- end b6 ---
            // --- b4: index check and install ---
            // The same 64 KiB schema-3 index as the a11 index cases. `check` consumes its bytes (built in setup);
            // `into_index` consumes the checked index and returns the parse; `install_index` borrows a cache and a
            // checked index, so the temp directory is removed outside the measurement.
            index_check => pl_store::blobs::CheckedIndex::check {
                setup: { let text: Vec<u8> = std::iter::once(String::from("3\n")).chain((0..800u32).map(|i| format!("{}:0:f{i:04}.rm:0:100\n", pl_format::ids::Hash::of(&i.to_le_bytes()).to_hex()))).collect::<String>().into_bytes(); let name = pl_format::index::Index::parse(&text).expect("an index").name(pl_format::index::Schema::V3); (name, bytes::Bytes::from(text)) },
                run: |s: (pl_format::ids::Hash, bytes::Bytes)| pl_store::blobs::CheckedIndex::check(&s.0, s.1),
            }
            index_into_index => pl_store::blobs::CheckedIndex::into_index {
                setup: { let text: Vec<u8> = std::iter::once(String::from("3\n")).chain((0..800u32).map(|i| format!("{}:0:f{i:04}.rm:0:100\n", pl_format::ids::Hash::of(&i.to_le_bytes()).to_hex()))).collect::<String>().into_bytes(); let name = pl_format::index::Index::parse(&text).expect("an index").name(pl_format::index::Schema::V3); pl_store::blobs::CheckedIndex::check(&name, bytes::Bytes::from(text)).expect("a checked index") },
                run: |s: pl_store::blobs::CheckedIndex| pl_store::blobs::CheckedIndex::into_index(s),
            }
            blobs_install_index => pl_store::blobs::BlobCache::install_index {
                setup: { let dir = tempfile::tempdir().expect("temp dir"); let cache = pl_store::blobs::BlobCache::open(dir.path()).expect("blob cache"); let text: Vec<u8> = std::iter::once(String::from("3\n")).chain((0..800u32).map(|i| format!("{}:0:f{i:04}.rm:0:100\n", pl_format::ids::Hash::of(&i.to_le_bytes()).to_hex()))).collect::<String>().into_bytes(); let name = pl_format::index::Index::parse(&text).expect("an index").name(pl_format::index::Schema::V3); let checked = pl_store::blobs::CheckedIndex::check(&name, bytes::Bytes::from(text)).expect("a checked index"); (dir, cache, checked) },
                run: |s: &(tempfile::TempDir, pl_store::blobs::BlobCache, pl_store::blobs::CheckedIndex)| pl_store::blobs::BlobCache::install_index(&s.1, &s.2),
            }
            // --- end b4 ---
        }
    };
}
