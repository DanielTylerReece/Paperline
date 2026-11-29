// SPDX-License-Identifier: AGPL-3.0-or-later
//! `benches!` expands one list of benchmark cases into divan or gungraun benchmarks.

/// Expands benchmark cases for one harness.
#[macro_export]
macro_rules! benches {
    (divan; $( $id:ident => $path:path { setup: $setup:expr, run: |$arg:ident : $ty:ty| $body:expr $(,)? } )+ ) => {
        $(
            #[divan::bench(name = stringify!($path))]
            fn $id(bencher: divan::Bencher) {
                let _ = $path;
                bencher
                    .with_inputs(|| $setup)
                    .bench_local_values(|$arg: $ty| $body);
            }
        )+
    };
    (gungraun; $( $id:ident => $path:path { setup: $setup:expr, run: |$arg:ident : $ty:ty| $body:expr $(,)? } )+ ) => {
        $(
            #[gungraun::library_benchmark]
            #[bench::case($setup)]
            fn $id($arg: $ty) {
                let _ = $path;
                let _ = std::hint::black_box($body);
            }
        )+
        gungraun::library_benchmark_group!(name = benches, benchmarks = [$($id),+]);
        gungraun::main!(
            config = gungraun::LibraryBenchmarkConfig::default().tool(gungraun::Dhat::default()),
            library_benchmark_groups = benches
        );
    };
}
