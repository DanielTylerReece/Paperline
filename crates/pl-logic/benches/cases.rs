// SPDX-License-Identifier: AGPL-3.0-or-later
// Benchmark cases for every pub fn in pl-logic (pl_logic::notify, pl_logic::logic); included by
// divan.rs and gungraun.rs. Each phase E task writes only inside its own region.
macro_rules! cases {
    ($harness:ident) => {
        pl_bench::benches! { $harness;
            // gungraun builds region e10's catalogue fixtures once, natively, before the first case (Task G12c), so no
            // case's Valgrind process builds one, and sweeps stale fixture roots; after the last case it removes this
            // run's root (Task G12 fix round 1: /tmp is memory). divan ignores both lines: its first e10 case builds the
            // fixtures, and a later group setup sweeps them once the target directory is gone.
            group_setup: { let _ = (include!("e10_root.rs.in"))(std::path::Path::new("/tmp"), "setup"); let _ = (include!("e10_fixture.rs.in"))(false, false); let _ = (include!("e10_fixture.rs.in"))(true, false); };
            group_teardown: { let _ = (include!("e10_root.rs.in"))(std::path::Path::new("/tmp"), "teardown"); };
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
            memory_settings_write_key => pl_logic::logic::MemorySettings::write_key {
                setup: pl_logic::logic::MemorySettings::new(),
                run: |s: &pl_logic::logic::MemorySettings| pl_logic::logic::MemorySettings::write_key(s, "ui.theme", Box::new(|v| v.set_str("ui.theme", "dark")), Some(Box::new(|saved| { std::hint::black_box(saved); }))),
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
            write_tracker_write_key => pl_logic::logic::shortcuts::WriteTracker::write_key {
                // As `write`: the boxed write is consumed, everything else is returned.
                setup: { let f: Box<dyn FnOnce(&mut pl_store::settings::Settings) + Send> = Box::new(|v| v.set_str("ui.theme", "dark")); (pl_logic::logic::shortcuts::WriteTracker::new(), pl_logic::logic::MemorySettings::new(), f) },
                run: |p: (pl_logic::logic::shortcuts::WriteTracker, pl_logic::logic::MemorySettings, Box<dyn FnOnce(&mut pl_store::settings::Settings) + Send>)| { let (t, s, f) = p; let taken = pl_logic::logic::shortcuts::WriteTracker::write_key(&t, &s, "ui.theme", f); (t, s, taken) },
            }
            // --- end e3 ---
            // --- e4: sync status and pairing ---
            pairing_normalize_code => pl_logic::logic::pairing::normalize_code {
                // A pasted line: separators, upper case, more than 8 characters.
                setup: " AbCd-EfGh-9xyz ",
                run: |text: &'static str| pl_logic::logic::pairing::normalize_code(text),
            }
            pairing_code_complete => pl_logic::logic::pairing::code_complete {
                setup: "abcd1234",
                run: |code: &'static str| pl_logic::logic::pairing::code_complete(code),
            }
            pairing_choose_server => pl_logic::logic::pairing::choose_server {
                // A self-hosted address: trimmed, parsed by pl-sync, its scheme read.
                setup: " http://192.0.2.10:3000/base ",
                run: |url: &'static str| pl_logic::logic::pairing::choose_server("rmfakecloud", url),
            }
            pairing_stored_server => pl_logic::logic::pairing::stored_server {
                setup: "http://192.0.2.10:3000",
                run: |url: &'static str| pl_logic::logic::pairing::stored_server(Some("rmfakecloud"), Some(url)),
            }
            pairing_apply_server => pl_logic::logic::pairing::apply_server {
                setup: (pl_store::settings::Settings::default(), pl_logic::logic::pairing::choose_server("rmfakecloud", "http://192.0.2.10:3000").expect("an accepted address")),
                run: |p: &mut (pl_store::settings::Settings, pl_logic::logic::pairing::ServerChoice)| pl_logic::logic::pairing::apply_server(&mut p.0, &p.1),
            }
            pairing_configured_server => pl_logic::logic::pairing::configured_server {
                setup: {
                    let mut settings = pl_store::settings::Settings::default();
                    settings.set_str("server.kind", "rmfakecloud");
                    settings.set_str("server.url", "https://192.0.2.10:3000");
                    settings
                },
                run: |s: &pl_store::settings::Settings| pl_logic::logic::pairing::configured_server(s),
            }
            pairing_probe_view => pl_logic::logic::pairing::probe_view {
                // An untrusted certificate: the fingerprint is copied into the answer.
                setup: Err(pl_sync::error::SyncError::Tls { fingerprint_sha256: "ab".repeat(32) }),
                run: |r: &Result<pl_sync::auth::ProbeResult, pl_sync::error::SyncError>| pl_logic::logic::pairing::probe_view(r),
            }
            pairing_pair_view => pl_logic::logic::pairing::pair_view {
                setup: pl_sync::engine::PairError::Other(500),
                run: |e: &pl_sync::engine::PairError| pl_logic::logic::pairing::pair_view(e),
            }
            pairing_notice_id => pl_logic::logic::pairing::notice_id {
                // The last notice of the match.
                setup: Some(pl_sync::engine::SyncNotice::EmptyAccount),
                run: |n: &Option<pl_sync::engine::SyncNotice>| pl_logic::logic::pairing::notice_id(n.as_ref(), true, true),
            }
            pairing_message_text => pl_logic::logic::pairing::message_text {
                // The table's last id: the longest search.
                setup: "localDataUnavailable",
                run: |id: &'static str| pl_logic::logic::pairing::message_text(id),
            }
            pairing_status_view => pl_logic::logic::pairing::status_view {
                // A full snapshot (paired, connected, a mirror fetching, a notice) and every input.
                setup: {
                    let snapshot = pl_sync::engine::SyncStatusSnapshot {
                        connected: true,
                        paired: true,
                        server_label: "192.0.2.10:3000".to_owned(),
                        last_sync_ms: Some(1_700_000_000_000),
                        fetching: Some((3, 10)),
                        downloads: vec![],
                        notice: Some(pl_sync::engine::SyncNotice::EmptyAccount),
                        unpair_pending: false,
                    };
                    let inputs = pl_logic::logic::pairing::StatusInputs {
                        cached_paired: true,
                        account: Some(pl_sync::auth::AccountInfo { account_id: "reader".to_owned(), scopes: vec!["sync:tortoise".to_owned()], sync15: true, level: Some("connect".to_owned()), expires_ms: 0 }),
                        keyring: Some(("KWallet".to_owned(), true)),
                        server: pl_sync::server::ServerKind::rmfakecloud("https://192.0.2.10:3000").ok(),
                        warning_dismissed: false,
                        offline: false,
                        restart_hint: false,
                    };
                    (snapshot, inputs)
                },
                run: |p: &(pl_sync::engine::SyncStatusSnapshot, pl_logic::logic::pairing::StatusInputs)| pl_logic::logic::pairing::status_view(Some(&p.0), &p.1),
            }
            pairing_status_event => pl_logic::logic::pairing::status_event {
                // A verify report: two hash lists reduced to counts.
                setup: pl_sync::engine::SyncEvent::Verified(pl_sync::mirror::VerifyReport { docs: 1000, blobs_checked: 4000, missing: vec![pl_format::ids::Hash::of(b"a")], corrupt: vec![pl_format::ids::Hash::of(b"b")] }),
                run: |e: &pl_sync::engine::SyncEvent| pl_logic::logic::pairing::status_event(e),
            }
            pairing_apply_status_event => pl_logic::logic::pairing::apply_status_event {
                // `apply_status_event` consumes the event, so the pair is taken by value; the inputs
                // are returned with the answer.
                setup: (pl_logic::logic::pairing::StatusInputs::default(), pl_logic::logic::pairing::StatusEvent::Paired(pl_sync::auth::AccountInfo { account_id: "reader".to_owned(), scopes: vec![], sync15: true, level: None, expires_ms: 0 })),
                run: |p: (pl_logic::logic::pairing::StatusInputs, pl_logic::logic::pairing::StatusEvent)| { let (mut inputs, event) = p; let verified = pl_logic::logic::pairing::apply_status_event(&mut inputs, event); (inputs, verified) },
            }
            pairing_forget_engine => pl_logic::logic::pairing::forget_engine {
                // An engine's account, offline state and hint (the account is dropped: the work).
                setup: pl_logic::logic::pairing::StatusInputs { account: Some(pl_sync::auth::AccountInfo { account_id: "reader".to_owned(), scopes: vec![], sync15: true, level: None, expires_ms: 0 }), offline: true, restart_hint: true, ..pl_logic::logic::pairing::StatusInputs::default() },
                run: |inputs: &mut pl_logic::logic::pairing::StatusInputs| pl_logic::logic::pairing::forget_engine(inputs),
            }
            pairing_cached_paired_update => pl_logic::logic::pairing::cached_paired_update {
                setup: pl_sync::engine::SyncStatusSnapshot { paired: true, ..pl_sync::engine::SyncStatusSnapshot::default() },
                run: |s: &pl_sync::engine::SyncStatusSnapshot| pl_logic::logic::pairing::cached_paired_update(Some(s), false),
            }
            pairing_engine_gate_new => pl_logic::logic::pairing::EngineGate::new {
                setup: (),
                run: |unit: ()| { let () = unit; pl_logic::logic::pairing::EngineGate::new() },
            }
            pairing_engine_gate_observe => pl_logic::logic::pairing::EngineGate::observe {
                // A new engine that has answered (its status says paired).
                setup: {
                    let (tx, events) = crossbeam_channel::bounded::<pl_sync::engine::SyncEvent>(1);
                    let status = std::sync::Arc::new(pl_sync::engine::SyncStatusSnapshot { paired: true, server_label: "192.0.2.10:3000".to_owned(), ..pl_sync::engine::SyncStatusSnapshot::default() });
                    (pl_logic::logic::pairing::EngineGate::new(), tx, events, status)
                },
                run: |p: &mut (pl_logic::logic::pairing::EngineGate, crossbeam_channel::Sender<pl_sync::engine::SyncEvent>, crossbeam_channel::Receiver<pl_sync::engine::SyncEvent>, std::sync::Arc<pl_sync::engine::SyncStatusSnapshot>)| pl_logic::logic::pairing::EngineGate::observe(&mut p.0, Some((&p.2, &p.3, true))),
            }
            pairing_apply_override => pl_logic::logic::pairing::apply_override {
                // A five-field override (the seam's usual size), the notice through the id table.
                setup: (pl_logic::logic::pairing::StatusView::default(), serde_json::json!({ "paired": true, "connected": false, "notice": "emptyAccount", "fetchDone": 3, "accountName": "reader" })),
                run: |p: &mut (pl_logic::logic::pairing::StatusView, serde_json::Value)| pl_logic::logic::pairing::apply_override(&mut p.0, &p.1),
            }
            pairing_same_server => pl_logic::logic::pairing::same_server {
                // Two self-hosted choices: the kinds and the addresses are compared.
                setup: (pl_logic::logic::pairing::choose_server("rmfakecloud", "http://192.0.2.10:3000").expect("an accepted address"), pl_logic::logic::pairing::choose_server("rmfakecloud", "http://192.0.2.10:3001").expect("an accepted address")),
                run: |p: &(pl_logic::logic::pairing::ServerChoice, pl_logic::logic::pairing::ServerChoice)| pl_logic::logic::pairing::same_server(&p.0, &p.1),
            }
            pairing_stored_choice => pl_logic::logic::pairing::stored_choice {
                setup: { let mut s = pl_store::settings::Settings::default(); s.set_str("server.kind", "rmfakecloud"); s.set_str("server.url", "http://192.0.2.10:3000"); s },
                run: |s: &pl_store::settings::Settings| pl_logic::logic::pairing::stored_choice(s),
            }
            pairing_server_stored => pl_logic::logic::pairing::server_stored {
                // The choice this object stored and the settings name: both are compared, parsed.
                setup: {
                    let choice = pl_logic::logic::pairing::choose_server("rmfakecloud", "http://192.0.2.10:3000").expect("an accepted address");
                    let mut settings = pl_store::settings::Settings::default();
                    pl_logic::logic::pairing::apply_server(&mut settings, &choice);
                    (choice, settings)
                },
                run: |p: &(pl_logic::logic::pairing::ServerChoice, pl_store::settings::Settings)| pl_logic::logic::pairing::server_stored(Some(&p.0), &p.0, &p.1),
            }
            pairing_reseed_server => pl_logic::logic::pairing::reseed_server {
                // Another writer stored another server.
                setup: {
                    let mine = pl_logic::logic::pairing::choose_server("rmfakecloud", "http://192.0.2.10:3000").expect("an accepted address");
                    let mut settings = pl_store::settings::Settings::default();
                    settings.set_str("server.kind", "rmfakecloud");
                    settings.set_str("server.url", "http://198.51.100.7:3000");
                    (mine, settings)
                },
                run: |p: &(pl_logic::logic::pairing::ServerChoice, pl_store::settings::Settings)| pl_logic::logic::pairing::reseed_server(Some(&p.0), &p.1),
            }
            pairing_reseed_ca_path => pl_logic::logic::pairing::reseed_ca_path {
                setup: { let mut s = pl_store::settings::Settings::default(); s.set_str("server.ca_path", "/config/ca/a.pem"); s },
                run: |s: &pl_store::settings::Settings| pl_logic::logic::pairing::reseed_ca_path(Some("/config/ca/b.pem"), s),
            }
            pairing_flow_pair_outcome => pl_logic::logic::pairing::flow::pair_outcome {
                // A TLS failure: its fingerprint is copied into the outcome.
                setup: pl_sync::engine::SyncEvent::PairFailed(pl_sync::engine::PairError::TlsUntrusted { fingerprint_sha256: "ab".repeat(32) }),
                run: |e: &pl_sync::engine::SyncEvent| pl_logic::logic::pairing::flow::pair_outcome(e),
            }
            pairing_flow_new => pl_logic::logic::pairing::flow::PairFlow::new {
                setup: (),
                run: |unit: ()| { let () = unit; pl_logic::logic::pairing::flow::PairFlow::new() },
            }
            pairing_flow_begin => pl_logic::logic::pairing::flow::PairFlow::begin {
                // A code sent to the running engine; `begin` consumes the code, so the triple is
                // taken by value and the flow and channel are returned with the step.
                setup: { let (tx, rx) = crossbeam_channel::bounded::<pl_sync::engine::SyncEvent>(1); (pl_logic::logic::pairing::flow::PairFlow::new(), "abcd1234".to_owned(), (tx, rx)) },
                run: |p: (pl_logic::logic::pairing::flow::PairFlow, String, (crossbeam_channel::Sender<pl_sync::engine::SyncEvent>, crossbeam_channel::Receiver<pl_sync::engine::SyncEvent>))| { let (mut flow, code, channel) = p; let step = pl_logic::logic::pairing::flow::PairFlow::begin(&mut flow, code, false, Some(&channel.1)); (flow, channel, step) },
            }
            pairing_flow_restarted => pl_logic::logic::pairing::flow::PairFlow::restarted {
                // A code that waited for a server switch goes to the new engine.
                setup: { let (tx, rx) = crossbeam_channel::bounded::<pl_sync::engine::SyncEvent>(1); let mut flow = pl_logic::logic::pairing::flow::PairFlow::new(); let _ = flow.begin("abcd1234".to_owned(), true, None); (flow, tx, rx) },
                run: |p: &mut (pl_logic::logic::pairing::flow::PairFlow, crossbeam_channel::Sender<pl_sync::engine::SyncEvent>, crossbeam_channel::Receiver<pl_sync::engine::SyncEvent>)| pl_logic::logic::pairing::flow::PairFlow::restarted(&mut p.0, false, Some(&p.2)),
            }
            pairing_flow_engine_now => pl_logic::logic::pairing::flow::PairFlow::engine_now {
                // A pairing sent to an engine that was replaced: it fails.
                setup: { let (tx, rx) = crossbeam_channel::bounded::<pl_sync::engine::SyncEvent>(1); let (tx2, rx2) = crossbeam_channel::bounded::<pl_sync::engine::SyncEvent>(1); let mut flow = pl_logic::logic::pairing::flow::PairFlow::new(); let _ = flow.begin("abcd1234".to_owned(), false, Some(&rx)); (flow, (tx, rx), (tx2, rx2)) },
                run: |p: &mut (pl_logic::logic::pairing::flow::PairFlow, (crossbeam_channel::Sender<pl_sync::engine::SyncEvent>, crossbeam_channel::Receiver<pl_sync::engine::SyncEvent>), (crossbeam_channel::Sender<pl_sync::engine::SyncEvent>, crossbeam_channel::Receiver<pl_sync::engine::SyncEvent>))| pl_logic::logic::pairing::flow::PairFlow::engine_now(&mut p.0, Some(&(p.2).1)),
            }
            pairing_flow_outcome => pl_logic::logic::pairing::flow::PairFlow::outcome {
                // The engine's answer to a sent pairing; `outcome` consumes it, so the pair is taken
                // by value and the flow and channel are returned with the answer.
                setup: { let (tx, rx) = crossbeam_channel::bounded::<pl_sync::engine::SyncEvent>(1); let mut flow = pl_logic::logic::pairing::flow::PairFlow::new(); let _ = flow.begin("abcd1234".to_owned(), false, Some(&rx)); let outcome = pl_logic::logic::pairing::flow::pair_outcome(&pl_sync::engine::SyncEvent::PairFailed(pl_sync::engine::PairError::CodeRejected)).expect("a pairing outcome"); (flow, outcome, (tx, rx)) },
                run: |p: (pl_logic::logic::pairing::flow::PairFlow, pl_logic::logic::pairing::flow::PairOutcome, (crossbeam_channel::Sender<pl_sync::engine::SyncEvent>, crossbeam_channel::Receiver<pl_sync::engine::SyncEvent>))| { let (mut flow, outcome, channel) = p; let shown = pl_logic::logic::pairing::flow::PairFlow::outcome(&mut flow, outcome); (flow, channel, shown) },
            }
            pairing_flow_lapse => pl_logic::logic::pairing::flow::PairFlow::lapse {
                // The timeout of the pairing that was sent.
                setup: { let (tx, rx) = crossbeam_channel::bounded::<pl_sync::engine::SyncEvent>(1); let mut flow = pl_logic::logic::pairing::flow::PairFlow::new(); let _ = flow.begin("abcd1234".to_owned(), false, Some(&rx)); (flow, tx, rx) },
                run: |p: &mut (pl_logic::logic::pairing::flow::PairFlow, crossbeam_channel::Sender<pl_sync::engine::SyncEvent>, crossbeam_channel::Receiver<pl_sync::engine::SyncEvent>)| pl_logic::logic::pairing::flow::PairFlow::lapse(&mut p.0, 1),
            }
            pairing_flow_cancel => pl_logic::logic::pairing::flow::PairFlow::cancel {
                // A sent pairing is dropped (its channel clone is released: the work).
                setup: { let (tx, rx) = crossbeam_channel::bounded::<pl_sync::engine::SyncEvent>(1); let mut flow = pl_logic::logic::pairing::flow::PairFlow::new(); let _ = flow.begin("abcd1234".to_owned(), false, Some(&rx)); (flow, tx, rx) },
                run: |p: &mut (pl_logic::logic::pairing::flow::PairFlow, crossbeam_channel::Sender<pl_sync::engine::SyncEvent>, crossbeam_channel::Receiver<pl_sync::engine::SyncEvent>)| pl_logic::logic::pairing::flow::PairFlow::cancel(&mut p.0),
            }
            pairing_paired_cache_new => pl_logic::logic::pairing::flow::PairedCache::new {
                setup: (),
                run: |unit: ()| { let () = unit; pl_logic::logic::pairing::flow::PairedCache::new() },
            }
            pairing_paired_cache_known => pl_logic::logic::pairing::flow::PairedCache::known {
                // A write the settings now hold: it is forgotten.
                setup: { let mut cache = pl_logic::logic::pairing::flow::PairedCache::new(); cache.wrote(true); cache },
                run: |c: &mut pl_logic::logic::pairing::flow::PairedCache| pl_logic::logic::pairing::flow::PairedCache::known(c, true),
            }
            pairing_paired_cache_wrote => pl_logic::logic::pairing::flow::PairedCache::wrote {
                setup: pl_logic::logic::pairing::flow::PairedCache::new(),
                run: |c: &mut pl_logic::logic::pairing::flow::PairedCache| pl_logic::logic::pairing::flow::PairedCache::wrote(c, true),
            }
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
            library_selection_summary_changed_100_of_1000 => pl_logic::logic::library::selection_summary_changed {
                // CR-E6-2: after a recompute of 1,000 rows with 100 selected and nothing about them changed (the
                // full O(selected) scan, the common case on a sync or thumbnail refresh).
                setup: {
                    let id = |n: u128| pl_format::ids::DocId(uuid::Uuid::from_u128(n));
                    let doc = |n: u128| pl_store::catalogue::DocRow {
                        id: id(n), index_hash: pl_format::ids::Hash::of(&n.to_le_bytes()), name: pl_format::ids::DocName::new(format!("Document {n:04}")),
                        parent: pl_format::json::Parent::Root, kind: pl_format::json::DocKind::Document, file_type: pl_format::json::FileType::Notebook,
                        pinned: false, deleted: false, page_count: 1, size_bytes: 1000 + n as u64,
                        created_ms: Some(n as i64), modified_ms: Some(n as i64), last_opened_ms: None,
                        tags: vec![], page_tags: vec![],
                        state: pl_store::catalogue::DocState::Ready, is_new: false, retry: None,
                    };
                    let snapshot = |size: u64| {
                        let mut docs: Vec<pl_store::catalogue::DocRow> = (1..=1000u128).map(doc).collect();
                        docs[500].size_bytes = size;
                        pl_store::catalogue::CatalogueSnapshot { generation: 1, root_hash: None, docs, last_full_sync_ms: Some(1) }
                    };
                    let query = pl_logic::logic::library::Query::default();
                    let old = pl_logic::logic::library::compute(&snapshot(1), &query);
                    let new = pl_logic::logic::library::compute(&snapshot(2), &query);
                    let keys: Vec<pl_logic::logic::library::RowKey> = old.rows.iter().step_by(10).map(|r| r.key).collect();
                    let mut selection = pl_logic::logic::library::Selection::default();
                    selection.select_all(&keys);
                    (old, new, selection)
                },
                run: |p: &(pl_logic::logic::library::Computed, pl_logic::logic::library::Computed, pl_logic::logic::library::Selection)| pl_logic::logic::library::selection_summary_changed(&p.0, &p.1, &p.2),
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
                run: |r: &mut pl_logic::logic::thumbs::ThumbRetry| pl_logic::logic::thumbs::ThumbRetry::stamp(r, pl_format::ids::DocId(uuid::Uuid::from_u128(1)), pl_format::ids::Hash::of(b"index"), Some(pl_format::ids::Hash::of(b"index"))),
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
                        retry.stamp(pl_format::ids::DocId(uuid::Uuid::from_u128(n)), stamp, Some(stamp));
                    }
                    (retry, pl_store::catalogue::CatalogueSnapshot { generation: 1, root_hash: None, docs, last_full_sync_ms: Some(1) })
                },
                run: |p: &mut (pl_logic::logic::thumbs::ThumbRetry, pl_store::catalogue::CatalogueSnapshot)| pl_logic::logic::thumbs::ThumbRetry::content_changed(&mut p.0, &p.1),
            }
            // --- end e5 ---
            // --- e9: tablet ---
            device_valid_address => pl_logic::logic::device::valid_address {
                // Eight addresses: IPv4, IPv6, two host names, and four refusals (a user@, a port, a space, empty).
                setup: ["192.0.2.40", "2001:db8::1", "remarkable", "remarkable.local", "root@192.0.2.40", "192.0.2.40:22", "a b", ""],
                run: |addrs: &[&'static str; 8]| addrs.iter().map(|a| pl_logic::logic::device::valid_address(a)).collect::<Vec<bool>>(),
            }
            device_message_text => pl_logic::logic::device::message_text {
                // Every id of the table, the fingerprint filled in where a text has %1.
                setup: pl_logic::logic::device::MESSAGE_IDS,
                run: |ids: &'static [&'static str]| ids.iter().map(|id| pl_logic::logic::device::message_text(id, "SHA256:c3ludGhldGljLWZpeHR1cmUta2V5LWZvci1iZW5jaA")).collect::<Vec<String>>(),
            }
            device_core_new => pl_logic::logic::device::DeviceCore::new {
                // A start with an address, a confirmed key and cached tablet information. `new` spawns its lane,
                // the keyring read and the backup listing on a current-thread runtime that is never driven, so
                // the case measures the start and the hand-off only (the spawned work is pl-device's and
                // pl-secrets', benchmarked there). The runtime is returned with the core: neither is dropped
                // inside the measurement.
                setup: {
                    let rt = pl_bench::rt();
                    let settings = pl_logic::logic::MemorySettings::new();
                    settings.set_str("tablet.address", "192.0.2.40");
                    settings.set_str("tablet.host_key_fp", "SHA256:c3ludGhldGljLWZpeHR1cmUta2V5LWZvci1iZW5jaA");
                    settings.write(Box::new(|s| pl_device::ssh::info::save_cached(s, &pl_device::ssh::TabletInfo { model: pl_device::ssh::TabletModel::Rm2, software: "3.20.0.1".to_owned(), read_ms: 1_700_000_000_000 })));
                    let env = pl_logic::logic::device::DeviceEnv {
                        settings: std::sync::Arc::new(settings),
                        secrets: std::sync::Arc::new(pl_secrets::memory::MemoryStore::new()),
                        rt: rt.handle().clone(),
                        on_change: Box::new(|| {}),
                        network: None,
                        ssh_port: 22,
                        default_backup_dir: std::path::PathBuf::from("/nonexistent/paperline-bench/tablet-backups"),
                        discovery: pl_device::discover::DiscoveryConfig::default(),
                    };
                    (env, rt)
                },
                run: |p: (pl_logic::logic::device::DeviceEnv, tokio::runtime::Runtime)| { let (env, rt) = p; (pl_logic::logic::device::DeviceCore::new(env), rt) },
            }
            device_core_view => pl_logic::logic::device::DeviceCore::view {
                // The view a drain copies: an address, a confirmed key and the cached tablet information.
                setup: {
                    let rt = pl_bench::rt();
                    let settings = pl_logic::logic::MemorySettings::new();
                    settings.set_str("tablet.address", "192.0.2.40");
                    settings.set_str("tablet.host_key_fp", "SHA256:c3ludGhldGljLWZpeHR1cmUta2V5LWZvci1iZW5jaA");
                    settings.write(Box::new(|s| pl_device::ssh::info::save_cached(s, &pl_device::ssh::TabletInfo { model: pl_device::ssh::TabletModel::Rm2, software: "3.20.0.1".to_owned(), read_ms: 1_700_000_000_000 })));
                    let env = pl_logic::logic::device::DeviceEnv {
                        settings: std::sync::Arc::new(settings),
                        secrets: std::sync::Arc::new(pl_secrets::memory::MemoryStore::new()),
                        rt: rt.handle().clone(),
                        on_change: Box::new(|| {}),
                        network: None,
                        ssh_port: 22,
                        default_backup_dir: std::path::PathBuf::from("/nonexistent/paperline-bench/tablet-backups"),
                        discovery: pl_device::discover::DiscoveryConfig::default(),
                    };
                    (pl_logic::logic::device::DeviceCore::new(env), rt)
                },
                run: |p: &(std::sync::Arc<pl_logic::logic::device::DeviceCore>, tokio::runtime::Runtime)| pl_logic::logic::device::DeviceCore::view(&p.0),
            }
            device_apply_override => pl_logic::logic::device::apply_override {
                // An override naming every field, two candidates included.
                setup: (pl_logic::logic::device::DeviceView::default(), serde_json::json!({
                    "state": "multiple", "address": "192.0.2.40", "foundBy": "lanScan", "ssh": "hostKeyChanged",
                    "hostKeyFingerprint": "SHA256:new", "previousHostKeyFingerprint": "SHA256:old", "model": "reMarkable 2",
                    "software": "3.20.0.1", "infoReadMs": 1_700_000_000_000_i64, "hasPassword": true, "message": "hostKeyChanged",
                    "backupState": "running", "backupPhase": "copying", "backupDone": 50, "backupTotal": 200, "backupsFinished": 1,
                    "backupPath": "/nonexistent/backup",
                    "candidates": [
                        { "address": "192.0.2.40", "banner": "SSH-2.0-dropbear_2099.1", "foundBy": "lanScan" },
                        { "address": "192.0.2.41", "banner": "SSH-2.0-dropbear_2099.1", "foundBy": "lanScan" }
                    ]
                })),
                run: |p: &mut (pl_logic::logic::device::DeviceView, serde_json::Value)| pl_logic::logic::device::apply_override(&mut p.0, &p.1),
            }
            device_model_name => pl_logic::logic::device::model_name {
                // The last known model of the search.
                setup: "paper-pro-move",
                run: |slug: &'static str| pl_logic::logic::device::model_name(slug),
            }
            device_backup_signals => pl_logic::logic::device::backup_signals {
                // One backup ended since the last drain.
                setup: (4_u64, 5_u64),
                run: |p: (u64, u64)| pl_logic::logic::device::backup_signals(p.0, p.1),
            }
            device_pending_keyring_new => pl_logic::logic::device::PendingKeyring::new {
                setup: (),
                run: |unit: ()| { let () = unit; pl_logic::logic::device::PendingKeyring::new() },
            }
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
            find_in_flight => pl_logic::logic::find::FindState::in_flight {
                // A page not in flight: every one of the (at most 8) searches in flight is looked at.
                setup: pl_logic::logic::find::FindState::start("word", false, 1200, &pl_logic::logic::find::PageSource::Pdf, 2400, 1).0,
                run: |s: &pl_logic::logic::find::FindState| pl_logic::logic::find::FindState::in_flight(s, 0),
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
                    static F: std::sync::OnceLock<(pl_store::catalogue::StoreHandle, std::sync::Arc<pl_store::blobs::BlobCache>, std::sync::Arc<rayon::ThreadPool>, Vec<pl_format::ids::DocId>)> = std::sync::OnceLock::new();
                    let (store, blobs, cpu, docs) = F.get_or_init(|| (include!("e10_catalogue.rs.in"))("describe-2400", true));
                    pl_logic::logic::session::SessionDriver::new(docs[0], pl_render::geom::DocKey(1), store.clone(), std::sync::Arc::clone(blobs), std::sync::Arc::clone(cpu))
                },
                run: |d: &mut pl_logic::logic::session::SessionDriver| { let cmds = pl_logic::logic::session::SessionDriver::open(d); assert_eq!(d.descriptors().len(), 2400); cmds },
                worker: "*::logic::session::describe_job",
            }
            session_driver_new => pl_logic::logic::session::SessionDriver::new {
                setup: {
                    static F: std::sync::OnceLock<(pl_store::catalogue::StoreHandle, std::sync::Arc<pl_store::blobs::BlobCache>, std::sync::Arc<rayon::ThreadPool>, Vec<pl_format::ids::DocId>)> = std::sync::OnceLock::new();
                    let (store, blobs, cpu, docs) = F.get_or_init(|| (include!("e10_catalogue.rs.in"))("driver-new", false));
                    (docs[0], store.clone(), std::sync::Arc::clone(blobs), std::sync::Arc::clone(cpu))
                },
                run: |p: (pl_format::ids::DocId, pl_store::catalogue::StoreHandle, std::sync::Arc<pl_store::blobs::BlobCache>, std::sync::Arc<rayon::ThreadPool>)| pl_logic::logic::session::SessionDriver::new(p.0, pl_render::geom::DocKey(1), p.1, p.2, p.3),
            }
            session_on_render_info => pl_logic::logic::session::SessionDriver::on_render {
                // The PDF's Info answers: the pages are described (on the CPU pool) and the local open is asked for
                // (`DriverCmd::RecordOpen`, which the shell writes; `on_open_recorded` is its own case); this measures the calling thread's
                // share: the hand-off and the view's state. No catalogue write, so no wait on its writer.
                setup: {
                    static F: std::sync::OnceLock<(pl_store::catalogue::StoreHandle, std::sync::Arc<pl_store::blobs::BlobCache>, std::sync::Arc<rayon::ThreadPool>, Vec<pl_format::ids::DocId>)> = std::sync::OnceLock::new();
                    let (store, blobs, cpu, docs) = F.get_or_init(|| (include!("e10_catalogue.rs.in"))("on-render-info", false));
                    let mut d = pl_logic::logic::session::SessionDriver::new(docs[1], pl_render::geom::DocKey(1), store.clone(), std::sync::Arc::clone(blobs), std::sync::Arc::clone(cpu));
                    let _ = d.open();
                    (d, Some(pl_render::pool::RenderEvent::Info { doc: pl_render::geom::DocKey(1), info: Ok(pl_render::geom::PdfInfo { pages: vec![pl_render::geom::PdfPageBox { crop_w_pt: 612.0, crop_h_pt: 792.0, rotate: 0 }; 3] }) }))
                },
                run: |p: &mut (pl_logic::logic::session::SessionDriver, Option<pl_render::pool::RenderEvent>)| pl_logic::logic::session::SessionDriver::on_render(&mut p.0, p.1.take().expect("the Info")),
            }
            session_on_page_error => pl_logic::logic::session::SessionDriver::on_page_error {
                setup: {
                    static F: std::sync::OnceLock<(pl_store::catalogue::StoreHandle, std::sync::Arc<pl_store::blobs::BlobCache>, std::sync::Arc<rayon::ThreadPool>, Vec<pl_format::ids::DocId>)> = std::sync::OnceLock::new();
                    let (store, blobs, cpu, docs) = F.get_or_init(|| (include!("e10_catalogue.rs.in"))("on-page-error", false));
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
                    let (store, blobs, cpu, docs) = F.get_or_init(|| (include!("e10_catalogue.rs.in"))("on-payload", false));
                    let mut d = pl_logic::logic::session::SessionDriver::new(docs[2], pl_render::geom::DocKey(1), store.clone(), std::sync::Arc::clone(blobs), std::sync::Arc::clone(cpu));
                    let _ = d.open();
                    d
                },
                run: |d: &mut pl_logic::logic::session::SessionDriver| pl_logic::logic::session::SessionDriver::on_payload(d, true),
            }
            session_on_payload_failed => pl_logic::logic::session::SessionDriver::on_payload_failed {
                setup: {
                    static F: std::sync::OnceLock<(pl_store::catalogue::StoreHandle, std::sync::Arc<pl_store::blobs::BlobCache>, std::sync::Arc<rayon::ThreadPool>, Vec<pl_format::ids::DocId>)> = std::sync::OnceLock::new();
                    let (store, blobs, cpu, docs) = F.get_or_init(|| (include!("e10_catalogue.rs.in"))("on-payload-failed", false));
                    let mut d = pl_logic::logic::session::SessionDriver::new(docs[2], pl_render::geom::DocKey(1), store.clone(), std::sync::Arc::clone(blobs), std::sync::Arc::clone(cpu));
                    let _ = d.open();
                    d
                },
                run: |d: &mut pl_logic::logic::session::SessionDriver| pl_logic::logic::session::SessionDriver::on_payload_failed(d, true),
            }
            session_submit_password => pl_logic::logic::session::SessionDriver::submit_password {
                setup: {
                    static F: std::sync::OnceLock<(pl_store::catalogue::StoreHandle, std::sync::Arc<pl_store::blobs::BlobCache>, std::sync::Arc<rayon::ThreadPool>, Vec<pl_format::ids::DocId>)> = std::sync::OnceLock::new();
                    let (store, blobs, cpu, docs) = F.get_or_init(|| (include!("e10_catalogue.rs.in"))("submit-password", false));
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
                    let (store, blobs, cpu, docs) = F.get_or_init(|| (include!("e10_catalogue.rs.in"))("retry", false));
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
                    let (store, blobs, cpu, docs) = F.get_or_init(|| (include!("e10_catalogue.rs.in"))("find", false));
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
                    let (store, blobs, cpu, docs) = F.get_or_init(|| (include!("e10_catalogue.rs.in"))("scan-text", false));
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
                    let (store, blobs, cpu, docs) = F.get_or_init(|| (include!("e10_catalogue.rs.in"))("reissue-find", false));
                    let mut d = { let mut d = pl_logic::logic::session::SessionDriver::new(docs[1], pl_render::geom::DocKey(1), store.clone(), std::sync::Arc::clone(blobs), std::sync::Arc::clone(cpu)); let _ = d.open(); let _ = d.on_render(pl_render::pool::RenderEvent::Info { doc: pl_render::geom::DocKey(1), info: Ok(pl_render::geom::PdfInfo { pages: vec![pl_render::geom::PdfPageBox { crop_w_pt: 612.0, crop_h_pt: 792.0, rotate: 0 }; 3] }) }); d };
                    let _ = d.find("placeholder", false);
                    d
                },
                run: |d: &mut pl_logic::logic::session::SessionDriver| pl_logic::logic::session::SessionDriver::reissue_find(d, 0, true),
            }
            session_find_next => pl_logic::logic::session::SessionDriver::find_next {
                setup: {
                    static F: std::sync::OnceLock<(pl_store::catalogue::StoreHandle, std::sync::Arc<pl_store::blobs::BlobCache>, std::sync::Arc<rayon::ThreadPool>, Vec<pl_format::ids::DocId>)> = std::sync::OnceLock::new();
                    let (store, blobs, cpu, docs) = F.get_or_init(|| (include!("e10_catalogue.rs.in"))("find-next", false));
                    { let mut d = pl_logic::logic::session::SessionDriver::new(docs[0], pl_render::geom::DocKey(1), store.clone(), std::sync::Arc::clone(blobs), std::sync::Arc::clone(cpu)); let _ = d.open(); let mut cmds = d.find("synthetic", false); while cmds.iter().any(|c| matches!(c, pl_logic::logic::session::DriverCmd::ScanText)) { cmds = d.scan_text(); } d }
                },
                run: |d: &mut pl_logic::logic::session::SessionDriver| pl_logic::logic::session::SessionDriver::find_next(d),
            }
            session_find_prev => pl_logic::logic::session::SessionDriver::find_prev {
                setup: {
                    static F: std::sync::OnceLock<(pl_store::catalogue::StoreHandle, std::sync::Arc<pl_store::blobs::BlobCache>, std::sync::Arc<rayon::ThreadPool>, Vec<pl_format::ids::DocId>)> = std::sync::OnceLock::new();
                    let (store, blobs, cpu, docs) = F.get_or_init(|| (include!("e10_catalogue.rs.in"))("find-prev", false));
                    { let mut d = pl_logic::logic::session::SessionDriver::new(docs[0], pl_render::geom::DocKey(1), store.clone(), std::sync::Arc::clone(blobs), std::sync::Arc::clone(cpu)); let _ = d.open(); let mut cmds = d.find("synthetic", false); while cmds.iter().any(|c| matches!(c, pl_logic::logic::session::DriverCmd::ScanText)) { cmds = d.scan_text(); } d }
                },
                run: |d: &mut pl_logic::logic::session::SessionDriver| pl_logic::logic::session::SessionDriver::find_prev(d),
            }
            session_close_find => pl_logic::logic::session::SessionDriver::close_find {
                setup: {
                    static F: std::sync::OnceLock<(pl_store::catalogue::StoreHandle, std::sync::Arc<pl_store::blobs::BlobCache>, std::sync::Arc<rayon::ThreadPool>, Vec<pl_format::ids::DocId>)> = std::sync::OnceLock::new();
                    let (store, blobs, cpu, docs) = F.get_or_init(|| (include!("e10_catalogue.rs.in"))("close-find", false));
                    { let mut d = pl_logic::logic::session::SessionDriver::new(docs[0], pl_render::geom::DocKey(1), store.clone(), std::sync::Arc::clone(blobs), std::sync::Arc::clone(cpu)); let _ = d.open(); let mut cmds = d.find("synthetic", false); while cmds.iter().any(|c| matches!(c, pl_logic::logic::session::DriverCmd::ScanText)) { cmds = d.scan_text(); } d }
                },
                run: |d: &mut pl_logic::logic::session::SessionDriver| pl_logic::logic::session::SessionDriver::close_find(d),
            }
            session_go_to_page => pl_logic::logic::session::SessionDriver::go_to_page {
                setup: {
                    static F: std::sync::OnceLock<(pl_store::catalogue::StoreHandle, std::sync::Arc<pl_store::blobs::BlobCache>, std::sync::Arc<rayon::ThreadPool>, Vec<pl_format::ids::DocId>)> = std::sync::OnceLock::new();
                    let (store, blobs, cpu, docs) = F.get_or_init(|| (include!("e10_catalogue.rs.in"))("go-to-page", false));
                    let mut d = pl_logic::logic::session::SessionDriver::new(docs[0], pl_render::geom::DocKey(1), store.clone(), std::sync::Arc::clone(blobs), std::sync::Arc::clone(cpu));
                    let _ = d.open();
                    d
                },
                run: |d: &mut pl_logic::logic::session::SessionDriver| pl_logic::logic::session::SessionDriver::go_to_page(d, 2),
            }
            session_set_hidden => pl_logic::logic::session::SessionDriver::set_hidden {
                setup: {
                    static F: std::sync::OnceLock<(pl_store::catalogue::StoreHandle, std::sync::Arc<pl_store::blobs::BlobCache>, std::sync::Arc<rayon::ThreadPool>, Vec<pl_format::ids::DocId>)> = std::sync::OnceLock::new();
                    let (store, blobs, cpu, docs) = F.get_or_init(|| (include!("e10_catalogue.rs.in"))("set-hidden", false));
                    let mut d = pl_logic::logic::session::SessionDriver::new(docs[0], pl_render::geom::DocKey(1), store.clone(), std::sync::Arc::clone(blobs), std::sync::Arc::clone(cpu));
                    let _ = d.open();
                    d
                },
                run: |d: &mut pl_logic::logic::session::SessionDriver| pl_logic::logic::session::SessionDriver::set_hidden(d, pl_logic::logic::session::HIDE_TEXT),
            }
            session_view => pl_logic::logic::session::SessionDriver::view {
                setup: {
                    static F: std::sync::OnceLock<(pl_store::catalogue::StoreHandle, std::sync::Arc<pl_store::blobs::BlobCache>, std::sync::Arc<rayon::ThreadPool>, Vec<pl_format::ids::DocId>)> = std::sync::OnceLock::new();
                    let (store, blobs, cpu, docs) = F.get_or_init(|| (include!("e10_catalogue.rs.in"))("view", false));
                    let mut d = pl_logic::logic::session::SessionDriver::new(docs[0], pl_render::geom::DocKey(1), store.clone(), std::sync::Arc::clone(blobs), std::sync::Arc::clone(cpu));
                    let _ = d.open();
                    d
                },
                run: |d: &pl_logic::logic::session::SessionDriver| pl_logic::logic::session::SessionDriver::view(d),
            }
            session_descriptors => pl_logic::logic::session::SessionDriver::descriptors {
                setup: {
                    static F: std::sync::OnceLock<(pl_store::catalogue::StoreHandle, std::sync::Arc<pl_store::blobs::BlobCache>, std::sync::Arc<rayon::ThreadPool>, Vec<pl_format::ids::DocId>)> = std::sync::OnceLock::new();
                    let (store, blobs, cpu, docs) = F.get_or_init(|| (include!("e10_catalogue.rs.in"))("descriptors", false));
                    let mut d = pl_logic::logic::session::SessionDriver::new(docs[0], pl_render::geom::DocKey(1), store.clone(), std::sync::Arc::clone(blobs), std::sync::Arc::clone(cpu));
                    let _ = d.open();
                    d
                },
                run: |d: &pl_logic::logic::session::SessionDriver| pl_logic::logic::session::SessionDriver::descriptors(d),
            }
            session_pdf_info => pl_logic::logic::session::SessionDriver::pdf_info {
                setup: {
                    static F: std::sync::OnceLock<(pl_store::catalogue::StoreHandle, std::sync::Arc<pl_store::blobs::BlobCache>, std::sync::Arc<rayon::ThreadPool>, Vec<pl_format::ids::DocId>)> = std::sync::OnceLock::new();
                    let (store, blobs, cpu, docs) = F.get_or_init(|| (include!("e10_catalogue.rs.in"))("pdf-info", false));
                    { let mut d = pl_logic::logic::session::SessionDriver::new(docs[1], pl_render::geom::DocKey(1), store.clone(), std::sync::Arc::clone(blobs), std::sync::Arc::clone(cpu)); let _ = d.open(); let _ = d.on_render(pl_render::pool::RenderEvent::Info { doc: pl_render::geom::DocKey(1), info: Ok(pl_render::geom::PdfInfo { pages: vec![pl_render::geom::PdfPageBox { crop_w_pt: 612.0, crop_h_pt: 792.0, rotate: 0 }; 3] }) }); d }
                },
                run: |d: &pl_logic::logic::session::SessionDriver| pl_logic::logic::session::SessionDriver::pdf_info(d),
            }
            session_methods => pl_logic::logic::session::SessionDriver::methods {
                setup: {
                    static F: std::sync::OnceLock<(pl_store::catalogue::StoreHandle, std::sync::Arc<pl_store::blobs::BlobCache>, std::sync::Arc<rayon::ThreadPool>, Vec<pl_format::ids::DocId>)> = std::sync::OnceLock::new();
                    let (store, blobs, cpu, docs) = F.get_or_init(|| (include!("e10_catalogue.rs.in"))("methods", false));
                    let mut d = pl_logic::logic::session::SessionDriver::new(docs[0], pl_render::geom::DocKey(1), store.clone(), std::sync::Arc::clone(blobs), std::sync::Arc::clone(cpu));
                    let _ = d.open();
                    d
                },
                run: |d: &pl_logic::logic::session::SessionDriver| pl_logic::logic::session::SessionDriver::methods(d),
            }
            session_find_quads => pl_logic::logic::session::SessionDriver::find_quads {
                setup: {
                    static F: std::sync::OnceLock<(pl_store::catalogue::StoreHandle, std::sync::Arc<pl_store::blobs::BlobCache>, std::sync::Arc<rayon::ThreadPool>, Vec<pl_format::ids::DocId>)> = std::sync::OnceLock::new();
                    let (store, blobs, cpu, docs) = F.get_or_init(|| (include!("e10_catalogue.rs.in"))("find-quads", false));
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
                    let (store, blobs, cpu, docs) = F.get_or_init(|| (include!("e10_catalogue.rs.in"))("find-text-hits", false));
                    { let mut d = pl_logic::logic::session::SessionDriver::new(docs[0], pl_render::geom::DocKey(1), store.clone(), std::sync::Arc::clone(blobs), std::sync::Arc::clone(cpu)); let _ = d.open(); let mut cmds = d.find("synthetic", false); while cmds.iter().any(|c| matches!(c, pl_logic::logic::session::DriverCmd::ScanText)) { cmds = d.scan_text(); } d }
                },
                run: |d: &pl_logic::logic::session::SessionDriver| pl_logic::logic::session::SessionDriver::find_text_hits(d),
            }
            session_on_open_recorded => pl_logic::logic::session::SessionDriver::on_open_recorded {
                // After the shell wrote the local open record (LIB-16; in setup here, through the catalogue): the row is
                // read again and the Info tab rebuilt. The write itself is pl-store's (`record_local_open`, its own case).
                setup: {
                    static F: std::sync::OnceLock<(pl_store::catalogue::StoreHandle, std::sync::Arc<pl_store::blobs::BlobCache>, std::sync::Arc<rayon::ThreadPool>, Vec<pl_format::ids::DocId>)> = std::sync::OnceLock::new();
                    let (store, blobs, cpu, docs) = F.get_or_init(|| (include!("e10_catalogue.rs.in"))("on-open-recorded", false));
                    let mut d = pl_logic::logic::session::SessionDriver::new(docs[0], pl_render::geom::DocKey(1), store.clone(), std::sync::Arc::clone(blobs), std::sync::Arc::clone(cpu));
                    let _ = d.open();
                    store.record_local_open(docs[0], 0, 1_700_000_000_000).expect("the local open record");
                    d
                },
                run: |d: &mut pl_logic::logic::session::SessionDriver| pl_logic::logic::session::SessionDriver::on_open_recorded(d),
            }
            session_find_scanning => pl_logic::logic::session::SessionDriver::find_scanning {
                setup: {
                    static F: std::sync::OnceLock<(pl_store::catalogue::StoreHandle, std::sync::Arc<pl_store::blobs::BlobCache>, std::sync::Arc<rayon::ThreadPool>, Vec<pl_format::ids::DocId>)> = std::sync::OnceLock::new();
                    let (store, blobs, cpu, docs) = F.get_or_init(|| (include!("e10_catalogue.rs.in"))("find-scanning", false));
                    let mut d = pl_logic::logic::session::SessionDriver::new(docs[0], pl_render::geom::DocKey(1), store.clone(), std::sync::Arc::clone(blobs), std::sync::Arc::clone(cpu));
                    let _ = d.open();
                    let _ = d.find("synthetic", false);
                    d
                },
                run: |d: &pl_logic::logic::session::SessionDriver| pl_logic::logic::session::SessionDriver::find_scanning(d),
            }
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
            // --- e14: editor seams ---
            session_apply_session_override => pl_logic::logic::session::apply_session_override {
                // The window test's state override: a state, a download count and one Info key.
                setup: (pl_logic::logic::session::SessionView::default(), serde_json::json!({"state": "downloading", "downloadDone": 1, "downloadTotal": 3, "docInfo": {"approximateTextLayout": "true"}})),
                run: |p: &mut (pl_logic::logic::session::SessionView, serde_json::Value)| { pl_logic::logic::session::apply_session_override(&mut p.0, &p.1); assert_eq!(p.0.state, "downloading"); },
            }
            // --- end e14 ---
            // --- e15: export ---
            export_format_parse => pl_logic::logic::export::Format::parse {
                // The last of the four names (every arm compared); the name comes from setup, so it is not folded.
                setup: "rmdoc".to_owned(),
                run: |name: &String| pl_logic::logic::export::Format::parse(name),
            }
            export_format_as_str => pl_logic::logic::export::Format::as_str {
                setup: pl_logic::logic::export::Format::Svg,
                run: |f: pl_logic::logic::export::Format| pl_logic::logic::export::Format::as_str(f),
            }
            export_format_extension => pl_logic::logic::export::Format::extension {
                setup: pl_logic::logic::export::Format::Png,
                run: |f: pl_logic::logic::export::Format| pl_logic::logic::export::Format::extension(f),
            }
            export_parse_request => pl_logic::logic::export::parse_request {
                // Three documents to a folder (each id parsed and checked).
                setup: (1..=3_u128).map(|n| uuid::Uuid::from_u128(n).hyphenated().to_string()).collect::<Vec<String>>(),
                run: |ids: &Vec<String>| pl_logic::logic::export::parse_request(ids, "pdf", &[], "/nonexistent/out", 0, true),
            }
            export_parse_request_pages => pl_logic::logic::export::parse_request {
                // One document and five selected pages (sorted and de-duplicated).
                setup: (vec![uuid::Uuid::from_u128(1).hyphenated().to_string()], vec![9_i64, 3, 7, 3, 1]),
                run: |p: &(Vec<String>, Vec<i64>)| pl_logic::logic::export::parse_request(&p.0, "png", &p.1, "/nonexistent/page.png", 300, false),
            }
            export_request_error_message_id => pl_logic::logic::export::RequestError::message_id {
                setup: pl_logic::logic::export::RequestError::DpiTooLarge,
                run: |e: pl_logic::logic::export::RequestError| pl_logic::logic::export::RequestError::message_id(e),
            }
            export_sanitize_file_name => pl_logic::logic::export::sanitize_file_name {
                // A 300-character name with separators and control characters (cut to 200 bytes).
                setup: "Notes/week\\1\u{7} ".repeat(20),
                run: |name: &String| pl_logic::logic::export::sanitize_file_name(name),
            }
            export_target_paths => pl_logic::logic::export::target_paths {
                // 50 documents into a folder, ten names each used five times (numbered (2) to (5)).
                setup: {
                    let docs: Vec<pl_format::ids::DocId> = (1..=50_u128).map(|n| pl_format::ids::DocId(uuid::Uuid::from_u128(n))).collect();
                    let names: Vec<(pl_format::ids::DocId, String)> = docs.iter().enumerate().map(|(i, d)| (*d, format!("Synthetic notes {}", i % 10))).collect();
                    (pl_logic::logic::export::Request { docs, format: pl_logic::logic::export::Format::Pdf, pages: None, dest: std::path::PathBuf::from("/nonexistent/out"), dpi: pl_logic::logic::export::DEFAULT_DPI, keep_password: false, replace: None }, names)
                },
                run: |p: &(pl_logic::logic::export::Request, Vec<(pl_format::ids::DocId, String)>)| pl_logic::logic::export::target_paths(&p.0, &p.1),
            }
            export_message_text => pl_logic::logic::export::message_text {
                // The last id of the table (from setup, so it is not folded).
                setup: "keyringLocked".to_owned(),
                run: |id: &String| pl_logic::logic::export::message_text(id),
            }
            export_error_id => pl_logic::logic::export::error_id {
                setup: pl_render::error::RenderError::MuPdf("this password cannot be kept on export: MuPDF stores at most 127 bytes".into()),
                run: |e: &pl_render::error::RenderError| pl_logic::logic::export::error_id(e),
            }
            export_fetch_failed_id => pl_logic::logic::export::fetch_failed_id {
                setup: true,
                run: |keyring: bool| pl_logic::logic::export::fetch_failed_id(keyring),
            }
            export_finish_id => pl_logic::logic::export::finish_id {
                setup: pl_logic::logic::export::Shortfall::TextSkipped,
                run: |what: pl_logic::logic::export::Shortfall| pl_logic::logic::export::finish_id(what),
            }
            export_layout_queue_new => pl_logic::logic::export::LayoutQueue::new {
                setup: (),
                run: |unit: ()| { let () = unit; pl_logic::logic::export::LayoutQueue::new() },
            }
            export_layout_queue_request => pl_logic::logic::export::LayoutQueue::request {
                // A one-paragraph block into an empty queue.
                setup: (pl_logic::logic::export::LayoutQueue::new(), pl_logic::logic::textstyle::Block { x: -468.0, y: 234.0, width: 936.0, content_hash: 1, paragraphs: vec![pl_logic::logic::textstyle::ParagraphBlock { code: pl_logic::logic::textstyle::StyleCode::Body, level: 0, checked: false, runs: vec![("Synthetic paragraph".to_owned(), false, false)] }], anchors: Vec::new(), truncated: false }),
                run: |p: (pl_logic::logic::export::LayoutQueue, pl_logic::logic::textstyle::Block)| { let (q, block) = p; let reply = pl_logic::logic::export::LayoutQueue::request(&q, block); (q, reply) },
            }
            export_layout_queue_take => pl_logic::logic::export::LayoutQueue::take {
                // One block waiting: it is taken.
                setup: { let q = pl_logic::logic::export::LayoutQueue::new(); let reply = q.request(pl_logic::logic::textstyle::Block { x: 0.0, y: 0.0, width: 936.0, content_hash: 2, paragraphs: Vec::new(), anchors: Vec::new(), truncated: false }); (q, reply) },
                run: |p: &(pl_logic::logic::export::LayoutQueue, crossbeam_channel::Receiver<pl_logic::logic::export::Layout>)| pl_logic::logic::export::LayoutQueue::take(&p.0),
            }
            export_layout_queue_submit => pl_logic::logic::export::LayoutQueue::submit {
                // A taken request answered with one line: the requester receives it.
                setup: {
                    let q = pl_logic::logic::export::LayoutQueue::new();
                    let reply = q.request(pl_logic::logic::textstyle::Block { x: 0.0, y: 0.0, width: 936.0, content_hash: 3, paragraphs: Vec::new(), anchors: Vec::new(), truncated: false });
                    let (id, _) = q.take().expect("the block");
                    let line = pl_render::vector::TextLine { x: 0.0, baseline_y: 120.0, size_px: 32.0, font: pl_render::vector::FontFace::PlexRegular, text: "Synthetic line".to_owned(), strike: false };
                    (q, reply, id, Some(vec![line]))
                },
                run: |p: &mut (pl_logic::logic::export::LayoutQueue, crossbeam_channel::Receiver<pl_logic::logic::export::Layout>, u64, Option<Vec<pl_render::vector::TextLine>>)| pl_logic::logic::export::LayoutQueue::submit(&p.0, p.2, p.3.take().expect("the lines"), Vec::new(), false),
            }
            export_layout_queue_pending => pl_logic::logic::export::LayoutQueue::pending {
                setup: { let q = pl_logic::logic::export::LayoutQueue::new(); let replies: Vec<crossbeam_channel::Receiver<pl_logic::logic::export::Layout>> = (0..4_u64).map(|n| q.request(pl_logic::logic::textstyle::Block { x: 0.0, y: 0.0, width: 936.0, content_hash: n, paragraphs: Vec::new(), anchors: Vec::new(), truncated: false })).collect(); (q, replies) },
                run: |p: &(pl_logic::logic::export::LayoutQueue, Vec<crossbeam_channel::Receiver<pl_logic::logic::export::Layout>>)| pl_logic::logic::export::LayoutQueue::pending(&p.0),
            }
            export_layout_queue_global => pl_logic::logic::export::layout_queue {
                setup: (),
                run: |unit: ()| { let () = unit; pl_logic::logic::export::layout_queue() },
            }
            export_planner_new => pl_logic::logic::export::ExportPlanner::new {
                setup: {
                    static F: std::sync::OnceLock<(pl_store::catalogue::StoreHandle, std::sync::Arc<pl_store::blobs::BlobCache>, std::sync::Arc<rayon::ThreadPool>, Vec<pl_format::ids::DocId>)> = std::sync::OnceLock::new();
                    let (store, blobs, _cpu, _docs) = F.get_or_init(|| (include!("e10_catalogue.rs.in"))("export-planner-new", false));
                    (store.clone(), std::sync::Arc::clone(blobs))
                },
                run: |p: (pl_store::catalogue::StoreHandle, std::sync::Arc<pl_store::blobs::BlobCache>)| pl_logic::logic::export::ExportPlanner::new(p.0, p.1, pl_render::vector::FontSet::default()),
            }
            export_planner_missing_files => pl_logic::logic::export::ExportPlanner::missing_files {
                // The 2-page notebook whose pages are not downloaded: every file is looked at.
                setup: {
                    static F: std::sync::OnceLock<(pl_store::catalogue::StoreHandle, std::sync::Arc<pl_store::blobs::BlobCache>, std::sync::Arc<rayon::ThreadPool>, Vec<pl_format::ids::DocId>)> = std::sync::OnceLock::new();
                    let (store, blobs, _cpu, docs) = F.get_or_init(|| (include!("e10_catalogue.rs.in"))("export-missing", false));
                    (pl_logic::logic::export::ExportPlanner::new(store.clone(), std::sync::Arc::clone(blobs), pl_render::vector::FontSet::default()), docs[2])
                },
                run: |p: &(pl_logic::logic::export::ExportPlanner, pl_format::ids::DocId)| { let missing = pl_logic::logic::export::ExportPlanner::missing_files(&p.0, p.1); assert!(missing.as_ref().is_ok_and(|m| !m.is_empty())); missing },
            }
            export_planner_rmdoc_files => pl_logic::logic::export::ExportPlanner::rmdoc_files {
                // The 3-page notebook: its .content, .metadata and three pages.
                setup: {
                    static F: std::sync::OnceLock<(pl_store::catalogue::StoreHandle, std::sync::Arc<pl_store::blobs::BlobCache>, std::sync::Arc<rayon::ThreadPool>, Vec<pl_format::ids::DocId>)> = std::sync::OnceLock::new();
                    let (store, blobs, _cpu, docs) = F.get_or_init(|| (include!("e10_catalogue.rs.in"))("export-rmdoc", false));
                    (pl_logic::logic::export::ExportPlanner::new(store.clone(), std::sync::Arc::clone(blobs), pl_render::vector::FontSet::default()), docs[0])
                },
                run: |p: &(pl_logic::logic::export::ExportPlanner, pl_format::ids::DocId)| { let files = pl_logic::logic::export::ExportPlanner::rmdoc_files(&p.0, p.1); assert!(files.as_ref().is_ok_and(|f| f.len() >= 5)); files },
            }
            export_planner_page_count => pl_logic::logic::export::ExportPlanner::page_count {
                // Index "Scale": a 2,400-page notebook (only its .content is read).
                setup: {
                    static F: std::sync::OnceLock<(pl_store::catalogue::StoreHandle, std::sync::Arc<pl_store::blobs::BlobCache>, std::sync::Arc<rayon::ThreadPool>, Vec<pl_format::ids::DocId>)> = std::sync::OnceLock::new();
                    let (store, blobs, _cpu, docs) = F.get_or_init(|| (include!("e10_catalogue.rs.in"))("export-page-count", true));
                    (pl_logic::logic::export::ExportPlanner::new(store.clone(), std::sync::Arc::clone(blobs), pl_render::vector::FontSet::default()), docs[0])
                },
                run: |p: &(pl_logic::logic::export::ExportPlanner, pl_format::ids::DocId)| { let n = pl_logic::logic::export::ExportPlanner::page_count(&p.0, p.1, None); assert_eq!(n, Ok(2400)); n },
            }
            export_planner_job => pl_logic::logic::export::ExportPlanner::job {
                // Two pages of the typed-text notebook, no layout (`no_text`): each page's .rm, template and block.
                setup: {
                    static F: std::sync::OnceLock<(pl_store::catalogue::StoreHandle, std::sync::Arc<pl_store::blobs::BlobCache>, std::sync::Arc<rayon::ThreadPool>, Vec<pl_format::ids::DocId>)> = std::sync::OnceLock::new();
                    let (store, blobs, _cpu, docs) = F.get_or_init(|| (include!("e10_catalogue.rs.in"))("export-job", false));
                    let planner = pl_logic::logic::export::ExportPlanner::new(store.clone(), std::sync::Arc::clone(blobs), pl_render::vector::FontSet::default());
                    let request = pl_logic::logic::export::Request { docs: vec![docs[0]], format: pl_logic::logic::export::Format::Pdf, pages: Some(vec![0, 1]), dest: std::path::PathBuf::from("/nonexistent/out.pdf"), dpi: pl_logic::logic::export::DEFAULT_DPI, keep_password: false, replace: None };
                    (planner, docs[0], request)
                },
                run: |p: &(pl_logic::logic::export::ExportPlanner, pl_format::ids::DocId, pl_logic::logic::export::Request)| { let job = pl_logic::logic::export::ExportPlanner::job(&p.0, p.1, &p.2, p.2.dest.clone(), None, None, &|_| None); assert!(job.as_ref().is_ok_and(|j| j.pages.len() == 2)); job },
            }
            export_planner_take_shortfall => pl_logic::logic::export::ExportPlanner::take_shortfall {
                setup: {
                    static F: std::sync::OnceLock<(pl_store::catalogue::StoreHandle, std::sync::Arc<pl_store::blobs::BlobCache>, std::sync::Arc<rayon::ThreadPool>, Vec<pl_format::ids::DocId>)> = std::sync::OnceLock::new();
                    let (store, blobs, _cpu, docs) = F.get_or_init(|| (include!("e10_catalogue.rs.in"))("export-take-shortfall", false));
                    let planner = pl_logic::logic::export::ExportPlanner::new(store.clone(), std::sync::Arc::clone(blobs), pl_render::vector::FontSet::default());
                    let request = pl_logic::logic::export::Request { docs: vec![docs[0]], format: pl_logic::logic::export::Format::Pdf, pages: Some(vec![0]), dest: std::path::PathBuf::from("/nonexistent/out.pdf"), dpi: pl_logic::logic::export::DEFAULT_DPI, keep_password: false, replace: None };
                    let _ = planner.job(docs[0], &request, request.dest.clone(), None, None, &|_| None);
                    planner
                },
                run: |p: &pl_logic::logic::export::ExportPlanner| pl_logic::logic::export::ExportPlanner::take_shortfall(p),
            }
            export_planner_limited => pl_logic::logic::export::ExportPlanner::limited {
                setup: {
                    static F: std::sync::OnceLock<(pl_store::catalogue::StoreHandle, std::sync::Arc<pl_store::blobs::BlobCache>, std::sync::Arc<rayon::ThreadPool>, Vec<pl_format::ids::DocId>)> = std::sync::OnceLock::new();
                    let (store, blobs, _cpu, _docs) = F.get_or_init(|| (include!("e10_catalogue.rs.in"))("export-limited", false));
                    (pl_logic::logic::export::ExportPlanner::new(store.clone(), std::sync::Arc::clone(blobs), pl_render::vector::FontSet::default()), std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)))
                },
                run: |p: (pl_logic::logic::export::ExportPlanner, std::sync::Arc<std::sync::atomic::AtomicBool>)| pl_logic::logic::export::ExportPlanner::limited(p.0, p.1, pl_logic::logic::export::JOB_BUDGET),
            }
            export_planner_missing_templates => pl_logic::logic::export::ExportPlanner::missing_templates {
                // Every page of the 3-page notebook on a built-in template: each is looked at, none names a document.
                setup: {
                    static F: std::sync::OnceLock<(pl_store::catalogue::StoreHandle, std::sync::Arc<pl_store::blobs::BlobCache>, std::sync::Arc<rayon::ThreadPool>, Vec<pl_format::ids::DocId>)> = std::sync::OnceLock::new();
                    let (store, blobs, _cpu, docs) = F.get_or_init(|| (include!("e10_catalogue.rs.in"))("export-missing-templates", false));
                    (pl_logic::logic::export::ExportPlanner::new(store.clone(), std::sync::Arc::clone(blobs), pl_render::vector::FontSet::default()), docs[0])
                },
                run: |p: &(pl_logic::logic::export::ExportPlanner, pl_format::ids::DocId)| { let wanted = pl_logic::logic::export::ExportPlanner::missing_templates(&p.0, p.1, None); assert!(wanted.as_ref().is_ok_and(Vec::is_empty)); wanted },
            }
            session_driver_password => pl_logic::logic::session::SessionDriver::password {
                // CR-E15-2: the password an open session hands to an export (none for a notebook).
                setup: {
                    static F: std::sync::OnceLock<(pl_store::catalogue::StoreHandle, std::sync::Arc<pl_store::blobs::BlobCache>, std::sync::Arc<rayon::ThreadPool>, Vec<pl_format::ids::DocId>)> = std::sync::OnceLock::new();
                    let (store, blobs, cpu, docs) = F.get_or_init(|| (include!("e10_catalogue.rs.in"))("driver-password", false));
                    pl_logic::logic::session::SessionDriver::new(docs[0], pl_render::geom::DocKey(1), store.clone(), std::sync::Arc::clone(blobs), std::sync::Arc::clone(cpu))
                },
                run: |d: &pl_logic::logic::session::SessionDriver| pl_logic::logic::session::SessionDriver::password(d),
            }
            // --- end e15 ---
            // --- e16: accessibility ---
            // The canvas's text alternative of a two-paragraph page (a heading and a body paragraph, the library's
            // typed-text page): its scene borrows its file, so both live in statics built in setup.
            session_page_text => pl_logic::logic::session::page_text {
                setup: {
                    static F: std::sync::OnceLock<Result<pl_format::rm::file::RmFile, pl_format::ids::FormatError>> = std::sync::OnceLock::new();
                    static S: std::sync::OnceLock<pl_format::rm::scene::SceneView<'static>> = std::sync::OnceLock::new();
                    S.get_or_init(|| { let page = pl_format::fixtures::notebook(16, 1, &pl_format::fixtures::PageSpec { strokes: 0, points_per_stroke: 0, layers: 1, text: true, template: "Blank" }).files.into_iter().find(|(name, _)| name.ends_with(".rm")).expect("a page").1; F.get_or_init(|| pl_format::rm::file::RmFile::parse(&page)).as_ref().expect("the page parses").scene().expect("its scene") }).text().expect("its typed text")
                },
                run: |text: &'static pl_format::rm::scene::TextView<'static>| pl_logic::logic::session::page_text(text),
            }
            // --- end e16 ---
            // --- f2a: perf ---
            perf_mark_name => pl_logic::logic::perf::Mark::name {
                setup: pl_logic::logic::perf::Mark::ViewportSharp,
                run: |m: &pl_logic::logic::perf::Mark| pl_logic::logic::perf::Mark::name(*m),
            }
            perf_mark_from_code => pl_logic::logic::perf::Mark::from_code {
                setup: 5_u8,
                run: |c: &u8| pl_logic::logic::perf::Mark::from_code(*c),
            }
            perf_encode_line => pl_logic::logic::perf::encode_line {
                setup: pl_logic::logic::perf::Record::Frame { t_ns: 123_456_789, window: 1, sync_ns: 812_000, gui_ns: 1_500_000, render_ns: 2_300_000 },
                run: |r: &pl_logic::logic::perf::Record| { let mut out = Vec::with_capacity(96); pl_logic::logic::perf::encode_line(r, &mut out); out },
            }
            perf_sink_open => pl_logic::logic::perf::PerfSink::open {
                setup: tempfile::TempDir::new().expect("temp dir"),
                run: |d: &tempfile::TempDir| pl_logic::logic::perf::PerfSink::open(&d.path().join("open.jsonl"), 64),
            }
            perf_sink_now_ns => pl_logic::logic::perf::PerfSink::now_ns {
                setup: { let d = tempfile::TempDir::new().expect("temp dir"); let s = pl_logic::logic::perf::PerfSink::open(&d.path().join("m.jsonl"), 64).expect("sink"); (s, d) },
                run: |p: &(pl_logic::logic::perf::PerfSink, tempfile::TempDir)| pl_logic::logic::perf::PerfSink::now_ns(&p.0),
            }
            perf_sink_mark => pl_logic::logic::perf::PerfSink::mark {
                setup: { let d = tempfile::TempDir::new().expect("temp dir"); let s = pl_logic::logic::perf::PerfSink::open(&d.path().join("m.jsonl"), 4096).expect("sink"); (s, d) },
                run: |p: &(pl_logic::logic::perf::PerfSink, tempfile::TempDir)| { for i in 0..64 { pl_logic::logic::perf::PerfSink::mark(&p.0, pl_logic::logic::perf::Mark::Viewport, i); } },
            }
            perf_sink_frame => pl_logic::logic::perf::PerfSink::frame {
                setup: { let d = tempfile::TempDir::new().expect("temp dir"); let s = pl_logic::logic::perf::PerfSink::open(&d.path().join("m.jsonl"), 4096).expect("sink"); (s, d) },
                run: |p: &(pl_logic::logic::perf::PerfSink, tempfile::TempDir)| { for i in 0..64 { pl_logic::logic::perf::PerfSink::frame(&p.0, 0, i, i, i); } },
            }
            perf_sink_last => pl_logic::logic::perf::PerfSink::last {
                setup: { let d = tempfile::TempDir::new().expect("temp dir"); let s = pl_logic::logic::perf::PerfSink::open(&d.path().join("m.jsonl"), 64).expect("sink"); s.mark(pl_logic::logic::perf::Mark::Viewport, 4000); (s, d) },
                run: |p: &(pl_logic::logic::perf::PerfSink, tempfile::TempDir)| pl_logic::logic::perf::PerfSink::last(&p.0, pl_logic::logic::perf::Mark::Viewport),
            }
            perf_sink_dropped => pl_logic::logic::perf::PerfSink::dropped {
                setup: { let d = tempfile::TempDir::new().expect("temp dir"); let s = pl_logic::logic::perf::PerfSink::open(&d.path().join("m.jsonl"), 64).expect("sink"); (s, d) },
                run: |p: &(pl_logic::logic::perf::PerfSink, tempfile::TempDir)| pl_logic::logic::perf::PerfSink::dropped(&p.0),
            }
            perf_sink_flush => pl_logic::logic::perf::PerfSink::flush {
                setup: { let d = tempfile::TempDir::new().expect("temp dir"); let s = pl_logic::logic::perf::PerfSink::open(&d.path().join("m.jsonl"), 256).expect("sink"); for i in 0..32 { s.mark(pl_logic::logic::perf::Mark::Step, i); } (s, d) },
                run: |p: &(pl_logic::logic::perf::PerfSink, tempfile::TempDir)| pl_logic::logic::perf::PerfSink::flush(&p.0, std::time::Duration::from_secs(5)),
            }
            perf_tracker_new => pl_logic::logic::perf::ViewportTracker::new {
                setup: (),
                run: |unit: &()| { let () = *unit; pl_logic::logic::perf::ViewportTracker::new() },
            }
            perf_tracker_begin => pl_logic::logic::perf::ViewportTracker::begin {
                setup: (pl_logic::logic::perf::ViewportTracker::new(), (0..20_u16).map(|i| (3_u32, 2_i8, i % 4, i / 4)).collect::<Vec<_>>()),
                run: |p: &mut (pl_logic::logic::perf::ViewportTracker, Vec<(u32, i8, u16, u16)>)| pl_logic::logic::perf::ViewportTracker::begin(&mut p.0, 1, 3, &p.1, true),
            }
            perf_tracker_tile_delivered => pl_logic::logic::perf::ViewportTracker::tile_delivered {
                setup: { let mut t = pl_logic::logic::perf::ViewportTracker::new(); let v: Vec<(u32, i8, u16, u16)> = (0..20_u16).map(|i| (3, 2, i % 4, i / 4)).collect(); t.begin(1, 3, &v, false); t },
                run: |t: &mut pl_logic::logic::perf::ViewportTracker| { for i in 0..20_u16 { pl_logic::logic::perf::ViewportTracker::tile_delivered(t, 3, 2, i % 4, i / 4); } },
            }
            perf_tracker_ink_delivered => pl_logic::logic::perf::ViewportTracker::ink_delivered {
                setup: pl_logic::logic::perf::ViewportTracker::new(),
                run: |t: &mut pl_logic::logic::perf::ViewportTracker| pl_logic::logic::perf::ViewportTracker::ink_delivered(t, 0),
            }
            perf_tracker_ink_settled => pl_logic::logic::perf::ViewportTracker::ink_settled {
                setup: pl_logic::logic::perf::ViewportTracker::new(),
                run: |t: &mut pl_logic::logic::perf::ViewportTracker| pl_logic::logic::perf::ViewportTracker::ink_settled(t),
            }
            perf_tracker_state => pl_logic::logic::perf::ViewportTracker::state {
                setup: pl_logic::logic::perf::ViewportTracker::new(),
                run: |t: &pl_logic::logic::perf::ViewportTracker| pl_logic::logic::perf::ViewportTracker::state(t),
            }
            // --- end f2a ---
        }
    };
}
