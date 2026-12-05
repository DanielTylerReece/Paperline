// SPDX-License-Identifier: AGPL-3.0-or-later
// Benchmark cases for every pub fn in pl-render; included by divan.rs and gungraun.rs.
// M0 cases first; each M1 task adds cases only between its own two marker lines.
macro_rules! cases {
    ($harness:ident) => {
        pl_bench::benches! { $harness;
            stroke_polyline => pl_render::mesh::stroke_polyline {
                setup: (0..64).map(|i| [i as f32 * 10.0, (i % 7) as f32]).collect::<Vec<[f32; 2]>>(),
                run: |points: &Vec<[f32; 2]>| pl_render::mesh::stroke_polyline(points, 2.0),
            }
            test_mesh => pl_render::mesh::test_mesh {
                setup: (),
                run: |unit: ()| { let () = unit; pl_render::mesh::test_mesh() },
            }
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
            pool_new => pl_render::pool::RenderPool::new {
                setup: (),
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
            // --- end c3 ---
            // --- c4: text ---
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
            // --- end c8 ---
            // --- c9: thumbnails ---
            // --- end c9 ---
            // --- c10: export ---
            // --- end c10 ---
            // --- c11: goldens and calibration ---
            // --- end c11 ---
            // --- c12: spike 2 ---
            // --- end c12 ---
            // --- c13: profiling ---
            // --- end c13 ---
        }
    };
}
