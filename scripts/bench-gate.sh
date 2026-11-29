#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# gungraun regression gate (spec §16.3 `bench-gate`). Benchmarks <base-rev> and the working tree
# in one run, then fails if the working tree regresses any benchmark by more than:
#   Callgrind instructions (ir) +2 %, DHAT total bytes +2 %, DHAT total blocks +2 %.
# Only crates with a gungraun bench in both trees are compared. A crate whose bench is new in the
# working tree records a baseline, is reported as "new, not compared" and can never regress; a crate
# whose bench is gone from the working tree is reported and skipped.
# Within a compared crate every benchmark that ran at <base-rev> must be compared on all three limited
# metrics. gungraun does not enforce this: a benchmark it has no baseline for gets one recorded and
# passes. So a case renamed or removed in the working tree fails the gate (exit 1), as does any
# benchmark of <base-rev> shown without a value on one side, and a compare run that compared nothing.
# Keep a case's id to keep comparing it. A case new in the working tree is reported as "new, not
# compared" and can never fail the gate.
# Usage: scripts/bench-gate.sh <base-rev>
# Exit: 0 = no regression, 3 = regression, other = error. A benchmark of <base-rev> that was not compared
# exits 1, even when another one regressed. Needs valgrind and gungraun-runner 0.20.1.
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
# The names gungraun prints for those limited metrics; each must show a value on both sides to count as compared.
limited_metrics='Instructions,Total bytes,Total blocks'

# gungraun-runner 0.20.1 terminal output (src/runner/format.rs): a benchmark starts with an unindented header
# `<module path>[ <id>[:<args>]]`, here `gungraun::benches::<case> case:(<setup>)`. The args are display text,
# truncated, so a benchmark is identified by `<module path> <id>`. Indented lines follow; a metric line is
# `  <field>:<padding><working tree>|<base> (<change>)`, with N/A on a side that has no value. Regression lines
# (unindented, on stderr) sit between tool sections, so a benchmark's lines end only at the next header or at the
# `Gungraun result:` summary.
# shellcheck disable=SC2016 # awk source, not shell expansions
benchmark_awk='
{ gsub(/\033\[[0-9;]*m/, "") }
function benchmark_id(line,   n, f, id) {
  n = split(line, f, " ")
  id = n > 1 ? f[2] : ""
  sub(/:.*/, "", id)
  return id == "" ? f[1] : f[1] " " id
}
'
header_re='^[A-Za-z_][A-Za-z0-9_]*(::[A-Za-z_][A-Za-z0-9_]*)+( |$)'

# benchmark_ids <log>: the id of every benchmark in the output of one gungraun run, one per line.
benchmark_ids() {
  awk -v header_re="$header_re" "$benchmark_awk"'
    $0 ~ header_re { print benchmark_id($0) }' "$1"
}

# check_compared <package> <file of base ids> <log of the compare run>: reports each benchmark of the compare run
# as compared or new, then every way the run fell short of comparing a benchmark that ran at the base: a value
# missing on one side, a limited metric not compared, a base benchmark absent, or nothing compared at all.
# Returns 1 when it fell short.
check_compared() {
  awk -v package="$1" -v base_sha="$base_sha" -v header_re="$header_re" -v limited="$limited_metrics" "$benchmark_awk"'
    function short(why) { print "bench-gate: " package ": " why; bad = 1 }
    function finish(   i) {
      if (id == "") return
      if (!(id in base)) {
        print "bench-gate: " package ": " id " is new, not compared"
      } else if (missing != "") {
        short(id " was not compared against " base_sha ", a value is N/A: " missing)
      } else {
        for (i = 1; i <= nlimited; i++) {
          if (!(metric[i] in both)) {
            short(id " was not compared against " base_sha " on " metric[i])
            id = ""
            return
          }
        }
        compared++
      }
      id = ""
    }
    BEGIN { nlimited = split(limited, metric, ",") }
    FILENAME == ARGV[1] { if ($0 != "") { base[$0] = 1; order[++nbase] = $0 }; next }
    $0 ~ header_re { finish(); id = benchmark_id($0); seen[id] = 1; missing = ""; split("", both); next }
    /^Gungraun result:/ { finish(); next }
    id != "" && /^[[:space:]]+[^:|]+:[^|]*\|/ {
      field = $0; sub(/^[[:space:]]+/, "", field); sub(/[[:space:]]*:.*/, "", field)
      values = $0; sub(/^[^:]*:[[:space:]]*/, "", values)
      head = values; sub(/\|.*/, "", head)
      old = values; sub(/^[^|]*\|/, "", old); sub(/[[:space:]].*/, "", old)
      if (head == "N/A" || old == "N/A") {
        if (missing == "") { missing = $0; sub(/^[[:space:]]+/, "", missing); gsub(/[[:space:]]+/, " ", missing) }
      } else if (head != "" && old != "") {
        both[field] = 1
      }
    }
    END {
      finish()
      for (i = 1; i <= nbase; i++) {
        if (!(order[i] in seen)) {
          short(order[i] " ran at " base_sha " but not in the working tree, so it was not compared (a renamed or removed case fails the gate; keep its id to keep comparing it)")
        }
      }
      if (compared == 0) short("the compare run compared no benchmark")
      print "bench-gate: " package ": " (compared + 0) " of " nbase " benchmarks at " base_sha " compared"
      exit bad
    }' "$2" "$3"
}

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
    cargo bench --locked -p "$package" --bench gungraun -- --save-baseline=base) 2>&1 | tee "$work/$package.base.log"; then
    echo "bench-gate: $package failed to benchmark at $base_rev" >&2
    exit 1
  fi
  benchmark_ids "$work/$package.base.log" >"$work/$package.base.ids"
  if [[ ! -s "$work/$package.base.ids" ]]; then
    echo "bench-gate: $package at $base_rev printed no benchmark header, so nothing could be compared" >&2
    exit 1
  fi
done

status=0
incomplete=0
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
  if ! check_compared "$package" "$work/$package.base.ids" "$log"; then
    incomplete=1
  fi
done
if ((status == 3)); then
  echo "bench-gate: REGRESSION against $base_rev" >&2
fi
if ((incomplete)); then
  echo "bench-gate: INCOMPLETE comparison against $base_rev: a benchmark that ran there was not compared (see above)" >&2
  exit 1
fi
if ((status != 3)); then
  echo "bench-gate: no regression against $base_rev"
fi
exit "$status"
