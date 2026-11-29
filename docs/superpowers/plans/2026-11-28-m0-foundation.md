# Paperline M0 — Foundation Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Stand up the Paperline repository so that every later milestone builds on a working Rust ↔ C++/Qt Quick pipeline and on enforced guard rails: secret scanning, noreply identity, licence headers, a per-function benchmark harness with a coverage gate and an instruction/heap regression gate, sanitizers, supply-chain policy and CI, then publish the public repository.

**Architecture:** A Cargo workspace holds the core crates (`pl-render` with the test mesh, `pl-bench` with the `benches!` macro, `pl_bridge` with the cxx-qt QObjects) and an `xtask` tool. CMake builds the Qt 6 Quick app: Corrosion (pinned through FetchContent) compiles `pl_bridge` as a static library, cxx-qt-cmake registers its `Paperline.Bridge` QML module, and the `Paperline` QML module holds `Main.qml`, the `Theme` singleton and the C++ `PageCanvas` item that draws a Rust-generated mesh through the scene graph. Gates are bash scripts, the `xtask` Rust binary and a GitHub Actions workflow that runs Qt jobs in a date-frozen Arch Linux container.

**Tech Stack:** Rust 1.100.1 (edition 2024), Qt 6.12.1 Quick/QML/QuickTest/Test, KDAB cxx-qt 0.10.0, Corrosion v0.6.1, CMake + Ninja, gcc 16 / clang 23, divan 0.1.21, gungraun 0.20.1 (Callgrind + DHAT), syn 3, gitleaks 8.30.1, cargo-deny 0.22, GitHub Actions.

## Global Constraints

Every task's requirements include this section. All paths are relative to the repository root (the directory holding `docs/specs/2026-11-28-paperline-design.md`); run every command from there unless a step says otherwise.

**Rules**

- Repository: `DanielTylerReece/Paperline`, public, default branch `main`. Spec: `docs/specs/2026-11-28-paperline-design.md` (approved); its §18.2 M0 exit criteria are authoritative.
- Licence: AGPL-3.0-or-later. `LICENSE` is the official text from `https://www.gnu.org/licenses/agpl-3.0.txt`, sha256 `0d96a4ff68ad6d4b6f1f30f713b18d5184912ba8dd389f86aa7710db079abcb0`, 661 lines.
- SPDX: every source file (`*.rs *.cpp *.h *.qml *.sh *.cmake *.toml *.yml *.yaml CMakeLists.txt .githooks/*`) has `SPDX-License-Identifier: AGPL-3.0-or-later` in its first 3 lines.
- Identity: commit with the repository's existing GitHub noreply identity in `.git/config` (`user.email` ends in `@users.noreply.github.com`). Never change `user.name` or `user.email`.
- Commit trailer: every commit message ends with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`, passed as a second `-m`.
- Secrets: none in the tree, the history, logs, argv or CI configuration. Fake keys exist only at runtime, generated inside a throwaway clone (Task 12) or staged and unstaged without committing (Task 2).
- Fixtures: synthetic only (spec §15.2). No real document, library export, transcription or screenshot of a real library.
- Benchmarks: every `pub fn` in a workspace library crate has a case in that crate's `benches/cases.rs` or an entry with a reason in `bench-exempt.toml` (matching rule in Task 5).
- No Python in the product or in its scripts: tooling is bash or the Rust `xtask`.
- Machines: the maintainer may run this plan on more than one machine against one synced copy of the repository. Never edit the repository from two machines at once. `~/.rustup` and `~/.cargo/bin` are per machine.
- Build output never goes inside the repository on the maintainer's machines, because the repository lives in a synced folder. It lives in the per-machine cache: every command that runs cargo (directly, or through `scripts/bench-gate.sh` and `scripts/guardrail-selftest.sh`) starts with `export CARGO_TARGET_DIR="$HOME/.cache/paperline/target" &&`; direct gungraun runs also export `GUNGRAUN_HOME="$HOME/.cache/paperline/gungraun"`; CMake configures with `-B "$HOME/.cache/paperline/build"` and the sanitizer build with `-B "$HOME/.cache/paperline/build-asan"`; step logs, screenshots and XML results go in `"$HOME/.cache/paperline/build/"`; the Task 14 spikes live in `"$HOME/.cache/paperline/spikes/"`. Throwaway clones and worktrees go in `mktemp -d`. Do not modify the sync tool's configuration or ignore files.
- The repository itself stays conventional for public contributors: `.gitignore` lists `/target/` and `/build*/`, the scripts default to `<repo>/target`, CI uses its own workspace paths, and the README shows in-repo commands with an optional out-of-tree note.
- System packages: if the person driving this plan has authorised you to install system packages on this host (passwordless sudo, official repository packages only, never the AUR or an AUR helper), run the printed `sudo pacman -S --needed <pkgs>` line yourself. Otherwise stop, give the user that one line, and wait. Never use `pkexec`. Never install anything with `sudo` except that pacman line.
- Never create the GitHub repository or push before the full-history gitleaks scan passes and the main session has confirmed (Task 15).
- Hooks: from Task 2 on, every commit goes through `.githooks/pre-commit`. Never use `--no-verify` in this repository; only the throwaway clone of Task 12 does.

**Pinned versions**

- Rust `1.100.1` via `rust-toolchain.toml` (profile minimal, components rustfmt, clippy); edition 2024; resolver 3.
- Qt `6.12.1`: qt6-base, qt6-declarative, qt6-tools, qt6-shadertools, qt6-svg. CMake ≥ 3.28 (4.5.1 locally), Ninja 1.13.2, gcc 16.2.1 (default compiler), clang 23.1.5 (clang-format).
- cxx-qt, cxx-qt-lib, cxx-qt-build `=0.10.0`; cxx `=1.0.205`; cxx-qt-cmake tag `0.10.0` = commit `64e63f560737b3b7f85ef8267c5918e4b8176d5a`.
- Corrosion `v0.6.1` = commit `1499b14e4906a2890f5cee1547c8848db261753d`, FetchContent with `OVERRIDE_FIND_PACKAGE`.
- divan `=0.1.21`; gungraun `=0.20.1` and gungraun-runner `0.20.1` (must match); valgrind 3.25.1 (Arch).
- syn `3.0.10` (feature `full`), quote `1.0.47`, proc-macro2 `1.0.107`, serde `1.0.229` (feature `derive`), serde_json `1.0.154`, toml `1.2.3`, tempfile `3.27.0`.
- gitleaks `8.30.1`: release `gitleaks_8.30.1_linux_x64.tar.gz`, sha256 `551f6fc83ea457d62a0d98237cbad105af8d557003051f41f3e7ca7b3f2470eb`.
- cargo-deny `0.22.2`: release `cargo-deny-0.22.2-x86_64-unknown-linux-musl.tar.gz`, sha256 `9f831cfb5d03a5093c0810091a7bd3b5e4724a1288cbe5718d8ce8cef2590adf`.
- CI actions: `actions/checkout` v7.0.1 `3d3c42e5aac5ba805825da76410c181273ba90b1`; `actions/cache` v6.1.0 `55cc8345863c7cc4c66a329aec7e433d2d1c52a9`; `Swatinem/rust-cache` v2.9.3 `d1527c8f67ef9af357290475d4af4b0fab8f12e0`.
- CI container `archlinux:base-devel-20261122.0.629543@sha256:949ecb1661609ab7e8f6854ba03efd62792e7a796313738e94b040c095c20d91`; packages frozen at Arch Linux Archive date `2026/11/27` (Qt 6.12.1, gcc 16.2.1, clang 23.1.5, CMake 4.5.1, cargo-nextest 0.9.151).
- Spikes only (Task 14): mupdf-rs `80e7792bc1b1b620fa03816fccf02ab4b7db7a1b`; tracy-client `=0.19.1` (tracy-client-sys 0.31.0).

**Gotchas found while proving this plan (prototype built and tested 2026-11-28)**

- `channel = "1.100.1"` in `rust-toolchain.toml` makes rustup install a separate `1.100.1-x86_64-unknown-linux-gnu` toolchain even when `stable` is 1.100.1; the first cargo call downloads it.
- Cargo 1.100 warns about unused `[workspace.dependencies]` entries and about members without `[lints] workspace = true`: add a workspace dependency in the task that first uses it.
- Any `.rs` file in `benches/` becomes a bench target unless the package sets `autobenches = false`; `benches/cases.rs` is `include!`d, not a target.
- divan 0.1.21 has no `--list --format terse` (R4 read divan's git main), so the coverage gate parses `benches/cases.rs` with syn instead of a list output.
- gungraun's macros call each other unqualified: its bench file needs `use gungraun::prelude::*;`, plus `#![allow(missing_docs)]` for the generated items.
- gungraun "test mode" (`cargo test --benches`, `--all-targets`) still needs gungraun-runner; run nextest with its default targets, which skip benches.
- gungraun needs bench symbols: never set `strip` in `[profile.bench]` (`debug = "line-tables-only"` works).
- cxx-qt-build 0.10 exports headers keyed on `CARGO_PKG_NAME`, cxx-qt-cmake 0.10 keys them on the Corrosion target name: a hyphenated package exports no headers. The CMake-imported bridge crate is therefore named `pl_bridge` (spec §5.2 writes `pl-bridge`).
- `#[cxx_qt::bridge(namespace = "…")]` also renames the `QString` alias (`paperline::bridge::QString`, compile error); put `#[namespace]` on the `#[qobject]` type instead.
- cxx-qt-cmake 0.10 calls `find_package(Corrosion 0.5.2)`; declaring our pinned Corrosion with `OVERRIDE_FIND_PACKAGE` before it satisfies that call (the redirect config accepts any version).
- A QML module's output directory must end in its URI path: set `QT_QML_OUTPUT_DIRECTORY` to `${CMAKE_BINARY_DIR}/qml`.
- Link `paperline_bridge_qml` (cxx-qt's plugin-init object) directly into every executable; through a static library its static initialiser is dropped.
- QML treats `on` + capital letter as a signal handler: the spec token `onAccent` is `Theme.textOnAccent`. Use `Application.styleHints` (typed for qmllint), not `Qt.styleHints`.
- qmllint exits 0 on warnings unless given `--max-warnings 0`; Qt's `all_qmllint` target has no such flag, so ctest runs qmllint with the module's `.rsp` file.
- Under `QT_QPA_PLATFORM=offscreen` Qt Quick falls back to the software renderer: grabs come back blank and custom `QSGGeometryNode`s never draw (even a plain red `Rectangle` grabs white). Pixel tests need Xvfb or lavapipe and belong to M1's golden-image harness.
- clang-format needs `Macros: [QBENCHMARK=for (;;)]` to keep `QBENCHMARK {` on one line.
- Merges made in GitHub's web UI are committed by `noreply@github.com`; the identity check accepts that address as committer only.
- mupdf-rs default features (`system-fonts` via font-kit) leave fontconfig/freetype symbols undefined, because Corrosion links only what an empty staticlib needs; `default-features = false` links cleanly (Task 14).
- `/tmp` on the laptop is a 16 GiB tmpfs (a prototype build filled it): keep build trees in `$HOME/.cache/paperline/`, never in `/tmp`; only small throwaway clones go there, and they reuse the cache through `CARGO_TARGET_DIR`.
- cxx-qt-build writes a small `.qmlls.ini` (qmlls configuration pointing at the build directory) next to `crates/pl_bridge/Cargo.toml` when it does not exist yet. It is the one generated file that lands inside the repository; it is git-ignored, and cxx-qt has no switch to put it elsewhere.
- Shell state does not persist between agent tool calls, so the `export` prefix is repeated on every command line rather than set once.
- The repository's commit identity lives in `.git/config`, so a clone has none: Task 12 copies it into its throwaway clone.
- The guard hook in the agent harness refuses shell commands that download and then run a binary; the CI workflow file is written with the editor tool, and downloads in CI happen only inside the workflow.

**Spec deviations (each one user-directed or forced by evidence above)**

| Spec says | This plan does | Why |
|---|---|---|
| gitleaks via the pre-commit framework (§12.4, §16.3) | Versioned `.githooks/pre-commit`, enabled by `scripts/install-hooks.sh` (`core.hooksPath`) | User instruction; keeps Python out |
| `scripts/bench-coverage` diffing `cargo public-api` with divan `--list --format terse` (§16.2) | `cargo xtask bench-coverage` parsing sources with syn | User instruction; `cargo public-api` needs a nightly toolchain; divan 0.1.21 lacks terse listing |
| Crate `pl-bridge` (§5.2) | Package `pl_bridge` | cxx-qt 0.10 header-export gotcha above |
| Token `onAccent` (§4.1) | `Theme.textOnAccent`, plus constant `Theme.paper` (`#FFFFFF`) | QML naming rule; spec "pages always render on white paper" |
| `EmbarkStudios/cargo-deny-action` (R4) | Checksum-verified cargo-deny release binary | One fewer third-party action |
| All CI in one image | Qt jobs in the frozen Arch container; pure-Rust and scanning jobs on `ubuntu-24.04` | Speed; valgrind can disable ASLR outside a container |

**Deferred from the spec's M0 scope (each lands later; none is needed for the M0 exit criteria)**

| Item | Reason | Lands in |
|---|---|---|
| `bench-history` (Bencher) and the QTest XML → BMF converter | Needs a Bencher API token from the user; the converter has no consumer until then | A follow-up task once the token exists |
| C++ (clang AST) and QML (`benchmark_*`) bench-coverage matching | M0 has one C++ class, whose four public methods each have a `QBENCHMARK` slot (Task 8) | M1, as `PageCanvas` grows |
| `coverage` job (cargo llvm-cov thresholds) | Thresholds apply to `pl-format`, `pl-sync`, `pl-store`, `pl-model`, none of which exist yet | M1 |
| `protocol`, `canary-logs`, `network-policy`, `scenario-mem`, `fuzz` jobs | Need sync, logging, app scenarios and parsers | M1–M3 |
| `osv` job | Targets the vendored MuPDF C tree, which arrives in M1 | M1 |
| `packaging` job | Nothing to package before M1 | Stub in M1, real in M5 |
| clang-tidy and clazy in `lint` | One small C++ class; configure them when the C++ surface grows | M1 |
| Tracy wired into the app | Spike #4 (Task 14) proves the link; there is nothing to profile yet | M1 (render pool) |
| ThreadSanitizer and miri (nightly sanitizers) | No threads and no `pl-format` yet | M1 |
| Pixel-level render tests | Offscreen grabs are blank (gotcha above) | M1 golden images under Xvfb/lavapipe |
| The other §5.2 crates | YAGNI | M1 onwards |

## File map

| Path | Responsibility | Task |
|---|---|---|
| `scripts/check-toolchain.sh` | Reports missing tools and the install command; installs nothing | 1 |
| `rust-toolchain.toml`, `.gitignore`, `.gitattributes`, `.editorconfig`, `LICENSE`, `SECURITY.md`, `README.md` | Repository hygiene (README expanded in Task 13) | 1 |
| `.gitleaks.toml`, `.githooks/pre-commit`, `scripts/install-hooks.sh` | Secret scan, identity, SPDX and format checks on every commit | 2 |
| `scripts/check-identity.sh`, `scripts/check-spdx.sh`, `scripts/check-qmlformat.sh`, `scripts/tests/*.test.sh` | Gate scripts and their tests | 2 |
| `Cargo.toml`, `Cargo.lock`, `crates/pl-render/` | Workspace; test-mesh tessellation | 3 |
| `crates/pl-bench/`, `crates/pl-render/benches/` | `benches!` macro; divan and gungraun benches | 4 |
| `xtask/`, `.cargo/config.toml`, `bench-exempt.toml` | `cargo xtask bench-coverage` | 5 |
| `crates/pl_bridge/` | cxx-qt bridge: `AppInfo` (Task 6), `CanvasMesh` (Task 8) | 6, 8 |
| `CMakeLists.txt`, `app/`, `tests/`, `.clang-format` | Qt Quick app, QML module, C++ item, Qt tests and benches | 7, 8, 9 |
| `deny.toml` | Supply-chain policy | 10 |
| `scripts/bench-gate.sh` | gungraun base-versus-head regression gate | 11 |
| `scripts/guardrail-selftest.sh` | Proves the M0 exit criteria in a throwaway clone | 12 |
| `.github/workflows/ci.yml`, `CONTRIBUTING.md` | CI jobs; contributor rules | 13 |
| `docs/spikes/2026-11-28-m0-spikes.md` | Results of R4 §7 spikes #1 and #4 | 14 |

---

### Task 1: Toolchain gate and repository hygiene

**Files:**
- Create: `scripts/check-toolchain.sh`, `rust-toolchain.toml`, `.gitignore`, `.gitattributes`, `.editorconfig`, `LICENSE`, `SECURITY.md`, `README.md`
- Commit also: `docs/superpowers/plans/2026-11-28-m0-foundation.md` (this plan)

**Interfaces:**
- Consumes: nothing.
- Produces: `scripts/check-toolchain.sh` (exit 0 and prints `toolchain ok` when every tool exists; exit 1 and prints `missing: …` lines plus one `install: sudo pacman -S --needed <packages>` line and/or `install: cargo install --locked gungraun-runner --version 0.20.1`); toolchain pin `1.100.1`; ignore rules for `/target/`, `/build*/`, `.qmlls.ini`, `.env*`, `*.sqlite*`, `*.local.toml`, `/validation-local/`, `/backups/`.

- [ ] **Step 1: Write the toolchain check**

Create `scripts/check-toolchain.sh`:

```bash
#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Reports missing development tools and prints the one command that installs them.
# This script never installs anything itself.
set -euo pipefail

# tool:package (Arch Linux package names). Absolute paths are checked as files.
required=(
  cargo:rustup rustup:rustup cmake:cmake ninja:ninja gcc:gcc clang-format:clang git:git gh:github-cli
  /usr/lib/qt6/bin/qmake:qt6-base /usr/lib/qt6/bin/qmllint:qt6-declarative
  /usr/lib/qt6/bin/qmlformat:qt6-declarative /usr/lib/qt6/bin/qsb:qt6-shadertools
  /usr/lib/qt6/bin/lupdate:qt6-tools /usr/lib/qt6/plugins/imageformats/libqsvg.so:qt6-svg
  valgrind:valgrind heaptrack:heaptrack gitleaks:gitleaks perf:perf cargo-deny:cargo-deny
  cargo-audit:cargo-audit cargo-nextest:cargo-nextest mold:mold sccache:sccache
)

missing_packages=()
for entry in "${required[@]}"; do
  tool=${entry%%:*}
  package=${entry##*:}
  if [[ "$tool" == /* ]]; then
    [[ -e "$tool" ]] && continue
  else
    command -v "$tool" >/dev/null 2>&1 && continue
  fi
  echo "missing: $tool (package $package)"
  [[ " ${missing_packages[*]-} " == *" $package "* ]] || missing_packages+=("$package")
done

runner_version=$(gungraun-runner --version 2>/dev/null | awk '{print $2}' || true)
if [[ "$runner_version" != "0.20.1" ]]; then
  echo "missing: gungraun-runner 0.20.1 (found '${runner_version:-none}')"
  echo "install: cargo install --locked gungraun-runner --version 0.20.1"
  runner_missing=1
fi

if ((${#missing_packages[@]} > 0)); then
  echo "install: sudo pacman -S --needed ${missing_packages[*]}"
fi
if ((${#missing_packages[@]} > 0)) || [[ -n "${runner_missing:-}" ]]; then
  exit 1
fi
echo "toolchain ok"
```

- [ ] **Step 2: Check the machine and its Rust toolchain manager**

Run: `hostname; rustup show active-toolchain || rustup default stable`

Expected: the hostname, then an active toolchain line. `~/.rustup` is per machine: if no toolchain was active, `rustup default stable` installs one now; Step 4's `rust-toolchain.toml` then overrides it inside this repository.

- [ ] **Step 3: Run the toolchain check**

Run: `mkdir -p scripts && chmod +x scripts/check-toolchain.sh && scripts/check-toolchain.sh; echo "exit=$?"`

Expected: `toolchain ok` and `exit=0`. If it prints `missing:` lines and `exit=1`:
- `install: sudo pacman -S --needed …` on a host where you are authorised to install system packages: run that exact line yourself (passwordless sudo; official repository packages only, never the AUR).
- The same line on any other host: stop, give the user the line verbatim, and wait for them to run it.
- `install: cargo install --locked gungraun-runner --version 0.20.1`: user-space on either machine; run it yourself.

Repeat this step until it prints `toolchain ok`.

- [ ] **Step 4: Pin the Rust toolchain**

Create `rust-toolchain.toml`:

```toml
# SPDX-License-Identifier: AGPL-3.0-or-later
[toolchain]
channel = "1.100.1"
components = ["rustfmt", "clippy"]
profile = "minimal"
```

Run: `rustup show active-toolchain`

Expected: `1.100.1-x86_64-unknown-linux-gnu (overridden by '…/rust-toolchain.toml')` (rustup may first print that it installed the toolchain).

- [ ] **Step 5: Fetch the official AGPL-3.0 text and verify it**

Run: `curl -fsSL -o LICENSE https://www.gnu.org/licenses/agpl-3.0.txt && sha256sum LICENSE && wc -l < LICENSE`

Expected: `0d96a4ff68ad6d4b6f1f30f713b18d5184912ba8dd389f86aa7710db079abcb0  LICENSE` and `661`. If the hash differs, stop and report it to the main session; do not commit a different text.

- [ ] **Step 6: Write the ignore, attribute and editor files**

Create `.gitignore`:

```gitignore
# Build output
/target/
/build*/
# Written by cxx-qt-build next to Cargo.toml files
.qmlls.ini
# Local state that must never be committed (spec §12.4)
.env*
*.sqlite
*.sqlite-shm
*.sqlite-wal
*.local.toml
/validation-local/
/backups/
# Editors
.idea/
.vscode/
*.swp
```

Create `.gitattributes`:

```gitattributes
* text=auto eol=lf
*.png binary
*.pdf binary
```

Create `.editorconfig`:

```ini
root = true

[*]
charset = utf-8
end_of_line = lf
insert_final_newline = true
trim_trailing_whitespace = true
indent_style = space
indent_size = 4

[*.{yml,yaml,md,sh,cmake}]
indent_size = 2

[{CMakeLists.txt,.githooks/*}]
indent_size = 2

[*.md]
trim_trailing_whitespace = false
```

- [ ] **Step 7: Write SECURITY.md and the short README**

Create `SECURITY.md`:

```markdown
# Security policy

## Reporting a vulnerability

Report vulnerabilities privately: on GitHub, open this repository's **Security** tab and choose **Report a vulnerability**. Do not open a public issue for a security problem.

Include the Paperline commit or version, what an attacker can achieve, and the smallest reproduction you have. Never attach real documents, tokens, keys, server addresses or screenshots of a real library; describe them or use synthetic data.

The maintainer aims to acknowledge a report within 7 days and to agree a disclosure date with you once a fix exists.

## Scope

Paperline handles device tokens, AI provider keys and SSH credentials (kept only in the freedesktop Secret Service), documents synced from a tablet, and responses from sync servers, AI providers and the tablet. Problems in any of these, and in the build and release pipeline, are in scope.

## Supported versions

Paperline has no release yet; only `main` is supported. From 1.0.0 the latest release is supported.
```

Create `README.md`:

```markdown
# Paperline

Paperline is a Linux-native desktop client for reMarkable tablets: a Rust core with a Qt 6 Quick user interface, bridged with cxx-qt and built with CMake and Corrosion. The design is in [docs/specs/2026-11-28-paperline-design.md](docs/specs/2026-11-28-paperline-design.md).

**Status:** milestone M0 (foundation) is in progress. Nothing user-facing exists yet.

## Licence

AGPL-3.0-or-later. See [LICENSE](LICENSE).
```

- [ ] **Step 8: Verify ignore rules and the tree**

Run: `git check-ignore -v target/a build/a build-asan/a crates/x/.qmlls.ini .env.local a.sqlite a.local.toml validation-local/a backups/a | wc -l`

Expected: `9`

Run: `git status --short`

Expected (order may differ): `?? .editorconfig`, `?? .gitattributes`, `?? .gitignore`, `?? LICENSE`, `?? README.md`, `?? SECURITY.md`, `?? docs/superpowers/`, `?? rust-toolchain.toml`, `?? scripts/`

- [ ] **Step 9: Commit**

```bash
git add .editorconfig .gitattributes .gitignore LICENSE README.md SECURITY.md rust-toolchain.toml scripts/check-toolchain.sh docs/superpowers/plans/2026-11-28-m0-foundation.md && git commit -m "chore: repository hygiene, AGPL-3.0 licence and toolchain check" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 2: Secret scanning, identity and licence-header gates

**Files:**
- Create: `scripts/tests/check-identity.test.sh`, `scripts/check-identity.sh`, `scripts/tests/check-spdx.test.sh`, `scripts/check-spdx.sh`, `scripts/check-qmlformat.sh`, `.gitleaks.toml`, `.githooks/pre-commit`, `scripts/install-hooks.sh`

**Interfaces:**
- Consumes: gitleaks on `PATH` (Task 1).
- Produces:
  - `scripts/check-identity.sh --pending` (checks `git var GIT_AUTHOR_IDENT` and `GIT_COMMITTER_IDENT`) and `scripts/check-identity.sh <rev-range>` (every commit in `git log <rev-range>`); exit 0 clean, 1 on any non-noreply email; messages contain `is not a GitHub noreply address`. Author must match `@users\.noreply\.github\.com$`; committer may also be exactly `noreply@github.com`.
  - `scripts/check-spdx.sh [FILE...]`: no arguments checks `git ls-files`; exit 1 naming each source file without the header in its first 3 lines.
  - `scripts/check-qmlformat.sh [FILE...]`: no arguments checks tracked `*.qml`; uses `${QMLFORMAT:-/usr/lib/qt6/bin/qmlformat}`.
  - `.githooks/pre-commit`: gitleaks `--pre-commit --staged` (fails closed when gitleaks is missing; message `gitleaks found a secret in the staged changes; commit refused`), then `check-identity.sh --pending`, then SPDX, qmlformat, rustfmt and clang-format on staged files.
  - `scripts/install-hooks.sh`: sets `core.hooksPath=.githooks`.

- [ ] **Step 1: Write the identity check's test**

Create `scripts/tests/check-identity.test.sh`:

```bash
#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Tests for scripts/check-identity.sh. Run: scripts/tests/check-identity.test.sh
set -euo pipefail
script="$(cd "$(dirname "$0")/.." && pwd)/check-identity.sh"
repo=$(mktemp -d)
trap 'rm -rf "$repo"' EXIT
git -C "$repo" init -q -b main
good='Test <1+test@users.noreply.github.com>'
failures=0

commit_as() { # <author ident> <committer ident>
  local a_name=${1% <*} a_mail=${1#*<} c_name=${2% <*} c_mail=${2#*<}
  GIT_AUTHOR_NAME=$a_name GIT_AUTHOR_EMAIL=${a_mail%>} GIT_COMMITTER_NAME=$c_name GIT_COMMITTER_EMAIL=${c_mail%>} \
    git -C "$repo" -c commit.gpgsign=false commit -q --allow-empty --no-verify -m test
}

expect() { # <expected exit> <description> <args...>
  local want=$1 what=$2; shift 2
  local got=0
  (cd "$repo" && "$script" "$@" >/dev/null 2>&1) || got=$?
  if [[ "$got" == "$want" ]]; then echo "ok   $what"; else echo "FAIL $what (exit $got, want $want)"; failures=$((failures + 1)); fi
}

commit_as "$good" "$good"
expect 0 "noreply author and committer pass" HEAD
commit_as "$good" "GitHub <noreply@github.com>"
expect 0 "GitHub web-flow committer passes" HEAD
commit_as "Someone <someone@example.com>" "$good"
expect 1 "personal author email fails" HEAD
expect 0 "range excluding the bad commit passes" HEAD~1
commit_as "$good" "Someone <someone@example.com>"
expect 1 "personal committer email fails" HEAD
expect 1 "range containing a bad commit fails" HEAD~2..HEAD

git -C "$repo" config user.name Test
git -C "$repo" config user.email 1+test@users.noreply.github.com
expect 0 "--pending passes with noreply config" --pending
git -C "$repo" config user.email someone@example.com
expect 1 "--pending fails with personal email" --pending

[[ "$failures" == 0 ]] || { echo "$failures failing"; exit 1; }
echo "all identity tests passed"
```

- [ ] **Step 2: Run it to see it fail**

Run: `mkdir -p scripts/tests && chmod +x scripts/tests/check-identity.test.sh && scripts/tests/check-identity.test.sh; echo "exit=$?"`

Expected: eight `FAIL … (exit 127, want …)` lines, `8 failing`, `exit=1` (the script does not exist yet).

- [ ] **Step 3: Write the identity check**

Create `scripts/check-identity.sh`:

```bash
#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Rejects commits whose author or committer email is not a GitHub noreply address (spec §12.4).
#   scripts/check-identity.sh --pending   check the identity the next commit will use (pre-commit)
#   scripts/check-identity.sh <rev-range> check every commit in the range, e.g. HEAD or base..head
# Committer `noreply@github.com` is accepted: GitHub's web-flow commits merges made in its UI.
set -euo pipefail

noreply='@users\.noreply\.github\.com$'
web_flow='^noreply@github\.com$'

email_of() { sed -E 's/.*<([^>]*)>.*/\1/'; }

if [[ "${1:-}" == "--pending" ]]; then
  author=$(git var GIT_AUTHOR_IDENT | email_of)
  committer=$(git var GIT_COMMITTER_IDENT | email_of)
  status=0
  if ! [[ "$author" =~ $noreply ]]; then
    echo "identity: author email '$author' is not a GitHub noreply address" >&2
    status=1
  fi
  if ! [[ "$committer" =~ $noreply ]]; then
    echo "identity: committer email '$committer' is not a GitHub noreply address" >&2
    status=1
  fi
  exit "$status"
fi

range=${1:?usage: scripts/check-identity.sh --pending | <rev-range>}
status=0
while read -r sha author committer; do
  if ! [[ "$author" =~ $noreply ]]; then
    echo "identity: commit $sha author '$author' is not a GitHub noreply address" >&2
    status=1
  fi
  if ! [[ "$committer" =~ $noreply || "$committer" =~ $web_flow ]]; then
    echo "identity: commit $sha committer '$committer' is not a GitHub noreply address" >&2
    status=1
  fi
done < <(git log --format='%H %ae %ce' "$range")
exit "$status"
```

- [ ] **Step 4: Run the identity test to see it pass, then check this repository**

Run: `chmod +x scripts/check-identity.sh && scripts/tests/check-identity.test.sh && scripts/check-identity.sh HEAD; echo "exit=$?"`

Expected: eight `ok` lines, `all identity tests passed`, `exit=0`.

- [ ] **Step 5: Write the SPDX check's test**

Create `scripts/tests/check-spdx.test.sh`:

```bash
#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Tests for scripts/check-spdx.sh. Run: scripts/tests/check-spdx.test.sh
set -euo pipefail
script="$(cd "$(dirname "$0")/.." && pwd)/check-spdx.sh"
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
cd "$dir"
failures=0

expect() { # <expected exit> <description> <files...>
  local want=$1 what=$2; shift 2
  local got=0
  "$script" "$@" >/dev/null 2>&1 || got=$?
  if [[ "$got" == "$want" ]]; then echo "ok   $what"; else echo "FAIL $what (exit $got, want $want)"; failures=$((failures + 1)); fi
}

printf '// SPDX-License-Identifier: AGPL-3.0-or-later\nfn main() {}\n' > good.rs
printf '#!/bin/sh\n# SPDX-License-Identifier: AGPL-3.0-or-later\n' > good.sh
printf 'fn main() {}\n' > bad.rs
printf 'line1\nline2\nline3\n// SPDX-License-Identifier: AGPL-3.0-or-later\n' > late.cpp
printf '// SPDX-License-Identifier: MIT\n' > wrong.h
printf '# notes\n' > notes.md

expect 0 "header on line 1 passes" good.rs
expect 0 "header after a shebang passes" good.sh
expect 1 "missing header fails" bad.rs
expect 1 "header after line 3 fails" late.cpp
expect 1 "other licence fails" wrong.h
expect 0 "non-source files are skipped" notes.md
expect 1 "any failing file fails the run" good.rs bad.rs

[[ "$failures" == 0 ]] || { echo "$failures failing"; exit 1; }
echo "all spdx tests passed"
```

- [ ] **Step 6: Run it to see it fail**

Run: `chmod +x scripts/tests/check-spdx.test.sh && scripts/tests/check-spdx.test.sh; echo "exit=$?"`

Expected: seven `FAIL … (exit 127, want …)` lines, `7 failing`, `exit=1`.

- [ ] **Step 7: Write the SPDX check**

Create `scripts/check-spdx.sh`:

```bash
#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Fails when a source file lacks `SPDX-License-Identifier: AGPL-3.0-or-later` in its first 3 lines.
#   scripts/check-spdx.sh            check every tracked source file
#   scripts/check-spdx.sh FILE...    check only these files (non-source files are skipped)
set -euo pipefail

is_source() {
  case "$1" in
    *.rs | *.cpp | *.h | *.qml | *.sh | *.cmake | *.toml | *.yml | *.yaml | CMakeLists.txt | */CMakeLists.txt | .githooks/*) return 0 ;;
    *) return 1 ;;
  esac
}

if (($# == 0)); then
  mapfile -t files < <(git ls-files)
else
  files=("$@")
fi

status=0
for file in "${files[@]}"; do
  is_source "$file" || continue
  [[ -f "$file" ]] || continue
  if ! head -n 3 -- "$file" | grep -q 'SPDX-License-Identifier: AGPL-3.0-or-later'; then
    echo "spdx: $file has no 'SPDX-License-Identifier: AGPL-3.0-or-later' in its first 3 lines" >&2
    status=1
  fi
done
exit "$status"
```

- [ ] **Step 8: Run the SPDX test to see it pass**

Run: `chmod +x scripts/check-spdx.sh && scripts/tests/check-spdx.test.sh && scripts/check-spdx.sh; echo "exit=$?"`

Expected: seven `ok` lines, `all spdx tests passed`, `exit=0`.

- [ ] **Step 9: Configure gitleaks and scan the existing history**

Create `.gitleaks.toml`:

```toml
# SPDX-License-Identifier: AGPL-3.0-or-later
# gitleaks configuration (spec §12.4): the built-in rules, nothing disabled and nothing allow-listed.
# When M1 adds synthetic test vectors, their exact directory gets an [[allowlists]] paths entry here;
# nothing else is ever allow-listed.
title = "Paperline"

[extend]
useDefault = true
```

Run: `gitleaks git --redact --no-banner --verbose --log-opts="--all" .; echo "exit=$?"`

Expected: `no leaks found` and `exit=0`. If it reports a finding, stop and report the file and rule to the main session (redacted output only); do not allow-list it.

- [ ] **Step 10: Write the qmlformat check, the hook and the installer**

Create `scripts/check-qmlformat.sh`:

```bash
#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Fails when a QML file differs from `qmlformat` output.
#   scripts/check-qmlformat.sh            check every tracked .qml file
#   scripts/check-qmlformat.sh FILE...    check only these files (non-QML files are skipped)
set -euo pipefail
qmlformat=${QMLFORMAT:-/usr/lib/qt6/bin/qmlformat}

if (($# == 0)); then
  mapfile -t files < <(git ls-files '*.qml')
else
  files=("$@")
fi

status=0
for file in "${files[@]}"; do
  [[ "$file" == *.qml && -f "$file" ]] || continue
  if ! "$qmlformat" "$file" | diff -q "$file" - >/dev/null; then
    echo "qmlformat: $file is not formatted (fix: $qmlformat -i $file)" >&2
    status=1
  fi
done
exit "$status"
```

Create `.githooks/pre-commit`:

```bash
#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Versioned pre-commit hook (spec §16.3). Enable once per clone with scripts/install-hooks.sh.
# Order: secrets first (fail closed), then identity, then licence headers and formatting.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

if ! command -v gitleaks >/dev/null 2>&1; then
  echo "pre-commit: gitleaks is not installed, so this commit is refused (install: sudo pacman -S gitleaks)" >&2
  exit 1
fi
if ! gitleaks git --pre-commit --staged --redact --no-banner --verbose; then
  echo "pre-commit: gitleaks found a secret in the staged changes; commit refused" >&2
  exit 1
fi

scripts/check-identity.sh --pending

mapfile -t staged < <(git diff --cached --name-only --diff-filter=ACMR)
((${#staged[@]} > 0)) || exit 0

scripts/check-spdx.sh "${staged[@]}"
scripts/check-qmlformat.sh "${staged[@]}"

rust=()
cpp=()
for file in "${staged[@]}"; do
  case "$file" in
    *.rs) rust+=("$file") ;;
    *.cpp | *.h) cpp+=("$file") ;;
  esac
done
if ((${#rust[@]} > 0)); then
  rustfmt --check --edition 2024 "${rust[@]}"
fi
if ((${#cpp[@]} > 0)); then
  clang-format --dry-run -Werror "${cpp[@]}"
fi
```

Create `scripts/install-hooks.sh`:

```bash
#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Points this clone at the versioned hooks in .githooks/ (run once per clone).
set -euo pipefail
root=$(git rev-parse --show-toplevel)
git -C "$root" config core.hooksPath .githooks
echo "core.hooksPath=$(git -C "$root" config core.hooksPath)"
```

Run: `mkdir -p .githooks && chmod +x scripts/check-qmlformat.sh .githooks/pre-commit scripts/install-hooks.sh && scripts/check-qmlformat.sh; echo "exit=$?"`

Expected: `exit=0` (no QML files yet).

- [ ] **Step 11: Prove the hook refuses a staged fake key and a personal email, without committing**

The fake key is generated at runtime and never committed: the hook is run directly against the index, then the file is unstaged and deleted.

Run: `printf 'github_token = "ghp_%s"\n' "$(LC_ALL=C tr -dc 'A-Za-z0-9' </dev/urandom | head -c 36)" > fake-key.txt && git add fake-key.txt && { .githooks/pre-commit; echo "hook exit=$?"; }; git rm -q --cached fake-key.txt && rm fake-key.txt && git status --short | grep -c fake-key`

Expected: a gitleaks finding with `RuleID: github-pat` (a second `generic-api-key` finding is also acceptable) and the secret shown as `REDACTED`, then `pre-commit: gitleaks found a secret in the staged changes; commit refused`, `hook exit=1`, and a final `0` (the file is gone).

Run: `GIT_AUTHOR_EMAIL=probe@example.com .githooks/pre-commit; echo "hook exit=$?"`

Expected: `identity: author email 'probe@example.com' is not a GitHub noreply address` and `hook exit=1`.

Run: `.githooks/pre-commit; echo "hook exit=$?"`

Expected: `hook exit=0` (nothing staged, identity is noreply).

- [ ] **Step 12: Enable the hooks for this clone**

Run: `scripts/install-hooks.sh`

Expected: `core.hooksPath=.githooks`

- [ ] **Step 13: Commit (this commit already runs through the hook)**

```bash
git add .gitleaks.toml .githooks/pre-commit scripts/install-hooks.sh scripts/check-identity.sh scripts/check-spdx.sh scripts/check-qmlformat.sh scripts/tests/check-identity.test.sh scripts/tests/check-spdx.test.sh && git commit -m "build: pre-commit secret scan, noreply identity and SPDX gates" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

Expected: the hook prints gitleaks' `no leaks found` and the commit is created.

---

### Task 3: Cargo workspace and the `pl-render` test mesh

**Files:**
- Create: `Cargo.toml`, `crates/pl-render/Cargo.toml`, `crates/pl-render/src/lib.rs`, `crates/pl-render/src/mesh.rs`, `Cargo.lock` (generated)

**Interfaces:**
- Consumes: `rust-toolchain.toml` (Task 1).
- Produces (module `pl_render::mesh`):
  - `pub const MAX_VERTICES: usize = 65_536` (written `1 << 16`).
  - `pub struct Mesh { pub vertices: Vec<[f32; 2]>, pub indices: Vec<u16> }` deriving `Debug, Clone, PartialEq, Default`.
  - `pub struct MeshTooLarge { pub segments: usize }` deriving `Debug, Clone, Copy, PartialEq, Eq`, with `Display` (`"<n> segments need more than 65536 vertices"`) and `std::error::Error`.
  - `pub fn stroke_polyline(points: &[[f32; 2]], half_width: f32) -> Result<Mesh, MeshTooLarge>`: one quad (4 vertices, 6 indices `[b, b+1, b+2, b+2, b+1, b+3]`) per drawable segment; segments whose length is not a normal float are skipped.
  - `pub fn test_mesh() -> Mesh`: 64-point sine stroke, 252 vertices, 378 indices.

- [ ] **Step 1: Create the workspace and the crate with failing tests**

Create `Cargo.toml`:

```toml
# SPDX-License-Identifier: AGPL-3.0-or-later
[workspace]
resolver = "3"
members = ["crates/pl-render"]

[workspace.package]
version = "0.0.0"
edition = "2024"
rust-version = "1.100.1"
license = "AGPL-3.0-or-later"
repository = "https://github.com/DanielTylerReece/Paperline"
publish = false

[workspace.lints.rust]
unsafe_op_in_unsafe_fn = "deny"
missing_docs = "warn"

[workspace.lints.clippy]
all = { level = "warn", priority = -1 }

[profile.bench]
# gungraun needs symbols and line tables: never strip this profile (spec §16.4).
debug = "line-tables-only"
codegen-units = 1
```

Create `crates/pl-render/Cargo.toml`:

```toml
# SPDX-License-Identifier: AGPL-3.0-or-later
[package]
name = "pl-render"
description = "Paperline rendering: ink meshes for the Qt scene graph"
version.workspace = true
edition.workspace = true
rust-version.workspace = true
license.workspace = true
repository.workspace = true
publish.workspace = true

[lints]
workspace = true
```

Create `crates/pl-render/src/lib.rs`:

```rust
// SPDX-License-Identifier: AGPL-3.0-or-later
//! Paperline rendering. M0 holds only the test mesh drawn by the hello canvas.
pub mod mesh;
```

Create `crates/pl-render/src/mesh.rs` (the two functions are stubs; the tests are final):

```rust
// SPDX-License-Identifier: AGPL-3.0-or-later
//! Flat triangle meshes in page coordinates.

use std::fmt;

/// The most vertices one [`Mesh`] may hold. Indices are `u16` because the Qt scene graph
/// only batches geometry with 16-bit indices (spec §8.4).
pub const MAX_VERTICES: usize = 1 << 16;

/// A triangle list: `vertices` are `[x, y]` in page units, `indices` index into them.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Mesh {
    /// Vertex positions.
    pub vertices: Vec<[f32; 2]>,
    /// Triangle indices, three per triangle.
    pub indices: Vec<u16>,
}

/// A polyline needs more than [`MAX_VERTICES`] vertices; the caller must split it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MeshTooLarge {
    /// Segments in the rejected polyline.
    pub segments: usize,
}

impl fmt::Display for MeshTooLarge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} segments need more than {MAX_VERTICES} vertices",
            self.segments
        )
    }
}

impl std::error::Error for MeshTooLarge {}

/// Expands a polyline into one quad (two triangles) per segment, `half_width` either side.
/// Segments whose length is zero, subnormal, infinite or NaN are skipped.
pub fn stroke_polyline(points: &[[f32; 2]], half_width: f32) -> Result<Mesh, MeshTooLarge> {
    let _ = (points, half_width);
    todo!("Task 3 step 3")
}

/// The hello-canvas test mesh: a 64-point sine stroke across a 1404 x 1872 page.
pub fn test_mesh() -> Mesh {
    todo!("Task 3 step 3")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn horizontal_segment_becomes_one_quad() {
        let m = stroke_polyline(&[[0.0, 0.0], [10.0, 0.0]], 1.0).unwrap();
        assert_eq!(
            m.vertices,
            vec![[0.0, 1.0], [0.0, -1.0], [10.0, 1.0], [10.0, -1.0]]
        );
        assert_eq!(m.indices, vec![0, 1, 2, 2, 1, 3]);
    }

    #[test]
    fn fewer_than_two_points_give_an_empty_mesh() {
        assert_eq!(stroke_polyline(&[], 1.0).unwrap(), Mesh::default());
        assert_eq!(
            stroke_polyline(&[[1.0, 1.0]], 1.0).unwrap(),
            Mesh::default()
        );
    }

    #[test]
    fn degenerate_segments_are_skipped() {
        let points = [
            [0.0, 0.0],
            [0.0, 0.0],
            [f32::NAN, 1.0],
            [5.0, 5.0],
            [5.0, 6.0],
        ];
        let m = stroke_polyline(&points, 1.0).unwrap();
        assert_eq!(
            m.vertices.len(),
            4,
            "only the [5,5]->[5,6] segment is drawable"
        );
        assert_eq!(m.indices, vec![0, 1, 2, 2, 1, 3]);
    }

    #[test]
    fn largest_mesh_that_fits_uses_every_u16_index() {
        let points: Vec<[f32; 2]> = (0..16_385).map(|i| [i as f32, 0.0]).collect();
        let m = stroke_polyline(&points, 1.0).unwrap();
        assert_eq!(m.vertices.len(), MAX_VERTICES);
        assert_eq!(m.indices.last(), Some(&u16::MAX));
    }

    #[test]
    fn one_segment_too_many_is_rejected() {
        let points: Vec<[f32; 2]> = (0..16_386).map(|i| [i as f32, 0.0]).collect();
        let err = stroke_polyline(&points, 1.0).unwrap_err();
        assert_eq!(err, MeshTooLarge { segments: 16_385 });
        assert_eq!(
            err.to_string(),
            "16385 segments need more than 65536 vertices"
        );
    }

    #[test]
    fn test_mesh_has_63_quads() {
        let m = test_mesh();
        assert_eq!(m.vertices.len(), 63 * 4);
        assert_eq!(m.indices.len(), 63 * 6);
    }
}
```

- [ ] **Step 2: Run the tests to see them fail**

Run: `export CARGO_TARGET_DIR="$HOME/.cache/paperline/target" && cargo test -p pl-render 2>&1 | grep -E 'test result|not yet implemented' | sort | uniq -c`

Expected: `6 … not yet implemented: Task 3 step 3` panics and `test result: FAILED. 0 passed; 6 failed`.

- [ ] **Step 3: Implement**

In `crates/pl-render/src/mesh.rs`, replace the two stub functions (from `/// Expands a polyline` down to the end of `test_mesh`, just above `#[cfg(test)]`) with:

```rust
/// Expands a polyline into one quad (two triangles) per segment, `half_width` either side.
/// Segments whose length is zero, subnormal, infinite or NaN are skipped.
pub fn stroke_polyline(points: &[[f32; 2]], half_width: f32) -> Result<Mesh, MeshTooLarge> {
    let segments = points.len().saturating_sub(1);
    if segments * 4 > MAX_VERTICES {
        return Err(MeshTooLarge { segments });
    }
    let mut mesh = Mesh {
        vertices: Vec::with_capacity(segments * 4),
        indices: Vec::with_capacity(segments * 6),
    };
    for pair in points.windows(2) {
        let ([x0, y0], [x1, y1]) = (pair[0], pair[1]);
        let (dx, dy) = (x1 - x0, y1 - y0);
        let len = (dx * dx + dy * dy).sqrt();
        if !len.is_normal() {
            continue;
        }
        let (nx, ny) = (-dy / len * half_width, dx / len * half_width);
        // At most MAX_VERTICES - 4 vertices exist here (checked above), so base + 3 fits in u16.
        let base = mesh.vertices.len() as u16;
        mesh.vertices.extend_from_slice(&[
            [x0 + nx, y0 + ny],
            [x0 - nx, y0 - ny],
            [x1 + nx, y1 + ny],
            [x1 - nx, y1 - ny],
        ]);
        mesh.indices
            .extend_from_slice(&[base, base + 1, base + 2, base + 2, base + 1, base + 3]);
    }
    Ok(mesh)
}

/// The hello-canvas test mesh: a 64-point sine stroke across a 1404 x 1872 page.
pub fn test_mesh() -> Mesh {
    let points: Vec<[f32; 2]> = (0..64)
        .map(|i| {
            let t = i as f32 / 63.0;
            [
                100.0 + t * 1204.0,
                936.0 + (t * std::f32::consts::TAU).sin() * 300.0,
            ]
        })
        .collect();
    // 63 segments are far below MAX_VERTICES, so the error branch cannot be taken.
    stroke_polyline(&points, 6.0).unwrap_or_default()
}
```

- [ ] **Step 4: Run the tests, format and lint**

Run: `export CARGO_TARGET_DIR="$HOME/.cache/paperline/target" && cargo test -p pl-render 2>&1 | grep 'test result' | head -n 1 && cargo fmt --all --check && cargo clippy --workspace --all-targets --locked -- -D warnings && echo lint-ok`

Expected: `test result: ok. 6 passed; 0 failed`, then `lint-ok`.

- [ ] **Step 5: Commit**

```bash
git add Cargo.toml Cargo.lock crates/pl-render && git commit -m "feat(pl-render): test-mesh stroke tessellation" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 4: `pl-bench` and the first divan + gungraun benchmarks

**Files:**
- Create: `crates/pl-bench/Cargo.toml`, `crates/pl-bench/src/lib.rs`, `crates/pl-render/benches/cases.rs`, `crates/pl-render/benches/divan.rs`, `crates/pl-render/benches/gungraun.rs`
- Modify: `Cargo.toml`, `crates/pl-render/Cargo.toml`, `Cargo.lock`

**Interfaces:**
- Consumes: `pl_render::mesh::{stroke_polyline, test_mesh}` (Task 3).
- Produces:
  - `pl_bench::benches! { <divan|gungraun>; <case_ident> => <fn path> { setup: <expr>, run: |<ident>: <type>| <expr> } … }`. `setup` builds the input outside the measurement; `run` is measured. The divan arm emits `#[divan::bench(name = stringify!(<fn path>))]` functions; the gungraun arm emits `#[gungraun::library_benchmark]` functions with `#[bench::case(<setup>)]`, a group named `benches`, and `main!` with DHAT enabled. Both arms evaluate `let _ = <fn path>;` so a stale path fails to compile.
  - Per-crate convention: `benches/cases.rs` defines `macro_rules! cases { ($harness:ident) => { pl_bench::benches! { $harness; … } }; }`; `benches/divan.rs` installs `divan::AllocProfiler` and calls `cases!(divan)`; `benches/gungraun.rs` calls `cases!(gungraun)`. The package sets `autobenches = false`, `[lib] bench = false` and two `[[bench]]` targets `divan` and `gungraun` with `harness = false`.

- [ ] **Step 1: Add the crate, the bench files and the manifests (macro not written yet)**

Replace `Cargo.toml` with:

```toml
# SPDX-License-Identifier: AGPL-3.0-or-later
[workspace]
resolver = "3"
members = ["crates/pl-render", "crates/pl-bench"]

[workspace.package]
version = "0.0.0"
edition = "2024"
rust-version = "1.100.1"
license = "AGPL-3.0-or-later"
repository = "https://github.com/DanielTylerReece/Paperline"
publish = false

[workspace.dependencies]
pl-bench = { path = "crates/pl-bench" }
divan = "=0.1.21"
gungraun = "=0.20.1"

[workspace.lints.rust]
unsafe_op_in_unsafe_fn = "deny"
missing_docs = "warn"

[workspace.lints.clippy]
all = { level = "warn", priority = -1 }

[profile.bench]
# gungraun needs symbols and line tables: never strip this profile (spec §16.4).
debug = "line-tables-only"
codegen-units = 1
```

Create `crates/pl-bench/Cargo.toml`:

```toml
# SPDX-License-Identifier: AGPL-3.0-or-later
[package]
name = "pl-bench"
description = "One benchmark definition, two harnesses (divan and gungraun)"
version.workspace = true
edition.workspace = true
rust-version.workspace = true
license.workspace = true
repository.workspace = true
publish.workspace = true

[lib]
bench = false

[lints]
workspace = true
```

Create `crates/pl-bench/src/lib.rs` (no macro yet):

```rust
// SPDX-License-Identifier: AGPL-3.0-or-later
//! `benches!` expands one list of benchmark cases into divan or gungraun benchmarks.
```

Replace `crates/pl-render/Cargo.toml` with:

```toml
# SPDX-License-Identifier: AGPL-3.0-or-later
[package]
name = "pl-render"
description = "Paperline rendering: ink meshes for the Qt scene graph"
version.workspace = true
edition.workspace = true
rust-version.workspace = true
license.workspace = true
repository.workspace = true
publish.workspace = true
# benches/cases.rs is included by divan.rs and gungraun.rs; it is not a bench target itself.
autobenches = false

[lib]
bench = false

[dev-dependencies]
pl-bench.workspace = true
divan.workspace = true
gungraun.workspace = true

[[bench]]
name = "divan"
harness = false

[[bench]]
name = "gungraun"
harness = false

[lints]
workspace = true
```

Create `crates/pl-render/benches/cases.rs`:

```rust
// SPDX-License-Identifier: AGPL-3.0-or-later
// Benchmark cases for every pub fn in pl-render; included by divan.rs and gungraun.rs.
macro_rules! cases {
    ($harness:ident) => {
        pl_bench::benches! { $harness;
            stroke_polyline => pl_render::mesh::stroke_polyline {
                setup: (0..64).map(|i| [i as f32 * 10.0, (i % 7) as f32]).collect::<Vec<[f32; 2]>>(),
                run: |points: Vec<[f32; 2]>| pl_render::mesh::stroke_polyline(&points, 2.0),
            }
            test_mesh => pl_render::mesh::test_mesh {
                setup: (),
                run: |unit: ()| { let () = unit; pl_render::mesh::test_mesh() },
            }
        }
    };
}
```

Create `crates/pl-render/benches/divan.rs`:

```rust
// SPDX-License-Identifier: AGPL-3.0-or-later
//! Wall time and allocations (divan + AllocProfiler).
#[global_allocator]
static ALLOC: divan::AllocProfiler = divan::AllocProfiler::system();

include!("cases.rs");
cases!(divan);

fn main() {
    divan::main();
}
```

Create `crates/pl-render/benches/gungraun.rs`:

```rust
// SPDX-License-Identifier: AGPL-3.0-or-later
//! Instruction counts (Callgrind) and heap (DHAT) for the CI regression gate.
#![allow(missing_docs)] // items generated by gungraun macros
use gungraun::prelude::*;

include!("cases.rs");
cases!(gungraun);
```

- [ ] **Step 2: Run the divan smoke test to see it fail**

Run (without `--locked`, so cargo records the new dependencies in `Cargo.lock`): `export CARGO_TARGET_DIR="$HOME/.cache/paperline/target" && cargo bench -p pl-render --bench divan -- --test 2>&1 | grep -E '^error' | head -n 3`

Expected: an error naming the missing macro, `cannot find macro \`benches\` in crate \`pl_bench\`` or `could not find \`benches\` in \`pl_bench\``.

- [ ] **Step 3: Implement the macro**

Replace `crates/pl-bench/src/lib.rs` with:

```rust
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
```

- [ ] **Step 4: Run both harnesses**

Run: `export CARGO_TARGET_DIR="$HOME/.cache/paperline/target" && cargo bench --locked -p pl-render --bench divan -- --test`

Expected (divan prints names from `stringify!`, spaces included):

```text
divan
├─ pl_render :: mesh :: stroke_polyline
╰─ pl_render :: mesh :: test_mesh
```

Run: `export CARGO_TARGET_DIR="$HOME/.cache/paperline/target" && cargo bench --locked -p pl-render --bench divan 2>&1 | grep -E 'stroke_polyline|test_mesh|alloc:' | head -n 4`

Expected: one timing row per function and `alloc:` rows (AllocProfiler is active).

Run: `export CARGO_TARGET_DIR="$HOME/.cache/paperline/target" && export GUNGRAUN_HOME="$HOME/.cache/paperline/gungraun" && cargo bench --locked -p pl-render --bench gungraun 2>&1 | grep -E 'Instructions|Total bytes|Gungraun result'`

Expected: two `Instructions:` lines, two `Total bytes:` lines (DHAT), and `Gungraun result: Ok. 2 without regressions; 0 regressed; 0 filtered; 2 benchmarks finished in …`.

- [ ] **Step 5: Format and lint every target**

Run: `export CARGO_TARGET_DIR="$HOME/.cache/paperline/target" && cargo fmt --all --check && cargo clippy --workspace --all-targets --locked -- -D warnings && echo lint-ok`

Expected: `lint-ok`

- [ ] **Step 6: Commit**

```bash
git add Cargo.toml Cargo.lock crates/pl-bench crates/pl-render/Cargo.toml crates/pl-render/benches && git commit -m "test(bench): pl-bench macro with divan and gungraun benches" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 5: `cargo xtask bench-coverage`

**Files:**
- Create: `xtask/Cargo.toml`, `xtask/src/main.rs`, `xtask/src/public_fns.rs`, `xtask/src/bench_cases.rs`, `xtask/src/exemptions.rs`, `xtask/src/workspace.rs`, `xtask/src/coverage.rs`, `.cargo/config.toml`, `bench-exempt.toml`
- Modify: `Cargo.toml`, `Cargo.lock`

**Interfaces:**
- Consumes: the `benches/cases.rs` convention and `benches!` grammar (Task 4).
- Produces:
  - CLI `cargo xtask bench-coverage`: exit 0 when clean, 1 on findings, 2 on an error. Output lines `MISSING benchmark: <path>`, `UNKNOWN bench path (not a public fn at its defining path): <path>`, `STALE exemption (no such public fn): <path>`, then `bench-coverage ok|FAILED: <n> public functions checked`.
  - **Matching rule.** Library crates = workspace members with a target of kind `lib`, `rlib`, `dylib`, `staticlib` or `cdylib` (from `cargo metadata --no-deps`). Public functions = free `fn` items and inherent-impl methods whose visibility is exactly `pub`, anywhere in the module tree from `lib.rs` (inline modules, `name.rs`, `name/mod.rs`), named by defining path: `crate_ident::mod::…::fn` or `crate_ident::mod::…::Type::method` (impl self type resolved for `crate::`, `self::`, `super::`; generics dropped). Excluded: `pub(crate)`, `pub(super)`, `pub(in …)`, trait items, trait-impl methods, anything under `#[cfg(test)]`, macro-generated functions. `#[path]` on a module is an error. Bench paths = every path after `=>` inside a `benches!` invocation in `<member>/benches/cases.rs`, whitespace removed. A bench path covers a function when it is equal to it or equal to it followed by `::<…>` (one generic instantiation). Findings: a function neither covered nor exempt; a bench path covering no function; an exemption naming no function.
  - `bench-exempt.toml`: zero or more `[[exempt]]` tables with exactly `path` and a non-blank `reason`; duplicate paths and unknown keys are errors.
  - Alias in `.cargo/config.toml`: `xtask = "run --quiet --package xtask --"`.

- [ ] **Step 1: Scaffold the xtask with the first module's failing tests**

Replace `Cargo.toml` with:

```toml
# SPDX-License-Identifier: AGPL-3.0-or-later
[workspace]
resolver = "3"
members = ["crates/pl-render", "crates/pl-bench", "xtask"]

[workspace.package]
version = "0.0.0"
edition = "2024"
rust-version = "1.100.1"
license = "AGPL-3.0-or-later"
repository = "https://github.com/DanielTylerReece/Paperline"
publish = false

[workspace.dependencies]
pl-bench = { path = "crates/pl-bench" }
divan = "=0.1.21"
gungraun = "=0.20.1"
proc-macro2 = "1.0.107"
quote = "1.0.47"
serde = { version = "1.0.229", features = ["derive"] }
serde_json = "1.0.154"
syn = { version = "3.0.10", features = ["full"] }
tempfile = "3.27.0"
toml = "1.2.3"

[workspace.lints.rust]
unsafe_op_in_unsafe_fn = "deny"
missing_docs = "warn"

[workspace.lints.clippy]
all = { level = "warn", priority = -1 }

[profile.bench]
# gungraun needs symbols and line tables: never strip this profile (spec §16.4).
debug = "line-tables-only"
codegen-units = 1
```

Create `.cargo/config.toml`:

```toml
# SPDX-License-Identifier: AGPL-3.0-or-later
[alias]
xtask = "run --quiet --package xtask --"
```

Create `xtask/Cargo.toml`:

```toml
# SPDX-License-Identifier: AGPL-3.0-or-later
[package]
name = "xtask"
description = "Paperline repository tooling (cargo xtask)"
version.workspace = true
edition.workspace = true
rust-version.workspace = true
license.workspace = true
repository.workspace = true
publish.workspace = true

[[bin]]
name = "xtask"
path = "src/main.rs"
test = true
bench = false

[dependencies]
proc-macro2.workspace = true
quote.workspace = true
serde.workspace = true
serde_json.workspace = true
syn.workspace = true
toml.workspace = true

[dev-dependencies]
tempfile.workspace = true

[lints]
workspace = true
```

Create `xtask/src/main.rs` (temporary; Step 13 replaces it):

```rust
// SPDX-License-Identifier: AGPL-3.0-or-later
//! `cargo xtask`: Paperline repository tooling (scaffold).

mod public_fns;

fn main() {}
```

Create `xtask/src/public_fns.rs` (stub above `#[cfg(test)]`; tests final):

```rust
// SPDX-License-Identifier: AGPL-3.0-or-later
//! Lists a crate's public functions by walking its module tree from `lib.rs`.

use std::collections::BTreeSet;
use std::path::Path;

/// Every public function path of the crate `crate_ident` whose library root is `lib_rs`.
pub fn public_fns(crate_ident: &str, lib_rs: &Path) -> Result<BTreeSet<String>, String> {
    let _ = (crate_ident, lib_rs);
    todo!("Task 5 step 3")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn write(dir: &Path, rel: &str, body: &str) {
        let path = dir.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }

    fn set(items: &[&str]) -> BTreeSet<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn collects_pub_fns_and_inherent_methods_across_module_files() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        write(
            &src,
            "lib.rs",
            "pub mod a;\nmod b;\npub fn top() {}\nfn private() {}\npub(crate) fn internal() {}\n",
        );
        write(
            &src,
            "a.rs",
            "pub mod deep;\npub struct T;\nimpl T { pub fn m(&self) {} fn n(&self) {} }\nimpl Default for T { fn default() -> Self { T } }\n",
        );
        write(
            &src,
            "a/deep.rs",
            "pub const fn c() -> u8 { 1 }\npub async fn later() {}\n",
        );
        write(
            &src,
            "b/mod.rs",
            "pub fn in_private_module() {}\nmod inline { pub fn x() {} }\n",
        );
        let found = public_fns("pl_x", &src.join("lib.rs")).unwrap();
        assert_eq!(
            found,
            set(&[
                "pl_x::a::T::m",
                "pl_x::a::deep::c",
                "pl_x::a::deep::later",
                "pl_x::b::in_private_module",
                "pl_x::b::inline::x",
                "pl_x::top",
            ])
        );
    }

    #[test]
    fn skips_cfg_test_items_and_trait_items() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        write(
            &src,
            "lib.rs",
            "pub trait Tr { fn t(&self); }\n#[cfg(test)]\nmod tests { pub fn helper() {} }\n#[cfg(test)]\npub fn only_in_tests() {}\npub fn kept() {}\n",
        );
        assert_eq!(
            public_fns("pl_x", &src.join("lib.rs")).unwrap(),
            set(&["pl_x::kept"])
        );
    }

    #[test]
    fn resolves_impl_paths_relative_to_the_module() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        write(&src, "lib.rs", "pub mod m;\npub struct Root;\n");
        write(
            &src,
            "m.rs",
            "pub mod qobject { pub struct Q; }\nimpl qobject::Q { pub fn a(&self) {} }\nimpl super::Root { pub fn b(&self) {} }\nimpl crate::Root { pub fn c(&self) {} }\npub struct G<T>(T);\nimpl<T> G<T> { pub fn d(&self) {} }\n",
        );
        assert_eq!(
            public_fns("pl_x", &src.join("lib.rs")).unwrap(),
            set(&[
                "pl_x::Root::b",
                "pl_x::Root::c",
                "pl_x::m::G::d",
                "pl_x::m::qobject::Q::a"
            ])
        );
    }

    #[test]
    fn path_attribute_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        write(&src, "lib.rs", "#[path = \"elsewhere.rs\"]\nmod odd;\n");
        let err = public_fns("pl_x", &src.join("lib.rs")).unwrap_err();
        assert!(
            err.ends_with("#[path] on `mod odd` is not supported"),
            "{err}"
        );
    }

    #[test]
    fn missing_module_file_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        write(&src, "lib.rs", "mod gone;\n");
        let err = public_fns("pl_x", &src.join("lib.rs")).unwrap_err();
        assert!(err.ends_with("no file for `mod gone`"), "{err}");
    }
}
```

- [ ] **Step 2: Run the tests to see them fail**

Run: `export CARGO_TARGET_DIR="$HOME/.cache/paperline/target" && cargo test -p xtask 2>&1 | grep 'test result'`

Expected: `test result: FAILED. 0 passed; 5 failed`

- [ ] **Step 3: Implement `public_fns`**

In `xtask/src/public_fns.rs`, replace everything above `#[cfg(test)]` with:

```rust
// SPDX-License-Identifier: AGPL-3.0-or-later
//! Lists a crate's public functions by walking its module tree from `lib.rs`.
//!
//! Matched: free `fn` items and inherent-impl methods whose visibility is exactly `pub`, in any
//! module, at their defining path (`crate::module::fn`, `crate::module::Type::method`). Not
//! matched: `pub(crate)`/`pub(super)`/`pub(in ..)`, trait items and trait-impl methods, items
//! under `#[cfg(test)]`, and functions produced by macros. `#[path]` on a module is an error.

use std::collections::BTreeSet;
use std::path::Path;
use syn::{Attribute, ImplItem, Item, Type, Visibility};

/// Every public function path of the crate `crate_ident` whose library root is `lib_rs`.
pub fn public_fns(crate_ident: &str, lib_rs: &Path) -> Result<BTreeSet<String>, String> {
    let dir = lib_rs
        .parent()
        .ok_or_else(|| format!("{} has no parent directory", lib_rs.display()))?;
    let mut found = BTreeSet::new();
    scan_file(lib_rs, &[crate_ident.to_owned()], dir, &mut found)?;
    Ok(found)
}

fn scan_file(
    file: &Path,
    module: &[String],
    child_dir: &Path,
    found: &mut BTreeSet<String>,
) -> Result<(), String> {
    let source =
        std::fs::read_to_string(file).map_err(|e| format!("reading {}: {e}", file.display()))?;
    let ast = syn::parse_file(&source).map_err(|e| format!("parsing {}: {e}", file.display()))?;
    scan_items(&ast.items, module, child_dir, file, found)
}

fn scan_items(
    items: &[Item],
    module: &[String],
    child_dir: &Path,
    file: &Path,
    found: &mut BTreeSet<String>,
) -> Result<(), String> {
    for item in items {
        match item {
            Item::Fn(f) if is_pub(&f.vis) && !is_cfg_test(&f.attrs) => {
                found.insert(join(module, &[f.sig.ident.to_string()]));
            }
            Item::Impl(imp) if imp.trait_.is_none() && !is_cfg_test(&imp.attrs) => {
                let self_path = self_type_path(&imp.self_ty, module, file)?;
                for impl_item in &imp.items {
                    if let ImplItem::Fn(method) = impl_item
                        && is_pub(&method.vis)
                        && !is_cfg_test(&method.attrs)
                    {
                        found.insert(join(&self_path, &[method.sig.ident.to_string()]));
                    }
                }
            }
            Item::Mod(m) if !is_cfg_test(&m.attrs) => {
                if m.attrs.iter().any(|a| a.path().is_ident("path")) {
                    return Err(format!(
                        "{}: #[path] on `mod {}` is not supported",
                        file.display(),
                        m.ident
                    ));
                }
                let name = m.ident.to_string();
                let child_module = join_vec(module, &name);
                let grandchild_dir = child_dir.join(&name);
                match &m.content {
                    Some((_, inline_items)) => {
                        scan_items(inline_items, &child_module, &grandchild_dir, file, found)?;
                    }
                    None => {
                        let flat = child_dir.join(format!("{name}.rs"));
                        let nested = grandchild_dir.join("mod.rs");
                        let module_file = if flat.is_file() {
                            flat
                        } else if nested.is_file() {
                            nested
                        } else {
                            return Err(format!("{}: no file for `mod {name}`", file.display()));
                        };
                        scan_file(&module_file, &child_module, &grandchild_dir, found)?;
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn is_pub(vis: &Visibility) -> bool {
    matches!(vis, Visibility::Public(_))
}

fn is_cfg_test(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|a| {
        a.path().is_ident("cfg") && a.parse_args::<syn::Ident>().is_ok_and(|i| i == "test")
    })
}

/// The impl's self type as a path from the crate root, generics dropped.
fn self_type_path(ty: &Type, module: &[String], file: &Path) -> Result<Vec<String>, String> {
    let Type::Path(type_path) = ty else {
        return Err(format!(
            "{}: inherent impl on a non-path type",
            file.display()
        ));
    };
    let mut path: Vec<String> = module.to_vec();
    for (i, segment) in type_path.path.segments.iter().enumerate() {
        let ident = segment.ident.to_string();
        match ident.as_str() {
            "crate" if i == 0 => path.truncate(1),
            "self" if i == 0 => {}
            "super" => {
                if path.len() <= 1 {
                    return Err(format!("{}: `super` above the crate root", file.display()));
                }
                path.pop();
            }
            _ => path.push(ident),
        }
    }
    Ok(path)
}

fn join(prefix: &[String], rest: &[String]) -> String {
    prefix
        .iter()
        .chain(rest)
        .cloned()
        .collect::<Vec<_>>()
        .join("::")
}

fn join_vec(prefix: &[String], name: &str) -> Vec<String> {
    let mut v = prefix.to_vec();
    v.push(name.to_owned());
    v
}

```

- [ ] **Step 4: Run the tests to see them pass**

Run: `export CARGO_TARGET_DIR="$HOME/.cache/paperline/target" && cargo test -p xtask 2>&1 | grep 'test result'`

Expected: `test result: ok. 5 passed; 0 failed` (dead-code warnings from the scaffold `main` are expected until Step 13).

- [ ] **Step 5: Add `bench_cases` with failing tests**

Replace `xtask/src/main.rs` with:

```rust
// SPDX-License-Identifier: AGPL-3.0-or-later
//! `cargo xtask`: Paperline repository tooling (scaffold).

mod bench_cases;
mod public_fns;

fn main() {}
```

Create `xtask/src/bench_cases.rs`:

```rust
// SPDX-License-Identifier: AGPL-3.0-or-later
//! Reads the function paths named by `pl_bench::benches!` invocations in a `benches/cases.rs`.

/// Bench paths in `source`, whitespace removed (`pl_x::f`, `pl_x::g::<u8>`), in file order.
pub fn bench_paths(source: &str) -> Result<Vec<String>, String> {
    let _ = source;
    todo!("Task 5 step 7")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_paths_inside_a_macro_rules_wrapper() {
        let src = r#"
            macro_rules! cases {
                ($harness:ident) => {
                    pl_bench::benches! { $harness;
                        a => pl_x::m::a { setup: (), run: |u: ()| pl_x::m::a() }
                        b => pl_x::m::T::b { setup: 1u8, run: |v: u8| pl_x::m::T::b(v) }
                    }
                };
            }
        "#;
        assert_eq!(
            bench_paths(src).unwrap(),
            vec!["pl_x::m::a", "pl_x::m::T::b"]
        );
    }

    #[test]
    fn keeps_turbofish_instantiations() {
        let src = "pl_bench::benches! { divan; g => pl_x::g::<u8> { setup: (), run: |u: ()| pl_x::g::<u8>() } }";
        assert_eq!(bench_paths(src).unwrap(), vec!["pl_x::g::<u8>"]);
    }

    #[test]
    fn file_without_benches_yields_nothing() {
        assert!(bench_paths("fn main() {}").unwrap().is_empty());
    }

    #[test]
    fn malformed_case_is_an_error() {
        let src = "pl_bench::benches! { divan; a pl_x::a { } }";
        assert!(
            bench_paths(src)
                .unwrap_err()
                .starts_with("parsing benches! invocation:")
        );
    }
}
```

- [ ] **Step 6: Run the tests to see the new ones fail**

Run: `export CARGO_TARGET_DIR="$HOME/.cache/paperline/target" && cargo test -p xtask 2>&1 | grep 'test result'`

Expected: `test result: FAILED. 5 passed; 4 failed`

- [ ] **Step 7: Implement `bench_cases`**

In `xtask/src/bench_cases.rs`, replace everything above `#[cfg(test)]` with:

```rust
// SPDX-License-Identifier: AGPL-3.0-or-later
//! Reads the function paths named by `pl_bench::benches!` invocations in a `benches/cases.rs`.

use proc_macro2::{TokenStream, TokenTree};
use quote::ToTokens;
use syn::parse::{Parse, ParseStream};
use syn::{Ident, Token};

/// Bench paths in `source`, whitespace removed (`pl_x::f`, `pl_x::g::<u8>`), in file order.
pub fn bench_paths(source: &str) -> Result<Vec<String>, String> {
    let file = syn::parse_file(source).map_err(|e| format!("parsing cases.rs: {e}"))?;
    let mut paths = Vec::new();
    for item in &file.items {
        collect(item.to_token_stream(), &mut paths)?;
    }
    Ok(paths)
}

fn collect(tokens: TokenStream, paths: &mut Vec<String>) -> Result<(), String> {
    let tokens: Vec<TokenTree> = tokens.into_iter().collect();
    let mut i = 0;
    while i < tokens.len() {
        if let TokenTree::Ident(ident) = &tokens[i]
            && ident == "benches"
            && let Some(TokenTree::Punct(bang)) = tokens.get(i + 1)
            && bang.as_char() == '!'
            && let Some(TokenTree::Group(body)) = tokens.get(i + 2)
        {
            let cases: Cases = syn::parse2(body.stream())
                .map_err(|e| format!("parsing benches! invocation: {e}"))?;
            paths.extend(cases.0);
            i += 3;
            continue;
        }
        if let TokenTree::Group(group) = &tokens[i] {
            collect(group.stream(), paths)?;
        }
        i += 1;
    }
    Ok(())
}

/// `[$]harness; (id => path { .. })*`
struct Cases(Vec<String>);

impl Parse for Cases {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        if input.peek(Token![$]) {
            input.parse::<Token![$]>()?;
        }
        input.parse::<Ident>()?;
        input.parse::<Token![;]>()?;
        let mut paths = Vec::new();
        while !input.is_empty() {
            input.parse::<Ident>()?;
            input.parse::<Token![=>]>()?;
            let path: syn::Path = input.parse()?;
            let body;
            syn::braced!(body in input);
            body.parse::<TokenStream>()?;
            paths.push(
                path.to_token_stream()
                    .to_string()
                    .chars()
                    .filter(|c| !c.is_whitespace())
                    .collect(),
            );
        }
        Ok(Cases(paths))
    }
}

```

- [ ] **Step 8: Run the tests to see them pass**

Run: `export CARGO_TARGET_DIR="$HOME/.cache/paperline/target" && cargo test -p xtask 2>&1 | grep 'test result'`

Expected: `test result: ok. 9 passed; 0 failed`

- [ ] **Step 9: Add `exemptions` and `workspace` with failing tests**

Replace `xtask/src/main.rs` with:

```rust
// SPDX-License-Identifier: AGPL-3.0-or-later
//! `cargo xtask`: Paperline repository tooling (scaffold).

mod bench_cases;
mod exemptions;
mod public_fns;
mod workspace;

fn main() {}
```

Create `xtask/src/exemptions.rs`:

```rust
// SPDX-License-Identifier: AGPL-3.0-or-later
//! `bench-exempt.toml`: public functions excused from benchmarking, each with a reason.

use std::collections::BTreeSet;
use std::path::Path;

/// Parses the exemption file. Every entry needs a non-blank reason; paths must be unique.
pub fn parse(source: &str) -> Result<BTreeSet<String>, String> {
    let _ = source;
    todo!("Task 5 step 11")
}

/// Reads and parses the exemption file at `path`.
pub fn load(path: &Path) -> Result<BTreeSet<String>, String> {
    let _ = path;
    todo!("Task 5 step 11")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_file_exempts_nothing() {
        assert!(parse("# no exemptions\n").unwrap().is_empty());
    }

    #[test]
    fn entries_with_reasons_are_accepted() {
        let src = "[[exempt]]\npath = \"pl_x::a\"\nreason = \"trivial getter\"\n";
        assert_eq!(parse(src).unwrap(), BTreeSet::from(["pl_x::a".to_owned()]));
    }

    #[test]
    fn blank_reason_is_rejected() {
        let src = "[[exempt]]\npath = \"pl_x::a\"\nreason = \"  \"\n";
        assert_eq!(
            parse(src).unwrap_err(),
            "bench-exempt.toml: `pl_x::a` has no reason"
        );
    }

    #[test]
    fn duplicate_path_is_rejected() {
        let src = "[[exempt]]\npath = \"pl_x::a\"\nreason = \"r\"\n[[exempt]]\npath = \"pl_x::a\"\nreason = \"r\"\n";
        assert_eq!(
            parse(src).unwrap_err(),
            "bench-exempt.toml: `pl_x::a` is listed twice"
        );
    }

    #[test]
    fn unknown_field_is_rejected() {
        let src = "[[exempt]]\npath = \"pl_x::a\"\nreason = \"r\"\nuntil = \"later\"\n";
        assert!(parse(src).unwrap_err().contains("unknown field"));
    }
}
```

Create `xtask/src/workspace.rs`:

```rust
// SPDX-License-Identifier: AGPL-3.0-or-later
//! Finds the workspace's library crates through `cargo metadata`.

use std::path::{Path, PathBuf};

/// One library target of a workspace member.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibCrate {
    /// The crate's Rust identifier, e.g. `pl_render`.
    pub ident: String,
    /// The library root, e.g. `crates/pl-render/src/lib.rs`.
    pub src_root: PathBuf,
    /// The directory holding the member's `Cargo.toml`.
    pub manifest_dir: PathBuf,
}

/// Parses `cargo metadata --no-deps --format-version 1` output into library crates, sorted by ident.
pub fn lib_crates(metadata_json: &str) -> Result<Vec<LibCrate>, String> {
    let _ = metadata_json;
    todo!("Task 5 step 11")
}

/// Runs `cargo metadata` for the workspace at `root` and returns its JSON.
pub fn cargo_metadata(root: &Path) -> Result<String, String> {
    let _ = root;
    todo!("Task 5 step 11")
}

#[cfg(test)]
mod tests {
    use super::*;

    const METADATA: &str = r#"{
      "packages": [
        {"manifest_path": "/w/crates/pl-render/Cargo.toml",
         "targets": [
           {"name": "pl_render", "kind": ["lib"], "src_path": "/w/crates/pl-render/src/lib.rs"},
           {"name": "divan", "kind": ["bench"], "src_path": "/w/crates/pl-render/benches/divan.rs"}
         ]},
        {"manifest_path": "/w/crates/pl_bridge/Cargo.toml",
         "targets": [
           {"name": "pl_bridge", "kind": ["staticlib"], "src_path": "/w/crates/pl_bridge/src/lib.rs"},
           {"name": "build-script-build", "kind": ["custom-build"], "src_path": "/w/crates/pl_bridge/build.rs"}
         ]},
        {"manifest_path": "/w/xtask/Cargo.toml",
         "targets": [{"name": "xtask", "kind": ["bin"], "src_path": "/w/xtask/src/main.rs"}]}
      ]
    }"#;

    #[test]
    fn keeps_only_library_targets_sorted_by_ident() {
        let crates = lib_crates(METADATA).unwrap();
        assert_eq!(
            crates,
            vec![
                LibCrate {
                    ident: "pl_bridge".into(),
                    src_root: "/w/crates/pl_bridge/src/lib.rs".into(),
                    manifest_dir: "/w/crates/pl_bridge".into(),
                },
                LibCrate {
                    ident: "pl_render".into(),
                    src_root: "/w/crates/pl-render/src/lib.rs".into(),
                    manifest_dir: "/w/crates/pl-render".into(),
                },
            ]
        );
    }

    #[test]
    fn rejects_malformed_metadata() {
        assert!(
            lib_crates("{")
                .unwrap_err()
                .starts_with("cargo metadata output:")
        );
    }
}
```

- [ ] **Step 10: Run the tests to see the new ones fail**

Run: `export CARGO_TARGET_DIR="$HOME/.cache/paperline/target" && cargo test -p xtask 2>&1 | grep 'test result'`

Expected: `test result: FAILED. 9 passed; 7 failed`

- [ ] **Step 11: Implement `exemptions` and `workspace`**

In `xtask/src/exemptions.rs`, replace everything above `#[cfg(test)]` with:

```rust
// SPDX-License-Identifier: AGPL-3.0-or-later
//! `bench-exempt.toml`: public functions excused from benchmarking, each with a reason.

use serde::Deserialize;
use std::collections::BTreeSet;
use std::path::Path;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExemptFile {
    #[serde(default)]
    exempt: Vec<Entry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    path: String,
    reason: String,
}

/// Parses the exemption file. Every entry needs a non-blank reason; paths must be unique.
pub fn parse(source: &str) -> Result<BTreeSet<String>, String> {
    let file: ExemptFile = toml::from_str(source).map_err(|e| format!("bench-exempt.toml: {e}"))?;
    let mut paths = BTreeSet::new();
    for entry in file.exempt {
        if entry.reason.trim().is_empty() {
            return Err(format!("bench-exempt.toml: `{}` has no reason", entry.path));
        }
        if !paths.insert(entry.path.clone()) {
            return Err(format!(
                "bench-exempt.toml: `{}` is listed twice",
                entry.path
            ));
        }
    }
    Ok(paths)
}

/// Reads and parses the exemption file at `path`.
pub fn load(path: &Path) -> Result<BTreeSet<String>, String> {
    let source =
        std::fs::read_to_string(path).map_err(|e| format!("reading {}: {e}", path.display()))?;
    parse(&source)
}

```

In `xtask/src/workspace.rs`, replace everything above `#[cfg(test)]` with:

```rust
// SPDX-License-Identifier: AGPL-3.0-or-later
//! Finds the workspace's library crates through `cargo metadata`.

use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Cargo target kinds that make a crate a library crate.
const LIB_KINDS: [&str; 5] = ["lib", "rlib", "dylib", "staticlib", "cdylib"];

/// One library target of a workspace member.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibCrate {
    /// The crate's Rust identifier, e.g. `pl_render`.
    pub ident: String,
    /// The library root, e.g. `crates/pl-render/src/lib.rs`.
    pub src_root: PathBuf,
    /// The directory holding the member's `Cargo.toml`.
    pub manifest_dir: PathBuf,
}

#[derive(Deserialize)]
struct Metadata {
    packages: Vec<Package>,
}

#[derive(Deserialize)]
struct Package {
    manifest_path: PathBuf,
    targets: Vec<Target>,
}

#[derive(Deserialize)]
struct Target {
    name: String,
    kind: Vec<String>,
    src_path: PathBuf,
}

/// Parses `cargo metadata --no-deps --format-version 1` output into library crates, sorted by ident.
pub fn lib_crates(metadata_json: &str) -> Result<Vec<LibCrate>, String> {
    let metadata: Metadata =
        serde_json::from_str(metadata_json).map_err(|e| format!("cargo metadata output: {e}"))?;
    let mut crates = Vec::new();
    for package in metadata.packages {
        let manifest_dir = package
            .manifest_path
            .parent()
            .ok_or_else(|| format!("{} has no parent", package.manifest_path.display()))?
            .to_path_buf();
        for target in package.targets {
            if target.kind.iter().any(|k| LIB_KINDS.contains(&k.as_str())) {
                crates.push(LibCrate {
                    ident: target.name.replace('-', "_"),
                    src_root: target.src_path,
                    manifest_dir: manifest_dir.clone(),
                });
            }
        }
    }
    crates.sort_by(|a, b| a.ident.cmp(&b.ident));
    Ok(crates)
}

/// Runs `cargo metadata` for the workspace at `root` and returns its JSON.
pub fn cargo_metadata(root: &Path) -> Result<String, String> {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned());
    let output = Command::new(cargo)
        .args([
            "metadata",
            "--no-deps",
            "--format-version",
            "1",
            "--manifest-path",
        ])
        .arg(root.join("Cargo.toml"))
        .output()
        .map_err(|e| format!("running cargo metadata: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "cargo metadata failed: {}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    String::from_utf8(output.stdout).map_err(|e| format!("cargo metadata output: {e}"))
}

```

- [ ] **Step 12: Run the tests to see them pass**

Run: `export CARGO_TARGET_DIR="$HOME/.cache/paperline/target" && cargo test -p xtask 2>&1 | grep 'test result'`

Expected: `test result: ok. 16 passed; 0 failed`

- [ ] **Step 13: Add `coverage` with its tests and wire the command**

Create `xtask/src/coverage.rs`:

```rust
// SPDX-License-Identifier: AGPL-3.0-or-later
//! Compares public functions with benchmark cases and exemptions.

use crate::{bench_cases, exemptions, public_fns, workspace};
use std::collections::BTreeSet;
use std::fmt;
use std::path::Path;

/// The outcome of a coverage check.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// Number of public functions found.
    pub public: usize,
    /// Public functions with neither a bench case nor an exemption.
    pub missing: Vec<String>,
    /// Bench paths that name no public function at its defining path.
    pub unknown_benches: Vec<String>,
    /// Exemptions for functions that do not exist.
    pub stale_exemptions: Vec<String>,
}

impl Report {
    /// True when nothing is missing, unknown or stale.
    pub fn is_clean(&self) -> bool {
        self.missing.is_empty()
            && self.unknown_benches.is_empty()
            && self.stale_exemptions.is_empty()
    }
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for path in &self.missing {
            writeln!(f, "MISSING benchmark: {path}")?;
        }
        for path in &self.unknown_benches {
            writeln!(
                f,
                "UNKNOWN bench path (not a public fn at its defining path): {path}"
            )?;
        }
        for path in &self.stale_exemptions {
            writeln!(f, "STALE exemption (no such public fn): {path}")?;
        }
        let verdict = if self.is_clean() { "ok" } else { "FAILED" };
        writeln!(
            f,
            "bench-coverage {verdict}: {} public functions checked",
            self.public
        )
    }
}

/// A bench path covers `function` when it equals it or names one instantiation (`function::<..>`).
fn covers(bench: &str, function: &str) -> bool {
    bench == function
        || bench
            .strip_prefix(function)
            .is_some_and(|rest| rest.starts_with("::<"))
}

/// Pure comparison used by [`run`].
pub fn compare(
    public: &BTreeSet<String>,
    benches: &BTreeSet<String>,
    exempt: &BTreeSet<String>,
) -> Report {
    Report {
        public: public.len(),
        missing: public
            .iter()
            .filter(|f| !exempt.contains(*f) && !benches.iter().any(|b| covers(b, f)))
            .cloned()
            .collect(),
        unknown_benches: benches
            .iter()
            .filter(|b| !public.iter().any(|f| covers(b, f)))
            .cloned()
            .collect(),
        stale_exemptions: exempt.difference(public).cloned().collect(),
    }
}

/// Checks every library crate of the workspace at `root`.
pub fn run(root: &Path) -> Result<Report, String> {
    let crates = workspace::lib_crates(&workspace::cargo_metadata(root)?)?;
    let mut public = BTreeSet::new();
    let mut benches = BTreeSet::new();
    for krate in &crates {
        public.extend(public_fns::public_fns(&krate.ident, &krate.src_root)?);
        let cases = krate.manifest_dir.join("benches").join("cases.rs");
        if cases.is_file() {
            let source = std::fs::read_to_string(&cases)
                .map_err(|e| format!("reading {}: {e}", cases.display()))?;
            benches.extend(bench_cases::bench_paths(&source)?);
        }
    }
    let exempt = exemptions::load(&root.join("bench-exempt.toml"))?;
    Ok(compare(&public, &benches, &exempt))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(items: &[&str]) -> BTreeSet<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn every_function_benched_is_clean() {
        let report = compare(
            &set(&["pl_x::a", "pl_x::T::b"]),
            &set(&["pl_x::a", "pl_x::T::b"]),
            &set(&[]),
        );
        assert!(report.is_clean());
        assert_eq!(report.public, 2);
    }

    #[test]
    fn unbenched_function_is_missing() {
        let report = compare(&set(&["pl_x::a", "pl_x::b"]), &set(&["pl_x::a"]), &set(&[]));
        assert_eq!(report.missing, vec!["pl_x::b"]);
        assert!(!report.is_clean());
    }

    #[test]
    fn exemption_covers_a_function() {
        let report = compare(&set(&["pl_x::a"]), &set(&[]), &set(&["pl_x::a"]));
        assert!(report.is_clean());
    }

    #[test]
    fn instantiation_covers_a_generic_function_but_a_prefix_does_not() {
        let report = compare(
            &set(&["pl_x::g", "pl_x::gg"]),
            &set(&["pl_x::g::<u8>"]),
            &set(&[]),
        );
        assert_eq!(report.missing, vec!["pl_x::gg"]);
        assert!(report.unknown_benches.is_empty());
    }

    #[test]
    fn bench_for_a_non_public_path_is_unknown() {
        let report = compare(
            &set(&["pl_x::m::a"]),
            &set(&["pl_x::m::a", "pl_x::a"]),
            &set(&[]),
        );
        assert_eq!(report.unknown_benches, vec!["pl_x::a"]);
    }

    #[test]
    fn exemption_for_a_missing_function_is_stale() {
        let report = compare(&set(&[]), &set(&[]), &set(&["pl_x::gone"]));
        assert_eq!(report.stale_exemptions, vec!["pl_x::gone"]);
    }

    #[test]
    fn report_lists_findings_then_a_verdict() {
        let report = compare(&set(&["pl_x::a"]), &set(&[]), &set(&[]));
        assert_eq!(
            report.to_string(),
            "MISSING benchmark: pl_x::a\nbench-coverage FAILED: 1 public functions checked\n"
        );
    }
}
```

Replace `xtask/src/main.rs` with:

```rust
// SPDX-License-Identifier: AGPL-3.0-or-later
//! `cargo xtask`: Paperline repository tooling.
//!
//! `cargo xtask bench-coverage` fails when a `pub fn` in a workspace library crate has no
//! benchmark case and no exemption (spec §16.2).

mod bench_cases;
mod coverage;
mod exemptions;
mod public_fns;
mod workspace;

use std::path::Path;
use std::process::ExitCode;

fn main() -> ExitCode {
    let command = std::env::args().nth(1);
    match command.as_deref() {
        Some("bench-coverage") => {
            let root = Path::new(env!("CARGO_MANIFEST_DIR"))
                .parent()
                .expect("xtask lives one level below the workspace root");
            match coverage::run(root) {
                Ok(report) => {
                    print!("{report}");
                    if report.is_clean() {
                        ExitCode::SUCCESS
                    } else {
                        ExitCode::FAILURE
                    }
                }
                Err(error) => {
                    eprintln!("bench-coverage: {error}");
                    ExitCode::from(2)
                }
            }
        }
        _ => {
            eprintln!("usage: cargo xtask bench-coverage");
            ExitCode::from(2)
        }
    }
}
```

Create `bench-exempt.toml`:

```toml
# SPDX-License-Identifier: AGPL-3.0-or-later
# Public functions excused from benchmarking (spec §16.2). Every entry needs a reason:
#
# [[exempt]]
# path = "pl_crate::module::function"
# reason = "why a benchmark would measure nothing useful"
```

Run: `export CARGO_TARGET_DIR="$HOME/.cache/paperline/target" && cargo test -p xtask 2>&1 | grep 'test result'`

Expected: `test result: ok. 23 passed; 0 failed`

- [ ] **Step 14: Run the gate on the workspace, then prove it fails on an unbenched function**

Run: `export CARGO_TARGET_DIR="$HOME/.cache/paperline/target" && cargo xtask bench-coverage; echo "exit=$?"`

Expected: `bench-coverage ok: 2 public functions checked` and `exit=0`.

Run: `export CARGO_TARGET_DIR="$HOME/.cache/paperline/target" && printf '\n/// Probe: deliberately unbenched.\npub fn unbenched_probe() -> u8 {\n    7\n}\n' >> crates/pl-render/src/mesh.rs && { cargo xtask bench-coverage; echo "exit=$?"; }; git checkout -- crates/pl-render/src/mesh.rs`

Expected: `MISSING benchmark: pl_render::mesh::unbenched_probe`, `bench-coverage FAILED: 3 public functions checked`, `exit=1`; afterwards `git status --short crates/pl-render` prints nothing.

- [ ] **Step 15: Format and lint**

Run: `export CARGO_TARGET_DIR="$HOME/.cache/paperline/target" && cargo fmt --all --check && cargo clippy --workspace --all-targets --locked -- -D warnings && echo lint-ok`

Expected: `lint-ok`

- [ ] **Step 16: Commit**

```bash
git add Cargo.toml Cargo.lock .cargo/config.toml bench-exempt.toml xtask && git commit -m "build(xtask): bench-coverage gate" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 6: `pl_bridge` crate with the `AppInfo` QObject

**Files:**
- Create: `crates/pl_bridge/Cargo.toml`, `crates/pl_bridge/build.rs`, `crates/pl_bridge/src/lib.rs`, `crates/pl_bridge/src/app_info.rs`
- Modify: `Cargo.toml`, `Cargo.lock`

**Interfaces:**
- Consumes: Qt 6.12 through `qmake` (found by cxx-qt-build).
- Produces: staticlib package `pl_bridge`; QML module `Paperline.Bridge` 1.0 (built by cxx-qt-build); QML singleton `AppInfo` (C++ class `paperline::bridge::AppInfo`, header `pl_bridge/src/app_info.cxxqt.h`) with read-only constant property `version: string` equal to the workspace version `0.0.0`. Rust: `pub mod pl_bridge::app_info::qobject` (the bridge) and `pub struct pl_bridge::app_info::AppInfoRust` (no public functions).

- [ ] **Step 1: Create the crate with a failing test**

Replace `Cargo.toml` with:

```toml
# SPDX-License-Identifier: AGPL-3.0-or-later
[workspace]
resolver = "3"
members = ["crates/pl-render", "crates/pl-bench", "xtask", "crates/pl_bridge"]

[workspace.package]
version = "0.0.0"
edition = "2024"
rust-version = "1.100.1"
license = "AGPL-3.0-or-later"
repository = "https://github.com/DanielTylerReece/Paperline"
publish = false

[workspace.dependencies]
pl-bench = { path = "crates/pl-bench" }
cxx = "=1.0.205"
cxx-qt = "=0.10.0"
cxx-qt-lib = "=0.10.0"
cxx-qt-build = "=0.10.0"
divan = "=0.1.21"
gungraun = "=0.20.1"
proc-macro2 = "1.0.107"
quote = "1.0.47"
serde = { version = "1.0.229", features = ["derive"] }
serde_json = "1.0.154"
syn = { version = "3.0.10", features = ["full"] }
tempfile = "3.27.0"
toml = "1.2.3"

[workspace.lints.rust]
unsafe_op_in_unsafe_fn = "deny"
missing_docs = "warn"

[workspace.lints.clippy]
all = { level = "warn", priority = -1 }

[profile.bench]
# gungraun needs symbols and line tables: never strip this profile (spec §16.4).
debug = "line-tables-only"
codegen-units = 1
```

Create `crates/pl_bridge/Cargo.toml`:

```toml
# SPDX-License-Identifier: AGPL-3.0-or-later
# The package name has no hyphen on purpose: cxx-qt 0.10 exports headers under CARGO_PKG_NAME,
# while cxx-qt-cmake looks them up under the Corrosion target name (`pl_bridge`).
[package]
name = "pl_bridge"
description = "cxx-qt bridge between the Paperline core and the Qt Quick UI"
version.workspace = true
edition.workspace = true
rust-version.workspace = true
license.workspace = true
repository.workspace = true
publish.workspace = true

[lib]
crate-type = ["staticlib"]
bench = false

[dependencies]
cxx.workspace = true
cxx-qt.workspace = true
cxx-qt-lib.workspace = true

[build-dependencies]
cxx-qt-build.workspace = true

[lints]
workspace = true
```

Create `crates/pl_bridge/build.rs`:

```rust
// SPDX-License-Identifier: AGPL-3.0-or-later
//! Build script: generates the cxx-qt C++ and registers the `Paperline.Bridge` QML module.
use cxx_qt_build::{CxxQtBuilder, QmlModule};

fn main() {
    CxxQtBuilder::new_qml_module(QmlModule::new("Paperline.Bridge"))
        .qt_module("Qml")
        .files(["src/app_info.rs"])
        .build();
}
```

Create `crates/pl_bridge/src/lib.rs`:

```rust
// SPDX-License-Identifier: AGPL-3.0-or-later
//! The only crate that crosses Rust <-> C++. QObjects are registered in the
//! `Paperline.Bridge` QML module.
pub mod app_info;
```

Create `crates/pl_bridge/src/app_info.rs` (the `Default` impl is wrong on purpose):

```rust
// SPDX-License-Identifier: AGPL-3.0-or-later
//! `AppInfo`: a QML singleton exposing build facts from Rust.
use cxx_qt_lib::QString;

/// The bridge definition for `AppInfo`.
#[cxx_qt::bridge]
pub mod qobject {
    unsafe extern "C++" {
        include!("cxx-qt-lib/qstring.h");
        /// Qt's string type.
        type QString = cxx_qt_lib::QString;
    }

    extern "RustQt" {
        /// Read-only application facts.
        #[qobject]
        #[namespace = "paperline::bridge"]
        #[qml_element]
        #[qml_singleton]
        #[qproperty(QString, version, READ, CONSTANT)]
        type AppInfo = super::AppInfoRust;
    }
}

/// Rust state behind the `AppInfo` QObject.
pub struct AppInfoRust {
    version: QString,
}

impl Default for AppInfoRust {
    fn default() -> Self {
        Self {
            version: QString::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_is_the_crate_version() {
        assert_eq!(
            AppInfoRust::default().version.to_string(),
            env!("CARGO_PKG_VERSION")
        );
    }
}
```

- [ ] **Step 2: Run the test to see it fail**

Run: `export CARGO_TARGET_DIR="$HOME/.cache/paperline/target" && cargo test -p pl_bridge 2>&1 | grep -E 'left|right|test result'`

Expected: `left: ""`, `right: "0.0.0"`, `test result: FAILED. 0 passed; 1 failed`. (The first build compiles cxx-qt and its C++; about a minute.)

- [ ] **Step 3: Implement**

In `crates/pl_bridge/src/app_info.rs`, replace the `impl Default for AppInfoRust` block with:

```rust
impl Default for AppInfoRust {
    fn default() -> Self {
        Self {
            version: QString::from(env!("CARGO_PKG_VERSION")),
        }
    }
}
```

- [ ] **Step 4: Run the test, the coverage gate and the linters**

Run: `export CARGO_TARGET_DIR="$HOME/.cache/paperline/target" && cargo test -p pl_bridge 2>&1 | grep 'test result' | head -n 1 && cargo xtask bench-coverage && cargo fmt --all --check && cargo clippy --workspace --all-targets --locked -- -D warnings && echo lint-ok`

Expected: `test result: ok. 1 passed; 0 failed`, `bench-coverage ok: 2 public functions checked` (the bridge has no `pub fn`), `lint-ok`.

- [ ] **Step 5: Commit**

```bash
git add Cargo.toml Cargo.lock crates/pl_bridge && git commit -m "feat(pl_bridge): cxx-qt bridge with AppInfo singleton" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 7: Qt Quick app shell built with CMake, Corrosion and cxx-qt

**Files:**
- Create: `CMakeLists.txt`, `app/CMakeLists.txt`, `app/src/main.cpp`, `app/qml/Main.qml`, `app/qml/Theme.qml`, `tests/CMakeLists.txt`, `tests/qml/tst_qml.cpp`, `tests/qml/tst_main.qml`, `.clang-format`

**Interfaces:**
- Consumes: package `pl_bridge`, QML module `Paperline.Bridge`, `AppInfo.version` (Task 6).
- Produces:
  - CMake targets: `pl_bridge` (Corrosion import), `paperline_bridge_qml` (cxx-qt plugin-init object), `paperline_ui` (static library backing QML module `Paperline` 1.0), `paperline_uiplugin`, executable `paperline`; variable `QT_QML_OUTPUT_DIRECTORY = ${CMAKE_BINARY_DIR}/qml`.
  - QML singleton `Theme` (module `Paperline`): `property bool dark` (follows `Application.styleHints.colorScheme`; tests may assign it) and read-only colours `bg surface panel2 sheet desk ink ink2 rule accent accentSoft textOnAccent highlight ok err` with the §4.1 light/dark values, plus constant `paper` = `#FFFFFF`.
  - QML type `Main` (a `Window`): title `Paperline`, 1100×800, minimum 840×800, colour `Theme.bg`; children with `objectName` `desk` (colour `Theme.desk`), `page` (colour `Theme.paper`), `versionLabel` (text `Paperline <AppInfo.version>`).
  - ctest tests `tst_qml` (QtQuickTest, offscreen), `qmllint_module` and `qmllint_tests` (label `lint`, `--max-warnings 0`).

- [ ] **Step 1: Write the build, the tests and placeholder QML**

Create `CMakeLists.txt`:

```cmake
# SPDX-License-Identifier: AGPL-3.0-or-later
cmake_minimum_required(VERSION 3.28)
project(Paperline VERSION 0.0.0 DESCRIPTION "Linux-native reMarkable client" LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_CXX_EXTENSIONS OFF)
set(CMAKE_EXPORT_COMPILE_COMMANDS ON)

find_package(Qt6 6.12 REQUIRED COMPONENTS Core Gui Qml Quick QuickTest Test)
qt_standard_project_setup(REQUIRES 6.12)
# QML modules land in <build dir>/qml/<URI path>, which qmllint and the QML engine expect.
set(QT_QML_OUTPUT_DIRECTORY ${CMAKE_BINARY_DIR}/qml)

include(FetchContent)
# Corrosion pinned here; OVERRIDE_FIND_PACKAGE makes cxx-qt-cmake's find_package(Corrosion) use it.
FetchContent_Declare(Corrosion
  GIT_REPOSITORY https://github.com/corrosion-rs/corrosion.git
  GIT_TAG 1499b14e4906a2890f5cee1547c8848db261753d # v0.6.1
  OVERRIDE_FIND_PACKAGE)
FetchContent_Declare(CxxQt
  GIT_REPOSITORY https://github.com/KDAB/cxx-qt-cmake.git
  GIT_TAG 64e63f560737b3b7f85ef8267c5918e4b8176d5a # 0.10.0
)
FetchContent_MakeAvailable(Corrosion CxxQt)

cxx_qt_import_crate(MANIFEST_PATH Cargo.toml CRATES pl_bridge LOCKED QT_MODULES Qt::Core Qt::Qml)
cxx_qt_import_qml_module(paperline_bridge_qml URI Paperline.Bridge SOURCE_CRATE pl_bridge)

add_subdirectory(app)

include(CTest)
if(BUILD_TESTING)
  add_subdirectory(tests)
endif()
```

Create `app/CMakeLists.txt`:

```cmake
# SPDX-License-Identifier: AGPL-3.0-or-later
set_source_files_properties(qml/Theme.qml PROPERTIES QT_QML_SINGLETON_TYPE TRUE)

qt_add_library(paperline_ui STATIC)
qt_add_qml_module(paperline_ui
  URI Paperline
  VERSION 1.0
  QML_FILES qml/Main.qml qml/Theme.qml
  IMPORT_PATH ${CMAKE_BINARY_DIR}/cxxqt/qml_modules
)
target_link_libraries(paperline_ui PUBLIC Qt::Quick pl_bridge)

qt_add_executable(paperline src/main.cpp)
target_link_libraries(paperline PRIVATE paperline_ui paperline_uiplugin paperline_bridge_qml)
```

Create `app/src/main.cpp`:

```cpp
// SPDX-License-Identifier: AGPL-3.0-or-later
#include <QtCore/QCoreApplication>
#include <QtGui/QGuiApplication>
#include <QtQml/QQmlApplicationEngine>
#include <QtQml/qqmlextensionplugin.h>

Q_IMPORT_QML_PLUGIN(PaperlinePlugin)

int main(int argc, char *argv[])
{
    QGuiApplication app(argc, argv);
    QGuiApplication::setApplicationName(QStringLiteral("Paperline"));
    QGuiApplication::setDesktopFileName(QStringLiteral("io.github.DanielTylerReece.Paperline"));

    QQmlApplicationEngine engine;
    QObject::connect(
        &engine, &QQmlApplicationEngine::objectCreationFailed, &app,
        [] { QCoreApplication::exit(1); }, Qt::QueuedConnection);
    engine.loadFromModule("Paperline", "Main");
    return QGuiApplication::exec();
}
```

Create `app/qml/Main.qml` (placeholder):

```qml
// SPDX-License-Identifier: AGPL-3.0-or-later
import QtQuick

Window {
    visible: true
}
```

Create `app/qml/Theme.qml` (placeholder):

```qml
// SPDX-License-Identifier: AGPL-3.0-or-later
pragma Singleton
import QtQuick

QtObject {
    property bool dark: false
}
```

Create `tests/CMakeLists.txt`:

```cmake
# SPDX-License-Identifier: AGPL-3.0-or-later
set(PAPERLINE_TEST_ENV "QT_QPA_PLATFORM=offscreen")

qt_add_executable(tst_qml qml/tst_qml.cpp)
target_link_libraries(tst_qml PRIVATE Qt::QuickTest paperline_ui paperline_uiplugin paperline_bridge_qml)
add_test(NAME tst_qml COMMAND tst_qml -input ${CMAKE_CURRENT_SOURCE_DIR}/qml)
set_tests_properties(tst_qml PROPERTIES ENVIRONMENT "${PAPERLINE_TEST_ENV}")

# QML lint with zero warnings allowed: the app module (same arguments as Qt's paperline_ui_qmllint
# target) and the test files.
add_test(NAME qmllint_module
  COMMAND Qt6::qmllint --max-warnings 0 @${CMAKE_BINARY_DIR}/app/.rcc/qmllint/paperline_ui.rsp
  WORKING_DIRECTORY ${CMAKE_SOURCE_DIR}/app)
add_test(NAME qmllint_tests
  COMMAND Qt6::qmllint --max-warnings 0 -I ${QT_QML_OUTPUT_DIRECTORY} -I ${CMAKE_BINARY_DIR}/cxxqt/qml_modules
          ${CMAKE_CURRENT_SOURCE_DIR}/qml/tst_main.qml)
set_tests_properties(qmllint_module qmllint_tests PROPERTIES LABELS lint)
```

Create `tests/qml/tst_qml.cpp`:

```cpp
// SPDX-License-Identifier: AGPL-3.0-or-later
#include <QtQml/qqmlextensionplugin.h>
#include <QtQuickTest/quicktest.h>

Q_IMPORT_QML_PLUGIN(PaperlinePlugin)

QUICK_TEST_MAIN(paperline_qml)
```

Create `tests/qml/tst_main.qml`:

```qml
// SPDX-License-Identifier: AGPL-3.0-or-later
import QtQuick
import QtTest
import Paperline
import Paperline.Bridge

TestCase {
    id: testCase
    name: "MainWindow"

    property var window: null

    function init() {
        const component = Qt.createComponent("Paperline", "Main", Component.PreferSynchronous);
        verify(component.status === Component.Ready, component.errorString());
        window = component.createObject(null, {
            visible: false
        });
        verify(window !== null);
    }

    function cleanup() {
        window.destroy();
        window = null;
        Theme.dark = Qt.binding(() => Application.styleHints.colorScheme === Qt.ColorScheme.Dark);
    }

    function test_title_and_minimum_size() {
        compare(window.title, "Paperline");
        compare(window.minimumWidth, 840);
        compare(window.minimumHeight, 800);
    }

    function test_version_comes_from_rust() {
        compare(AppInfo.version, "0.0.0");
        const label = findChild(window.contentItem, "versionLabel");
        compare(label.text, "Paperline 0.0.0");
    }

    function test_light_theme_colours() {
        Theme.dark = false;
        compare(window.color, Qt.color("#F4F1EA"));
        compare(findChild(window.contentItem, "desk").color, Qt.color("#E9E4D9"));
        compare(findChild(window.contentItem, "page").color, Qt.color("#FFFFFF"));
    }

    function test_dark_theme_colours() {
        Theme.dark = true;
        compare(window.color, Qt.color("#1B1A18"));
        compare(findChild(window.contentItem, "desk").color, Qt.color("#141311"));
        compare(findChild(window.contentItem, "page").color, Qt.color("#FFFFFF"));
    }
}
```

Create `.clang-format`:

```yaml
# SPDX-License-Identifier: AGPL-3.0-or-later
# Qt-like C++ style. CI check: clang-format --dry-run -Werror <files>
BasedOnStyle: WebKit
ColumnLimit: 100
AllowShortFunctionsOnASingleLine: None
BreakBeforeBraces: Custom
BraceWrapping:
  AfterClass: true
  AfterFunction: true
  AfterStruct: true
  AfterNamespace: false
  SplitEmptyFunction: true
BreakConstructorInitializers: BeforeComma
Cpp11BracedListStyle: true
SpaceBeforeCpp11BracedList: false
FixNamespaceComments: true
IncludeBlocks: Preserve
InsertBraces: true
Macros:
  - QBENCHMARK=for (;;)
NamespaceIndentation: None
PointerAlignment: Right
```

- [ ] **Step 2: Configure, build and run the tests to see them fail**

Run: `cmake -S . -B "$HOME/.cache/paperline/build" -G Ninja -DCMAKE_BUILD_TYPE=Debug && cmake --build "$HOME/.cache/paperline/build" && ctest --test-dir "$HOME/.cache/paperline/build" --output-on-failure 2>&1 | grep -E 'FAIL!|tests passed|Test +#'`

Expected: configure fetches Corrosion and cxx-qt-cmake and prints `CXX-Qt Found crate(s): pl_bridge`; the build succeeds; `tst_qml` fails (`FAIL!  : paperline_qml::MainWindow::test_title_and_minimum_size() Compared values are not the same`, plus failures for the version label and both theme tests); the summary reads `67% tests passed, 1 tests failed out of 3` (`qmllint_module` and `qmllint_tests` pass on the placeholders).

- [ ] **Step 3: Write the theme and the main window**

Replace `app/qml/Theme.qml` with:

```qml
// SPDX-License-Identifier: AGPL-3.0-or-later
pragma Singleton
import QtQuick

// Paper colour tokens (spec §4.1). `dark` follows the system; tests may override it.
// Spec token `onAccent` is `textOnAccent`: QML reserves on<Upper> names for signal handlers.
QtObject {
    property bool dark: Application.styleHints.colorScheme === Qt.ColorScheme.Dark

    readonly property color bg: dark ? "#1B1A18" : "#F4F1EA"
    readonly property color surface: dark ? "#232220" : "#FBFAF6"
    readonly property color panel2: dark ? "#2B2A27" : "#EEEAE1"
    readonly property color sheet: dark ? "#2C2B28" : "#FFFFFF"
    readonly property color desk: dark ? "#141311" : "#E9E4D9"
    readonly property color ink: dark ? "#EDE9E0" : "#1D1C1A"
    readonly property color ink2: dark ? "#ADA79B" : "#5A564E"
    readonly property color rule: dark ? "#3B3934" : "#DDD7CB"
    readonly property color accent: dark ? "#A9BDF2" : "#2B4C9B"
    readonly property color accentSoft: dark ? "#2B3350" : "#E2E7F3"
    readonly property color textOnAccent: dark ? "#14182A" : "#FFFFFF"
    readonly property color highlight: dark ? "#6A5B14" : "#F5E27A"
    readonly property color ok: dark ? "#8FD19E" : "#2E6B3A"
    readonly property color err: dark ? "#F0A08F" : "#A3332B"
    // Document pages render on white paper in both themes.
    readonly property color paper: "#FFFFFF"
}
```

Replace `app/qml/Main.qml` with:

```qml
// SPDX-License-Identifier: AGPL-3.0-or-later
import QtQuick
import Paperline
import Paperline.Bridge

Window {
    id: root

    width: 1100
    height: 800
    minimumWidth: 840
    minimumHeight: 800
    visible: true
    title: qsTr("Paperline")
    color: Theme.bg

    Rectangle {
        id: desk
        objectName: "desk"
        anchors.fill: parent
        anchors.margins: 24
        radius: 14
        color: Theme.desk

        Rectangle {
            id: page
            objectName: "page"
            anchors.centerIn: parent
            height: parent.height - 48
            width: height * 3 / 4 // a reMarkable 2 page is 1404 x 1872 px
            color: Theme.paper
            border.color: Theme.rule
        }
    }

    Text {
        objectName: "versionLabel"
        anchors.right: parent.right
        anchors.bottom: parent.bottom
        anchors.margins: 8
        text: qsTr("Paperline %1").arg(AppInfo.version)
        color: Theme.ink2
        font.pixelSize: 11
    }
}
```

- [ ] **Step 4: Rebuild and run the tests to see them pass**

Run: `cmake --build "$HOME/.cache/paperline/build" && ctest --test-dir "$HOME/.cache/paperline/build" --output-on-failure 2>&1 | tail -n 8`

Expected: `100% tests passed out of 3` (`tst_qml`, `qmllint_module`, `qmllint_tests`).

- [ ] **Step 5: Smoke-run the app and check formatting**

Run: `QT_QPA_PLATFORM=offscreen timeout 3 "$HOME/.cache/paperline/build/app/paperline"; echo "exit=$?"`

Expected: `exit=124` (still running after 3 s; a QML load failure exits with 1 at once).

Run: `scripts/check-qmlformat.sh && clang-format --dry-run -Werror app/src/main.cpp tests/qml/tst_qml.cpp && scripts/check-spdx.sh && echo fmt-ok`

Expected: `fmt-ok`

- [ ] **Step 6: Commit**

```bash
git add CMakeLists.txt app tests .clang-format && git commit -m "feat(app): Qt Quick shell built with CMake, Corrosion and cxx-qt" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 8: Hello canvas — `PageCanvas` draws the Rust test mesh

**Files:**
- Create: `crates/pl_bridge/src/canvas_mesh.rs`, `app/src/pagecanvas.h`, `app/src/pagecanvas.cpp`, `tests/cpp/tst_pagecanvas.cpp`, `tests/cpp/tst_pagecanvas_bench.cpp`
- Modify: `Cargo.toml`, `Cargo.lock`, `crates/pl_bridge/Cargo.toml`, `crates/pl_bridge/build.rs`, `crates/pl_bridge/src/lib.rs`, `app/CMakeLists.txt`, `app/qml/Main.qml`, `tests/CMakeLists.txt`, `tests/qml/tst_main.qml`

**Interfaces:**
- Consumes: `pl_render::mesh::test_mesh() -> Mesh` (Task 3); CMake targets and `Main`/`Theme` (Task 7).
- Produces:
  - C++ (namespace `paperline::bridge`, header `pl_bridge/src/canvas_mesh.cxxqt.h`): opaque `CanvasMesh`; `rust::Box<CanvasMesh> canvas_test_mesh()`; `rust::Slice<const float> CanvasMesh::vertices() const` (x, y pairs, 504 floats); `rust::Slice<const std::uint16_t> CanvasMesh::indices() const` (378).
  - `class PageCanvas : public QQuickItem` (QML element in `Paperline`): `static constexpr QSizeF pageSize{1404.0, 1872.0}`; `int vertexCount() const` (252); `int indexCount() const` (378); `static void fillGeometry(QSGGeometry &, const paperline::bridge::CanvasMesh &)`; QML properties `vertexCount`, `indexCount` (constant). `updatePaintNode` only allocates, copies and sets a scale matrix.
  - `Main.qml` child `objectName: "canvas"`; ctest tests `tst_pagecanvas`, `tst_pagecanvas_bench` (label `bench`, `-iterations 1`).

- [ ] **Step 1: Bridge the mesh with a failing Rust test**

Replace `Cargo.toml` with:

```toml
# SPDX-License-Identifier: AGPL-3.0-or-later
[workspace]
resolver = "3"
members = ["crates/pl-render", "crates/pl-bench", "xtask", "crates/pl_bridge"]

[workspace.package]
version = "0.0.0"
edition = "2024"
rust-version = "1.100.1"
license = "AGPL-3.0-or-later"
repository = "https://github.com/DanielTylerReece/Paperline"
publish = false

[workspace.dependencies]
pl-bench = { path = "crates/pl-bench" }
pl-render = { path = "crates/pl-render" }
cxx = "=1.0.205"
cxx-qt = "=0.10.0"
cxx-qt-lib = "=0.10.0"
cxx-qt-build = "=0.10.0"
divan = "=0.1.21"
gungraun = "=0.20.1"
proc-macro2 = "1.0.107"
quote = "1.0.47"
serde = { version = "1.0.229", features = ["derive"] }
serde_json = "1.0.154"
syn = { version = "3.0.10", features = ["full"] }
tempfile = "3.27.0"
toml = "1.2.3"

[workspace.lints.rust]
unsafe_op_in_unsafe_fn = "deny"
missing_docs = "warn"

[workspace.lints.clippy]
all = { level = "warn", priority = -1 }

[profile.bench]
# gungraun needs symbols and line tables: never strip this profile (spec §16.4).
debug = "line-tables-only"
codegen-units = 1
```

Replace `crates/pl_bridge/Cargo.toml` with:

```toml
# SPDX-License-Identifier: AGPL-3.0-or-later
# The package name has no hyphen on purpose: cxx-qt 0.10 exports headers under CARGO_PKG_NAME,
# while cxx-qt-cmake looks them up under the Corrosion target name (`pl_bridge`).
[package]
name = "pl_bridge"
description = "cxx-qt bridge between the Paperline core and the Qt Quick UI"
version.workspace = true
edition.workspace = true
rust-version.workspace = true
license.workspace = true
repository.workspace = true
publish.workspace = true

[lib]
crate-type = ["staticlib"]
bench = false

[dependencies]
cxx.workspace = true
cxx-qt.workspace = true
cxx-qt-lib.workspace = true
pl-render.workspace = true

[build-dependencies]
cxx-qt-build.workspace = true

[lints]
workspace = true
```

Replace `crates/pl_bridge/build.rs` with:

```rust
// SPDX-License-Identifier: AGPL-3.0-or-later
//! Build script: generates the cxx-qt C++ and registers the `Paperline.Bridge` QML module.
use cxx_qt_build::{CxxQtBuilder, QmlModule};

fn main() {
    CxxQtBuilder::new_qml_module(QmlModule::new("Paperline.Bridge"))
        .qt_module("Qml")
        .files(["src/app_info.rs", "src/canvas_mesh.rs"])
        .build();
}
```

Replace `crates/pl_bridge/src/lib.rs` with:

```rust
// SPDX-License-Identifier: AGPL-3.0-or-later
//! The only crate that crosses Rust <-> C++. QObjects are registered in the
//! `Paperline.Bridge` QML module.
pub mod app_info;
mod canvas_mesh;
```

Create `crates/pl_bridge/src/canvas_mesh.rs` (accessors return empty slices on purpose):

```rust
// SPDX-License-Identifier: AGPL-3.0-or-later
//! Hands the hello-canvas test mesh to C++ without copying: C++ sees
//! `rust::Slice<const float>` / `rust::Slice<const uint16_t>` views into Rust memory.

#[cxx_qt::bridge(namespace = "paperline::bridge")]
mod ffi {
    extern "Rust" {
        type CanvasMesh;
        fn canvas_test_mesh() -> Box<CanvasMesh>;
        fn vertices(self: &CanvasMesh) -> &[f32];
        fn indices(self: &CanvasMesh) -> &[u16];
    }
}

struct CanvasMesh(pl_render::mesh::Mesh);

fn canvas_test_mesh() -> Box<CanvasMesh> {
    Box::new(CanvasMesh(pl_render::mesh::test_mesh()))
}

impl CanvasMesh {
    fn vertices(&self) -> &[f32] {
        &[]
    }

    fn indices(&self) -> &[u16] {
        &[]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vertices_are_flattened_xy_pairs() {
        let mesh = canvas_test_mesh();
        assert_eq!(mesh.vertices().len(), mesh.0.vertices.len() * 2);
        assert_eq!(mesh.vertices()[0], mesh.0.vertices[0][0]);
        assert_eq!(mesh.vertices()[1], mesh.0.vertices[0][1]);
        assert_eq!(mesh.indices(), &mesh.0.indices[..]);
    }
}
```

Run: `export CARGO_TARGET_DIR="$HOME/.cache/paperline/target" && cargo test -p pl_bridge 2>&1 | grep -E 'left|right|test result'`

Expected: `left: 0`, `right: 504`, `test result: FAILED. 1 passed; 1 failed`.

- [ ] **Step 2: Implement the accessors**

In `crates/pl_bridge/src/canvas_mesh.rs`, replace the `impl CanvasMesh` block with:

```rust
impl CanvasMesh {
    fn vertices(&self) -> &[f32] {
        self.0.vertices.as_flattened()
    }

    fn indices(&self) -> &[u16] {
        &self.0.indices
    }
}
```

Run: `export CARGO_TARGET_DIR="$HOME/.cache/paperline/target" && cargo test -p pl_bridge 2>&1 | grep 'test result' | head -n 1`

Expected: `test result: ok. 2 passed; 0 failed`

- [ ] **Step 3: Write the C++ unit test and register it**

Create `tests/cpp/tst_pagecanvas.cpp`:

```cpp
// SPDX-License-Identifier: AGPL-3.0-or-later
#include <QtQuick/QSGGeometry>
#include <QtTest/QTest>

#include <cstdint>

#include "pagecanvas.h"

class TestPageCanvas : public QObject
{
    Q_OBJECT

private slots:
    void countsMatchTheRustMesh()
    {
        PageCanvas canvas;
        QCOMPARE(canvas.vertexCount(), 252);
        QCOMPARE(canvas.indexCount(), 378);
    }

    void fillGeometryCopiesVerticesAndIndicesExactly()
    {
        const auto mesh = paperline::bridge::canvas_test_mesh();
        QSGGeometry geometry(
            QSGGeometry::defaultAttributes_Point2D(), 0, 0, QSGGeometry::UnsignedShortType);
        PageCanvas::fillGeometry(geometry, *mesh);

        const auto vertices = mesh->vertices();
        const auto indices = mesh->indices();
        QCOMPARE(geometry.vertexCount(), static_cast<int>(vertices.size() / 2));
        QCOMPARE(geometry.indexCount(), static_cast<int>(indices.size()));
        const QSGGeometry::Point2D *points = geometry.vertexDataAsPoint2D();
        for (int i = 0; i < geometry.vertexCount(); ++i) {
            QCOMPARE(points[i].x, vertices[2 * i]);
            QCOMPARE(points[i].y, vertices[2 * i + 1]);
        }
        const std::uint16_t *copied = geometry.indexDataAsUShort();
        for (int i = 0; i < geometry.indexCount(); ++i) {
            QCOMPARE(copied[i], indices[i]);
        }
    }
};

QTEST_GUILESS_MAIN(TestPageCanvas)
#include "tst_pagecanvas.moc"
```

Replace `tests/CMakeLists.txt` with:

```cmake
# SPDX-License-Identifier: AGPL-3.0-or-later
set(PAPERLINE_TEST_ENV "QT_QPA_PLATFORM=offscreen")

qt_add_executable(tst_qml qml/tst_qml.cpp)
target_link_libraries(tst_qml PRIVATE Qt::QuickTest paperline_ui paperline_uiplugin paperline_bridge_qml)
add_test(NAME tst_qml COMMAND tst_qml -input ${CMAKE_CURRENT_SOURCE_DIR}/qml)
set_tests_properties(tst_qml PROPERTIES ENVIRONMENT "${PAPERLINE_TEST_ENV}")

qt_add_executable(tst_pagecanvas cpp/tst_pagecanvas.cpp)
target_link_libraries(tst_pagecanvas PRIVATE Qt::Test paperline_ui paperline_uiplugin paperline_bridge_qml)
add_test(NAME tst_pagecanvas COMMAND tst_pagecanvas)
set_tests_properties(tst_pagecanvas PROPERTIES ENVIRONMENT "${PAPERLINE_TEST_ENV}")

# QML lint with zero warnings allowed: the app module (same arguments as Qt's paperline_ui_qmllint
# target) and the test files.
add_test(NAME qmllint_module
  COMMAND Qt6::qmllint --max-warnings 0 @${CMAKE_BINARY_DIR}/app/.rcc/qmllint/paperline_ui.rsp
  WORKING_DIRECTORY ${CMAKE_SOURCE_DIR}/app)
add_test(NAME qmllint_tests
  COMMAND Qt6::qmllint --max-warnings 0 -I ${QT_QML_OUTPUT_DIRECTORY} -I ${CMAKE_BINARY_DIR}/cxxqt/qml_modules
          ${CMAKE_CURRENT_SOURCE_DIR}/qml/tst_main.qml)
set_tests_properties(qmllint_module qmllint_tests PROPERTIES LABELS lint)
```

Run: `cmake -S . -B "$HOME/.cache/paperline/build" && cmake --build "$HOME/.cache/paperline/build" 2>&1 | grep -E 'fatal error|FAILED' | head -n 2`

Expected: `fatal error: pagecanvas.h: No such file or directory` and `FAILED: … tst_pagecanvas.cpp.o`.

- [ ] **Step 4: Implement `PageCanvas`**

Create `app/src/pagecanvas.h`:

```cpp
// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once

#include <QtCore/QSizeF>
#include <QtQml/qqmlregistration.h>
#include <QtQuick/QQuickItem>

#include "pl_bridge/src/canvas_mesh.cxxqt.h"

class QSGGeometry;

// M0 "hello canvas": draws the Rust test mesh with the scene graph.
// updatePaintNode only copies vertex/index data (spec §5.4); it never computes.
class PageCanvas : public QQuickItem
{
    Q_OBJECT
    QML_ELEMENT
    Q_PROPERTY(int vertexCount READ vertexCount CONSTANT)
    Q_PROPERTY(int indexCount READ indexCount CONSTANT)

public:
    static constexpr QSizeF pageSize{1404.0, 1872.0};

    explicit PageCanvas(QQuickItem *parent = nullptr);

    int vertexCount() const;
    int indexCount() const;

    // Allocates `geometry` to the mesh's size and memcpys vertices and indices into it.
    static void fillGeometry(QSGGeometry &geometry, const paperline::bridge::CanvasMesh &mesh);

protected:
    QSGNode *updatePaintNode(QSGNode *oldNode, UpdatePaintNodeData *data) override;
    void geometryChange(const QRectF &newGeometry, const QRectF &oldGeometry) override;

private:
    rust::Box<paperline::bridge::CanvasMesh> m_mesh;
};
```

Create `app/src/pagecanvas.cpp`:

```cpp
// SPDX-License-Identifier: AGPL-3.0-or-later
#include "pagecanvas.h"

#include <QtGui/QColor>
#include <QtGui/QMatrix4x4>
#include <QtGui/QTransform>
#include <QtQuick/QSGFlatColorMaterial>
#include <QtQuick/QSGGeometry>
#include <QtQuick/QSGGeometryNode>
#include <QtQuick/QSGTransformNode>

#include <cstdint>
#include <cstring>

static_assert(
    sizeof(QSGGeometry::Point2D) == 2 * sizeof(float), "Point2D must be two packed floats");

PageCanvas::PageCanvas(QQuickItem *parent)
    : QQuickItem(parent)
    , m_mesh(paperline::bridge::canvas_test_mesh())
{
    setFlag(ItemHasContents, true);
}

int PageCanvas::vertexCount() const
{
    return static_cast<int>(m_mesh->vertices().size() / 2);
}

int PageCanvas::indexCount() const
{
    return static_cast<int>(m_mesh->indices().size());
}

void PageCanvas::fillGeometry(QSGGeometry &geometry, const paperline::bridge::CanvasMesh &mesh)
{
    const auto vertices = mesh.vertices();
    const auto indices = mesh.indices();
    geometry.allocate(static_cast<int>(vertices.size() / 2), static_cast<int>(indices.size()));
    std::memcpy(geometry.vertexData(), vertices.data(), vertices.size() * sizeof(float));
    std::memcpy(geometry.indexData(), indices.data(), indices.size() * sizeof(std::uint16_t));
}

QSGNode *PageCanvas::updatePaintNode(QSGNode *oldNode, UpdatePaintNodeData *)
{
    auto *transform = static_cast<QSGTransformNode *>(oldNode);
    if (transform == nullptr) {
        transform = new QSGTransformNode;
        auto *geometry = new QSGGeometry(
            QSGGeometry::defaultAttributes_Point2D(), 0, 0, QSGGeometry::UnsignedShortType);
        geometry->setDrawingMode(QSGGeometry::DrawTriangles);
        geometry->setVertexDataPattern(QSGGeometry::StaticPattern);
        fillGeometry(*geometry, *m_mesh);
        auto *material = new QSGFlatColorMaterial;
        material->setColor(QColor(0x1D, 0x1C, 0x1A));
        auto *node = new QSGGeometryNode;
        node->setGeometry(geometry);
        node->setMaterial(material);
        node->setFlags(QSGNode::OwnsGeometry | QSGNode::OwnsMaterial);
        transform->appendChildNode(node);
    }
    QTransform scale;
    scale.scale(width() / pageSize.width(), height() / pageSize.height());
    transform->setMatrix(QMatrix4x4(scale));
    return transform;
}

void PageCanvas::geometryChange(const QRectF &newGeometry, const QRectF &oldGeometry)
{
    QQuickItem::geometryChange(newGeometry, oldGeometry);
    if (newGeometry.size() != oldGeometry.size()) {
        update();
    }
}
```

Replace `app/CMakeLists.txt` with:

```cmake
# SPDX-License-Identifier: AGPL-3.0-or-later
set_source_files_properties(qml/Theme.qml PROPERTIES QT_QML_SINGLETON_TYPE TRUE)

qt_add_library(paperline_ui STATIC)
qt_add_qml_module(paperline_ui
  URI Paperline
  VERSION 1.0
  QML_FILES qml/Main.qml qml/Theme.qml
  SOURCES src/pagecanvas.h src/pagecanvas.cpp
  IMPORT_PATH ${CMAKE_BINARY_DIR}/cxxqt/qml_modules
)
target_include_directories(paperline_ui PUBLIC src)
target_link_libraries(paperline_ui PUBLIC Qt::Quick pl_bridge)

qt_add_executable(paperline src/main.cpp)
target_link_libraries(paperline PRIVATE paperline_ui paperline_uiplugin paperline_bridge_qml)
```

Run: `cmake -S . -B "$HOME/.cache/paperline/build" && cmake --build "$HOME/.cache/paperline/build" && ctest --test-dir "$HOME/.cache/paperline/build" --output-on-failure -R tst_pagecanvas 2>&1 | tail -n 3`

Expected: `100% tests passed out of 1`.

- [ ] **Step 5: Put the canvas in the window, test first**

Replace `tests/qml/tst_main.qml` with:

```qml
// SPDX-License-Identifier: AGPL-3.0-or-later
import QtQuick
import QtTest
import Paperline
import Paperline.Bridge

TestCase {
    id: testCase
    name: "MainWindow"

    property var window: null

    function init() {
        const component = Qt.createComponent("Paperline", "Main", Component.PreferSynchronous);
        verify(component.status === Component.Ready, component.errorString());
        window = component.createObject(null, {
            visible: false
        });
        verify(window !== null);
    }

    function cleanup() {
        window.destroy();
        window = null;
        Theme.dark = Qt.binding(() => Application.styleHints.colorScheme === Qt.ColorScheme.Dark);
    }

    function test_title_and_minimum_size() {
        compare(window.title, "Paperline");
        compare(window.minimumWidth, 840);
        compare(window.minimumHeight, 800);
    }

    function test_version_comes_from_rust() {
        compare(AppInfo.version, "0.0.0");
        const label = findChild(window.contentItem, "versionLabel");
        compare(label.text, "Paperline 0.0.0");
    }

    function test_light_theme_colours() {
        Theme.dark = false;
        compare(window.color, Qt.color("#F4F1EA"));
        compare(findChild(window.contentItem, "desk").color, Qt.color("#E9E4D9"));
        compare(findChild(window.contentItem, "page").color, Qt.color("#FFFFFF"));
    }

    function test_dark_theme_colours() {
        Theme.dark = true;
        compare(window.color, Qt.color("#1B1A18"));
        compare(findChild(window.contentItem, "desk").color, Qt.color("#141311"));
        compare(findChild(window.contentItem, "page").color, Qt.color("#FFFFFF"));
    }

    function test_canvas_holds_the_rust_mesh() {
        const canvas = findChild(window.contentItem, "canvas");
        compare(canvas.vertexCount, 252);
        compare(canvas.indexCount, 378);
    }
}
```

Run: `ctest --test-dir "$HOME/.cache/paperline/build" --output-on-failure -R tst_qml 2>&1 | grep -E 'FAIL!|TypeError' | head -n 2`

Expected: `FAIL!  : paperline_qml::MainWindow::test_canvas_holds_the_rust_mesh()` with a `TypeError: Cannot read property 'vertexCount' of null`.

Replace `app/qml/Main.qml` with:

```qml
// SPDX-License-Identifier: AGPL-3.0-or-later
import QtQuick
import Paperline
import Paperline.Bridge

Window {
    id: root

    width: 1100
    height: 800
    minimumWidth: 840
    minimumHeight: 800
    visible: true
    title: qsTr("Paperline")
    color: Theme.bg

    Rectangle {
        id: desk
        objectName: "desk"
        anchors.fill: parent
        anchors.margins: 24
        radius: 14
        color: Theme.desk

        Rectangle {
            id: page
            objectName: "page"
            anchors.centerIn: parent
            height: parent.height - 48
            width: height * 3 / 4 // a reMarkable 2 page is 1404 x 1872 px
            color: Theme.paper
            border.color: Theme.rule

            PageCanvas {
                id: canvas
                objectName: "canvas"
                anchors.fill: parent
            }
        }
    }

    Text {
        objectName: "versionLabel"
        anchors.right: parent.right
        anchors.bottom: parent.bottom
        anchors.margins: 8
        text: qsTr("Paperline %1").arg(AppInfo.version)
        color: Theme.ink2
        font.pixelSize: 11
    }
}
```

Run: `cmake --build "$HOME/.cache/paperline/build" && ctest --test-dir "$HOME/.cache/paperline/build" --output-on-failure 2>&1 | tail -n 6`

Expected: `100% tests passed out of 4`.

- [ ] **Step 6: Add the QBENCHMARK file, one slot per public method**

Create `tests/cpp/tst_pagecanvas_bench.cpp`:

```cpp
// SPDX-License-Identifier: AGPL-3.0-or-later
#include <QtQuick/QSGGeometry>
#include <QtTest/QTest>

#include "pagecanvas.h"

// One QBENCHMARK slot per public method of PageCanvas (spec §16.1).
class BenchPageCanvas : public QObject
{
    Q_OBJECT

private slots:
    void bench_constructor()
    {
        QBENCHMARK {
            PageCanvas canvas;
        }
    }

    void bench_vertexCount()
    {
        PageCanvas canvas;
        int count = 0;
        QBENCHMARK {
            count = canvas.vertexCount();
        }
        QCOMPARE(count, 252);
    }

    void bench_indexCount()
    {
        PageCanvas canvas;
        int count = 0;
        QBENCHMARK {
            count = canvas.indexCount();
        }
        QCOMPARE(count, 378);
    }

    void bench_fillGeometry()
    {
        const auto mesh = paperline::bridge::canvas_test_mesh();
        QSGGeometry geometry(
            QSGGeometry::defaultAttributes_Point2D(), 0, 0, QSGGeometry::UnsignedShortType);
        QBENCHMARK {
            PageCanvas::fillGeometry(geometry, *mesh);
        }
    }
};

QTEST_GUILESS_MAIN(BenchPageCanvas)
#include "tst_pagecanvas_bench.moc"
```

In `tests/CMakeLists.txt`, insert these lines directly after the `set_tests_properties(tst_pagecanvas …)` line:

```cmake

qt_add_executable(tst_pagecanvas_bench cpp/tst_pagecanvas_bench.cpp)
target_link_libraries(tst_pagecanvas_bench PRIVATE Qt::Test paperline_ui paperline_uiplugin paperline_bridge_qml)
add_test(NAME tst_pagecanvas_bench COMMAND tst_pagecanvas_bench -iterations 1)
set_tests_properties(tst_pagecanvas_bench PROPERTIES ENVIRONMENT "${PAPERLINE_TEST_ENV}" LABELS bench)
```

Run: `cmake -S . -B "$HOME/.cache/paperline/build" && cmake --build "$HOME/.cache/paperline/build" && ctest --test-dir "$HOME/.cache/paperline/build" --output-on-failure 2>&1 | tail -n 8`

Expected: `100% tests passed out of 5`, label summary `bench … (1 test)` and `lint … (2 tests)`.

Run: `QT_QPA_PLATFORM=offscreen "$HOME/.cache/paperline/build/tests/tst_pagecanvas_bench" -callgrind -o "$HOME/.cache/paperline/build/tst_pagecanvas_bench.xml,xml"; echo "exit=$?"; grep -c 'metric="InstructionReads"' "$HOME/.cache/paperline/build/tst_pagecanvas_bench.xml"`

Expected: `exit=0` and `4` (QTest's Callgrind backend works; this XML is the input for the deferred Bencher converter).

- [ ] **Step 7: Look at the canvas once**

Offscreen rendering cannot draw custom geometry (see Global Constraints), so check it on the desktop.

Run: `"$HOME/.cache/paperline/build/app/paperline" & app=$!; spectacle --background --nonotify --activewindow --delay 2500 --output "$HOME/.cache/paperline/build/hello-canvas.png"; kill "$app"; ls -l "$HOME/.cache/paperline/build/hello-canvas.png"`

Then read `$HOME/.cache/paperline/build/hello-canvas.png` and confirm: the warm `#F4F1EA` window, a rounded `#E9E4D9` desk, a white 3:4 page, a dark sine-wave stroke across the page, and `Paperline 0.0.0` bottom right. If the screenshot caught a different window, or the machine has no graphical session (`WAYLAND_DISPLAY` and `DISPLAY` both unset, which can be the case on VM 121), ask the user to launch `"$HOME/.cache/paperline/build/app/paperline"` on a machine with a display and confirm what they see. The PNG stays in the cache, outside the repository.

- [ ] **Step 8: Formatting, coverage and lint**

Run: `export CARGO_TARGET_DIR="$HOME/.cache/paperline/target" && clang-format --dry-run -Werror app/src/*.cpp app/src/*.h tests/cpp/*.cpp tests/qml/*.cpp && scripts/check-qmlformat.sh && scripts/check-spdx.sh && cargo xtask bench-coverage && cargo fmt --all --check && cargo clippy --workspace --all-targets --locked -- -D warnings && echo all-ok`

Expected: `bench-coverage ok: 2 public functions checked` then `all-ok`.

- [ ] **Step 9: Commit**

```bash
git add Cargo.toml Cargo.lock crates/pl_bridge app tests && git commit -m "feat(app): PageCanvas draws the Rust test mesh" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 9: ASan and UBSan build of the C++ side

**Files:**
- Modify: `CMakeLists.txt`

**Interfaces:**
- Consumes: the CMake project (Tasks 7–8).
- Produces: CMake option `PAPERLINE_SANITIZE` (default `OFF`); when `ON`, every C++ target compiles with `-fsanitize=address,undefined -fno-sanitize-recover=all -fno-omit-frame-pointer` and links with `-fsanitize=address,undefined`. The Rust staticlib is not instrumented.

- [ ] **Step 1: Show the option does not exist yet**

Run: `cmake -S . -B "$HOME/.cache/paperline/build-asan" -G Ninja -DCMAKE_BUILD_TYPE=Debug -DPAPERLINE_SANITIZE=ON 2>&1 | grep -A2 'not used'; cmake --build "$HOME/.cache/paperline/build-asan" > /dev/null && ldd "$HOME/.cache/paperline/build-asan/tests/tst_pagecanvas" | grep -c -E 'libasan|libubsan'`

Expected: `Manually-specified variables were not used by the project:` followed by `PAPERLINE_SANITIZE`, then `0`.

- [ ] **Step 2: Add the option**

Replace `CMakeLists.txt` with:

```cmake
# SPDX-License-Identifier: AGPL-3.0-or-later
cmake_minimum_required(VERSION 3.28)
project(Paperline VERSION 0.0.0 DESCRIPTION "Linux-native reMarkable client" LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_CXX_EXTENSIONS OFF)
set(CMAKE_EXPORT_COMPILE_COMMANDS ON)

option(PAPERLINE_SANITIZE "Build the C++ side with ASan and UBSan" OFF)
if(PAPERLINE_SANITIZE)
  add_compile_options(-fsanitize=address,undefined -fno-sanitize-recover=all -fno-omit-frame-pointer)
  add_link_options(-fsanitize=address,undefined)
endif()

find_package(Qt6 6.12 REQUIRED COMPONENTS Core Gui Qml Quick QuickTest Test)
qt_standard_project_setup(REQUIRES 6.12)
# QML modules land in <build dir>/qml/<URI path>, which qmllint and the QML engine expect.
set(QT_QML_OUTPUT_DIRECTORY ${CMAKE_BINARY_DIR}/qml)

include(FetchContent)
# Corrosion pinned here; OVERRIDE_FIND_PACKAGE makes cxx-qt-cmake's find_package(Corrosion) use it.
FetchContent_Declare(Corrosion
  GIT_REPOSITORY https://github.com/corrosion-rs/corrosion.git
  GIT_TAG 1499b14e4906a2890f5cee1547c8848db261753d # v0.6.1
  OVERRIDE_FIND_PACKAGE)
FetchContent_Declare(CxxQt
  GIT_REPOSITORY https://github.com/KDAB/cxx-qt-cmake.git
  GIT_TAG 64e63f560737b3b7f85ef8267c5918e4b8176d5a # 0.10.0
)
FetchContent_MakeAvailable(Corrosion CxxQt)

cxx_qt_import_crate(MANIFEST_PATH Cargo.toml CRATES pl_bridge LOCKED QT_MODULES Qt::Core Qt::Qml)
cxx_qt_import_qml_module(paperline_bridge_qml URI Paperline.Bridge SOURCE_CRATE pl_bridge)

add_subdirectory(app)

include(CTest)
if(BUILD_TESTING)
  add_subdirectory(tests)
endif()
```

- [ ] **Step 3: Build and test under the sanitizers**

Run: `cmake -S . -B "$HOME/.cache/paperline/build-asan" -G Ninja -DCMAKE_BUILD_TYPE=Debug -DPAPERLINE_SANITIZE=ON > /dev/null && cmake --build "$HOME/.cache/paperline/build-asan" > /dev/null && ldd "$HOME/.cache/paperline/build-asan/tests/tst_pagecanvas" | grep -c -E 'libasan|libubsan' && ASAN_OPTIONS=detect_leaks=1:abort_on_error=1 UBSAN_OPTIONS=print_stacktrace=1:halt_on_error=1 ctest --test-dir "$HOME/.cache/paperline/build-asan" --output-on-failure -LE lint 2>&1 | tail -n 4`

Expected: `2`, then `100% tests passed out of 3` with no AddressSanitizer, LeakSanitizer or `runtime error:` lines.

- [ ] **Step 4: Confirm the default build is unchanged, then commit**

Run: `cmake -S . -B "$HOME/.cache/paperline/build" > /dev/null && cmake --build "$HOME/.cache/paperline/build" > /dev/null && ldd "$HOME/.cache/paperline/build/tests/tst_pagecanvas" | grep -c -E 'libasan|libubsan'; ctest --test-dir "$HOME/.cache/paperline/build" 2>&1 | grep 'tests passed'`

Expected: `0` and `100% tests passed out of 5`.

```bash
git add CMakeLists.txt && git commit -m "build: ASan and UBSan option for the C++ side" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 10: cargo-deny policy

**Files:**
- Create: `deny.toml`

**Interfaces:**
- Consumes: `Cargo.lock`.
- Produces: `deny.toml` checked by `cargo deny --locked check advisories licenses bans sources`: Linux target only; yanked crates, unmaintained and unsound advisories are errors; licence allow-list per spec §16.3; `openssl`/`openssl-sys` banned (rustls policy); only crates.io plus the mupdf-rs git repository as sources.

- [ ] **Step 1: Show the default policy fails**

Run: `export CARGO_TARGET_DIR="$HOME/.cache/paperline/target" && cargo deny --locked check licenses > "$HOME/.cache/paperline/build/deny.log" 2>&1; echo "exit=$?"; tail -n 3 "$HOME/.cache/paperline/build/deny.log"`

Expected: a non-zero `exit=`, `licenses FAILED`, and errors saying licences such as `MIT` are not explicitly allowed (with no configuration nothing is allowed).

- [ ] **Step 2: Write the policy**

Create `deny.toml`:

```toml
# SPDX-License-Identifier: AGPL-3.0-or-later
# Supply-chain policy (spec §12.1, §16.3).
# Run: cargo deny --locked check advisories licenses bans sources

[graph]
# Paperline is Linux-only; skip dependencies that exist only for other platforms.
targets = ["x86_64-unknown-linux-gnu"]
all-features = true

[advisories]
yanked = "deny"
unmaintained = "all"
unsound = "all"
ignore = []

[licenses]
# Licences compatible with AGPL-3.0-or-later (spec §16.3).
allow = [
    "AGPL-3.0-only",
    "AGPL-3.0-or-later",
    "GPL-3.0-or-later",
    "LGPL-3.0-only",
    "LGPL-3.0-or-later",
    "MIT",
    "Apache-2.0",
    "BSD-2-Clause",
    "BSD-3-Clause",
    "ISC",
    "Zlib",
    "Unicode-3.0",
    "MPL-2.0",
]
confidence-threshold = 0.93
# The list is policy, not an inventory: licences nobody uses yet are fine.
unused-allowed-license = "allow"

[licenses.private]
ignore = false

[bans]
multiple-versions = "warn"
wildcards = "deny"
allow-wildcard-paths = true
deny = [
    { crate = "openssl", use-instead = "rustls" },
    { crate = "openssl-sys", use-instead = "rustls" },
]

[sources]
unknown-registry = "deny"
unknown-git = "deny"
allow-registry = ["https://github.com/rust-lang/crates.io-index"]
# The single allowed git source (spec §12.1); M1 pins mupdf-rs from it.
allow-git = ["https://github.com/messense/mupdf-rs"]
unused-allowed-source = "allow"
```

- [ ] **Step 3: Run every check**

Run: `export CARGO_TARGET_DIR="$HOME/.cache/paperline/target" && cargo deny --locked check advisories licenses bans sources; echo "exit=$?"`

Expected: `advisories ok, bans ok, licenses ok, sources ok` and `exit=0` (duplicate-version warnings are allowed). If `advisories FAILED`: stop and report the RUSTSEC id and crate to the main session; never add an `ignore` entry without its approval.

- [ ] **Step 4: Commit**

```bash
git add deny.toml && git commit -m "build: cargo-deny policy" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 11: gungraun base-versus-head regression gate

**Files:**
- Create: `scripts/bench-gate.sh`

**Interfaces:**
- Consumes: `crates/*/benches/gungraun.rs` (Task 4); valgrind and gungraun-runner 0.20.1.
- Produces: `scripts/bench-gate.sh <base-rev>`: checks out `<base-rev>` in a temporary worktree, runs each crate's gungraun bench there with `--save-baseline=base`, then runs the working tree's benches with `--baseline=base --callgrind-limits='ir=2%' --dhat-limits='totalbytes=2%,totalblocks=2%'`. Exit 0 = no regression, 3 = regression, anything else = error. Uses `GUNGRAUN_HOME` in its temp dir and `CARGO_TARGET_DIR` (default `<repo>/target`). Crates whose bench is new in the working tree run without a baseline and cannot regress.

- [ ] **Step 1: Write the gate**

Create `scripts/bench-gate.sh`:

```bash
#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# gungraun regression gate (spec §16.3 `bench-gate`). Benchmarks <base-rev> and the working tree
# in one run, then fails if the working tree regresses any benchmark by more than:
#   Callgrind instructions (ir) +2 %, DHAT total bytes +2 %, DHAT total blocks +2 %.
# Usage: scripts/bench-gate.sh <base-rev>
# Exit: 0 = no regression, 3 = regression, other = error. Needs valgrind and gungraun-runner 0.20.1.
set -euo pipefail

base_rev=${1:?usage: scripts/bench-gate.sh <base-rev>}
root=$(git rev-parse --show-toplevel)
work=$(mktemp -d)
cleanup() {
  git -C "$root" worktree remove --force "$work/base" >/dev/null 2>&1 || true
  rm -rf "$work"
}
trap cleanup EXIT

export GUNGRAUN_HOME="$work/gungraun"  # one results tree, so head finds the base baseline
export GUNGRAUN_COLOR=never
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$root/target}" # base and head share one build cache
limits=(--callgrind-limits='ir=2%' --dhat-limits='totalbytes=2%,totalblocks=2%')

# Package names of workspace crates that have a benches/gungraun.rs in <tree>.
gungraun_packages() {
  local bench
  for bench in "$1"/crates/*/benches/gungraun.rs; do
    [[ -f "$bench" ]] || continue
    sed -n 's/^name = "\(.*\)"$/\1/p' "$(dirname "$(dirname "$bench")")/Cargo.toml" | head -n 1
  done
}

git -C "$root" worktree add --quiet --detach "$work/base" "$base_rev"
mapfile -t base_packages < <(gungraun_packages "$work/base")
for package in "${base_packages[@]}"; do
  echo "bench-gate: baseline $package at $(git -C "$work/base" rev-parse --short HEAD)"
  (cd "$work/base" && cargo bench --locked -p "$package" --bench gungraun -- --save-baseline=base)
done

status=0
mapfile -t head_packages < <(gungraun_packages "$root")
for package in "${head_packages[@]}"; do
  echo "bench-gate: compare $package (working tree) against base"
  log="$work/$package.log"
  if ! (cd "$root" && cargo bench --locked -p "$package" --bench gungraun -- --baseline=base "${limits[@]}") 2>&1 | tee "$log"; then
    if grep -q 'Gungraun result: Regressed' "$log"; then
      status=3
    else
      echo "bench-gate: $package failed for a reason other than a regression" >&2
      exit 1
    fi
  fi
done
if ((status == 3)); then
  echo "bench-gate: REGRESSION against $base_rev" >&2
else
  echo "bench-gate: no regression against $base_rev"
fi
exit "$status"
```

- [ ] **Step 2: The unchanged tree passes**

Run: `export CARGO_TARGET_DIR="$HOME/.cache/paperline/target" && chmod +x scripts/bench-gate.sh && scripts/bench-gate.sh HEAD > "$HOME/.cache/paperline/build/bench-gate.log" 2>&1; echo "exit=$?"; grep -E 'Baselines|Gungraun result|bench-gate:' "$HOME/.cache/paperline/build/bench-gate.log"`

Expected: `bench-gate: baseline pl-render at <sha>`, `bench-gate: compare pl-render (working tree) against base`, `Baselines:` lines showing `|base`, `Gungraun result: Ok. 2 without regressions; 0 regressed`, `bench-gate: no regression against HEAD`, `exit=0`.

- [ ] **Step 3: A deliberate regression fails with exit 3 (working tree only, reverted at once)**

The patch adds about eight extra instructions per segment to `stroke_polyline` and leaves its result unchanged.

Run: `export CARGO_TARGET_DIR="$HOME/.cache/paperline/target" && sed -i 's|^        let len = (dx \* dx + dy \* dy).sqrt();$|&\n        let len = (0..8).fold(len, \|acc, _\| std::hint::black_box(acc));|' crates/pl-render/src/mesh.rs && grep -c 'black_box(acc)' crates/pl-render/src/mesh.rs && { scripts/bench-gate.sh HEAD > "$HOME/.cache/paperline/build/bench-gate.log" 2>&1; echo "exit=$?"; }; git checkout -- crates/pl-render/src/mesh.rs && git status --short crates/; grep -E 'Instructions:|exceeds limit|Gungraun result|bench-gate:' "$HOME/.cache/paperline/build/bench-gate.log"`

Expected: `1`; `exit=3`; nothing from `git status` (the source is restored); then from the log: `Instructions:` lines with a `(+N%)` change of at least `+5%` for both benchmarks, `Instructions (… -> …): +N% exceeds limit of +2.00000%`, `Gungraun result: Regressed`, `bench-gate: REGRESSION against HEAD`.

- [ ] **Step 4: Commit**

```bash
git add scripts/bench-gate.sh && git commit -m "test(bench): gungraun base-versus-head regression gate" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 12: Guardrail self-test for the M0 exit criteria

**Files:**
- Create: `scripts/guardrail-selftest.sh`

**Interfaces:**
- Consumes: `.githooks/pre-commit`, `scripts/install-hooks.sh`, `scripts/check-identity.sh` (Task 2); `cargo xtask bench-coverage` (Task 5); `scripts/bench-gate.sh` (Task 11); gitleaks, valgrind, gungraun-runner.
- Produces: `scripts/guardrail-selftest.sh` (no arguments). Clones `HEAD` into a temp dir, copies the repo's identity, installs hooks, and checks: (1) the hook refuses a commit adding a runtime-generated fake `ghp_` token; (2) after forcing it past the hook, `gitleaks git --log-opts=--all` exits 1; (3) a regression patch makes `scripts/bench-gate.sh HEAD` exit 3 with an instruction change ≥ +5 %; (4) an unbenched `pub fn` makes `cargo xtask bench-coverage` exit 1 naming it; (5) a `probe@example.com` commit is refused by the hook and, forced through, fails `scripts/check-identity.sh HEAD`. Prints `PASS …`/`FAIL …` lines and `guardrail self-test: <p> passed, <f> failed`; exits 0 only when nothing failed.

- [ ] **Step 1: Write the self-test**

Create `scripts/guardrail-selftest.sh`:

```bash
#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Guardrail self-test: the M0 exit criteria (spec §18.2), proven in a throwaway clone of HEAD.
# Nothing here touches this repository's history. Checks:
#   1. the pre-commit hook refuses a commit that adds a fake key;
#   2. the same commit, forced past the hook, is found by the full-history gitleaks scan;
#   3. a deliberate instruction regression makes scripts/bench-gate.sh exit 3, at >= +5 %;
#   4. a pub fn without a benchmark makes `cargo xtask bench-coverage` fail;
#   5. a non-noreply email is refused by the hook and fails scripts/check-identity.sh.
# Needs gitleaks, valgrind and gungraun-runner 0.20.1. Exits 0 only when every check passes.
set -euo pipefail

root=$(git rev-parse --show-toplevel)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$root/target}" # reuse this checkout's build cache
repo="$work/repo"
log="$work/last.log"

git clone --quiet "$root" "$repo"
cd "$repo"
git config user.name "$(git -C "$root" config user.name)"
git config user.email "$(git -C "$root" config user.email)"
git config commit.gpgsign false
scripts/install-hooks.sh >/dev/null
start_branch=$(git branch --show-current)

passed=0
failed=0
pass() { echo "PASS $1"; passed=$((passed + 1)); }
fail() { echo "FAIL $1"; failed=$((failed + 1)); }
exit_code() { # run a command quietly, print its exit code; output goes to $log
  local code=0
  "$@" >"$log" 2>&1 || code=$?
  echo "$code"
}
expect() { # <description> <expected exit> <actual exit>
  if [[ "$2" == "$3" ]]; then pass "$1"; else fail "$1 (exit $3, expected $2)"; fi
}

# 1 + 2: a fake GitHub token, generated now so no key-shaped string is ever stored in the repo.
git switch --quiet -c test/fake-key
printf 'github_token = "ghp_%s"\n' "$(LC_ALL=C tr -dc 'A-Za-z0-9' </dev/urandom | head -c 36)" >fake-key.txt
git add fake-key.txt
expect "pre-commit hook refuses a fake key" 1 "$(exit_code git commit -m 'test: fake key')"
grep -q 'gitleaks found a secret' "$log" || fail "hook output names gitleaks"
# If the hook failed open the key is already committed; either way it is in history now.
git commit --quiet --no-verify -m 'test: fake key forced past the hook' || true
expect "full-history gitleaks scan finds the fake key" 1 \
  "$(exit_code gitleaks git --redact --no-banner --log-opts=--all .)"
git switch --quiet "$start_branch"

# 3: about eight extra instructions per segment in stroke_polyline, result unchanged.
mesh=crates/pl-render/src/mesh.rs
sed -i 's|^        let len = (dx \* dx + dy \* dy).sqrt();$|&\n        let len = (0..8).fold(len, \|acc, _\| std::hint::black_box(acc));|' "$mesh"
if grep -q 'black_box(acc)' "$mesh"; then
  expect "bench-gate fails a deliberate instruction regression" 3 "$(exit_code scripts/bench-gate.sh HEAD)"
  pct=$(grep -oE 'Instructions:.*\(\+[0-9.]+%\)' "$log" | grep -oE '\(\+[0-9.]+' | tr -d '(+' | sort -n | tail -n 1 || true)
  if awk -v p="${pct:-0}" 'BEGIN { exit !(p >= 5) }'; then
    pass "the regression is +${pct}% instructions (>= +5 %)"
  else
    fail "the regression is +${pct:-?}% instructions (expected >= +5 %)"
  fi
else
  fail "regression patch applied to $mesh"
fi
git checkout --quiet -- "$mesh"

# 4: a public function with no benchmark case.
printf '\n/// Guardrail self-test probe: deliberately has no benchmark.\npub fn unbenched_probe() -> u8 {\n    7\n}\n' >>"$mesh"
expect "bench-coverage fails a pub fn without a benchmark" 1 "$(exit_code cargo xtask bench-coverage)"
grep -q 'MISSING benchmark: pl_render::mesh::unbenched_probe' "$log" || fail "bench-coverage names the probe"
git checkout --quiet -- "$mesh"

# 5: a commit made with a personal email address.
git switch --quiet -c test/bad-identity
expect "pre-commit hook refuses a non-noreply email" 1 \
  "$(exit_code git -c user.email=probe@example.com commit --allow-empty -m 'test: bad identity')"
grep -q 'is not a GitHub noreply address' "$log" || fail "hook output names the identity rule"
git -c user.email=probe@example.com commit --quiet --allow-empty --no-verify -m 'test: bad identity forced past the hook'
expect "check-identity.sh fails a history with a non-noreply email" 1 \
  "$(exit_code scripts/check-identity.sh HEAD)"

echo "guardrail self-test: $passed passed, $failed failed"
((failed == 0))
```

- [ ] **Step 2: Commit the script first (the self-test clones `HEAD`)**

```bash
chmod +x scripts/guardrail-selftest.sh && git add scripts/guardrail-selftest.sh && git commit -m "test: guardrail self-test for the M0 exit criteria" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

- [ ] **Step 3: Run it**

Run: `export CARGO_TARGET_DIR="$HOME/.cache/paperline/target" && scripts/guardrail-selftest.sh; echo "exit=$?"`

Expected (the percentage varies):

```text
PASS pre-commit hook refuses a fake key
PASS full-history gitleaks scan finds the fake key
PASS bench-gate fails a deliberate instruction regression
PASS the regression is +N% instructions (>= +5 %)
PASS bench-coverage fails a pub fn without a benchmark
PASS pre-commit hook refuses a non-noreply email
PASS check-identity.sh fails a history with a non-noreply email
guardrail self-test: 7 passed, 0 failed
exit=0
```

If any line says `FAIL`, fix the guard it names in a new commit (through the hook) and run the self-test again. Then confirm this repository is untouched: `git status --short && git log --oneline -1` shows a clean tree and the commit from Step 2.

---

### Task 13: GitHub Actions CI, README build instructions and CONTRIBUTING

**Files:**
- Create: `.github/workflows/ci.yml`, `CONTRIBUTING.md`
- Modify: `README.md`

**Interfaces:**
- Consumes: every gate above.
- Produces: workflow `CI` on push to `main`, pull requests, a daily schedule (cron `23 5 * * *`, UTC) and manual dispatch, with jobs `fmt`, `lint`, `test`, `sanitizers` (Arch container), `bench-gate`, `bench-coverage`, `secrets`, `deny` (Ubuntu 24.04); only `deny` runs on the schedule.

- [ ] **Step 1: Write the workflow with the editor tool**

Write the file with the Write tool, not a shell heredoc (the harness's guard hook refuses shell commands that contain a download-then-run pattern, which this YAML legitimately does inside CI). Create `.github/workflows/ci.yml`:

```yaml
# SPDX-License-Identifier: AGPL-3.0-or-later
# Paperline CI (spec §16.3). Actions are pinned by commit SHA; the default token is read-only.
# Jobs that need Qt 6.12 run in an Arch Linux container whose packages are frozen at
# ARCH_ARCHIVE_DATE through the Arch Linux Archive; pure-Rust and scanning jobs run on Ubuntu.
name: CI

on:
  push:
    branches: [main]
  pull_request:
  schedule:
    - cron: "23 5 * * *" # daily: cargo-deny picks up new advisories
  workflow_dispatch:

permissions:
  contents: read

concurrency:
  group: ci-${{ github.ref }}
  cancel-in-progress: ${{ github.event_name == 'pull_request' }}

defaults:
  run:
    shell: bash

env:
  CARGO_TERM_COLOR: always
  ARCH_ARCHIVE_DATE: "2026/11/27"

jobs:
  fmt:
    if: github.event_name != 'schedule'
    runs-on: ubuntu-24.04
    container: archlinux:base-devel-20261122.0.629543@sha256:949ecb1661609ab7e8f6854ba03efd62792e7a796313738e94b040c095c20d91
    steps:
      - uses: actions/cache@55cc8345863c7cc4c66a329aec7e433d2d1c52a9 # v6.1.0
        with:
          path: /var/cache/pacman/pkg
          key: pacman-${{ env.ARCH_ARCHIVE_DATE }}-fmt
      - name: Arch packages (frozen archive date)
        run: |
          echo "Server = https://archive.archlinux.org/repos/${ARCH_ARCHIVE_DATE}/\$repo/os/\$arch" > /etc/pacman.d/mirrorlist
          pacman -Syyuu --noconfirm --needed git rustup clang qt6-declarative
      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1
      - run: rustup toolchain install
      - run: cargo fmt --all --check
      - run: git ls-files -z '*.cpp' '*.h' | xargs -0 --no-run-if-empty clang-format --dry-run -Werror
      - run: scripts/check-qmlformat.sh
      - run: scripts/check-spdx.sh

  lint:
    if: github.event_name != 'schedule'
    runs-on: ubuntu-24.04
    container: archlinux:base-devel-20261122.0.629543@sha256:949ecb1661609ab7e8f6854ba03efd62792e7a796313738e94b040c095c20d91
    steps:
      - uses: actions/cache@55cc8345863c7cc4c66a329aec7e433d2d1c52a9 # v6.1.0
        with:
          path: /var/cache/pacman/pkg
          key: pacman-${{ env.ARCH_ARCHIVE_DATE }}-qt
      - name: Arch packages (frozen archive date)
        run: |
          echo "Server = https://archive.archlinux.org/repos/${ARCH_ARCHIVE_DATE}/\$repo/os/\$arch" > /etc/pacman.d/mirrorlist
          pacman -Syyuu --noconfirm --needed git rustup cmake ninja qt6-base qt6-declarative qt6-tools qt6-shadertools qt6-svg ttf-dejavu
      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1
      - run: rustup toolchain install
      - uses: Swatinem/rust-cache@d1527c8f67ef9af357290475d4af4b0fab8f12e0 # v2.9.3
      - run: cargo clippy --workspace --all-targets --locked -- -D warnings
      - run: cmake -S . -B build -G Ninja -DCMAKE_BUILD_TYPE=Debug
      - run: cmake --build build
      - run: ctest --test-dir build --output-on-failure -L lint

  test:
    if: github.event_name != 'schedule'
    runs-on: ubuntu-24.04
    container: archlinux:base-devel-20261122.0.629543@sha256:949ecb1661609ab7e8f6854ba03efd62792e7a796313738e94b040c095c20d91
    steps:
      - uses: actions/cache@55cc8345863c7cc4c66a329aec7e433d2d1c52a9 # v6.1.0
        with:
          path: /var/cache/pacman/pkg
          key: pacman-${{ env.ARCH_ARCHIVE_DATE }}-test
      - name: Arch packages (frozen archive date)
        run: |
          echo "Server = https://archive.archlinux.org/repos/${ARCH_ARCHIVE_DATE}/\$repo/os/\$arch" > /etc/pacman.d/mirrorlist
          pacman -Syyuu --noconfirm --needed git rustup cargo-nextest cmake ninja qt6-base qt6-declarative qt6-tools qt6-shadertools qt6-svg ttf-dejavu
      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1
      - run: rustup toolchain install
      - uses: Swatinem/rust-cache@d1527c8f67ef9af357290475d4af4b0fab8f12e0 # v2.9.3
      - run: cargo nextest run --workspace --locked
      - run: cargo bench --locked -p pl-render --bench divan -- --test
      - run: scripts/tests/check-identity.test.sh
      - run: scripts/tests/check-spdx.test.sh
      - run: cmake -S . -B build -G Ninja -DCMAKE_BUILD_TYPE=Debug
      - run: cmake --build build
      - run: ctest --test-dir build --output-on-failure

  sanitizers:
    if: github.event_name != 'schedule'
    runs-on: ubuntu-24.04
    container:
      image: archlinux:base-devel-20261122.0.629543@sha256:949ecb1661609ab7e8f6854ba03efd62792e7a796313738e94b040c095c20d91
      options: --cap-add=SYS_PTRACE # LeakSanitizer stops the world with ptrace
    env:
      ASAN_OPTIONS: detect_leaks=1:abort_on_error=1:strict_string_checks=1
      UBSAN_OPTIONS: print_stacktrace=1:halt_on_error=1
    steps:
      - uses: actions/cache@55cc8345863c7cc4c66a329aec7e433d2d1c52a9 # v6.1.0
        with:
          path: /var/cache/pacman/pkg
          key: pacman-${{ env.ARCH_ARCHIVE_DATE }}-qt
      - name: Arch packages (frozen archive date)
        run: |
          echo "Server = https://archive.archlinux.org/repos/${ARCH_ARCHIVE_DATE}/\$repo/os/\$arch" > /etc/pacman.d/mirrorlist
          pacman -Syyuu --noconfirm --needed git rustup cmake ninja qt6-base qt6-declarative qt6-tools qt6-shadertools qt6-svg ttf-dejavu
      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1
      - run: rustup toolchain install
      - run: cmake -S . -B build-asan -G Ninja -DCMAKE_BUILD_TYPE=Debug -DPAPERLINE_SANITIZE=ON
      - run: cmake --build build-asan
      - run: ctest --test-dir build-asan --output-on-failure -LE lint

  bench-gate:
    if: github.event_name != 'schedule'
    runs-on: ubuntu-24.04
    steps:
      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1
        with:
          fetch-depth: 0
      - run: sudo apt-get update && sudo apt-get install -y --no-install-recommends valgrind
      - run: rustup toolchain install
      - uses: Swatinem/rust-cache@d1527c8f67ef9af357290475d4af4b0fab8f12e0 # v2.9.3
      - run: cargo install --locked gungraun-runner --version 0.20.1
      - name: Compare against the base commit
        env:
          EVENT: ${{ github.event_name }}
          PR_BASE: ${{ github.event.pull_request.base.sha }}
          PUSH_BEFORE: ${{ github.event.before }}
        run: |
          if [[ "$EVENT" == pull_request ]]; then base=$PR_BASE; else base=$PUSH_BEFORE; fi
          if [[ -z "$base" || "$base" =~ ^0+$ ]] || ! git cat-file -e "$base^{commit}" 2>/dev/null; then
            base=$(git rev-parse HEAD^)
          fi
          scripts/bench-gate.sh "$base"

  bench-coverage:
    if: github.event_name != 'schedule'
    runs-on: ubuntu-24.04
    steps:
      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1
      - run: rustup toolchain install
      - uses: Swatinem/rust-cache@d1527c8f67ef9af357290475d4af4b0fab8f12e0 # v2.9.3
      - run: cargo xtask bench-coverage

  secrets:
    if: github.event_name != 'schedule'
    runs-on: ubuntu-24.04
    steps:
      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1
        with:
          fetch-depth: 0
          ref: ${{ github.event.pull_request.head.sha || github.sha }}
      - name: gitleaks 8.30.1 (checksum-verified release binary), full history
        run: |
          curl -sSfL -o "$RUNNER_TEMP/gitleaks.tar.gz" https://github.com/gitleaks/gitleaks/releases/download/v8.30.1/gitleaks_8.30.1_linux_x64.tar.gz
          echo "551f6fc83ea457d62a0d98237cbad105af8d557003051f41f3e7ca7b3f2470eb  $RUNNER_TEMP/gitleaks.tar.gz" | sha256sum --check --strict -
          tar -xzf "$RUNNER_TEMP/gitleaks.tar.gz" -C "$RUNNER_TEMP" gitleaks
          "$RUNNER_TEMP/gitleaks" git --redact --no-banner --verbose --log-opts="--all" .
      - name: Every commit uses a GitHub noreply identity
        run: scripts/check-identity.sh HEAD

  deny:
    runs-on: ubuntu-24.04
    steps:
      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1
      - run: rustup toolchain install
      - name: cargo-deny 0.22.2 (checksum-verified release binary)
        run: |
          curl -sSfL -o "$RUNNER_TEMP/cargo-deny.tar.gz" https://github.com/EmbarkStudios/cargo-deny/releases/download/0.22.2/cargo-deny-0.22.2-x86_64-unknown-linux-musl.tar.gz
          echo "9f831cfb5d03a5093c0810091a7bd3b5e4724a1288cbe5718d8ce8cef2590adf  $RUNNER_TEMP/cargo-deny.tar.gz" | sha256sum --check --strict -
          tar -xzf "$RUNNER_TEMP/cargo-deny.tar.gz" -C "$RUNNER_TEMP" --strip-components=1 cargo-deny-0.22.2-x86_64-unknown-linux-musl/cargo-deny
          "$RUNNER_TEMP/cargo-deny" --locked check advisories licenses bans sources
```

- [ ] **Step 2: Static checks on the workflow**

Run: `grep -E '^\s+(- )?uses: ' .github/workflows/ci.yml | grep -vcE '@[0-9a-f]{40} # v'`

Expected: `0` (every action pinned by SHA with its version comment).

Run: `grep -c 'archlinux:base-devel-20261122.0.629543@sha256:949ecb1661609ab7e8f6854ba03efd62792e7a796313738e94b040c095c20d91' .github/workflows/ci.yml && scripts/check-spdx.sh .github/workflows/ci.yml && echo ok`

Expected: `4` then `ok`. The workflow's syntax is validated by GitHub on the first push (Task 15); a syntax error shows as a failed run named `Invalid workflow file`.

- [ ] **Step 3: Write CONTRIBUTING.md and the full README**

Create `CONTRIBUTING.md`:

````markdown
# Contributing to Paperline

## Rules and what enforces them

| Rule | Enforced by |
|---|---|
| Commit with your GitHub noreply address (`<id>+<user>@users.noreply.github.com`), set per clone with `git config user.email` | pre-commit hook; CI `secrets` checks every commit |
| No secrets, tokens, keys or personal data in the tree or the history | gitleaks in the pre-commit hook and over the full history in CI; GitHub push protection |
| Test fixtures are synthetic: generated, or hand-built from the spec. Never a real notebook, library export, transcription or screenshot of a real library | review |
| Tests first for core logic (spec §15.3); the pull request names the test that failed first | review |
| Every `pub fn` in a library crate has a case in that crate's `benches/cases.rs`, or an entry with a reason in `bench-exempt.toml` | `cargo xtask bench-coverage` (CI `bench-coverage`) |
| No benchmark regresses by more than 2 % in instructions, heap bytes or heap blocks | `scripts/bench-gate.sh` (CI `bench-gate`) |
| Every source file starts with `SPDX-License-Identifier: AGPL-3.0-or-later` within its first 3 lines | `scripts/check-spdx.sh` (hook, CI `fmt`) |
| rustfmt, clang-format (`.clang-format`) and qmlformat formatting | hook; CI `fmt` |
| Local validation work goes in `validation-local/`, tablet backups in `backups/`; both are ignored | `.gitignore` |

## Setup

```sh
scripts/check-toolchain.sh
scripts/install-hooks.sh
```

## Benchmarks

A case in `crates/<crate>/benches/cases.rs`, inside the `pl_bench::benches!` invocation:

```rust
stroke_polyline => pl_render::mesh::stroke_polyline {
    setup: (0..64).map(|i| [i as f32 * 10.0, 0.0]).collect::<Vec<[f32; 2]>>(),
    run: |points: Vec<[f32; 2]>| pl_render::mesh::stroke_polyline(&points, 2.0),
}
```

`setup` builds the input outside the measurement; `run` is measured. The path after `=>` is the function's defining path (`crate::module::function` or `crate::module::Type::method`), not a re-export. A generic function gets one case per instantiation Paperline uses, written with a turbofish (`crate::module::function::<u8>`). Trait methods and macro-generated functions are not checked yet.

C++: each class has `tests/cpp/tst_<class>_bench.cpp` with one `QBENCHMARK` slot per public method.

## Before a pull request

```sh
cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace
cmake --build build && ctest --test-dir build --output-on-failure
cargo xtask bench-coverage && scripts/bench-gate.sh main
```
````

Replace `README.md` with:

````markdown
# Paperline

Paperline is a Linux-native desktop client for reMarkable tablets: a Rust core with a Qt 6 Quick user interface, bridged with cxx-qt and built with CMake and Corrosion. The design is in [docs/specs/2026-11-28-paperline-design.md](docs/specs/2026-11-28-paperline-design.md).

**Status:** milestone M0 (foundation). The app opens a Paper-themed window with a test canvas; it does not talk to a tablet or a server yet.

## Build (Arch Linux, CachyOS)

```sh
sudo pacman -S --needed rustup cmake ninja gcc clang git qt6-base qt6-declarative qt6-tools qt6-shadertools qt6-svg
scripts/check-toolchain.sh   # also lists the development-only tools
scripts/install-hooks.sh     # once per clone: secret scan, identity and format checks on commit
cmake -S . -B build -G Ninja
cmake --build build
ctest --test-dir build --output-on-failure
build/app/paperline
```

The Rust toolchain version comes from `rust-toolchain.toml`; rustup installs it on first use.

Out-of-tree builds are optional, and useful when the checkout is synced between machines: set `CARGO_TARGET_DIR` (for example `export CARGO_TARGET_DIR=~/.cache/paperline/target`) and give CMake a build directory outside the checkout (`cmake -S . -B ~/.cache/paperline/build -G Ninja`, then use that path for `cmake --build`, `ctest --test-dir` and the `paperline` binary).

## Develop

| Task | Command |
|---|---|
| Rust tests | `cargo test --workspace` |
| Lints | `cargo clippy --workspace --all-targets -- -D warnings` |
| Wall time and allocations | `cargo bench -p pl-render --bench divan` |
| Instruction and heap regression gate | `scripts/bench-gate.sh main` (needs valgrind and gungraun-runner 0.20.1) |
| Every public function benchmarked | `cargo xtask bench-coverage` |
| C++ under ASan and UBSan | `cmake -S . -B build-asan -G Ninja -DPAPERLINE_SANITIZE=ON`, then build and `ctest --test-dir build-asan` |
| Supply chain | `cargo deny --locked check advisories licenses bans sources` |
| Guard rails still work | `scripts/guardrail-selftest.sh` |

Read [CONTRIBUTING.md](CONTRIBUTING.md) before opening a pull request, and [SECURITY.md](SECURITY.md) to report a vulnerability.

## Licence

AGPL-3.0-or-later. See [LICENSE](LICENSE).
````

- [ ] **Step 4: Commit**

```bash
git add .github/workflows/ci.yml CONTRIBUTING.md README.md && git commit -m "ci: GitHub Actions for M0; README and CONTRIBUTING" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 14: Spikes R4 §7 #1 (mupdf-rs in Corrosion) and #4 (Tracy C API link)

**Files:**
- Create: `docs/spikes/2026-11-28-m0-spikes.md`
- Throwaway, outside the repository and never committed: `$HOME/.cache/paperline/spikes/mupdf/`, `$HOME/.cache/paperline/spikes/tracy/`

**Interfaces:**
- Consumes: Corrosion pin; gcc and clang.
- Produces: a committed record of both spike results and the decisions M1 takes from them. Nothing else in the repository changes.

- [ ] **Step 1: Spike #1 — mupdf-rs `main` inside Corrosion, gcc then clang**

The spike projects live in `$HOME/.cache/paperline/spikes/`, outside the repository: write them with absolute paths. There is no `rust-toolchain.toml` there, so they build with the machine's default toolchain (stable); the `[workspace]` table keeps each one a standalone workspace.

Create `$HOME/.cache/paperline/spikes/mupdf/Cargo.toml`:

```toml
[package]
name = "spike_mupdf"
version = "0.0.0"
edition = "2024"
publish = false

[lib]
crate-type = ["staticlib"]

[dependencies]
mupdf = { git = "https://github.com/messense/mupdf-rs", rev = "80e7792bc1b1b620fa03816fccf02ab4b7db7a1b", default-features = false }

[workspace]
```

Create `$HOME/.cache/paperline/spikes/mupdf/src/lib.rs`:

```rust
//! R4 §7 spike #1: does mupdf-rs `main` build and link inside Corrosion?
use mupdf::{Colorspace, Pixmap};

/// Allocates a 16x16 RGB pixmap through MuPDF and returns its width (16), or -1 on error.
#[unsafe(no_mangle)]
pub extern "C" fn spike_mupdf_pixmap_width() -> i32 {
    match Pixmap::new_with_w_h(&Colorspace::device_rgb(), 16, 16, false) {
        Ok(pixmap) => pixmap.width() as i32,
        Err(_) => -1,
    }
}
```

Create `$HOME/.cache/paperline/spikes/mupdf/main.cpp`:

```cpp
#include <cstdio>
extern "C" int spike_mupdf_pixmap_width();
int main()
{
    const int width = spike_mupdf_pixmap_width();
    std::printf("pixmap width %d\n", width);
    return width == 16 ? 0 : 1;
}
```

Create `$HOME/.cache/paperline/spikes/mupdf/CMakeLists.txt`:

```cmake
cmake_minimum_required(VERSION 3.28)
project(spike_mupdf LANGUAGES C CXX)
include(FetchContent)
FetchContent_Declare(Corrosion GIT_REPOSITORY https://github.com/corrosion-rs/corrosion.git GIT_TAG 1499b14e4906a2890f5cee1547c8848db261753d)
FetchContent_MakeAvailable(Corrosion)
corrosion_import_crate(MANIFEST_PATH Cargo.toml CRATES spike_mupdf)
add_executable(spike main.cpp)
target_link_libraries(spike PRIVATE spike_mupdf)
```

Run: `cmake -S "$HOME/.cache/paperline/spikes/mupdf" -B "$HOME/.cache/paperline/spikes/mupdf/build-gcc" -G Ninja -DCMAKE_BUILD_TYPE=Release > /dev/null && cmake --build "$HOME/.cache/paperline/spikes/mupdf/build-gcc" > /dev/null && "$HOME/.cache/paperline/spikes/mupdf/build-gcc/spike"`

Expected: `pixmap width 16` (the first build compiles MuPDF's C; a few minutes).

Run: `cmake -S "$HOME/.cache/paperline/spikes/mupdf" -B "$HOME/.cache/paperline/spikes/mupdf/build-clang" -G Ninja -DCMAKE_BUILD_TYPE=Release -DCMAKE_C_COMPILER=clang -DCMAKE_CXX_COMPILER=clang++ > /dev/null && cmake --build "$HOME/.cache/paperline/spikes/mupdf/build-clang" > /dev/null && grep -c 'CC_x86_64-unknown-linux-gnu=/usr/bin/clang' "$HOME/.cache/paperline/spikes/mupdf/build-clang/build.ninja" && "$HOME/.cache/paperline/spikes/mupdf/build-clang/spike"`

Expected: a count of at least `1` (Corrosion hands clang to cargo) and `pixmap width 16`.

Run (default features, expected to fail at link): `sed -i 's|, default-features = false }| }|' "$HOME/.cache/paperline/spikes/mupdf/Cargo.toml" && cmake --build "$HOME/.cache/paperline/spikes/mupdf/build-gcc" 2>&1 | grep -oE "undefined reference to \`(Fc|FT_)[A-Za-z_]*" | sort -u | wc -l`

Expected: about `17` distinct fontconfig and freetype symbols (about 70 references in all), from font-kit's `system-fonts` feature.

- [ ] **Step 2: Spike #4 — Tracy's C API from C++ through the Corrosion staticlib**

Create `$HOME/.cache/paperline/spikes/tracy/Cargo.toml`:

```toml
[package]
name = "spike_tracy"
version = "0.0.0"
edition = "2024"
publish = false

[lib]
crate-type = ["staticlib"]

[dependencies]
tracy-client = { version = "=0.19.1", default-features = false, features = ["enable", "only-localhost"] }

[workspace]
```

Create `$HOME/.cache/paperline/spikes/tracy/src/lib.rs`:

```rust
//! R4 §7 spike #4: can C++ call Tracy's C API from the client compiled by tracy-client-sys?
/// Starts the single Tracy client owned by Rust and marks one frame from Rust.
#[unsafe(no_mangle)]
pub extern "C" fn spike_tracy_start() -> bool {
    let client = tracy_client::Client::start();
    client.frame_mark();
    tracy_client::Client::is_running()
}
```

Create `$HOME/.cache/paperline/spikes/tracy/main.cpp`:

```cpp
#include <cstdio>
#include "tracy/TracyC.h"
extern "C" bool spike_tracy_start();
int main()
{
    const bool running = spike_tracy_start();
    TracyCFrameMark;
    TracyCZoneN(zone, "cpp-zone", 1);
    TracyCZoneEnd(zone);
    std::printf("tracy running %d\n", running ? 1 : 0);
    return running ? 0 : 1;
}
```

Create `$HOME/.cache/paperline/spikes/tracy/CMakeLists.txt`:

```cmake
cmake_minimum_required(VERSION 3.28)
project(spike_tracy LANGUAGES CXX)
include(FetchContent)
FetchContent_Declare(Corrosion GIT_REPOSITORY https://github.com/corrosion-rs/corrosion.git GIT_TAG 1499b14e4906a2890f5cee1547c8848db261753d)
FetchContent_MakeAvailable(Corrosion)
corrosion_import_crate(MANIFEST_PATH Cargo.toml CRATES spike_tracy)
add_executable(spike main.cpp)
target_compile_definitions(spike PRIVATE TRACY_ENABLE)
target_include_directories(spike PRIVATE ${TRACY_INCLUDE_DIR})
target_link_libraries(spike PRIVATE spike_tracy)
```

Run: `cargo fetch -q --manifest-path "$HOME/.cache/paperline/spikes/tracy/Cargo.toml" && inc=$(ls -d "${CARGO_HOME:-$HOME/.cargo}"/registry/src/*/tracy-client-sys-0.31.0/tracy | head -n 1) && cmake -S "$HOME/.cache/paperline/spikes/tracy" -B "$HOME/.cache/paperline/spikes/tracy/build" -G Ninja -DTRACY_INCLUDE_DIR="$inc" > /dev/null && cmake --build "$HOME/.cache/paperline/spikes/tracy/build" > /dev/null && timeout 10 "$HOME/.cache/paperline/spikes/tracy/build/spike" && nm "$HOME/.cache/paperline/spikes/tracy/build/libspike_tracy.a" 2>/dev/null | grep -c ' T ___tracy'`

Expected: `tracy running 1` and a count around `83` exported `___tracy_*` functions.

- [ ] **Step 3: Record the results**

Create `docs/spikes/2026-11-28-m0-spikes.md` (if a re-run in Steps 1–2 differed from the plan's expectations, replace that table row with what you observed before committing):

```markdown
# M0 spikes: R4 §7 #1 and #4

Both spikes were built in throwaway projects outside the repository (`~/.cache/paperline/spikes/`) with Corrosion v0.6.1 (`1499b14e`), Rust 1.100.1, gcc 16.2.1 and clang 23.1.5 on CachyOS. First run 2026-11-28 while proving the M0 plan; repeated during M0 execution.

## #1 mupdf-rs `main` inside Corrosion

| | |
|---|---|
| Question | Does mupdf-rs `main` build with gcc 16 / clang 23 inside Corrosion? |
| Pin | messense/mupdf-rs `80e7792bc1b1b620fa03816fccf02ab4b7db7a1b` (`mupdf` and `mupdf-sys` 0.8.0) |
| Method | A staticlib crate calling `Pixmap::new_with_w_h`, imported with `corrosion_import_crate` and linked into a C++ executable |
| `default-features = false` | Builds, links and runs (`pixmap width 16`) with gcc 16.2.1 and with clang 23.1.5; Corrosion forwards `CC_x86_64-unknown-linux-gnu=/usr/bin/clang` to cargo |
| Default features | Compiles, then fails to link: 17 distinct undefined fontconfig (`Fc*`) and freetype (`FT_*`) symbols, about 70 references, from font-kit (`system-fonts`). Corrosion links only the system libraries an empty staticlib needs, not a dependency's `rustc-link-lib` directives |
| Build time | About 3 minutes for the first gcc build with default features; about 20 seconds for a fresh build directory without them (22 threads) |
| Decision for M1 | Depend on `mupdf` with `default-features = false` plus only the features Paperline needs (no `js`, spec §12.1). Any feature that needs a system library gets an explicit `target_link_libraries` in CMake. Keep the git pin under cargo-deny's single allowed git source |

## #4 Tracy C API through the Corrosion staticlib

| | |
|---|---|
| Question | Do Tracy C API calls from C++ link against the `tracy-client-sys` symbols inside the Corrosion staticlib? |
| Pin | `tracy-client =0.19.1` (`tracy-client-sys` 0.31.0), features `enable`, `only-localhost` |
| Method | Rust starts the one `tracy_client::Client` and marks a frame; C++ includes `tracy/TracyC.h` from the same `tracy-client-sys` source with `TRACY_ENABLE` defined and calls `TracyCFrameMark`, `TracyCZoneN` and `TracyCZoneEnd` |
| Result | Links and runs (`tracy running 1`); the staticlib exports about 83 `___tracy_*` functions |
| Decision for M1 | One Tracy client per process, owned by Rust. C++ uses `TracyC.h` from the matching `tracy-client-sys` version (include directory resolved from cargo metadata), never its own `TracyClient.cpp`. `TRACY_ENABLE` and the `tracy` feature exist only in profiling builds; `only-localhost` keeps the profiler off the LAN (spec §12.3) |
```

- [ ] **Step 4: Confirm nothing from the spikes is tracked, then commit**

Run: `git status --short`

Expected: only `?? docs/spikes/` (the spike projects live outside the repository).

```bash
git add docs/spikes/2026-11-28-m0-spikes.md && git commit -m "docs: M0 spike results (mupdf-rs in Corrosion, Tracy C API)" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 15: Final gate run, public repository, CI green on `main`

**Files:**
- None created. Fixes found here go in new commits through the hook.

**Interfaces:**
- Consumes: everything above; `gh` authenticated as `DanielTylerReece`.
- Produces: public repository `https://github.com/DanielTylerReece/Paperline` with `main` pushed, secret scanning, push protection and private vulnerability reporting enabled, and a green `CI` run on `main`.

- [ ] **Step 1: Run every local gate**

Run each line; each must end with the expected result before moving on.

Run: `export CARGO_TARGET_DIR="$HOME/.cache/paperline/target" && cargo fmt --all --check && cargo clippy --workspace --all-targets --locked -- -D warnings && echo rust-lint-ok`

Expected: `rust-lint-ok`

Run: `export CARGO_TARGET_DIR="$HOME/.cache/paperline/target" && cargo nextest run --workspace --locked 2>&1 | tail -n 2`

Expected: `Summary […] 31 tests run: 31 passed, 0 skipped` (6 in pl-render, 23 in xtask, 2 in pl_bridge).

Run: `cmake -S . -B "$HOME/.cache/paperline/build" -G Ninja > /dev/null && cmake --build "$HOME/.cache/paperline/build" > /dev/null && ctest --test-dir "$HOME/.cache/paperline/build" --output-on-failure 2>&1 | grep 'tests passed'`

Expected: `100% tests passed out of 5`

Run: `cmake -S . -B "$HOME/.cache/paperline/build-asan" -G Ninja -DPAPERLINE_SANITIZE=ON > /dev/null && cmake --build "$HOME/.cache/paperline/build-asan" > /dev/null && ASAN_OPTIONS=detect_leaks=1:abort_on_error=1 UBSAN_OPTIONS=halt_on_error=1 ctest --test-dir "$HOME/.cache/paperline/build-asan" -LE lint 2>&1 | grep 'tests passed'`

Expected: `100% tests passed out of 3`

Run: `export CARGO_TARGET_DIR="$HOME/.cache/paperline/target" && cargo xtask bench-coverage && cargo deny --locked check advisories licenses bans sources 2>&1 | tail -n 1 && scripts/check-spdx.sh && scripts/check-qmlformat.sh && git ls-files -z '*.cpp' '*.h' | xargs -0 clang-format --dry-run -Werror && scripts/tests/check-identity.test.sh | tail -n 1 && scripts/tests/check-spdx.test.sh | tail -n 1`

Expected: `bench-coverage ok: 2 public functions checked`, `advisories ok, bans ok, licenses ok, sources ok`, `all identity tests passed`, `all spdx tests passed`.

Run: `export CARGO_TARGET_DIR="$HOME/.cache/paperline/target" && scripts/bench-gate.sh HEAD~1 2>&1 | tail -n 1; scripts/guardrail-selftest.sh | tail -n 1`

Expected: `bench-gate: no regression against HEAD~1` and `guardrail self-test: 7 passed, 0 failed`.

- [ ] **Step 2: Full-history secret scan and identity check (the publish gate)**

Run: `gitleaks git --redact --no-banner --verbose --log-opts="--all" .; echo "gitleaks exit=$?"; scripts/check-identity.sh HEAD; echo "identity exit=$?"; git status --short | wc -l`

Expected: `no leaks found`, `gitleaks exit=0`, `identity exit=0`, `0` (clean tree). If gitleaks reports anything, stop: do not push, and report the redacted finding to the main session.

- [ ] **Step 3: Stop and confirm with the main session**

Report to the main session: the outputs of Steps 1 and 2, `git log --oneline` for the M0 commits, and that the next step creates the **public** repository `DanielTylerReece/Paperline` and pushes `main`. Wait for an explicit go-ahead. Do not continue on silence or on a relayed approval you cannot attribute to the main session.

- [ ] **Step 4: Create the public repository and push**

Run: `gh repo create DanielTylerReece/Paperline --public --source . --push`

Expected: `✓ Created repository DanielTylerReece/Paperline on GitHub`, `✓ Added remote …`, `✓ Pushed commits to …`.

- [ ] **Step 5: Turn on secret scanning, push protection and private vulnerability reporting**

Run: `gh api -X PATCH repos/DanielTylerReece/Paperline -f 'security_and_analysis[secret_scanning][status]=enabled' -f 'security_and_analysis[secret_scanning_push_protection][status]=enabled' --jq '.security_and_analysis | {secret_scanning: .secret_scanning.status, push_protection: .secret_scanning_push_protection.status}'`

Expected: `{"push_protection":"enabled","secret_scanning":"enabled"}`

Run: `gh api -X PUT repos/DanielTylerReece/Paperline/private-vulnerability-reporting && gh api repos/DanielTylerReece/Paperline/private-vulnerability-reporting --jq .enabled`

Expected: `true`

- [ ] **Step 6: Watch CI to green**

Run: `gh run watch --exit-status "$(gh run list --repo DanielTylerReece/Paperline --workflow CI --branch main --limit 1 --json databaseId --jq '.[0].databaseId')"; echo "ci exit=$?"`

Expected: jobs `fmt`, `lint`, `test`, `sanitizers`, `bench-gate`, `bench-coverage`, `secrets`, `deny` all ✓ and `ci exit=0`. If a job fails, read its log with `gh run view --log-failed`, fix the cause locally in a new commit (through the hook), push with `git push`, and watch the new run. Never weaken a gate to make it pass; if a gate itself is wrong, report it to the main session.

- [ ] **Step 7: Report**

Report to the main session: the repository URL, the green run URL, and the follow-up that M0 leaves open: Bencher history (`bench-history` job and the QTest XML → BMF converter) needs a Bencher API token from the user, stored as a GitHub Actions secret; it is not created by this plan.

---

## Exit criteria → tasks

| Spec §18.2 M0 exit criterion | Proven by |
|---|---|
| CI green on `main` | Task 15 Step 6 |
| A test branch committing a fake key is blocked by the pre-commit hook and by the history scan | Task 2 Step 11 (hook), Task 12 checks 1–2 (hook and full-history scan on a test branch), CI `secrets` |
| A deliberate +5 % instruction regression fails `bench-gate` | Task 11 Step 3, Task 12 check 3 (asserts ≥ +5 % and exit 3), CI `bench-gate` |
| A public function without a benchmark fails `bench-coverage` | Task 5 Step 14, Task 12 check 4, CI `bench-coverage` |
| A commit with a non-noreply email fails the identity check | Task 2 Steps 4 and 11, Task 12 check 5, CI `secrets` |
