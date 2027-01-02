// SPDX-License-Identifier: AGPL-3.0-or-later
// Benchmark cases for every pub fn in pl-render; included by divan.rs and gungraun.rs.
// Each M1 task adds cases only between its own two marker lines (the M0 test-mesh cases are gone, Task E11).
macro_rules! cases {
    ($harness:ident) => {
        pl_bench::benches! { $harness;
            // --- c2: render pool ---
            level_scale => pl_render::pool::level_scale {
                setup: (-12_i8..=12).collect::<Vec<i8>>(),
                run: |levels: &Vec<i8>| levels.iter().map(|&l| pl_render::pool::level_scale(l)).sum::<f32>(),
            }
            // Each case: a one-worker pool over a fresh two-page PDF, built in setup (opening is a
            // control message, not a job). Setup then waits until the worker is idle with the
            // document open: opening a missing file as DocKey(2) is answered (an Info error) once
            // the control messages before it were applied, and runs no job. A request case
            // causes exactly one job, measured on the worker through `worker:`, and returns its
            // event; the pool's drop (joining the worker) and the temp dir's stay outside.
            // pool_new's setup starts and drops one pool first: the process's first pool also
            // builds MuPDF's shared context and AES tables (G15), once, which would otherwise
            // swamp the start of a pool that this case measures.
            pool_new => pl_render::pool::RenderPool::new {
                setup: drop(pl_render::pool::RenderPool::new(1, 64 << 20, crossbeam_channel::bounded(4).0)),
                run: |unit: ()| { let () = unit; pl_render::pool::RenderPool::new(1, 64 << 20, crossbeam_channel::bounded(4).0) },
            }
            pool_open => pl_render::pool::RenderPool::open {
                setup: {
                    let dir = tempfile::tempdir().unwrap();
                    let path = dir.path().join("a.pdf");
                    std::fs::write(&path, pl_testkit::pdf::text_pdf(2, 612.0, 792.0, 1)).unwrap();
                    let (tx, rx) = crossbeam_channel::bounded(64);
                    let pool = pl_render::pool::RenderPool::new(1, 64 << 20, tx);
                    pool.open(pl_render::geom::DocKey(2), dir.path().join("missing.pdf"), None);
                    rx.recv_timeout(std::time::Duration::from_secs(60)).unwrap();
                    (dir, pool, rx, path)
                },
                run: |s: &(tempfile::TempDir, pl_render::pool::RenderPool, crossbeam_channel::Receiver<pl_render::pool::RenderEvent>, std::path::PathBuf)| pl_render::pool::RenderPool::open(&s.1, pl_render::geom::DocKey(1), s.3.clone(), None),
            }
            pool_close => pl_render::pool::RenderPool::close {
                setup: {
                    let dir = tempfile::tempdir().unwrap();
                    let path = dir.path().join("a.pdf");
                    std::fs::write(&path, pl_testkit::pdf::text_pdf(2, 612.0, 792.0, 1)).unwrap();
                    let (tx, rx) = crossbeam_channel::bounded(64);
                    let pool = pl_render::pool::RenderPool::new(1, 64 << 20, tx);
                    pool.open(pl_render::geom::DocKey(1), path, None);
                    pool.open(pl_render::geom::DocKey(2), dir.path().join("missing.pdf"), None);
                    rx.recv_timeout(std::time::Duration::from_secs(60)).unwrap();
                    (dir, pool, rx)
                },
                run: |s: &(tempfile::TempDir, pl_render::pool::RenderPool, crossbeam_channel::Receiver<pl_render::pool::RenderEvent>)| pl_render::pool::RenderPool::close(&s.1, pl_render::geom::DocKey(1)),
            }
            pool_request_tiles => pl_render::pool::RenderPool::request_tiles {
                setup: {
                    let dir = tempfile::tempdir().unwrap();
                    let path = dir.path().join("a.pdf");
                    std::fs::write(&path, pl_testkit::pdf::text_pdf(2, 612.0, 792.0, 1)).unwrap();
                    let (tx, rx) = crossbeam_channel::bounded(64);
                    let pool = pl_render::pool::RenderPool::new(1, 64 << 20, tx);
                    pool.open(pl_render::geom::DocKey(1), path, None);
                    pool.open(pl_render::geom::DocKey(2), dir.path().join("missing.pdf"), None);
                    rx.recv_timeout(std::time::Duration::from_secs(60)).unwrap();
                    (dir, pool, rx)
                },
                run: |s: &(tempfile::TempDir, pl_render::pool::RenderPool, crossbeam_channel::Receiver<pl_render::pool::RenderEvent>)| {
                    pl_render::pool::RenderPool::request_tiles(&s.1, pl_render::pool::TileRequest { doc: pl_render::geom::DocKey(1), page: 0, level: 0, tiles: vec![(0, 0)], priority: pl_render::pool::Priority::Visible, epoch: 0 });
                    s.2.recv_timeout(std::time::Duration::from_secs(60)).ok()
                },
                worker: "*::pool::jobs::run",
            }
            pool_request_text => pl_render::pool::RenderPool::request_text {
                setup: {
                    let dir = tempfile::tempdir().unwrap();
                    let path = dir.path().join("a.pdf");
                    std::fs::write(&path, pl_testkit::pdf::text_pdf(2, 612.0, 792.0, 1)).unwrap();
                    let (tx, rx) = crossbeam_channel::bounded(64);
                    let pool = pl_render::pool::RenderPool::new(1, 64 << 20, tx);
                    pool.open(pl_render::geom::DocKey(1), path, None);
                    pool.open(pl_render::geom::DocKey(2), dir.path().join("missing.pdf"), None);
                    rx.recv_timeout(std::time::Duration::from_secs(60)).unwrap();
                    (dir, pool, rx)
                },
                run: |s: &(tempfile::TempDir, pl_render::pool::RenderPool, crossbeam_channel::Receiver<pl_render::pool::RenderEvent>)| {
                    pl_render::pool::RenderPool::request_text(&s.1, pl_render::geom::DocKey(1), 0, 0);
                    s.2.recv_timeout(std::time::Duration::from_secs(60)).ok()
                },
                worker: "*::pool::jobs::run",
            }
            pool_request_search => pl_render::pool::RenderPool::request_search {
                setup: {
                    let dir = tempfile::tempdir().unwrap();
                    let path = dir.path().join("a.pdf");
                    std::fs::write(&path, pl_testkit::pdf::text_pdf(2, 612.0, 792.0, 1)).unwrap();
                    let (tx, rx) = crossbeam_channel::bounded(64);
                    let pool = pl_render::pool::RenderPool::new(1, 64 << 20, tx);
                    pool.open(pl_render::geom::DocKey(1), path, None);
                    pool.open(pl_render::geom::DocKey(2), dir.path().join("missing.pdf"), None);
                    rx.recv_timeout(std::time::Duration::from_secs(60)).unwrap();
                    (dir, pool, rx)
                },
                run: |s: &(tempfile::TempDir, pl_render::pool::RenderPool, crossbeam_channel::Receiver<pl_render::pool::RenderEvent>)| {
                    pl_render::pool::RenderPool::request_search(&s.1, pl_render::geom::DocKey(1), 0, "placeholder".to_owned(), 0);
                    s.2.recv_timeout(std::time::Duration::from_secs(60)).ok()
                },
                worker: "*::pool::jobs::run",
            }
            pool_request_info => pl_render::pool::RenderPool::request_info {
                setup: {
                    let dir = tempfile::tempdir().unwrap();
                    let path = dir.path().join("a.pdf");
                    std::fs::write(&path, pl_testkit::pdf::text_pdf(2, 612.0, 792.0, 1)).unwrap();
                    let (tx, rx) = crossbeam_channel::bounded(64);
                    let pool = pl_render::pool::RenderPool::new(1, 64 << 20, tx);
                    pool.open(pl_render::geom::DocKey(1), path, None);
                    pool.open(pl_render::geom::DocKey(2), dir.path().join("missing.pdf"), None);
                    rx.recv_timeout(std::time::Duration::from_secs(60)).unwrap();
                    (dir, pool, rx)
                },
                run: |s: &(tempfile::TempDir, pl_render::pool::RenderPool, crossbeam_channel::Receiver<pl_render::pool::RenderEvent>)| {
                    pl_render::pool::RenderPool::request_info(&s.1, pl_render::geom::DocKey(1));
                    s.2.recv_timeout(std::time::Duration::from_secs(60)).ok()
                },
                worker: "*::pool::jobs::run",
            }
            pool_request_links => pl_render::pool::RenderPool::request_links {
                setup: {
                    let dir = tempfile::tempdir().unwrap();
                    let path = dir.path().join("a.pdf");
                    std::fs::write(&path, pl_testkit::pdf::text_pdf(2, 612.0, 792.0, 1)).unwrap();
                    let (tx, rx) = crossbeam_channel::bounded(64);
                    let pool = pl_render::pool::RenderPool::new(1, 64 << 20, tx);
                    pool.open(pl_render::geom::DocKey(1), path, None);
                    pool.open(pl_render::geom::DocKey(2), dir.path().join("missing.pdf"), None);
                    rx.recv_timeout(std::time::Duration::from_secs(60)).unwrap();
                    (dir, pool, rx)
                },
                run: |s: &(tempfile::TempDir, pl_render::pool::RenderPool, crossbeam_channel::Receiver<pl_render::pool::RenderEvent>)| {
                    pl_render::pool::RenderPool::request_links(&s.1, pl_render::geom::DocKey(1), 0);
                    s.2.recv_timeout(std::time::Duration::from_secs(60)).ok()
                },
                worker: "*::pool::jobs::run",
            }
            pool_set_epoch => pl_render::pool::RenderPool::set_epoch {
                setup: {
                    let dir = tempfile::tempdir().unwrap();
                    let path = dir.path().join("a.pdf");
                    std::fs::write(&path, pl_testkit::pdf::text_pdf(2, 612.0, 792.0, 1)).unwrap();
                    let (tx, rx) = crossbeam_channel::bounded(64);
                    let pool = pl_render::pool::RenderPool::new(1, 64 << 20, tx);
                    pool.open(pl_render::geom::DocKey(1), path, None);
                    pool.open(pl_render::geom::DocKey(2), dir.path().join("missing.pdf"), None);
                    rx.recv_timeout(std::time::Duration::from_secs(60)).unwrap();
                    (dir, pool, rx)
                },
                run: |s: &(tempfile::TempDir, pl_render::pool::RenderPool, crossbeam_channel::Receiver<pl_render::pool::RenderEvent>)| pl_render::pool::RenderPool::set_epoch(&s.1, pl_render::geom::DocKey(1), 5),
            }
            pool_set_memory_mode => pl_render::pool::RenderPool::set_memory_mode {
                setup: {
                    let dir = tempfile::tempdir().unwrap();
                    let path = dir.path().join("a.pdf");
                    std::fs::write(&path, pl_testkit::pdf::text_pdf(2, 612.0, 792.0, 1)).unwrap();
                    let (tx, rx) = crossbeam_channel::bounded(64);
                    let pool = pl_render::pool::RenderPool::new(1, 64 << 20, tx);
                    pool.open(pl_render::geom::DocKey(1), path, None);
                    pool.open(pl_render::geom::DocKey(2), dir.path().join("missing.pdf"), None);
                    rx.recv_timeout(std::time::Duration::from_secs(60)).unwrap();
                    (dir, pool, rx)
                },
                run: |s: &(tempfile::TempDir, pl_render::pool::RenderPool, crossbeam_channel::Receiver<pl_render::pool::RenderEvent>)| pl_render::pool::RenderPool::set_memory_mode(&s.1, pl_render::pool::MemoryMode::Hidden),
            }
            pool_workers => pl_render::pool::RenderPool::workers {
                setup: {
                    let dir = tempfile::tempdir().unwrap();
                    let path = dir.path().join("a.pdf");
                    std::fs::write(&path, pl_testkit::pdf::text_pdf(2, 612.0, 792.0, 1)).unwrap();
                    let (tx, rx) = crossbeam_channel::bounded(64);
                    let pool = pl_render::pool::RenderPool::new(1, 64 << 20, tx);
                    pool.open(pl_render::geom::DocKey(1), path, None);
                    pool.open(pl_render::geom::DocKey(2), dir.path().join("missing.pdf"), None);
                    rx.recv_timeout(std::time::Duration::from_secs(60)).unwrap();
                    (dir, pool, rx)
                },
                run: |s: &(tempfile::TempDir, pl_render::pool::RenderPool, crossbeam_channel::Receiver<pl_render::pool::RenderEvent>)| pl_render::pool::RenderPool::workers(&s.1),
            }
            pool_shutdown => pl_render::pool::RenderPool::shutdown {
                setup: {
                    let dir = tempfile::tempdir().unwrap();
                    let path = dir.path().join("a.pdf");
                    std::fs::write(&path, pl_testkit::pdf::text_pdf(2, 612.0, 792.0, 1)).unwrap();
                    let (tx, rx) = crossbeam_channel::bounded(64);
                    let pool = pl_render::pool::RenderPool::new(1, 64 << 20, tx);
                    pool.open(pl_render::geom::DocKey(1), path, None);
                    pool.open(pl_render::geom::DocKey(2), dir.path().join("missing.pdf"), None);
                    rx.recv_timeout(std::time::Duration::from_secs(60)).unwrap();
                    (dir, pool, rx)
                },
                run: |s: (tempfile::TempDir, pl_render::pool::RenderPool, crossbeam_channel::Receiver<pl_render::pool::RenderEvent>)| { let (dir, pool, rx) = s; pl_render::pool::RenderPool::shutdown(pool); (dir, rx) },
            }
            // --- end c2 ---
            // --- c3: tiles ---
            level_for => pl_render::pool::tiles::level_for {
                // 64 zooms from 0.1 to 8.0.
                setup: (0..64).map(|i| 0.1_f32 + i as f32 * (7.9 / 63.0)).collect::<Vec<f32>>(),
                run: |zooms: &Vec<f32>| zooms.iter().map(|&z| pl_render::pool::tiles::level_for(z)).collect::<Vec<i8>>(),
            }
            tile_grid => pl_render::pool::tiles::tile_grid {
                // A 1404 × 1872 unit PDF page (447.3 × 596.4 pt) described from its Info, at levels -12..=12.
                setup: {
                    let b = pl_render::geom::PdfPageBox { crop_w_pt: 1404.0 / pl_render::geom::UNITS_PER_PT, crop_h_pt: 1872.0 / pl_render::geom::UNITS_PER_PT, rotate: 0 };
                    (pl_render::geom::PageGeometry::pdf_backed(0, &b), pl_render::geom::PdfInfo { pages: vec![b] })
                },
                run: |p: &(pl_render::geom::PageGeometry, pl_render::geom::PdfInfo)| (-12_i8..=12).map(|l| pl_render::pool::tiles::tile_grid(&p.0, Some(&p.1), l)).collect::<Vec<Option<(u32, u32)>>>(),
            }
            plan_tiles => pl_render::pool::tiles::plan_tiles {
                // A 2880 × 1920 px screen at zoom 1.5 over a US letter page (612 × 792 pt, 1921 × 2486 units).
                setup: {
                    let b = pl_render::geom::PdfPageBox { crop_w_pt: 612.0, crop_h_pt: 792.0, rotate: 0 };
                    (pl_render::geom::PageGeometry::pdf_backed(0, &b), pl_render::geom::PdfInfo { pages: vec![b] }, pl_render::geom::Rect { x: -900.0, y: 300.0, w: 1920.0, h: 1280.0 }, 1.5_f32)
                },
                run: |i: &(pl_render::geom::PageGeometry, pl_render::geom::PdfInfo, pl_render::geom::Rect, f32)| pl_render::pool::tiles::plan_tiles(&i.0, Some(&i.1), i.2, i.3),
            }
            plan_adjacent => pl_render::pool::tiles::plan_adjacent {
                // The first 1920 × 1280 unit screenful of the next letter page at zoom 1.5.
                setup: {
                    let b = pl_render::geom::PdfPageBox { crop_w_pt: 612.0, crop_h_pt: 792.0, rotate: 0 };
                    (pl_render::geom::PageGeometry::pdf_backed(1, &b), pl_render::geom::PdfInfo { pages: vec![b, b] })
                },
                run: |p: &(pl_render::geom::PageGeometry, pl_render::geom::PdfInfo)| pl_render::pool::tiles::plan_adjacent(&p.0, Some(&p.1), 1920.0, 1280.0, 1.5, true),
            }
            // The cache cases use four 64 KiB tiles (a full tile is 1 MiB; small keeps the case cheap).
            tile_cache_new => pl_render::pool::tiles::TileCache::new {
                setup: pl_render::pool::tiles::CPU_TILE_BUDGET,
                run: |budget: u64| pl_render::pool::tiles::TileCache::new(budget),
            }
            tile_cache_insert => pl_render::pool::tiles::TileCache::insert {
                // Four tiles into an empty cache; the cache is returned so its drop stays outside.
                setup: (
                    pl_render::pool::tiles::TileCache::new(pl_render::pool::tiles::CPU_TILE_BUDGET),
                    (0..4_u16).map(|tx| (pl_render::pool::TileKey { doc: pl_render::geom::DocKey(1), page: 0, level: 0, tx, ty: 0 }, pl_render::pool::tiles::test_buffer(64 << 10))).collect::<Vec<_>>(),
                ),
                run: |i: (pl_render::pool::tiles::TileCache, Vec<(pl_render::pool::TileKey, pl_render::pool::PooledBuffer)>)| {
                    let (cache, tiles) = i;
                    for (key, buf) in tiles { pl_render::pool::tiles::TileCache::insert(&cache, key, buf); }
                    cache
                },
            }
            tile_cache_get => pl_render::pool::tiles::TileCache::get {
                setup: {
                    let cache = pl_render::pool::tiles::TileCache::new(pl_render::pool::tiles::CPU_TILE_BUDGET);
                    (0..4_u16).for_each(|tx| cache.insert(pl_render::pool::TileKey { doc: pl_render::geom::DocKey(1), page: 0, level: 0, tx, ty: 0 }, pl_render::pool::tiles::test_buffer(64 << 10)));
                    cache
                },
                run: |c: &pl_render::pool::tiles::TileCache| pl_render::pool::tiles::TileCache::get(c, &pl_render::pool::TileKey { doc: pl_render::geom::DocKey(1), page: 0, level: 0, tx: 2, ty: 0 }),
            }
            tile_cache_take => pl_render::pool::tiles::TileCache::take {
                // The taken tile is returned, so its buffer is freed outside the measurement.
                setup: {
                    let cache = pl_render::pool::tiles::TileCache::new(pl_render::pool::tiles::CPU_TILE_BUDGET);
                    (0..4_u16).for_each(|tx| cache.insert(pl_render::pool::TileKey { doc: pl_render::geom::DocKey(1), page: 0, level: 0, tx, ty: 0 }, pl_render::pool::tiles::test_buffer(64 << 10)));
                    cache
                },
                run: |c: &pl_render::pool::tiles::TileCache| pl_render::pool::tiles::TileCache::take(c, &pl_render::pool::TileKey { doc: pl_render::geom::DocKey(1), page: 0, level: 0, tx: 2, ty: 0 }),
            }
            tile_cache_evict_doc => pl_render::pool::tiles::TileCache::evict_doc {
                // Four tiles of one document, each also held by the input, so evicting frees nothing
                // inside the measurement.
                setup: {
                    let cache = pl_render::pool::tiles::TileCache::new(pl_render::pool::tiles::CPU_TILE_BUDGET);
                    let keys: Vec<pl_render::pool::TileKey> = (0..4_u16).map(|tx| pl_render::pool::TileKey { doc: pl_render::geom::DocKey(1), page: 0, level: 0, tx, ty: 0 }).collect();
                    keys.iter().for_each(|&k| cache.insert(k, pl_render::pool::tiles::test_buffer(64 << 10)));
                    let held: Vec<std::sync::Arc<pl_render::pool::PooledBuffer>> = keys.iter().filter_map(|k| cache.get(k)).collect();
                    (cache, held)
                },
                run: |c: &(pl_render::pool::tiles::TileCache, Vec<std::sync::Arc<pl_render::pool::PooledBuffer>>)| pl_render::pool::tiles::TileCache::evict_doc(&c.0, pl_render::geom::DocKey(1)),
            }
            tile_cache_set_mode => pl_render::pool::tiles::TileCache::set_mode {
                // Halving with four cached tiles (still held by the input, so nothing is freed).
                setup: {
                    let cache = pl_render::pool::tiles::TileCache::new(pl_render::pool::tiles::CPU_TILE_BUDGET);
                    let keys: Vec<pl_render::pool::TileKey> = (0..4_u16).map(|tx| pl_render::pool::TileKey { doc: pl_render::geom::DocKey(1), page: 0, level: 0, tx, ty: 0 }).collect();
                    keys.iter().for_each(|&k| cache.insert(k, pl_render::pool::tiles::test_buffer(64 << 10)));
                    let held: Vec<std::sync::Arc<pl_render::pool::PooledBuffer>> = keys.iter().filter_map(|k| cache.get(k)).collect();
                    (cache, held)
                },
                run: |c: &(pl_render::pool::tiles::TileCache, Vec<std::sync::Arc<pl_render::pool::PooledBuffer>>)| pl_render::pool::tiles::TileCache::set_mode(&c.0, pl_render::pool::MemoryMode::Hidden),
            }
            tile_cache_weight => pl_render::pool::tiles::TileCache::weight {
                setup: {
                    let cache = pl_render::pool::tiles::TileCache::new(pl_render::pool::tiles::CPU_TILE_BUDGET);
                    (0..4_u16).for_each(|tx| cache.insert(pl_render::pool::TileKey { doc: pl_render::geom::DocKey(1), page: 0, level: 0, tx, ty: 0 }, pl_render::pool::tiles::test_buffer(64 << 10)));
                    cache
                },
                run: |c: &pl_render::pool::tiles::TileCache| pl_render::pool::tiles::TileCache::weight(c),
            }
            tile_cache_budget => pl_render::pool::tiles::TileCache::budget {
                setup: pl_render::pool::tiles::TileCache::new(pl_render::pool::tiles::CPU_TILE_BUDGET),
                run: |c: &pl_render::pool::tiles::TileCache| pl_render::pool::tiles::TileCache::budget(c),
            }
            // --- end c3 ---
            // --- c4: text ---
            // The PageText cases each take page 0 of a one-page placeholder PDF, extracted in setup
            // by a one-worker pool that setup also drops, and borrow it; each run covers the whole
            // page (hit at the first character of the placeholder line).
            page_text_char_count => pl_render::text::PageText::char_count {
                setup: {
                    let dir = tempfile::tempdir().unwrap();
                    let path = dir.path().join("t.pdf");
                    std::fs::write(&path, pl_testkit::pdf::text_pdf(1, 612.0, 792.0, 1)).unwrap();
                    let (tx, rx) = crossbeam_channel::bounded(64);
                    let pool = pl_render::pool::RenderPool::new(1, 64 << 20, tx);
                    pool.open(pl_render::geom::DocKey(1), path, None);
                    pool.request_text(pl_render::geom::DocKey(1), 0, 0);
                    let text = loop {
                        if let pl_render::pool::RenderEvent::Text { text, .. } = rx.recv_timeout(std::time::Duration::from_secs(60)).unwrap() {
                            break text;
                        }
                    };
                    drop(pool);
                    text
                },
                run: |t: &std::sync::Arc<pl_render::text::PageText>| pl_render::text::PageText::char_count(t),
            }
            page_text_hit => pl_render::text::PageText::hit {
                setup: {
                    let dir = tempfile::tempdir().unwrap();
                    let path = dir.path().join("t.pdf");
                    std::fs::write(&path, pl_testkit::pdf::text_pdf(1, 612.0, 792.0, 1)).unwrap();
                    let (tx, rx) = crossbeam_channel::bounded(64);
                    let pool = pl_render::pool::RenderPool::new(1, 64 << 20, tx);
                    pool.open(pl_render::geom::DocKey(1), path, None);
                    pool.request_text(pl_render::geom::DocKey(1), 0, 0);
                    let text = loop {
                        if let pl_render::pool::RenderEvent::Text { text, .. } = rx.recv_timeout(std::time::Duration::from_secs(60)).unwrap() {
                            break text;
                        }
                    };
                    drop(pool);
                    text
                },
                run: |t: &std::sync::Arc<pl_render::text::PageText>| pl_render::text::PageText::hit(t, -731.5, 216.0),
            }
            page_text_selection_quads => pl_render::text::PageText::selection_quads {
                setup: {
                    let dir = tempfile::tempdir().unwrap();
                    let path = dir.path().join("t.pdf");
                    std::fs::write(&path, pl_testkit::pdf::text_pdf(1, 612.0, 792.0, 1)).unwrap();
                    let (tx, rx) = crossbeam_channel::bounded(64);
                    let pool = pl_render::pool::RenderPool::new(1, 64 << 20, tx);
                    pool.open(pl_render::geom::DocKey(1), path, None);
                    pool.request_text(pl_render::geom::DocKey(1), 0, 0);
                    let text = loop {
                        if let pl_render::pool::RenderEvent::Text { text, .. } = rx.recv_timeout(std::time::Duration::from_secs(60)).unwrap() {
                            break text;
                        }
                    };
                    drop(pool);
                    text
                },
                run: |t: &std::sync::Arc<pl_render::text::PageText>| pl_render::text::PageText::selection_quads(t, 0, t.char_count() - 1),
            }
            page_text_copy => pl_render::text::PageText::copy {
                setup: {
                    let dir = tempfile::tempdir().unwrap();
                    let path = dir.path().join("t.pdf");
                    std::fs::write(&path, pl_testkit::pdf::text_pdf(1, 612.0, 792.0, 1)).unwrap();
                    let (tx, rx) = crossbeam_channel::bounded(64);
                    let pool = pl_render::pool::RenderPool::new(1, 64 << 20, tx);
                    pool.open(pl_render::geom::DocKey(1), path, None);
                    pool.request_text(pl_render::geom::DocKey(1), 0, 0);
                    let text = loop {
                        if let pl_render::pool::RenderEvent::Text { text, .. } = rx.recv_timeout(std::time::Duration::from_secs(60)).unwrap() {
                            break text;
                        }
                    };
                    drop(pool);
                    text
                },
                run: |t: &std::sync::Arc<pl_render::text::PageText>| pl_render::text::PageText::copy(t, 0, t.char_count() - 1),
            }
            // Iterating is the work and the sum its result (the input is `Copy`).
            scan_order => pl_render::text::find::scan_order {
                setup: (1200_u32, 2400_u32),
                run: |a: (u32, u32)| pl_render::text::find::scan_order(a.0, a.1).sum::<u32>(),
            }
            // The scene borrows its file, so both are built once in setup, in statics.
            typed_text_hits => pl_render::text::find::typed_text_hits {
                setup: {
                    static F: std::sync::OnceLock<Result<pl_format::rm::file::RmFile, pl_format::ids::FormatError>> = std::sync::OnceLock::new();
                    static S: std::sync::OnceLock<Option<pl_format::rm::scene::SceneView<'static>>> = std::sync::OnceLock::new();
                    S.get_or_init(|| F.get_or_init(|| pl_format::rm::file::RmFile::parse(&pl_format::fixtures::typed_text_page(3))).as_ref().ok().and_then(|f| f.scene().ok()))
                },
                run: |s: &'static Option<pl_format::rm::scene::SceneView<'static>>| s.as_ref().and_then(|s| s.text()).map(|t| pl_render::text::find::typed_text_hits(t, "the", 512)),
            }
            // --- end c4 ---
            // --- c5: pens ---
            pen_registry_builtin => pl_render::pens::PenRegistry::builtin {
                setup: (),
                run: |unit: ()| { let () = unit; pl_render::pens::PenRegistry::builtin() },
            }
            pen_registry_from_toml => pl_render::pens::PenRegistry::from_toml {
                setup: std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/pen-models.toml")).unwrap(),
                run: |s: &String| pl_render::pens::PenRegistry::from_toml(s),
            }
            pen_registry_model => pl_render::pens::PenRegistry::model {
                setup: { static R: std::sync::OnceLock<pl_render::pens::PenRegistry> = std::sync::OnceLock::new(); R.get_or_init(pl_render::pens::PenRegistry::builtin) },
                run: |r: &'static pl_render::pens::PenRegistry| pl_render::pens::PenRegistry::model(r, 15),
            }
            pen_registry_version => pl_render::pens::PenRegistry::version {
                setup: { static R: std::sync::OnceLock<pl_render::pens::PenRegistry> = std::sync::OnceLock::new(); R.get_or_init(pl_render::pens::PenRegistry::builtin) },
                run: |r: &'static pl_render::pens::PenRegistry| pl_render::pens::PenRegistry::version(r),
            }
            color_rgba => pl_render::pens::color_rgba {
                // Codes 0..17 (known and unknown), each without and with the synthetic ARGB.
                setup: (0..17_u32).flat_map(|code| [(code, None), (code, Some(0xFF12_3456))]).collect::<Vec<(u32, Option<u32>)>>(),
                run: |c: &Vec<(u32, Option<u32>)>| c.iter().map(|&(code, argb)| pl_render::pens::color_rgba(code, argb)).fold(0_u32, u32::wrapping_add),
            }
            mesh_builder_new => pl_render::ink::MeshBuilder::new {
                setup: (),
                run: |unit: ()| { let () = unit; pl_render::ink::MeshBuilder::new(0, 0.25, 0) },
            }
            mesh_builder_mesh_count => pl_render::ink::MeshBuilder::mesh_count {
                // A builder holding one ballpoint page (100 strokes of 100 points), built once in a
                // `static` (page, scene and builder): divan would otherwise build a whole page for
                // every iteration of this field read.
                setup: {
                    static F: std::sync::OnceLock<Result<pl_format::rm::file::RmFile, pl_format::ids::FormatError>> = std::sync::OnceLock::new();
                    static S: std::sync::OnceLock<Option<pl_format::rm::scene::SceneView<'static>>> = std::sync::OnceLock::new();
                    static B: std::sync::OnceLock<pl_render::ink::MeshBuilder> = std::sync::OnceLock::new();
                    B.get_or_init(|| {
                        let pens = pl_render::pens::PenRegistry::builtin();
                        let mut b = pl_render::ink::MeshBuilder::new(0, 0.25, 0);
                        let scene = S.get_or_init(|| F.get_or_init(|| pl_format::rm::file::RmFile::parse(&pl_format::fixtures::pen_page(1, 15, 100, 100))).as_ref().ok().and_then(|f| f.scene().ok()));
                        scene.iter().flat_map(|s| s.layers().first()).flat_map(|l| l.items.iter())
                            .filter_map(|item| match item { pl_format::rm::scene::ItemView::Line(line) => Some(line), _ => None })
                            .for_each(|line| pens.model(line.line.tool).into_iter().for_each(|m| pl_render::pens::PenModel::emit(m, line, &mut b)));
                        b
                    })
                },
                run: |b: &'static pl_render::ink::MeshBuilder| pl_render::ink::MeshBuilder::mesh_count(b),
            }
            mesh_builder_finish => pl_render::ink::MeshBuilder::finish {
                // The same page emitted into a fresh builder (not measured); `finish` closes its run.
                setup: {
                    static F: std::sync::OnceLock<Result<pl_format::rm::file::RmFile, pl_format::ids::FormatError>> = std::sync::OnceLock::new();
                    static S: std::sync::OnceLock<Option<pl_format::rm::scene::SceneView<'static>>> = std::sync::OnceLock::new();
                    let pens = pl_render::pens::PenRegistry::builtin();
                    let mut b = pl_render::ink::MeshBuilder::new(0, 0.25, 0);
                    let scene = S.get_or_init(|| F.get_or_init(|| pl_format::rm::file::RmFile::parse(&pl_format::fixtures::pen_page(1, 15, 100, 100))).as_ref().ok().and_then(|f| f.scene().ok()));
                    scene.iter().flat_map(|s| s.layers().first()).flat_map(|l| l.items.iter())
                        .filter_map(|item| match item { pl_format::rm::scene::ItemView::Line(line) => Some(line), _ => None })
                        .for_each(|line| pens.model(line.line.tool).into_iter().for_each(|m| pl_render::pens::PenModel::emit(m, line, &mut b)));
                    b
                },
                run: |b: pl_render::ink::MeshBuilder| pl_render::ink::MeshBuilder::finish(b),
            }
            // --- end c5 ---
            // --- c6: ink ---
            p10_capsule_200x100 => pl_render::ink::tessellate_page {
                // P10 (≤ 3 ms, one core, 1,000 × 100) is asserted in tests/budgets.rs; this one-chunk case is its regression gate
                setup: {
                    static F: std::sync::OnceLock<Result<pl_format::rm::file::RmFile, pl_format::ids::FormatError>> = std::sync::OnceLock::new();
                    static S: std::sync::OnceLock<(Option<pl_format::rm::scene::SceneView<'static>>, pl_render::pens::PenRegistry)> = std::sync::OnceLock::new();
                    S.get_or_init(|| (F.get_or_init(|| pl_format::rm::file::RmFile::parse(&pl_format::fixtures::pen_page(10, 15, 200, 100))).as_ref().ok().and_then(|f| f.scene().ok()), pl_render::pens::PenRegistry::builtin()))
                },
                run: |s: &'static (Option<pl_format::rm::scene::SceneView<'static>>, pl_render::pens::PenRegistry)| s.0.as_ref().map(|scene| pl_render::ink::tessellate_page(scene, &s.1, 0.25, 0)),
            }
            p11_translucent_200x100 => pl_render::ink::tessellate_page {
                // P11: ≤ 20 ms at 1,000 × 100, tests/budgets.rs
                setup: {
                    static F: std::sync::OnceLock<Result<pl_format::rm::file::RmFile, pl_format::ids::FormatError>> = std::sync::OnceLock::new();
                    static S: std::sync::OnceLock<(Option<pl_format::rm::scene::SceneView<'static>>, pl_render::pens::PenRegistry)> = std::sync::OnceLock::new();
                    S.get_or_init(|| (F.get_or_init(|| pl_format::rm::file::RmFile::parse(&pl_format::fixtures::pen_page(11, 18, 200, 100))).as_ref().ok().and_then(|f| f.scene().ok()), pl_render::pens::PenRegistry::builtin()))
                },
                run: |s: &'static (Option<pl_format::rm::scene::SceneView<'static>>, pl_render::pens::PenRegistry)| s.0.as_ref().map(|scene| pl_render::ink::tessellate_page(scene, &s.1, 0.25, 0)),
            }
            p12_dense_20000 => pl_render::ink::tessellate_page {
                // P12: ≤ 8 ms wall, interactive pool (strokes of up to 200 points: 100 lines, one chunk)
                setup: {
                    static F: std::sync::OnceLock<Result<pl_format::rm::file::RmFile, pl_format::ids::FormatError>> = std::sync::OnceLock::new();
                    static S: std::sync::OnceLock<(Option<pl_format::rm::scene::SceneView<'static>>, pl_render::pens::PenRegistry)> = std::sync::OnceLock::new();
                    S.get_or_init(|| (F.get_or_init(|| pl_format::rm::file::RmFile::parse(&pl_format::fixtures::dense_page(12, 20_000))).as_ref().ok().and_then(|f| f.scene().ok()), pl_render::pens::PenRegistry::builtin()))
                },
                run: |s: &'static (Option<pl_format::rm::scene::SceneView<'static>>, pl_render::pens::PenRegistry)| s.0.as_ref().map(|scene| pl_render::ink::tessellate_page(scene, &s.1, 0.25, 0)),
            }
            tessellate_page_cancellable => pl_render::ink::tessellate_page_cancellable {
                // Not stale (counter equal to the epoch): one chunk of 100 ballpoint strokes of 50 points.
                setup: {
                    static F: std::sync::OnceLock<Result<pl_format::rm::file::RmFile, pl_format::ids::FormatError>> = std::sync::OnceLock::new();
                    static S: std::sync::OnceLock<(Option<pl_format::rm::scene::SceneView<'static>>, pl_render::pens::PenRegistry, std::sync::atomic::AtomicU64)> = std::sync::OnceLock::new();
                    S.get_or_init(|| (F.get_or_init(|| pl_format::rm::file::RmFile::parse(&pl_format::fixtures::pen_page(13, 15, 100, 50))).as_ref().ok().and_then(|f| f.scene().ok()), pl_render::pens::PenRegistry::builtin(), std::sync::atomic::AtomicU64::new(0)))
                },
                run: |s: &'static (Option<pl_format::rm::scene::SceneView<'static>>, pl_render::pens::PenRegistry, std::sync::atomic::AtomicU64)| s.0.as_ref().and_then(|scene| pl_render::ink::tessellate_page_cancellable(scene, &s.1, 0.25, 0, &s.2)),
            }
            mesh_cache_new => pl_render::ink::cache::MeshCache::new {
                setup: pl_render::ink::cache::MESH_BUDGET,
                run: |budget: u64| pl_render::ink::cache::MeshCache::new(budget),
            }
            mesh_cache_insert => pl_render::ink::cache::MeshCache::insert {
                // A small page (10 ballpoint strokes of 10 points) into an empty cache; the cache is
                // returned so its drop stays outside the measurement.
                setup: {
                    let pens = pl_render::pens::PenRegistry::builtin();
                    let mut b = pl_render::ink::MeshBuilder::new(0, 0.25, 0);
                    let file = pl_format::rm::file::RmFile::parse(&pl_format::fixtures::pen_page(14, 15, 10, 10)).unwrap();
                    let scene = file.scene().unwrap();
                    scene.layers().iter().flat_map(|l| l.items.iter())
                        .filter_map(|item| match item { pl_format::rm::scene::ItemView::Line(line) => Some(line), _ => None })
                        .for_each(|line| pens.model(line.line.tool).into_iter().for_each(|m| pl_render::pens::PenModel::emit(m, line, &mut b)));
                    let ink = pl_render::ink::PageInk { meshes: b.finish(), highlights: Vec::new(), anchored: Vec::new(), images: Vec::new(), flags: scene.flags(), over_budget: false };
                    (pl_render::ink::cache::MeshCache::new(pl_render::ink::cache::MESH_BUDGET), std::sync::Arc::new(ink))
                },
                run: |i: (pl_render::ink::cache::MeshCache, std::sync::Arc<pl_render::ink::PageInk>)| { let (cache, ink) = i; pl_render::ink::cache::MeshCache::insert(&cache, pl_render::geom::DocKey(1), 0, ink); cache },
            }
            mesh_cache_get => pl_render::ink::cache::MeshCache::get {
                setup: {
                    let cache = pl_render::ink::cache::MeshCache::new(pl_render::ink::cache::MESH_BUDGET);
                    let ink = pl_render::ink::PageInk { meshes: Vec::new(), highlights: Vec::new(), anchored: Vec::new(), images: Vec::new(), flags: Default::default(), over_budget: false };
                    cache.insert(pl_render::geom::DocKey(1), 0, std::sync::Arc::new(ink));
                    cache
                },
                run: |c: &pl_render::ink::cache::MeshCache| pl_render::ink::cache::MeshCache::get(c, pl_render::geom::DocKey(1), 0),
            }
            mesh_cache_set_visible => pl_render::ink::cache::MeshCache::set_visible {
                // Replaces a document's three visible pages with three others.
                setup: {
                    let cache = pl_render::ink::cache::MeshCache::new(pl_render::ink::cache::MESH_BUDGET);
                    cache.set_visible(pl_render::geom::DocKey(1), &[0, 1, 2]);
                    cache
                },
                run: |c: &pl_render::ink::cache::MeshCache| pl_render::ink::cache::MeshCache::set_visible(c, pl_render::geom::DocKey(1), &[3, 4, 5]),
            }
            mesh_cache_evict_doc => pl_render::ink::cache::MeshCache::evict_doc {
                // Eight pages of one document; the shared page is also held by the input, so evicting
                // frees nothing inside the measurement.
                setup: {
                    let cache = pl_render::ink::cache::MeshCache::new(pl_render::ink::cache::MESH_BUDGET);
                    let ink = std::sync::Arc::new(pl_render::ink::PageInk { meshes: Vec::new(), highlights: Vec::new(), anchored: Vec::new(), images: Vec::new(), flags: Default::default(), over_budget: false });
                    (0..8).for_each(|p| cache.insert(pl_render::geom::DocKey(1), p, std::sync::Arc::clone(&ink)));
                    (cache, ink)
                },
                run: |c: &(pl_render::ink::cache::MeshCache, std::sync::Arc<pl_render::ink::PageInk>)| pl_render::ink::cache::MeshCache::evict_doc(&c.0, pl_render::geom::DocKey(1)),
            }
            mesh_cache_set_mode => pl_render::ink::cache::MeshCache::set_mode {
                // Halving with eight cached pages (still held by the input, so nothing is freed).
                setup: {
                    let cache = pl_render::ink::cache::MeshCache::new(pl_render::ink::cache::MESH_BUDGET);
                    let ink = std::sync::Arc::new(pl_render::ink::PageInk { meshes: Vec::new(), highlights: Vec::new(), anchored: Vec::new(), images: Vec::new(), flags: Default::default(), over_budget: false });
                    (0..8).for_each(|p| cache.insert(pl_render::geom::DocKey(1), p, std::sync::Arc::clone(&ink)));
                    (cache, ink)
                },
                run: |c: &(pl_render::ink::cache::MeshCache, std::sync::Arc<pl_render::ink::PageInk>)| pl_render::ink::cache::MeshCache::set_mode(&c.0, pl_render::pool::MemoryMode::Hidden),
            }
            mesh_cache_weight => pl_render::ink::cache::MeshCache::weight {
                setup: {
                    let cache = pl_render::ink::cache::MeshCache::new(pl_render::ink::cache::MESH_BUDGET);
                    let ink = pl_render::ink::PageInk { meshes: Vec::new(), highlights: Vec::new(), anchored: Vec::new(), images: Vec::new(), flags: Default::default(), over_budget: false };
                    cache.insert(pl_render::geom::DocKey(1), 0, std::sync::Arc::new(ink));
                    cache
                },
                run: |c: &pl_render::ink::cache::MeshCache| pl_render::ink::cache::MeshCache::weight(c),
            }
            weight_of => pl_render::ink::cache::weight_of {
                // The ink of a small page (10 ballpoint strokes of 10 points).
                setup: {
                    let pens = pl_render::pens::PenRegistry::builtin();
                    let mut b = pl_render::ink::MeshBuilder::new(0, 0.25, 0);
                    let file = pl_format::rm::file::RmFile::parse(&pl_format::fixtures::pen_page(14, 15, 10, 10)).unwrap();
                    let scene = file.scene().unwrap();
                    scene.layers().iter().flat_map(|l| l.items.iter())
                        .filter_map(|item| match item { pl_format::rm::scene::ItemView::Line(line) => Some(line), _ => None })
                        .for_each(|line| pens.model(line.line.tool).into_iter().for_each(|m| pl_render::pens::PenModel::emit(m, line, &mut b)));
                    pl_render::ink::PageInk { meshes: b.finish(), highlights: Vec::new(), anchored: Vec::new(), images: Vec::new(), flags: scene.flags(), over_budget: false }
                },
                run: |ink: &pl_render::ink::PageInk| pl_render::ink::cache::weight_of(ink),
            }
            // --- end c6 ---
            // --- c7: geometry ---
            // A 2,400-page PDF document (pages 0, 1199 and 2399 annotated) with one Info box per
            // page, built once in `static`s because the `FileRef`s borrow their names; `run` only
            // describes it and returns the descriptors.
            describe_pages_2400 => pl_render::geom::describe_pages {
                setup: {
                    static N: std::sync::OnceLock<Vec<(String, pl_format::ids::Hash)>> = std::sync::OnceLock::new();
                    static S: std::sync::OnceLock<(pl_format::json::Content, Vec<pl_render::geom::FileRef<'static>>, pl_render::geom::PdfInfo)> = std::sync::OnceLock::new();
                    S.get_or_init(|| {
                        let doc = pl_format::fixtures::pdf_shell(6, b"%PDF placeholder".to_vec(), 2400, &[0, 1199, 2399]);
                        let names = N.get_or_init(|| doc.files.iter().map(|(n, b)| (n.clone(), pl_format::ids::Hash::of(b))).collect());
                        let content = pl_format::json::Content::parse(&doc.files.iter().find(|(n, _)| n.ends_with(".content")).unwrap().1).unwrap();
                        let files = names.iter().map(|(n, h)| pl_render::geom::FileRef { name: n, hash: *h }).collect();
                        let rotations = [0_u16, 90, 180, 270];
                        let pages = (0..2400).map(|i| pl_render::geom::PdfPageBox { crop_w_pt: 540.0, crop_h_pt: 696.0, rotate: rotations[i % 4] }).collect();
                        (content, files, pl_render::geom::PdfInfo { pages })
                    })
                },
                run: |s: &'static (pl_format::json::Content, Vec<pl_render::geom::FileRef<'static>>, pl_render::geom::PdfInfo)| pl_render::geom::describe_pages(pl_render::geom::DocKey(1), &s.0, &s.1, Some(&s.2)),
            }
            page_geometry_note => pl_render::geom::PageGeometry::note {
                setup: (),
                run: |unit: ()| { let () = unit; pl_render::geom::PageGeometry::note(pl_render::geom::NOTE_W, pl_render::geom::NOTE_H) },
            }
            page_geometry_pdf_backed => pl_render::geom::PageGeometry::pdf_backed {
                setup: pl_render::geom::PdfPageBox { crop_w_pt: 540.0, crop_h_pt: 696.0, rotate: 90 },
                run: |b: &pl_render::geom::PdfPageBox| pl_render::geom::PageGeometry::pdf_backed(3, b),
            }
            page_geometry_epub_pending => pl_render::geom::PageGeometry::epub_pending {
                setup: (),
                run: |unit: ()| { let () = unit; pl_render::geom::PageGeometry::epub_pending() },
            }
            page_geometry_units_to_pt => pl_render::geom::PageGeometry::units_to_pt {
                setup: pl_render::geom::PageGeometry::pdf_backed(3, &pl_render::geom::PdfPageBox { crop_w_pt: 540.0, crop_h_pt: 696.0, rotate: 90 }),
                run: |g: &pl_render::geom::PageGeometry| pl_render::geom::PageGeometry::units_to_pt(g, 500.5, 1800.25),
            }
            page_geometry_pt_to_units => pl_render::geom::PageGeometry::pt_to_units {
                setup: pl_render::geom::PageGeometry::pdf_backed(3, &pl_render::geom::PdfPageBox { crop_w_pt: 540.0, crop_h_pt: 696.0, rotate: 90 }),
                run: |g: &pl_render::geom::PageGeometry| pl_render::geom::PageGeometry::pt_to_units(g, 306.5, 400.25),
            }
            page_geometry_page_rect => pl_render::geom::PageGeometry::page_rect {
                setup: pl_render::geom::PageGeometry::note(pl_render::geom::NOTE_W, pl_render::geom::NOTE_H),
                run: |g: &pl_render::geom::PageGeometry| pl_render::geom::PageGeometry::page_rect(g),
            }
            page_geometry_extend_content => pl_render::geom::PageGeometry::extend_content {
                // Ink below and left of the page: two edges move.
                setup: pl_render::geom::PageGeometry::note(pl_render::geom::NOTE_W, pl_render::geom::NOTE_H),
                run: |g: &mut pl_render::geom::PageGeometry| pl_render::geom::PageGeometry::extend_content(g, pl_render::geom::Rect { x: -900.0, y: 1800.0, w: 100.0, h: 900.0 }),
            }
            page_geometry_raster_px => pl_render::geom::PageGeometry::raster_px {
                setup: pl_render::geom::PageGeometry::pdf_backed(3, &pl_render::geom::PdfPageBox { crop_w_pt: 540.0, crop_h_pt: 696.0, rotate: 90 }),
                run: |g: &pl_render::geom::PageGeometry| pl_render::geom::PageGeometry::raster_px(g, 4),
            }
            // --- end c7 ---
            // --- c8: templates ---
            // "P Dots S" at the note size: the largest built-in drawing (1,376 dots).
            builtin_template => pl_render::template_draw::builtin_template {
                setup: (),
                run: |unit: ()| { let () = unit; pl_render::template_draw::builtin_template("P Dots S", 1404.0, 1872.0) },
            }
            // The densest fixed form (G50) at the note size: "P Dots S bottom", 1,056 dots.
            builtin_template_dots_s_bottom => pl_render::template_draw::builtin_template {
                setup: (),
                run: |unit: ()| { let () = unit; pl_render::template_draw::builtin_template("P Dots S bottom", 1404.0, 1872.0) },
            }
            // The fixed form with boxes (G50) at the note size: "P Checklist", 21 rules and 21 boxes.
            builtin_template_checklist => pl_render::template_draw::builtin_template {
                setup: (),
                run: |unit: ()| { let () = unit; pl_render::template_draw::builtin_template("P Checklist", 1404.0, 1872.0) },
            }
            template_names => pl_render::template_draw::template_names {
                setup: (),
                run: |unit: ()| { let () = unit; pl_render::template_draw::template_names() },
            }
            // An invented Methods template (one rule repeated down the page, 30 rows at the note
            // size), parsed in setup and borrowed.
            methods_prims => pl_render::template_draw::methods_prims {
                setup: pl_format::template::Template::parse(br#"{"name":"Paperline test rules","author":"Paperline tests","templateVersion":"1.0.0","formatVersion":1,
                    "categories":[],"labels":[],"orientation":"portrait","constants":[{"step":64}],
                    "items":[{"type":"group","boundingBox":{"x":0,"y":0,"width":"templateWidth","height":"step"},"repeat":{"rows":"down"},
                    "children":[{"type":"path","data":["M",0,0,"L","templateWidth",0],"strokeWidth":2}]}]}"#).unwrap(),
                run: |t: &pl_format::template::Template| pl_render::template_draw::methods_prims(t, 1404.0, 1872.0),
            }
            // --- end c8 ---
            // --- c9: thumbnails ---
            // Each case's temp dir travels in its borrowed input, so its deletion is not measured;
            // pages, pens and fonts are built in setup and borrowed; results are returned. Keys are
            // the pages' own `thumb_content_hash`, so `make` writes them to disk.
            thumbnailer_new => pl_render::thumbs::Thumbnailer::new {
                // An absolute path in a temp dir that is never created: `new` does no I/O on the
                // calling thread; its startup pass runs on a thread of its own (not measured) and
                // finds no directory. The temp dir is returned with the thumbnailer.
                setup: {
                    let dir = tempfile::tempdir().unwrap();
                    let path = dir.path().join("thumbs");
                    (dir, path)
                },
                run: |s: (tempfile::TempDir, std::path::PathBuf)| {
                    let (dir, path) = s;
                    (dir, pl_render::thumbs::Thumbnailer::new(path, pl_render::thumbs::THUMB_BUDGET))
                },
            }
            // Setup makes one 240 px thumbnail of a 200-point dense note page; `run` finds it in
            // memory.
            thumbnailer_get_memory_hit => pl_render::thumbs::Thumbnailer::get {
                setup: {
                    let dir = tempfile::tempdir().unwrap();
                    let t = pl_render::thumbs::Thumbnailer::new(dir.path().to_owned(), pl_render::thumbs::THUMB_BUDGET);
                    let pens = pl_render::pens::PenRegistry::builtin();
                    let rm = Some(pl_format::fixtures::dense_page(1, 200));
                    let page = pl_render::export::ExportPage {
                        desc: pl_render::geom::PageDescriptor { doc: pl_render::geom::DocKey(1), page: pl_format::ids::PageId(uuid::Uuid::from_u128(1)), number: 1, geometry: pl_render::geom::PageGeometry::note(pl_render::geom::NOTE_W, pl_render::geom::NOTE_H), rm: rm.as_ref().map(|b: &Vec<u8>| pl_format::ids::Hash::of(b)), template: None, background: pl_render::geom::Background::None },
                        rm_bytes: rm.map(std::sync::Arc::from), template: None, text: Vec::new(), hide_template: false, anchors: Vec::new(), images: Vec::new(),
                    };
                    let key = pl_render::thumbs::ThumbKey { doc: pl_format::ids::DocId(uuid::Uuid::from_u128(1)), page: pl_format::ids::PageId(uuid::Uuid::from_u128(1)), content_hash: pl_render::thumbs::thumb_content_hash(&page.desc, &[], false, pens.version()), width_px: 240 };
                    t.make(key, &page, &pens, &pl_render::vector::FontSet::default(), None).unwrap();
                    (dir, t, key)
                },
                run: |s: &(tempfile::TempDir, pl_render::thumbs::Thumbnailer, pl_render::thumbs::ThumbKey)| pl_render::thumbs::Thumbnailer::get(&s.1, &s.2),
            }
            // The same thumbnail made by one instance; `run` asks a fresh instance on the same
            // directory, which reads, checks and decodes the PNG (and keeps it in memory).
            thumbnailer_get_disk_hit => pl_render::thumbs::Thumbnailer::get {
                setup: {
                    let dir = tempfile::tempdir().unwrap();
                    let pens = pl_render::pens::PenRegistry::builtin();
                    let rm = Some(pl_format::fixtures::dense_page(1, 200));
                    let page = pl_render::export::ExportPage {
                        desc: pl_render::geom::PageDescriptor { doc: pl_render::geom::DocKey(1), page: pl_format::ids::PageId(uuid::Uuid::from_u128(1)), number: 1, geometry: pl_render::geom::PageGeometry::note(pl_render::geom::NOTE_W, pl_render::geom::NOTE_H), rm: rm.as_ref().map(|b: &Vec<u8>| pl_format::ids::Hash::of(b)), template: None, background: pl_render::geom::Background::None },
                        rm_bytes: rm.map(std::sync::Arc::from), template: None, text: Vec::new(), hide_template: false, anchors: Vec::new(), images: Vec::new(),
                    };
                    let key = pl_render::thumbs::ThumbKey { doc: pl_format::ids::DocId(uuid::Uuid::from_u128(1)), page: pl_format::ids::PageId(uuid::Uuid::from_u128(1)), content_hash: pl_render::thumbs::thumb_content_hash(&page.desc, &[], false, pens.version()), width_px: 240 };
                    pl_render::thumbs::Thumbnailer::new(dir.path().to_owned(), pl_render::thumbs::THUMB_BUDGET).make(key, &page, &pens, &pl_render::vector::FontSet::default(), None).unwrap();
                    let fresh = pl_render::thumbs::Thumbnailer::new(dir.path().to_owned(), pl_render::thumbs::THUMB_BUDGET);
                    (dir, fresh, key)
                },
                run: |s: &(tempfile::TempDir, pl_render::thumbs::Thumbnailer, pl_render::thumbs::ThumbKey)| pl_render::thumbs::Thumbnailer::get(&s.1, &s.2),
            }
            // A 2,000-point dense note page at 240 px (the render_page_cpu_dense page): rendered,
            // checked against its key, encoded as PNG, written as .part and renamed, counted against
            // the disk budget and kept in memory.
            thumbnailer_make => pl_render::thumbs::Thumbnailer::make {
                setup: {
                    let dir = tempfile::tempdir().unwrap();
                    let t = pl_render::thumbs::Thumbnailer::new(dir.path().to_owned(), pl_render::thumbs::THUMB_BUDGET);
                    let pens = pl_render::pens::PenRegistry::builtin();
                    let rm = Some(pl_format::fixtures::dense_page(1, 2000));
                    let page = pl_render::export::ExportPage {
                        desc: pl_render::geom::PageDescriptor { doc: pl_render::geom::DocKey(1), page: pl_format::ids::PageId(uuid::Uuid::from_u128(1)), number: 1, geometry: pl_render::geom::PageGeometry::note(pl_render::geom::NOTE_W, pl_render::geom::NOTE_H), rm: rm.as_ref().map(|b: &Vec<u8>| pl_format::ids::Hash::of(b)), template: None, background: pl_render::geom::Background::None },
                        rm_bytes: rm.map(std::sync::Arc::from), template: None, text: Vec::new(), hide_template: false, anchors: Vec::new(), images: Vec::new(),
                    };
                    let key = pl_render::thumbs::ThumbKey { doc: pl_format::ids::DocId(uuid::Uuid::from_u128(1)), page: pl_format::ids::PageId(uuid::Uuid::from_u128(1)), content_hash: pl_render::thumbs::thumb_content_hash(&page.desc, &[], false, pens.version()), width_px: 240 };
                    (dir, t, key, page, pens, pl_render::vector::FontSet::default())
                },
                run: |s: &(tempfile::TempDir, pl_render::thumbs::Thumbnailer, pl_render::thumbs::ThumbKey, pl_render::export::ExportPage, pl_render::pens::PenRegistry, pl_render::vector::FontSet)| pl_render::thumbs::Thumbnailer::make(&s.1, s.2, &s.3, &s.4, &s.5, None),
            }
            // Halving with four blank 240 px thumbnails (about 1.23 MB) cached under a budget of
            // 1,300,000 B, so two are evicted; the input still holds them, so nothing is freed.
            thumbnailer_set_mode => pl_render::thumbs::Thumbnailer::set_mode {
                setup: {
                    let dir = tempfile::tempdir().unwrap();
                    let t = pl_render::thumbs::Thumbnailer::new(dir.path().to_owned(), 1_300_000);
                    let pens = pl_render::pens::PenRegistry::builtin();
                    let rm: Option<Vec<u8>> = None;
                    let page = pl_render::export::ExportPage {
                        desc: pl_render::geom::PageDescriptor { doc: pl_render::geom::DocKey(1), page: pl_format::ids::PageId(uuid::Uuid::from_u128(1)), number: 1, geometry: pl_render::geom::PageGeometry::note(pl_render::geom::NOTE_W, pl_render::geom::NOTE_H), rm: rm.as_ref().map(|b: &Vec<u8>| pl_format::ids::Hash::of(b)), template: None, background: pl_render::geom::Background::None },
                        rm_bytes: rm.map(std::sync::Arc::from), template: None, text: Vec::new(), hide_template: false, anchors: Vec::new(), images: Vec::new(),
                    };
                    let fonts = pl_render::vector::FontSet::default();
                    let held: Vec<std::sync::Arc<pl_render::export::RgbaImage>> = (0..4_u128).map(|i| {
                        let key = pl_render::thumbs::ThumbKey { doc: pl_format::ids::DocId(uuid::Uuid::from_u128(1)), page: pl_format::ids::PageId(uuid::Uuid::from_u128(i)), content_hash: pl_render::thumbs::thumb_content_hash(&page.desc, &[], false, pens.version()), width_px: 240 };
                        t.make(key, &page, &pens, &fonts, None).unwrap()
                    }).collect();
                    (dir, t, held)
                },
                run: |s: &(tempfile::TempDir, pl_render::thumbs::Thumbnailer, Vec<std::sync::Arc<pl_render::export::RgbaImage>>)| pl_render::thumbs::Thumbnailer::set_mode(&s.1, pl_render::pool::MemoryMode::Hidden),
            }
            thumb_content_hash => pl_render::thumbs::thumb_content_hash {
                // A built-in template page with a .rm and one image asset, as the library hashes one.
                setup: (
                    pl_render::geom::PageDescriptor { doc: pl_render::geom::DocKey(1), page: pl_format::ids::PageId(uuid::Uuid::from_u128(1)), number: 1, geometry: pl_render::geom::PageGeometry::note(pl_render::geom::NOTE_W, pl_render::geom::NOTE_H), rm: Some(pl_format::ids::Hash::of(b"rm")), template: Some("P Lines medium".to_owned()), background: pl_render::geom::Background::Template(pl_render::geom::TemplateRef::Builtin("P Lines medium".to_owned())) },
                    vec![([7_u8; 16], pl_format::ids::Hash::of(b"png"))],
                ),
                run: |s: &(pl_render::geom::PageDescriptor, Vec<([u8; 16], pl_format::ids::Hash)>)| pl_render::thumbs::thumb_content_hash(&s.0, &s.1, false, 1),
            }
            // --- end c9 ---
            // --- c10: export ---
            // A 2,000-point dense note page at 240 px: the thumbnail case. The page, pens and
            // fonts are built in setup and borrowed; the image is returned.
            render_page_cpu_dense => pl_render::export::render_page_cpu {
                setup: (
                    pl_render::export::ExportPage {
                        desc: pl_render::geom::PageDescriptor { doc: pl_render::geom::DocKey(1), page: pl_format::ids::PageId(uuid::Uuid::nil()), number: 1, geometry: pl_render::geom::PageGeometry::note(pl_render::geom::NOTE_W, pl_render::geom::NOTE_H), rm: None, template: None, background: pl_render::geom::Background::None },
                        rm_bytes: Some(std::sync::Arc::from(pl_format::fixtures::dense_page(1, 2000))),
                        template: None, text: Vec::new(), hide_template: false, anchors: Vec::new(), images: Vec::new(),
                    },
                    pl_render::pens::PenRegistry::builtin(),
                    pl_render::vector::FontSet::default(),
                ),
                run: |s: &(pl_render::export::ExportPage, pl_render::pens::PenRegistry, pl_render::vector::FontSet)| pl_render::export::render_page_cpu(&s.0, &s.1, &s.2, None, 240),
            }
            // Page 0 of a two-page text PDF written to a temp dir in setup, at 240 px. Setup renders
            // it once, so the document is already open in this thread's cache (as on every page of
            // a thumbnail run after the first) and `run` parses nothing.
            render_page_cpu_pdf => pl_render::export::render_page_cpu {
                setup: {
                    let dir = tempfile::tempdir().unwrap();
                    let path = dir.path().join("a.pdf");
                    std::fs::write(&path, pl_testkit::pdf::text_pdf(2, 612.0, 792.0, 1)).unwrap();
                    let page = pl_render::export::ExportPage {
                        desc: pl_render::geom::PageDescriptor { doc: pl_render::geom::DocKey(1), page: pl_format::ids::PageId(uuid::Uuid::nil()), number: 1, geometry: pl_render::geom::PageGeometry::pdf_backed(0, &pl_render::geom::PdfPageBox { crop_w_pt: 612.0, crop_h_pt: 792.0, rotate: 0 }), rm: None, template: None, background: pl_render::geom::Background::Pdf { source: pl_format::ids::Hash::EMPTY_SHA256, page: 0 } },
                        rm_bytes: None, template: None, text: Vec::new(), hide_template: false, anchors: Vec::new(), images: Vec::new(),
                    };
                    let (pens, fonts) = (pl_render::pens::PenRegistry::builtin(), pl_render::vector::FontSet::default());
                    pl_render::export::render_page_cpu(&page, &pens, &fonts, Some(&path), 240).unwrap();
                    (dir, path, page, pens, fonts)
                },
                run: |s: &(tempfile::TempDir, std::path::PathBuf, pl_render::export::ExportPage, pl_render::pens::PenRegistry, pl_render::vector::FontSet)| pl_render::export::render_page_cpu(&s.2, &s.3, &s.4, Some(&s.1), 240),
            }
            // One note page (20 ballpoint strokes of 50 points) exported at 72 dpi into a temp dir
            // that travels in the borrowed input, so its deletion is not measured; the paths are
            // returned.
            export_png => pl_render::export::export {
                setup: {
                    let dir = tempfile::tempdir().unwrap();
                    let page = pl_render::export::ExportPage {
                        desc: pl_render::geom::PageDescriptor { doc: pl_render::geom::DocKey(1), page: pl_format::ids::PageId(uuid::Uuid::nil()), number: 1, geometry: pl_render::geom::PageGeometry::note(pl_render::geom::NOTE_W, pl_render::geom::NOTE_H), rm: None, template: None, background: pl_render::geom::Background::None },
                        rm_bytes: Some(std::sync::Arc::from(pl_format::fixtures::pen_page(10, 15, 20, 50))),
                        template: None, text: Vec::new(), hide_template: false, anchors: Vec::new(), images: Vec::new(),
                    };
                    let job = pl_render::export::ExportJob { source_pdf: None, password: None, keep_password: false, pages: vec![page], fonts: pl_render::vector::FontSet::default(), format: pl_render::export::ExportFormat::Png { dpi: 72 }, dest: dir.path().join("notes.png"), replace: None };
                    (dir, job, pl_render::pens::PenRegistry::builtin(), std::sync::atomic::AtomicBool::new(false))
                },
                run: |s: &(tempfile::TempDir, pl_render::export::ExportJob, pl_render::pens::PenRegistry, std::sync::atomic::AtomicBool)| pl_render::export::export(&s.1, &s.2, &|_, _| {}, &s.3),
            }
            // The same page as SVG.
            export_svg => pl_render::export::export {
                setup: {
                    let dir = tempfile::tempdir().unwrap();
                    let page = pl_render::export::ExportPage {
                        desc: pl_render::geom::PageDescriptor { doc: pl_render::geom::DocKey(1), page: pl_format::ids::PageId(uuid::Uuid::nil()), number: 1, geometry: pl_render::geom::PageGeometry::note(pl_render::geom::NOTE_W, pl_render::geom::NOTE_H), rm: None, template: None, background: pl_render::geom::Background::None },
                        rm_bytes: Some(std::sync::Arc::from(pl_format::fixtures::pen_page(10, 15, 20, 50))),
                        template: None, text: Vec::new(), hide_template: false, anchors: Vec::new(), images: Vec::new(),
                    };
                    let job = pl_render::export::ExportJob { source_pdf: None, password: None, keep_password: false, pages: vec![page], fonts: pl_render::vector::FontSet::default(), format: pl_render::export::ExportFormat::Svg, dest: dir.path().join("notes.svg"), replace: None };
                    (dir, job, pl_render::pens::PenRegistry::builtin(), std::sync::atomic::AtomicBool::new(false))
                },
                run: |s: &(tempfile::TempDir, pl_render::export::ExportJob, pl_render::pens::PenRegistry, std::sync::atomic::AtomicBool)| pl_render::export::export(&s.1, &s.2, &|_, _| {}, &s.3),
            }
            // A 1,000-point dense note page (ballpoint-heavy, as real notebooks are) exported as one
            // PDF into a temp dir that travels in the borrowed input; the file is returned. Not the
            // pen matrix the plan names: at 9,072 points it measured 1.0 G instructions (most of it
            // deflate in MuPDF's writer), five times the per-case budget; tests/export.rs covers
            // every pen.
            export_pdf_note => pl_render::export::export {
                setup: {
                    let dir = tempfile::tempdir().unwrap();
                    let page = pl_render::export::ExportPage {
                        desc: pl_render::geom::PageDescriptor { doc: pl_render::geom::DocKey(1), page: pl_format::ids::PageId(uuid::Uuid::nil()), number: 1, geometry: pl_render::geom::PageGeometry::note(pl_render::geom::NOTE_W, pl_render::geom::NOTE_H), rm: None, template: None, background: pl_render::geom::Background::None },
                        rm_bytes: Some(std::sync::Arc::from(pl_format::fixtures::dense_page(1, 1000))),
                        template: None, text: Vec::new(), hide_template: false, anchors: Vec::new(), images: Vec::new(),
                    };
                    // A file the user agreed to replace.
                    let dest = dir.path().join("notes.pdf");
                    std::fs::write(&dest, b"synthetic").unwrap();
                    let replace = pl_render::export::FileIdentity::of(&dest);
                    let job = pl_render::export::ExportJob { source_pdf: None, password: None, keep_password: false, pages: vec![page], fonts: pl_render::vector::FontSet::default(), format: pl_render::export::ExportFormat::Pdf, dest, replace };
                    (dir, job, pl_render::pens::PenRegistry::builtin(), std::sync::atomic::AtomicBool::new(false))
                },
                run: |s: &(tempfile::TempDir, pl_render::export::ExportJob, pl_render::pens::PenRegistry, std::sync::atomic::AtomicBool)| pl_render::export::export(&s.1, &s.2, &|_, _| {}, &s.3),
            }
            // Page 0 of a two-page text PDF, written to the temp dir in setup, grafted with one
            // typed-text line on it. Setup exports once, so the source is already open in this
            // thread's cache (as for every export after the first) and `run` parses nothing new.
            export_pdf_grafted => pl_render::export::export {
                setup: {
                    let dir = tempfile::tempdir().unwrap();
                    let src = dir.path().join("a.pdf");
                    std::fs::write(&src, pl_testkit::pdf::text_pdf(2, 612.0, 792.0, 1)).unwrap();
                    let page = pl_render::export::ExportPage {
                        desc: pl_render::geom::PageDescriptor { doc: pl_render::geom::DocKey(1), page: pl_format::ids::PageId(uuid::Uuid::nil()), number: 1, geometry: pl_render::geom::PageGeometry::pdf_backed(0, &pl_render::geom::PdfPageBox { crop_w_pt: 612.0, crop_h_pt: 792.0, rotate: 0 }), rm: None, template: None, background: pl_render::geom::Background::Pdf { source: pl_format::ids::Hash::EMPTY_SHA256, page: 0 } },
                        rm_bytes: None, template: None,
                        text: vec![pl_render::vector::TextLine { x: -400.0, baseline_y: 1200.0, size_px: 48.0, font: pl_render::vector::FontFace::PlexRegular, text: "Synthetic typed line".to_owned(), strike: false }],
                        hide_template: false, anchors: Vec::new(), images: Vec::new(),
                    };
                    let mut job = pl_render::export::ExportJob { source_pdf: Some(src), password: None, keep_password: false, pages: vec![page], fonts: pl_render::vector::FontSet::default(), format: pl_render::export::ExportFormat::Pdf, dest: dir.path().join("out.pdf"), replace: None };
                    let (pens, cancel) = (pl_render::pens::PenRegistry::builtin(), std::sync::atomic::AtomicBool::new(false));
                    pl_render::export::export(&job, &pens, &|_, _| {}, &cancel).unwrap();
                    // The measured export replaces that one.
                    job.replace = pl_render::export::FileIdentity::of(&job.dest);
                    (dir, job, pens, cancel)
                },
                run: |s: &(tempfile::TempDir, pl_render::export::ExportJob, pl_render::pens::PenRegistry, std::sync::atomic::AtomicBool)| pl_render::export::export(&s.1, &s.2, &|_, _| {}, &s.3),
            }
            // A two-page notebook's files written to a temp dir in setup, bundled into a .rmdoc
            // beside them; the paths are borrowed.
            export_rmdoc => pl_render::export::export_rmdoc {
                setup: {
                    let dir = tempfile::tempdir().unwrap();
                    let doc = pl_format::fixtures::notebook(7, 2, &pl_format::fixtures::PageSpec { strokes: 3, points_per_stroke: 5, layers: 1, text: false, template: "Blank" });
                    let files: Vec<(String, std::path::PathBuf)> = doc.files.iter().enumerate().map(|(i, (name, bytes))| {
                        let p = dir.path().join(format!("blob{i}"));
                        std::fs::write(&p, bytes).unwrap();
                        (name.clone(), p)
                    }).collect();
                    let dest = dir.path().join("Notebook.rmdoc");
                    std::fs::write(&dest, b"synthetic").unwrap();
                    let replace = pl_render::export::FileIdentity::of(&dest);
                    (dir, files, dest, replace)
                },
                run: |s: &(tempfile::TempDir, Vec<(String, std::path::PathBuf)>, std::path::PathBuf, Option<pl_render::export::FileIdentity>)| pl_render::export::export_rmdoc(&s.1, &s.2, s.3),
            }
            // Nothing is being written (the usual quit): the list is locked, closed and opened again, so
            // the other export cases of this process still run.
            export_abandon => pl_render::export::abandon {
                setup: (),
                run: |unit: ()| { let () = unit; pl_render::export::abandon(); pl_render::export::resume() },
            }
            export_resume => pl_render::export::resume {
                setup: (),
                run: |unit: ()| { let () = unit; pl_render::export::resume() },
            }
            // The identity of one existing file (two stat calls).
            export_file_identity_of => pl_render::export::FileIdentity::of {
                setup: { let dir = tempfile::tempdir().unwrap(); let path = dir.path().join("notes.pdf"); std::fs::write(&path, b"synthetic").unwrap(); (dir, path) },
                run: |s: &(tempfile::TempDir, std::path::PathBuf)| pl_render::export::FileIdentity::of(&s.1),
            }
            // --- end c10 ---
            // --- c11: goldens and calibration ---
            // Two 256 × 256 synthetic grey images (a checker pattern, and the same with light
            // noise) built in setup and borrowed: one windowed SSIM over 246 × 246 positions.
            ssim => pl_render::golden::ssim {
                setup: {
                    let img = |noise: u32| pl_render::export::RgbaImage {
                        width: 256,
                        height: 256,
                        data: (0..256 * 256_u32).flat_map(|i| {
                            let (x, y) = (i % 256, i / 256);
                            let v = (((x / 8 + y / 8) % 2) * 200 + (x * 7 + y * 3) % 40 + (x * 31 + y * 17) % (noise + 1)) as u8;
                            [v, v, v, 255]
                        }).collect(),
                        approximated: false,
                    };
                    (img(0), img(6))
                },
                run: |p: &(pl_render::export::RgbaImage, pl_render::export::RgbaImage)| pl_render::golden::ssim(&p.0, &p.1),
            }
            // Task C11b: the calibration harness. `fit_pen` has no case (bench-exempt.toml: its
            // grid search alone renders a full page 81 times).
            calib_guide_layout => pl_render::golden::calib::guide_layout {
                setup: (),
                run: |unit: ()| { let () = unit; pl_render::golden::calib::guide_layout() },
            }
            calib_guide_pages => pl_render::golden::calib::guide_pages {
                // Ten note pages: one grey rectangle and three label lines per box, plus a title.
                setup: (),
                run: |unit: ()| { let () = unit; pl_render::golden::calib::guide_pages() },
            }
            calib_crops => pl_render::golden::calib::crops {
                // The pen matrix (9 pens × 14 colours × 3 presets, 24 points each), grouped
                // without a guide into one crop per tool and width.
                setup: pl_format::fixtures::pen_matrix_page(1),
                run: |rm: &Vec<u8>| pl_render::golden::calib::crops(rm, None),
            }
            calib_crop_image => pl_render::golden::calib::crop_image {
                // A white 1404 × 1872 page raster built in setup and borrowed; one 200 × 200 crop.
                setup: pl_render::export::RgbaImage { width: 1404, height: 1872, data: vec![255; 1404 * 1872 * 4], approximated: false },
                run: |img: &pl_render::export::RgbaImage| pl_render::golden::calib::crop_image(img, pl_render::geom::Rect { x: -100.0, y: 800.0, w: 200.0, h: 200.0 }, 1404.0),
            }
            calib_scrub_rm => pl_render::golden::calib::scrub_rm {
                // The pen matrix page: checked, its author table re-encoded, re-parsed.
                setup: pl_format::fixtures::pen_matrix_page(1),
                run: |rm: &Vec<u8>| pl_render::golden::calib::scrub_rm(rm),
            }
            calib_note_page => pl_render::golden::calib::note_page {
                setup: pl_format::fixtures::pen_matrix_page(1),
                run: |rm: &Vec<u8>| pl_render::golden::calib::note_page(rm),
            }
            calib_fit_order => pl_render::golden::calib::fit_order {
                // The bundled pen file and the pen matrix page (nine pens): the tools to fit, one
                // per pen, erasers last. Devices are not read: an empty raster stands in.
                setup: (
                    std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/pen-models.toml")).unwrap(),
                    vec![pl_render::golden::calib::CalibPage { rm: pl_format::fixtures::pen_matrix_page(1), device: pl_render::export::RgbaImage { width: 0, height: 0, data: Vec::new(), approximated: false } }],
                ),
                run: |p: &(String, Vec<pl_render::golden::calib::CalibPage>)| pl_render::golden::calib::fit_order(&p.0, &p.1),
            }
            // --- end c11 ---
            // --- c12: spike 2 ---
            // --- end c12 ---
            // --- c13: profiling ---
            // --- end c13 ---
            // --- e11: canvas image decode ---
            decode_asset_png => pl_render::export::asset::decode_asset {
                // A 256 x 256 RGB PNG: the size of a small photo placed on a page.
                setup: { let mut out = Vec::new(); { let mut e = png::Encoder::new(&mut out, 256, 256); e.set_color(png::ColorType::Rgb); e.set_depth(png::BitDepth::Eight); let mut w = e.write_header().unwrap(); let data: Vec<u8> = (0..256 * 256 * 3).map(|k: u32| (k % 251) as u8).collect(); w.write_image_data(&data).unwrap(); } out },
                run: |bytes: &Vec<u8>| { let d = pl_render::export::asset::decode_asset(bytes, pl_render::export::asset::MAX_ASSET_PIXELS); assert!(matches!(d, pl_render::export::asset::DecodedAsset::Image(_))); d },
            }
            // --- end e11 ---
        }
    };
}
