// SPDX-License-Identifier: AGPL-3.0-or-later
// Benchmark cases for every pub fn in pl_bridge (pl_bridge::notify, pl_bridge::logic); included by
// divan.rs and gungraun.rs. Each phase E task writes only inside its own region.
macro_rules! cases {
    ($harness:ident) => {
        pl_bench::benches! { $harness;
            // --- e1: core ---
            notify_new => pl_bridge::notify::GuiNotifier::<u32>::new {
                setup: (),
                run: |unit: ()| { let () = unit; pl_bridge::notify::GuiNotifier::<u32>::new(Box::new(|| true)) },
            }
            notify_sender => pl_bridge::notify::GuiNotifier::<u32>::sender {
                setup: pl_bridge::notify::GuiNotifier::<u32>::new(Box::new(|| true)),
                run: |n: &pl_bridge::notify::GuiNotifier<u32>| pl_bridge::notify::GuiNotifier::sender(n),
            }
            notify_send => pl_bridge::notify::GuiSender::<u32>::send {
                setup: { let n = pl_bridge::notify::GuiNotifier::<u32>::new(Box::new(|| true)); let s = n.sender(); (n, s) },
                run: |p: &(pl_bridge::notify::GuiNotifier<u32>, pl_bridge::notify::GuiSender<u32>)| { for i in 0..64 { pl_bridge::notify::GuiSender::send(&p.1, i); } },
            }
            notify_poke => pl_bridge::notify::GuiSender::<u32>::poke {
                setup: { let n = pl_bridge::notify::GuiNotifier::<u32>::new(Box::new(|| true)); let s = n.sender(); (n, s) },
                run: |p: &(pl_bridge::notify::GuiNotifier<u32>, pl_bridge::notify::GuiSender<u32>)| pl_bridge::notify::GuiSender::poke(&p.1),
            }
            notify_drain_into => pl_bridge::notify::GuiNotifier::<u32>::drain_into {
                setup: { let n = pl_bridge::notify::GuiNotifier::<u32>::new(Box::new(|| true)); let s = n.sender(); for i in 0..64 { s.send(i); } (n, Vec::with_capacity(64)) },
                run: |p: &mut (pl_bridge::notify::GuiNotifier<u32>, Vec<u32>)| { pl_bridge::notify::GuiNotifier::drain_into(&p.0, &mut p.1); assert_eq!(p.1.len(), 64); },
            }
            notify_dropped => pl_bridge::notify::GuiNotifier::<u32>::dropped {
                setup: pl_bridge::notify::GuiNotifier::<u32>::new(Box::new(|| true)),
                run: |n: &pl_bridge::notify::GuiNotifier<u32>| pl_bridge::notify::GuiNotifier::dropped(n),
            }
            memory_settings_new => pl_bridge::logic::MemorySettings::new {
                setup: (),
                run: |unit: ()| { let () = unit; pl_bridge::logic::MemorySettings::new() },
            }
            memory_settings_get_str => pl_bridge::logic::MemorySettings::get_str {
                setup: { let s = pl_bridge::logic::MemorySettings::new(); s.set_str("ui.theme", "dark"); s },
                run: |s: &pl_bridge::logic::MemorySettings| pl_bridge::logic::MemorySettings::get_str(s, "ui.theme"),
            }
            memory_settings_get_bool => pl_bridge::logic::MemorySettings::get_bool {
                setup: pl_bridge::logic::MemorySettings::new(),
                run: |s: &pl_bridge::logic::MemorySettings| pl_bridge::logic::MemorySettings::get_bool(s, "sync.at_startup"),
            }
            memory_settings_get_i64 => pl_bridge::logic::MemorySettings::get_i64 {
                setup: pl_bridge::logic::MemorySettings::new(),
                run: |s: &pl_bridge::logic::MemorySettings| pl_bridge::logic::MemorySettings::get_i64(s, "sync.interval_min"),
            }
            memory_settings_set_str => pl_bridge::logic::MemorySettings::set_str {
                setup: pl_bridge::logic::MemorySettings::new(),
                run: |s: &pl_bridge::logic::MemorySettings| pl_bridge::logic::MemorySettings::set_str(s, "tablet.address", "192.0.2.10"),
            }
            memory_settings_set_bool => pl_bridge::logic::MemorySettings::set_bool {
                setup: pl_bridge::logic::MemorySettings::new(),
                run: |s: &pl_bridge::logic::MemorySettings| pl_bridge::logic::MemorySettings::set_bool(s, "ui.reopen_windows", false),
            }
            memory_settings_set_i64 => pl_bridge::logic::MemorySettings::set_i64 {
                setup: pl_bridge::logic::MemorySettings::new(),
                run: |s: &pl_bridge::logic::MemorySettings| pl_bridge::logic::MemorySettings::set_i64(s, "library.grid_zoom", 125),
            }
            memory_settings_shortcut => pl_bridge::logic::MemorySettings::shortcut {
                setup: { let s = pl_bridge::logic::MemorySettings::new(); s.set_shortcut("find", Some("Ctrl+F")); s },
                run: |s: &pl_bridge::logic::MemorySettings| pl_bridge::logic::MemorySettings::shortcut(s, "find"),
            }
            memory_settings_set_shortcut => pl_bridge::logic::MemorySettings::set_shortcut {
                setup: pl_bridge::logic::MemorySettings::new(),
                run: |s: &pl_bridge::logic::MemorySettings| pl_bridge::logic::MemorySettings::set_shortcut(s, "find", Some("Ctrl+Shift+F")),
            }
            memory_settings_read => pl_bridge::logic::MemorySettings::read {
                setup: pl_bridge::logic::MemorySettings::new(),
                run: |s: &pl_bridge::logic::MemorySettings| { let mut n = 0; pl_bridge::logic::MemorySettings::read(s, &mut |v| n += v.get_i64("sync.interval_min").unwrap_or(0)); n },
            }
            memory_settings_write => pl_bridge::logic::MemorySettings::write {
                // `write` consumes the boxed closure, so the pair is taken by value (pl-bench rule) and
                // the settings are returned; the box is built in setup.
                setup: { let f: Box<dyn FnOnce(&mut pl_store::settings::Settings) + Send> = Box::new(|v| v.set_bool("sync.at_startup", false)); (pl_bridge::logic::MemorySettings::new(), f) },
                run: |p: (pl_bridge::logic::MemorySettings, Box<dyn FnOnce(&mut pl_store::settings::Settings) + Send>)| { let (s, f) = p; pl_bridge::logic::MemorySettings::write(&s, f); s },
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
