#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Tests for the parts of scripts/bench-gate.sh that read files: bench-removed.toml and gungraun's output. The logs
# below are synthetic, in the format of gungraun-runner 0.20.1 (src/runner/format.rs). The end-to-end runs with real
# benchmarks are in scripts/guardrail-selftest.sh. Run: scripts/tests/bench-gate.test.sh
set -euo pipefail
# shellcheck source=/dev/null # the script is linted on its own
source "$(cd "$(dirname "$0")/.." && pwd)/bench-gate.sh"
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
cd "$dir"
failures=0

expect() { # <expected exit> <description> <text the output must contain, or ""> <command...>
  local want=$1 what=$2 text=$3 got=0
  shift 3
  "$@" >out 2>&1 || got=$?
  if [[ "$got" == "$want" ]] && { [[ -z "$text" ]] || grep -qF -- "$text" out; }; then
    echo "ok   $what"
  else
    echo "FAIL $what (exit $got, want $want${text:+ with \"$text\"}):"
    sed 's/^/       /' out
    failures=$((failures + 1))
  fi
}
lacks() { # <description> <text the last output must not contain>
  if grep -qF -- "$2" out; then echo "FAIL $1 (output contains \"$2\")"; failures=$((failures + 1)); else echo "ok   $1"; fi
}

# --- bench-removed.toml ---------------------------------------------------------------------------------------------
removed() { read_removed "$1" >removed.tsv; }

printf '# SPDX-License-Identifier: AGPL-3.0-or-later\n# only comments\n\n' >empty.toml
expect 0 "a file with only comments has no entries" "" removed empty.toml
expect 1 "and prints none" "" grep -q . removed.tsv

cat >two.toml <<'EOF'
# SPDX-License-Identifier: AGPL-3.0-or-later
[[removed]]
package = "pl-render"
id = "gungraun::benches::test_mesh case"   # as bench-gate prints it
reason = "test_mesh is gone (M1 E11)"

[[ removed ]]
reason  =  "a # inside quotes is not a comment"
id="gungraun::benches::beta case"
package = "pl-other"
EOF
expect 0 "two entries are read" "" removed two.toml
printf 'pl-render\tgungraun::benches::test_mesh case\ttest_mesh is gone (M1 E11)\npl-other\tgungraun::benches::beta case\ta # inside quotes is not a comment\n' >two.want
expect 0 "as package, id and reason, in order" "" cmp removed.tsv two.want

bad_toml() { # <description> <text of the error> <entry lines>
  printf '# SPDX-License-Identifier: AGPL-3.0-or-later\n[[removed]]\n%s\n' "$3" >bad.toml
  expect 1 "$1" "$2" removed bad.toml
}
bad_toml "an empty reason is refused" "empty reason" $'package = "p"\nid = "i"\nreason = ""'
bad_toml "a blank reason is refused" "empty reason" $'package = "p"\nid = "i"\nreason = "   "'
bad_toml "a missing reason is refused" "no reason" $'package = "p"\nid = "i"'
bad_toml "a missing id is refused" "no id" $'package = "p"\nreason = "r"'
bad_toml "an empty package is refused" "empty package" $'package = ""\nid = "i"\nreason = "r"'
bad_toml "an unknown key is refused" "bad.toml:3" $'name = "p"\nid = "i"\nreason = "r"'
bad_toml "a repeated key is refused" "repeated key id" $'package = "p"\nid = "i"\nid = "j"\nreason = "r"'
bad_toml "a single-quoted string is refused" "plain \"...\" string" $'package = \'p\'\nid = "i"\nreason = "r"'
bad_toml "an escape sequence is refused" "plain \"...\" string" $'package = "p"\nid = "a\\"b"\nreason = "r"'
bad_toml "a tab in a value is refused" "tab" $'package = "p"\nid = "a\tb"\nreason = "r"'
bad_toml "a repeated entry is refused" "listed twice" $'package = "p"\nid = "i"\nreason = "r"\n[[removed]]\npackage = "p"\nid = "i"\nreason = "s"'
printf 'package = "p"\n' >outside.toml
expect 1 "a key outside [[removed]] is refused" "outside a [[removed]] entry" removed outside.toml
printf '[removed]\npackage = "p"\n' >table.toml
expect 1 "a plain [removed] table is refused" "table.toml:1" removed table.toml

# --- gungraun output ------------------------------------------------------------------------------------------------
# One benchmark: header, then the Callgrind section with Instructions <new|old>, then DHAT lines <new|old> unless "-".
bench() { # <case> <Instructions new|old> [<DHAT new|old> | -]
  printf 'gungraun::benches::%s case:((0 .. 64).map(| i | [i as f32, 0.0]).collect::<Vec<[f32; 2]>>() ...\n' "$1"
  printf '  ======= CALLGRIND ===================================================================================\n'
  printf '  Baselines:                                              |base\n'
  printf '  Instructions:                                       %-21s(No change)\n' "$2"
  printf '  L1 Hits:                                             12|12                   (No change)\n'
  if [[ "${3:-}" != - ]]; then
    printf '  ======= DHAT ========================================================================================\n'
    printf '  Total bytes:                                        %-21s(No change)\n' "${3:-64|64}"
    printf '  Total blocks:                                       %-21s(No change)\n' "${3:-1|1}"
  fi
}
summary() { printf '\nGungraun result: Ok. 2 without regressions; 0 regressed; 0 filtered; 2 benchmarks finished in 0.9s\n'; }
printf 'gungraun::benches::alpha case\ngungraun::benches::beta case\n' >base.ids
: >none.tsv
gate() { check_compared pl-render d2f3ceb base.ids "$@"; } # <removed tsv> <log>

{ bench alpha '100|100'; bench beta '200|200'; summary; } >same.log
expect 0 "every base benchmark compared passes" "2 of 2 benchmarks at d2f3ceb compared" gate none.tsv same.log

{ printf 'bench-gate: baseline pl-render at d2f3ceb\n'; bench alpha '100|N/A'; printf '\n'; bench beta '200|N/A'; summary; } >base.log
benchmark_ids base.log >base-got.ids
expect 0 "benchmark_ids reads the base run as module path and id" "" cmp base-got.ids base.ids
printf 'gungraun::benches::plain\nwarning: unused variable: x\n  --> src/lib.rs:1:1\nbench-gate: x\n' >noid.log
benchmark_ids noid.log >noid.ids
printf 'gungraun::benches::plain\n' >noid.want
expect 0 "a header without an id is its module path; other lines are not headers" "" cmp noid.ids noid.want

{ bench alpha '100|100'; bench beta_renamed '260|N/A'; summary; } >renamed.log
expect 1 "a renamed case fails" "gungraun::benches::beta case ran at d2f3ceb but not in the working tree" gate none.tsv renamed.log
expect 1 "and the new name is reported as new" "gungraun::benches::beta_renamed case is new, not compared" gate none.tsv renamed.log

{ bench alpha '100|100'; summary; } >removed.log
expect 1 "an unlisted removal fails" "gungraun::benches::beta case ran at d2f3ceb but not in the working tree" gate none.tsv removed.log
printf '[[removed]]\npackage = "pl-render"\nid = "gungraun::benches::beta case"\nreason = "beta measured nothing"\n' >beta.toml
read_removed beta.toml >beta.tsv
expect 0 "a removal listed in bench-removed.toml passes" "gungraun::benches::beta case ran at d2f3ceb and was removed on purpose (bench-removed.toml: beta measured nothing)" gate beta.tsv removed.log
printf '[[removed]]\npackage = "pl-other"\nid = "gungraun::benches::beta case"\nreason = "another crate"\n' >other.toml
read_removed other.toml >other.tsv
expect 1 "an entry for another package does not excuse the removal" "ran at d2f3ceb but not in the working tree" gate other.tsv removed.log
expect 1 "an entry whose id still runs fails" "bench-removed.toml lists gungraun::benches::beta case, which still runs in the working tree; delete that entry" gate beta.tsv same.log
printf '[[removed]]\npackage = "pl-render"\nid = "gungraun::benches::gamma case"\nreason = "removed long ago"\n' >gamma.toml
read_removed gamma.toml >gamma.tsv
expect 0 "an entry that ran at neither revision passes, with a note" "which ran at neither d2f3ceb nor the working tree; the entry can be deleted" gate gamma.tsv same.log
{ bench beta_renamed '260|N/A'; summary; } >all-renamed.log
expect 1 "listing one removal does not excuse another" "gungraun::benches::alpha case ran at d2f3ceb but not in the working tree" gate beta.tsv all-renamed.log

{ bench alpha '100|100'; bench beta '200|N/A'; summary; } >no-baseline.log
expect 1 "a base benchmark with no baseline value fails" "beta case was not compared against d2f3ceb, its Callgrind line reads: Instructions: 200|N/A (No change)" gate none.tsv no-baseline.log
{ bench alpha '100|100'; bench beta 'N/A|200'; summary; } >no-head.log
expect 1 "a base benchmark with no working-tree value fails" "its Callgrind line reads: Instructions: N/A|200" gate none.tsv no-head.log
{ bench alpha '100|100'; printf 'gungraun::benches::beta case:(())\n  ======= DHAT =====\n  Total bytes:    64|64    (No change)\n'; summary; } >no-callgrind.log
expect 1 "a base benchmark without a Callgrind Instructions line fails" "beta case was not compared against d2f3ceb: its output has no Callgrind Instructions line" gate none.tsv no-callgrind.log
{ bench alpha '100|100'; printf 'gungraun::benches::beta case:(())\n  ======= CACHEGRIND =====\n  Instructions:    200|200    (No change)\n'; summary; } >cachegrind-only.log
expect 1 "another tool's Instructions line does not stand in for Callgrind's" "beta case was not compared against d2f3ceb: its output has no Callgrind Instructions line" gate none.tsv cachegrind-only.log

# New metrics and tools: only the Callgrind Instructions line of a base benchmark decides.
{ bench alpha '100|100' 'N/A|N/A'; bench beta '200|200' '64|N/A'; summary; } >new-dhat.log
expect 0 "DHAT lines without a base value do not fail" "2 of 2 benchmarks at d2f3ceb compared" gate none.tsv new-dhat.log
{ bench alpha '100|100' -; bench beta '200|200' -; summary; } >no-dhat.log
expect 0 "a benchmark without DHAT lines passes" "2 of 2" gate none.tsv no-dhat.log
{ bench alpha '100|100' -; printf '  Dr:                                                  7|N/A                  (*********)\n'; bench beta '200|200'; summary; } >new-metric.log
expect 0 "a new Callgrind metric without a base value does not fail" "2 of 2" gate none.tsv new-metric.log
{ bench alpha '100|100'; printf '  ======= CACHEGRIND ==================\n  Instructions:          100|N/A       (*********)\n  ======= MEMCHECK ====================\n  Errors:                  0|N/A       (*********)\n'; bench beta '200|200'; summary; } >new-tool.log
expect 0 "a new tool, even one with its own Instructions line, does not fail" "2 of 2" gate none.tsv new-tool.log
{ printf 'gungraun::benches::alpha case:(())\n  Instructions:     100|100    (No change)\n'; printf 'gungraun::benches::beta case:(())\n  Instructions:     200|200    (No change)\n'; summary; } >callgrind-only.log
expect 0 "Callgrind as the only tool prints no headline and still counts" "2 of 2" gate none.tsv callgrind-only.log

# Output shapes from real runs.
{ bench alpha '100|100'; bench beta '260|200'; } >regressed.log
awk '/======= DHAT/ && !done { print ""; print "Performance has regressed: Instructions (200 -> 260) regressed by +30.0000% (>+2.00000%)"; done = 1 } 1' regressed.log >regressed2.log
printf '\nGungraun result: Regressed. 1 without regressions; 1 regressed; 0 filtered; 2 benchmarks finished in 0.9s\n' >>regressed2.log
expect 0 "a regressed benchmark is still compared (regression lines sit between tools)" "2 of 2" gate none.tsv regressed2.log
sed 's/^\(gungraun::[^ ]*\)/\x1b[32m\1\x1b[0m/; s/|/\x1b[1m|\x1b[0m/' same.log >ansi.log
expect 0 "coloured output is read" "2 of 2" gate none.tsv ansi.log
: >empty.log
expect 1 "a compare run that printed no benchmark fails" "the run printed no benchmark header" gate none.tsv empty.log
expect 1 "and names every base benchmark as not compared" "gungraun::benches::alpha case ran at d2f3ceb but not in the working tree" gate none.tsv empty.log

# A crate new in the working tree: no base ids, so every benchmark is new and nothing is compared.
: >new.ids
expect 0 "a new crate's benchmarks are new, not compared" "gungraun::benches::alpha case is new, not compared" check_compared pl-new d2f3ceb new.ids none.tsv same.log
lacks "with no compared count" "benchmarks at d2f3ceb compared"
printf '[[removed]]\npackage = "pl-new"\nid = "gungraun::benches::alpha case"\nreason = "r"\n' >new.toml
read_removed new.toml >new.tsv
expect 1 "an entry whose id runs in a new crate fails" "which still runs in the working tree" check_compared pl-new d2f3ceb new.ids new.tsv same.log

if ((failures > 0)); then
  echo "$failures bench-gate test(s) failed"
  exit 1
fi
echo "all bench-gate tests passed"
