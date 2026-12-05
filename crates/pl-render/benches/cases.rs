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
