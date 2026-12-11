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
            find_start_2400 => pl_logic::logic::find::FindState::start {
                setup: (),
                run: |unit: ()| { let () = unit; pl_logic::logic::find::FindState::start("word", false, 1200, &pl_logic::logic::find::PageSource::Pdf, 2400, 1) },
            }
            find_on_hits_2400 => pl_logic::logic::find::FindState::on_hits {
                // Step 1's scale test: every page of a 2,400-page PDF answered, each answer issuing the next request.
                setup: {
                    let (state, cmds) = pl_logic::logic::find::FindState::start("word", false, 1200, &pl_logic::logic::find::PageSource::Pdf, 2400, 1);
                    let pending: std::collections::VecDeque<u32> = cmds.iter().map(|c| match c { pl_logic::logic::find::FindCmd::SearchPdf { page, .. } | pl_logic::logic::find::FindCmd::SearchText { page, .. } => *page }).collect();
                    (state, pending)
                },
                run: |p: &mut (pl_logic::logic::find::FindState, std::collections::VecDeque<u32>)| {
                    while let Some(page) = p.1.pop_front() {
                        let more = pl_logic::logic::find::FindState::on_hits(&mut p.0, page, u32::from(page % 100 == 0), false, 1, &pl_logic::logic::find::PageSource::Pdf);
                        p.1.extend(more.iter().map(|c| match c { pl_logic::logic::find::FindCmd::SearchPdf { page, .. } | pl_logic::logic::find::FindCmd::SearchText { page, .. } => *page }));
                    }
                    assert_eq!(p.0.count(), 24);
                },
            }
            find_on_page_error => pl_logic::logic::find::FindState::on_page_error {
                setup: pl_logic::logic::find::FindState::start("word", false, 3, &pl_logic::logic::find::PageSource::Pdf, 90, 1).0,
                run: |s: &mut pl_logic::logic::find::FindState| pl_logic::logic::find::FindState::on_page_error(s, 3, &pl_logic::logic::find::PageSource::Pdf),
            }
            find_reissue => pl_logic::logic::find::FindState::reissue {
                setup: { let mut s = pl_logic::logic::find::FindState::start("word", false, 0, &pl_logic::logic::find::PageSource::Pdf, 90, 1).0; let _ = s.reissue(1_000, false); s },
                run: |s: &mut pl_logic::logic::find::FindState| pl_logic::logic::find::FindState::reissue(s, 1_000 + pl_logic::logic::find::STALE_MS, false),
            }
            find_truncated => pl_logic::logic::find::FindState::truncated {
                setup: { let (mut s, _) = pl_logic::logic::find::FindState::start("word", false, 0, &pl_logic::logic::find::PageSource::Pdf, 1, 1); let _ = s.on_hits(0, 512, true, 1, &pl_logic::logic::find::PageSource::Pdf); s },
                run: |s: &pl_logic::logic::find::FindState| pl_logic::logic::find::FindState::truncated(s),
            }
            find_count => pl_logic::logic::find::FindState::count {
                setup: { let (mut s, _) = pl_logic::logic::find::FindState::start("word", false, 0, &pl_logic::logic::find::PageSource::Pdf, 4, 1); for page in 0..4 { let _ = s.on_hits(page, page, false, 1, &pl_logic::logic::find::PageSource::Pdf); } s },
                run: |s: &pl_logic::logic::find::FindState| pl_logic::logic::find::FindState::count(s),
            }
            find_index => pl_logic::logic::find::FindState::index {
                setup: { let (mut s, _) = pl_logic::logic::find::FindState::start("word", false, 600, &pl_logic::logic::find::PageSource::Pdf, 1000, 1); for _ in 0..8 { let _ = s.reissue(0, true); } for page in 600..608 { let _ = s.on_hits(page, 2, false, 1, &pl_logic::logic::find::PageSource::Pdf); } for _ in 0..5 { s.next(); } s },
                run: |s: &pl_logic::logic::find::FindState| pl_logic::logic::find::FindState::index(s),
            }
            find_next => pl_logic::logic::find::FindState::next {
                setup: { let (mut s, _) = pl_logic::logic::find::FindState::start("word", false, 0, &pl_logic::logic::find::PageSource::Pdf, 4, 1); for page in 0..4 { let _ = s.on_hits(page, 1, false, 1, &pl_logic::logic::find::PageSource::Pdf); } s },
                run: |s: &mut pl_logic::logic::find::FindState| pl_logic::logic::find::FindState::next(s),
            }
            find_prev => pl_logic::logic::find::FindState::prev {
                setup: { let (mut s, _) = pl_logic::logic::find::FindState::start("word", false, 0, &pl_logic::logic::find::PageSource::Pdf, 4, 1); for page in 0..4 { let _ = s.on_hits(page, 1, false, 1, &pl_logic::logic::find::PageSource::Pdf); } s },
                run: |s: &mut pl_logic::logic::find::FindState| pl_logic::logic::find::FindState::prev(s),
            }
            find_scanning => pl_logic::logic::find::FindState::scanning {
                setup: pl_logic::logic::find::FindState::start("word", false, 1200, &pl_logic::logic::find::PageSource::Pdf, 2400, 1).0,
                run: |s: &pl_logic::logic::find::FindState| pl_logic::logic::find::FindState::scanning(s),
            }
            find_epoch => pl_logic::logic::find::FindState::epoch {
                setup: pl_logic::logic::find::FindState::start("word", false, 0, &pl_logic::logic::find::PageSource::Pdf, 9, 7).0,
                run: |s: &pl_logic::logic::find::FindState| pl_logic::logic::find::FindState::epoch(s),
            }
            session_open_state_as_str => pl_logic::logic::session::OpenState::as_str {
                setup: pl_logic::logic::session::OpenState::Downloading { done: 1, total: 3 },
                run: |s: &pl_logic::logic::session::OpenState| pl_logic::logic::session::OpenState::as_str(s),
            }
            session_needs => pl_logic::logic::session::needs {
                setup: { let page = pl_format::ids::PageId(uuid::Uuid::from_u128(7)); let file = |name: String| pl_store::catalogue::FileRow { hash: pl_format::ids::Hash::of(name.as_bytes()), name, size: 10, cached: true }; let doc = "11111111-2222-4333-8444-555555555555"; (vec![file(format!("{doc}.content")), file(format!("{doc}.metadata")), file(format!("{doc}.pdf")), file(format!("{doc}/{}.rm", page.0.hyphenated()))], page) },
                run: |p: &(Vec<pl_store::catalogue::FileRow>, pl_format::ids::PageId)| pl_logic::logic::session::needs(&pl_store::catalogue::DocState::Ready, &p.0, Some(p.1)),
            }
            session_open_flow_start => pl_logic::logic::session::OpenFlow::start {
                setup: { let page = pl_format::ids::PageId(uuid::Uuid::from_u128(7)); let file = |name: String| pl_store::catalogue::FileRow { hash: pl_format::ids::Hash::of(name.as_bytes()), name, size: 10, cached: true }; let doc = "11111111-2222-4333-8444-555555555555"; (vec![file(format!("{doc}.content")), file(format!("{doc}.metadata")), file(format!("{doc}.pdf")), file(format!("{doc}/{}.rm", page.0.hyphenated()))], page) },
                run: |p: &(Vec<pl_store::catalogue::FileRow>, pl_format::ids::PageId)| pl_logic::logic::session::OpenFlow::start(&pl_store::catalogue::DocState::Ready, pl_format::json::FileType::Pdf, &p.0, Some(p.1)),
            }
            session_open_flow_on_payload_ready => pl_logic::logic::session::OpenFlow::on_payload_ready {
                setup: {
                    let (mut files, page) = { let page = pl_format::ids::PageId(uuid::Uuid::from_u128(7)); let file = |name: String| pl_store::catalogue::FileRow { hash: pl_format::ids::Hash::of(name.as_bytes()), name, size: 10, cached: true }; let doc = "11111111-2222-4333-8444-555555555555"; (vec![file(format!("{doc}.content")), file(format!("{doc}.metadata")), file(format!("{doc}.pdf")), file(format!("{doc}/{}.rm", page.0.hyphenated()))], page) };
                    for f in &mut files { f.cached = false; }
                    let (flow, _) = pl_logic::logic::session::OpenFlow::start(&pl_store::catalogue::DocState::MetadataOnly, pl_format::json::FileType::Pdf, &files, Some(page));
                    for f in &mut files { f.cached = true; }
                    (flow, files)
                },
                run: |p: &mut (pl_logic::logic::session::OpenFlow, Vec<pl_store::catalogue::FileRow>)| pl_logic::logic::session::OpenFlow::on_payload_ready(&mut p.0, &p.1),
            }
            session_open_flow_on_payload_failed => pl_logic::logic::session::OpenFlow::on_payload_failed {
                setup: { let (mut files, page) = { let page = pl_format::ids::PageId(uuid::Uuid::from_u128(7)); let file = |name: String| pl_store::catalogue::FileRow { hash: pl_format::ids::Hash::of(name.as_bytes()), name, size: 10, cached: true }; let doc = "11111111-2222-4333-8444-555555555555"; (vec![file(format!("{doc}.content")), file(format!("{doc}.metadata")), file(format!("{doc}.pdf")), file(format!("{doc}/{}.rm", page.0.hyphenated()))], page) }; for f in &mut files { f.cached = false; } pl_logic::logic::session::OpenFlow::start(&pl_store::catalogue::DocState::MetadataOnly, pl_format::json::FileType::Pdf, &files, Some(page)).0 },
                run: |f: &mut pl_logic::logic::session::OpenFlow| pl_logic::logic::session::OpenFlow::on_payload_failed(f, true),
            }
            session_open_flow_on_info => pl_logic::logic::session::OpenFlow::on_info {
                setup: {
                    let (files, page) = { let page = pl_format::ids::PageId(uuid::Uuid::from_u128(7)); let file = |name: String| pl_store::catalogue::FileRow { hash: pl_format::ids::Hash::of(name.as_bytes()), name, size: 10, cached: true }; let doc = "11111111-2222-4333-8444-555555555555"; (vec![file(format!("{doc}.content")), file(format!("{doc}.metadata")), file(format!("{doc}.pdf")), file(format!("{doc}/{}.rm", page.0.hyphenated()))], page) };
                    let flow = pl_logic::logic::session::OpenFlow::start(&pl_store::catalogue::DocState::Ready, pl_format::json::FileType::Pdf, &files, Some(page)).0;
                    (flow, Some(pl_render::geom::PdfInfo { pages: vec![pl_render::geom::PdfPageBox { crop_w_pt: 612.0, crop_h_pt: 792.0, rotate: 0 }; 100] }))
                },
                run: |p: &mut (pl_logic::logic::session::OpenFlow, Option<pl_render::geom::PdfInfo>)| pl_logic::logic::session::OpenFlow::on_info(&mut p.0, Ok(p.1.take().expect("the Info"))),
            }
            session_open_flow_on_needs_password => pl_logic::logic::session::OpenFlow::on_needs_password {
                setup: { let (files, page) = { let page = pl_format::ids::PageId(uuid::Uuid::from_u128(7)); let file = |name: String| pl_store::catalogue::FileRow { hash: pl_format::ids::Hash::of(name.as_bytes()), name, size: 10, cached: true }; let doc = "11111111-2222-4333-8444-555555555555"; (vec![file(format!("{doc}.content")), file(format!("{doc}.metadata")), file(format!("{doc}.pdf")), file(format!("{doc}/{}.rm", page.0.hyphenated()))], page) }; pl_logic::logic::session::OpenFlow::start(&pl_store::catalogue::DocState::Ready, pl_format::json::FileType::Pdf, &files, Some(page)).0 },
                run: |f: &mut pl_logic::logic::session::OpenFlow| pl_logic::logic::session::OpenFlow::on_needs_password(f),
            }
            session_open_flow_submit_password => pl_logic::logic::session::OpenFlow::submit_password {
                setup: {
                    let (files, page) = { let page = pl_format::ids::PageId(uuid::Uuid::from_u128(7)); let file = |name: String| pl_store::catalogue::FileRow { hash: pl_format::ids::Hash::of(name.as_bytes()), name, size: 10, cached: true }; let doc = "11111111-2222-4333-8444-555555555555"; (vec![file(format!("{doc}.content")), file(format!("{doc}.metadata")), file(format!("{doc}.pdf")), file(format!("{doc}/{}.rm", page.0.hyphenated()))], page) };
                    let mut flow = pl_logic::logic::session::OpenFlow::start(&pl_store::catalogue::DocState::Ready, pl_format::json::FileType::Pdf, &files, Some(page)).0;
                    let _ = flow.on_needs_password();
                    (flow, Some(zeroize::Zeroizing::new("open-sesame".to_owned())))
                },
                run: |p: &mut (pl_logic::logic::session::OpenFlow, Option<zeroize::Zeroizing<String>>)| pl_logic::logic::session::OpenFlow::submit_password(&mut p.0, p.1.take().expect("the password")),
            }
            session_open_flow_retry => pl_logic::logic::session::OpenFlow::retry {
                setup: {
                    let (mut files, page) = { let page = pl_format::ids::PageId(uuid::Uuid::from_u128(7)); let file = |name: String| pl_store::catalogue::FileRow { hash: pl_format::ids::Hash::of(name.as_bytes()), name, size: 10, cached: true }; let doc = "11111111-2222-4333-8444-555555555555"; (vec![file(format!("{doc}.content")), file(format!("{doc}.metadata")), file(format!("{doc}.pdf")), file(format!("{doc}/{}.rm", page.0.hyphenated()))], page) };
                    for f in &mut files { f.cached = false; }
                    let (mut flow, _) = pl_logic::logic::session::OpenFlow::start(&pl_store::catalogue::DocState::MetadataOnly, pl_format::json::FileType::Pdf, &files, Some(page));
                    let _ = flow.on_payload_failed(false);
                    (flow, files)
                },
                run: |p: &mut (pl_logic::logic::session::OpenFlow, Vec<pl_store::catalogue::FileRow>)| pl_logic::logic::session::OpenFlow::retry(&mut p.0, &p.1),
            }
            session_open_flow_state => pl_logic::logic::session::OpenFlow::state {
                // The result borrows the flow: a static input (pl-bench rule).
                setup: { static FLOW: std::sync::OnceLock<pl_logic::logic::session::OpenFlow> = std::sync::OnceLock::new(); FLOW.get_or_init(|| { let (files, page) = { let page = pl_format::ids::PageId(uuid::Uuid::from_u128(7)); let file = |name: String| pl_store::catalogue::FileRow { hash: pl_format::ids::Hash::of(name.as_bytes()), name, size: 10, cached: true }; let doc = "11111111-2222-4333-8444-555555555555"; (vec![file(format!("{doc}.content")), file(format!("{doc}.metadata")), file(format!("{doc}.pdf")), file(format!("{doc}/{}.rm", page.0.hyphenated()))], page) }; pl_logic::logic::session::OpenFlow::start(&pl_store::catalogue::DocState::Ready, pl_format::json::FileType::Pdf, &files, Some(page)).0 }) },
                run: |f: &'static pl_logic::logic::session::OpenFlow| pl_logic::logic::session::OpenFlow::state(f),
            }
            session_message_text => pl_logic::logic::session::message_text {
                setup: (),
                run: |unit: ()| { let () = unit; pl_logic::logic::session::message_text("keyringLocked") },
            }
            session_status_text => pl_logic::logic::session::status_text {
                setup: pl_logic::logic::session::SessionView { state: "ready", message: "searching", find_scanning: Some((1201, 2400)), ..pl_logic::logic::session::SessionView::default() },
                run: |v: &pl_logic::logic::session::SessionView| pl_logic::logic::session::status_text(v),
            }
            session_scanning_text => pl_logic::logic::session::scanning_text {
                setup: pl_logic::logic::session::SessionView { state: "ready", message: "searching", find_scanning: Some((1201, 2400)), ..pl_logic::logic::session::SessionView::default() },
                run: |v: &pl_logic::logic::session::SessionView| pl_logic::logic::session::scanning_text(v),
            }
            session_page_thumb_url => pl_logic::logic::session::page_thumb_url {
                setup: (pl_format::ids::DocId(uuid::Uuid::from_u128(0x1111_1111_2222_4333_8444_5555_5555_5555)), pl_format::ids::PageId(uuid::Uuid::from_u128(7))),
                run: |p: &(pl_format::ids::DocId, pl_format::ids::PageId)| pl_logic::logic::session::page_thumb_url(&p.0, &p.1, 3),
            }
            session_page_info => pl_logic::logic::session::page_info {
                setup: (pl_render::geom::PageDescriptor { doc: pl_render::geom::DocKey(1), page: pl_format::ids::PageId(uuid::Uuid::from_u128(7)), number: 3, geometry: pl_render::geom::PageGeometry::pdf_backed(2, &pl_render::geom::PdfPageBox { crop_w_pt: 612.0, crop_h_pt: 792.0, rotate: 0 }), rm: Some(pl_format::ids::Hash::of(b"rm")), template: Some("Blank".to_owned()), background: pl_render::geom::Background::Pdf { source: pl_format::ids::Hash::of(b"pdf"), page: 2 } }, vec!["work".to_owned(), "ideas".to_owned()]),
                run: |p: &(pl_render::geom::PageDescriptor, Vec<String>)| pl_logic::logic::session::page_info(&p.0, &p.1, false),
            }
            session_doc_info => pl_logic::logic::session::doc_info {
                setup: {
                    let row = pl_store::catalogue::DocRow {
                        id: pl_format::ids::DocId(uuid::Uuid::from_u128(1)), index_hash: pl_format::ids::Hash::of(b"index"), name: pl_format::ids::DocName::new("Synthetic book"),
                        parent: pl_format::json::Parent::Root, kind: pl_format::json::DocKind::Document, file_type: pl_format::json::FileType::Epub, pinned: false, deleted: false,
                        page_count: 40, size_bytes: 123_456, created_ms: Some(1), modified_ms: Some(2), last_opened_ms: Some(3), tags: vec!["work".to_owned()], page_tags: vec![],
                        state: pl_store::catalogue::DocState::Ready, is_new: false, retry: None,
                    };
                    let content = pl_format::json::Content::parse(br#"{"fileType":"epub","formatVersion":2,"documentMetadata":{"title":"Synthetic Book","authors":["A. Writer","B. Writer"]},"cPages":{"pages":[]}}"#).expect("a synthetic .content");
                    (row, content)
                },
                run: |p: &(pl_store::catalogue::DocRow, pl_format::json::Content)| pl_logic::logic::session::doc_info(&p.0, Some(&p.1), true),
            }
            session_layer_rows => pl_logic::logic::session::layer_rows {
                setup: (pl_render::geom::PageDescriptor { doc: pl_render::geom::DocKey(1), page: pl_format::ids::PageId(uuid::Uuid::from_u128(7)), number: 3, geometry: pl_render::geom::PageGeometry::pdf_backed(2, &pl_render::geom::PdfPageBox { crop_w_pt: 612.0, crop_h_pt: 792.0, rotate: 0 }), rm: Some(pl_format::ids::Hash::of(b"rm")), template: Some("Blank".to_owned()), background: pl_render::geom::Background::Pdf { source: pl_format::ids::Hash::of(b"pdf"), page: 2 } }, vec![("Layer 1".to_owned(), true), ("Layer 2".to_owned(), false)]),
                run: |p: &(pl_render::geom::PageDescriptor, Vec<(String, bool)>)| pl_logic::logic::session::layer_rows(&p.0, &p.1, true, true, pl_logic::logic::session::HIDE_TEXT),
            }
            session_toggle_layer => pl_logic::logic::session::toggle_layer {
                setup: pl_logic::logic::session::layer_rows(&pl_render::geom::PageDescriptor { doc: pl_render::geom::DocKey(1), page: pl_format::ids::PageId(uuid::Uuid::from_u128(7)), number: 3, geometry: pl_render::geom::PageGeometry::pdf_backed(2, &pl_render::geom::PdfPageBox { crop_w_pt: 612.0, crop_h_pt: 792.0, rotate: 0 }), rm: Some(pl_format::ids::Hash::of(b"rm")), template: Some("Blank".to_owned()), background: pl_render::geom::Background::Pdf { source: pl_format::ids::Hash::of(b"pdf"), page: 2 } }, &[("Layer 1".to_owned(), true)], true, true, 0),
                run: |rows: &Vec<pl_logic::logic::session::LayerRow>| pl_logic::logic::session::toggle_layer(rows, 2, false, 0),
            }
            session_resolve_methods => pl_logic::logic::session::resolve_methods::<fn(&str) -> Option<pl_format::ids::Hash>> {
                setup: { let mut desc = pl_render::geom::PageDescriptor { doc: pl_render::geom::DocKey(1), page: pl_format::ids::PageId(uuid::Uuid::from_u128(7)), number: 3, geometry: pl_render::geom::PageGeometry::pdf_backed(2, &pl_render::geom::PdfPageBox { crop_w_pt: 612.0, crop_h_pt: 792.0, rotate: 0 }), rm: Some(pl_format::ids::Hash::of(b"rm")), template: Some("Blank".to_owned()), background: pl_render::geom::Background::Pdf { source: pl_format::ids::Hash::of(b"pdf"), page: 2 } }; desc.template = Some("0b4bd1d6-5f2b-4b6b-9b1f-7d1c2b3a4e5f:p".to_owned()); (desc, pl_format::ids::Hash::of(b"template")) },
                run: |p: &(pl_render::geom::PageDescriptor, pl_format::ids::Hash)| pl_logic::logic::session::resolve_methods(&p.0, |_| Some(p.1)),
            }
            session_store_still_ours => pl_logic::logic::session::store_still_ours {
                setup: {
                    let paths = pl_store::paths::Paths::for_tests(std::path::Path::new("/nonexistent-paperline-bench"));
                    (paths.account_dir(&pl_store::paths::AccountKey::derive("https://sync.example.test", "reader")), paths.account_dir(&pl_store::paths::AccountKey::derive("https://sync.example.test", "writer")))
                },
                run: |p: &(pl_store::paths::AccountPaths, pl_store::paths::AccountPaths)| pl_logic::logic::session::store_still_ours(&p.0, Some(&p.1), true),
            }
            session_serial_jobs_new => pl_logic::logic::session::SerialJobs::new {
                setup: { static POOL: std::sync::OnceLock<std::sync::Arc<rayon::ThreadPool>> = std::sync::OnceLock::new(); std::sync::Arc::clone(POOL.get_or_init(|| std::sync::Arc::new(rayon::ThreadPoolBuilder::new().num_threads(1).build().expect("a pool")))) },
                run: |pool: std::sync::Arc<rayon::ThreadPool>| pl_logic::logic::session::SerialJobs::new(pool),
            }
            session_serial_jobs_submit => pl_logic::logic::session::SerialJobs::submit {
                // The job runs on the pool's thread: this measures the hand-off (queueing, one rayon spawn) only.
                setup: {
                    static POOL: std::sync::OnceLock<std::sync::Arc<rayon::ThreadPool>> = std::sync::OnceLock::new();
                    let pool = std::sync::Arc::clone(POOL.get_or_init(|| std::sync::Arc::new(rayon::ThreadPoolBuilder::new().num_threads(1).build().expect("a pool"))));
                    let job: Box<dyn FnOnce() + Send> = Box::new(|| {});
                    (pl_logic::logic::session::SerialJobs::new(pool), job)
                },
                run: |p: (pl_logic::logic::session::SerialJobs, Box<dyn FnOnce() + Send>)| { let (jobs, job) = p; pl_logic::logic::session::SerialJobs::submit(&jobs, job); jobs },
            }
            session_describe_2400 => pl_logic::logic::session::SessionDriver::open {
                // Index "Scale": a 2,400-page notebook described off the GUI thread (describe_job, on the CPU pool, is the
                // worker). Only its .content, .metadata and first page are cached: opening needs no other page.
                setup: {
                    static F: std::sync::OnceLock<(pl_store::catalogue::StoreHandle, std::sync::Arc<pl_store::blobs::BlobCache>, std::sync::Arc<rayon::ThreadPool>, pl_format::ids::DocId)> = std::sync::OnceLock::new();
                    let (store, blobs, cpu, doc) = F.get_or_init(|| {
                        let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("pl-logic-e10-describe-2400");
                        let _ = std::fs::remove_dir_all(&dir);
                        let paths = pl_store::paths::Paths::for_tests(&dir).account_dir(&pl_store::paths::AccountKey::derive("https://sync.example.test", "bench"));
                        // Through bindings: `cargo xtask bench-cases` refuses a worker case whose setup calls a function named like the
                        // case's (`open`), and these `open`s are the catalogue's and the blob cache's, not the driver's.
                        let (open_store, open_blobs): (fn(&pl_store::paths::AccountPaths) -> Result<pl_store::catalogue::StoreHandle, pl_store::error::StoreError>, fn(&std::path::Path) -> Result<pl_store::blobs::BlobCache, pl_store::error::StoreError>) = (pl_store::catalogue::StoreHandle::open, pl_store::blobs::BlobCache::open);
                        let store = open_store(&paths).expect("a catalogue");
                        let blobs = open_blobs(&paths.blobs).expect("a blob cache");
                        let d = pl_format::fixtures::notebook(47, 2400, &pl_format::fixtures::PageSpec { strokes: 1, points_per_stroke: 4, layers: 1, text: false, template: "P Lines medium" });
                        let content = d.files.iter().find(|(n, _)| n.ends_with(".content")).map(|(_, b)| pl_format::json::Content::parse(b).expect("a .content")).expect("a .content file");
                        let first = format!("/{}.rm", content.pages().first().expect("a first page").id.0.hyphenated());
                        let metadata = d.files.iter().find(|(n, _)| n.ends_with(".metadata")).map(|(_, b)| pl_store::catalogue::MetadataRows::from(&pl_format::json::Metadata::parse(b).expect("a .metadata")));
                        let files = d.files.iter().map(|(n, b)| { let h = pl_format::ids::Hash::of(b); if !n.ends_with(".rm") || n.ends_with(&first) { blobs.put_verified(&h, b).expect("a blob"); } pl_store::catalogue::FileRow { name: n.clone(), hash: h, size: b.len() as u64, cached: true } }).collect();
                        let upsert = pl_store::catalogue::DocUpsert { id: d.id, index_hash: pl_format::fixtures::doc_index(&d, pl_format::index::Schema::V3).0, files, metadata, content: Some(pl_store::catalogue::ContentRows::from(&content)), state: pl_store::catalogue::DocState::Ready, retry: None };
                        store.apply_generation(pl_store::catalogue::GenerationChange { root: pl_store::catalogue::RootRow { hash: None, generation: 1, schema: 3, fetched_ms: 1 }, upserts: vec![upsert], removed: vec![] }).expect("a generation");
                        (store, std::sync::Arc::new(blobs), std::sync::Arc::new(rayon::ThreadPoolBuilder::new().num_threads(1).build().expect("a CPU pool")), d.id)
                    });
                    pl_logic::logic::session::SessionDriver::new(*doc, pl_render::geom::DocKey(1), store.clone(), std::sync::Arc::clone(blobs), std::sync::Arc::clone(cpu))
                },
                run: |d: &mut pl_logic::logic::session::SessionDriver| { let cmds = pl_logic::logic::session::SessionDriver::open(d); assert_eq!(d.descriptors().len(), 2400); cmds },
                worker: "*::logic::session::describe_job",
            }
            session_driver_new => pl_logic::logic::session::SessionDriver::new {
                setup: {
                    static F: std::sync::OnceLock<(pl_store::catalogue::StoreHandle, std::sync::Arc<pl_store::blobs::BlobCache>, std::sync::Arc<rayon::ThreadPool>, Vec<pl_format::ids::DocId>)> = std::sync::OnceLock::new();
                    let (store, blobs, cpu, docs) = F.get_or_init(|| {
                        // A catalogue under the target directory (removed first, so a run never reads an earlier one's files):
                        // [0] a 3-page notebook with typed text and two layers, [1] a 3-page PDF document (its PDF bytes are a placeholder:
                        // no case opens them in MuPDF; its Info is synthetic), [2] a 2-page notebook whose
                        // pages are not downloaded.
                        let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("pl-logic-e10-driver-new");
                        let _ = std::fs::remove_dir_all(&dir);
                        let paths = pl_store::paths::Paths::for_tests(&dir).account_dir(&pl_store::paths::AccountKey::derive("https://sync.example.test", "bench"));
                        let store = pl_store::catalogue::StoreHandle::open(&paths).expect("a catalogue");
                        let blobs = pl_store::blobs::BlobCache::open(&paths.blobs).expect("a blob cache");
                        let spec = pl_format::fixtures::PageSpec { strokes: 4, points_per_stroke: 8, layers: 2, text: true, template: "P Lines medium" };
                        let docs = vec![pl_format::fixtures::notebook(5, 3, &spec), pl_format::fixtures::pdf_shell(6, b"%PDF-1.4\n% synthetic placeholder: no case opens it in MuPDF\n".to_vec(), 3, &[0]), pl_format::fixtures::notebook(7, 2, &spec)];
                        let upserts = docs.iter().enumerate().map(|(i, d)| pl_store::catalogue::DocUpsert {
                            id: d.id,
                            index_hash: pl_format::fixtures::doc_index(d, pl_format::index::Schema::V3).0,
                            files: d.files.iter().map(|(n, b)| { let h = pl_format::ids::Hash::of(b); if i != 2 || !n.ends_with(".rm") { blobs.put_verified(&h, b).expect("a blob"); } pl_store::catalogue::FileRow { name: n.clone(), hash: h, size: b.len() as u64, cached: true } }).collect(),
                            metadata: d.files.iter().find(|(n, _)| n.ends_with(".metadata")).map(|(_, b)| pl_store::catalogue::MetadataRows::from(&pl_format::json::Metadata::parse(b).expect("a .metadata"))),
                            content: d.files.iter().find(|(n, _)| n.ends_with(".content")).map(|(_, b)| pl_store::catalogue::ContentRows::from(&pl_format::json::Content::parse(b).expect("a .content"))),
                            state: pl_store::catalogue::DocState::Ready, retry: None,
                        }).collect();
                        store.apply_generation(pl_store::catalogue::GenerationChange { root: pl_store::catalogue::RootRow { hash: None, generation: 1, schema: 3, fetched_ms: 1 }, upserts, removed: vec![] }).expect("a generation");
                        (store, std::sync::Arc::new(blobs), std::sync::Arc::new(rayon::ThreadPoolBuilder::new().num_threads(1).build().expect("a CPU pool")), docs.iter().map(|d| d.id).collect())
                    });

                    (docs[0], store.clone(), std::sync::Arc::clone(blobs), std::sync::Arc::clone(cpu))
                },
                run: |p: (pl_format::ids::DocId, pl_store::catalogue::StoreHandle, std::sync::Arc<pl_store::blobs::BlobCache>, std::sync::Arc<rayon::ThreadPool>)| pl_logic::logic::session::SessionDriver::new(p.0, pl_render::geom::DocKey(1), p.1, p.2, p.3),
            }
            session_on_render_info => pl_logic::logic::session::SessionDriver::on_render {
                // The PDF's Info answers: the pages are described (on the CPU pool) and the local open recorded (on the
                // catalogue's writer); this measures the calling thread's share: the hand-off to both and the view's state.
                setup: {
                    static F: std::sync::OnceLock<(pl_store::catalogue::StoreHandle, std::sync::Arc<pl_store::blobs::BlobCache>, std::sync::Arc<rayon::ThreadPool>, Vec<pl_format::ids::DocId>)> = std::sync::OnceLock::new();
                    let (store, blobs, cpu, docs) = F.get_or_init(|| {
                        // A catalogue under the target directory (removed first, so a run never reads an earlier one's files):
                        // [0] a 3-page notebook with typed text and two layers, [1] a 3-page PDF document (its PDF bytes are a placeholder:
                        // no case opens them in MuPDF; its Info is synthetic), [2] a 2-page notebook whose
                        // pages are not downloaded.
                        let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("pl-logic-e10-on-render-info");
                        let _ = std::fs::remove_dir_all(&dir);
                        let paths = pl_store::paths::Paths::for_tests(&dir).account_dir(&pl_store::paths::AccountKey::derive("https://sync.example.test", "bench"));
                        let store = pl_store::catalogue::StoreHandle::open(&paths).expect("a catalogue");
                        let blobs = pl_store::blobs::BlobCache::open(&paths.blobs).expect("a blob cache");
                        let spec = pl_format::fixtures::PageSpec { strokes: 4, points_per_stroke: 8, layers: 2, text: true, template: "P Lines medium" };
                        let docs = vec![pl_format::fixtures::notebook(5, 3, &spec), pl_format::fixtures::pdf_shell(6, b"%PDF-1.4\n% synthetic placeholder: no case opens it in MuPDF\n".to_vec(), 3, &[0]), pl_format::fixtures::notebook(7, 2, &spec)];
                        let upserts = docs.iter().enumerate().map(|(i, d)| pl_store::catalogue::DocUpsert {
                            id: d.id,
                            index_hash: pl_format::fixtures::doc_index(d, pl_format::index::Schema::V3).0,
                            files: d.files.iter().map(|(n, b)| { let h = pl_format::ids::Hash::of(b); if i != 2 || !n.ends_with(".rm") { blobs.put_verified(&h, b).expect("a blob"); } pl_store::catalogue::FileRow { name: n.clone(), hash: h, size: b.len() as u64, cached: true } }).collect(),
                            metadata: d.files.iter().find(|(n, _)| n.ends_with(".metadata")).map(|(_, b)| pl_store::catalogue::MetadataRows::from(&pl_format::json::Metadata::parse(b).expect("a .metadata"))),
                            content: d.files.iter().find(|(n, _)| n.ends_with(".content")).map(|(_, b)| pl_store::catalogue::ContentRows::from(&pl_format::json::Content::parse(b).expect("a .content"))),
                            state: pl_store::catalogue::DocState::Ready, retry: None,
                        }).collect();
                        store.apply_generation(pl_store::catalogue::GenerationChange { root: pl_store::catalogue::RootRow { hash: None, generation: 1, schema: 3, fetched_ms: 1 }, upserts, removed: vec![] }).expect("a generation");
                        (store, std::sync::Arc::new(blobs), std::sync::Arc::new(rayon::ThreadPoolBuilder::new().num_threads(1).build().expect("a CPU pool")), docs.iter().map(|d| d.id).collect())
                    });

                    let mut d = pl_logic::logic::session::SessionDriver::new(docs[1], pl_render::geom::DocKey(1), store.clone(), std::sync::Arc::clone(blobs), std::sync::Arc::clone(cpu));
                    let _ = d.open();
                    (d, Some(pl_render::pool::RenderEvent::Info { doc: pl_render::geom::DocKey(1), info: Ok(pl_render::geom::PdfInfo { pages: vec![pl_render::geom::PdfPageBox { crop_w_pt: 612.0, crop_h_pt: 792.0, rotate: 0 }; 3] }) }))
                },
                run: |p: &mut (pl_logic::logic::session::SessionDriver, Option<pl_render::pool::RenderEvent>)| pl_logic::logic::session::SessionDriver::on_render(&mut p.0, p.1.take().expect("the Info")),
            }
            session_on_page_error => pl_logic::logic::session::SessionDriver::on_page_error {
                setup: {
                    static F: std::sync::OnceLock<(pl_store::catalogue::StoreHandle, std::sync::Arc<pl_store::blobs::BlobCache>, std::sync::Arc<rayon::ThreadPool>, Vec<pl_format::ids::DocId>)> = std::sync::OnceLock::new();
                    let (store, blobs, cpu, docs) = F.get_or_init(|| {
                        // A catalogue under the target directory (removed first, so a run never reads an earlier one's files):
                        // [0] a 3-page notebook with typed text and two layers, [1] a 3-page PDF document (its PDF bytes are a placeholder:
                        // no case opens them in MuPDF; its Info is synthetic), [2] a 2-page notebook whose
                        // pages are not downloaded.
                        let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("pl-logic-e10-on-page-error");
                        let _ = std::fs::remove_dir_all(&dir);
                        let paths = pl_store::paths::Paths::for_tests(&dir).account_dir(&pl_store::paths::AccountKey::derive("https://sync.example.test", "bench"));
                        let store = pl_store::catalogue::StoreHandle::open(&paths).expect("a catalogue");
                        let blobs = pl_store::blobs::BlobCache::open(&paths.blobs).expect("a blob cache");
                        let spec = pl_format::fixtures::PageSpec { strokes: 4, points_per_stroke: 8, layers: 2, text: true, template: "P Lines medium" };
                        let docs = vec![pl_format::fixtures::notebook(5, 3, &spec), pl_format::fixtures::pdf_shell(6, b"%PDF-1.4\n% synthetic placeholder: no case opens it in MuPDF\n".to_vec(), 3, &[0]), pl_format::fixtures::notebook(7, 2, &spec)];
                        let upserts = docs.iter().enumerate().map(|(i, d)| pl_store::catalogue::DocUpsert {
                            id: d.id,
                            index_hash: pl_format::fixtures::doc_index(d, pl_format::index::Schema::V3).0,
                            files: d.files.iter().map(|(n, b)| { let h = pl_format::ids::Hash::of(b); if i != 2 || !n.ends_with(".rm") { blobs.put_verified(&h, b).expect("a blob"); } pl_store::catalogue::FileRow { name: n.clone(), hash: h, size: b.len() as u64, cached: true } }).collect(),
                            metadata: d.files.iter().find(|(n, _)| n.ends_with(".metadata")).map(|(_, b)| pl_store::catalogue::MetadataRows::from(&pl_format::json::Metadata::parse(b).expect("a .metadata"))),
                            content: d.files.iter().find(|(n, _)| n.ends_with(".content")).map(|(_, b)| pl_store::catalogue::ContentRows::from(&pl_format::json::Content::parse(b).expect("a .content"))),
                            state: pl_store::catalogue::DocState::Ready, retry: None,
                        }).collect();
                        store.apply_generation(pl_store::catalogue::GenerationChange { root: pl_store::catalogue::RootRow { hash: None, generation: 1, schema: 3, fetched_ms: 1 }, upserts, removed: vec![] }).expect("a generation");
                        (store, std::sync::Arc::new(blobs), std::sync::Arc::new(rayon::ThreadPoolBuilder::new().num_threads(1).build().expect("a CPU pool")), docs.iter().map(|d| d.id).collect())
                    });

                    let mut d = { let mut d = pl_logic::logic::session::SessionDriver::new(docs[1], pl_render::geom::DocKey(1), store.clone(), std::sync::Arc::clone(blobs), std::sync::Arc::clone(cpu)); let _ = d.open(); let _ = d.on_render(pl_render::pool::RenderEvent::Info { doc: pl_render::geom::DocKey(1), info: Ok(pl_render::geom::PdfInfo { pages: vec![pl_render::geom::PdfPageBox { crop_w_pt: 612.0, crop_h_pt: 792.0, rotate: 0 }; 3] }) }); d };
                    let _ = d.find("placeholder", false);
                    d
                },
                run: |d: &mut pl_logic::logic::session::SessionDriver| pl_logic::logic::session::SessionDriver::on_page_error(d, 0),
            }
            session_on_payload => pl_logic::logic::session::SessionDriver::on_payload {
                // A download that finished with the first page still missing: the files are read again and asked for again.
                setup: {
                    static F: std::sync::OnceLock<(pl_store::catalogue::StoreHandle, std::sync::Arc<pl_store::blobs::BlobCache>, std::sync::Arc<rayon::ThreadPool>, Vec<pl_format::ids::DocId>)> = std::sync::OnceLock::new();
                    let (store, blobs, cpu, docs) = F.get_or_init(|| {
                        // A catalogue under the target directory (removed first, so a run never reads an earlier one's files):
                        // [0] a 3-page notebook with typed text and two layers, [1] a 3-page PDF document (its PDF bytes are a placeholder:
                        // no case opens them in MuPDF; its Info is synthetic), [2] a 2-page notebook whose
                        // pages are not downloaded.
                        let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("pl-logic-e10-on-payload");
                        let _ = std::fs::remove_dir_all(&dir);
                        let paths = pl_store::paths::Paths::for_tests(&dir).account_dir(&pl_store::paths::AccountKey::derive("https://sync.example.test", "bench"));
                        let store = pl_store::catalogue::StoreHandle::open(&paths).expect("a catalogue");
                        let blobs = pl_store::blobs::BlobCache::open(&paths.blobs).expect("a blob cache");
                        let spec = pl_format::fixtures::PageSpec { strokes: 4, points_per_stroke: 8, layers: 2, text: true, template: "P Lines medium" };
                        let docs = vec![pl_format::fixtures::notebook(5, 3, &spec), pl_format::fixtures::pdf_shell(6, b"%PDF-1.4\n% synthetic placeholder: no case opens it in MuPDF\n".to_vec(), 3, &[0]), pl_format::fixtures::notebook(7, 2, &spec)];
                        let upserts = docs.iter().enumerate().map(|(i, d)| pl_store::catalogue::DocUpsert {
                            id: d.id,
                            index_hash: pl_format::fixtures::doc_index(d, pl_format::index::Schema::V3).0,
                            files: d.files.iter().map(|(n, b)| { let h = pl_format::ids::Hash::of(b); if i != 2 || !n.ends_with(".rm") { blobs.put_verified(&h, b).expect("a blob"); } pl_store::catalogue::FileRow { name: n.clone(), hash: h, size: b.len() as u64, cached: true } }).collect(),
                            metadata: d.files.iter().find(|(n, _)| n.ends_with(".metadata")).map(|(_, b)| pl_store::catalogue::MetadataRows::from(&pl_format::json::Metadata::parse(b).expect("a .metadata"))),
                            content: d.files.iter().find(|(n, _)| n.ends_with(".content")).map(|(_, b)| pl_store::catalogue::ContentRows::from(&pl_format::json::Content::parse(b).expect("a .content"))),
                            state: pl_store::catalogue::DocState::Ready, retry: None,
                        }).collect();
                        store.apply_generation(pl_store::catalogue::GenerationChange { root: pl_store::catalogue::RootRow { hash: None, generation: 1, schema: 3, fetched_ms: 1 }, upserts, removed: vec![] }).expect("a generation");
                        (store, std::sync::Arc::new(blobs), std::sync::Arc::new(rayon::ThreadPoolBuilder::new().num_threads(1).build().expect("a CPU pool")), docs.iter().map(|d| d.id).collect())
                    });

                    let mut d = pl_logic::logic::session::SessionDriver::new(docs[2], pl_render::geom::DocKey(1), store.clone(), std::sync::Arc::clone(blobs), std::sync::Arc::clone(cpu));
                    let _ = d.open();
                    d
                },
                run: |d: &mut pl_logic::logic::session::SessionDriver| pl_logic::logic::session::SessionDriver::on_payload(d, true),
            }
            session_on_payload_failed => pl_logic::logic::session::SessionDriver::on_payload_failed {
                setup: {
                    static F: std::sync::OnceLock<(pl_store::catalogue::StoreHandle, std::sync::Arc<pl_store::blobs::BlobCache>, std::sync::Arc<rayon::ThreadPool>, Vec<pl_format::ids::DocId>)> = std::sync::OnceLock::new();
                    let (store, blobs, cpu, docs) = F.get_or_init(|| {
                        // A catalogue under the target directory (removed first, so a run never reads an earlier one's files):
                        // [0] a 3-page notebook with typed text and two layers, [1] a 3-page PDF document (its PDF bytes are a placeholder:
                        // no case opens them in MuPDF; its Info is synthetic), [2] a 2-page notebook whose
                        // pages are not downloaded.
                        let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("pl-logic-e10-on-payload-failed");
                        let _ = std::fs::remove_dir_all(&dir);
                        let paths = pl_store::paths::Paths::for_tests(&dir).account_dir(&pl_store::paths::AccountKey::derive("https://sync.example.test", "bench"));
                        let store = pl_store::catalogue::StoreHandle::open(&paths).expect("a catalogue");
                        let blobs = pl_store::blobs::BlobCache::open(&paths.blobs).expect("a blob cache");
                        let spec = pl_format::fixtures::PageSpec { strokes: 4, points_per_stroke: 8, layers: 2, text: true, template: "P Lines medium" };
                        let docs = vec![pl_format::fixtures::notebook(5, 3, &spec), pl_format::fixtures::pdf_shell(6, b"%PDF-1.4\n% synthetic placeholder: no case opens it in MuPDF\n".to_vec(), 3, &[0]), pl_format::fixtures::notebook(7, 2, &spec)];
                        let upserts = docs.iter().enumerate().map(|(i, d)| pl_store::catalogue::DocUpsert {
                            id: d.id,
                            index_hash: pl_format::fixtures::doc_index(d, pl_format::index::Schema::V3).0,
                            files: d.files.iter().map(|(n, b)| { let h = pl_format::ids::Hash::of(b); if i != 2 || !n.ends_with(".rm") { blobs.put_verified(&h, b).expect("a blob"); } pl_store::catalogue::FileRow { name: n.clone(), hash: h, size: b.len() as u64, cached: true } }).collect(),
                            metadata: d.files.iter().find(|(n, _)| n.ends_with(".metadata")).map(|(_, b)| pl_store::catalogue::MetadataRows::from(&pl_format::json::Metadata::parse(b).expect("a .metadata"))),
                            content: d.files.iter().find(|(n, _)| n.ends_with(".content")).map(|(_, b)| pl_store::catalogue::ContentRows::from(&pl_format::json::Content::parse(b).expect("a .content"))),
                            state: pl_store::catalogue::DocState::Ready, retry: None,
                        }).collect();
                        store.apply_generation(pl_store::catalogue::GenerationChange { root: pl_store::catalogue::RootRow { hash: None, generation: 1, schema: 3, fetched_ms: 1 }, upserts, removed: vec![] }).expect("a generation");
                        (store, std::sync::Arc::new(blobs), std::sync::Arc::new(rayon::ThreadPoolBuilder::new().num_threads(1).build().expect("a CPU pool")), docs.iter().map(|d| d.id).collect())
                    });

                    let mut d = pl_logic::logic::session::SessionDriver::new(docs[2], pl_render::geom::DocKey(1), store.clone(), std::sync::Arc::clone(blobs), std::sync::Arc::clone(cpu));
                    let _ = d.open();
                    d
                },
                run: |d: &mut pl_logic::logic::session::SessionDriver| pl_logic::logic::session::SessionDriver::on_payload_failed(d, true),
            }
            session_submit_password => pl_logic::logic::session::SessionDriver::submit_password {
                setup: {
                    static F: std::sync::OnceLock<(pl_store::catalogue::StoreHandle, std::sync::Arc<pl_store::blobs::BlobCache>, std::sync::Arc<rayon::ThreadPool>, Vec<pl_format::ids::DocId>)> = std::sync::OnceLock::new();
                    let (store, blobs, cpu, docs) = F.get_or_init(|| {
                        // A catalogue under the target directory (removed first, so a run never reads an earlier one's files):
                        // [0] a 3-page notebook with typed text and two layers, [1] a 3-page PDF document (its PDF bytes are a placeholder:
                        // no case opens them in MuPDF; its Info is synthetic), [2] a 2-page notebook whose
                        // pages are not downloaded.
                        let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("pl-logic-e10-submit-password");
                        let _ = std::fs::remove_dir_all(&dir);
                        let paths = pl_store::paths::Paths::for_tests(&dir).account_dir(&pl_store::paths::AccountKey::derive("https://sync.example.test", "bench"));
                        let store = pl_store::catalogue::StoreHandle::open(&paths).expect("a catalogue");
                        let blobs = pl_store::blobs::BlobCache::open(&paths.blobs).expect("a blob cache");
                        let spec = pl_format::fixtures::PageSpec { strokes: 4, points_per_stroke: 8, layers: 2, text: true, template: "P Lines medium" };
                        let docs = vec![pl_format::fixtures::notebook(5, 3, &spec), pl_format::fixtures::pdf_shell(6, b"%PDF-1.4\n% synthetic placeholder: no case opens it in MuPDF\n".to_vec(), 3, &[0]), pl_format::fixtures::notebook(7, 2, &spec)];
                        let upserts = docs.iter().enumerate().map(|(i, d)| pl_store::catalogue::DocUpsert {
                            id: d.id,
                            index_hash: pl_format::fixtures::doc_index(d, pl_format::index::Schema::V3).0,
                            files: d.files.iter().map(|(n, b)| { let h = pl_format::ids::Hash::of(b); if i != 2 || !n.ends_with(".rm") { blobs.put_verified(&h, b).expect("a blob"); } pl_store::catalogue::FileRow { name: n.clone(), hash: h, size: b.len() as u64, cached: true } }).collect(),
                            metadata: d.files.iter().find(|(n, _)| n.ends_with(".metadata")).map(|(_, b)| pl_store::catalogue::MetadataRows::from(&pl_format::json::Metadata::parse(b).expect("a .metadata"))),
                            content: d.files.iter().find(|(n, _)| n.ends_with(".content")).map(|(_, b)| pl_store::catalogue::ContentRows::from(&pl_format::json::Content::parse(b).expect("a .content"))),
                            state: pl_store::catalogue::DocState::Ready, retry: None,
                        }).collect();
                        store.apply_generation(pl_store::catalogue::GenerationChange { root: pl_store::catalogue::RootRow { hash: None, generation: 1, schema: 3, fetched_ms: 1 }, upserts, removed: vec![] }).expect("a generation");
                        (store, std::sync::Arc::new(blobs), std::sync::Arc::new(rayon::ThreadPoolBuilder::new().num_threads(1).build().expect("a CPU pool")), docs.iter().map(|d| d.id).collect())
                    });

                    let mut d = pl_logic::logic::session::SessionDriver::new(docs[1], pl_render::geom::DocKey(1), store.clone(), std::sync::Arc::clone(blobs), std::sync::Arc::clone(cpu));
                    let _ = d.open();
                    let _ = d.on_render(pl_render::pool::RenderEvent::NeedsPassword { doc: pl_render::geom::DocKey(1) });
                    (d, Some(zeroize::Zeroizing::new("open-sesame".to_owned())))
                },
                run: |p: &mut (pl_logic::logic::session::SessionDriver, Option<zeroize::Zeroizing<String>>)| pl_logic::logic::session::SessionDriver::submit_password(&mut p.0, p.1.take().expect("the password")),
            }
            session_retry => pl_logic::logic::session::SessionDriver::retry {
                setup: {
                    static F: std::sync::OnceLock<(pl_store::catalogue::StoreHandle, std::sync::Arc<pl_store::blobs::BlobCache>, std::sync::Arc<rayon::ThreadPool>, Vec<pl_format::ids::DocId>)> = std::sync::OnceLock::new();
                    let (store, blobs, cpu, docs) = F.get_or_init(|| {
                        // A catalogue under the target directory (removed first, so a run never reads an earlier one's files):
                        // [0] a 3-page notebook with typed text and two layers, [1] a 3-page PDF document (its PDF bytes are a placeholder:
                        // no case opens them in MuPDF; its Info is synthetic), [2] a 2-page notebook whose
                        // pages are not downloaded.
                        let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("pl-logic-e10-retry");
                        let _ = std::fs::remove_dir_all(&dir);
                        let paths = pl_store::paths::Paths::for_tests(&dir).account_dir(&pl_store::paths::AccountKey::derive("https://sync.example.test", "bench"));
                        let store = pl_store::catalogue::StoreHandle::open(&paths).expect("a catalogue");
                        let blobs = pl_store::blobs::BlobCache::open(&paths.blobs).expect("a blob cache");
                        let spec = pl_format::fixtures::PageSpec { strokes: 4, points_per_stroke: 8, layers: 2, text: true, template: "P Lines medium" };
                        let docs = vec![pl_format::fixtures::notebook(5, 3, &spec), pl_format::fixtures::pdf_shell(6, b"%PDF-1.4\n% synthetic placeholder: no case opens it in MuPDF\n".to_vec(), 3, &[0]), pl_format::fixtures::notebook(7, 2, &spec)];
                        let upserts = docs.iter().enumerate().map(|(i, d)| pl_store::catalogue::DocUpsert {
                            id: d.id,
                            index_hash: pl_format::fixtures::doc_index(d, pl_format::index::Schema::V3).0,
                            files: d.files.iter().map(|(n, b)| { let h = pl_format::ids::Hash::of(b); if i != 2 || !n.ends_with(".rm") { blobs.put_verified(&h, b).expect("a blob"); } pl_store::catalogue::FileRow { name: n.clone(), hash: h, size: b.len() as u64, cached: true } }).collect(),
                            metadata: d.files.iter().find(|(n, _)| n.ends_with(".metadata")).map(|(_, b)| pl_store::catalogue::MetadataRows::from(&pl_format::json::Metadata::parse(b).expect("a .metadata"))),
                            content: d.files.iter().find(|(n, _)| n.ends_with(".content")).map(|(_, b)| pl_store::catalogue::ContentRows::from(&pl_format::json::Content::parse(b).expect("a .content"))),
                            state: pl_store::catalogue::DocState::Ready, retry: None,
                        }).collect();
                        store.apply_generation(pl_store::catalogue::GenerationChange { root: pl_store::catalogue::RootRow { hash: None, generation: 1, schema: 3, fetched_ms: 1 }, upserts, removed: vec![] }).expect("a generation");
                        (store, std::sync::Arc::new(blobs), std::sync::Arc::new(rayon::ThreadPoolBuilder::new().num_threads(1).build().expect("a CPU pool")), docs.iter().map(|d| d.id).collect())
                    });

                    let mut d = pl_logic::logic::session::SessionDriver::new(docs[2], pl_render::geom::DocKey(1), store.clone(), std::sync::Arc::clone(blobs), std::sync::Arc::clone(cpu));
                    let _ = d.open();
                    let _ = d.on_payload_failed(false);
                    d
                },
                run: |d: &mut pl_logic::logic::session::SessionDriver| pl_logic::logic::session::SessionDriver::retry(d),
            }
            session_find => pl_logic::logic::session::SessionDriver::find {
                setup: {
                    static F: std::sync::OnceLock<(pl_store::catalogue::StoreHandle, std::sync::Arc<pl_store::blobs::BlobCache>, std::sync::Arc<rayon::ThreadPool>, Vec<pl_format::ids::DocId>)> = std::sync::OnceLock::new();
                    let (store, blobs, cpu, docs) = F.get_or_init(|| {
                        // A catalogue under the target directory (removed first, so a run never reads an earlier one's files):
                        // [0] a 3-page notebook with typed text and two layers, [1] a 3-page PDF document (its PDF bytes are a placeholder:
                        // no case opens them in MuPDF; its Info is synthetic), [2] a 2-page notebook whose
                        // pages are not downloaded.
                        let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("pl-logic-e10-find");
                        let _ = std::fs::remove_dir_all(&dir);
                        let paths = pl_store::paths::Paths::for_tests(&dir).account_dir(&pl_store::paths::AccountKey::derive("https://sync.example.test", "bench"));
                        let store = pl_store::catalogue::StoreHandle::open(&paths).expect("a catalogue");
                        let blobs = pl_store::blobs::BlobCache::open(&paths.blobs).expect("a blob cache");
                        let spec = pl_format::fixtures::PageSpec { strokes: 4, points_per_stroke: 8, layers: 2, text: true, template: "P Lines medium" };
                        let docs = vec![pl_format::fixtures::notebook(5, 3, &spec), pl_format::fixtures::pdf_shell(6, b"%PDF-1.4\n% synthetic placeholder: no case opens it in MuPDF\n".to_vec(), 3, &[0]), pl_format::fixtures::notebook(7, 2, &spec)];
                        let upserts = docs.iter().enumerate().map(|(i, d)| pl_store::catalogue::DocUpsert {
                            id: d.id,
                            index_hash: pl_format::fixtures::doc_index(d, pl_format::index::Schema::V3).0,
                            files: d.files.iter().map(|(n, b)| { let h = pl_format::ids::Hash::of(b); if i != 2 || !n.ends_with(".rm") { blobs.put_verified(&h, b).expect("a blob"); } pl_store::catalogue::FileRow { name: n.clone(), hash: h, size: b.len() as u64, cached: true } }).collect(),
                            metadata: d.files.iter().find(|(n, _)| n.ends_with(".metadata")).map(|(_, b)| pl_store::catalogue::MetadataRows::from(&pl_format::json::Metadata::parse(b).expect("a .metadata"))),
                            content: d.files.iter().find(|(n, _)| n.ends_with(".content")).map(|(_, b)| pl_store::catalogue::ContentRows::from(&pl_format::json::Content::parse(b).expect("a .content"))),
                            state: pl_store::catalogue::DocState::Ready, retry: None,
                        }).collect();
                        store.apply_generation(pl_store::catalogue::GenerationChange { root: pl_store::catalogue::RootRow { hash: None, generation: 1, schema: 3, fetched_ms: 1 }, upserts, removed: vec![] }).expect("a generation");
                        (store, std::sync::Arc::new(blobs), std::sync::Arc::new(rayon::ThreadPoolBuilder::new().num_threads(1).build().expect("a CPU pool")), docs.iter().map(|d| d.id).collect())
                    });

                    let mut d = pl_logic::logic::session::SessionDriver::new(docs[0], pl_render::geom::DocKey(1), store.clone(), std::sync::Arc::clone(blobs), std::sync::Arc::clone(cpu));
                    let _ = d.open();
                    d
                },
                run: |d: &mut pl_logic::logic::session::SessionDriver| pl_logic::logic::session::SessionDriver::find(d, "synthetic", false),
            }
            session_scan_text => pl_logic::logic::session::SessionDriver::scan_text {
                // The pages are parsed on the CPU pool: this measures the calling thread's share (the batch, the hand-off,
                // the answers) only.
                setup: {
                    static F: std::sync::OnceLock<(pl_store::catalogue::StoreHandle, std::sync::Arc<pl_store::blobs::BlobCache>, std::sync::Arc<rayon::ThreadPool>, Vec<pl_format::ids::DocId>)> = std::sync::OnceLock::new();
                    let (store, blobs, cpu, docs) = F.get_or_init(|| {
                        // A catalogue under the target directory (removed first, so a run never reads an earlier one's files):
                        // [0] a 3-page notebook with typed text and two layers, [1] a 3-page PDF document (its PDF bytes are a placeholder:
                        // no case opens them in MuPDF; its Info is synthetic), [2] a 2-page notebook whose
                        // pages are not downloaded.
                        let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("pl-logic-e10-scan-text");
                        let _ = std::fs::remove_dir_all(&dir);
                        let paths = pl_store::paths::Paths::for_tests(&dir).account_dir(&pl_store::paths::AccountKey::derive("https://sync.example.test", "bench"));
                        let store = pl_store::catalogue::StoreHandle::open(&paths).expect("a catalogue");
                        let blobs = pl_store::blobs::BlobCache::open(&paths.blobs).expect("a blob cache");
                        let spec = pl_format::fixtures::PageSpec { strokes: 4, points_per_stroke: 8, layers: 2, text: true, template: "P Lines medium" };
                        let docs = vec![pl_format::fixtures::notebook(5, 3, &spec), pl_format::fixtures::pdf_shell(6, b"%PDF-1.4\n% synthetic placeholder: no case opens it in MuPDF\n".to_vec(), 3, &[0]), pl_format::fixtures::notebook(7, 2, &spec)];
                        let upserts = docs.iter().enumerate().map(|(i, d)| pl_store::catalogue::DocUpsert {
                            id: d.id,
                            index_hash: pl_format::fixtures::doc_index(d, pl_format::index::Schema::V3).0,
                            files: d.files.iter().map(|(n, b)| { let h = pl_format::ids::Hash::of(b); if i != 2 || !n.ends_with(".rm") { blobs.put_verified(&h, b).expect("a blob"); } pl_store::catalogue::FileRow { name: n.clone(), hash: h, size: b.len() as u64, cached: true } }).collect(),
                            metadata: d.files.iter().find(|(n, _)| n.ends_with(".metadata")).map(|(_, b)| pl_store::catalogue::MetadataRows::from(&pl_format::json::Metadata::parse(b).expect("a .metadata"))),
                            content: d.files.iter().find(|(n, _)| n.ends_with(".content")).map(|(_, b)| pl_store::catalogue::ContentRows::from(&pl_format::json::Content::parse(b).expect("a .content"))),
                            state: pl_store::catalogue::DocState::Ready, retry: None,
                        }).collect();
                        store.apply_generation(pl_store::catalogue::GenerationChange { root: pl_store::catalogue::RootRow { hash: None, generation: 1, schema: 3, fetched_ms: 1 }, upserts, removed: vec![] }).expect("a generation");
                        (store, std::sync::Arc::new(blobs), std::sync::Arc::new(rayon::ThreadPoolBuilder::new().num_threads(1).build().expect("a CPU pool")), docs.iter().map(|d| d.id).collect())
                    });

                    let mut d = pl_logic::logic::session::SessionDriver::new(docs[0], pl_render::geom::DocKey(1), store.clone(), std::sync::Arc::clone(blobs), std::sync::Arc::clone(cpu));
                    let _ = d.open();
                    let _ = d.find("synthetic", false);
                    d
                },
                run: |d: &mut pl_logic::logic::session::SessionDriver| pl_logic::logic::session::SessionDriver::scan_text(d),
            }
            session_reissue_find => pl_logic::logic::session::SessionDriver::reissue_find {
                setup: {
                    static F: std::sync::OnceLock<(pl_store::catalogue::StoreHandle, std::sync::Arc<pl_store::blobs::BlobCache>, std::sync::Arc<rayon::ThreadPool>, Vec<pl_format::ids::DocId>)> = std::sync::OnceLock::new();
                    let (store, blobs, cpu, docs) = F.get_or_init(|| {
                        // A catalogue under the target directory (removed first, so a run never reads an earlier one's files):
                        // [0] a 3-page notebook with typed text and two layers, [1] a 3-page PDF document (its PDF bytes are a placeholder:
                        // no case opens them in MuPDF; its Info is synthetic), [2] a 2-page notebook whose
                        // pages are not downloaded.
                        let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("pl-logic-e10-reissue-find");
                        let _ = std::fs::remove_dir_all(&dir);
                        let paths = pl_store::paths::Paths::for_tests(&dir).account_dir(&pl_store::paths::AccountKey::derive("https://sync.example.test", "bench"));
                        let store = pl_store::catalogue::StoreHandle::open(&paths).expect("a catalogue");
                        let blobs = pl_store::blobs::BlobCache::open(&paths.blobs).expect("a blob cache");
                        let spec = pl_format::fixtures::PageSpec { strokes: 4, points_per_stroke: 8, layers: 2, text: true, template: "P Lines medium" };
                        let docs = vec![pl_format::fixtures::notebook(5, 3, &spec), pl_format::fixtures::pdf_shell(6, b"%PDF-1.4\n% synthetic placeholder: no case opens it in MuPDF\n".to_vec(), 3, &[0]), pl_format::fixtures::notebook(7, 2, &spec)];
                        let upserts = docs.iter().enumerate().map(|(i, d)| pl_store::catalogue::DocUpsert {
                            id: d.id,
                            index_hash: pl_format::fixtures::doc_index(d, pl_format::index::Schema::V3).0,
                            files: d.files.iter().map(|(n, b)| { let h = pl_format::ids::Hash::of(b); if i != 2 || !n.ends_with(".rm") { blobs.put_verified(&h, b).expect("a blob"); } pl_store::catalogue::FileRow { name: n.clone(), hash: h, size: b.len() as u64, cached: true } }).collect(),
                            metadata: d.files.iter().find(|(n, _)| n.ends_with(".metadata")).map(|(_, b)| pl_store::catalogue::MetadataRows::from(&pl_format::json::Metadata::parse(b).expect("a .metadata"))),
                            content: d.files.iter().find(|(n, _)| n.ends_with(".content")).map(|(_, b)| pl_store::catalogue::ContentRows::from(&pl_format::json::Content::parse(b).expect("a .content"))),
                            state: pl_store::catalogue::DocState::Ready, retry: None,
                        }).collect();
                        store.apply_generation(pl_store::catalogue::GenerationChange { root: pl_store::catalogue::RootRow { hash: None, generation: 1, schema: 3, fetched_ms: 1 }, upserts, removed: vec![] }).expect("a generation");
                        (store, std::sync::Arc::new(blobs), std::sync::Arc::new(rayon::ThreadPoolBuilder::new().num_threads(1).build().expect("a CPU pool")), docs.iter().map(|d| d.id).collect())
                    });

                    let mut d = { let mut d = pl_logic::logic::session::SessionDriver::new(docs[1], pl_render::geom::DocKey(1), store.clone(), std::sync::Arc::clone(blobs), std::sync::Arc::clone(cpu)); let _ = d.open(); let _ = d.on_render(pl_render::pool::RenderEvent::Info { doc: pl_render::geom::DocKey(1), info: Ok(pl_render::geom::PdfInfo { pages: vec![pl_render::geom::PdfPageBox { crop_w_pt: 612.0, crop_h_pt: 792.0, rotate: 0 }; 3] }) }); d };
                    let _ = d.find("placeholder", false);
                    d
                },
                run: |d: &mut pl_logic::logic::session::SessionDriver| pl_logic::logic::session::SessionDriver::reissue_find(d, 0, true),
            }
            session_find_next => pl_logic::logic::session::SessionDriver::find_next {
                setup: {
                    static F: std::sync::OnceLock<(pl_store::catalogue::StoreHandle, std::sync::Arc<pl_store::blobs::BlobCache>, std::sync::Arc<rayon::ThreadPool>, Vec<pl_format::ids::DocId>)> = std::sync::OnceLock::new();
                    let (store, blobs, cpu, docs) = F.get_or_init(|| {
                        // A catalogue under the target directory (removed first, so a run never reads an earlier one's files):
                        // [0] a 3-page notebook with typed text and two layers, [1] a 3-page PDF document (its PDF bytes are a placeholder:
                        // no case opens them in MuPDF; its Info is synthetic), [2] a 2-page notebook whose
                        // pages are not downloaded.
                        let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("pl-logic-e10-find-next");
                        let _ = std::fs::remove_dir_all(&dir);
                        let paths = pl_store::paths::Paths::for_tests(&dir).account_dir(&pl_store::paths::AccountKey::derive("https://sync.example.test", "bench"));
                        let store = pl_store::catalogue::StoreHandle::open(&paths).expect("a catalogue");
                        let blobs = pl_store::blobs::BlobCache::open(&paths.blobs).expect("a blob cache");
                        let spec = pl_format::fixtures::PageSpec { strokes: 4, points_per_stroke: 8, layers: 2, text: true, template: "P Lines medium" };
                        let docs = vec![pl_format::fixtures::notebook(5, 3, &spec), pl_format::fixtures::pdf_shell(6, b"%PDF-1.4\n% synthetic placeholder: no case opens it in MuPDF\n".to_vec(), 3, &[0]), pl_format::fixtures::notebook(7, 2, &spec)];
                        let upserts = docs.iter().enumerate().map(|(i, d)| pl_store::catalogue::DocUpsert {
                            id: d.id,
                            index_hash: pl_format::fixtures::doc_index(d, pl_format::index::Schema::V3).0,
                            files: d.files.iter().map(|(n, b)| { let h = pl_format::ids::Hash::of(b); if i != 2 || !n.ends_with(".rm") { blobs.put_verified(&h, b).expect("a blob"); } pl_store::catalogue::FileRow { name: n.clone(), hash: h, size: b.len() as u64, cached: true } }).collect(),
                            metadata: d.files.iter().find(|(n, _)| n.ends_with(".metadata")).map(|(_, b)| pl_store::catalogue::MetadataRows::from(&pl_format::json::Metadata::parse(b).expect("a .metadata"))),
                            content: d.files.iter().find(|(n, _)| n.ends_with(".content")).map(|(_, b)| pl_store::catalogue::ContentRows::from(&pl_format::json::Content::parse(b).expect("a .content"))),
                            state: pl_store::catalogue::DocState::Ready, retry: None,
                        }).collect();
                        store.apply_generation(pl_store::catalogue::GenerationChange { root: pl_store::catalogue::RootRow { hash: None, generation: 1, schema: 3, fetched_ms: 1 }, upserts, removed: vec![] }).expect("a generation");
                        (store, std::sync::Arc::new(blobs), std::sync::Arc::new(rayon::ThreadPoolBuilder::new().num_threads(1).build().expect("a CPU pool")), docs.iter().map(|d| d.id).collect())
                    });

                    { let mut d = pl_logic::logic::session::SessionDriver::new(docs[0], pl_render::geom::DocKey(1), store.clone(), std::sync::Arc::clone(blobs), std::sync::Arc::clone(cpu)); let _ = d.open(); let mut cmds = d.find("synthetic", false); while cmds.iter().any(|c| matches!(c, pl_logic::logic::session::DriverCmd::ScanText)) { cmds = d.scan_text(); } d }
                },
                run: |d: &mut pl_logic::logic::session::SessionDriver| pl_logic::logic::session::SessionDriver::find_next(d),
            }
            session_find_prev => pl_logic::logic::session::SessionDriver::find_prev {
                setup: {
                    static F: std::sync::OnceLock<(pl_store::catalogue::StoreHandle, std::sync::Arc<pl_store::blobs::BlobCache>, std::sync::Arc<rayon::ThreadPool>, Vec<pl_format::ids::DocId>)> = std::sync::OnceLock::new();
                    let (store, blobs, cpu, docs) = F.get_or_init(|| {
                        // A catalogue under the target directory (removed first, so a run never reads an earlier one's files):
                        // [0] a 3-page notebook with typed text and two layers, [1] a 3-page PDF document (its PDF bytes are a placeholder:
                        // no case opens them in MuPDF; its Info is synthetic), [2] a 2-page notebook whose
                        // pages are not downloaded.
                        let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("pl-logic-e10-find-prev");
                        let _ = std::fs::remove_dir_all(&dir);
                        let paths = pl_store::paths::Paths::for_tests(&dir).account_dir(&pl_store::paths::AccountKey::derive("https://sync.example.test", "bench"));
                        let store = pl_store::catalogue::StoreHandle::open(&paths).expect("a catalogue");
                        let blobs = pl_store::blobs::BlobCache::open(&paths.blobs).expect("a blob cache");
                        let spec = pl_format::fixtures::PageSpec { strokes: 4, points_per_stroke: 8, layers: 2, text: true, template: "P Lines medium" };
                        let docs = vec![pl_format::fixtures::notebook(5, 3, &spec), pl_format::fixtures::pdf_shell(6, b"%PDF-1.4\n% synthetic placeholder: no case opens it in MuPDF\n".to_vec(), 3, &[0]), pl_format::fixtures::notebook(7, 2, &spec)];
                        let upserts = docs.iter().enumerate().map(|(i, d)| pl_store::catalogue::DocUpsert {
                            id: d.id,
                            index_hash: pl_format::fixtures::doc_index(d, pl_format::index::Schema::V3).0,
                            files: d.files.iter().map(|(n, b)| { let h = pl_format::ids::Hash::of(b); if i != 2 || !n.ends_with(".rm") { blobs.put_verified(&h, b).expect("a blob"); } pl_store::catalogue::FileRow { name: n.clone(), hash: h, size: b.len() as u64, cached: true } }).collect(),
                            metadata: d.files.iter().find(|(n, _)| n.ends_with(".metadata")).map(|(_, b)| pl_store::catalogue::MetadataRows::from(&pl_format::json::Metadata::parse(b).expect("a .metadata"))),
                            content: d.files.iter().find(|(n, _)| n.ends_with(".content")).map(|(_, b)| pl_store::catalogue::ContentRows::from(&pl_format::json::Content::parse(b).expect("a .content"))),
                            state: pl_store::catalogue::DocState::Ready, retry: None,
                        }).collect();
                        store.apply_generation(pl_store::catalogue::GenerationChange { root: pl_store::catalogue::RootRow { hash: None, generation: 1, schema: 3, fetched_ms: 1 }, upserts, removed: vec![] }).expect("a generation");
                        (store, std::sync::Arc::new(blobs), std::sync::Arc::new(rayon::ThreadPoolBuilder::new().num_threads(1).build().expect("a CPU pool")), docs.iter().map(|d| d.id).collect())
                    });

                    { let mut d = pl_logic::logic::session::SessionDriver::new(docs[0], pl_render::geom::DocKey(1), store.clone(), std::sync::Arc::clone(blobs), std::sync::Arc::clone(cpu)); let _ = d.open(); let mut cmds = d.find("synthetic", false); while cmds.iter().any(|c| matches!(c, pl_logic::logic::session::DriverCmd::ScanText)) { cmds = d.scan_text(); } d }
                },
                run: |d: &mut pl_logic::logic::session::SessionDriver| pl_logic::logic::session::SessionDriver::find_prev(d),
            }
            session_close_find => pl_logic::logic::session::SessionDriver::close_find {
                setup: {
                    static F: std::sync::OnceLock<(pl_store::catalogue::StoreHandle, std::sync::Arc<pl_store::blobs::BlobCache>, std::sync::Arc<rayon::ThreadPool>, Vec<pl_format::ids::DocId>)> = std::sync::OnceLock::new();
                    let (store, blobs, cpu, docs) = F.get_or_init(|| {
                        // A catalogue under the target directory (removed first, so a run never reads an earlier one's files):
                        // [0] a 3-page notebook with typed text and two layers, [1] a 3-page PDF document (its PDF bytes are a placeholder:
                        // no case opens them in MuPDF; its Info is synthetic), [2] a 2-page notebook whose
                        // pages are not downloaded.
                        let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("pl-logic-e10-close-find");
                        let _ = std::fs::remove_dir_all(&dir);
                        let paths = pl_store::paths::Paths::for_tests(&dir).account_dir(&pl_store::paths::AccountKey::derive("https://sync.example.test", "bench"));
                        let store = pl_store::catalogue::StoreHandle::open(&paths).expect("a catalogue");
                        let blobs = pl_store::blobs::BlobCache::open(&paths.blobs).expect("a blob cache");
                        let spec = pl_format::fixtures::PageSpec { strokes: 4, points_per_stroke: 8, layers: 2, text: true, template: "P Lines medium" };
                        let docs = vec![pl_format::fixtures::notebook(5, 3, &spec), pl_format::fixtures::pdf_shell(6, b"%PDF-1.4\n% synthetic placeholder: no case opens it in MuPDF\n".to_vec(), 3, &[0]), pl_format::fixtures::notebook(7, 2, &spec)];
                        let upserts = docs.iter().enumerate().map(|(i, d)| pl_store::catalogue::DocUpsert {
                            id: d.id,
                            index_hash: pl_format::fixtures::doc_index(d, pl_format::index::Schema::V3).0,
                            files: d.files.iter().map(|(n, b)| { let h = pl_format::ids::Hash::of(b); if i != 2 || !n.ends_with(".rm") { blobs.put_verified(&h, b).expect("a blob"); } pl_store::catalogue::FileRow { name: n.clone(), hash: h, size: b.len() as u64, cached: true } }).collect(),
                            metadata: d.files.iter().find(|(n, _)| n.ends_with(".metadata")).map(|(_, b)| pl_store::catalogue::MetadataRows::from(&pl_format::json::Metadata::parse(b).expect("a .metadata"))),
                            content: d.files.iter().find(|(n, _)| n.ends_with(".content")).map(|(_, b)| pl_store::catalogue::ContentRows::from(&pl_format::json::Content::parse(b).expect("a .content"))),
                            state: pl_store::catalogue::DocState::Ready, retry: None,
                        }).collect();
                        store.apply_generation(pl_store::catalogue::GenerationChange { root: pl_store::catalogue::RootRow { hash: None, generation: 1, schema: 3, fetched_ms: 1 }, upserts, removed: vec![] }).expect("a generation");
                        (store, std::sync::Arc::new(blobs), std::sync::Arc::new(rayon::ThreadPoolBuilder::new().num_threads(1).build().expect("a CPU pool")), docs.iter().map(|d| d.id).collect())
                    });

                    { let mut d = pl_logic::logic::session::SessionDriver::new(docs[0], pl_render::geom::DocKey(1), store.clone(), std::sync::Arc::clone(blobs), std::sync::Arc::clone(cpu)); let _ = d.open(); let mut cmds = d.find("synthetic", false); while cmds.iter().any(|c| matches!(c, pl_logic::logic::session::DriverCmd::ScanText)) { cmds = d.scan_text(); } d }
                },
                run: |d: &mut pl_logic::logic::session::SessionDriver| pl_logic::logic::session::SessionDriver::close_find(d),
            }
            session_go_to_page => pl_logic::logic::session::SessionDriver::go_to_page {
                setup: {
                    static F: std::sync::OnceLock<(pl_store::catalogue::StoreHandle, std::sync::Arc<pl_store::blobs::BlobCache>, std::sync::Arc<rayon::ThreadPool>, Vec<pl_format::ids::DocId>)> = std::sync::OnceLock::new();
                    let (store, blobs, cpu, docs) = F.get_or_init(|| {
                        // A catalogue under the target directory (removed first, so a run never reads an earlier one's files):
                        // [0] a 3-page notebook with typed text and two layers, [1] a 3-page PDF document (its PDF bytes are a placeholder:
                        // no case opens them in MuPDF; its Info is synthetic), [2] a 2-page notebook whose
                        // pages are not downloaded.
                        let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("pl-logic-e10-go-to-page");
                        let _ = std::fs::remove_dir_all(&dir);
                        let paths = pl_store::paths::Paths::for_tests(&dir).account_dir(&pl_store::paths::AccountKey::derive("https://sync.example.test", "bench"));
                        let store = pl_store::catalogue::StoreHandle::open(&paths).expect("a catalogue");
                        let blobs = pl_store::blobs::BlobCache::open(&paths.blobs).expect("a blob cache");
                        let spec = pl_format::fixtures::PageSpec { strokes: 4, points_per_stroke: 8, layers: 2, text: true, template: "P Lines medium" };
                        let docs = vec![pl_format::fixtures::notebook(5, 3, &spec), pl_format::fixtures::pdf_shell(6, b"%PDF-1.4\n% synthetic placeholder: no case opens it in MuPDF\n".to_vec(), 3, &[0]), pl_format::fixtures::notebook(7, 2, &spec)];
                        let upserts = docs.iter().enumerate().map(|(i, d)| pl_store::catalogue::DocUpsert {
                            id: d.id,
                            index_hash: pl_format::fixtures::doc_index(d, pl_format::index::Schema::V3).0,
                            files: d.files.iter().map(|(n, b)| { let h = pl_format::ids::Hash::of(b); if i != 2 || !n.ends_with(".rm") { blobs.put_verified(&h, b).expect("a blob"); } pl_store::catalogue::FileRow { name: n.clone(), hash: h, size: b.len() as u64, cached: true } }).collect(),
                            metadata: d.files.iter().find(|(n, _)| n.ends_with(".metadata")).map(|(_, b)| pl_store::catalogue::MetadataRows::from(&pl_format::json::Metadata::parse(b).expect("a .metadata"))),
                            content: d.files.iter().find(|(n, _)| n.ends_with(".content")).map(|(_, b)| pl_store::catalogue::ContentRows::from(&pl_format::json::Content::parse(b).expect("a .content"))),
                            state: pl_store::catalogue::DocState::Ready, retry: None,
                        }).collect();
                        store.apply_generation(pl_store::catalogue::GenerationChange { root: pl_store::catalogue::RootRow { hash: None, generation: 1, schema: 3, fetched_ms: 1 }, upserts, removed: vec![] }).expect("a generation");
                        (store, std::sync::Arc::new(blobs), std::sync::Arc::new(rayon::ThreadPoolBuilder::new().num_threads(1).build().expect("a CPU pool")), docs.iter().map(|d| d.id).collect())
                    });

                    let mut d = pl_logic::logic::session::SessionDriver::new(docs[0], pl_render::geom::DocKey(1), store.clone(), std::sync::Arc::clone(blobs), std::sync::Arc::clone(cpu));
                    let _ = d.open();
                    d
                },
                run: |d: &mut pl_logic::logic::session::SessionDriver| pl_logic::logic::session::SessionDriver::go_to_page(d, 2),
            }
            session_set_hidden => pl_logic::logic::session::SessionDriver::set_hidden {
                setup: {
                    static F: std::sync::OnceLock<(pl_store::catalogue::StoreHandle, std::sync::Arc<pl_store::blobs::BlobCache>, std::sync::Arc<rayon::ThreadPool>, Vec<pl_format::ids::DocId>)> = std::sync::OnceLock::new();
                    let (store, blobs, cpu, docs) = F.get_or_init(|| {
                        // A catalogue under the target directory (removed first, so a run never reads an earlier one's files):
                        // [0] a 3-page notebook with typed text and two layers, [1] a 3-page PDF document (its PDF bytes are a placeholder:
                        // no case opens them in MuPDF; its Info is synthetic), [2] a 2-page notebook whose
                        // pages are not downloaded.
                        let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("pl-logic-e10-set-hidden");
                        let _ = std::fs::remove_dir_all(&dir);
                        let paths = pl_store::paths::Paths::for_tests(&dir).account_dir(&pl_store::paths::AccountKey::derive("https://sync.example.test", "bench"));
                        let store = pl_store::catalogue::StoreHandle::open(&paths).expect("a catalogue");
                        let blobs = pl_store::blobs::BlobCache::open(&paths.blobs).expect("a blob cache");
                        let spec = pl_format::fixtures::PageSpec { strokes: 4, points_per_stroke: 8, layers: 2, text: true, template: "P Lines medium" };
                        let docs = vec![pl_format::fixtures::notebook(5, 3, &spec), pl_format::fixtures::pdf_shell(6, b"%PDF-1.4\n% synthetic placeholder: no case opens it in MuPDF\n".to_vec(), 3, &[0]), pl_format::fixtures::notebook(7, 2, &spec)];
                        let upserts = docs.iter().enumerate().map(|(i, d)| pl_store::catalogue::DocUpsert {
                            id: d.id,
                            index_hash: pl_format::fixtures::doc_index(d, pl_format::index::Schema::V3).0,
                            files: d.files.iter().map(|(n, b)| { let h = pl_format::ids::Hash::of(b); if i != 2 || !n.ends_with(".rm") { blobs.put_verified(&h, b).expect("a blob"); } pl_store::catalogue::FileRow { name: n.clone(), hash: h, size: b.len() as u64, cached: true } }).collect(),
                            metadata: d.files.iter().find(|(n, _)| n.ends_with(".metadata")).map(|(_, b)| pl_store::catalogue::MetadataRows::from(&pl_format::json::Metadata::parse(b).expect("a .metadata"))),
                            content: d.files.iter().find(|(n, _)| n.ends_with(".content")).map(|(_, b)| pl_store::catalogue::ContentRows::from(&pl_format::json::Content::parse(b).expect("a .content"))),
                            state: pl_store::catalogue::DocState::Ready, retry: None,
                        }).collect();
                        store.apply_generation(pl_store::catalogue::GenerationChange { root: pl_store::catalogue::RootRow { hash: None, generation: 1, schema: 3, fetched_ms: 1 }, upserts, removed: vec![] }).expect("a generation");
                        (store, std::sync::Arc::new(blobs), std::sync::Arc::new(rayon::ThreadPoolBuilder::new().num_threads(1).build().expect("a CPU pool")), docs.iter().map(|d| d.id).collect())
                    });

                    let mut d = pl_logic::logic::session::SessionDriver::new(docs[0], pl_render::geom::DocKey(1), store.clone(), std::sync::Arc::clone(blobs), std::sync::Arc::clone(cpu));
                    let _ = d.open();
                    d
                },
                run: |d: &mut pl_logic::logic::session::SessionDriver| pl_logic::logic::session::SessionDriver::set_hidden(d, pl_logic::logic::session::HIDE_TEXT),
            }
            session_view => pl_logic::logic::session::SessionDriver::view {
                setup: {
                    static F: std::sync::OnceLock<(pl_store::catalogue::StoreHandle, std::sync::Arc<pl_store::blobs::BlobCache>, std::sync::Arc<rayon::ThreadPool>, Vec<pl_format::ids::DocId>)> = std::sync::OnceLock::new();
                    let (store, blobs, cpu, docs) = F.get_or_init(|| {
                        // A catalogue under the target directory (removed first, so a run never reads an earlier one's files):
                        // [0] a 3-page notebook with typed text and two layers, [1] a 3-page PDF document (its PDF bytes are a placeholder:
                        // no case opens them in MuPDF; its Info is synthetic), [2] a 2-page notebook whose
                        // pages are not downloaded.
                        let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("pl-logic-e10-view");
                        let _ = std::fs::remove_dir_all(&dir);
                        let paths = pl_store::paths::Paths::for_tests(&dir).account_dir(&pl_store::paths::AccountKey::derive("https://sync.example.test", "bench"));
                        let store = pl_store::catalogue::StoreHandle::open(&paths).expect("a catalogue");
                        let blobs = pl_store::blobs::BlobCache::open(&paths.blobs).expect("a blob cache");
                        let spec = pl_format::fixtures::PageSpec { strokes: 4, points_per_stroke: 8, layers: 2, text: true, template: "P Lines medium" };
                        let docs = vec![pl_format::fixtures::notebook(5, 3, &spec), pl_format::fixtures::pdf_shell(6, b"%PDF-1.4\n% synthetic placeholder: no case opens it in MuPDF\n".to_vec(), 3, &[0]), pl_format::fixtures::notebook(7, 2, &spec)];
                        let upserts = docs.iter().enumerate().map(|(i, d)| pl_store::catalogue::DocUpsert {
                            id: d.id,
                            index_hash: pl_format::fixtures::doc_index(d, pl_format::index::Schema::V3).0,
                            files: d.files.iter().map(|(n, b)| { let h = pl_format::ids::Hash::of(b); if i != 2 || !n.ends_with(".rm") { blobs.put_verified(&h, b).expect("a blob"); } pl_store::catalogue::FileRow { name: n.clone(), hash: h, size: b.len() as u64, cached: true } }).collect(),
                            metadata: d.files.iter().find(|(n, _)| n.ends_with(".metadata")).map(|(_, b)| pl_store::catalogue::MetadataRows::from(&pl_format::json::Metadata::parse(b).expect("a .metadata"))),
                            content: d.files.iter().find(|(n, _)| n.ends_with(".content")).map(|(_, b)| pl_store::catalogue::ContentRows::from(&pl_format::json::Content::parse(b).expect("a .content"))),
                            state: pl_store::catalogue::DocState::Ready, retry: None,
                        }).collect();
                        store.apply_generation(pl_store::catalogue::GenerationChange { root: pl_store::catalogue::RootRow { hash: None, generation: 1, schema: 3, fetched_ms: 1 }, upserts, removed: vec![] }).expect("a generation");
                        (store, std::sync::Arc::new(blobs), std::sync::Arc::new(rayon::ThreadPoolBuilder::new().num_threads(1).build().expect("a CPU pool")), docs.iter().map(|d| d.id).collect())
                    });

                    let mut d = pl_logic::logic::session::SessionDriver::new(docs[0], pl_render::geom::DocKey(1), store.clone(), std::sync::Arc::clone(blobs), std::sync::Arc::clone(cpu));
                    let _ = d.open();
                    d
                },
                run: |d: &pl_logic::logic::session::SessionDriver| pl_logic::logic::session::SessionDriver::view(d),
            }
            session_descriptors => pl_logic::logic::session::SessionDriver::descriptors {
                setup: {
                    static F: std::sync::OnceLock<(pl_store::catalogue::StoreHandle, std::sync::Arc<pl_store::blobs::BlobCache>, std::sync::Arc<rayon::ThreadPool>, Vec<pl_format::ids::DocId>)> = std::sync::OnceLock::new();
                    let (store, blobs, cpu, docs) = F.get_or_init(|| {
                        // A catalogue under the target directory (removed first, so a run never reads an earlier one's files):
                        // [0] a 3-page notebook with typed text and two layers, [1] a 3-page PDF document (its PDF bytes are a placeholder:
                        // no case opens them in MuPDF; its Info is synthetic), [2] a 2-page notebook whose
                        // pages are not downloaded.
                        let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("pl-logic-e10-descriptors");
                        let _ = std::fs::remove_dir_all(&dir);
                        let paths = pl_store::paths::Paths::for_tests(&dir).account_dir(&pl_store::paths::AccountKey::derive("https://sync.example.test", "bench"));
                        let store = pl_store::catalogue::StoreHandle::open(&paths).expect("a catalogue");
                        let blobs = pl_store::blobs::BlobCache::open(&paths.blobs).expect("a blob cache");
                        let spec = pl_format::fixtures::PageSpec { strokes: 4, points_per_stroke: 8, layers: 2, text: true, template: "P Lines medium" };
                        let docs = vec![pl_format::fixtures::notebook(5, 3, &spec), pl_format::fixtures::pdf_shell(6, b"%PDF-1.4\n% synthetic placeholder: no case opens it in MuPDF\n".to_vec(), 3, &[0]), pl_format::fixtures::notebook(7, 2, &spec)];
                        let upserts = docs.iter().enumerate().map(|(i, d)| pl_store::catalogue::DocUpsert {
                            id: d.id,
                            index_hash: pl_format::fixtures::doc_index(d, pl_format::index::Schema::V3).0,
                            files: d.files.iter().map(|(n, b)| { let h = pl_format::ids::Hash::of(b); if i != 2 || !n.ends_with(".rm") { blobs.put_verified(&h, b).expect("a blob"); } pl_store::catalogue::FileRow { name: n.clone(), hash: h, size: b.len() as u64, cached: true } }).collect(),
                            metadata: d.files.iter().find(|(n, _)| n.ends_with(".metadata")).map(|(_, b)| pl_store::catalogue::MetadataRows::from(&pl_format::json::Metadata::parse(b).expect("a .metadata"))),
                            content: d.files.iter().find(|(n, _)| n.ends_with(".content")).map(|(_, b)| pl_store::catalogue::ContentRows::from(&pl_format::json::Content::parse(b).expect("a .content"))),
                            state: pl_store::catalogue::DocState::Ready, retry: None,
                        }).collect();
                        store.apply_generation(pl_store::catalogue::GenerationChange { root: pl_store::catalogue::RootRow { hash: None, generation: 1, schema: 3, fetched_ms: 1 }, upserts, removed: vec![] }).expect("a generation");
                        (store, std::sync::Arc::new(blobs), std::sync::Arc::new(rayon::ThreadPoolBuilder::new().num_threads(1).build().expect("a CPU pool")), docs.iter().map(|d| d.id).collect())
                    });

                    let mut d = pl_logic::logic::session::SessionDriver::new(docs[0], pl_render::geom::DocKey(1), store.clone(), std::sync::Arc::clone(blobs), std::sync::Arc::clone(cpu));
                    let _ = d.open();
                    d
                },
                run: |d: &pl_logic::logic::session::SessionDriver| pl_logic::logic::session::SessionDriver::descriptors(d),
            }
            session_pdf_info => pl_logic::logic::session::SessionDriver::pdf_info {
                setup: {
                    static F: std::sync::OnceLock<(pl_store::catalogue::StoreHandle, std::sync::Arc<pl_store::blobs::BlobCache>, std::sync::Arc<rayon::ThreadPool>, Vec<pl_format::ids::DocId>)> = std::sync::OnceLock::new();
                    let (store, blobs, cpu, docs) = F.get_or_init(|| {
                        // A catalogue under the target directory (removed first, so a run never reads an earlier one's files):
                        // [0] a 3-page notebook with typed text and two layers, [1] a 3-page PDF document (its PDF bytes are a placeholder:
                        // no case opens them in MuPDF; its Info is synthetic), [2] a 2-page notebook whose
                        // pages are not downloaded.
                        let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("pl-logic-e10-pdf-info");
                        let _ = std::fs::remove_dir_all(&dir);
                        let paths = pl_store::paths::Paths::for_tests(&dir).account_dir(&pl_store::paths::AccountKey::derive("https://sync.example.test", "bench"));
                        let store = pl_store::catalogue::StoreHandle::open(&paths).expect("a catalogue");
                        let blobs = pl_store::blobs::BlobCache::open(&paths.blobs).expect("a blob cache");
                        let spec = pl_format::fixtures::PageSpec { strokes: 4, points_per_stroke: 8, layers: 2, text: true, template: "P Lines medium" };
                        let docs = vec![pl_format::fixtures::notebook(5, 3, &spec), pl_format::fixtures::pdf_shell(6, b"%PDF-1.4\n% synthetic placeholder: no case opens it in MuPDF\n".to_vec(), 3, &[0]), pl_format::fixtures::notebook(7, 2, &spec)];
                        let upserts = docs.iter().enumerate().map(|(i, d)| pl_store::catalogue::DocUpsert {
                            id: d.id,
                            index_hash: pl_format::fixtures::doc_index(d, pl_format::index::Schema::V3).0,
                            files: d.files.iter().map(|(n, b)| { let h = pl_format::ids::Hash::of(b); if i != 2 || !n.ends_with(".rm") { blobs.put_verified(&h, b).expect("a blob"); } pl_store::catalogue::FileRow { name: n.clone(), hash: h, size: b.len() as u64, cached: true } }).collect(),
                            metadata: d.files.iter().find(|(n, _)| n.ends_with(".metadata")).map(|(_, b)| pl_store::catalogue::MetadataRows::from(&pl_format::json::Metadata::parse(b).expect("a .metadata"))),
                            content: d.files.iter().find(|(n, _)| n.ends_with(".content")).map(|(_, b)| pl_store::catalogue::ContentRows::from(&pl_format::json::Content::parse(b).expect("a .content"))),
                            state: pl_store::catalogue::DocState::Ready, retry: None,
                        }).collect();
                        store.apply_generation(pl_store::catalogue::GenerationChange { root: pl_store::catalogue::RootRow { hash: None, generation: 1, schema: 3, fetched_ms: 1 }, upserts, removed: vec![] }).expect("a generation");
                        (store, std::sync::Arc::new(blobs), std::sync::Arc::new(rayon::ThreadPoolBuilder::new().num_threads(1).build().expect("a CPU pool")), docs.iter().map(|d| d.id).collect())
                    });

                    { let mut d = pl_logic::logic::session::SessionDriver::new(docs[1], pl_render::geom::DocKey(1), store.clone(), std::sync::Arc::clone(blobs), std::sync::Arc::clone(cpu)); let _ = d.open(); let _ = d.on_render(pl_render::pool::RenderEvent::Info { doc: pl_render::geom::DocKey(1), info: Ok(pl_render::geom::PdfInfo { pages: vec![pl_render::geom::PdfPageBox { crop_w_pt: 612.0, crop_h_pt: 792.0, rotate: 0 }; 3] }) }); d }
                },
                run: |d: &pl_logic::logic::session::SessionDriver| pl_logic::logic::session::SessionDriver::pdf_info(d),
            }
            session_methods => pl_logic::logic::session::SessionDriver::methods {
                setup: {
                    static F: std::sync::OnceLock<(pl_store::catalogue::StoreHandle, std::sync::Arc<pl_store::blobs::BlobCache>, std::sync::Arc<rayon::ThreadPool>, Vec<pl_format::ids::DocId>)> = std::sync::OnceLock::new();
                    let (store, blobs, cpu, docs) = F.get_or_init(|| {
                        // A catalogue under the target directory (removed first, so a run never reads an earlier one's files):
                        // [0] a 3-page notebook with typed text and two layers, [1] a 3-page PDF document (its PDF bytes are a placeholder:
                        // no case opens them in MuPDF; its Info is synthetic), [2] a 2-page notebook whose
                        // pages are not downloaded.
                        let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("pl-logic-e10-methods");
                        let _ = std::fs::remove_dir_all(&dir);
                        let paths = pl_store::paths::Paths::for_tests(&dir).account_dir(&pl_store::paths::AccountKey::derive("https://sync.example.test", "bench"));
                        let store = pl_store::catalogue::StoreHandle::open(&paths).expect("a catalogue");
                        let blobs = pl_store::blobs::BlobCache::open(&paths.blobs).expect("a blob cache");
                        let spec = pl_format::fixtures::PageSpec { strokes: 4, points_per_stroke: 8, layers: 2, text: true, template: "P Lines medium" };
                        let docs = vec![pl_format::fixtures::notebook(5, 3, &spec), pl_format::fixtures::pdf_shell(6, b"%PDF-1.4\n% synthetic placeholder: no case opens it in MuPDF\n".to_vec(), 3, &[0]), pl_format::fixtures::notebook(7, 2, &spec)];
                        let upserts = docs.iter().enumerate().map(|(i, d)| pl_store::catalogue::DocUpsert {
                            id: d.id,
                            index_hash: pl_format::fixtures::doc_index(d, pl_format::index::Schema::V3).0,
                            files: d.files.iter().map(|(n, b)| { let h = pl_format::ids::Hash::of(b); if i != 2 || !n.ends_with(".rm") { blobs.put_verified(&h, b).expect("a blob"); } pl_store::catalogue::FileRow { name: n.clone(), hash: h, size: b.len() as u64, cached: true } }).collect(),
                            metadata: d.files.iter().find(|(n, _)| n.ends_with(".metadata")).map(|(_, b)| pl_store::catalogue::MetadataRows::from(&pl_format::json::Metadata::parse(b).expect("a .metadata"))),
                            content: d.files.iter().find(|(n, _)| n.ends_with(".content")).map(|(_, b)| pl_store::catalogue::ContentRows::from(&pl_format::json::Content::parse(b).expect("a .content"))),
                            state: pl_store::catalogue::DocState::Ready, retry: None,
                        }).collect();
                        store.apply_generation(pl_store::catalogue::GenerationChange { root: pl_store::catalogue::RootRow { hash: None, generation: 1, schema: 3, fetched_ms: 1 }, upserts, removed: vec![] }).expect("a generation");
                        (store, std::sync::Arc::new(blobs), std::sync::Arc::new(rayon::ThreadPoolBuilder::new().num_threads(1).build().expect("a CPU pool")), docs.iter().map(|d| d.id).collect())
                    });

                    let mut d = pl_logic::logic::session::SessionDriver::new(docs[0], pl_render::geom::DocKey(1), store.clone(), std::sync::Arc::clone(blobs), std::sync::Arc::clone(cpu));
                    let _ = d.open();
                    d
                },
                run: |d: &pl_logic::logic::session::SessionDriver| pl_logic::logic::session::SessionDriver::methods(d),
            }
            session_find_quads => pl_logic::logic::session::SessionDriver::find_quads {
                setup: {
                    static F: std::sync::OnceLock<(pl_store::catalogue::StoreHandle, std::sync::Arc<pl_store::blobs::BlobCache>, std::sync::Arc<rayon::ThreadPool>, Vec<pl_format::ids::DocId>)> = std::sync::OnceLock::new();
                    let (store, blobs, cpu, docs) = F.get_or_init(|| {
                        // A catalogue under the target directory (removed first, so a run never reads an earlier one's files):
                        // [0] a 3-page notebook with typed text and two layers, [1] a 3-page PDF document (its PDF bytes are a placeholder:
                        // no case opens them in MuPDF; its Info is synthetic), [2] a 2-page notebook whose
                        // pages are not downloaded.
                        let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("pl-logic-e10-find-quads");
                        let _ = std::fs::remove_dir_all(&dir);
                        let paths = pl_store::paths::Paths::for_tests(&dir).account_dir(&pl_store::paths::AccountKey::derive("https://sync.example.test", "bench"));
                        let store = pl_store::catalogue::StoreHandle::open(&paths).expect("a catalogue");
                        let blobs = pl_store::blobs::BlobCache::open(&paths.blobs).expect("a blob cache");
                        let spec = pl_format::fixtures::PageSpec { strokes: 4, points_per_stroke: 8, layers: 2, text: true, template: "P Lines medium" };
                        let docs = vec![pl_format::fixtures::notebook(5, 3, &spec), pl_format::fixtures::pdf_shell(6, b"%PDF-1.4\n% synthetic placeholder: no case opens it in MuPDF\n".to_vec(), 3, &[0]), pl_format::fixtures::notebook(7, 2, &spec)];
                        let upserts = docs.iter().enumerate().map(|(i, d)| pl_store::catalogue::DocUpsert {
                            id: d.id,
                            index_hash: pl_format::fixtures::doc_index(d, pl_format::index::Schema::V3).0,
                            files: d.files.iter().map(|(n, b)| { let h = pl_format::ids::Hash::of(b); if i != 2 || !n.ends_with(".rm") { blobs.put_verified(&h, b).expect("a blob"); } pl_store::catalogue::FileRow { name: n.clone(), hash: h, size: b.len() as u64, cached: true } }).collect(),
                            metadata: d.files.iter().find(|(n, _)| n.ends_with(".metadata")).map(|(_, b)| pl_store::catalogue::MetadataRows::from(&pl_format::json::Metadata::parse(b).expect("a .metadata"))),
                            content: d.files.iter().find(|(n, _)| n.ends_with(".content")).map(|(_, b)| pl_store::catalogue::ContentRows::from(&pl_format::json::Content::parse(b).expect("a .content"))),
                            state: pl_store::catalogue::DocState::Ready, retry: None,
                        }).collect();
                        store.apply_generation(pl_store::catalogue::GenerationChange { root: pl_store::catalogue::RootRow { hash: None, generation: 1, schema: 3, fetched_ms: 1 }, upserts, removed: vec![] }).expect("a generation");
                        (store, std::sync::Arc::new(blobs), std::sync::Arc::new(rayon::ThreadPoolBuilder::new().num_threads(1).build().expect("a CPU pool")), docs.iter().map(|d| d.id).collect())
                    });

                    let mut d = { let mut d = pl_logic::logic::session::SessionDriver::new(docs[1], pl_render::geom::DocKey(1), store.clone(), std::sync::Arc::clone(blobs), std::sync::Arc::clone(cpu)); let _ = d.open(); let _ = d.on_render(pl_render::pool::RenderEvent::Info { doc: pl_render::geom::DocKey(1), info: Ok(pl_render::geom::PdfInfo { pages: vec![pl_render::geom::PdfPageBox { crop_w_pt: 612.0, crop_h_pt: 792.0, rotate: 0 }; 3] }) }); d };
                    let epoch = d.find("placeholder", false).iter().find_map(|c| match c { pl_logic::logic::session::DriverCmd::Pool(pl_logic::logic::session::PoolCmd::Search { epoch, .. }) => Some(*epoch), _ => None }).expect("a search");
                    for page in 0..3 { let _ = d.on_render(pl_render::pool::RenderEvent::SearchHits { doc: pl_render::geom::DocKey(1), page, quads: vec![pl_render::text::Quad::default(); 4], truncated: false, epoch }); }
                    d
                },
                run: |d: &pl_logic::logic::session::SessionDriver| pl_logic::logic::session::SessionDriver::find_quads(d),
            }
            session_find_text_hits => pl_logic::logic::session::SessionDriver::find_text_hits {
                setup: {
                    static F: std::sync::OnceLock<(pl_store::catalogue::StoreHandle, std::sync::Arc<pl_store::blobs::BlobCache>, std::sync::Arc<rayon::ThreadPool>, Vec<pl_format::ids::DocId>)> = std::sync::OnceLock::new();
                    let (store, blobs, cpu, docs) = F.get_or_init(|| {
                        // A catalogue under the target directory (removed first, so a run never reads an earlier one's files):
                        // [0] a 3-page notebook with typed text and two layers, [1] a 3-page PDF document (its PDF bytes are a placeholder:
                        // no case opens them in MuPDF; its Info is synthetic), [2] a 2-page notebook whose
                        // pages are not downloaded.
                        let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("pl-logic-e10-find-text-hits");
                        let _ = std::fs::remove_dir_all(&dir);
                        let paths = pl_store::paths::Paths::for_tests(&dir).account_dir(&pl_store::paths::AccountKey::derive("https://sync.example.test", "bench"));
                        let store = pl_store::catalogue::StoreHandle::open(&paths).expect("a catalogue");
                        let blobs = pl_store::blobs::BlobCache::open(&paths.blobs).expect("a blob cache");
                        let spec = pl_format::fixtures::PageSpec { strokes: 4, points_per_stroke: 8, layers: 2, text: true, template: "P Lines medium" };
                        let docs = vec![pl_format::fixtures::notebook(5, 3, &spec), pl_format::fixtures::pdf_shell(6, b"%PDF-1.4\n% synthetic placeholder: no case opens it in MuPDF\n".to_vec(), 3, &[0]), pl_format::fixtures::notebook(7, 2, &spec)];
                        let upserts = docs.iter().enumerate().map(|(i, d)| pl_store::catalogue::DocUpsert {
                            id: d.id,
                            index_hash: pl_format::fixtures::doc_index(d, pl_format::index::Schema::V3).0,
                            files: d.files.iter().map(|(n, b)| { let h = pl_format::ids::Hash::of(b); if i != 2 || !n.ends_with(".rm") { blobs.put_verified(&h, b).expect("a blob"); } pl_store::catalogue::FileRow { name: n.clone(), hash: h, size: b.len() as u64, cached: true } }).collect(),
                            metadata: d.files.iter().find(|(n, _)| n.ends_with(".metadata")).map(|(_, b)| pl_store::catalogue::MetadataRows::from(&pl_format::json::Metadata::parse(b).expect("a .metadata"))),
                            content: d.files.iter().find(|(n, _)| n.ends_with(".content")).map(|(_, b)| pl_store::catalogue::ContentRows::from(&pl_format::json::Content::parse(b).expect("a .content"))),
                            state: pl_store::catalogue::DocState::Ready, retry: None,
                        }).collect();
                        store.apply_generation(pl_store::catalogue::GenerationChange { root: pl_store::catalogue::RootRow { hash: None, generation: 1, schema: 3, fetched_ms: 1 }, upserts, removed: vec![] }).expect("a generation");
                        (store, std::sync::Arc::new(blobs), std::sync::Arc::new(rayon::ThreadPoolBuilder::new().num_threads(1).build().expect("a CPU pool")), docs.iter().map(|d| d.id).collect())
                    });

                    { let mut d = pl_logic::logic::session::SessionDriver::new(docs[0], pl_render::geom::DocKey(1), store.clone(), std::sync::Arc::clone(blobs), std::sync::Arc::clone(cpu)); let _ = d.open(); let mut cmds = d.find("synthetic", false); while cmds.iter().any(|c| matches!(c, pl_logic::logic::session::DriverCmd::ScanText)) { cmds = d.scan_text(); } d }
                },
                run: |d: &pl_logic::logic::session::SessionDriver| pl_logic::logic::session::SessionDriver::find_text_hits(d),
            }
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
