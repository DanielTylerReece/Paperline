# Contributing to Paperline

Paperline is licensed under AGPL-3.0-or-later, and contributions are accepted under the same licence (inbound = outbound): by opening a pull request you license your contribution under AGPL-3.0-or-later.

## Rules and what enforces them

| Rule | Enforced by |
|---|---|
| Commit with your GitHub noreply address (`<id>+<user>@users.noreply.github.com`), set per clone with `git config user.email` | pre-commit hook; CI `secrets` checks every commit |
| No secrets, tokens, keys or personal data in the tree or the history | gitleaks in the pre-commit hook, and `scripts/scan-history.sh` over the full history in CI `secrets`; GitHub push protection |
| Test fixtures are synthetic: generated, or hand-built from the spec. Never a real notebook, library export, transcription or screenshot of a real library | review |
| Tests first for core logic (spec §15.3); the pull request names the test that failed first | review |
| Every public function and method a library crate exposes has a case in that crate's `benches/cases.rs`, or an exemption with a reason in `bench-exempt.toml` | `cargo xtask bench-coverage` (CI `bench-coverage`) |
| No benchmark regresses against the base commit: an instruction rise fails only when it is over both +2 % and +16 instructions (a rise over +2 % but not over +16 instructions passes with a notice, because a case of about 100 instructions moves by that much with binary layout alone); a rise in heap bytes or heap blocks (DHAT total bytes and total blocks) fails over +2 %. For the one metric (instructions, heap bytes or heap blocks) of one case that `bench-noise.toml` lists with a reason, that +2 % is its allowance instead (at most +10 %; an instruction rise still fails only when it is also over +16 instructions). Every benchmark of the base commit is compared: a renamed or removed case fails unless `bench-removed.toml` lists it with a reason, and a case that measures 0 instructions fails | `scripts/bench-gate.sh` (CI `bench-gate`) |
| The C++ tests pass under AddressSanitizer and UndefinedBehaviorSanitizer | CI `sanitizers` |
| Dependencies pass `deny.toml`: advisories, licences, bans and sources | `cargo deny` (CI `deny`, also daily) |
| Every source file starts with `SPDX-License-Identifier: AGPL-3.0-or-later` within its first 3 lines | `scripts/check-spdx.sh` (hook, CI `fmt`) |
| rustfmt, clang-format (`.clang-format`) and qmlformat formatting | hook; CI `fmt` |
| Local validation work goes in `validation-local/`, tablet backups in `backups/`; both are ignored | `.gitignore` |

## Setup

```sh
rustup toolchain install
scripts/check-toolchain.sh
scripts/install-hooks.sh
git config user.name "<name>"
git config user.email "<id>+<user>@users.noreply.github.com"
```

Set the name and email in this clone's own config (no `--global`). The hook checks the email, and `scripts/guardrail-selftest.sh` copies both into its throwaway clone and stops if either is missing.

## Benchmarks

A case in `crates/<crate>/benches/cases.rs`, inside the `pl_bench::benches!` invocation of its `macro_rules! cases`:

```rust
level_scale => pl_render::pool::level_scale {
    setup: (-12_i8..=12).collect::<Vec<i8>>(),
    run: |levels: &Vec<i8>| levels.iter().map(|&l| pl_render::pool::level_scale(l)).sum::<f32>(),
}
```

`setup` builds the input outside the measurement; `run` is measured. Every case runs under divan (`benches/divan.rs`: wall time and allocations) and gungraun (`benches/gungraun.rs`: instructions and heap, compared by the regression gate).

The regression gate identifies a benchmark by the id it prints, `gungraun::benches::<case> case`, and compares its Callgrind `Instructions:` line with the base commit's. Every case that ran at the base commit must still run. Renaming or deleting a case fails the gate, because it can no longer be compared, so keep the case id (the name before `=>`) when you rename what it calls. To remove a case on purpose, add a `[[removed]]` entry to `bench-removed.toml` in the same change, with the package, the id exactly as the gate prints it and a reason for the reviewer; an entry whose case still runs fails the gate, so delete the entry if the case comes back. A new case, and a new metric or tool on an existing case, has nothing to compare against at the base commit: the gate records it and never fails on it. Removing a tool or metric is different: a benchmark that reported DHAT total bytes or total blocks at the base commit must still report them. One binary allocates the same on every run, but a case whose allocations or instructions also depend on how threads interleave under valgrind can move whenever the binary changes, even in code the case never runs. Only for such a case, and with evidence of that noise (an A/B of two builds that differ only in such code, or repeated runs of one build whose counts move), add a `[[noise]]` entry to `bench-noise.toml` in the same change: the package, the id as the gate prints it, one `metric` (`totalblocks`, `totalbytes` or `instructions`), `limit_pct` (a whole number over 2, at most 10) and a reason with that evidence. That metric of that case may then rise up to `limit_pct`, with a notice over +2 % (an instruction rise over `limit_pct` still fails only when it is also over +16 instructions); its other metrics and every other case keep their limits. The gate refuses a malformed entry, and an entry whose case its `cases.rs` no longer declares, so delete the entry with the case. An allowance is for measured noise, never for a real regression.

The gate also checks every run against the cases its `cases.rs` declares (`cargo xtask bench-cases crates/<crate>/benches/cases.rs` prints them as gungraun prints them): each declared case must print, nothing else may, and nothing may be filtered, so a crate with an empty case list passes by printing nothing. It ignores every inherited `GUNGRAUN_*` setting. A package renamed in place (same crate directory) is compared under its new name; a `bench-removed.toml` entry names the package as it is in the working tree, and an entry for a package with no gungraun bench there fails the gate. `BENCH_GATE_ONLY_PACKAGE=<package>` restricts a run to that one package; it exists only for `scripts/guardrail-selftest.sh`, whose probes edit only two of pl-render's cases (`level_scale`, `level_for`) and the functions they call in `crates/pl-render/src/pool.rs`, and is honoured only in a local run and in the CI `guardrails` job: every other CI job refuses it, the real gate (`bench-gate`) included. The self-test runs those probes on a commit of its throwaway clone whose pl-render `cases.rs` keeps only those two cases, so its time does not grow with pl-render's suite; the real gate always benchmarks every case.

The gate runs a package's cases as many at a time as its CPU affinity mask has CPUs (gungraun's `--parallel`; `OMP_NUM_THREADS` is ignored; `BENCH_GATE_PARALLEL=<n>` sets another number), and the results print in the order the cases are declared. Each case still runs in Valgrind processes of its own, so a single-threaded case counts the same as in a serial run. A case whose work runs on other threads (a tokio runtime, a pool, a fixture server) can count differently from run to run in either mode, because valgrind interleaves its threads differently; such a case gets a `bench-noise.toml` entry once an A/B or repeated runs show it. A package whose counts move under `--parallel` but not in serial runs runs its cases one at a time instead, at both revisions: `serial_packages` in `scripts/bench-gate.sh` lists them (pl-store and pl-sync, whose catalogue writer and tokio threads allocate) and says when to add one. Cargo starts every bench binary through the gate's runner, from one fixed path at both revisions: a case's counts can depend on the length of the path its binary starts from, and the base commit builds one directory deeper, so a plain `cargo bench` can count a few instructions differently from the gate. It benchmarks, at both revisions, only the packages whose inputs changed since the base commit: `cargo xtask bench-affected <base>` says, for each gungraun package, whether a workspace member in its dependency closure (the crate, its dependencies, its dev-dependencies and theirs) changed, untracked files included. A changed path that lies in no member (`Cargo.lock`, the root `Cargo.toml`, `rust-toolchain.toml`, `.cargo/`, `scripts/`, the `bench-*.toml` files, `app/`, `tests/`, `assets/`, `vendor/`, `fuzz/`, anything else outside `crates/<member>/`) or in `xtask/` runs every package. The gate prints each decision, and its verdict line names the packages it skipped. It selects locally and on pull requests; a push to `main` (any CI event but `pull_request`) benchmarks every package, and so does `BENCH_GATE_FULL=1`. Two inputs are outside this model: files git ignores, and a file a crate reads from another member's directory without depending on that member. Shared test data therefore belongs in a crate that every crate reading it depends on: `pl-testkit`, made a dev-dependency of each reader.

Suite time: the target is at most 3 minutes of wall time for each package's gungraun suite, for one tree in the CI `bench-gate` job (`--parallel=$(nproc)`). It is not enforced and not yet measured on CI: whoever adds cases reads the suite times from that job's log (gungraun's "benchmarks finished in" line per package) and reports a package over it. On a shared build host wall time is no budget; instead, a new case that takes over 3 times its package's per-case floor (the time of its cheapest cases) needs a reason in the change's description. Time a local run with `cargo bench -p <crate> --bench gungraun -- --parallel=2` on two cores. A case's setup runs inside both of its Valgrind processes, so keep it small. Build a large on-disk input once, in a `group_setup: <expr>;` at the head of the case list, which gungraun runs natively before the first case, and remove it in a `group_teardown: <expr>;` after the last (`pl_bench::benches!` documents both; pl-logic's `cases.rs` builds its catalogue fixtures there): a case that builds it in its own Valgrind process measures differently from the others, and under `--parallel` which cases build it is a matter of timing.

The path after `=>` names the function by its defining path (`crate::module::function` or `crate::module::Type::method`) or by a public re-export, and the `run` body must call that same function by path, or the gate fails. A generic function needs at least one case, written with a turbofish (`crate::module::function::<u8>`); add one per instantiation Paperline uses. Methods of the crate's own traits count too, the default body and each implementation separately: a case named by the trait path (`crate::module::Trait::method`) covers one of them, and a case named by a crate type (`crate::module::Type::method`) covers that type's implementation.

The gate reads the output of macros whose tokens parse as items. It fails on code it cannot read: `include!`, a crate `macro_rules!` that emits `fn`, `impl` or `mod`, attribute macros, derives other than the trait-only ones (std, serde, thiserror) and lint attributes naming `unnameable_types`. Exempt such code one invocation at a time; `bench-exempt.toml` documents the entry formats. Exit codes: 0 clean, 1 findings (missing or unknown benchmarks, stale exemptions), 2 errors.

C++: each class has `tests/cpp/tst_<class>_bench.cpp` with one `QBENCHMARK` slot per public method, each checking its result; review checks this for now.

## Before a pull request

```sh
cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace
cmake --build build && ctest --test-dir build --output-on-failure
cargo xtask bench-coverage && scripts/bench-gate.sh main  # BENCH_GATE_FULL=1 to benchmark every package
```

After changing the hook or a script in `scripts/`, also run `scripts/guardrail-selftest.sh` (CI runs it as the `guardrails` job).

After changing the pen models, ink, grain or golden code in `crates/pl-render/src/` (`pens.rs` and `pens/`, `ink.rs` and `ink/`, `vector/grain.rs`, `golden.rs` and `golden/`), also run the release pen-calibration suite (about 40 minutes on two cores): `cargo nextest run --locked -p pl-render --release --test calib --test calib_device --run-ignored all -E 'not test(derive_the_pass_thresholds)'`. CI runs the same command every night and on demand (job `calib` in `.github/workflows/nightly.yml`), never on a pull request.
