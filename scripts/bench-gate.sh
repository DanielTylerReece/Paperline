#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# gungraun regression gate (spec §16.3 `bench-gate`). Benchmarks <base-rev> and the working tree
# in one run, then fails if the working tree regresses any benchmark by more than:
#   Callgrind instructions (ir) +2 %, DHAT total bytes +2 %, DHAT total blocks +2 %.
# Only crates with a gungraun bench in both trees are compared. A crate whose bench is new in the
# working tree records a baseline, is reported as "new, not compared" and can never regress; a crate
# whose bench is gone from the working tree is reported and skipped.
# Within a compared crate every benchmark that ran at <base-rev> must still be compared: its Callgrind
# Instructions line needs a value on both sides. gungraun does not enforce this (a benchmark it has no
# baseline for gets one recorded and passes), so the gate reads gungraun's output and exits 1 when:
#   - a case of <base-rev> is gone from the working tree (renamed or removed), unless bench-removed.toml
#     lists it with a reason;
#   - bench-removed.toml lists a benchmark that still runs in the working tree (a stale entry);
#   - a benchmark of <base-rev> has no Callgrind Instructions comparison, or a run printed no benchmark.
# Keep a case's id to keep comparing it. A new case, and a new metric or tool on an existing case, has
# no base value; it is recorded and never fails the gate.
# Usage: scripts/bench-gate.sh <base-rev>
# Exit: 0 = no regression, 3 = regression, other = error. A benchmark of <base-rev> that was not compared
# exits 1, even when another one regressed. Needs valgrind and gungraun-runner 0.20.1.
set -euo pipefail

limits=(--callgrind-limits='ir=2%' --dhat-limits='totalbytes=2%,totalblocks=2%')

# gungraun-runner 0.20.1 terminal output (src/runner/format.rs): a benchmark starts with an unindented header
# `<module path>[ <id>[:<args>]]`, here `gungraun::benches::<case> case:(<setup>)`. The args are display text,
# truncated, so a benchmark is identified by `<module path> <id>`. Indented lines follow: a tool headline
# `  ======= <TOOL> ====` before each tool's section (Callgrind's only when another tool also runs, so lines before
# any headline are Callgrind's), and metric lines `  <field>:<padding><working tree>|<base> (<change>)`, with N/A
# on a side that has no value. Regression lines (unindented, on stderr) sit between tool sections, so a benchmark's
# lines end only at the next header or at the `Gungraun result:` summary.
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

# read_removed <bench-removed.toml>: prints its entries as `<package>\t<id>\t<reason>` lines, in file order. It
# reads only the subset that file documents: comments, blank lines, `[[removed]]` and `package`, `id` and `reason`
# set to plain "..." strings (no escapes, no tabs), each once per entry, all three present, the reason not blank,
# and no package and id listed twice. Anything else is refused with the file and line (returns 1).
read_removed() {
  awk '
    function refuse(line, why) { print "bench-gate: " FILENAME ":" line ": " why > "/dev/stderr"; bad = 1; exit 1 }
    function flush(   k, reason) {
      if (!open) return
      for (k = 1; k <= 3; k++) {
        if (!(keys[k] in entry)) refuse(start, "the [[removed]] entry has no " keys[k])
      }
      reason = entry["reason"]; gsub(/^[[:space:]]+|[[:space:]]+$/, "", reason)
      if (reason == "") refuse(start, "the [[removed]] entry has an empty reason")
      if (entry["package"] == "") refuse(start, "the [[removed]] entry has an empty package")
      if (entry["id"] == "") refuse(start, "the [[removed]] entry has an empty id")
      if ((entry["package"], entry["id"]) in listed) {
        refuse(start, entry["id"] " of " entry["package"] " is listed twice")
      }
      listed[entry["package"], entry["id"]] = 1
      print entry["package"] "\t" entry["id"] "\t" reason
      open = 0
      split("", entry)
    }
    BEGIN { split("package id reason", keys, " ") }
    /^[[:space:]]*(#.*)?$/ { next }
    /^[[:space:]]*\[\[[[:space:]]*removed[[:space:]]*\]\][[:space:]]*(#.*)?$/ { flush(); open = 1; start = FNR; next }
    /^[[:space:]]*(package|id|reason)[[:space:]]*=/ {
      if (!open) refuse(FNR, "a key outside a [[removed]] entry")
      key = $0; sub(/^[[:space:]]*/, "", key); sub(/[[:space:]]*=.*/, "", key)
      value = $0; sub(/^[^=]*=[[:space:]]*/, "", value)
      if (value !~ /^"[^"\\]*"[[:space:]]*(#.*)?$/) refuse(FNR, "the value of " key " must be a plain \"...\" string (no escapes)")
      sub(/^"/, "", value); sub(/".*/, "", value)
      if (index(value, "\t")) refuse(FNR, "the value of " key " holds a tab")
      if (key in entry) refuse(FNR, "repeated key " key)
      entry[key] = value
      next
    }
    { refuse(FNR, "only comments, [[removed]] and package, id and reason = \"...\" are allowed here") }
    END { if (!bad) flush() }
  ' "$1"
}

# check_compared <package> <base sha> <file of base ids> <read_removed output> <log of the working-tree run>:
# reports each benchmark of the run as compared or new, each base benchmark gone from the run as removed on purpose
# (listed for <package>) or not compared, and each listed entry that still runs (stale) or ran at neither revision.
# Only a base benchmark's Callgrind Instructions line decides whether it was compared. Returns 1 when the run fell
# short: a base benchmark not compared, a stale entry, or no benchmark printed at all.
check_compared() {
  awk -v package="$1" -v base_sha="$2" -v header_re="$header_re" "$benchmark_awk"'
    function short(why) { print "bench-gate: " package ": " why; bad = 1 }
    function note(what) { print "bench-gate: " package ": " what }
    function finish(   values, head, old, line) {
      if (id == "") return
      if (!(id in base)) {
        note(id " is new, not compared")
      } else if (core == "") {
        short(id " was not compared against " base_sha ": its output has no Callgrind Instructions line")
      } else {
        values = core; sub(/^[^:]*:[[:space:]]*/, "", values)
        head = values; sub(/\|.*/, "", head)
        old = values; sub(/^[^|]*\|/, "", old); sub(/[[:space:]].*/, "", old)
        if (!index(values, "|") || head == "" || head == "N/A" || old == "" || old == "N/A") {
          line = core; sub(/^[[:space:]]+/, "", line); gsub(/[[:space:]]+/, " ", line)
          short(id " was not compared against " base_sha ", its Callgrind line reads: " line)
        } else {
          compared++
        }
      }
      id = ""
    }
    FILENAME == ARGV[1] { if ($0 != "") { base[$0] = 1; order[++nbase] = $0 }; next }
    FILENAME == ARGV[2] {
      split($0, entry, "\t")
      if (entry[1] == package) { reason[entry[2]] = entry[3]; listed[++nlisted] = entry[2] }
      next
    }
    $0 ~ header_re { finish(); id = benchmark_id($0); seen[id] = 1; headers++; tool = "CALLGRIND"; core = ""; next }
    /^Gungraun result:/ { finish(); next }
    id != "" && /^[[:space:]]+=+ [^ =]+ =+/ { tool = $0; sub(/^[[:space:]]+=+ /, "", tool); sub(/ .*/, "", tool); next }
    id != "" && tool == "CALLGRIND" && core == "" && /^[[:space:]]+Instructions:/ { core = $0 }
    END {
      finish()
      expected = 0
      for (i = 1; i <= nbase; i++) {
        b = order[i]
        if (b in seen) {
          expected++
        } else if (b in reason) {
          note(b " ran at " base_sha " and was removed on purpose (bench-removed.toml: " reason[b] ")")
        } else {
          expected++
          short(b " ran at " base_sha " but not in the working tree, so it was not compared (to remove it on purpose, list it in bench-removed.toml with a reason; to keep comparing it, keep its id)")
        }
      }
      for (i = 1; i <= nlisted; i++) {
        l = listed[i]
        if (l in seen) {
          short("bench-removed.toml lists " l ", which still runs in the working tree; delete that entry")
        } else if (!(l in base)) {
          note("bench-removed.toml lists " l ", which ran at neither " base_sha " nor the working tree; the entry can be deleted")
        }
      }
      if (headers == 0) {
        short("the run printed no benchmark header")
      } else if (expected > 0 && compared == 0) {
        short("the compare run compared no benchmark")
      }
      if (nbase > 0) print "bench-gate: " package ": " (compared + 0) " of " nbase " benchmarks at " base_sha " compared"
      exit bad
    }' "$3" "$4" "$5"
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

# Sourced by scripts/tests/bench-gate.test.sh: define the functions above, run nothing.
if [[ "${BASH_SOURCE[0]}" != "$0" ]]; then return 0; fi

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

# Deliberate removals, read from the working tree: the change that removes a case carries its entry. Read before
# anything is built, so a malformed file fails at once.
removed="$work/removed.tsv"
: >"$removed"
if [[ -e "$root/bench-removed.toml" ]] && ! read_removed "$root/bench-removed.toml" >"$removed"; then
  exit 1
fi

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
    log="$work/$package.log"
    if ! (cd "$root" && cargo bench --locked -p "$package" --bench gungraun -- --save-baseline=base) 2>&1 | tee "$log"; then
      echo "bench-gate: $package (new) failed to benchmark" >&2
      exit 1
    fi
    # No base benchmarks, so nothing is compared; this still catches a stale bench-removed.toml entry.
    : >"$work/$package.base.ids"
    if ! check_compared "$package" "$base_sha" "$work/$package.base.ids" "$removed" "$log"; then
      incomplete=1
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
  if ! check_compared "$package" "$base_sha" "$work/$package.base.ids" "$removed" "$log"; then
    incomplete=1
  fi
done
if ((status == 3)); then
  echo "bench-gate: REGRESSION against $base_rev" >&2
fi
if ((incomplete)); then
  echo "bench-gate: INCOMPLETE comparison against $base_rev: see the reasons above" >&2
  exit 1
fi
if ((status != 3)); then
  echo "bench-gate: no regression against $base_rev"
fi
exit "$status"
