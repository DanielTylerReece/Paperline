// SPDX-License-Identifier: AGPL-3.0-or-later
//! pl-logic exists so that its benchmark binary links no Qt library (E1a split round): cxx-qt links
//! every Qt module, with whole-archive initialisers, into anything that links it, and Qt's start-up
//! allocations broke gungraun's DHAT parsing and made Callgrind counts drift. This test binary has
//! the same dependency tree as the bench binaries (the crate plus divan, gungraun and pl-bench), so
//! a Qt library mapped here means a dependency brought Qt back.
#[test]
fn no_qt_library_is_mapped_into_the_process() {
    let maps = std::fs::read_to_string("/proc/self/maps").expect("Linux /proc/self/maps");
    let qt: Vec<&str> = maps
        .lines()
        .filter(|l| l.contains("libQt") || l.contains("libicu"))
        .collect();
    assert!(qt.is_empty(), "pl-logic must not link Qt; mapped: {qt:?}");
}
