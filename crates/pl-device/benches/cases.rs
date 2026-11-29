// SPDX-License-Identifier: AGPL-3.0-or-later
// Benchmark cases for every pub fn in pl-device; included by divan.rs and gungraun.rs.
// Each task adds cases only between its own two marker lines.
macro_rules! cases {
    ($harness:ident) => {
        pl_bench::benches! { $harness;
            // --- d1: discovery ---
            // --- end d1 ---
            // --- d2: ssh ---
            // --- end d2 ---
            // --- d3: tablet info ---
            // --- end d3 ---
            // --- d4: backup ---
            // --- end d4 ---
        }
    };
}
