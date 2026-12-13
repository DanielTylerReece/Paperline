#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# gungraun regression gate (spec §16.3 `bench-gate`). Benchmarks <base-rev> and the working tree
# in one run, then fails (exit 3) if the working tree regresses any benchmark:
#   Callgrind instructions (ir): a rise over BOTH +2 % AND +16 instructions. A rise over +2 % that is not over +16
#     instructions passes and is printed as a notice; a rise of 2 % or less passes silently. On a case of about 100
#     instructions 2 % is 2 instructions, below binary-layout noise (glibc's memcmp takes another path when a key
#     literal moves across a page boundary). gungraun's own limits are percent or absolute, not both, so the gate
#     applies this rule itself to the numbers it reads from gungraun's output.
#   DHAT total bytes and total blocks: a rise over +2 % (one binary allocates the same on every run). A case whose
#     allocations also depend on how threads interleave under valgrind can move with any change to the binary; for
#     such a case bench-noise.toml may let ONE metric rise up to its entry's limit_pct (a whole number over 2, at most
#     10), printed as a notice over +2 %. Every other metric of that case, and every other case, keeps +2 %. gungraun
#     enforces the DHAT limits too (--dhat-limits; one limit per metric for a whole run, so a package's limit is the
#     highest limit_pct its entries give that metric plus 0.5, else 2 %; see dhat_limits_flag), and the gate checks
#     every case against its own limit, so every regression line reads `old -> new (+change, +percent)`.
#   A bench-noise.toml entry may also name a case's Callgrind instructions (metric instructions), for a case whose
#     instruction count moves the same way: its +2 % becomes the entry's limit_pct, a rise over +2 % within it is a
#     notice, and a rise over it still fails only when it is also over +16 instructions, so an entry never makes the
#     rule stricter. gungraun gets no instruction limit, so such an entry changes only the gate's own check.
# A value the gate has to compare but cannot read fails closed (exit 1).
# Crates are the gungraun packages of each tree (crates/*/benches/gungraun.rs), compared by package
# name; a package renamed in place (same crate directory) is compared under its new name. A crate whose
# bench is new in the working tree records a baseline, is reported as "new, not compared" and can never
# regress; a crate whose bench is gone from the working tree is reported and skipped.
# Each run is checked against the cases its cases.rs declares (`cargo xtask bench-cases`, read with
# this checkout's xtask at both revisions): every declared case printed, nothing else printed, nothing
# filtered. An empty case list printing nothing is an empty bench and passes.
# Within a compared crate every benchmark that ran at <base-rev> must still be compared: numbers on both
# sides of its Callgrind Instructions line, and a working-tree value for each limited DHAT metric it
# reported at <base-rev>. gungraun does not enforce this (a benchmark it has no baseline for gets one
# recorded and passes), so the gate reads gungraun's output and exits 1 when:
#   - a case of <base-rev> is gone from the working tree (renamed or removed), unless bench-removed.toml
#     lists it with a reason;
#   - bench-removed.toml lists a benchmark that still runs in the working tree (a stale entry), or a
#     package that has no gungraun bench in the working tree;
#   - bench-noise.toml is malformed, or lists a package with no gungraun bench in the working tree, or a case its
#     cases.rs does not declare there (a stale entry); every entry is checked, in a restricted run too, before anything
#     is benchmarked;
#   - a benchmark of <base-rev> was not compared, or lost a limited DHAT metric;
#   - a benchmark of the working tree measured 0 Callgrind instructions (its function never ran);
#   - a run's output does not match its cases.rs.
#   - a `worker:` case did not run its worker function exactly once (`cargo xtask worker-calls`, read from the
#     Callgrind output of the working-tree run): a setup or a drop that also ran it inflates the case.
# Keep a case's id to keep comparing it. A new case, and a new metric or tool on an existing case, has
# no base value; it is recorded and never fails the gate.
# BENCH_GATE_ONLY_PACKAGE=<package>, for scripts/guardrail-selftest.sh only (its probes edit only pl-render), builds,
# runs and compares that one package at both revisions, and says so in the first line and in the verdict line. Unset
# or empty, every crate is compared. It is honoured only in a local run (GITHUB_JOB and GITHUB_ACTIONS both unset or
# empty) and in the CI guardrails job (GITHUB_JOB=guardrails, its id in .github/workflows/ci.yml); in any other CI job,
# the bench-gate job however it is named, and in a CI step with no GITHUB_JOB, it is refused (exit 2), so the real
# gate is never narrowed. It is also refused for a package that is not a workspace member with a benches/cases.rs and
# a gungraun bench.
# gungraun runs each package's benchmarks N at a time (--parallel=N): N is the number of CPUs in this process's affinity
# mask (a run pinned with taskset uses its own; OMP_NUM_THREADS and OMP_THREAD_LIMIT, which `nproc` would follow, are
# ignored), or BENCH_GATE_PARALLEL=<N>, a whole number from 1 to 9999 (anything else is refused, exit 2, before
# anything is built). Each case still runs in Valgrind processes of its own, and gungraun
# prints the results in the order it started the cases, so the output read below is a serial run's (Task G12 A/B, three
# serial and three parallel runs of pl-logic and pl-device: every value matched its serial runs, or moved only in a case
# whose threads interleave, by no more than its serial runs moved or within +2 %). The packages serial_packages lists
# (pl-store, pl-sync) run their cases one at a time at both revisions instead: their DHAT counts moved under --parallel
# alone (the list says why, and when to add a package).
# Cargo starts each bench binary through a runner that execs it from a link of one fixed path, <work dir>/bench/gungraun
# (write_runner), at both revisions: the base's binary lives 16 bytes deeper (bench-gate-base/) than the working tree's,
# and a case's counts can depend on the length of the path a binary is started from (argv[0] is in every case process's
# heap; Task G12: pl-logic's notify_new measured 597 instructions from the base's path and 732 from the working tree's,
# one binary). A run that did not go through the runner (a target.<triple>.runner in a cargo config wins over the
# cfg(all()) runner this script passes) exits 1.
# A package none of whose inputs changed is skipped at both revisions: `cargo xtask bench-affected <base-rev>` says, for
# each gungraun package, whether a workspace member in its dependency closure (its own crate, its dependencies, its
# dev-dependencies and theirs, transitively) differs between <base-rev> and the working tree, untracked files included;
# a changed path that lies in no member, or in xtask, runs every package (xtask/src/bench_affected.rs has the rules).
# The gate prints each decision, and its verdict line names the skipped packages. It selects in a local run and in a CI
# pull_request run only: a CI run of any other event (a push to main: the backstop that benchmarks everything) and a
# run with BENCH_GATE_FULL=1 benchmark every package (any other non-empty BENCH_GATE_FULL is refused, exit 2, before
# anything is built), and a run restricted by BENCH_GATE_ONLY_PACKAGE does not select. bench-affected must answer for
# each gungraun package exactly once, else the gate exits 1 before anything is built.
# Usage: scripts/bench-gate.sh <base-rev>
# Exit: 0 = no regression, 3 = regression, other = error. A benchmark of <base-rev> that was not compared
# exits 1, even when another one regressed. Needs valgrind and gungraun-runner 0.20.1.
set -euo pipefail

# The limits of the header comment. gungraun gets only the DHAT limits, per package (dhat_limits_flag), because given
# --callgrind-limits it would fail an instruction rise on the percentage alone; check_limits applies every limit, each
# case against its own.
ir_limit_pct=2
ir_limit_abs=16
dhat_limit_pct=2
noise_limit_max=10 # the highest limit_pct a bench-noise.toml entry may give
noise_gungraun_margin=0.5 # added to an allowance in gungraun's --dhat-limits (dhat_limits_flag says why)

# gungraun-runner 0.20.1 terminal output (src/runner/format.rs): a benchmark starts with an unindented header
# `<module path>[ <id>[:<args>]]`, here `gungraun::benches::<case> case:(<setup>)`. The args are display text,
# truncated, so a benchmark is identified by `<module path> <id>`. Indented lines follow: a tool headline
# `  ======= <TOOL> ====` before each tool's section (Callgrind's only when another tool also runs, so lines before
# any headline are Callgrind's), and metric lines `  <field>:<padding><working tree>|<base> (<change>)`, with N/A
# on a side that has no value. Regression lines (unindented, on stderr) sit between tool sections, so a benchmark's
# lines end only at the next header or at the `Gungraun result: ...; <n> filtered; <n> benchmarks finished` summary.
# A header segment is anything but spaces and colons, so non-ASCII and raw identifiers read too; each run is
# checked against its cases.rs, so a line this misreads cannot pass unnoticed.
# shellcheck disable=SC2016 # awk source, not shell expansions
benchmark_awk='
{ gsub(/\033\[[0-9;]*m/, "") }
function benchmark_id(line,   n, f, id) {
  n = split(line, f, " ")
  id = n > 1 ? f[2] : ""
  sub(/:.*/, "", id)
  return id == "" ? f[1] : f[1] " " id
}
function tool_of(line,   t) { t = line; sub(/^[[:space:]]+=+ /, "", t); sub(/ .*/, "", t); return t }
function field_of(line,   f) { f = line; sub(/^[[:space:]]+/, "", f); sub(/[[:space:]]*:.*/, "", f); return f }
# Sets side_new and side_old to the two values of a metric line ("" when the line has no "|").
function sides(line,   v) {
  v = line; sub(/^[^:]*:[[:space:]]*/, "", v)
  side_new = v; sub(/\|.*/, "", side_new)
  side_old = ""
  if (index(v, "|")) { side_old = v; sub(/^[^|]*\|/, "", side_old); sub(/[[:space:]].*/, "", side_old) }
}
'
header_re='^[^[:space:]:]+(::[^[:space:]:]+)+( |$)'
headline_re='^[[:space:]]+=+ [^ =]+ =+'
# scan_awk: the one copy of the rules that read the benchmarks of a gungraun log (format above), shared by
# base_benchmarks, check_compared and check_limits. For each benchmark they set id, seen[id], core (its Callgrind
# Instructions line, "" when it has none) and dhat[<field>] (its DHAT `Total bytes` and `Total blocks` lines), and count
# headers. They call finish(), which the program defines, when the next benchmark starts and at the summary line; the
# program's END calls it once more. Rules of the program that must see other input files come before these.
# shellcheck disable=SC2016 # awk source, not shell expansions
scan_awk='
$0 ~ header_re { finish(); id = benchmark_id($0); seen[id] = 1; headers++; tool = "CALLGRIND"; core = ""; split("", dhat); next }
/^Gungraun result:/ { finish(); next }
id != "" && $0 ~ headline_re { tool = tool_of($0); next }
id != "" && tool == "CALLGRIND" && core == "" && /^[[:space:]]+Instructions:/ { core = $0 }
id != "" && tool == "DHAT" && /^[[:space:]]+Total (bytes|blocks):/ { dhat[field_of($0)] = $0 }
'

# benchmark_ids <log>: the id of every benchmark in the output of one gungraun run, one per line.
benchmark_ids() {
  awk -v header_re="$header_re" "$benchmark_awk"'
    $0 ~ header_re { print benchmark_id($0) }' "$1"
}

# base_benchmarks <log of the base run>: one `<id>\t<metrics>` line per benchmark, where <metrics> lists (comma-
# separated) the limited DHAT metrics, `Total bytes` and `Total blocks`, it reported with a value.
base_benchmarks() {
  awk -v header_re="$header_re" -v headline_re="$headline_re" "$benchmark_awk"'
    function finish(   i, got) {
      if (id == "") return
      got = ""
      for (i = 1; i <= 2; i++) {
        if (!(metric[i] in dhat)) continue
        sides(dhat[metric[i]])
        if (side_new ~ /^[0-9]+$/) got = got (got == "" ? "" : ",") metric[i]
      }
      print id "\t" got
      id = ""
    }
    BEGIN { metric[1] = "Total bytes"; metric[2] = "Total blocks" }'"$scan_awk"'
    END { finish() }' "$1"
}

# check_run <label> <declared ids> <log>: checks one run against the cases its cases.rs declares (`cargo xtask
# bench-cases`): each declared case printed once, nothing undeclared printed, and, when anything ran, one
# `Gungraun result:` line with nothing filtered and as many benchmarks finished as were printed. An empty case
# list printing nothing passes. Returns 1, after printing each finding, when the run does not match.
check_run() {
  awk -v label="$1" -v header_re="$header_re" "$benchmark_awk"'
    function short(why) { print "bench-gate: " label ": " why; bad = 1 }
    FILENAME == ARGV[1] { if ($0 != "") { declared[$0] = 1; order[++ndeclared] = $0 }; next }
    $0 ~ header_re { id = benchmark_id($0); if (!(id in printed)) printed_order[++nprinted] = id; printed[id]++; headers++; next }
    /^Gungraun result:/ {
      results++; summary = $0
      if (match($0, /[0-9]+ filtered/)) filtered = substr($0, RSTART, RLENGTH) + 0; else unreadable = 1
      if (match($0, /[0-9]+ benchmarks finished/)) finished = substr($0, RSTART, RLENGTH) + 0; else unreadable = 1
      next
    }
    END {
      for (i = 1; i <= ndeclared; i++) {
        if (!(order[i] in printed)) short(order[i] " is declared in cases.rs but the run did not print it")
      }
      for (i = 1; i <= nprinted; i++) {
        p = printed_order[i]
        if (!(p in declared)) short("the run printed " p ", which cases.rs does not declare")
        if (printed[p] > 1) short("the run printed " p " " printed[p] " times")
      }
      if (headers > 0 || results > 0) {
        if (results != 1) {
          short("expected one Gungraun result line, found " (results + 0))
        } else if (unreadable) {
          short("cannot read the Gungraun result line: " summary)
        } else {
          if (filtered != 0) short("gungraun filtered " filtered " benchmark(s): " summary)
          if (finished != headers) short("gungraun finished " finished " benchmarks, but " (headers + 0) " were printed")
        }
      }
      exit bad
    }' "$2" "$3"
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

# check_removed_packages <read_removed output> <working-tree gungraun package>...: an entry is only ever needed for
# a package compared in the working tree, so an entry for any other package is a typo, or outlived its crate's
# bench (delete it in the same change). Returns 1, naming each such entry.
check_removed_packages() {
  local tsv=$1 package id bad=0
  shift
  local -A known=()
  for package in "$@"; do
    known[$package]=1
  done
  while IFS=$'\t' read -r package id _; do
    if [[ -z "${known[$package]:-}" ]]; then
      echo "bench-gate: bench-removed.toml lists package $package, which has no gungraun bench in the working tree (entry $id): fix the package name, or delete the entry"
      bad=1
    fi
  done <"$tsv"
  return "$bad"
}

# read_noise <bench-noise.toml>: prints its entries as `<package>\t<id>\t<metric>\t<limit_pct>\t<reason>` lines, in
# file order, the reason trimmed of surrounding blanks. It reads only the subset that file documents: comments, blank
# lines, `[[noise]]`, `package`, `id`, `metric` and `reason` set to plain "..." strings (no escapes, no tabs) and
# `limit_pct` set to a bare whole number, each once per entry and all five present; the metric totalblocks, totalbytes
# or instructions, limit_pct over the percentage of the rule it relaxes (dhat_limit_pct for a DHAT metric,
# ir_limit_pct for instructions) and at most noise_limit_max, the package a package name, the reason not blank, and no
# package, id and metric listed twice. Anything else is refused with the file and line (returns 1); limit_pct is
# refused at its own line, also when the metric that sets its lower bound comes later in the entry.
read_noise() {
  awk -v dhat_min="$dhat_limit_pct" -v ir_min="$ir_limit_pct" -v max="$noise_limit_max" '
    function refuse(line, why) { print "bench-gate: " FILENAME ":" line ": " why > "/dev/stderr"; bad = 1; exit 1 }
    # The lower bound of limit_pct for a metric ("" before the entry names one: the lower of the two).
    function min_for(metric) { return metric == "instructions" ? ir_min : metric == "" ? lowest : dhat_min }
    function limit_why(metric) {
      return "limit_pct must be a whole number over " min_for(metric) " and at most " max ", without quotes"
    }
    function flush(   k, reason) {
      if (!open) return
      for (k = 1; k <= 5; k++) {
        if (!(keys[k] in entry)) refuse(start, "the [[noise]] entry has no " keys[k])
      }
      if (entry["limit_pct"] + 0 <= min_for(entry["metric"])) refuse(limit_line, limit_why(entry["metric"]))
      reason = entry["reason"]; gsub(/^[[:space:]]+|[[:space:]]+$/, "", reason)
      if (reason == "") refuse(start, "the [[noise]] entry has an empty reason")
      if (entry["package"] == "") refuse(start, "the [[noise]] entry has an empty package")
      if (entry["id"] == "") refuse(start, "the [[noise]] entry has an empty id")
      if (entry["package"] !~ /^[A-Za-z0-9_-]+$/) {
        refuse(start, "the [[noise]] entry\047s package \"" entry["package"] "\" is not a package name (letters, digits, - and _ only)")
      }
      if ((entry["package"], entry["id"], entry["metric"]) in listed) {
        refuse(start, entry["id"] " of " entry["package"] " is listed twice for " entry["metric"])
      }
      listed[entry["package"], entry["id"], entry["metric"]] = 1
      print entry["package"] "\t" entry["id"] "\t" entry["metric"] "\t" entry["limit_pct"] "\t" reason
      open = 0
      split("", entry)
    }
    BEGIN {
      split("package id metric limit_pct reason", keys, " ")
      dhat_min += 0; ir_min += 0; max += 0
      lowest = dhat_min < ir_min ? dhat_min : ir_min
    }
    /^[[:space:]]*(#.*)?$/ { next }
    /^[[:space:]]*\[\[[[:space:]]*noise[[:space:]]*\]\][[:space:]]*(#.*)?$/ { flush(); open = 1; start = FNR; next }
    /^[[:space:]]*(package|id|metric|reason)[[:space:]]*=/ {
      if (!open) refuse(FNR, "a key outside a [[noise]] entry")
      key = $0; sub(/^[[:space:]]*/, "", key); sub(/[[:space:]]*=.*/, "", key)
      value = $0; sub(/^[^=]*=[[:space:]]*/, "", value)
      if (value !~ /^"[^"\\]*"[[:space:]]*(#.*)?$/) refuse(FNR, "the value of " key " must be a plain \"...\" string (no escapes)")
      sub(/^"/, "", value); sub(/".*/, "", value)
      if (index(value, "\t")) refuse(FNR, "the value of " key " holds a tab")
      if (key in entry) refuse(FNR, "repeated key " key)
      if (key == "metric" && value != "totalblocks" && value != "totalbytes" && value != "instructions") {
        refuse(FNR, "metric must be totalblocks, totalbytes or instructions, not \"" value "\"")
      }
      entry[key] = value
      next
    }
    /^[[:space:]]*limit_pct[[:space:]]*=/ {
      if (!open) refuse(FNR, "a key outside a [[noise]] entry")
      metric = ("metric" in entry) ? entry["metric"] : "" # the bound is checked again once the entry is complete
      value = $0; sub(/^[^=]*=[[:space:]]*/, "", value)
      if (value !~ /^[1-9][0-9]*[[:space:]]*(#.*)?$/) refuse(FNR, limit_why(metric))
      sub(/[^0-9].*/, "", value)
      if (value + 0 <= min_for(metric) || value + 0 > max) refuse(FNR, limit_why(metric))
      if ("limit_pct" in entry) refuse(FNR, "repeated key limit_pct")
      entry["limit_pct"] = value
      limit_line = FNR
      next
    }
    { refuse(FNR, "only comments, [[noise]] and package, id, metric, limit_pct and reason are allowed here") }
    END { if (!bad) flush() }
  ' "$1"
}

# check_noise <read_noise output> <dir>: <dir> holds one file per working-tree gungraun package that an entry names,
# <dir>/<package>, listing the ids its cases.rs declares (`cargo xtask bench-cases`). An entry is only ever needed for a
# case the working tree still declares, so an entry for a package without such a file (a typo, or a crate whose bench
# is gone) or for an id the file does not list (the case was renamed or removed) is refused. Returns 1, naming each.
check_noise() {
  local tsv=$1 dir=$2 package id metric bad=0
  while IFS=$'\t' read -r package id metric _; do
    if [[ ! -f "$dir/$package" ]]; then
      echo "bench-gate: bench-noise.toml lists package $package, which has no gungraun bench in the working tree (entry $id, $metric): fix the package name, or delete the entry"
      bad=1
    elif ! grep -qxF -- "$id" "$dir/$package"; then
      echo "bench-gate: bench-noise.toml lists $id of $package ($metric), which its cases.rs does not declare in the working tree: a stale entry (the case was renamed or removed); delete the entry, or fix the id"
      bad=1
    fi
  done <"$tsv"
  return "$bad"
}

# dhat_limits_flag <package> <read_noise output>: the --dhat-limits argument of gungraun's compare run of <package>.
# gungraun applies one limit per metric to a whole run, so each metric gets the highest limit_pct that the package's
# entries give it plus noise_gungraun_margin (0.5), or dhat_limit_pct when none names it; check_limits still holds
# every other case to dhat_limit_pct. The margin: gungraun-runner 0.20.1 takes a rise as ((new - old) / old) * 100.0 in
# f64 and regresses it when that is over its limit, so an exact +7 % rise reads as 7.000000000000001 and would fail a
# 7 % limit that check_limits (exact, in integers) allows. Half a percent is far above that rounding for every
# limit_pct from 3 to 10, so gungraun never fails a rise the gate allows; the gate stays the judge at limit_pct itself.
# Entries for other packages, and instructions entries (gungraun gets no instruction limit), are ignored.
dhat_limits_flag() {
  awk -F'\t' -v package="$1" -v pct="$dhat_limit_pct" -v margin="$noise_gungraun_margin" '
    BEGIN { limit["totalbytes"] = pct + 0; limit["totalblocks"] = pct + 0 }
    $1 == package && ($3 in limit) && $4 + 0 > limit[$3] { limit[$3] = $4 + 0; allowed[$3] = 1 }
    END {
      for (m in allowed) limit[m] += margin
      print "--dhat-limits=totalbytes=" limit["totalbytes"] "%,totalblocks=" limit["totalblocks"] "%"
    }' "$2"
}

# noise_allowances <package> <read_noise output>: one line per entry of <package>, in file order, saying which metric
# of which case may rise how far and why; the gate prints them before it compares the package. Prints nothing for a
# package without entries.
noise_allowances() {
  awk -F'\t' -v package="$1" '
    BEGIN { name["totalbytes"] = "DHAT total bytes"; name["totalblocks"] = "DHAT total blocks"; name["instructions"] = "Callgrind instructions" }
    $1 == package { print "bench-gate: " package ": bench-noise.toml allows " $2 " a " name[$3] " rise of up to +" $4 " %: " $5 }' "$2"
}

# check_compared <package> <base sha> <base_benchmarks output> <read_removed output> <log of the working-tree run>:
# reports each benchmark of the run as compared or new, each base benchmark gone from the run as removed on purpose
# (listed for <package>) or not compared, and each listed entry that still runs (stale) or ran at neither revision
# (deletable; also a ::notice annotation under GitHub Actions). A base benchmark is compared when its Callgrind
# Instructions line has numbers on both sides; it must also still report each limited DHAT metric it reported at the
# base. A benchmark of the run, new or compared, that measured 0 Callgrind instructions never entered its benchmark
# function (Callgrind counts from its entry), typically because the compiler folded a call whose result it could
# compute; it measures nothing. Returns 1 when the run fell short: a base benchmark not compared or missing a DHAT
# metric, a benchmark that measured 0 instructions, or a stale entry.
check_compared() {
  awk -v package="$1" -v base_sha="$2" -v header_re="$header_re" -v headline_re="$headline_re" "$benchmark_awk"'
    function short(why) { print "bench-gate: " package ": " why; bad = 1 }
    function note(what) { print "bench-gate: " package ": " what }
    function deletable(what,   message) {
      note(what)
      if (ENVIRON["GITHUB_ACTIONS"] == "true") {
        message = package ": " what; gsub(/%/, "%25", message)
        print "::notice title=bench-removed.toml::" message
      }
    }
    function finish(   line, n, i, m) {
      if (id == "") return
      if (core != "") {
        sides(core)
        if (side_new == "0") short(id " measured 0 Callgrind instructions: its benchmark function never ran, so it measures nothing (was its call folded away?)")
      }
      if (!(id in base)) {
        note(id " is new, not compared")
      } else {
        if (core == "") {
          short(id " was not compared against " base_sha ": its output has no Callgrind Instructions line")
        } else {
          sides(core)
          if (side_new ~ /^[0-9]+$/ && side_old ~ /^[0-9]+$/) {
            compared++
          } else {
            line = core; sub(/^[[:space:]]+/, "", line); gsub(/[[:space:]]+/, " ", line)
            short(id " was not compared against " base_sha ", its Callgrind line reads: " line)
          }
        }
        n = split(dhat_needed[id], m, ",")
        for (i = 1; i <= n; i++) {
          if (m[i] in dhat) sides(dhat[m[i]])
          if (!(m[i] in dhat) || side_new !~ /^[0-9]+$/) {
            short(id " reported DHAT " m[i] " at " base_sha ", but the working tree does not")
          }
        }
      }
      id = ""
    }
    FILENAME == ARGV[1] {
      if ($0 != "") { split($0, f, "\t"); base[f[1]] = 1; dhat_needed[f[1]] = f[2]; order[++nbase] = f[1] }
      next
    }
    FILENAME == ARGV[2] {
      split($0, entry, "\t")
      if (entry[1] == package) { reason[entry[2]] = entry[3]; listed[++nlisted] = entry[2] }
      next
    }'"$scan_awk"'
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
          deletable("bench-removed.toml lists " l ", which ran at neither " base_sha " nor the working tree; the entry can be deleted")
        }
      }
      if (expected > 0 && compared == 0) short("the compare run compared no benchmark")
      if (nbase == 0 && headers == 0) note("no benchmark ran at " base_sha " or in the working tree, nothing to compare")
      if (nbase > 0) print "bench-gate: " package ": " (compared + 0) " of " nbase " benchmarks at " base_sha " compared"
      exit bad
    }' "$3" "$4" "$5"
}

# check_worker_calls <checkout> <package> <cases.rs> <gungraun benches dir> [<saved baseline>]: every `worker:` case of
# <cases.rs> ran its worker function exactly once in its last run (`cargo xtask worker-calls`, read from the Callgrind
# output; with <saved baseline>, from the files `--save-baseline=<saved baseline>` wrote instead); a setup or a drop that
# also ran it would inflate the case. Returns 1 when one did not, so the comparison is incomplete.
check_worker_calls() {
  local status=0
  local -a saved=()
  if [[ -n "${5:-}" ]]; then saved=(--saved-baseline "$5"); fi
  (cd "$1" && cargo run --locked --quiet -p xtask -- worker-calls "${saved[@]}" "$3" "$4") || status=$?
  if ((status != 0)); then
    echo "bench-gate: $2: a worker: case did not run its worker function exactly once (worker-calls exit $status)"
    return 1
  fi
}

# check_limits <package> <base_benchmarks output> <log of the working-tree run> [<read_noise output>]: applies the
# limits of the header comment to each benchmark of the run that also ran at the base: Callgrind instructions, and the
# DHAT metrics the base reported, each case against its own limit. With <read_noise output>, a metric of a case that
# an entry for <package> lists may rise up to the entry's limit_pct; a rise over +2 % within it is a notice, a rise over
# it (or any rise from 0) a regression, for instructions only when it is also over +16 instructions (else a notice).
# Every other metric and case keeps the global limits; entries for other packages are ignored. Prints each regression
# as `old -> new (+change, +percent)` with the rule it broke, and each rise over +2 % that the +16-instruction floor or
# an allowance let through as a notice; both are also annotations under GitHub Actions. A rise within the percentage,
# or a fall, prints nothing (GitHub shows at most 10 annotations of a kind per step, so only meaningful ones are made).
# Returns 4 when a value it has to compare cannot be read (fail closed) and something also regressed, 1 when only a
# value cannot be read or the allowances cannot be read, 3 when only something regressed, else 0.
check_limits() {
  local -a files=("$2" "$3")
  if (($# >= 4)); then files=("$2" "$4" "$3"); fi # the allowances are read in BEGIN, before the log
  awk -v package="$1" -v ir_pct="$ir_limit_pct" -v ir_abs="$ir_limit_abs" -v dhat_pct="$dhat_limit_pct" \
    -v with_noise="$(($# >= 4))" -v header_re="$header_re" -v headline_re="$headline_re" "$benchmark_awk"'
    function annotate(level, message) {
      if (ENVIRON["GITHUB_ACTIONS"] != "true") return
      gsub(/%/, "%25", message)
      print "::" level " title=bench-gate::" message
    }
    function change(old, new,   d) {
      d = new - old
      return old " -> " new " (+" d ", " (old > 0 ? sprintf("+%.2f %%", d * 100 / old) : "from 0") ")"
    }
    # old and new are numbers. A rise over pct percent regresses when it is also over floor instructions (floor < 0:
    # no floor); one the floor waived is a notice; anything else prints nothing.
    function judge(metric, old, new, pct, floor,   d, message) {
      d = new - old
      if (d <= 0 || d * 100 <= pct * old) return
      if (floor < 0 || d > floor) {
        message = package ": REGRESSION " id ": " metric " " change(old, new) ", over " (floor < 0 ? "+" pct " %" : "both +" pct " % and +" floor " instructions")
        regressed = 1
        print "bench-gate: " message
        annotate("error", message)
      } else {
        message = package ": notice: " id ": " metric " " change(old, new) ", over +" pct " % but not over +" floor " instructions, so not a regression"
        print "bench-gate: " message
        annotate("notice", message)
      }
    }
    # A metric that a bench-noise.toml entry lists: a rise over pct but not over limit percent is a notice; a rise over
    # limit (any rise from 0) regresses when it is also over floor instructions (floor < 0: no floor, as for DHAT), and
    # is a notice when the floor waived it; anything else prints nothing.
    function judge_allowed(metric, old, new, pct, limit, floor,   d, message) {
      d = new - old
      if (d <= 0 || d * 100 <= pct * old) return
      if (d * 100 <= limit * old) {
        message = package ": notice: " id ": " metric " " change(old, new) ", over +" pct " % but within its +" limit " % allowance (bench-noise.toml), so not a regression"
        print "bench-gate: " message
        annotate("notice", message)
      } else if (floor < 0 || d > floor) {
        message = package ": REGRESSION " id ": " metric " " change(old, new) ", over " (floor < 0 ? "its +" limit " % allowance (bench-noise.toml)" : "both its +" limit " % allowance (bench-noise.toml) and +" floor " instructions")
        regressed = 1
        print "bench-gate: " message
        annotate("error", message)
      } else {
        message = package ": notice: " id ": " metric " " change(old, new) ", over its +" limit " % allowance (bench-noise.toml) but not over +" floor " instructions, so not a regression"
        print "bench-gate: " message
        annotate("notice", message)
      }
    }
    function unreadable(what, line) {
      sub(/^[[:space:]]+/, "", line); gsub(/[[:space:]]+/, " ", line)
      print "bench-gate: " package ": " id ": cannot read " what ", so its limits cannot be applied: " line
      bad = 1
    }
    function finish(   n, i, m, metric) {
      if (id == "" || !(id in base)) { id = ""; return }
      if (core == "") {
        unreadable("a Callgrind Instructions line", "(none)")
      } else {
        sides(core)
        if (side_new ~ /^[0-9]+$/ && side_old ~ /^[0-9]+$/) {
          if ((id, "instructions") in allowance) {
            judge_allowed("Callgrind instructions", side_old + 0, side_new + 0, ir_pct, allowance[id, "instructions"], ir_abs)
          } else {
            judge("Callgrind instructions", side_old + 0, side_new + 0, ir_pct, ir_abs)
          }
        } else {
          unreadable("the Callgrind Instructions line", core)
        }
      }
      n = split(dhat_needed[id], m, ",")
      for (i = 1; i <= n; i++) {
        if (!(m[i] in dhat)) { unreadable("DHAT " m[i], "(none)"); continue }
        sides(dhat[m[i]])
        if (side_new ~ /^[0-9]+$/ && side_old ~ /^[0-9]+$/) {
          metric = tolower(m[i]); gsub(/ /, "", metric) # Total blocks -> totalblocks, as bench-noise.toml names it
          if ((id, metric) in allowance) {
            judge_allowed("DHAT " tolower(m[i]), side_old + 0, side_new + 0, dhat_pct, allowance[id, metric], -1)
          } else {
            judge("DHAT " tolower(m[i]), side_old + 0, side_new + 0, dhat_pct, -1)
          }
        } else {
          unreadable("DHAT " m[i], dhat[m[i]])
        }
      }
      id = ""
    }
    BEGIN {
      ir_pct += 0; ir_abs += 0; dhat_pct += 0 # numbers, never strings, in every comparison
      # The allowances of <package>, ARGV[2] when given: read here, then skipped as input. Unreadable: fail closed.
      if (with_noise) {
        noise_file = ARGV[2]; ARGV[2] = ""
        while ((got = (getline line < noise_file)) > 0) {
          split(line, f, "\t")
          if (f[1] == package) allowance[f[2], f[3]] = f[4] + 0
        }
        if (got < 0) {
          print "bench-gate: " package ": cannot read the bench-noise.toml allowances (" noise_file "), so its limits cannot be applied"
          bad = 1
          exit
        }
        close(noise_file)
      }
    }
    FILENAME == ARGV[1] {
      if ($0 != "") { split($0, f, "\t"); base[f[1]] = 1; dhat_needed[f[1]] = f[2] }
      next
    }'"$scan_awk"'
    END { finish(); exit bad ? (regressed ? 4 : 1) : (regressed ? 3 : 0) }' "${files[@]}"
}

# judge_run <package> <base sha> <declared ids> <base_benchmarks output> <read_removed output> <log> [<read_noise
# output>]: checks one working-tree run that was compared against the base: check_run, check_compared and check_limits
# (given the bench-noise.toml allowances when there is a 7th argument), each printing its findings. Returns 4 when the
# comparison fell short (any check found something it could not compare or read) and a limit was also exceeded, 1 when
# it only fell short, 3 when a limit was only exceeded, else 0. The caller reports both an INCOMPLETE comparison and a
# REGRESSION for 4.
judge_run() {
  local short=0 regressed=0 verdict=0
  check_run "$1 (working tree)" "$3" "$6" || short=1
  check_compared "$1" "$2" "$4" "$5" "$6" || short=1
  check_limits "$1" "$4" "$6" "${@:7:1}" || verdict=$?
  case "$verdict" in
    0) ;;
    3) regressed=1 ;;
    4) short=1 regressed=1 ;;
    *) short=1 ;;
  esac
  if ((short && regressed)); then return 4; fi
  if ((short)); then return 1; fi
  if ((regressed)); then return 3; fi
  return 0
}

# The [package] name in Cargo.toml $1, tolerating spacing and comments; prints nothing if there is none.
package_name() {
  awk -F'"' '
    /^[[:space:]]*\[/ { p = ($0 ~ /^[[:space:]]*\[[[:space:]]*package[[:space:]]*\][[:space:]]*(#.*)?$/) }
    p && /^[[:space:]]*name[[:space:]]*=/ { print $2; exit }
  ' "$1"
}

# gungraun_packages <tree> <array> <associative array>: sets <array> to the package names of the crates in <tree>
# that have a benches/gungraun.rs, and <associative array> to each one's crate directory relative to <tree>.
# Exits 1 when such a crate's Cargo.toml yields no [package] name, so no crate is dropped silently.
gungraun_packages() {
  local -n packages_out=$2 dirs_out=$3
  local bench crate name
  packages_out=()
  dirs_out=()
  for bench in "$1"/crates/*/benches/gungraun.rs; do
    [[ -f "$bench" ]] || continue
    crate=$(dirname "$(dirname "$bench")")
    if ! name=$(package_name "$crate/Cargo.toml") || [[ -z "$name" ]]; then
      echo "bench-gate: $crate/Cargo.toml has a benches/gungraun.rs but no [package] name" >&2
      exit 1
    fi
    packages_out+=("$name")
    # shellcheck disable=SC2034,SC2004 # dirs_out is a nameref to the caller's associative array
    dirs_out[$name]=${crate#"$1"/}
  done
}

# renamed_packages <base tree> <working tree>: one `<base name>\t<working-tree name>` line per gungraun package
# renamed in place: its name is gone from the working tree, and its crate directory holds a gungraun package whose
# name is new. gungraun keys saved baselines on the package name, so the gate moves the base results to the new name.
renamed_packages() {
  local -a base_names=() head_names=()
  local -A base_dirs=() head_dirs=() head_at=() is_base=() is_head=()
  local p q
  gungraun_packages "$1" base_names base_dirs
  gungraun_packages "$2" head_names head_dirs
  for p in "${head_names[@]}"; do
    head_at[${head_dirs[$p]}]=$p
    is_head[$p]=1
  done
  for p in "${base_names[@]}"; do
    is_base[$p]=1
  done
  for p in "${base_names[@]}"; do
    q=${head_at[${base_dirs[$p]}]:-}
    if [[ -z "${is_head[$p]:-}" && -n "$q" && -z "${is_base[$q]:-}" ]]; then
      printf '%s\t%s\n' "$p" "$q"
    fi
  done
}

# workspace_members <tree>: the `members` of the [workspace] table in <tree>/Cargo.toml, one per line as written. Reads
# "..." and '...' strings in a one-line or multi-line array, skipping comments. Entries are paths, not glob patterns:
# Paperline lists every member, and a pattern would match no member here, so the switch below is refused, not guessed.
workspace_members() {
  awk '
    /^[[:space:]]*\[/ && !in_array { workspace = ($0 ~ /^[[:space:]]*\[[[:space:]]*workspace[[:space:]]*\][[:space:]]*(#.*)?$/); next }
    workspace && !in_array && /^[[:space:]]*members[[:space:]]*=/ { in_array = 1; sub(/^[^=]*=/, "") }
    in_array {
      while (match($0, /"[^"]*"|\047[^\047]*\047|#|\]/)) {
        token = substr($0, RSTART, RLENGTH)
        $0 = substr($0, RSTART + RLENGTH)
        if (token == "#") break
        if (token == "]") exit
        print substr(token, 2, length(token) - 2)
      }
    }
  ' "$1/Cargo.toml"
}

# only_package <tree> <package>: checks BENCH_GATE_ONLY_PACKAGE=<package> (see the header comment) against the working
# tree <tree>. Returns 2, saying why on stderr, when the switch is refused: in any CI job but guardrails (an allowlist,
# so a renamed bench-gate job is refused too), in a CI step (GITHUB_ACTIONS set) with no GITHUB_JOB, or for a <package>
# that is not a workspace member of <tree>, has no benches/cases.rs, or has no gungraun bench (gungraun_packages).
only_package() {
  local tree=$1 package=$2 job=${GITHUB_JOB:-} member dir=""
  # shellcheck disable=SC2034 # filled by gungraun_packages through a nameref; only gungraun_dirs is read here
  local -a gungraun_names=()
  local -A gungraun_dirs=()
  if [[ -z "$job" && -n "${GITHUB_ACTIONS:-}" ]]; then
    echo "bench-gate: BENCH_GATE_ONLY_PACKAGE=$package is refused: GITHUB_ACTIONS is set but GITHUB_JOB is empty, so this CI step cannot show it is the guardrails job; only a local run and the guardrails job (scripts/guardrail-selftest.sh) may restrict the gate" >&2
    return 2
  fi
  if [[ -n "$job" && "$job" != guardrails ]]; then
    echo "bench-gate: BENCH_GATE_ONLY_PACKAGE=$package is refused in the CI $job job (GITHUB_JOB=$job): only a local run and the guardrails job (scripts/guardrail-selftest.sh) may restrict the gate; every other job compares every crate" >&2
    return 2
  fi
  while IFS= read -r member; do
    if [[ -f "$tree/$member/Cargo.toml" && "$(package_name "$tree/$member/Cargo.toml")" == "$package" ]]; then
      dir=${member%/}
      break
    fi
  done < <(workspace_members "$tree")
  if [[ -z "$dir" ]]; then
    echo "bench-gate: BENCH_GATE_ONLY_PACKAGE=$package is not a member of the workspace in $tree/Cargo.toml" >&2
    return 2
  fi
  if [[ ! -f "$tree/$dir/benches/cases.rs" ]]; then
    echo "bench-gate: BENCH_GATE_ONLY_PACKAGE=$package: $dir has no benches/cases.rs" >&2
    return 2
  fi
  gungraun_packages "$tree" gungraun_names gungraun_dirs
  if [[ -z "${gungraun_dirs[$package]:-}" ]]; then
    echo "bench-gate: BENCH_GATE_ONLY_PACKAGE=$package: $dir has no benches/gungraun.rs, so there is no gungraun bench to compare" >&2
    return 2
  fi
}

# parallel_jobs: how many benchmarks gungraun runs at a time (header comment): BENCH_GATE_PARALLEL when set and not
# empty, else the number of CPUs in the affinity mask. Returns 2, saying why on stderr, when BENCH_GATE_PARALLEL is not
# a whole number from 1 to 9999 written plainly (no sign, no leading zero, no spaces).
parallel_jobs() {
  local value=${BENCH_GATE_PARALLEL:-}
  if [[ -z "$value" ]]; then
    env -u OMP_NUM_THREADS -u OMP_THREAD_LIMIT nproc # the affinity mask only: nproc would follow these two
  elif [[ "$value" =~ ^[1-9][0-9]{0,3}$ ]]; then
    echo "$value"
  else
    echo "bench-gate: BENCH_GATE_PARALLEL=$value is refused: it must be a whole number from 1 to 9999, how many benchmarks gungraun runs at a time" >&2
    return 2
  fi
}

# The packages whose cases run one at a time (--parallel=1), at both revisions, while every other package keeps the
# parallel pool. Their cases allocate on threads of their own (pl-store's catalogue writer, pl-sync's tokio runtime), and
# how valgrind interleaves those threads changes when other cases' Valgrind processes compete for the CPUs: three serial
# and three --parallel=2 runs of one build each (Task G12 fix round 1) held catalogue_wipe at 25 DHAT total blocks,
# catalogue_apply_one_beside_2400_pages at 82 and mirror_fetch_payload at 24,756 bytes and 213 blocks in every serial run,
# and moved them to 24-27, 82-84 and 25,299 / 220 under --parallel. A bench-noise.toml allowance would not do: it could
# not cover a 12.5 % spread, and it would hide real growth. Add a package here when its cases allocate on threads whose
# interleaving changes under load (an A/B like that one shows it), with a sentence here saying so.
serial_packages=(pl-store pl-sync)

# is_serial <package>: true when serial_packages lists <package>.
is_serial() {
  local listed
  for listed in "${serial_packages[@]}"; do
    if [[ "$listed" == "$1" ]]; then return 0; fi
  done
  return 1
}

# jobs_for <package>: the --parallel value <package>'s cargo bench gets: 1 when serial_packages lists it, else $parallel.
jobs_for() {
  if is_serial "$1"; then echo 1; else echo "$parallel"; fi
}

# say_serial <package>: says so when <package> runs its cases one at a time.
say_serial() {
  if is_serial "$1"; then echo "bench-gate: $1 runs its cases one at a time (serial_packages in scripts/bench-gate.sh)"; fi
}

# write_runner <dir>: writes <dir>/run-bench, the runner cargo starts every bench binary with (header comment), and
# makes <dir>/bench for its link; prints the runner's path. The runner points <dir>/bench/gungraun at the binary it is
# given, touches <dir>/bench/started (so the caller can tell it ran), and execs the link with the remaining arguments.
# Returns 1 when <dir> holds a single quote (the path goes into a TOML literal string).
write_runner() {
  local dir=$1
  if [[ "$dir" == *"'"* ]]; then
    echo "bench-gate: $dir holds a single quote, so it cannot name the bench runner in a cargo --config value" >&2
    return 1
  fi
  mkdir -p "$dir/bench"
  cat >"$dir/run-bench" <<'EOF'
#!/usr/bin/env bash
# Written by scripts/bench-gate.sh: starts the bench binary $1 from the fixed-length link next to this script.
set -euo pipefail
link="$(dirname "$0")/bench/gungraun"
ln -sfn -- "$1" "$link"
: >"$(dirname "$0")/bench/started"
shift
exec "$link" "$@"
EOF
  chmod +x "$dir/run-bench"
  echo "$dir/run-bench"
}

# selection_mode: whether this run benchmarks only the packages whose inputs changed (header comment). Prints
# `affected` in a local run (GITHUB_ACTIONS and GITHUB_JOB both unset or empty) and in a CI run whose GITHUB_EVENT_NAME
# is pull_request, else `full: <why>`; BENCH_GATE_FULL=1 always gives `full`. Returns 2, saying why on stderr, when
# BENCH_GATE_FULL is set to anything but 1.
selection_mode() {
  local full=${BENCH_GATE_FULL:-} event=${GITHUB_EVENT_NAME:-}
  if [[ -n "$full" && "$full" != 1 ]]; then
    echo "bench-gate: BENCH_GATE_FULL=$full is refused: set it to 1 to benchmark every package, or leave it empty" >&2
    return 2
  fi
  if [[ "$full" == 1 ]]; then
    echo "full: BENCH_GATE_FULL=1"
  elif [[ -z "${GITHUB_ACTIONS:-}" && -z "${GITHUB_JOB:-}" ]]; then
    echo affected
  elif [[ "$event" == pull_request ]]; then
    echo affected
  else
    echo "full: a CI ${event:-run with no event name}${event:+ run}, not a pull request"
  fi
}

# read_affected <bench-affected output> <associative array> <working-tree gungraun package>...: checks the output of
# `cargo xtask bench-affected` (one `run|skip<TAB><package><TAB><why>` line per gungraun package) against the packages
# given, prints each decision, and sets the array to each skipped package's reason. Returns 1, naming each finding and
# printing no decision, when a line is malformed or names a package that is not given or is already named, or a given
# package has no line: the selection is not trusted then.
read_affected() {
  local tsv=$1 line package bad=0 re=$'^(run|skip)\t([^\t]+)\t([^\t]+)$'
  local -n skipped_out=$2
  shift 2
  local -A known=() decided=() why=()
  local -a order=()
  for package in "$@"; do
    known[$package]=1
  done
  while IFS= read -r line || [[ -n "$line" ]]; do
    if [[ ! "$line" =~ $re ]]; then
      echo "bench-gate: cargo xtask bench-affected printed a line that is not run|skip, a package and a reason: $line"
      bad=1
      continue
    fi
    package=${BASH_REMATCH[2]}
    if [[ -z "${known[$package]:-}" ]]; then
      echo "bench-gate: cargo xtask bench-affected names $package, which is not a gungraun package of the working tree"
      bad=1
    elif [[ -n "${decided[$package]:-}" ]]; then
      echo "bench-gate: cargo xtask bench-affected names $package twice"
      bad=1
    else
      decided[$package]=${BASH_REMATCH[1]}
      why[$package]=${BASH_REMATCH[3]}
      order+=("$package")
    fi
  done <"$tsv"
  for package in "$@"; do
    if [[ -z "${decided[$package]:-}" ]]; then
      echo "bench-gate: cargo xtask bench-affected says nothing about $package"
      bad=1
    fi
  done
  if ((bad)); then return 1; fi
  skipped_out=()
  for package in "${order[@]}"; do
    if [[ "${decided[$package]}" == skip ]]; then
      echo "bench-gate: $package skipped: ${why[$package]}"
      # shellcheck disable=SC2034,SC2004 # skipped_out is a nameref to the caller's associative array
      skipped_out[$package]=${why[$package]}
    else
      echo "bench-gate: $package runs: ${why[$package]}"
    fi
  done
}

# Sourced by scripts/tests/bench-gate.test.sh: define the functions above, run nothing.
if [[ "${BASH_SOURCE[0]}" != "$0" ]]; then return 0; fi

# Every gungraun setting comes from this script. An inherited GUNGRAUN_FILTER would skip benchmarks,
# GUNGRAUN_OUTPUT_FORMAT or GUNGRAUN_SHOW_GRID would change the output read here, GUNGRAUN_SEPARATE_TARGETS would
# move the saved baselines, and so on; GUNGRAUN_HOME and GUNGRAUN_COLOR are set below.
while IFS= read -r variable; do
  if [[ "$variable" == GUNGRAUN_* && "$variable" != GUNGRAUN_HOME && "$variable" != GUNGRAUN_COLOR ]]; then
    unset "$variable"
  fi
done < <(compgen -e)

base_rev=${1:?usage: scripts/bench-gate.sh <base-rev>}
root=$(git rev-parse --show-toplevel)
# The guardrail self-test's switch (header comment), checked before anything is built or printed.
only=${BENCH_GATE_ONLY_PACKAGE:-}
if [[ -n "$only" ]]; then
  only_package "$root" "$only" || exit 2
  echo "bench-gate: restricted to $only (guardrail self-test only)"
fi
parallel=$(parallel_jobs) || exit 2
echo "bench-gate: gungraun runs $parallel benchmarks at a time (--parallel=$parallel)"
selection="full: restricted to $only"
if [[ -z "$only" ]]; then selection=$(selection_mode) || exit 2; fi
work=$(mktemp -d)
# shellcheck disable=SC2329 # invoked by trap EXIT; shellcheck 0.11 misses trap use when the script ends in exit
cleanup() {
  git -C "$root" worktree remove --force "$work/base" >/dev/null 2>&1 || true
  git -C "$root" worktree prune >/dev/null 2>&1 || true
  rm -rf "$work"
}
trap cleanup EXIT
# The bench runner (header comment), and the check that each cargo bench started its binary through it.
runner=$(write_runner "$work") || exit 1
runner_config="target.'cfg(all())'.runner=['$runner']"
started_through_runner() { # <what>: exits 1 unless the last cargo bench started its binary through the runner
  if [[ ! -e "$work/bench/started" ]]; then
    echo "bench-gate: $1 was not started through the gate's runner, so its path is not the fixed one (a target.<triple>.runner in a cargo config wins over the cfg(all()) runner the gate passes)" >&2
    exit 1
  fi
  rm -f -- "$work/bench/started"
}

# Deliberate removals, read from the working tree: the change that removes a case carries its entry. Read before
# anything is built, so a malformed file fails at once.
removed="$work/removed.tsv"
: >"$removed"
if [[ -e "$root/bench-removed.toml" ]] && ! read_removed "$root/bench-removed.toml" >"$removed"; then
  exit 1
fi
# The per-case allowances, read from the working tree like the removals, before anything is built.
noise="$work/noise.tsv"
: >"$noise"
if [[ -e "$root/bench-noise.toml" ]] && ! read_noise "$root/bench-noise.toml" >"$noise"; then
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

# declared_cases <cases.rs> <output file>: the cases that file declares, as gungraun prints them. Read with this
# checkout's xtask (built in CARGO_TARGET_DIR) for both trees, so nothing is built in the base checkout for it and a
# <base-rev> older than `xtask bench-cases` still works.
declared_cases() {
  if ! (cd "$root" && cargo run --locked --quiet -p xtask -- bench-cases "$1") >"$2"; then
    echo "bench-gate: cannot read the cases $1 declares" >&2
    exit 1
  fi
}

head_packages=()
declare -A head_dir=()
gungraun_packages "$root" head_packages head_dir
declare -A in_head=()
for package in "${head_packages[@]}"; do
  in_head[$package]=1
done
check_removed_packages "$removed" "${head_packages[@]}" || exit 1
# Every bench-noise.toml entry is checked against the working tree, restricted or not: nothing else in a restricted
# run mentions another package.
mkdir "$work/noise-declared"
while IFS= read -r package; do
  if [[ -n "${in_head[$package]:-}" ]]; then
    declared_cases "$root/${head_dir[$package]}/benches/cases.rs" "$work/noise-declared/$package"
  fi
done < <(cut -f1 "$noise" | sort -u)
check_noise "$noise" "$work/noise-declared" || exit 1
if [[ -n "$only" ]]; then head_packages=("$only"); fi # after the check above, which needs every package
# The packages whose inputs did not change, skipped at both revisions (header comment); after the checks above, which
# cover every package.
declare -A skipped=()
if [[ "$selection" == affected ]]; then
  if ! (cd "$root" && cargo run --locked --quiet -p xtask -- bench-affected "$base_rev") >"$work/affected.tsv"; then
    echo "bench-gate: cannot tell which packages' inputs changed since $base_rev (cargo xtask bench-affected); BENCH_GATE_FULL=1 benchmarks every package" >&2
    exit 1
  fi
  read_affected "$work/affected.tsv" skipped "${head_packages[@]}" || exit 1
  if ((${#skipped[@]} > 0)); then
    kept=()
    for package in "${head_packages[@]}"; do
      if [[ -z "${skipped[$package]:-}" ]]; then kept+=("$package"); fi
    done
    head_packages=("${kept[@]}")
  fi
elif [[ -z "$only" ]]; then
  echo "bench-gate: every package is benchmarked (${selection#full: })"
fi

git -C "$root" worktree add --quiet --detach "$work/base" "$base_rev"
base_sha=$(git -C "$work/base" rev-parse --short HEAD)
base_packages=()
declare -A base_dir=()
gungraun_packages "$work/base" base_packages base_dir
declare -A head_name=() # base package -> its name in the working tree
for package in "${base_packages[@]}"; do
  if [[ -n "${in_head[$package]:-}" ]]; then head_name[$package]=$package; fi
done
renames=$(renamed_packages "$work/base" "$root") || exit 1 # in the main shell, so its exit status counts
while IFS=$'\t' read -r from to; do
  [[ -n "$from" ]] || continue
  head_name[$from]=$to
  if [[ -n "$only" && "$to" != "$only" ]]; then continue; fi # not compared
  echo "bench-gate: $from (${base_dir[$from]}) is named $to in the working tree, compared as $to"
done <<<"$renames"

declare -A has_base=() # working-tree package -> 1 when <base-rev> has its bench
for package in "${base_packages[@]}"; do
  name=${head_name[$package]:-}
  if [[ -n "$only" && "$name" != "$only" ]]; then continue; fi # restricted: built at neither revision
  if [[ -n "$name" && -n "${skipped[$name]:-}" ]]; then continue; fi # no input changed: built at neither revision
  if [[ -z "$name" ]]; then
    echo "bench-gate: $package has no gungraun bench in the working tree, not compared"
    continue
  fi
  has_base[$name]=1
  echo "bench-gate: baseline $package at $base_sha"
  say_serial "$name"
  declared_cases "$work/base/${base_dir[$package]}/benches/cases.rs" "$work/$name.base.declared"
  if ! (cd "$work/base" && CARGO_TARGET_DIR="$base_target" CARGO_BUILD_BUILD_DIR="$base_target" \
    cargo bench --locked --config "$runner_config" -p "$package" --bench gungraun -- --save-baseline=base "--parallel=$(jobs_for "$name")") 2>&1 | tee "$work/$name.base.log"; then
    echo "bench-gate: $package failed to benchmark at $base_rev" >&2
    exit 1
  fi
  started_through_runner "$package at $base_sha"
  if ! check_run "$package at $base_sha" "$work/$name.base.declared" "$work/$name.base.log"; then
    echo "bench-gate: the run of $package at $base_rev does not match its cases.rs, so nothing could be compared" >&2
    exit 1
  fi
  base_benchmarks "$work/$name.base.log" >"$work/$name.base.tsv"
  if [[ "$name" != "$package" && -d "$GUNGRAUN_HOME/$package" && ! -e "$GUNGRAUN_HOME/$name" ]]; then
    mv "$GUNGRAUN_HOME/$package" "$GUNGRAUN_HOME/$name"
  fi
done

status=0
incomplete=0
for package in "${head_packages[@]}"; do
  declared_cases "$root/${head_dir[$package]}/benches/cases.rs" "$work/$package.declared"
  log="$work/$package.log"
  if [[ -z "${has_base[$package]:-}" ]]; then
    # No bench at <base-rev>: record a baseline without limits. A failure here is an error (exit 1),
    # never a regression (exit 3).
    echo "bench-gate: $package is new, not compared"
    say_serial "$package"
    if ! (cd "$root" && cargo bench --locked --config "$runner_config" -p "$package" --bench gungraun -- --save-baseline=base "--parallel=$(jobs_for "$package")") 2>&1 | tee "$log"; then
      echo "bench-gate: $package (new) failed to benchmark" >&2
      exit 1
    fi
    started_through_runner "$package (new)"
    if ! check_run "$package (working tree)" "$work/$package.declared" "$log"; then
      incomplete=1
    fi
    if ! check_worker_calls "$root" "$package" "$root/${head_dir[$package]}/benches/cases.rs" "$GUNGRAUN_HOME/$package/gungraun/benches" base; then
      incomplete=1
    fi
    # No base benchmarks, so nothing is compared; this still catches a stale bench-removed.toml entry.
    : >"$work/$package.base.tsv"
    if ! check_compared "$package" "$base_sha" "$work/$package.base.tsv" "$removed" "$log"; then
      incomplete=1
    fi
    continue
  fi
  echo "bench-gate: compare $package (working tree) against base"
  say_serial "$package"
  noise_allowances "$package" "$noise"
  dhat_flag=$(dhat_limits_flag "$package" "$noise")
  if ! (cd "$root" && cargo bench --locked --config "$runner_config" -p "$package" --bench gungraun -- --baseline=base "$dhat_flag" "--parallel=$(jobs_for "$package")") 2>&1 | tee "$log"; then
    if grep -q 'Gungraun result: Regressed' "$log"; then
      status=3 # a DHAT limit; check_limits names it below
    else
      echo "bench-gate: $package failed for a reason other than a regression" >&2
      exit 1
    fi
  fi
  started_through_runner "$package (working tree)"
  verdict=0
  judge_run "$package" "$base_sha" "$work/$package.declared" "$work/$package.base.tsv" "$removed" "$log" "$noise" || verdict=$?
  case "$verdict" in
    0) ;;
    3) status=3 ;;
    4) status=3 incomplete=1 ;; # both summary lines print; the exit is 1
    *) incomplete=1 ;;
  esac
  check_worker_calls "$root" "$package" "$root/${head_dir[$package]}/benches/cases.rs" "$GUNGRAUN_HOME/$package/gungraun/benches" || incomplete=1
done
# A restricted run, and one that skipped packages, says so again in its verdict, so the end of its log does not read as
# a full comparison.
scope=""
if [[ -n "$only" ]]; then scope=" (restricted to $only)"; fi
if ((${#skipped[@]} > 0)); then
  scope=" (skipped, no input changed: $(printf '%s\n' "${!skipped[@]}" | sort | paste -sd, - | sed 's/,/, /g'))"
fi
if ((status == 3)); then
  echo "bench-gate: REGRESSION against $base_rev$scope" >&2
fi
if ((incomplete)); then
  echo "bench-gate: INCOMPLETE comparison against $base_rev$scope: see the reasons above" >&2
  exit 1
fi
if ((status != 3)); then
  echo "bench-gate: no regression against $base_rev$scope"
fi
exit "$status"
