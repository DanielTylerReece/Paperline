# Paperline

Paperline is a Linux-native desktop client for reMarkable tablets: a Rust core with a Qt 6 Quick user interface, bridged with cxx-qt and built with CMake and Corrosion. The design is in [docs/specs/2026-11-28-paperline-design.md](docs/specs/2026-11-28-paperline-design.md).

**Status:** milestone M0 (foundation). The app opens a Paper-themed window with a test canvas; it does not talk to a tablet or a server yet.

## Build (Arch Linux, CachyOS)

```sh
sudo pacman -S --needed rustup cmake ninja gcc clang git gitleaks qt6-base qt6-declarative qt6-tools qt6-shadertools qt6-svg
rustup toolchain install     # the version pinned in rust-toolchain.toml
scripts/check-toolchain.sh   # also lists the development-only tools
scripts/install-hooks.sh     # once per clone: secret scan, identity and format checks on commit
cmake -S . -B build -G Ninja
cmake --build build
ctest --test-dir build --output-on-failure
build/app/paperline
```

Run `rustup toolchain install` before the first CMake configure. Corrosion chooses only among installed toolchains, so without the pinned one the configure fails, or silently builds with another toolchain such as `stable`. The pre-commit hook refuses every commit while gitleaks is missing, which is why it is in the package list.

Out-of-tree builds are optional, and useful when the checkout is synced between machines: set `CARGO_TARGET_DIR` (for example `export CARGO_TARGET_DIR=~/.cache/paperline/target`) and give CMake a build directory outside the checkout (`cmake -S . -B ~/.cache/paperline/build -G Ninja`, then use that path for `cmake --build`, `ctest --test-dir` and the `paperline` binary).

## Develop

| Task | Command |
|---|---|
| Rust tests | `cargo test --workspace` |
| Lints | `cargo clippy --workspace --all-targets -- -D warnings` |
| Wall time and allocations | `cargo bench -p pl-render --bench divan` |
| Instruction and heap regression gate | `scripts/bench-gate.sh main` (any base revision; exit 3 = regression, exit 1 = error, including a benchmark of the base revision that was not compared, such as a renamed case, or a removed one not listed in `bench-removed.toml`; needs valgrind and gungraun-runner 0.20.1) |
| Every public function benchmarked | `cargo xtask bench-coverage` |
| C++ under ASan and UBSan | see below |
| Supply chain | `cargo deny --locked check advisories licenses bans sources` |
| Full-history secret scan | `scripts/scan-history.sh` (needs gitleaks; fails on a shallow clone or an incomplete scan) |
| Guard rails still work | `scripts/guardrail-selftest.sh` (15 checks in a throwaway clone, also run by CI `guardrails`; needs `user.name` and `user.email` in this clone's local git config, plus gitleaks, valgrind, gungraun-runner 0.20.1 and flock) |

The sanitizer build instruments the app, the tests and the bridge C++ that cargo compiles; the Rust code is not instrumented. These are the options CI uses:

```sh
cmake -S . -B build-asan -G Ninja -DCMAKE_BUILD_TYPE=Debug -DPAPERLINE_SANITIZE=ON
cmake --build build-asan
ASAN_OPTIONS=detect_leaks=1:abort_on_error=1:strict_string_checks=1 UBSAN_OPTIONS=print_stacktrace=1:halt_on_error=1 ctest --test-dir build-asan --output-on-failure -LE lint
```

Read [CONTRIBUTING.md](CONTRIBUTING.md) before opening a pull request, and [SECURITY.md](SECURITY.md) to report a vulnerability.

## Licence

AGPL-3.0-or-later. See [LICENSE](LICENSE).
