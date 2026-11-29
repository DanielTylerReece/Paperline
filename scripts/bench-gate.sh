#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# gungraun regression gate (spec §16.3 `bench-gate`). Benchmarks <base-rev> and the working tree
# in one run, then fails if the working tree regresses any benchmark by more than:
#   Callgrind instructions (ir) +2 %, DHAT total bytes +2 %, DHAT total blocks +2 %.
# Only crates whose gungraun bench exists at <base-rev> are compared; a crate whose bench is new in
# the working tree records a baseline, is reported as "new, not compared" and can never regress.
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
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$root/target}" # the working tree builds here
# <base-rev> builds in its own target dir. Cargo gives a workspace crate the same artifact path in
# both checkouts and decides freshness by mtime, so in a shared dir the working tree would reuse the
# base binary whenever its edits are older than the base build (always, in CI).
base_target="$CARGO_TARGET_DIR/bench-gate-base"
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
declare -A in_base=()
for package in "${base_packages[@]}"; do
  in_base[$package]=1
  echo "bench-gate: baseline $package at $(git -C "$work/base" rev-parse --short HEAD)"
  (cd "$work/base" && CARGO_TARGET_DIR="$base_target" cargo bench --locked -p "$package" --bench gungraun -- --save-baseline=base)
done

status=0
mapfile -t head_packages < <(gungraun_packages "$root")
for package in "${head_packages[@]}"; do
  if [[ -z "${in_base[$package]:-}" ]]; then
    # No bench at <base-rev>: record a baseline without limits. A failure here is an error (exit 1),
    # never a regression (exit 3).
    echo "bench-gate: $package is new, not compared"
    if ! (cd "$root" && cargo bench --locked -p "$package" --bench gungraun -- --save-baseline=base); then
      echo "bench-gate: $package (new) failed to benchmark" >&2
      exit 1
    fi
    continue
  fi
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
