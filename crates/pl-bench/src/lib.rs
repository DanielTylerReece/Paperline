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

/// Runs `fut` to completion on `rt`. An async case borrows the runtime built by
/// `setup: pl_bench::rt()`, so building and dropping it are not measured:
/// `run: |rt: &tokio::runtime::Runtime| pl_bench::block_on(rt, f())`.
pub fn block_on<F: std::future::Future>(rt: &tokio::runtime::Runtime, fut: F) -> F::Output {
    rt.block_on(fut)
}

/// Expands benchmark cases for one harness: `benches! { divan; .. }` (wall time, allocations) or
/// `benches! { gungraun; .. }` (Callgrind instructions and DHAT heap). An empty list is valid (a
/// crate scaffolded before its first public function).
///
/// A case is `id => path { setup: expr, run: |arg: Ty| body }`. `path` names the function the
/// case benchmarks (`cargo xtask bench-coverage` checks that `body` calls it). `setup` builds the
/// case's input; `body` is the work to measure. The written type `Ty` says how `body` gets the
/// input:
///
/// | `run:` | `setup` yields | `body` gets | the input is dropped |
/// |---|---|---|---|
/// | `\|x: &T\| ..` | `T` | `&T` | after the measurement |
/// | `\|x: &mut T\| ..` | `T` | `&mut T` | after the measurement |
/// | `\|x: T\| ..` | `T` | `T` by value | by `body`: inside the measurement unless `body` moves it into its result |
/// | `\|x: &'a T\| ..` | `&'a T` | `&'a T` by value (for example a value built once in a `static`) | never (a reference) |
///
/// So a case that only reads its input borrows it, and a case whose function consumes the input
/// takes it by value. `&&T` is refused (write `& &T` to borrow a `&T`), and so is `&'a mut T`.
///
/// Measured, in both harnesses: `body` only. Not measured: `setup`, dropping a borrowed input, and
/// dropping the value `body` returns (divan drops outputs and borrowed inputs after each sample;
/// the gungraun function returns them, so they are dropped by gungraun's caller, outside the
/// Callgrind/DHAT entry point). What a by-value input leaves behind when `body` neither consumes
/// it nor returns it is dropped inside `body`, and that drop is measured. In gungraun a borrowed
/// input is moved back out of the measured function with the result, which costs a copy of its
/// inline bytes (`size_of::<T>()`, not the heap it owns). `body`'s result may not borrow the input.
///
/// Every gungraun case also runs DHAT. Each case `id` prints as `gungraun::benches::id case`
/// (`cargo xtask bench-cases`, `scripts/bench-gate.sh`).
#[macro_export]
macro_rules! benches {
    // One case, read into one of three input modes. `&'a T` has to be matched before `&T`: `$ty:ty`
    // cannot start with a lifetime, and a fragment that fails to parse ends the expansion.
    (@case $h:ident $id:ident $path:path { setup: $setup:expr, run: |$arg:ident : & $lt:lifetime mut $($rest:tt)* }) => {
        compile_error!(concat!("pl_bench::benches!: case `", stringify!($id), "`: a by-value reference input must be shared (`&'a T`); borrow the value with `&mut T` instead"));
    };
    (@case $h:ident $id:ident $path:path { setup: $setup:expr, run: |$arg:ident : & $lt:lifetime $ty:ty| $body:expr $(,)? }) => {
        $crate::benches!(@emit $h owned $id $path [$setup] [$arg] [& $lt $ty] [$body]);
    };
    (@case $h:ident $id:ident $path:path { setup: $setup:expr, run: |$arg:ident : &mut $ty:ty| $body:expr $(,)? }) => {
        $crate::benches!(@emit $h mut $id $path [$setup] [$arg] [$ty] [$body]);
    };
    (@case $h:ident $id:ident $path:path { setup: $setup:expr, run: |$arg:ident : & $ty:ty| $body:expr $(,)? }) => {
        $crate::benches!(@emit $h ref $id $path [$setup] [$arg] [$ty] [$body]);
    };
    // `&&` is one token, so `& $ty` would not match it and the case would read as owned.
    (@case $h:ident $id:ident $path:path { setup: $setup:expr, run: |$arg:ident : && $($rest:tt)* }) => {
        compile_error!(concat!("pl_bench::benches!: case `", stringify!($id), "`: write `& &T` to borrow a `&T` input"));
    };
    (@case $h:ident $id:ident $path:path { setup: $setup:expr, run: |$arg:ident : $ty:ty| $body:expr $(,)? }) => {
        $crate::benches!(@emit $h owned $id $path [$setup] [$arg] [$ty] [$body]);
    };

    // divan: `bench_local_values` and `bench_local_refs` drop outputs, and the refs form drops its
    // inputs, after each sample (divan defers them out of the timed loop).
    (@emit divan owned $id:ident $path:path [$setup:expr] [$arg:ident] [$ty:ty] [$body:expr]) => {
        #[divan::bench(name = stringify!($path))]
        fn $id(bencher: divan::Bencher) {
            let _ = $path;
            bencher
                .with_inputs(|| $setup)
                .bench_local_values(|$arg: $ty| $body);
        }
    };
    (@emit divan ref $id:ident $path:path [$setup:expr] [$arg:ident] [$ty:ty] [$body:expr]) => {
        #[divan::bench(name = stringify!($path))]
        fn $id(bencher: divan::Bencher) {
            let _ = $path;
            bencher
                .with_inputs(|| $setup)
                .bench_local_refs(|$arg: &mut $ty| {
                    let $arg: &$ty = $arg;
                    $body
                });
        }
    };
    (@emit divan mut $id:ident $path:path [$setup:expr] [$arg:ident] [$ty:ty] [$body:expr]) => {
        #[divan::bench(name = stringify!($path))]
        fn $id(bencher: divan::Bencher) {
            let _ = $path;
            bencher
                .with_inputs(|| $setup)
                .bench_local_refs(|$arg: &mut $ty| $body);
        }
    };

    // gungraun measures the function itself (its entry point `*::__gungraun_wrapper_mod::*`):
    // `setup` is evaluated by gungraun before the call, and what the function returns is dropped by
    // gungraun after it. The result needs no `black_box`: gungraun calls the function through an
    // `#[inline(never)]` shim that `black_box`es the return value, and spilling it to the stack only
    // to read it back would add instructions to every case. `impl Sized` because the result type
    // is not written in the case; gungraun's `teardown` cannot be used with it (its perf runner
    // annotates the teardown closure's parameter with the function's return type, and `impl Trait`
    // is not allowed there).
    (@emit gungraun owned $id:ident $path:path [$setup:expr] [$arg:ident] [$ty:ty] [$body:expr]) => {
        #[gungraun::library_benchmark]
        #[bench::case($setup)]
        fn $id($arg: $ty) -> impl Sized {
            let _ = $path;
            $body
        }
    };
    (@emit gungraun ref $id:ident $path:path [$setup:expr] [$arg:ident] [$ty:ty] [$body:expr]) => {
        #[gungraun::library_benchmark]
        #[bench::case($setup)]
        fn $id(input: $ty) -> impl Sized {
            let _ = $path;
            let output = {
                let $arg: &$ty = &input;
                $body
            };
            (input, output)
        }
    };
    (@emit gungraun mut $id:ident $path:path [$setup:expr] [$arg:ident] [$ty:ty] [$body:expr]) => {
        #[gungraun::library_benchmark]
        #[bench::case($setup)]
        fn $id(mut input: $ty) -> impl Sized {
            let _ = $path;
            let output = {
                let $arg: &mut $ty = &mut input;
                $body
            };
            (input, output)
        }
    };

    (@main divan $($id:ident)+) => {};
    (@main gungraun $($id:ident)+) => {
        gungraun::library_benchmark_group!(name = benches, benchmarks = [$($id),+]);
        gungraun::main!(
            config = gungraun::LibraryBenchmarkConfig::default().tool(gungraun::Dhat::default()),
            library_benchmark_groups = benches
        );
    };

    (divan; ) => {};
    (gungraun; ) => {
        // Uses the harness's prelude import (`use gungraun::prelude::*;` in benches/gungraun.rs),
        // which would otherwise be unused, and clippy -D warnings would fail an empty crate.
        fn main() {
            let _ = LibraryBenchmarkConfig::default;
        }
    };
    // Each case is expanded on its own (not recursively), so the macro recursion depth does not
    // grow with the number of cases.
    ($h:ident; $( $id:ident => $path:path { $($case:tt)* } )+ ) => {
        $( $crate::benches!(@case $h $id $path { $($case)* }); )+
        $crate::benches!(@main $h $($id)+);
    };
}
