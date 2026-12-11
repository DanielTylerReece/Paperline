// SPDX-License-Identifier: AGPL-3.0-or-later
// Benchmark cases for every pub fn in pl-logic (pl_logic::notify, pl_logic::logic); included by
// divan.rs and gungraun.rs. Each phase E task writes only inside its own region.
macro_rules! cases {
    ($harness:ident) => {
        pl_bench::benches! { $harness;
            // --- e1: core ---
            notify_new => pl_logic::notify::GuiNotifier::<u32>::new {
                setup: (),
                run: |unit: ()| { let () = unit; pl_logic::notify::GuiNotifier::<u32>::new(Box::new(|| true)) },
            }
            notify_sender => pl_logic::notify::GuiNotifier::<u32>::sender {
                setup: pl_logic::notify::GuiNotifier::<u32>::new(Box::new(|| true)),
                run: |n: &pl_logic::notify::GuiNotifier<u32>| pl_logic::notify::GuiNotifier::sender(n),
            }
            notify_send => pl_logic::notify::GuiSender::<u32>::send {
                setup: { let n = pl_logic::notify::GuiNotifier::<u32>::new(Box::new(|| true)); let s = n.sender(); (n, s) },
                run: |p: &(pl_logic::notify::GuiNotifier<u32>, pl_logic::notify::GuiSender<u32>)| { for i in 0..64 { pl_logic::notify::GuiSender::send(&p.1, i); } },
            }
            notify_poke => pl_logic::notify::GuiSender::<u32>::poke {
                setup: { let n = pl_logic::notify::GuiNotifier::<u32>::new(Box::new(|| true)); let s = n.sender(); (n, s) },
                run: |p: &(pl_logic::notify::GuiNotifier<u32>, pl_logic::notify::GuiSender<u32>)| pl_logic::notify::GuiSender::poke(&p.1),
            }
            notify_drain_into => pl_logic::notify::GuiNotifier::<u32>::drain_into {
                setup: { let n = pl_logic::notify::GuiNotifier::<u32>::new(Box::new(|| true)); let s = n.sender(); for i in 0..64 { s.send(i); } (n, Vec::with_capacity(64)) },
                run: |p: &mut (pl_logic::notify::GuiNotifier<u32>, Vec<u32>)| { pl_logic::notify::GuiNotifier::drain_into(&p.0, &mut p.1); assert_eq!(p.1.len(), 64); },
            }
            notify_dropped => pl_logic::notify::GuiNotifier::<u32>::dropped {
                setup: pl_logic::notify::GuiNotifier::<u32>::new(Box::new(|| true)),
                run: |n: &pl_logic::notify::GuiNotifier<u32>| pl_logic::notify::GuiNotifier::dropped(n),
            }
            memory_settings_new => pl_logic::logic::MemorySettings::new {
                setup: (),
                run: |unit: ()| { let () = unit; pl_logic::logic::MemorySettings::new() },
            }
            memory_settings_get_str => pl_logic::logic::MemorySettings::get_str {
                setup: { let s = pl_logic::logic::MemorySettings::new(); s.set_str("ui.theme", "dark"); s },
                run: |s: &pl_logic::logic::MemorySettings| pl_logic::logic::MemorySettings::get_str(s, "ui.theme"),
            }
            memory_settings_get_bool => pl_logic::logic::MemorySettings::get_bool {
                setup: pl_logic::logic::MemorySettings::new(),
                run: |s: &pl_logic::logic::MemorySettings| pl_logic::logic::MemorySettings::get_bool(s, "sync.at_startup"),
            }
            memory_settings_get_i64 => pl_logic::logic::MemorySettings::get_i64 {
                setup: pl_logic::logic::MemorySettings::new(),
                run: |s: &pl_logic::logic::MemorySettings| pl_logic::logic::MemorySettings::get_i64(s, "sync.interval_min"),
            }
            memory_settings_set_str => pl_logic::logic::MemorySettings::set_str {
                setup: pl_logic::logic::MemorySettings::new(),
                run: |s: &pl_logic::logic::MemorySettings| pl_logic::logic::MemorySettings::set_str(s, "tablet.address", "192.0.2.10"),
            }
            memory_settings_set_bool => pl_logic::logic::MemorySettings::set_bool {
                setup: pl_logic::logic::MemorySettings::new(),
                run: |s: &pl_logic::logic::MemorySettings| pl_logic::logic::MemorySettings::set_bool(s, "ui.reopen_windows", false),
            }
            memory_settings_set_i64 => pl_logic::logic::MemorySettings::set_i64 {
                setup: pl_logic::logic::MemorySettings::new(),
                run: |s: &pl_logic::logic::MemorySettings| pl_logic::logic::MemorySettings::set_i64(s, "library.grid_zoom", 125),
            }
            memory_settings_shortcut => pl_logic::logic::MemorySettings::shortcut {
                setup: { let s = pl_logic::logic::MemorySettings::new(); s.set_shortcut("find", Some("Ctrl+F")); s },
                run: |s: &pl_logic::logic::MemorySettings| pl_logic::logic::MemorySettings::shortcut(s, "find"),
            }
            memory_settings_set_shortcut => pl_logic::logic::MemorySettings::set_shortcut {
                setup: pl_logic::logic::MemorySettings::new(),
                run: |s: &pl_logic::logic::MemorySettings| pl_logic::logic::MemorySettings::set_shortcut(s, "find", Some("Ctrl+Shift+F")),
            }
            memory_settings_read => pl_logic::logic::MemorySettings::read {
                setup: pl_logic::logic::MemorySettings::new(),
                run: |s: &pl_logic::logic::MemorySettings| { let mut n = 0; pl_logic::logic::MemorySettings::read(s, &mut |v| n += v.get_i64("sync.interval_min").unwrap_or(0)); n },
            }
            memory_settings_write => pl_logic::logic::MemorySettings::write {
                // `write` consumes the boxed closure, so the pair is taken by value (pl-bench rule) and
                // the settings are returned; the box is built in setup.
                setup: { let f: Box<dyn FnOnce(&mut pl_store::settings::Settings) + Send> = Box::new(|v| v.set_bool("sync.at_startup", false)); (pl_logic::logic::MemorySettings::new(), f) },
                run: |p: (pl_logic::logic::MemorySettings, Box<dyn FnOnce(&mut pl_store::settings::Settings) + Send>)| { let (s, f) = p; pl_logic::logic::MemorySettings::write(&s, f); s },
            }
            // --- end e1 ---
            // --- e3: settings and shortcuts ---
            // --- end e3 ---
            // --- e4: sync status and pairing ---
            // --- end e4 ---
            // --- e5: library and thumbnails ---
            // --- end e5 ---
            // --- e9: tablet ---
            // --- end e9 ---
            // --- e10: sessions and find ---
            // --- end e10 ---
            // --- e11: canvas ---
            canvas_fit_zoom => pl_logic::logic::canvas::fit_zoom {
                setup: (),
                run: |unit: ()| { let () = unit; pl_logic::logic::canvas::fit_zoom(pl_logic::logic::canvas::Fit::Page, 1404.0, 1872.0, 1100.0, 800.0) },
            }
            canvas_zoom_step => pl_logic::logic::canvas::zoom_step {
                setup: (),
                run: |unit: ()| { let () = unit; pl_logic::logic::canvas::zoom_step(0.75, 3) },
            }
            canvas_stroke_starts_dense => pl_logic::logic::canvas::stroke_starts {
                // The dense page's shape (P12): 20,000 points, as 200 ballpoint strokes of 100 points,
                // each segment a four-corner capsule quad.
                setup: (0..20_000_u32).filter(|k| k % 100 != 99).flat_map(|k| { let p = |n: u32| [n as f32 * 0.5, (n % 13) as f32]; let (p0, p1) = (p(k), p(k + 1)); (0..4).map(move |corner| pl_render::ink::InkVertex { p0, p1, r0: 1.0, r1: 1.0, rgba: 0x0000_00FF, corner }) }).collect::<Vec<pl_render::ink::InkVertex>>(),
                run: |v: &Vec<pl_render::ink::InkVertex>| pl_logic::logic::canvas::stroke_starts(v),
            }
            canvas_needs_per_stroke => pl_logic::logic::canvas::needs_per_stroke {
                setup: pl_render::ink::InkMesh { vertices: Vec::new(), indices: Vec::new(), bbox: pl_render::geom::Rect { x: 0.0, y: 0.0, w: 0.0, h: 0.0 }, class: pl_render::pens::InkClass::Capsule, layer: 0, blend: pl_render::ink::Blend::GrainPencil, epoch: 0 },
                run: |m: &pl_render::ink::InkMesh| pl_logic::logic::canvas::needs_per_stroke(m),
            }
            canvas_template_mesh_lined => pl_logic::logic::canvas::template_mesh {
                // A lined template: 60 rules across a note page.
                setup: (0..60).map(|k| pl_format::template::TemplatePrim::Line { x0: 0.0, y0: 120.0 + 28.0 * f64::from(k), x1: 1404.0, y1: 120.0 + 28.0 * f64::from(k), width: 2.0, rgba: 0xC3C3_C3FF }).collect::<Vec<pl_format::template::TemplatePrim>>(),
                run: |prims: &Vec<pl_format::template::TemplatePrim>| pl_logic::logic::canvas::template_mesh(prims),
            }
            canvas_template_vertices_lined => pl_logic::logic::canvas::template_vertices {
                // The lined template above: counting only, nothing allocated.
                setup: (0..60).map(|k| pl_format::template::TemplatePrim::Line { x0: 0.0, y0: 120.0 + 28.0 * f64::from(k), x1: 1404.0, y1: 120.0 + 28.0 * f64::from(k), width: 2.0, rgba: 0xC3C3_C3FF }).collect::<Vec<pl_format::template::TemplatePrim>>(),
                run: |prims: &Vec<pl_format::template::TemplatePrim>| pl_logic::logic::canvas::template_vertices(prims),
            }
            canvas_extended_tiles_4k_deep => pl_logic::logic::canvas::extended_tiles {
                // A 4K view at the deepest level: the ring is shrunk to fit RING_BUDGET.
                setup: pl_render::geom::Rect { x: -132.0, y: 600.0, w: 264.0, h: 148.5 },
                run: |view: pl_render::geom::Rect| pl_logic::logic::canvas::extended_tiles(view, 1404.0, 1872.0, 12),
            }
            canvas_tile_span_contains => pl_logic::logic::canvas::TileSpan::contains {
                setup: pl_logic::logic::canvas::TileSpan { c0: 3, c1: 17, r0: 2, r1: 10, count: 135 },
                run: |span: pl_logic::logic::canvas::TileSpan| pl_logic::logic::canvas::TileSpan::contains(&span, 9, 4),
            }
            canvas_tile_rect => pl_logic::logic::canvas::tile_rect {
                setup: (),
                run: |unit: ()| { let () = unit; pl_logic::logic::canvas::tile_rect(1404.0, 3, 2, 1, 512, 300) },
            }
            canvas_asset_file_notebook => pl_logic::logic::canvas::asset_file {
                // A 100-page notebook with 10 image assets: the last asset, found after 109 names.
                setup: (0..110_u32).map(|k| pl_store::catalogue::FileRow { name: if k < 100 { format!("doc/{k:036}.rm") } else { format!("doc/page/{}.png", uuid::Uuid::from_u128(u128::from(k)).hyphenated()) }, hash: pl_format::ids::Hash::of(&k.to_le_bytes()), size: 1, cached: true }).collect::<Vec<pl_store::catalogue::FileRow>>(),
                run: |files: &Vec<pl_store::catalogue::FileRow>| pl_logic::logic::canvas::asset_file(files, uuid::Uuid::from_u128(109).as_bytes()).is_some(),
            }
            // --- end e11 ---
            // --- e12: typed text ---
            // --- end e12 ---
            // --- e13: canvas input ---
            // --- end e13 ---
            // --- e15: export ---
            // --- end e15 ---
        }
    };
}
