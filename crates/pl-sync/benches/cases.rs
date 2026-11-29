// SPDX-License-Identifier: AGPL-3.0-or-later
// Benchmark cases for every pub fn in pl-sync; included by divan.rs and gungraun.rs.
// Each task adds cases only between its own two marker lines.
macro_rules! cases {
    ($harness:ident) => {
        pl_bench::benches! { $harness;
            // --- b2: http, server, transport ---
            // --- end b2 ---
            // --- b3: auth ---
            // --- end b3 ---
            // --- b4: mirror ---
            // --- end b4 ---
            // --- b5: notify ---
            // --- end b5 ---
            // --- b6: engine ---
            // --- end b6 ---
            // --- b7: protocol suite ---
            // --- end b7 ---
            // --- b8: server info ---
            // --- end b8 ---
        }
    };
}
