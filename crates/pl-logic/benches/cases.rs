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
            library_view_parse => pl_logic::logic::library::View::parse {
                setup: (),
                run: |unit: ()| { let () = unit; pl_logic::logic::library::View::parse("favorites") },
            }
            library_view_as_str => pl_logic::logic::library::View::as_str {
                setup: pl_logic::logic::library::View::Trash,
                run: |v: pl_logic::logic::library::View| pl_logic::logic::library::View::as_str(v),
            }
            library_filter_parse => pl_logic::logic::library::Filter::parse {
                setup: (),
                run: |unit: ()| { let () = unit; pl_logic::logic::library::Filter::parse("folders") },
            }
            library_filter_as_str => pl_logic::logic::library::Filter::as_str {
                setup: pl_logic::logic::library::Filter::Epub,
                run: |f: pl_logic::logic::library::Filter| pl_logic::logic::library::Filter::as_str(f),
            }
            library_sort_key_parse => pl_logic::logic::library::SortKey::parse {
                setup: (),
                run: |unit: ()| { let () = unit; pl_logic::logic::library::SortKey::parse("removed") },
            }
            library_sort_key_as_str => pl_logic::logic::library::SortKey::as_str {
                setup: pl_logic::logic::library::SortKey::Pages,
                run: |k: pl_logic::logic::library::SortKey| pl_logic::logic::library::SortKey::as_str(k),
            }
            library_tag_tab_parse => pl_logic::logic::library::TagTab::parse {
                setup: (),
                run: |unit: ()| { let () = unit; pl_logic::logic::library::TagTab::parse("documents") },
            }
            library_tag_tab_as_str => pl_logic::logic::library::TagTab::as_str {
                setup: pl_logic::logic::library::TagTab::Pages,
                run: |t: pl_logic::logic::library::TagTab| pl_logic::logic::library::TagTab::as_str(t),
            }
            library_row_kind_parse => pl_logic::logic::library::RowKind::parse {
                setup: (),
                run: |unit: ()| { let () = unit; pl_logic::logic::library::RowKind::parse("epub") },
            }
            library_row_kind_as_str => pl_logic::logic::library::RowKind::as_str {
                setup: pl_logic::logic::library::RowKind::Folder,
                run: |k: pl_logic::logic::library::RowKind| pl_logic::logic::library::RowKind::as_str(k),
            }
            library_empty_reason_parse => pl_logic::logic::library::EmptyReason::parse {
                setup: (),
                run: |unit: ()| { let () = unit; pl_logic::logic::library::EmptyReason::parse("noFilterMatches") },
            }
            library_empty_reason_as_str => pl_logic::logic::library::EmptyReason::as_str {
                setup: pl_logic::logic::library::EmptyReason::NoTags,
                run: |r: pl_logic::logic::library::EmptyReason| pl_logic::logic::library::EmptyReason::as_str(r),
            }
            library_select_mode_parse => pl_logic::logic::library::SelectMode::parse {
                setup: (),
                run: |unit: ()| { let () = unit; pl_logic::logic::library::SelectMode::parse("range") },
            }
            library_select_mode_as_str => pl_logic::logic::library::SelectMode::as_str {
                setup: pl_logic::logic::library::SelectMode::Toggle,
                run: |m: pl_logic::logic::library::SelectMode| pl_logic::logic::library::SelectMode::as_str(m),
            }
            library_compute_1000 => pl_logic::logic::library::compute {
                // P1 scale: 600 notebooks, 300 PDFs, 100 EPUBs and 40 folders. Informational budget:
                // at most 5 ms in release on the reference machine (phase F measures it there).
                setup: {
                    let id = |n: u128| pl_format::ids::DocId(uuid::Uuid::from_u128(n));
                    let doc = |n: u128, parent: pl_format::json::Parent, kind: pl_format::json::DocKind, file_type: pl_format::json::FileType| pl_store::catalogue::DocRow {
                        id: id(n), index_hash: pl_format::ids::Hash::of(&n.to_le_bytes()), name: pl_format::ids::DocName::new(format!("Document {n:04}")),
                        parent, kind, file_type, pinned: n % 10 == 0, deleted: false, page_count: (n % 40) as u32 + 1, size_bytes: 1000 + n as u64,
                        created_ms: Some(n as i64), modified_ms: Some((n * 7919 % 1000) as i64), last_opened_ms: None,
                        tags: if n % 5 == 0 { vec!["work".to_owned()] } else { vec![] }, page_tags: vec![],
                        state: pl_store::catalogue::DocState::Ready, is_new: false, retry: None,
                    };
                    let mut docs = Vec::with_capacity(1040);
                    for n in 0..40 { docs.push(doc(n + 1, pl_format::json::Parent::Root, pl_format::json::DocKind::Collection, pl_format::json::FileType::Unknown)); }
                    for n in 0..1000u128 {
                        let file_type = match n { 0..600 => pl_format::json::FileType::Notebook, 600..900 => pl_format::json::FileType::Pdf, _ => pl_format::json::FileType::Epub };
                        docs.push(doc(n + 100, pl_format::json::Parent::Root, pl_format::json::DocKind::Document, file_type));
                    }
                    docs.sort_by_key(|d| d.id);
                    let snapshot = pl_store::catalogue::CatalogueSnapshot { generation: 1, root_hash: None, docs, last_full_sync_ms: Some(1) };
                    (snapshot, pl_logic::logic::library::Query::default())
                },
                run: |p: &(pl_store::catalogue::CatalogueSnapshot, pl_logic::logic::library::Query)| pl_logic::logic::library::compute(&p.0, &p.1),
            }
            library_diff_1000_change_10 => pl_logic::logic::library::diff {
                setup: {
                    let key = |n: u128| pl_logic::logic::library::RowKey { doc: pl_format::ids::DocId(uuid::Uuid::from_u128(n)), page: None };
                    let old: Vec<(pl_logic::logic::library::RowKey, u64)> = (0..1000).map(|n| (key(n), 0)).collect();
                    let new: Vec<(pl_logic::logic::library::RowKey, u64)> = (0..1000).map(|n| (key(n), u64::from(n % 100 == 7))).collect();
                    (old, new)
                },
                run: |p: &(Vec<(pl_logic::logic::library::RowKey, u64)>, Vec<(pl_logic::logic::library::RowKey, u64)>)| pl_logic::logic::library::diff(&p.0, &p.1),
            }
            library_diff_1000_reset => pl_logic::logic::library::diff {
                setup: {
                    let key = |n: u128| pl_logic::logic::library::RowKey { doc: pl_format::ids::DocId(uuid::Uuid::from_u128(n)), page: None };
                    let old: Vec<(pl_logic::logic::library::RowKey, u64)> = (0..1000).map(|n| (key(n), 0)).collect();
                    let new: Vec<(pl_logic::logic::library::RowKey, u64)> = (0..1000).rev().map(|n| (key(n), 0)).collect();
                    (old, new)
                },
                run: |p: &(Vec<(pl_logic::logic::library::RowKey, u64)>, Vec<(pl_logic::logic::library::RowKey, u64)>)| pl_logic::logic::library::diff(&p.0, &p.1),
            }
            library_selection_apply => pl_logic::logic::library::Selection::apply {
                setup: {
                    let rows: Vec<pl_logic::logic::library::RowKey> = (0..100u128).map(|n| pl_logic::logic::library::RowKey { doc: pl_format::ids::DocId(uuid::Uuid::from_u128(n)), page: None }).collect();
                    let mut selection = pl_logic::logic::library::Selection::default();
                    selection.apply(&rows, 10, pl_logic::logic::library::SelectMode::Replace);
                    (selection, rows)
                },
                run: |p: &mut (pl_logic::logic::library::Selection, Vec<pl_logic::logic::library::RowKey>)| pl_logic::logic::library::Selection::apply(&mut p.0, &p.1, 60, pl_logic::logic::library::SelectMode::Range),
            }
            library_selection_select_all => pl_logic::logic::library::Selection::select_all {
                setup: {
                    let rows: Vec<pl_logic::logic::library::RowKey> = (0..100u128).map(|n| pl_logic::logic::library::RowKey { doc: pl_format::ids::DocId(uuid::Uuid::from_u128(n)), page: None }).collect();
                    (pl_logic::logic::library::Selection::default(), rows)
                },
                run: |p: &mut (pl_logic::logic::library::Selection, Vec<pl_logic::logic::library::RowKey>)| pl_logic::logic::library::Selection::select_all(&mut p.0, &p.1),
            }
            library_selection_clear => pl_logic::logic::library::Selection::clear {
                setup: {
                    let rows: Vec<pl_logic::logic::library::RowKey> = (0..100u128).map(|n| pl_logic::logic::library::RowKey { doc: pl_format::ids::DocId(uuid::Uuid::from_u128(n)), page: None }).collect();
                    let mut selection = pl_logic::logic::library::Selection::default();
                    selection.select_all(&rows);
                    selection
                },
                run: |s: &mut pl_logic::logic::library::Selection| pl_logic::logic::library::Selection::clear(s),
            }
            library_selection_retain_in => pl_logic::logic::library::Selection::retain_in {
                setup: {
                    let rows: Vec<pl_logic::logic::library::RowKey> = (0..100u128).map(|n| pl_logic::logic::library::RowKey { doc: pl_format::ids::DocId(uuid::Uuid::from_u128(n)), page: None }).collect();
                    let mut selection = pl_logic::logic::library::Selection::default();
                    selection.select_all(&rows);
                    let index: std::collections::HashMap<pl_logic::logic::library::RowKey, usize> = rows.iter().take(50).enumerate().map(|(i, k)| (*k, i)).collect();
                    (selection, index)
                },
                run: |p: &mut (pl_logic::logic::library::Selection, std::collections::HashMap<pl_logic::logic::library::RowKey, usize>)| pl_logic::logic::library::Selection::retain_in(&mut p.0, &p.1),
            }
            library_selection_contains => pl_logic::logic::library::Selection::contains {
                setup: {
                    let key = pl_logic::logic::library::RowKey { doc: pl_format::ids::DocId(uuid::Uuid::from_u128(3)), page: None };
                    let mut selection = pl_logic::logic::library::Selection::default();
                    selection.apply(&[key], 0, pl_logic::logic::library::SelectMode::Replace);
                    (selection, key)
                },
                run: |p: &(pl_logic::logic::library::Selection, pl_logic::logic::library::RowKey)| pl_logic::logic::library::Selection::contains(&p.0, &p.1),
            }
            library_selection_len => pl_logic::logic::library::Selection::len {
                setup: pl_logic::logic::library::Selection::default(),
                run: |s: &pl_logic::logic::library::Selection| pl_logic::logic::library::Selection::len(s),
            }
            library_selection_is_empty => pl_logic::logic::library::Selection::is_empty {
                setup: pl_logic::logic::library::Selection::default(),
                run: |s: &pl_logic::logic::library::Selection| pl_logic::logic::library::Selection::is_empty(s),
            }
            library_selection_keys => pl_logic::logic::library::Selection::keys {
                setup: {
                    let rows: Vec<pl_logic::logic::library::RowKey> = (0..100u128).map(|n| pl_logic::logic::library::RowKey { doc: pl_format::ids::DocId(uuid::Uuid::from_u128(n)), page: None }).collect();
                    let mut selection = pl_logic::logic::library::Selection::default();
                    selection.select_all(&rows);
                    selection
                },
                run: |s: &pl_logic::logic::library::Selection| pl_logic::logic::library::Selection::keys(s),
            }
            library_state_str => pl_logic::logic::library::state_str {
                setup: pl_store::catalogue::DocState::Downloading { done: 3, total: 9 },
                run: |s: &pl_store::catalogue::DocState| pl_logic::logic::library::state_str(s),
            }
            library_default_sort => pl_logic::logic::library::default_sort {
                setup: pl_logic::logic::library::View::Trash,
                run: |v: pl_logic::logic::library::View| pl_logic::logic::library::default_sort(v),
            }
            library_row_source => pl_logic::logic::library::row_source {
                setup: {
                    let key = |n: u128| pl_logic::logic::library::RowKey { doc: pl_format::ids::DocId(uuid::Uuid::from_u128(n)), page: None };
                    let old: Vec<(pl_logic::logic::library::RowKey, u64)> = (0..1000).filter(|n| n % 3 != 0).map(|n| (key(n), 0)).collect();
                    let new: Vec<(pl_logic::logic::library::RowKey, u64)> = (0..1000).filter(|n| n % 5 != 0).map(|n| (key(n), 0)).collect();
                    pl_logic::logic::library::diff(&old, &new)
                },
                run: |ops: &Vec<pl_logic::logic::library::RowOp>| pl_logic::logic::library::row_source(ops, ops.len() / 2, 500),
            }
            library_selection_ranges => pl_logic::logic::library::selection_ranges {
                setup: {
                    let keys: Vec<pl_logic::logic::library::RowKey> = (0..100u128).map(|n| pl_logic::logic::library::RowKey { doc: pl_format::ids::DocId(uuid::Uuid::from_u128(n)), page: None }).collect();
                    let index: std::collections::HashMap<pl_logic::logic::library::RowKey, usize> = keys.iter().enumerate().map(|(i, k)| (*k, i * 2)).collect();
                    (keys, index)
                },
                run: |p: &(Vec<pl_logic::logic::library::RowKey>, std::collections::HashMap<pl_logic::logic::library::RowKey, usize>)| pl_logic::logic::library::selection_ranges(&p.0, &p.1),
            }
            library_sort_allowed => pl_logic::logic::library::sort_allowed {
                setup: (pl_logic::logic::library::View::Files, pl_logic::logic::library::SortKey::Removed),
                run: |p: (pl_logic::logic::library::View, pl_logic::logic::library::SortKey)| pl_logic::logic::library::sort_allowed(p.0, p.1),
            }
            library_sort_memory_sort_of => pl_logic::logic::library::SortMemory::sort_of {
                setup: {
                    let settings = pl_logic::logic::MemorySettings::new();
                    pl_logic::logic::SettingsAccess::set_str(&settings, "library.view.trash.sort", "size");
                    (pl_logic::logic::library::SortMemory::default(), settings)
                },
                run: |p: &mut (pl_logic::logic::library::SortMemory, pl_logic::logic::MemorySettings)| pl_logic::logic::library::SortMemory::sort_of(&mut p.0, pl_logic::logic::library::View::Trash, &p.1),
            }
            library_sort_memory_remember => pl_logic::logic::library::SortMemory::remember {
                setup: (pl_logic::logic::library::SortMemory::default(), pl_logic::logic::MemorySettings::new()),
                run: |p: &mut (pl_logic::logic::library::SortMemory, pl_logic::logic::MemorySettings)| pl_logic::logic::library::SortMemory::remember(&mut p.0, pl_logic::logic::library::View::Files, pl_logic::logic::library::SortKey::Name, false, &p.1),
            }
            library_grid_zoom_percent => pl_logic::logic::library::grid_zoom_percent {
                setup: 1.37_f64,
                run: |z: f64| pl_logic::logic::library::grid_zoom_percent(z),
            }
            library_card_thumb_width => pl_logic::logic::library::card_thumb_width {
                setup: 1.1_f64,
                run: |z: f64| pl_logic::logic::library::card_thumb_width(z),
            }
            library_file_type_of => pl_logic::logic::library::file_type_of {
                setup: pl_logic::logic::library::RowKind::Pdf,
                run: |k: pl_logic::logic::library::RowKind| pl_logic::logic::library::file_type_of(k),
            }
            library_layout_mode => pl_logic::logic::library::layout_mode {
                setup: (),
                run: |unit: ()| { let () = unit; pl_logic::logic::library::layout_mode("list") },
            }
            library_parent_folder => pl_logic::logic::library::parent_folder {
                setup: {
                    let doc = |n: u128, parent: pl_format::json::Parent, kind: pl_format::json::DocKind| pl_store::catalogue::DocRow {
                        id: pl_format::ids::DocId(uuid::Uuid::from_u128(n)), index_hash: pl_format::ids::Hash::of(&n.to_le_bytes()), name: pl_format::ids::DocName::new(format!("Folder {n}")),
                        parent, kind, file_type: pl_format::json::FileType::Unknown, pinned: false, deleted: false, page_count: 0, size_bytes: 0,
                        created_ms: None, modified_ms: None, last_opened_ms: None, tags: vec![], page_tags: vec![],
                        state: pl_store::catalogue::DocState::Ready, is_new: false, retry: None,
                    };
                    let mut docs: Vec<pl_store::catalogue::DocRow> = (1..=1000u128).map(|n| doc(n, pl_format::json::Parent::Root, pl_format::json::DocKind::Document)).collect();
                    for n in 1..=8u128 {
                        let parent = if n == 1 { pl_format::json::Parent::Root } else { pl_format::json::Parent::Folder(pl_format::ids::DocId(uuid::Uuid::from_u128(2000 + n - 1))) };
                        docs.push(doc(2000 + n, parent, pl_format::json::DocKind::Collection));
                    }
                    docs.sort_by_key(|d| d.id);
                    let snapshot = pl_store::catalogue::CatalogueSnapshot { generation: 1, root_hash: None, docs, last_full_sync_ms: Some(1) };
                    (snapshot, pl_format::ids::DocId(uuid::Uuid::from_u128(2008)))
                },
                run: |p: &(pl_store::catalogue::CatalogueSnapshot, pl_format::ids::DocId)| pl_logic::logic::library::parent_folder(&p.0, &p.1),
            }
            library_details => pl_logic::logic::library::details {
                setup: {
                    let doc = |n: u128, parent: pl_format::json::Parent, kind: pl_format::json::DocKind| pl_store::catalogue::DocRow {
                        id: pl_format::ids::DocId(uuid::Uuid::from_u128(n)), index_hash: pl_format::ids::Hash::of(&n.to_le_bytes()), name: pl_format::ids::DocName::new(format!("Item {n}")),
                        parent, kind, file_type: pl_format::json::FileType::Pdf, pinned: true, deleted: false, page_count: 40, size_bytes: 123_456,
                        created_ms: Some(1), modified_ms: Some(2), last_opened_ms: Some(3), tags: vec!["work".to_owned(), "ideas".to_owned()], page_tags: vec![],
                        state: pl_store::catalogue::DocState::Ready, is_new: false, retry: None,
                    };
                    let mut docs: Vec<pl_store::catalogue::DocRow> = (1..=1000u128).map(|n| doc(n, pl_format::json::Parent::Root, pl_format::json::DocKind::Document)).collect();
                    for n in 1..=8u128 {
                        let parent = if n == 1 { pl_format::json::Parent::Root } else { pl_format::json::Parent::Folder(pl_format::ids::DocId(uuid::Uuid::from_u128(2000 + n - 1))) };
                        docs.push(doc(2000 + n, parent, pl_format::json::DocKind::Collection));
                    }
                    docs.push(doc(3000, pl_format::json::Parent::Folder(pl_format::ids::DocId(uuid::Uuid::from_u128(2008))), pl_format::json::DocKind::Document));
                    docs.sort_by_key(|d| d.id);
                    let snapshot = pl_store::catalogue::CatalogueSnapshot { generation: 1, root_hash: None, docs, last_full_sync_ms: Some(1) };
                    (snapshot, pl_format::ids::DocId(uuid::Uuid::from_u128(3000)))
                },
                run: |p: &(pl_store::catalogue::CatalogueSnapshot, pl_format::ids::DocId)| pl_logic::logic::library::details(&p.0, &p.1),
            }
            thumbs_width_bucket => pl_logic::logic::thumbs::width_bucket {
                setup: 300_u32,
                run: |px: u32| pl_logic::logic::thumbs::width_bucket(px),
            }
            thumbs_thumb_url => pl_logic::logic::thumbs::thumb_url {
                setup: (pl_format::ids::DocId(uuid::Uuid::from_u128(0x1111_1111_2222_4333_8444_5555_5555_5555)), pl_format::ids::PageId(uuid::Uuid::from_u128(7))),
                run: |p: &(pl_format::ids::DocId, pl_format::ids::PageId)| pl_logic::logic::thumbs::thumb_url(&p.0, Some(&p.1), 240),
            }
            thumbs_thumb_url_rev => pl_logic::logic::thumbs::thumb_url_rev {
                setup: pl_format::ids::DocId(uuid::Uuid::from_u128(0x1111_1111_2222_4333_8444_5555_5555_5555)),
                run: |doc: &pl_format::ids::DocId| pl_logic::logic::thumbs::thumb_url_rev(doc, None, 240, 3),
            }
            thumbs_parse_thumb_id => pl_logic::logic::thumbs::parse_thumb_id {
                setup: "11111111-2222-4333-8444-555555555555/aaaaaaaa-0000-4000-8000-000000000001/256/3".to_owned(),
                run: |id: &String| pl_logic::logic::thumbs::parse_thumb_id(id),
            }
            thumbs_cover_page => pl_logic::logic::thumbs::cover_page {
                setup: {
                    let entries: Vec<String> = (0..100).map(|i| format!(r#"{{"id":"aaaaaaaa-0000-4000-8000-{i:012}","idx":{{"timestamp":"1:2","value":"b{i:03}"}}}}"#)).collect();
                    let content = format!(r#"{{"fileType":"notebook","cPages":{{"pages":[{}]}}}}"#, entries.join(","));
                    let content = pl_format::json::Content::parse(content.as_bytes()).expect("a synthetic .content");
                    let metadata = pl_format::json::Metadata::parse(br#"{"lastOpenedPage":42,"type":"DocumentType","visibleName":"Synthetic"}"#).expect("a synthetic .metadata");
                    (content, metadata)
                },
                run: |p: &(pl_format::json::Content, pl_format::json::Metadata)| pl_logic::logic::thumbs::cover_page(&p.0, Some(&p.1)),
            }
            thumbs_placed_assets => pl_logic::logic::thumbs::placed_assets {
                setup: pl_format::fixtures::image_page(5),
                run: |rm: &Vec<u8>| pl_logic::logic::thumbs::placed_assets(rm),
            }
            thumbs_image_asset_id => pl_logic::logic::thumbs::image_asset_id {
                setup: (pl_format::ids::DocId(uuid::Uuid::from_u128(0x1111_1111_2222_4333_8444_5555_5555_5555)), "11111111-2222-4333-8444-555555555555/aaaaaaaa-0000-4000-8000-000000000001/bbbbbbbb-0000-4000-8000-000000000002.png".to_owned()),
                run: |p: &(pl_format::ids::DocId, String)| pl_logic::logic::thumbs::image_asset_id(&p.0, &p.1),
            }
            thumbs_retry_wait => pl_logic::logic::thumbs::ThumbRetry::wait {
                setup: pl_logic::logic::thumbs::ThumbRetry::default(),
                run: |r: &mut pl_logic::logic::thumbs::ThumbRetry| pl_logic::logic::thumbs::ThumbRetry::wait(r, pl_format::ids::DocId(uuid::Uuid::from_u128(1)), pl_logic::logic::thumbs::ThumbWait::Payload, 0),
            }
            thumbs_retry_delivered => pl_logic::logic::thumbs::ThumbRetry::delivered {
                setup: {
                    let mut retry = pl_logic::logic::thumbs::ThumbRetry::default();
                    retry.wait(pl_format::ids::DocId(uuid::Uuid::from_u128(1)), pl_logic::logic::thumbs::ThumbWait::Payload, 0);
                    (retry, pl_format::ids::DocId(uuid::Uuid::from_u128(1)))
                },
                run: |p: &mut (pl_logic::logic::thumbs::ThumbRetry, pl_format::ids::DocId)| pl_logic::logic::thumbs::ThumbRetry::delivered(&mut p.0, &p.1),
            }
            thumbs_retry_payload_ready => pl_logic::logic::thumbs::ThumbRetry::payload_ready {
                setup: {
                    let mut retry = pl_logic::logic::thumbs::ThumbRetry::default();
                    retry.wait(pl_format::ids::DocId(uuid::Uuid::from_u128(1)), pl_logic::logic::thumbs::ThumbWait::Payload, 0);
                    (retry, pl_format::ids::DocId(uuid::Uuid::from_u128(1)))
                },
                run: |p: &mut (pl_logic::logic::thumbs::ThumbRetry, pl_format::ids::DocId)| pl_logic::logic::thumbs::ThumbRetry::payload_ready(&mut p.0, &p.1),
            }
            thumbs_retry_info_ready => pl_logic::logic::thumbs::ThumbRetry::info_ready {
                setup: {
                    let pdf = pl_format::ids::Hash::of(b"pdf");
                    let mut retry = pl_logic::logic::thumbs::ThumbRetry::default();
                    for n in 0..100u128 {
                        let wait = if n % 2 == 0 { pl_logic::logic::thumbs::ThumbWait::Info(pdf) } else { pl_logic::logic::thumbs::ThumbWait::Payload };
                        retry.wait(pl_format::ids::DocId(uuid::Uuid::from_u128(n)), wait, 0);
                    }
                    (retry, pdf)
                },
                run: |p: &mut (pl_logic::logic::thumbs::ThumbRetry, pl_format::ids::Hash)| pl_logic::logic::thumbs::ThumbRetry::info_ready(&mut p.0, &p.1),
            }
            thumbs_retry_refresh => pl_logic::logic::thumbs::ThumbRetry::refresh {
                setup: {
                    let mut retry = pl_logic::logic::thumbs::ThumbRetry::default();
                    for n in 0..100u128 {
                        retry.wait(pl_format::ids::DocId(uuid::Uuid::from_u128(n)), pl_logic::logic::thumbs::ThumbWait::Info(pl_format::ids::Hash::of(&n.to_le_bytes())), 0);
                    }
                    retry
                },
                run: |r: &mut pl_logic::logic::thumbs::ThumbRetry| pl_logic::logic::thumbs::ThumbRetry::refresh(r, pl_logic::logic::thumbs::INFO_RETRY_MS),
            }
            thumbs_retry_revision => pl_logic::logic::thumbs::ThumbRetry::revision {
                setup: {
                    let mut retry = pl_logic::logic::thumbs::ThumbRetry::default();
                    retry.wait(pl_format::ids::DocId(uuid::Uuid::from_u128(1)), pl_logic::logic::thumbs::ThumbWait::Payload, 0);
                    retry.payload_ready(&pl_format::ids::DocId(uuid::Uuid::from_u128(1)));
                    (retry, pl_format::ids::DocId(uuid::Uuid::from_u128(1)))
                },
                run: |p: &(pl_logic::logic::thumbs::ThumbRetry, pl_format::ids::DocId)| pl_logic::logic::thumbs::ThumbRetry::revision(&p.0, &p.1),
            }
            thumbs_retry_stamp => pl_logic::logic::thumbs::ThumbRetry::stamp {
                setup: pl_logic::logic::thumbs::ThumbRetry::default(),
                run: |r: &mut pl_logic::logic::thumbs::ThumbRetry| pl_logic::logic::thumbs::ThumbRetry::stamp(r, pl_format::ids::DocId(uuid::Uuid::from_u128(1)), pl_format::ids::Hash::of(b"index")),
            }
            thumbs_retry_content_changed => pl_logic::logic::thumbs::ThumbRetry::content_changed {
                setup: {
                    let doc = |n: u128| pl_store::catalogue::DocRow {
                        id: pl_format::ids::DocId(uuid::Uuid::from_u128(n)), index_hash: pl_format::ids::Hash::of(&n.to_le_bytes()), name: pl_format::ids::DocName::new("Synthetic"),
                        parent: pl_format::json::Parent::Root, kind: pl_format::json::DocKind::Document, file_type: pl_format::json::FileType::Notebook, pinned: false, deleted: false,
                        page_count: 1, size_bytes: 1, created_ms: None, modified_ms: None, last_opened_ms: None, tags: vec![], page_tags: vec![],
                        state: pl_store::catalogue::DocState::Ready, is_new: false, retry: None,
                    };
                    let mut docs: Vec<pl_store::catalogue::DocRow> = (0..1000u128).map(doc).collect();
                    docs.sort_by_key(|d| d.id);
                    let mut retry = pl_logic::logic::thumbs::ThumbRetry::default();
                    for n in 0..100u128 {
                        let stamp = if n % 10 == 0 { pl_format::ids::Hash::of(b"old") } else { pl_format::ids::Hash::of(&n.to_le_bytes()) };
                        retry.stamp(pl_format::ids::DocId(uuid::Uuid::from_u128(n)), stamp);
                    }
                    (retry, pl_store::catalogue::CatalogueSnapshot { generation: 1, root_hash: None, docs, last_full_sync_ms: Some(1) })
                },
                run: |p: &mut (pl_logic::logic::thumbs::ThumbRetry, pl_store::catalogue::CatalogueSnapshot)| pl_logic::logic::thumbs::ThumbRetry::content_changed(&mut p.0, &p.1),
            }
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
                // Input built once in a static (CA38): the run returns the borrowed `Option` itself.
                setup: { static I: std::sync::OnceLock<(Vec<pl_store::catalogue::FileRow>, uuid::Uuid)> = std::sync::OnceLock::new(); I.get_or_init(|| ((0..110_u32).map(|k| pl_store::catalogue::FileRow { name: if k < 100 { format!("doc/{k:036}.rm") } else { format!("doc/page/{}.png", uuid::Uuid::from_u128(u128::from(k)).hyphenated()) }, hash: pl_format::ids::Hash::of(&k.to_le_bytes()), size: 1, cached: true }).collect::<Vec<pl_store::catalogue::FileRow>>(), uuid::Uuid::from_u128(109))) },
                run: |input: &'static (Vec<pl_store::catalogue::FileRow>, uuid::Uuid)| pl_logic::logic::canvas::asset_file(&input.0, input.1.as_bytes()),
            }
            // --- end e11 ---
            // --- e12: typed text ---
            textstyle_style_of => pl_logic::logic::textstyle::style_of {
                setup: pl_format::rm::scene::ParagraphStyle::Checkbox { level: 1, checked: true },
                run: |p: &pl_format::rm::scene::ParagraphStyle| pl_logic::logic::textstyle::style_of(p),
            }
            textstyle_style => pl_logic::logic::textstyle::style {
                setup: pl_logic::logic::textstyle::StyleCode::Numbered,
                run: |code: pl_logic::logic::textstyle::StyleCode| pl_logic::logic::textstyle::style(code),
            }
            textstyle_face_code => pl_logic::logic::textstyle::face_code {
                setup: pl_logic::logic::textstyle::StyleCode::Subheading2,
                run: |code: pl_logic::logic::textstyle::StyleCode| pl_logic::logic::textstyle::face_code(code, false, true),
            }
            textstyle_face_of => pl_logic::logic::textstyle::face_of {
                setup: 5_u8,
                run: |code: u8| pl_logic::logic::textstyle::face_of(code),
            }
            // The typed-text fixture (every style, bold and italic runs, an inserted run, one
            // anchored group): its scene borrows its file, so both live in statics built in setup.
            textstyle_block_of => pl_logic::logic::textstyle::block_of {
                setup: {
                    static F: std::sync::OnceLock<Result<pl_format::rm::file::RmFile, pl_format::ids::FormatError>> = std::sync::OnceLock::new();
                    static I: std::sync::OnceLock<(pl_format::rm::scene::SceneView<'static>, Vec<pl_render::ink::AnchoredGroup>)> = std::sync::OnceLock::new();
                    I.get_or_init(|| { let scene = F.get_or_init(|| pl_format::rm::file::RmFile::parse(&pl_format::fixtures::typed_text_page(3))).as_ref().expect("the fixture parses").scene().expect("its scene"); let groups = pl_render::ink::tessellate_page(&scene, &pl_render::pens::PenRegistry::builtin(), 0.25, 1).anchored; (scene, groups) })
                },
                run: |input: &'static (pl_format::rm::scene::SceneView<'static>, Vec<pl_render::ink::AnchoredGroup>)| input.0.text().map(|t| pl_logic::logic::textstyle::block_of(t, &input.1)),
            }
            textstyle_char_position => pl_logic::logic::textstyle::char_position {
                // The last character of the last paragraph: every run is passed first.
                setup: {
                    static F: std::sync::OnceLock<Result<pl_format::rm::file::RmFile, pl_format::ids::FormatError>> = std::sync::OnceLock::new();
                    static I: std::sync::OnceLock<(pl_format::rm::scene::SceneView<'static>, pl_format::crdt::CrdtId)> = std::sync::OnceLock::new();
                    I.get_or_init(|| { let scene = F.get_or_init(|| pl_format::rm::file::RmFile::parse(&pl_format::fixtures::typed_text_page(3))).as_ref().expect("the fixture parses").scene().expect("its scene"); let last = scene.text().and_then(|t| t.paragraphs.last()).and_then(|p| p.runs.last()).map(|r| pl_format::crdt::CrdtId { author: r.first_id().author, counter: r.first_id().counter + r.text().chars().count() as u64 - 1 }).expect("a last run"); (scene, last) })
                },
                run: |input: &'static (pl_format::rm::scene::SceneView<'static>, pl_format::crdt::CrdtId)| input.0.text().and_then(|t| pl_logic::logic::textstyle::char_position(t, input.1)),
            }
            // --- end e12 ---
            // --- e13: canvas input ---
            // --- end e13 ---
            // --- e15: export ---
            // --- end e15 ---
        }
    };
}
