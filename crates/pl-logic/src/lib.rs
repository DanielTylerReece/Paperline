// SPDX-License-Identifier: AGPL-3.0-or-later
//! The behaviour behind the bridge QObjects, as plain Rust with no Qt in its dependency tree:
//! `logic` (one module per QObject, plus `SettingsAccess`) and `notify` (the coalescing path from
//! worker threads to a QObject). `pl_bridge` re-exports both modules, so their paths are also
//! `pl_bridge::logic::…` and `pl_bridge::notify::…`. Benchmarked in `benches/cases.rs`.
pub mod logic;
pub mod notify;

#[cfg(test)]
mod tests {
    use crate::logic::{MemorySettings, SettingsAccess};
    use crate::notify::GuiNotifier;

    /// The reason pl-logic exists (E1a split round): its binaries link no Qt library. cxx-qt links
    /// every Qt module, with whole-archive initialisers, into anything that links it, and Qt's
    /// start-up allocations broke gungraun's DHAT parsing and made Callgrind counts drift. This
    /// unit-test binary holds all of pl-logic's code and what it uses; the test uses both modules so
    /// their code is certainly linked.
    #[test]
    fn no_qt_library_is_mapped_into_the_process() {
        let settings = MemorySettings::new();
        settings.set_bool("sync.at_startup", false);
        assert_eq!(settings.get_bool("sync.at_startup"), Some(false));
        let notifier = GuiNotifier::<u8>::new(Box::new(|| true));
        notifier.sender().send(1);
        let mut out = Vec::new();
        notifier.drain_into(&mut out);
        assert_eq!(out, vec![1]);
        let maps = std::fs::read_to_string("/proc/self/maps").expect("Linux /proc/self/maps");
        let qt: Vec<&str> = maps
            .lines()
            .filter(|l| l.contains("libQt") || l.contains("libicu"))
            .collect();
        assert!(qt.is_empty(), "pl-logic must not link Qt; mapped: {qt:?}");
    }

    /// The same property by structure, whatever the linker keeps: no crate in pl-logic's normal,
    /// build or dev dependency tree is a cxx or Qt crate, or pl_bridge. Dev-dependencies count
    /// because the bench binaries (divan, gungraun) and the integration tests link them.
    ///
    /// The nested `cargo tree` runs offline and reads only sources that a build of pl-logic has
    /// already fetched, but it takes cargo's package-cache lock: while another cargo holds that lock
    /// (say, a concurrent download into the shared `~/.cargo`) it waits rather than fails. With
    /// `CARGO` unset (the test binary run outside cargo) it needs `cargo` on PATH.
    #[test]
    fn the_dependency_tree_names_no_qt_crate() {
        let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
        let out = std::process::Command::new(cargo)
            .args([
                "tree",
                "--locked",
                "--offline",
                "-p",
                "pl-logic",
                "-e",
                "normal,build,dev",
                "--prefix",
                "none",
                "--format",
                "{p}",
            ])
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .output()
            .expect("cargo tree runs");
        assert!(
            out.status.success(),
            "cargo tree failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let text = String::from_utf8(out.stdout).expect("UTF-8 tree");
        let names: Vec<&str> = text
            .lines()
            .filter_map(|l| l.split_whitespace().next())
            .collect();
        assert!(
            names.contains(&"pl-logic") && names.contains(&"pl-store"),
            "the tree was read: {names:?}"
        );
        let qt: Vec<&&str> = names
            .iter()
            .filter(|n| {
                **n == "cxx"
                    || n.starts_with("cxx-")
                    || n.starts_with("cxxbridge")
                    || n.starts_with("qt")
                    || **n == "pl_bridge"
            })
            .collect();
        assert!(
            qt.is_empty(),
            "pl-logic must not depend on cxx, Qt or pl_bridge: {qt:?}"
        );
    }
}
