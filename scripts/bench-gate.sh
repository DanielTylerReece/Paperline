#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# gungraun regression gate (spec §16.3 `bench-gate`). Benchmarks <base-rev> and the working tree
# in one run, then fails if the working tree regresses any benchmark by more than:
#   Callgrind instructions (ir) +2 %, DHAT total bytes +2 %, DHAT total blocks +2 %.
# Only crates with a gungraun bench in both trees are compared. A crate whose bench is new in the
# working tree records a baseline, is reported as "new, not compared" and can never regress; a crate
# whose bench is gone from the working tree is reported and skipped.
# Usage: scripts/bench-gate.sh <base-rev>
# Exit: 0 = no regression, 3 = regression, other = error. Needs valgrind and gungraun-runner 0.20.1.
set -euo pipefail

base_rev=${1:?usage: scripts/bench-gate.sh <base-rev>}
root=$(git rev-parse --show-toplevel)
work=$(mktemp -d)
# shellcheck disable=SC2329 # invoked by trap EXIT; shellcheck 0.11 misses trap use when the script ends in exit
cleanup() {
  git -C "$root" worktree remove --force "$work/base" >/dev/null 2>&1 || true
  git -C "$root" worktree prune >/dev/null 2>&1 || true
  rm -rf "$work"
}
trap cleanup EXIT

export GUNGRAUN_HOME="$work/gungraun"  # one results tree, so head finds the base baseline
export GUNGRAUN_COLOR=never
# Only this checkout may build into CARGO_TARGET_DIR (and its build dir, if configured separately); a foreign
# checkout (worktree, clone) must use its own subdirectory, as <base-rev> does below. Absolute, so `cd` never moves it.
CARGO_TARGET_DIR=$(realpath -m -s -- "${CARGO_TARGET_DIR:-$root/target}")
export CARGO_TARGET_DIR
# <base-rev> builds in its own target and build dir. Cargo gives a workspace crate the same artifact
# path in both checkouts and decides freshness by mtime, so in a shared dir the working tree would
# reuse the base binary whenever its edits are older than the base build (always, in CI).
base_target="$CARGO_TARGET_DIR/bench-gate-base"
limits=(--callgrind-limits='ir=2%' --dhat-limits='totalbytes=2%,totalblocks=2%')

# The [package] name in Cargo.toml $1, tolerating spacing and comments; prints nothing if there is none.
package_name() {
  awk -F'"' '
    /^[[:space:]]*\[/ { p = ($0 ~ /^[[:space:]]*\[[[:space:]]*package[[:space:]]*\][[:space:]]*(#.*)?$/) }
    p && /^[[:space:]]*name[[:space:]]*=/ { print $2; exit }
  ' "$1"
}

# Sets array $2 to the package names of the crates in tree $1 that have a benches/gungraun.rs.
# Exits 1 when such a crate's Cargo.toml yields no [package] name, so no crate is dropped silently.
gungraun_packages() {
  local -n packages_out=$2
  local bench manifest name
  packages_out=()
  for bench in "$1"/crates/*/benches/gungraun.rs; do
    [[ -f "$bench" ]] || continue
    manifest="$(dirname "$(dirname "$bench")")/Cargo.toml"
    if ! name=$(package_name "$manifest") || [[ -z "$name" ]]; then
      echo "bench-gate: $manifest has a benches/gungraun.rs but no [package] name" >&2
      exit 1
    fi
    packages_out+=("$name")
  done
}

head_packages=()
gungraun_packages "$root" head_packages
declare -A in_head=()
for package in "${head_packages[@]}"; do
  in_head[$package]=1
done

git -C "$root" worktree add --quiet --detach "$work/base" "$base_rev"
base_sha=$(git -C "$work/base" rev-parse --short HEAD)
base_packages=()
gungraun_packages "$work/base" base_packages
declare -A in_base=()
for package in "${base_packages[@]}"; do
  in_base[$package]=1
  if [[ -z "${in_head[$package]:-}" ]]; then
    echo "bench-gate: $package has no gungraun bench in the working tree, not compared"
    continue
  fi
  echo "bench-gate: baseline $package at $base_sha"
  if ! (cd "$work/base" && CARGO_TARGET_DIR="$base_target" CARGO_BUILD_BUILD_DIR="$base_target" \
    cargo bench --locked -p "$package" --bench gungraun -- --save-baseline=base); then
    echo "bench-gate: $package failed to benchmark at $base_rev" >&2
    exit 1
  fi
done

status=0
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
