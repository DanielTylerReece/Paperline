// SPDX-License-Identifier: AGPL-3.0-or-later
//! `benches!` expands one list of benchmark cases into divan or gungraun benchmarks.

/// A current-thread tokio runtime with every driver enabled, for the `setup` of an async case.
/// A benchmark cannot continue without it, so failure to build one aborts the bench binary.
pub fn rt() -> tokio::runtime::Runtime {
    match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("pl-bench: cannot build a tokio runtime: {e}");
            std::process::abort()
        }
    }
}

/// Runs `fut` to completion on `rt`: `run: |rt: tokio::runtime::Runtime| pl_bench::block_on(&rt, f())`.
pub fn block_on<F: std::future::Future>(rt: &tokio::runtime::Runtime, fut: F) -> F::Output {
    rt.block_on(fut)
}

/// Expands benchmark cases for one harness. An empty list is valid (a crate scaffolded before
/// its first public function).
#[macro_export]
macro_rules! benches {
    (divan; ) => {};
    (gungraun; ) => {
        // Uses the harness's prelude import (`use gungraun::prelude::*;` in benches/gungraun.rs),
        // which would otherwise be unused, and clippy -D warnings would fail an empty crate.
        fn main() {
            let _ = LibraryBenchmarkConfig::default;
        }
    };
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
