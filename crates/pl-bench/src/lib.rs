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
/// `&&T` is refused (write `& &T` to borrow a `&T`), and so is `&'a mut T`.
///
/// Measured, in both harnesses: `body` only. Not measured: `setup`, dropping a borrowed input, and
/// dropping the value `body` returns (divan drops outputs and borrowed inputs after each sample;
/// the gungraun function returns them, so they are dropped by gungraun's caller, outside the
/// Callgrind/DHAT entry point). What a by-value input leaves behind when `body` neither consumes
/// it nor returns it is dropped inside `body`, and that drop is measured; so is any value `body`
/// builds and does not return. In gungraun a borrowed input is moved back out of the measured
/// function with the result, which costs a copy of its inline bytes (`size_of::<T>()`, not the heap
/// it owns). `body`'s result may not borrow the input.
///
/// So that no case measures a drop it did not ask for, every case follows two rules:
/// - **Borrow what it only reads**: `|x: &T|` (or `&mut T` when it only mutates). Take the input
///   by value only when the function consumes it, or when it is `Copy` without drop glue (nothing
///   to drop, and borrowing would only add the copy back out).
/// - **Return what it builds**: return the function's result (`Content::parse(bytes)`, not
///   `Content::parse(bytes).is_ok()`; `c.tags()`, not `c.tags().len()`). When the result borrows
///   the input (`Index::lines(i)`, a slice), a `&T` input cannot return it: build the input once
///   in a `static` in `setup` and take `|x: &'static T|`, which returns the borrow and copies
///   nothing back out. Build anything else the call needs (a path argument, say) in `setup`.
///
/// gungraun's `teardown` is not used for the drops: the gungraun function's return type has to be
/// `impl Sized` (a case does not write its result type), and gungraun 0.20.1's perf runner gives
/// the teardown closure's parameter the function's return type, which is error E0562 (`impl
/// Trait` is not allowed in closure parameters). Returning the value has the same effect.
///
/// **Work on another thread (`worker:`, gungraun only).** Callgrind counts each thread on its own
/// and gungraun collects only inside the benchmark function, so a call that hands its work to a
/// long-lived thread (a store's writer) counts only the hand-off and the wait for the answer. A
/// case opts in with a glob naming the function that does one job on that thread, after `run:`:
///
/// ```text
/// id => path { setup: expr, run: |arg: Ty| body, worker: "*::catalogue::writer::job_batch" }
/// ```
///
/// That case's Callgrind run then also collects every call of the matching function, on every
/// thread, for the whole run (`--toggle-collect=<glob>`): the job `body` causes, all of it,
/// including what the worker finishes after `body` returns. The calling thread is counted as
/// before (only inside the benchmark function), so its wait for the answer is its own few
/// instructions and the job is not counted twice. Rules:
/// - nothing but `body` may call the function: not `setup` (write the data a case needs some
///   other way, for example with SQL, or have `body` make the call), and nothing that runs
///   after the benchmark function returns (dropping the returned value, say: keep shutdown
///   work out of the function). Each of those calls would be counted. Callgrind's
///   `--zero-before` cannot discard them: with gungraun's arguments it zeroes nothing;
/// - the function is `#[inline(never)]` (an inlined function has no symbol to toggle on);
/// - the function does one job and returns, and is never on the calling thread's stack (a
///   toggle that fires inside the benchmark function would switch the calling thread's
///   collection off);
/// - the glob starts with `*::` and ends in the function's own name, with no `*` after it
///   (`cargo xtask bench-cases` checks the shape). Valgrind matches the demangled name, which is
///   the plain path here (`pl_store::catalogue::writer::job_batch`). A trailing `*` would also
///   match `job_batch_x` or `job_batch::{{closure}}`: a matching function that runs inside the
///   job toggles collection off for its own duration (Callgrind toggles on every entry), so the
///   job would be undercounted. The same nesting hazard rules out a glob that matches both the
///   job and anything it calls.
///
/// DHAT counts the worker's heap too: the case's DHAT run adds the glob as a frame
/// (`Dhat::frames`), so an allocation whose stack holds the function is counted, on any thread.
/// Frames match by stack inclusion rather than by toggling, so only the `setup` and after-return
/// rules above apply to DHAT. Other cases and crates are unchanged. divan measures wall time,
/// which already includes the wait.
///
/// **Group setup (gungraun only).** A case list may start with `group_setup: <expr>;`. gungraun
/// evaluates the expression once, before the first case, in a native process of the bench
/// binary (no Valgrind; the inherited environment, where the cases' Valgrind processes get a
/// cleared one); divan never evaluates it. Use it to prepare on-disk state that the cases'
/// setups would otherwise build in whichever case's Valgrind process came first: building there
/// leaves that process's heap in another state, and its counts move with it (Task G12c measured
/// 1,709 against 1,800 instructions for one case), and under `--parallel` which processes build
/// becomes a matter of timing. A case's setup must still be able to build the state itself
/// (divan, or a fixture the group setup left incomplete), so the group setup only makes sure it
/// never has to under gungraun. Nothing it does is measured.
///
/// **Group teardown (gungraun only).** After the group setup, or first without one, a list may
/// have `group_teardown: <expr>;`: gungraun evaluates it once, natively, after the last case
/// (when every case ran without an error), and divan never does. Use it to remove what the group
/// setup left that the next run rebuilds anyway (pl-logic removes its fixture root from `/tmp`,
/// which is memory on many systems).
///
/// Every gungraun case also runs DHAT. Each case `id` prints as `gungraun::benches::id case`
/// (`cargo xtask bench-cases`, `scripts/bench-gate.sh`).
#[macro_export]
macro_rules! benches {
    // One case, read into one of three input modes. `&'a T` has to be matched before `&T`: `$ty:ty`
    // cannot start with a lifetime, and a fragment that fails to parse ends the expansion. An
    // optional `worker: "<glob>"` follows the run body.
    (@case $h:ident $id:ident $path:path { setup: $setup:expr, run: |$arg:ident : & $lt:lifetime mut $($rest:tt)* }) => {
        compile_error!(concat!("pl_bench::benches!: case `", stringify!($id), "`: a by-value reference input must be shared (`&'a T`); borrow the value with `&mut T` instead"));
    };
    (@case $h:ident $id:ident $path:path { setup: $setup:expr, run: |$arg:ident : & $lt:lifetime $ty:ty| $body:expr $(, worker: $worker:literal)? $(,)? }) => {
        $crate::benches!(@emit $h owned $id $path [$setup] [$arg] [& $lt $ty] [$body] [$($worker)?]);
    };
    (@case $h:ident $id:ident $path:path { setup: $setup:expr, run: |$arg:ident : &mut $ty:ty| $body:expr $(, worker: $worker:literal)? $(,)? }) => {
        $crate::benches!(@emit $h mut $id $path [$setup] [$arg] [$ty] [$body] [$($worker)?]);
    };
    (@case $h:ident $id:ident $path:path { setup: $setup:expr, run: |$arg:ident : & $ty:ty| $body:expr $(, worker: $worker:literal)? $(,)? }) => {
        $crate::benches!(@emit $h ref $id $path [$setup] [$arg] [$ty] [$body] [$($worker)?]);
    };
    // `&&` is one token, so `& $ty` would not match it and the case would read as owned.
    (@case $h:ident $id:ident $path:path { setup: $setup:expr, run: |$arg:ident : && $($rest:tt)* }) => {
        compile_error!(concat!("pl_bench::benches!: case `", stringify!($id), "`: write `& &T` to borrow a `&T` input"));
    };
    (@case $h:ident $id:ident $path:path { setup: $setup:expr, run: |$arg:ident : $ty:ty| $body:expr $(, worker: $worker:literal)? $(,)? }) => {
        $crate::benches!(@emit $h owned $id $path [$setup] [$arg] [$ty] [$body] [$($worker)?]);
    };

    // divan: `bench_local_values` and `bench_local_refs` drop outputs, and the refs form drops its
    // inputs, after each sample (divan defers them out of the timed loop). A `worker:` changes
    // nothing here: wall time already includes the wait for the other thread.
    (@emit divan owned $id:ident $path:path [$setup:expr] [$arg:ident] [$ty:ty] [$body:expr] [$($worker:literal)?]) => {
        #[divan::bench(name = stringify!($path))]
        fn $id(bencher: divan::Bencher) {
            let _ = $path;
            bencher
                .with_inputs(|| $setup)
                .bench_local_values(|$arg: $ty| $body);
        }
    };
    (@emit divan ref $id:ident $path:path [$setup:expr] [$arg:ident] [$ty:ty] [$body:expr] [$($worker:literal)?]) => {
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
    (@emit divan mut $id:ident $path:path [$setup:expr] [$arg:ident] [$ty:ty] [$body:expr] [$($worker:literal)?]) => {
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
    // is not written in the case; gungraun's `teardown` cannot be used with it (E0562, see the doc
    // comment above). `black_box(())` costs no instruction but gives the function a side effect:
    // without it a function whose result the compiler can compute (a constant accessor borrowing
    // a `static` input) has its call folded away, Callgrind never enters it and counts 0
    // (`scripts/bench-gate.sh` refuses a benchmark that measured 0 instructions).
    (@emit gungraun owned $id:ident $path:path [$setup:expr] [$arg:ident] [$ty:ty] [$body:expr] [$($worker:literal)?]) => {
        #[gungraun::library_benchmark $( (config = $crate::benches!(@worker $worker)) )?]
        #[bench::case($setup)]
        fn $id($arg: $ty) -> impl Sized {
            let _ = $path;
            std::hint::black_box(());
            $body
        }
    };
    (@emit gungraun ref $id:ident $path:path [$setup:expr] [$arg:ident] [$ty:ty] [$body:expr] [$($worker:literal)?]) => {
        #[gungraun::library_benchmark $( (config = $crate::benches!(@worker $worker)) )?]
        #[bench::case($setup)]
        fn $id(input: $ty) -> impl Sized {
            let _ = $path;
            std::hint::black_box(());
            let output = {
                let $arg: &$ty = &input;
                $body
            };
            (input, output)
        }
    };
    (@emit gungraun mut $id:ident $path:path [$setup:expr] [$arg:ident] [$ty:ty] [$body:expr] [$($worker:literal)?]) => {
        #[gungraun::library_benchmark $( (config = $crate::benches!(@worker $worker)) )?]
        #[bench::case($setup)]
        fn $id(mut input: $ty) -> impl Sized {
            let _ = $path;
            std::hint::black_box(());
            let output = {
                let $arg: &mut $ty = &mut input;
                $body
            };
            (input, output)
        }
    };
    // The gungraun configuration of a case's `worker:` (see the doc comment above), used as
    // `#[library_benchmark(config = ..)]`: collect the worker function on every thread, in
    // Callgrind (a toggle) and DHAT (a frame).
    (@worker $worker:literal) => {
        gungraun::LibraryBenchmarkConfig::default()
            .tool(gungraun::Callgrind::with_args([concat!("--toggle-collect=", $worker)]))
            .tool(gungraun::Dhat::default().frames([$worker]))
    };

    (@main divan [$($group_setup:expr)?] [$($group_teardown:expr)?] $($id:ident)+) => {};
    (@main gungraun [$($group_setup:expr)?] [$($group_teardown:expr)?] $($id:ident)+) => {
        gungraun::library_benchmark_group!(
            name = benches,
            $(setup = $group_setup,)?
            $(teardown = $group_teardown,)?
            benchmarks = [$($id),+]
        );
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
    // grow with the number of cases. A list may start with `group_setup: <expr>;`, then
    // `group_teardown: <expr>;` (doc comment).
    ($h:ident; group_setup: $group_setup:expr; group_teardown: $group_teardown:expr; $( $id:ident => $path:path { $($case:tt)* } )+ ) => {
        $( $crate::benches!(@case $h $id $path { $($case)* }); )+
        $crate::benches!(@main $h [$group_setup] [$group_teardown] $($id)+);
    };
    ($h:ident; group_setup: $group_setup:expr; $( $id:ident => $path:path { $($case:tt)* } )+ ) => {
        $( $crate::benches!(@case $h $id $path { $($case)* }); )+
        $crate::benches!(@main $h [$group_setup] [] $($id)+);
    };
    ($h:ident; group_teardown: $group_teardown:expr; $( $id:ident => $path:path { $($case:tt)* } )+ ) => {
        $( $crate::benches!(@case $h $id $path { $($case)* }); )+
        $crate::benches!(@main $h [] [$group_teardown] $($id)+);
    };
    ($h:ident; $( $id:ident => $path:path { $($case:tt)* } )+ ) => {
        $( $crate::benches!(@case $h $id $path { $($case)* }); )+
        $crate::benches!(@main $h [] [] $($id)+);
    };
}
