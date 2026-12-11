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
            shortcuts_action => pl_logic::logic::shortcuts::action {
                setup: (),
                run: |unit: ()| { let () = unit; pl_logic::logic::shortcuts::action("tool-area-erase") },
            }
            shortcuts_sequences => pl_logic::logic::shortcuts::sequences {
                setup: (),
                run: |unit: ()| { let () = unit; pl_logic::logic::shortcuts::sequences("Ctrl+Y | Ctrl+Shift+Z") },
            }
            shortcuts_normalize => pl_logic::logic::shortcuts::normalize {
                setup: (),
                run: |unit: ()| { let () = unit; pl_logic::logic::shortcuts::normalize("meta+alt+shift+ctrl+pgup") },
            }
            shortcuts_scopes_overlap => pl_logic::logic::shortcuts::scopes_overlap {
                // All 25 ordered pairs; returns how many overlap.
                setup: [pl_logic::logic::shortcuts::Scope::Library, pl_logic::logic::shortcuts::Scope::Document, pl_logic::logic::shortcuts::Scope::Global, pl_logic::logic::shortcuts::Scope::Both, pl_logic::logic::shortcuts::Scope::Find],
                run: |all: &[pl_logic::logic::shortcuts::Scope; 5]| { let mut n = 0_usize; for a in all { for b in all { n += usize::from(pl_logic::logic::shortcuts::scopes_overlap(*a, *b)); } } n },
            }
            shortcuts_scope_as_str => pl_logic::logic::shortcuts::Scope::as_str {
                setup: pl_logic::logic::shortcuts::Scope::Find,
                run: |s: pl_logic::logic::shortcuts::Scope| pl_logic::logic::shortcuts::Scope::as_str(s),
            }
            shortcuts_setting_allowed => pl_logic::logic::shortcuts::setting_allowed {
                // The eight keys of Task E3's table, each with an accepted value; returns how many pass.
                setup: [("ui.theme", pl_logic::logic::shortcuts::SettingValue::Str("dark".to_owned())), ("ui.language", pl_logic::logic::shortcuts::SettingValue::Str("en".to_owned())), ("ui.reopen_windows", pl_logic::logic::shortcuts::SettingValue::Bool(false)), ("sync.interval_min", pl_logic::logic::shortcuts::SettingValue::Int(15)), ("sync.at_startup", pl_logic::logic::shortcuts::SettingValue::Bool(true)), ("tablet.address", pl_logic::logic::shortcuts::SettingValue::Str("192.0.2.10".to_owned())), ("tablet.backup_dir", pl_logic::logic::shortcuts::SettingValue::Str("/srv/backups/tablet".to_owned())), ("notebook.page_size", pl_logic::logic::shortcuts::SettingValue::Str("rmpp".to_owned()))],
                run: |keys: &[(&'static str, pl_logic::logic::shortcuts::SettingValue); 8]| keys.iter().filter(|(k, v)| pl_logic::logic::shortcuts::setting_allowed(k, v)).count(),
            }
            shortcuts_whole_number => pl_logic::logic::shortcuts::whole_number {
                setup: 15.0_f64,
                run: |x: f64| pl_logic::logic::shortcuts::whole_number(x),
            }
            shortcuts_setting_unchanged => pl_logic::logic::shortcuts::setting_unchanged {
                // No pending write: the value is compared with the settings (the dearer path).
                setup: (pl_logic::logic::MemorySettings::new(), pl_logic::logic::shortcuts::SettingValue::Str("system".to_owned())),
                run: |p: &(pl_logic::logic::MemorySettings, pl_logic::logic::shortcuts::SettingValue)| pl_logic::logic::shortcuts::setting_unchanged(&p.0, None, "ui.theme", &p.1),
            }
            shortcuts_poll_schedule => pl_logic::logic::shortcuts::poll_schedule {
                setup: (15_i64, true),
                run: |p: (i64, bool)| pl_logic::logic::shortcuts::poll_schedule(p.0, p.1),
            }
            registry_new => pl_logic::logic::shortcuts::Registry::new {
                // A Registry borrows its settings, so they live in a static (pl-bench rule).
                setup: { static S: std::sync::OnceLock<pl_logic::logic::MemorySettings> = std::sync::OnceLock::new(); S.get_or_init(pl_logic::logic::MemorySettings::new) },
                run: |s: &'static pl_logic::logic::MemorySettings| pl_logic::logic::shortcuts::Registry::new(s),
            }
            registry_keys => pl_logic::logic::shortcuts::Registry::keys {
                // All 52 actions.
                setup: pl_logic::logic::MemorySettings::new(),
                run: |s: &pl_logic::logic::MemorySettings| { let r = pl_logic::logic::shortcuts::Registry::new(s); pl_logic::logic::shortcuts::ACTIONS.iter().map(|a| pl_logic::logic::shortcuts::Registry::keys(&r, a.id)).collect::<Vec<String>>() },
            }
            registry_conflict => pl_logic::logic::shortcuts::Registry::conflict {
                // search-palette is Global, so every action is a candidate; the scan reads each one's keys up to find (Ctrl+F).
                setup: pl_logic::logic::MemorySettings::new(),
                run: |s: &pl_logic::logic::MemorySettings| { let r = pl_logic::logic::shortcuts::Registry::new(s); pl_logic::logic::shortcuts::Registry::conflict(&r, "search-palette", "Ctrl+F") },
            }
            registry_set => pl_logic::logic::shortcuts::Registry::set {
                // A free binding: the conflict scan reads every other pressed action's keys, then the override is stored.
                setup: pl_logic::logic::MemorySettings::new(),
                run: |s: &pl_logic::logic::MemorySettings| { let r = pl_logic::logic::shortcuts::Registry::new(s); pl_logic::logic::shortcuts::Registry::set(&r, "search-palette", "Ctrl+Shift+K") },
            }
            registry_reset_all => pl_logic::logic::shortcuts::Registry::reset_all {
                // One override, so the check finds it and the one write removes all 52 bindings.
                setup: { let s = pl_logic::logic::MemorySettings::new(); s.set_shortcut("find", Some("Ctrl+Shift+F")); s },
                run: |s: &pl_logic::logic::MemorySettings| { let r = pl_logic::logic::shortcuts::Registry::new(s); pl_logic::logic::shortcuts::Registry::reset_all(&r) },
            }
            write_tracker_new => pl_logic::logic::shortcuts::WriteTracker::new {
                setup: (),
                run: |unit: ()| { let () = unit; pl_logic::logic::shortcuts::WriteTracker::new() },
            }
            write_tracker_track => pl_logic::logic::shortcuts::WriteTracker::track {
                // `track` consumes the boxed write, so the pair is taken by value (pl-bench rule); the
                // tracker and the tracked write are returned, so dropping them is not measured.
                setup: { let f: Box<dyn FnOnce(&mut pl_store::settings::Settings) + Send> = Box::new(|v| v.set_str("ui.theme", "dark")); (pl_logic::logic::shortcuts::WriteTracker::new(), f) },
                run: |p: (pl_logic::logic::shortcuts::WriteTracker, Box<dyn FnOnce(&mut pl_store::settings::Settings) + Send>)| { let (t, f) = p; let tracked = pl_logic::logic::shortcuts::WriteTracker::track(&t, f); (t, tracked) },
            }
            write_tracker_publish => pl_logic::logic::shortcuts::WriteTracker::publish {
                setup: pl_logic::logic::shortcuts::WriteTracker::new(),
                run: |t: &pl_logic::logic::shortcuts::WriteTracker| pl_logic::logic::shortcuts::WriteTracker::publish(t),
            }
            write_tracker_settled => pl_logic::logic::shortcuts::WriteTracker::settled {
                setup: pl_logic::logic::shortcuts::WriteTracker::new(),
                run: |t: &pl_logic::logic::shortcuts::WriteTracker| pl_logic::logic::shortcuts::WriteTracker::settled(t),
            }
            write_tracker_dropped => pl_logic::logic::shortcuts::WriteTracker::dropped {
                setup: pl_logic::logic::shortcuts::WriteTracker::new(),
                run: |t: &pl_logic::logic::shortcuts::WriteTracker| pl_logic::logic::shortcuts::WriteTracker::dropped(t),
            }
            shortcuts_shown_str => pl_logic::logic::shortcuts::shown_str {
                // A stored address the screen shows (the check passes). The result borrows the input,
                // so the input is a `&'static str` (pl-bench rule).
                setup: "192.0.2.10",
                run: |stored: &'static str| pl_logic::logic::shortcuts::shown_str("tablet.address", Some(stored)),
            }
            write_tracker_write => pl_logic::logic::shortcuts::WriteTracker::write {
                // `write` consumes the boxed write, so the triple is taken by value (pl-bench rule); the
                // tracker and the settings are returned with the answer, so dropping them is not measured.
                setup: { let f: Box<dyn FnOnce(&mut pl_store::settings::Settings) + Send> = Box::new(|v| v.set_str("ui.theme", "dark")); (pl_logic::logic::shortcuts::WriteTracker::new(), pl_logic::logic::MemorySettings::new(), f) },
                run: |p: (pl_logic::logic::shortcuts::WriteTracker, pl_logic::logic::MemorySettings, Box<dyn FnOnce(&mut pl_store::settings::Settings) + Send>)| { let (t, s, f) = p; let enqueued = pl_logic::logic::shortcuts::WriteTracker::write(&t, &s, f); (t, s, enqueued) },
            }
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
