#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Tests for the parts of scripts/bench-gate.sh that read files: bench-removed.toml and gungraun's output, and for the
# package selection, including the BENCH_GATE_ONLY_PACKAGE switch (whole-gate runs with a stand-in cargo), and for
# keep_cases and the probe_* functions of scripts/guardrail-selftest.sh, which leave only pl-render's cases level_scale
# and level_for in its clone and make its bench-gate probes there. The logs below are synthetic, in the format of
# gungraun-runner 0.20.1 (src/runner/format.rs). The end-to-end runs with real benchmarks are in
# scripts/guardrail-selftest.sh. Run: scripts/tests/bench-gate.test.sh
set -euo pipefail
gate_script="$(cd "$(dirname "$0")/.." && pwd)/bench-gate.sh"
# shellcheck source=/dev/null # the script is linted on its own
source "$gate_script"
unset GITHUB_ACTIONS # set only where a test asks for it (CI sets it for every step)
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

{ printf 'bench-gate: baseline pl-render at d2f3ceb\n'; bench alpha '100|N/A'; printf '\n'; bench beta '200|N/A' -; summary; } >base.log
benchmark_ids base.log >base-got.ids
expect 0 "benchmark_ids reads the base run as module path and id" "" cmp base-got.ids base.ids
printf 'gungraun::benches::plain\nwarning: unused variable: x\n  --> src/lib.rs:1:1\nbench-gate: x\nerror[E0425]: cannot find value\nCaused by:\n' >noid.log
benchmark_ids noid.log >noid.ids
printf 'gungraun::benches::plain\n' >noid.want
expect 0 "a header without an id is its module path; other lines are not headers" "" cmp noid.ids noid.want
printf 'gungraun::benches::größe case:(())\ngungraun::benches::r#type case:(())\n' >unicode.log
benchmark_ids unicode.log >unicode.ids
printf 'gungraun::benches::größe case\ngungraun::benches::r#type case\n' >unicode.want
expect 0 "a non-ASCII or raw identifier is read as a header" "" cmp unicode.ids unicode.want
base_benchmarks base.log >base-got.tsv
printf 'gungraun::benches::alpha case\tTotal bytes,Total blocks\ngungraun::benches::beta case\t\n' >base.want
expect 0 "base_benchmarks records the DHAT limited metrics each base benchmark reported" "" cmp base-got.tsv base.want

# --- one run against the cases.rs it ran ----------------------------------------------------------------------------
run_ok() { check_run "pl-render at d2f3ceb" "$@"; } # <declared ids> <log>
: >empty.log
{ bench alpha '100|100'; printf '\nGungraun result: Ok. 1 without regressions; 0 regressed; 0 filtered; 1 benchmarks finished in 0.9s\n'; } >alpha-only.log
expect 0 "a run that printed exactly its declared cases passes" "" run_ok base.ids same.log
: >none.ids
expect 0 "an empty bench (no case declared, nothing printed) passes" "" run_ok none.ids empty.log
expect 1 "a declared case the run did not print fails" "pl-render at d2f3ceb: gungraun::benches::beta case is declared in cases.rs but the run did not print it" run_ok base.ids alpha-only.log
printf 'gungraun::benches::alpha case\n' >alpha.ids
expect 1 "a printed case cases.rs does not declare fails" "the run printed gungraun::benches::beta case, which cases.rs does not declare" run_ok alpha.ids same.log
expect 1 "an empty case list with printed benchmarks fails" "which cases.rs does not declare" run_ok none.ids same.log
{ bench alpha '100|100'; printf '\nGungraun result: Ok. 1 without regressions; 0 regressed; 1 filtered; 1 benchmarks finished in 0.9s\n'; } >filtered.log
expect 1 "a run that filtered benchmarks fails" "gungraun filtered 1 benchmark(s)" run_ok alpha.ids filtered.log
{ bench alpha '100|100'; bench beta '200|200'; printf '\nGungraun result: Ok. 3 without regressions; 0 regressed; 0 filtered; 3 benchmarks finished in 0.9s\n'; } >count.log
expect 1 "a finished count that differs from the printed benchmarks fails" "gungraun finished 3 benchmarks, but 2 were printed" run_ok base.ids count.log
{ bench alpha '100|100'; bench beta '200|200'; } >no-summary.log
expect 1 "benchmarks without a Gungraun result line fail" "expected one Gungraun result line, found 0" run_ok base.ids no-summary.log
{ bench alpha '100|100'; bench beta '200|200'; printf '\nGungraun result: Ok.\n'; } >odd-summary.log
expect 1 "an unreadable Gungraun result line fails" "cannot read the Gungraun result line" run_ok base.ids odd-summary.log
printf 'gungraun::benches::größe case:(())\n  Instructions:     1|1    (No change)\n\nGungraun result: Ok. 1 without regressions; 0 regressed; 0 filtered; 1 benchmarks finished in 0.1s\n' >unicode-run.log
printf 'gungraun::benches::größe case\n' >unicode-declared.ids
expect 0 "a non-ASCII case is matched against cases.rs" "" run_ok unicode-declared.ids unicode-run.log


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
expect 1 "a compare run that printed no benchmark names every base benchmark as not compared" "gungraun::benches::alpha case ran at d2f3ceb but not in the working tree" gate none.tsv empty.log
expect 0 "an empty bench at both revisions passes" "no benchmark ran at d2f3ceb or in the working tree, nothing to compare" check_compared pl-empty d2f3ceb none.ids none.tsv empty.log

# Compared means numbers on both sides of the Callgrind Instructions line.
{ bench alpha 'abc|100'; bench beta '200|200'; summary; } >not-number.log
expect 1 "a non-numeric Instructions value is not compared" "alpha case was not compared against d2f3ceb, its Callgrind line reads: Instructions: abc|100" gate none.tsv not-number.log
{ bench alpha '100|1.5'; bench beta '200|200'; summary; } >fraction.log
expect 1 "a fractional Instructions value is not compared" "its Callgrind line reads: Instructions: 100|1.5" gate none.tsv fraction.log

# A benchmark that measured 0 instructions never entered its function: it measures nothing, new or compared.
{ bench alpha '0|10'; bench beta '200|200'; summary; } >zero.log
expect 1 "a compared benchmark that measured 0 instructions fails" "gungraun::benches::alpha case measured 0 Callgrind instructions: its benchmark function never ran" gate none.tsv zero.log
{ bench alpha '100|100'; bench beta '200|200'; bench gamma '0|N/A'; summary; } >zero-new.log
expect 1 "so does a new one" "gungraun::benches::gamma case measured 0 Callgrind instructions" gate none.tsv zero-new.log
{ bench alpha '100|0'; bench beta '200|200'; summary; } >zero-base.log
expect 0 "0 at the base only is not the working tree's fault" "2 of 2" gate none.tsv zero-base.log

# A limited DHAT metric the base reported must still be reported; dropping DHAT is not adding things.
printf 'gungraun::benches::alpha case\tTotal bytes,Total blocks\ngungraun::benches::beta case\t\n' >base-dhat.tsv
gate_dhat() { check_compared pl-render d2f3ceb base-dhat.tsv none.tsv "$1"; }
expect 0 "the DHAT metrics the base reported are compared" "2 of 2" gate_dhat same.log
expect 1 "dropping DHAT fails for a benchmark that reported it" "gungraun::benches::alpha case reported DHAT Total bytes at d2f3ceb, but the working tree does not" gate_dhat no-dhat.log
expect 1 "and names each lost metric" "reported DHAT Total blocks at d2f3ceb" gate_dhat no-dhat.log
{ bench alpha '100|100' 'N/A|64'; bench beta '200|200' -; summary; } >dhat-gone.log
expect 1 "a DHAT metric N/A in the working tree fails" "reported DHAT Total bytes at d2f3ceb, but the working tree does not" gate_dhat dhat-gone.log
{ bench alpha '100|100'; bench beta '200|200'; summary; } >dhat-added.log
expect 0 "DHAT added to a benchmark that had none passes" "2 of 2" gate_dhat dhat-added.log

# On GitHub Actions a deletable entry is also an annotation.
gate_on_github() { (export GITHUB_ACTIONS=true; gate "$@"); }
expect 0 "a deletable entry is a notice annotation on GitHub Actions" "::notice title=bench-removed.toml::pl-render: bench-removed.toml lists gungraun::benches::gamma case" gate_on_github gamma.tsv same.log
expect 0 "and not elsewhere" "" gate gamma.tsv same.log
lacks "no annotation outside GitHub Actions" "::notice"

# --- regression limits ----------------------------------------------------------------------------------------------
# Callgrind instructions regress only over BOTH +2 % and +16 instructions, and a rise over +2 % that the floor waived is
# a notice; DHAT total bytes and blocks regress over +2 %. A rise within +2 % prints nothing.
# base-dhat.tsv: alpha reported both DHAT metrics at the base, beta none.
# shellcheck disable=SC2154 # limits is set by the sourced bench-gate.sh
expect 0 "gungraun gets only the DHAT limits; the gate applies the instruction rule" "" \
  test "${limits[*]}" = "--dhat-limits=totalbytes=2%,totalblocks=2%"
limits_gate() { check_limits pl-format base-dhat.tsv "$1"; } # <log>
ir() { { bench alpha "$1"; bench beta '200|200' -; summary; } >ir.log; } # <alpha Instructions new|old>

ir '343|333'
expect 0 "+3 % and +10 instructions passes with a notice" "bench-gate: pl-format: notice: gungraun::benches::alpha case: Callgrind instructions 333 -> 343 (+10, +3.00 %), over +2 % but not over +16 instructions, so not a regression" limits_gate ir.log
lacks "and is not called a regression" "REGRESSION"
ir '583|566'
expect 3 "+3 % and +17 instructions fails" "bench-gate: pl-format: REGRESSION gungraun::benches::alpha case: Callgrind instructions 566 -> 583 (+17, +3.00 %), over both +2 % and +16 instructions" limits_gate ir.log
ir '1100|1000'
expect 3 "+10 % and +100 instructions fails (numbers compare as numbers)" "Callgrind instructions 1000 -> 1100 (+100, +10.00 %), over both +2 % and +16 instructions" limits_gate ir.log
ir '505000|500000'
expect 0 "+1 % and +5,000 instructions passes" "" limits_gate ir.log
lacks "silently" "alpha"
ir '116|100'
expect 0 "exactly +16 instructions is not over the absolute limit" "Callgrind instructions 100 -> 116 (+16, +16.00 %), over +2 % but not over +16 instructions" limits_gate ir.log
ir '867|850'
expect 0 "exactly +2 % is not over the percentage limit" "" limits_gate ir.log
lacks "and passes silently" "alpha"
ir '868|850'
expect 3 "just over both limits fails" "Callgrind instructions 850 -> 868 (+18, +2.12 %), over both" limits_gate ir.log
ir '17|0'
expect 3 "a rise from 0 over +16 instructions fails" "Callgrind instructions 0 -> 17 (+17, from 0), over both" limits_gate ir.log
ir '16|0'
expect 0 "a rise from 0 of +16 instructions passes with a notice" "Callgrind instructions 0 -> 16 (+16, from 0), over +2 % but not over +16 instructions" limits_gate ir.log
ir '90|100'
expect 0 "a fall passes" "" limits_gate ir.log
lacks "and prints nothing" "alpha"
{ bench alpha '100|100'; bench beta '200|200' -; bench gamma '999|N/A' -; summary; } >new-case.log
expect 0 "a benchmark new in the working tree is not judged" "" limits_gate new-case.log
lacks "and prints nothing" "gamma"

{ bench alpha '100|100' '103|100'; bench beta '200|200' -; summary; } >dhat-up.log
expect 3 "a DHAT rise over +2 % still fails" "bench-gate: pl-format: REGRESSION gungraun::benches::alpha case: DHAT total bytes 100 -> 103 (+3, +3.00 %), over +2 %" limits_gate dhat-up.log
expect 3 "and names each DHAT metric" "DHAT total blocks 100 -> 103 (+3, +3.00 %), over +2 %" limits_gate dhat-up.log
{ bench alpha '100|100' '102|100'; bench beta '200|200' -; summary; } >dhat-small.log
expect 0 "a DHAT rise of exactly +2 % passes" "" limits_gate dhat-small.log
lacks "silently" "alpha"
{ bench alpha '100|100' '103|N/A'; bench beta '200|200' '999|1'; summary; } >dhat-new.log
expect 1 "a DHAT metric the base reported must be readable on both sides" "gungraun::benches::alpha case: cannot read DHAT Total bytes, so its limits cannot be applied: Total bytes: 103|N/A (No change)" limits_gate dhat-new.log
lacks "and a DHAT metric the base did not report is not judged" "beta"

ir 'abc|100'
expect 1 "an unreadable Instructions value fails closed" "gungraun::benches::alpha case: cannot read the Callgrind Instructions line, so its limits cannot be applied: Instructions: abc|100 (No change)" limits_gate ir.log
ir '100|1.5'
expect 1 "a fractional Instructions value fails closed" "cannot read the Callgrind Instructions line" limits_gate ir.log
{ bench alpha '100|100' 'x|100'; bench beta '200|200' -; summary; } >dhat-bad.log
expect 1 "an unreadable DHAT value fails closed" "cannot read DHAT Total bytes" limits_gate dhat-bad.log
{ printf 'gungraun::benches::alpha case:(())\n  ======= DHAT =====\n  Total bytes:    64|64    (No change)\n  Total blocks:    1|1    (No change)\n'; bench beta '200|200' -; summary; } >no-core.log
expect 1 "a base benchmark without a Callgrind Instructions line fails closed" "gungraun::benches::alpha case: cannot read a Callgrind Instructions line" limits_gate no-core.log
{ bench alpha 'abc|100'; bench beta '260|200' -; summary; } >bad-and-up.log
expect 4 "an unreadable value with a regression in the same run is 4 (both)" "REGRESSION gungraun::benches::beta case" limits_gate bad-and-up.log
expect 4 "and names the unreadable value" "gungraun::benches::alpha case: cannot read the Callgrind Instructions line" limits_gate bad-and-up.log

limits_on_github() { local GITHUB_ACTIONS=true; export GITHUB_ACTIONS; limits_gate "$@"; }
ir '343|333'
expect 0 "a rise the floor waived is a notice annotation on GitHub Actions" "::notice title=bench-gate::pl-format: notice: gungraun::benches::alpha case: Callgrind instructions 333 -> 343 (+10, +3.00 %25)" limits_on_github ir.log
ir '505000|500000'
expect 0 "a rise within +2 % is no annotation" "" limits_on_github ir.log
lacks "on GitHub Actions either" "title=bench-gate::"
ir '583|566'
expect 3 "a regression is an error annotation on GitHub Actions" "::error title=bench-gate::pl-format: REGRESSION gungraun::benches::alpha case: Callgrind instructions 566 -> 583 (+17, +3.00 %25)" limits_on_github ir.log
expect 3 "and neither outside it" "" limits_gate ir.log
lacks "no annotation outside GitHub Actions" "title=bench-gate::"

# One compared run as the main loop judges it: 0; 3 when a limit was exceeded (REGRESSION); 1 when a check could not
# compare or read a value (INCOMPLETE); 4 when both, so the loop reports a REGRESSION and an INCOMPLETE comparison.
run_judged() { judge_run pl-format d2f3ceb base.ids base-dhat.tsv none.tsv "$1"; } # <log>
expect 0 "a run within the limits is judged 0" "2 of 2 benchmarks at d2f3ceb compared" run_judged same.log
ir '583|566'
expect 3 "a run over the limits is judged 3 (REGRESSION)" "REGRESSION gungraun::benches::alpha case" run_judged ir.log
{ bench alpha '100|100' '103|x'; bench beta '200|200' -; summary; } >old-dhat-bad.log
expect 1 "a value only check_limits cannot read makes the run 1 (INCOMPLETE)" "gungraun::benches::alpha case: cannot read DHAT Total bytes" run_judged old-dhat-bad.log
lacks "although check_compared compared it" "not compared"
{ bench alpha '100|100' '103|x'; bench beta '260|200' -; summary; } >bad-and-regressed.log
expect 4 "an unreadable value and a regression in the same run are 4 (REGRESSION and INCOMPLETE)" "REGRESSION gungraun::benches::beta case" run_judged bad-and-regressed.log
expect 4 "and the unreadable value is named too" "gungraun::benches::alpha case: cannot read DHAT Total bytes" run_judged bad-and-regressed.log
{ bench alpha '583|566'; bench beta '200|200'; printf '\nGungraun result: Regressed. 1 without regressions; 1 regressed; 0 filtered; 3 benchmarks finished in 0.9s\n'; } >short-and-regressed.log
expect 4 "a run that is short in another check and over a limit is 4" "gungraun finished 3 benchmarks, but 2 were printed" run_judged short-and-regressed.log
expect 4 "and its regression is named" "REGRESSION gungraun::benches::alpha case" run_judged short-and-regressed.log
expect 1 "a run that does not match its cases.rs is 1" "gungraun finished 3 benchmarks, but 2 were printed" run_judged count.log

# A crate new in the working tree: no base ids, so every benchmark is new and nothing is compared.
: >new.ids
expect 0 "a new crate's benchmarks are new, not compared" "gungraun::benches::alpha case is new, not compared" check_compared pl-new d2f3ceb new.ids none.tsv same.log
lacks "with no compared count" "benchmarks at d2f3ceb compared"
printf '[[removed]]\npackage = "pl-new"\nid = "gungraun::benches::alpha case"\nreason = "r"\n' >new.toml
read_removed new.toml >new.tsv
expect 1 "an entry whose id runs in a new crate fails" "which still runs in the working tree" check_compared pl-new d2f3ceb new.ids new.tsv same.log

# --- bench-removed.toml packages, crate discovery and renames -------------------------------------------------------
expect 0 "an entry for a working-tree gungraun package passes" "" check_removed_packages beta.tsv pl-render pl-other
expect 1 "an entry for any other package fails" "bench-removed.toml lists package pl-render, which has no gungraun bench in the working tree" check_removed_packages beta.tsv pl-other
mk_crate() { # <tree> <dir> <package name> [no-bench]
  mkdir -p "$1/crates/$2/benches"
  printf '[package]\nname = "%s"\n' "$3" >"$1/crates/$2/Cargo.toml"
  if [[ "${4:-}" != no-bench ]]; then : >"$1/crates/$2/benches/gungraun.rs"; fi
}
mk_crate base pl-a pl-a && mk_crate base pl-b pl-b && mk_crate base pl-c pl-c && mk_crate base pl-d pl-d
mk_crate head pl-a pl-a && mk_crate head pl-b pl-b-renamed && mk_crate head pl-c pl-c no-bench && mk_crate head pl-e pl-e
list_packages() { local -a names; local -A dirs; gungraun_packages "$1" names dirs; local n; for n in "${names[@]}"; do printf '%s %s\n' "$n" "${dirs[$n]}"; done; }
list_packages head >head.pkgs
printf 'pl-a crates/pl-a\npl-b-renamed crates/pl-b\npl-e crates/pl-e\n' >head.want
expect 0 "gungraun_packages lists each package with its crate directory" "" cmp head.pkgs head.want
renamed_packages base head >renames.got
printf 'pl-b\tpl-b-renamed\n' >renames.want
expect 0 "a package renamed in place is paired with its new name; a crate without a bench is not" "" cmp renames.got renames.want

# check_worker_calls runs `cargo xtask worker-calls` in the checkout; stubbed here, so only the wiring is tested (the
# counting itself is xtask's, tested there).
# shellcheck disable=SC2329 # called by check_worker_calls, from the sourced script
cargo() { echo "cargo $*" >>cargo.calls; return "$stub_exit"; }
stub_exit=0
expect 0 "worker-calls finding every worker case ran once passes" "" check_worker_calls "$dir" pl-x crates/pl-x/benches/cases.rs gh/pl-x/gungraun/benches
expect 0 "check_worker_calls passes the cases file and the benches directory" "" grep -qF "cargo run --locked --quiet -p xtask -- worker-calls crates/pl-x/benches/cases.rs gh/pl-x/gungraun/benches" cargo.calls
: >cargo.calls
expect 0 "the call after a new package's --save-baseline=base run passes" "" check_worker_calls "$dir" pl-x crates/pl-x/benches/cases.rs gh/pl-x/gungraun/benches base
expect 0 "that call reads the saved baseline's files (--saved-baseline base)" "" grep -qxF "cargo run --locked --quiet -p xtask -- worker-calls --saved-baseline base crates/pl-x/benches/cases.rs gh/pl-x/gungraun/benches" cargo.calls
stub_exit=1
expect 1 "a worker case that ran its worker another number of times makes the comparison incomplete" "pl-x: a worker: case did not run its worker function exactly once (worker-calls exit 1)" check_worker_calls "$dir" pl-x crates/pl-x/benches/cases.rs gh/pl-x/gungraun/benches
stub_exit=2
expect 1 "an unreadable output is not a pass either" "(worker-calls exit 2)" check_worker_calls "$dir" pl-x crates/pl-x/benches/cases.rs gh/pl-x/gungraun/benches
unset -f cargo

# --- workspace members ----------------------------------------------------------------------------------------------
members_of() { workspace_members "$1" >members.got; } # <tree>
mkdir -p ws1 ws2
cat >ws1/Cargo.toml <<'EOF'
# SPDX-License-Identifier: AGPL-3.0-or-later
[workspace]
resolver = "3"
members = [
    "crates/pl-a", # "crates/commented-out"
    'crates/pl-b',
    # "crates/pl-old",
    "crates/pl-c" ]
exclude = ["fuzz"]

[workspace.package]
members = ["crates/not-workspace"]
EOF
printf 'crates/pl-a\ncrates/pl-b\ncrates/pl-c\n' >members.want
expect 0 "workspace_members reads a multi-line members array: literal strings, comments, no other table" "" members_of ws1
expect 0 "and lists exactly its members" "" cmp members.got members.want
printf '[package]\nname = "solo"\n\n[workspace]\nmembers = ["crates/one", "crates/two"] # a comment\n' >ws2/Cargo.toml
printf 'crates/one\ncrates/two\n' >members.want
expect 0 "workspace_members reads a one-line members array" "" members_of ws2
expect 0 "and lists exactly its members" "" cmp members.got members.want

# --- package selection and BENCH_GATE_ONLY_PACKAGE, the whole gate --------------------------------------------------
# scripts/bench-gate.sh runs in a throwaway repository whose cargo is a stand-in: it records each `cargo bench` as
# `bench <checkout> <package> <save|compare>` (checkout `base` is <base-rev>'s worktree, `gaterepo` the working
# tree), prints every case the package's cases.rs lists (one id per line here) as gungraun would, and answers
# `xtask bench-cases` with those lines and `xtask worker-calls` with success. So the packages the gate builds at each
# revision are read from calls.log. FAKE_IR sets the instructions a compare run measures (default 100, the base's).
# Members: pl-a (two cases), pl-b (one case), pl-c (no benches), pl-d (cases.rs, no gungraun.rs).
mkdir -p e2e-bin
cat >e2e-bin/cargo <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
args=" $* "
case "$args" in
  *" -p xtask -- bench-cases "*) cat "${@: -1}" ;;
  *" -p xtask -- worker-calls "*) ;;
  *" bench "*)
    package="" previous=""
    for a in "$@"; do
      if [[ "$previous" == -p ]]; then package=$a; fi
      previous=$a
    done
    if [[ "$args" == *" --save-baseline=base "* ]]; then mode=save new=100 old=N/A; else mode=compare new=${FAKE_IR:-100} old=100; fi
    echo "bench $(basename "$PWD") $package $mode" >>"$FAKE_CARGO_CALLS"
    crate=$(dirname "$(grep -lx "name = \"$package\"" crates/*/Cargo.toml)")
    n=0
    while IFS= read -r id; do
      printf '%s:(())\n  Instructions:     %s|%s    (No change)\n' "$id" "$new" "$old"
      n=$((n + 1))
    done <"$crate/benches/cases.rs"
    printf '\nGungraun result: Ok. %d without regressions; 0 regressed; 0 filtered; %d benchmarks finished in 0.1s\n' "$n" "$n"
    ;;
  *) echo "stand-in cargo: unexpected call: $*" >&2; exit 99 ;;
esac
EOF
chmod +x e2e-bin/cargo
: >e2e.gitconfig
git init -q -b main gaterepo
printf '[workspace]\nresolver = "3"\nmembers = [\n    "crates/pl-a",\n    "crates/pl-b",\n    "crates/pl-c",\n    "crates/pl-d",\n]\n' >gaterepo/Cargo.toml
mk_crate gaterepo pl-a pl-a && mk_crate gaterepo pl-b pl-b && mk_crate gaterepo pl-c pl-c no-bench && mk_crate gaterepo pl-d pl-d no-bench
printf 'gungraun::benches::one case\ngungraun::benches::two case\n' >gaterepo/crates/pl-a/benches/cases.rs
printf 'gungraun::benches::one case\n' >gaterepo/crates/pl-b/benches/cases.rs
printf 'gungraun::benches::one case\n' >gaterepo/crates/pl-d/benches/cases.rs
rmdir gaterepo/crates/pl-c/benches
(
  cd gaterepo
  export GIT_CONFIG_GLOBAL="$dir/e2e.gitconfig"
  git config user.name t && git config user.email 0+t@users.noreply.github.com && git config commit.gpgsign false
  git add -A && git commit -q -m fixture
)
whole_gate() { # [<VAR=value>...]: scripts/bench-gate.sh HEAD in the throwaway repository, its cargo calls in calls.log
  : >calls.log
  (cd gaterepo && env -u GITHUB_JOB -u GITHUB_ACTIONS -u BENCH_GATE_ONLY_PACKAGE PATH="$dir/e2e-bin:$PATH" \
    FAKE_CARGO_CALLS="$dir/calls.log" CARGO_TARGET_DIR="$dir/target" GIT_CONFIG_GLOBAL="$dir/e2e.gitconfig" "$@" \
    bash "$gate_script" HEAD)
}
printf 'bench base pl-a save\nbench base pl-b save\nbench gaterepo pl-a compare\nbench gaterepo pl-b compare\n' >every.calls
printf 'bench base pl-b save\nbench gaterepo pl-b compare\n' >only-b.calls
restricted_line='bench-gate: restricted to pl-b (guardrail self-test only)'

# `lacks` reads the output of the last `expect`, so it follows the gate run directly.
expect 0 "unset: the gate compares every gungraun package" "bench-gate: no regression against HEAD" whole_gate
lacks "and says nothing about a restriction" "restricted to"
expect 0 "and builds each one at base and head, as before the switch existed" "" cmp calls.log every.calls
expect 0 "empty: the same as unset" "bench-gate: pl-b: 1 of 1 benchmarks at" whole_gate BENCH_GATE_ONLY_PACKAGE=
lacks "and nothing said about a restriction" "restricted to"
expect 0 "every package built at base and head" "" cmp calls.log every.calls
expect 0 "unset in the CI bench-gate job: unchanged" "bench-gate: pl-a: 2 of 2 benchmarks at" whole_gate GITHUB_JOB=bench-gate
expect 0 "every package built at base and head" "" cmp calls.log every.calls

expect 0 "set (in the guardrails job): the gate compares that one package" "bench-gate: pl-b: 1 of 1 benchmarks at" \
  whole_gate GITHUB_JOB=guardrails BENCH_GATE_ONLY_PACKAGE=pl-b
lacks "no other package is mentioned" "pl-a"
expect 0 "its first line says so" "" test "$(head -n 1 out)" == "$restricted_line"
expect 0 "and only that package is built, at base and at head" "" cmp calls.log only-b.calls

expect 0 "set in a local run (GITHUB_JOB unset): honoured" "$restricted_line" whole_gate BENCH_GATE_ONLY_PACKAGE=pl-b
expect 0 "only that package is built" "" cmp calls.log only-b.calls
expect 0 "set with GITHUB_JOB empty: honoured as a local run" "$restricted_line" \
  whole_gate GITHUB_JOB= BENCH_GATE_ONLY_PACKAGE=pl-b
expect 0 "only that package is built" "" cmp calls.log only-b.calls
# guardrails, the one CI job the switch is honoured in, must be the guardrails job's id in the workflow.
expect 0 "guardrails is a job id in .github/workflows/ci.yml" "" \
  grep -qx '  guardrails:' "$(dirname "$gate_script")/../.github/workflows/ci.yml"

# Every other CI job is refused: the bench-gate job, a renamed one, any other.
expect 2 "set in the CI bench-gate job: refused" "BENCH_GATE_ONLY_PACKAGE=pl-b is refused in the CI bench-gate job" \
  whole_gate GITHUB_JOB=bench-gate BENCH_GATE_ONLY_PACKAGE=pl-b
lacks "and without claiming a restriction" "restricted to"
expect 1 "before anything is built" "" test -s calls.log
expect 2 "set in a renamed bench-gate job: refused" "BENCH_GATE_ONLY_PACKAGE=pl-b is refused in the CI bench job" \
  whole_gate GITHUB_JOB=bench BENCH_GATE_ONLY_PACKAGE=pl-b
lacks "and without claiming a restriction" "restricted to"
expect 1 "before anything is built" "" test -s calls.log
expect 2 "set in another CI job: refused" "BENCH_GATE_ONLY_PACKAGE=pl-b is refused in the CI lint job" \
  whole_gate GITHUB_JOB=lint BENCH_GATE_ONLY_PACKAGE=pl-b
expect 1 "before anything is built" "" test -s calls.log
expect 2 "set in a job whose id only starts with guardrails: refused" \
  "BENCH_GATE_ONLY_PACKAGE=pl-b is refused in the CI guardrails-old job" \
  whole_gate GITHUB_JOB=guardrails-old BENCH_GATE_ONLY_PACKAGE=pl-b
expect 1 "before anything is built" "" test -s calls.log
# Under GitHub Actions an empty or missing GITHUB_JOB is never taken for a local run; the guardrails job still passes.
gha_refusal='BENCH_GATE_ONLY_PACKAGE=pl-b is refused: GITHUB_ACTIONS is set but GITHUB_JOB is empty'
expect 2 "set in a CI step with GITHUB_JOB empty: refused" "$gha_refusal" \
  whole_gate GITHUB_ACTIONS=true GITHUB_JOB= BENCH_GATE_ONLY_PACKAGE=pl-b
lacks "and without claiming a restriction" "restricted to"
expect 1 "before anything is built" "" test -s calls.log
expect 2 "set in a CI step with GITHUB_JOB unset: refused" "$gha_refusal" \
  whole_gate GITHUB_ACTIONS=true BENCH_GATE_ONLY_PACKAGE=pl-b
expect 1 "before anything is built" "" test -s calls.log
expect 0 "set in the guardrails job under GitHub Actions: honoured" "$restricted_line" \
  whole_gate GITHUB_ACTIONS=true GITHUB_JOB=guardrails BENCH_GATE_ONLY_PACKAGE=pl-b
expect 0 "only that package is built" "" cmp calls.log only-b.calls

# The verdict line at the end of a restricted run names the restriction too; an unrestricted run's is unchanged.
expect 0 "unrestricted, no regression" "" whole_gate
expect 0 "the last line is the verdict, unchanged" "" test "$(tail -n 1 out)" == "bench-gate: no regression against HEAD"
expect 0 "restricted, no regression" "" whole_gate BENCH_GATE_ONLY_PACKAGE=pl-b
expect 0 "the verdict line names the restriction" "" \
  test "$(tail -n 1 out)" == "bench-gate: no regression against HEAD (restricted to pl-b)"
expect 3 "unrestricted, a regression" "bench-gate: pl-a: REGRESSION" whole_gate FAKE_IR=200
expect 0 "the verdict line is unchanged" "" test "$(tail -n 1 out)" == "bench-gate: REGRESSION against HEAD"
expect 3 "restricted, a regression" "bench-gate: pl-b: REGRESSION" whole_gate FAKE_IR=200 BENCH_GATE_ONLY_PACKAGE=pl-b
expect 0 "the verdict line names the restriction" "" \
  test "$(tail -n 1 out)" == "bench-gate: REGRESSION against HEAD (restricted to pl-b)"
expect 1 "unrestricted, incomplete (a case measured 0 instructions)" "measured 0 Callgrind instructions" whole_gate FAKE_IR=0
expect 0 "the verdict line is unchanged" "" \
  test "$(tail -n 1 out)" == "bench-gate: INCOMPLETE comparison against HEAD: see the reasons above"
expect 1 "restricted, incomplete" "measured 0 Callgrind instructions" whole_gate FAKE_IR=0 BENCH_GATE_ONLY_PACKAGE=pl-b
expect 0 "the verdict line names the restriction" "" \
  test "$(tail -n 1 out)" == "bench-gate: INCOMPLETE comparison against HEAD (restricted to pl-b): see the reasons above"
expect 2 "set to an unknown package: refused" "BENCH_GATE_ONLY_PACKAGE=pl-nope is not a member of the workspace" \
  whole_gate BENCH_GATE_ONLY_PACKAGE=pl-nope
expect 1 "before anything is built" "" test -s calls.log
mk_crate gaterepo pl-x pl-x && printf 'gungraun::benches::one case\n' >gaterepo/crates/pl-x/benches/cases.rs
expect 2 "set to a crate with a bench that is not a workspace member: refused" \
  "BENCH_GATE_ONLY_PACKAGE=pl-x is not a member of the workspace" whole_gate BENCH_GATE_ONLY_PACKAGE=pl-x
expect 1 "before anything is built" "" test -s calls.log
rm -r gaterepo/crates/pl-x
expect 2 "set to a member without benches/cases.rs: refused" "BENCH_GATE_ONLY_PACKAGE=pl-c: crates/pl-c has no benches/cases.rs" \
  whole_gate BENCH_GATE_ONLY_PACKAGE=pl-c
expect 1 "before anything is built" "" test -s calls.log
expect 2 "set to a member without a gungraun bench: refused" "BENCH_GATE_ONLY_PACKAGE=pl-d: crates/pl-d has no benches/gungraun.rs" \
  whole_gate BENCH_GATE_ONLY_PACKAGE=pl-d
expect 1 "before anything is built" "" test -s calls.log

# bench-removed.toml entries are checked against every package, restricted or not.
printf '[[removed]]\npackage = "pl-a"\nid = "gungraun::benches::gone case"\nreason = "test"\n' >gaterepo/bench-removed.toml
expect 0 "set: a bench-removed.toml entry for another package is still accepted" "bench-gate: no regression against HEAD" \
  whole_gate BENCH_GATE_ONLY_PACKAGE=pl-b
expect 0 "and only that package is built" "" cmp calls.log only-b.calls
rm gaterepo/bench-removed.toml
# A package renamed in place is restricted by its working-tree name, and compared against its base results.
sed -i 's/^name = "pl-b"$/name = "pl-b2"/' gaterepo/crates/pl-b/Cargo.toml
printf 'bench base pl-b save\nbench gaterepo pl-b2 compare\n' >only-b2.calls
expect 0 "set to a package renamed in place: compared under its new name" \
  "bench-gate: pl-b (crates/pl-b) is named pl-b2 in the working tree, compared as pl-b2" whole_gate BENCH_GATE_ONLY_PACKAGE=pl-b2
expect 0 "built as pl-b at base and pl-b2 at head" "" cmp calls.log only-b2.calls
printf 'bench base pl-a save\nbench gaterepo pl-a compare\n' >only-a.calls
expect 0 "set to another package: compared alone" "bench-gate: pl-a: 2 of 2 benchmarks at" whole_gate BENCH_GATE_ONLY_PACKAGE=pl-a
lacks "and the rename of a package not compared is not reported" "pl-b2"
expect 0 "only that package is built" "" cmp calls.log only-a.calls
git -C gaterepo checkout -q -- crates/pl-b/Cargo.toml

# --- the self-test's bench: keep_cases (scripts/guardrail-selftest.sh) ----------------------------------------------
# The self-test runs its bench-gate probes on pl-render with only the cases level_scale and level_for left in cases.rs;
# its probe_* functions (next section) then edit those two cases and pool.rs. keep_cases makes that file: the listed
# cases kept verbatim, in file order, and every other line of the case list dropped.
selftest_script="$(dirname "$gate_script")/guardrail-selftest.sh"
# shellcheck source=/dev/null # the script is linted on its own
source "$selftest_script"
mkdir -p keep
cat >keep/cases.rs <<'EOF'
// SPDX-License-Identifier: AGPL-3.0-or-later
// Synthetic cases.rs for the keep_cases tests.
macro_rules! cases {
    ($harness:ident) => {
        pl_bench::benches! { $harness;
            // --- c0: before ---
            early => pl_x::early {
                setup: match 0u8 {
                    alpha => alpha,
                },
                run: |v: u8| pl_x::early(v),
            }
            alpha => pl_x::alpha {
                setup: {
                    let v = 1;
                    v
                },
                run: |v: &u8| pl_x::alpha(*v),
            }
            beta => pl_x::beta {
                setup: (),
                run: |u: ()| { let () = u; pl_x::beta() },
            }
            // --- c2: after ---
            one_line => pl_x::one { setup: (), run: |u: ()| { let () = u; pl_x::one() } }
            gamma => pl_x::gamma {
                setup: (),
                run: |u: ()| { let () = u; pl_x::gamma() },
                worker: "*::x::job",
            }
            // --- end c2 ---
        }
    };
}
EOF
cat >keep/alpha-beta.want <<'EOF'
// SPDX-License-Identifier: AGPL-3.0-or-later
// Synthetic cases.rs for the keep_cases tests.
macro_rules! cases {
    ($harness:ident) => {
        pl_bench::benches! { $harness;
            alpha => pl_x::alpha {
                setup: {
                    let v = 1;
                    v
                },
                run: |v: &u8| pl_x::alpha(*v),
            }
            beta => pl_x::beta {
                setup: (),
                run: |u: ()| { let () = u; pl_x::beta() },
            }
        }
    };
}
EOF
kept() { keep_cases "$@" >keep/got 2>keep/err; } # <cases.rs> <id>...: stdout in keep/got, stderr in keep/err
expect 0 "keep_cases keeps the listed cases" "" kept keep/cases.rs alpha beta
expect 0 "verbatim and in file order; other cases, comments, and a match arm inside a dropped case, are gone" "" \
  cmp keep/got keep/alpha-beta.want
expect 1 "and says nothing on stderr" "" test -s keep/err
expect 0 "listed in another order: the same file" "" kept keep/cases.rs beta alpha
expect 0 "file order, not argument order" "" cmp keep/got keep/alpha-beta.want
expect 0 "one case listed" "" kept keep/cases.rs gamma
expect 0 "only that case is left, its worker: line included" "" \
  cmp keep/got <(sed -e '/^            \/\/ --- c0/,/^            \/\/ --- c2: after ---$/d' -e '/one_line/d' -e '/end c2/d' keep/cases.rs)
expect 1 "an id that is not a case: refused" "keep_cases: keep/cases.rs: nope is not a case in the case list" \
  keep_cases keep/cases.rs alpha nope
expect 1 "no id: refused" "keep_cases: no case ids given" keep_cases keep/cases.rs
expect 1 "an id that is not an identifier: refused" "keep_cases: 'a b' is not a case id" keep_cases keep/cases.rs 'a b'
expect 1 "a pattern as an id: refused" "keep_cases: 'al.*' is not a case id" keep_cases keep/cases.rs 'al.*'
expect 1 "a missing file: refused" "keep_cases: keep/none.rs: no such file" keep_cases keep/none.rs alpha
sed '/^            beta => /,/^            }$/s/beta/alpha/' keep/cases.rs >keep/twice.rs
expect 1 "a case declared twice: refused" "keep_cases: keep/twice.rs: alpha is declared 2 times in the case list" \
  keep_cases keep/twice.rs alpha
expect 1 "a kept case written on one line: refused (where it ends cannot be read)" \
  "keep_cases: keep/cases.rs: case one_line (line 25) does not open a block: its line must end in {" \
  keep_cases keep/cases.rs one_line
sed '/^                run: |v: &u8| pl_x::alpha(\*v),$/{n;d}' keep/cases.rs >keep/open.rs
expect 1 "a kept case still open at the next case: refused" \
  'keep_cases: keep/open.rs: case alpha (line 13) is not closed by a } line at its own indentation before the next case starts' \
  keep_cases keep/open.rs alpha
sed '/^                worker: "\*::x::job",$/{n;d}' keep/cases.rs >keep/open-end.rs
expect 1 "a kept case still open where the case list closes: refused" \
  'keep_cases: keep/open-end.rs: case gamma (line 26) is not closed by a } line at its own indentation before the case list closes' \
  keep_cases keep/open-end.rs gamma
sed 's/pl_bench::benches! {/other::benches! {/' keep/cases.rs >keep/no-list.rs
expect 1 "no pl_bench::benches! line: refused" \
  'keep_cases: keep/no-list.rs: no case list (no line starting with pl_bench::benches! { indented 8 spaces)' \
  keep_cases keep/no-list.rs alpha
sed 's/^        pl_bench::benches! {/    pl_bench::benches! {/' keep/cases.rs >keep/indent.rs
expect 1 "the macro line at another indentation: refused" \
  'keep_cases: keep/indent.rs: no case list (no line starting with pl_bench::benches! { indented 8 spaces)' \
  keep_cases keep/indent.rs alpha
sed '2a // pl_bench::benches! { opens the case list below' keep/cases.rs >keep/comment.rs
expect 0 "a comment naming the macro above it: not taken for the case list" "" kept keep/comment.rs alpha beta
expect 0 "the comment is kept as scaffolding, the cases are the same" "" \
  cmp keep/got <(sed '2a // pl_bench::benches! { opens the case list below' keep/alpha-beta.want)
sed '/^        }$/d' keep/cases.rs >keep/unclosed.rs
expect 1 "a case list that never closes: refused" \
  'keep_cases: keep/unclosed.rs: the case list (line 5) is never closed by a } line indented 8 spaces' \
  keep_cases keep/unclosed.rs alpha
# The real file the self-test reduces: what is left is exactly its two probe cases, level_scale and level_for, as the
# file writes them, inside the file's own scaffolding (read here with sed, not with keep_cases's awk).
pl_render_cases="$(dirname "$gate_script")/../crates/pl-render/benches/cases.rs"
{
  sed -n '1,/pl_bench::benches! {/p' "$pl_render_cases"
  sed -n '/^            level_scale => /,/^            }$/p' "$pl_render_cases"
  sed -n '/^            level_for => /,/^            }$/p' "$pl_render_cases"
  sed -n '/^        }$/,$p' "$pl_render_cases"
} >keep/probe.want
case_lines='^            [A-Za-z_][A-Za-z0-9_]* => '
expect 0 "pl-render's cases.rs: keep_cases keeps level_scale and level_for" "" \
  kept "$pl_render_cases" level_scale level_for
expect 0 "and the result is the probe pair inside the file's scaffolding" "" cmp keep/got keep/probe.want
expect 0 "two cases left" "" test "$(grep -cE "$case_lines" keep/got)" -eq 2
expect 0 "of more than two" "" test "$(grep -cE "$case_lines" "$pl_render_cases")" -gt 2
cp keep/got keep/probe-base.rs # the self-test's clone commits this file; the probes below start from it

# --- the self-test's probes (scripts/guardrail-selftest.sh) ---------------------------------------------------------
# Each probe edits a copy of the real crates/pl-render/src/pool.rs or of keep/probe-base.rs, as the self-test edits its
# clone, so an edit to a line a probe is anchored on fails here, not 30 to 50 minutes into the self-test. Each result is
# checked without the probe's own sed: line numbers from grep -n, the added lines deleted with awk and the rest compared
# with the original.
pl_render_pool="$(dirname "$gate_script")/../crates/pl-render/src/pool.rs"
mkdir -p probe
line_of() { # <file> <grep pattern>: the number of the one line matching the pattern; nothing if not exactly one
  local n
  n=$(grep -n -- "$2" "$1" | cut -d: -f1) || return 0
  if [[ "$n" =~ ^[0-9]+$ ]]; then echo "$n"; fi
}
line_at() { # <file> <n>: line n of the file
  awk -v n="$2" 'NR == n' "$1"
}
drop_lines() { # <file> <a> <b>: the file without lines a to b
  awk -v a="$2" -v b="$3" 'NR < a || NR > b' "$1"
}
untouched() { # <probe> <file>...: runs the probe on the files; its exit status, or 9 when it changed any of them
  local probe=$1 f code=0
  shift
  for f in "$@"; do cp -- "$f" "$f.before"; done
  "$probe" "$@" || code=$?
  for f in "$@"; do
    if ! cmp -s -- "$f" "$f.before"; then
      echo "untouched: $probe changed $f"
      code=9
    fi
  done
  return "$code"
}
cp keep/cases.rs probe/no-anchor.rs # no level_scale or level_for anywhere, no level_scale signature

# probe_regression: eight black_box rounds as the first line of level_scale, anchored on its contract signature.
level_scale_sig='^pub fn level_scale(level: i8) -> f32 {$'
expect 0 "pl-render's pool.rs: level_scale's signature line is there exactly once" "" \
  test "$(grep -c -- "$level_scale_sig" "$pl_render_pool")" -eq 1
cp "$pl_render_pool" probe/pool.rs
expect 0 "probe_regression on a copy of pool.rs" "" probe_regression probe/pool.rs
n=$(line_of probe/pool.rs "$level_scale_sig")
expect 0 "the line after level_scale's signature is the eight-round fold" "" \
  test "$(line_at probe/pool.rs $((${n:-0} + 1)))" = '    let level = (0..8).fold(level, |acc, _| std::hint::black_box(acc));'
expect 0 "and deleting that one line gives pool.rs back" "" \
  cmp <(drop_lines probe/pool.rs $((${n:-0} + 1)) $((${n:-0} + 1))) "$pl_render_pool"
expect 1 "probe_regression on a file without the signature: refused, the file unchanged" "" \
  untouched probe_regression probe/no-anchor.rs

# probe_rename: the level_scale case renamed level_scale_renamed, and measuring 31 levels instead of 25.
cp keep/probe-base.rs probe/rename.rs
expect 0 "probe_rename on a copy of the probe pair" "" probe_rename probe/rename.rs
n=$(line_of keep/probe-base.rs '^            level_scale => ')
expect 0 "the level_scale case line is renamed" "" \
  test "$(line_at probe/rename.rs "${n:-0}")" = '            level_scale_renamed => pl_render::pool::level_scale {'
expect 0 "the line after it sets up 31 levels" "" \
  test "$(line_at probe/rename.rs $((${n:-0} + 1)))" = '                setup: (-15_i8..=15).collect::<Vec<i8>>(),'
expect 0 "every other line is unchanged" "" \
  cmp <(drop_lines probe/rename.rs "${n:-0}" $((${n:-0} + 1))) <(drop_lines keep/probe-base.rs "${n:-0}" $((${n:-0} + 1)))
expect 1 "probe_rename on a file without the level_scale case: refused, the file unchanged" "" \
  untouched probe_rename probe/no-anchor.rs
awk -v n="${n:-0}" 'NR == n + 1 { sub(/-12_i8/, "-11_i8") } { print }' keep/probe-base.rs >probe/other-setup.rs
expect 1 "probe_rename on a level_scale case with another setup: refused, the file unchanged" "" \
  untouched probe_rename probe/other-setup.rs

# probe_remove: the level_for case deleted, and listed in bench-removed.toml as removed on purpose.
printf '# SPDX-License-Identifier: AGPL-3.0-or-later\n# A synthetic bench-removed.toml.\n' >probe/removed.base.toml
cp keep/probe-base.rs probe/remove.rs
cp probe/removed.base.toml probe/removed.toml
expect 0 "probe_remove on a copy of the probe pair" "" probe_remove probe/remove.rs probe/removed.toml
first=$(line_of keep/probe-base.rs '^            level_for => ')
last=$(grep -n '^            }$' keep/probe-base.rs | awk -F: -v f="${first:-0}" '$1 > f && !last { last = $1 } END { print last }' || true)
expect 0 "the level_for case's lines, and only those, are gone" "" \
  cmp probe/remove.rs <(drop_lines keep/probe-base.rs "${first:-0}" "${last:-0}")
expect 0 "one case line is left" "" test "$(grep -cE "$case_lines" probe/remove.rs)" -eq 1
{
  cat probe/removed.base.toml
  printf '\n[[removed]]\npackage = "pl-render"\nid = "gungraun::benches::level_for case"\nreason = "guardrail self-test probe"\n'
} >probe/removed.want
expect 0 "bench-removed.toml gains exactly the level_for entry" "" cmp probe/removed.toml probe/removed.want
printf 'pl-render\tgungraun::benches::level_for case\tguardrail self-test probe\n' >probe/removed.tsv
expect 0 "which the gate reads as that removal" "" cmp <(read_removed probe/removed.toml) probe/removed.tsv
cp probe/removed.base.toml probe/removed.toml
expect 1 "probe_remove on a file without the level_for case: refused, neither file changed" "" \
  untouched probe_remove probe/no-anchor.rs probe/removed.toml

# probe_add: a case new at HEAD, level_scale_wide (49 levels), inserted before the level_for case.
cat >probe/wide.want <<'EOF'
            level_scale_wide => pl_render::pool::level_scale {
                setup: (-24_i8..=24).collect::<Vec<i8>>(),
                run: |levels: &Vec<i8>| levels.iter().map(|&l| pl_render::pool::level_scale(l)).sum::<f32>(),
            }
EOF
cp keep/probe-base.rs probe/add.rs
expect 0 "probe_add on a copy of the probe pair" "" probe_add probe/add.rs
expect 0 "three case lines" "" test "$(grep -cE "$case_lines" probe/add.rs)" -eq 3
n=$(line_of probe/add.rs '^            level_for => ')
expect 0 "the four lines before the level_for case are the new case" "" \
  cmp <(awk -v n="${n:-0}" 'NR >= n - 4 && NR < n' probe/add.rs) probe/wide.want
expect 0 "and deleting them gives the probe pair back" "" \
  cmp <(drop_lines probe/add.rs $((${n:-0} - 4)) $((${n:-0} - 1))) keep/probe-base.rs
expect 1 "probe_add on a file without the level_for case: refused, the file unchanged" "" \
  untouched probe_add probe/no-anchor.rs

if ((failures > 0)); then
  echo "$failures bench-gate test(s) failed"
  exit 1
fi
echo "all bench-gate tests passed"
