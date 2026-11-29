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
            // --- end a14 ---
        }
    };
}
