// SPDX-License-Identifier: AGPL-3.0-or-later
//! Spec §14 P10-P12, one core. Run on the reference machine in release mode:
//! `PL_PERF_STRICT=1 cargo nextest run --release -p pl-render --test budgets --run-ignored only`.
//! Elsewhere the medians are printed and the budgets are informational (index, Machines).

use std::time::{Duration, Instant};

use pl_format::fixtures;
use pl_format::rm::file::RmFile;
use pl_render::ink::tessellate_page;
use pl_render::pens::PenRegistry;

fn median_ms(bytes: &[u8]) -> f64 {
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(1)
        .build()
        .unwrap();
    let pens = PenRegistry::builtin();
    let file = RmFile::parse(bytes).unwrap();
    let scene = file.scene().unwrap();
    let mut times: Vec<Duration> = (0..21)
        .map(|_| {
            let start = Instant::now();
            let ink = pool.install(|| tessellate_page(&scene, &pens, 0.25, 0));
            let t = start.elapsed();
            assert!(!ink.meshes.is_empty());
            t
        })
        .collect();
    times.sort();
    times[10].as_secs_f64() * 1000.0
}

fn check(name: &str, budget_ms: f64, bytes: &[u8]) {
    let ms = median_ms(bytes);
    println!("{name}: median {ms:.2} ms (budget {budget_ms} ms)");
    if std::env::var_os("PL_PERF_STRICT").is_some() {
        assert!(
            ms <= budget_ms,
            "{name} over budget: {ms:.2} ms > {budget_ms} ms"
        );
    }
}

#[test]
#[ignore = "release-mode budget run; see the file comment"]
fn p10_capsule_pens_1000_strokes_of_100_points_within_3_ms() {
    check("P10", 3.0, &fixtures::pen_page(10, 15, 1000, 100));
}

#[test]
#[ignore = "release-mode budget run; see the file comment"]
fn p11_translucent_pens_1000_strokes_of_100_points_within_20_ms() {
    check("P11", 20.0, &fixtures::pen_page(11, 18, 1000, 100));
}

#[test]
#[ignore = "release-mode budget run; see the file comment"]
fn p12_dense_page_of_20000_mixed_points_within_8_ms() {
    // P12 is wall time on the interactive pool, not one core: the 8 ms budget is checked on all
    // cores in the divan case; this one-core number is printed for comparison only.
    let ms = median_ms(&fixtures::dense_page(12, 20_000));
    println!("P12 (one core, informational): {ms:.2} ms");
}
