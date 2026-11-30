// SPDX-License-Identifier: AGPL-3.0-or-later
// Benchmark cases for every pub fn in pl-store; included by divan.rs and gungraun.rs.
// Each task adds cases only between its own two marker lines.
macro_rules! cases {
    ($harness:ident) => {
        pl_bench::benches! { $harness;
            // --- a11: blob cache ---
            // --- end a11 ---
            // --- a12: catalogue ---
            // --- end a12 ---
            // --- a14: paths and settings ---
            paths_for_tests => pl_store::paths::Paths::for_tests {
                setup: std::path::PathBuf::from("/bench/root"),
                run: |root: std::path::PathBuf| pl_store::paths::Paths::for_tests(&root),
            }
            paths_account_dir => pl_store::paths::Paths::account_dir {
                setup: (pl_store::paths::Paths::for_tests(std::path::Path::new("/bench/root")), pl_store::paths::AccountKey::derive("https://bench.invalid", "bench")),
                run: |s: (pl_store::paths::Paths, pl_store::paths::AccountKey)| pl_store::paths::Paths::account_dir(&s.0, &s.1),
            }
            paths_quarantine_dir => pl_store::paths::Paths::quarantine_dir {
                setup: pl_store::paths::Paths::for_tests(std::path::Path::new("/bench/root")),
                run: |p: pl_store::paths::Paths| pl_store::paths::Paths::quarantine_dir(&p),
            }
            paths_logs_dir => pl_store::paths::Paths::logs_dir {
                setup: pl_store::paths::Paths::for_tests(std::path::Path::new("/bench/root")),
                run: |p: pl_store::paths::Paths| pl_store::paths::Paths::logs_dir(&p),
            }
            paths_settings_file => pl_store::paths::Paths::settings_file {
                setup: pl_store::paths::Paths::for_tests(std::path::Path::new("/bench/root")),
                run: |p: pl_store::paths::Paths| pl_store::paths::Paths::settings_file(&p),
            }
            account_key_derive => pl_store::paths::AccountKey::derive {
                setup: (String::from("https://cloud.example.test"), String::from("user-0001")),
                run: |s: (String, String)| pl_store::paths::AccountKey::derive(&s.0, &s.1),
            }
            settings_load => pl_store::settings::Settings::load {
                setup: { let dir = tempfile::tempdir().unwrap(); let path = dir.path().join("settings.toml"); std::fs::write(&path, "[server]\nkind = \"rmfakecloud\"\nurl = \"https://cloud.example.test\"\n\n[sync]\ninterval_min = 15\nat_startup = true\n\n[ui]\ntheme = \"dark\"   # dark\nreopen_windows = true\n\n[library]\nlayout = \"grid\"\ngrid_zoom = 100\n\n[library.view.files]\nsort = \"modified\"\ndescending = true\n\n[shortcuts]\nfind = \"Ctrl+F\"\n").unwrap(); (dir, path) },
                run: |s: (tempfile::TempDir, std::path::PathBuf)| { let loaded = pl_store::settings::Settings::load(&s.1); (s, loaded) },
            }
            settings_save => pl_store::settings::Settings::save {
                setup: { let dir = tempfile::tempdir().unwrap(); let mut st = pl_store::settings::Settings::default(); st.set_str("server.url", "https://cloud.example.test"); st.set_i64("sync.interval_min", 15); st.set_str("ui.theme", "dark"); st.set_str("library.view.files.sort", "modified"); st.set_shortcut("find", Some("Ctrl+F")); let path = dir.path().join("settings.toml"); (dir, st, path) },
                run: |s: (tempfile::TempDir, pl_store::settings::Settings, std::path::PathBuf)| { let ok = pl_store::settings::Settings::save(&s.1, &s.2).is_ok(); (s, ok) },
            }
            settings_save_over_existing => pl_store::settings::Settings::save {
                setup: { let dir = tempfile::tempdir().unwrap(); let path = dir.path().join("settings.toml"); std::fs::write(&path, "[server]\nkind = \"rmfakecloud\"\nurl = \"https://cloud.example.test\"\n\n[sync]\ninterval_min = 15\nat_startup = true\n\n[ui]\ntheme = \"dark\"   # dark\nreopen_windows = true\n\n[library]\nlayout = \"grid\"\ngrid_zoom = 100\n\n[library.view.files]\nsort = \"modified\"\ndescending = true\n\n[shortcuts]\nfind = \"Ctrl+F\"\n").unwrap(); let mut st = pl_store::settings::Settings::load(&path).unwrap(); st.set_str("ui.theme", "light"); (dir, st, path) },
                run: |s: (tempfile::TempDir, pl_store::settings::Settings, std::path::PathBuf)| { let ok = pl_store::settings::Settings::save(&s.1, &s.2).is_ok(); (s, ok) },
            }
            settings_get_str => pl_store::settings::Settings::get_str {
                setup: { let mut st = pl_store::settings::Settings::default(); st.set_str("ui.theme", "dark"); st.set_str("library.view.files.sort", "modified"); st },
                run: |st: pl_store::settings::Settings| { let v = pl_store::settings::Settings::get_str(&st, "library.view.files.sort"); (st, v) },
            }
            settings_set_str => pl_store::settings::Settings::set_str {
                setup: { let mut st = pl_store::settings::Settings::default(); st.set_str("ui.theme", "dark"); st },
                run: |st: pl_store::settings::Settings| { let mut st = st; pl_store::settings::Settings::set_str(&mut st, "ui.theme", "light"); st },
            }
            settings_get_bool => pl_store::settings::Settings::get_bool {
                setup: { let mut st = pl_store::settings::Settings::default(); st.set_bool("sync.at_startup", false); st },
                run: |st: pl_store::settings::Settings| { let v = pl_store::settings::Settings::get_bool(&st, "sync.at_startup"); (st, v) },
            }
            settings_set_bool => pl_store::settings::Settings::set_bool {
                setup: pl_store::settings::Settings::default(),
                run: |st: pl_store::settings::Settings| { let mut st = st; pl_store::settings::Settings::set_bool(&mut st, "ui.reopen_windows", false); st },
            }
            settings_get_i64 => pl_store::settings::Settings::get_i64 {
                setup: { let mut st = pl_store::settings::Settings::default(); st.set_i64("sync.interval_min", 15); st },
                run: |st: pl_store::settings::Settings| { let v = pl_store::settings::Settings::get_i64(&st, "sync.interval_min"); (st, v) },
            }
            settings_set_i64 => pl_store::settings::Settings::set_i64 {
                setup: pl_store::settings::Settings::default(),
                run: |st: pl_store::settings::Settings| { let mut st = st; pl_store::settings::Settings::set_i64(&mut st, "tablet.info_read_ms", 1_800_000_000_000); st },
            }
            settings_shortcut => pl_store::settings::Settings::shortcut {
                setup: { let mut st = pl_store::settings::Settings::default(); st.set_shortcut("find", Some("Ctrl+F")); st },
                run: |st: pl_store::settings::Settings| { let v = pl_store::settings::Settings::shortcut(&st, "find"); (st, v) },
            }
            settings_set_shortcut => pl_store::settings::Settings::set_shortcut {
                setup: pl_store::settings::Settings::default(),
                run: |st: pl_store::settings::Settings| { let mut st = st; pl_store::settings::Settings::set_shortcut(&mut st, "find", Some("Ctrl+Shift+F")); st },
            }
            // --- end a14 ---
        }
    };
}
