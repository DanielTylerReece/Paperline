// SPDX-License-Identifier: AGPL-3.0-or-later
// Benchmark cases for every pub fn in pl-store; included by divan.rs and gungraun.rs.
// Each task adds cases only between its own two marker lines.
macro_rules! cases {
    ($harness:ident) => {
        pl_bench::benches! { $harness;
            // --- a11: blob cache ---
            // Inputs: 64 KiB blobs (a 64 KiB schema-3 index named by its hash of hashes for the
            // index namespace; 64 × 1 KiB for the walks), each in a fresh temp directory. Each run
            // returns its input so the temp directory is dropped outside the timed region.
            blobs_open => pl_store::blobs::BlobCache::open {
                setup: tempfile::tempdir().unwrap(),
                run: |dir: tempfile::TempDir| { let ok = pl_store::blobs::BlobCache::open(&dir.path().join("blobs")).is_ok(); (dir, ok) },
            }
            blobs_path_of => pl_store::blobs::BlobCache::path_of {
                setup: { let dir = tempfile::tempdir().unwrap(); let cache = pl_store::blobs::BlobCache::open(dir.path()).unwrap(); (dir, cache) },
                run: |s: (tempfile::TempDir, pl_store::blobs::BlobCache)| { let p = pl_store::blobs::BlobCache::path_of(&s.1, &pl_format::ids::Hash::EMPTY_SHA256); (s, p) },
            }
            blobs_contains => pl_store::blobs::BlobCache::contains {
                setup: { let dir = tempfile::tempdir().unwrap(); let cache = pl_store::blobs::BlobCache::open(dir.path()).unwrap(); let b = vec![7u8; 65_536]; let h = pl_format::ids::Hash::of(&b); cache.put_verified(&h, &b).unwrap(); (dir, cache, h) },
                run: |s: (tempfile::TempDir, pl_store::blobs::BlobCache, pl_format::ids::Hash)| { let hit = pl_store::blobs::BlobCache::contains(&s.1, &s.2); (s, hit) },
            }
            blobs_get => pl_store::blobs::BlobCache::get {
                setup: { let dir = tempfile::tempdir().unwrap(); let cache = pl_store::blobs::BlobCache::open(dir.path()).unwrap(); let b = vec![7u8; 65_536]; let h = pl_format::ids::Hash::of(&b); cache.put_verified(&h, &b).unwrap(); (dir, cache, h) },
                run: |s: (tempfile::TempDir, pl_store::blobs::BlobCache, pl_format::ids::Hash)| { let n = pl_store::blobs::BlobCache::get(&s.1, &s.2).map(|m| m.map(|m| m.len())); (s, n.ok().flatten()) },
            }
            blobs_get_index => pl_store::blobs::BlobCache::get_index {
                setup: { let dir = tempfile::tempdir().unwrap(); let cache = pl_store::blobs::BlobCache::open(dir.path()).unwrap(); let text: Vec<u8> = std::iter::once(String::from("3\n")).chain((0..800u32).map(|i| format!("{}:0:f{i:04}.rm:0:100\n", pl_format::ids::Hash::of(&i.to_le_bytes()).to_hex()))).collect::<String>().into_bytes(); let name = pl_format::index::Index::parse(&text).unwrap().name(pl_format::index::Schema::V3); cache.put_index(&name, &text).unwrap(); (dir, cache, name) },
                run: |s: (tempfile::TempDir, pl_store::blobs::BlobCache, pl_format::ids::Hash)| { let n = pl_store::blobs::BlobCache::get_index(&s.1, &s.2).map(|m| m.map(|m| m.len())); (s, n.ok().flatten()) },
            }
            blobs_put_verified => pl_store::blobs::BlobCache::put_verified {
                setup: { let dir = tempfile::tempdir().unwrap(); let cache = pl_store::blobs::BlobCache::open(dir.path()).unwrap(); let b = vec![7u8; 65_536]; let h = pl_format::ids::Hash::of(&b); (dir, cache, b, h) },
                run: |s: (tempfile::TempDir, pl_store::blobs::BlobCache, Vec<u8>, pl_format::ids::Hash)| { let ok = pl_store::blobs::BlobCache::put_verified(&s.1, &s.3, &s.2).is_ok(); (s, ok) },
            }
            blobs_put_index => pl_store::blobs::BlobCache::put_index {
                setup: { let dir = tempfile::tempdir().unwrap(); let cache = pl_store::blobs::BlobCache::open(dir.path()).unwrap(); let text: Vec<u8> = std::iter::once(String::from("3\n")).chain((0..800u32).map(|i| format!("{}:0:f{i:04}.rm:0:100\n", pl_format::ids::Hash::of(&i.to_le_bytes()).to_hex()))).collect::<String>().into_bytes(); let name = pl_format::index::Index::parse(&text).unwrap().name(pl_format::index::Schema::V3); (dir, cache, text, name) },
                run: |s: (tempfile::TempDir, pl_store::blobs::BlobCache, Vec<u8>, pl_format::ids::Hash)| { let ok = pl_store::blobs::BlobCache::put_index(&s.1, &s.3, &s.2).is_ok(); (s, ok) },
            }
            blobs_put_stream => pl_store::blobs::BlobCache::put_stream {
                setup: { let dir = tempfile::tempdir().unwrap(); let cache = pl_store::blobs::BlobCache::open(dir.path()).unwrap(); (dir, cache, pl_format::ids::Hash::of(b"stream")) },
                run: |s: (tempfile::TempDir, pl_store::blobs::BlobCache, pl_format::ids::Hash)| { let w = pl_store::blobs::BlobCache::put_stream(&s.1, &s.2); (s, w) },
            }
            blobs_writer_write => pl_store::blobs::BlobWriter::write {
                setup: { let dir = tempfile::tempdir().unwrap(); let cache = pl_store::blobs::BlobCache::open(dir.path()).unwrap(); let b = vec![7u8; 65_536]; let w = cache.put_stream(&pl_format::ids::Hash::of(&b)).unwrap(); (dir, cache, w, b) },
                run: |s: (tempfile::TempDir, pl_store::blobs::BlobCache, pl_store::blobs::BlobWriter, Vec<u8>)| { let mut s = s; let ok = pl_store::blobs::BlobWriter::write(&mut s.2, &s.3).is_ok(); (s, ok) },
            }
            blobs_writer_commit => pl_store::blobs::BlobWriter::commit {
                setup: { let dir = tempfile::tempdir().unwrap(); let cache = pl_store::blobs::BlobCache::open(dir.path()).unwrap(); let b = vec![7u8; 65_536]; let mut w = cache.put_stream(&pl_format::ids::Hash::of(&b)).unwrap(); w.write(&b).unwrap(); (dir, cache, w) },
                run: |s: (tempfile::TempDir, pl_store::blobs::BlobCache, pl_store::blobs::BlobWriter)| { let (dir, cache, w) = s; let ok = pl_store::blobs::BlobWriter::commit(w).is_ok(); (dir, cache, ok) },
            }
            blobs_quarantine => pl_store::blobs::BlobCache::quarantine {
                setup: { let dir = tempfile::tempdir().unwrap(); let cache = pl_store::blobs::BlobCache::open(&dir.path().join("blobs")).unwrap(); let b = vec![7u8; 65_536]; let h = pl_format::ids::Hash::of(&b); cache.put_verified(&h, &b).unwrap(); (dir, cache, h) },
                run: |s: (tempfile::TempDir, pl_store::blobs::BlobCache, pl_format::ids::Hash)| { let q = s.0.path().join("quarantine"); let ok = pl_store::blobs::BlobCache::quarantine(&s.1, &s.2, "block 3: bad tag at byte 17", &q).is_ok(); (s, ok) },
            }
            blobs_quarantine_index => pl_store::blobs::BlobCache::quarantine_index {
                setup: { let dir = tempfile::tempdir().unwrap(); let cache = pl_store::blobs::BlobCache::open(&dir.path().join("blobs")).unwrap(); let text: Vec<u8> = std::iter::once(String::from("3\n")).chain((0..800u32).map(|i| format!("{}:0:f{i:04}.rm:0:100\n", pl_format::ids::Hash::of(&i.to_le_bytes()).to_hex()))).collect::<String>().into_bytes(); let name = pl_format::index::Index::parse(&text).unwrap().name(pl_format::index::Schema::V3); cache.put_index(&name, &text).unwrap(); (dir, cache, name) },
                run: |s: (tempfile::TempDir, pl_store::blobs::BlobCache, pl_format::ids::Hash)| { let q = s.0.path().join("quarantine"); let ok = pl_store::blobs::BlobCache::quarantine_index(&s.1, &s.2, "document index does not parse", &q).is_ok(); (s, ok) },
            }
            blobs_evict_to => pl_store::blobs::BlobCache::evict_to {
                setup: { let dir = tempfile::tempdir().unwrap(); let cache = pl_store::blobs::BlobCache::open(dir.path()).unwrap(); for i in 0..64u8 { let b = vec![i; 1024]; cache.put_verified(&pl_format::ids::Hash::of(&b), &b).unwrap(); } (dir, cache) },
                run: |s: (tempfile::TempDir, pl_store::blobs::BlobCache)| { let freed = pl_store::blobs::BlobCache::evict_to(&s.1, 32 * 1024, &|_: &pl_format::ids::Hash| false).ok(); (s, freed) },
            }
            blobs_size_bytes => pl_store::blobs::BlobCache::size_bytes {
                setup: { let dir = tempfile::tempdir().unwrap(); let cache = pl_store::blobs::BlobCache::open(dir.path()).unwrap(); for i in 0..64u8 { let b = vec![i; 1024]; cache.put_verified(&pl_format::ids::Hash::of(&b), &b).unwrap(); } (dir, cache) },
                run: |s: (tempfile::TempDir, pl_store::blobs::BlobCache)| { let n = pl_store::blobs::BlobCache::size_bytes(&s.1).ok(); (s, n) },
            }
            // --- end a11 ---
            // --- a12: catalogue ---
            // --- end a12 ---
            // --- a14: paths and settings ---
            // --- end a14 ---
        }
    };
}
