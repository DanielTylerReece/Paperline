#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Tests for the parts of scripts/bench-gate.sh that read files: bench-removed.toml and gungraun's output, and for the
# package selection, including the BENCH_GATE_ONLY_PACKAGE switch (whole-gate runs with a stand-in cargo), and for
# keep_cases and the probe_* functions of scripts/guardrail-selftest.sh, which leave only pl-render's cases level_scale
# and level_for in its clone and make its bench-gate probes there. The logs below are synthetic, in the format of
# gungraun-runner 0.20.1 (src/runner/format.rs). The end-to-end runs with real benchmarks are in
# scripts/guardrail-selftest.sh. Run: scripts/tests/bench-gate.test.sh
# bench-noise.toml (per-case allowances) is tested like bench-removed.toml, through check_limits, and end to end
# with the stand-in cargo.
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
# One benchmark: header, then the Callgrind section with Instructions <new|old>, then DHAT lines <new|old> unless "-"
# (Total blocks takes the 4th argument when there is one, else the same value as Total bytes).
bench() { # <case> <Instructions new|old> [<DHAT new|old> | - [<Total blocks new|old>]]
  printf 'gungraun::benches::%s case:((0 .. 64).map(| i | [i as f32, 0.0]).collect::<Vec<[f32; 2]>>() ...\n' "$1"
  printf '  ======= CALLGRIND ===================================================================================\n'
  printf '  Baselines:                                              |base\n'
  printf '  Instructions:                                       %-21s(No change)\n' "$2"
  printf '  L1 Hits:                                             12|12                   (No change)\n'
  if [[ "${3:-}" != - ]]; then
    printf '  ======= DHAT ========================================================================================\n'
    printf '  Total bytes:                                        %-21s(No change)\n' "${3:-64|64}"
    printf '  Total blocks:                                       %-21s(No change)\n' "${4:-${3:-1|1}}"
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
expect 0 "gungraun gets only the DHAT limits; the gate applies the instruction rule" "" \
  test "$(dhat_limits_flag pl-format none.tsv)" = "--dhat-limits=totalbytes=2%,totalblocks=2%"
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

# --- bench-noise.toml -----------------------------------------------------------------------------------------------
# read_noise prints `<package>\t<id>\t<metric>\t<limit_pct>\t<reason>` per entry; check_limits holds the one listed
# metric of the one listed case to the entry's limit_pct, and everything else to the global limits.
noise_entries() { read_noise "$1" >noise.tsv; }

expect 0 "read_noise: a file with only comments has no entries" "" noise_entries empty.toml
expect 1 "and prints none" "" grep -q . noise.tsv

cat >noise-two.toml <<'EOF'
# SPDX-License-Identifier: AGPL-3.0-or-later
[[noise]]
package = "pl-render"
id = "gungraun::benches::alpha case"   # as bench-gate prints it
metric = "totalblocks"
limit_pct = 6   # a whole number
reason = "  alpha blocks move with the build  "

[[ noise ]]
reason  =  "a # inside quotes is not a comment"
limit_pct=10
metric =   "totalbytes"
id="gungraun::benches::beta case"
package = "pl-other"
EOF
expect 0 "read_noise: two entries are read" "" noise_entries noise-two.toml
printf 'pl-render\tgungraun::benches::alpha case\ttotalblocks\t6\talpha blocks move with the build\npl-other\tgungraun::benches::beta case\ttotalbytes\t10\ta # inside quotes is not a comment\n' >noise-two.want
expect 0 "as package, id, metric, limit_pct and the trimmed reason, in order" "" cmp noise.tsv noise-two.want
noise_entry=$'package = "p"\nid = "i"\nmetric = "totalblocks"\nlimit_pct = 6\nreason = "r"'
noise_with() { # <key> <value as written>: the entry lines of $noise_entry with that key's value replaced
  local line out=""
  while IFS= read -r line; do
    if [[ "$line" == "$1 = "* ]]; then line="$1 = $2"; fi
    out+="$line"$'\n'
  done <<<"$noise_entry"
  printf '%s' "$out"
}
printf '[[noise]]\n%s\n[[noise]]\n%s\n[[noise]]\n%s\n' "$noise_entry" "$(noise_with metric '"totalbytes"')" \
  "$(noise_with metric '"instructions"')" >noise-both.toml
expect 0 "read_noise: one case may have an entry for each metric, instructions included" "" noise_entries noise-both.toml
printf 'p\ti\t%s\t6\tr\n' totalblocks totalbytes instructions >noise-both.want
expect 0 "three lines, one per metric" "" cmp noise.tsv noise-both.want

bad_noise() { # <description> <text of the error> <entry lines>
  printf '# SPDX-License-Identifier: AGPL-3.0-or-later\n[[noise]]\n%s\n' "$3" >bad-noise.toml
  expect 1 "$1" "$2" noise_entries bad-noise.toml
}
for key in package id metric limit_pct reason; do
  bad_noise "read_noise: a missing $key is refused" "bad-noise.toml:2: the [[noise]] entry has no $key" \
    "$(grep -v "^$key = " <<<"$noise_entry")"
done
bad_noise "read_noise: an empty reason is refused" "bad-noise.toml:2: the [[noise]] entry has an empty reason" \
  "$(noise_with reason '""')"
bad_noise "read_noise: a blank reason is refused" "the [[noise]] entry has an empty reason" "$(noise_with reason '"   "')"
bad_noise "read_noise: an empty package is refused" "the [[noise]] entry has an empty package" "$(noise_with package '""')"
bad_noise "read_noise: an empty id is refused" "the [[noise]] entry has an empty id" "$(noise_with id '""')"
bad_noise "read_noise: a package that is not a package name is refused" \
  "bad-noise.toml:2: the [[noise]] entry's package \"pl/x\" is not a package name (letters, digits, - and _ only)" \
  "$(noise_with package '"pl/x"')"
for metric in totalunits TotalBlocks '' Instructions ir; do
  bad_noise "read_noise: metric \"$metric\" is refused" \
    "bad-noise.toml:5: metric must be totalblocks, totalbytes or instructions, not \"$metric\"" \
    "$(noise_with metric "\"$metric\"")"
done
for limit in '"6"' 6.5 6% 06 -6 2 0 11 100; do
  bad_noise "read_noise: limit_pct $limit is refused" \
    "bad-noise.toml:6: limit_pct must be a whole number over 2 and at most 10, without quotes" \
    "$(noise_with limit_pct "$limit")"
done
# limit_pct's lower bound is the rule the entry relaxes: dhat_limit_pct for a DHAT metric, ir_limit_pct for
# instructions. Both are 2, so each is moved to 4 here in turn to tell them apart; the metric may come after limit_pct.
# shellcheck disable=SC2034 # read_noise reads these locals (bash scoping is dynamic)
noise_bounds() { local dhat_limit_pct=$1 ir_limit_pct=$2; read_noise "$3" >noise.tsv; } # <dhat> <ir> <file>
printf '[[noise]]\n%s\n' "$(noise_with limit_pct 3)" >noise-3.toml
printf '[[noise]]\n%s\n' "$(noise_with limit_pct 3 | sed 's/^metric = .*/metric = "instructions"/')" >noise-3-ir.toml
printf '[[noise]]\npackage = "p"\nid = "i"\nlimit_pct = 3\nmetric = "instructions"\nreason = "r"\n' >noise-3-ir-late.toml
expect 1 "read_noise: an instructions limit_pct at or under ir_limit_pct is refused, with that bound" \
  "noise-3-ir.toml:5: limit_pct must be a whole number over 4 and at most 10, without quotes" noise_bounds 2 4 noise-3-ir.toml
expect 1 "also when metric comes after limit_pct (refused at limit_pct's line)" \
  "noise-3-ir-late.toml:4: limit_pct must be a whole number over 4 and at most 10, without quotes" \
  noise_bounds 2 4 noise-3-ir-late.toml
expect 0 "while a DHAT entry's limit_pct 3 is accepted" "" noise_bounds 2 4 noise-3.toml
expect 1 "read_noise: a DHAT limit_pct at or under dhat_limit_pct is refused, with that bound" \
  "noise-3.toml:5: limit_pct must be a whole number over 4 and at most 10, without quotes" noise_bounds 4 2 noise-3.toml
expect 0 "while an instructions entry's limit_pct 3 is accepted" "" noise_bounds 4 2 noise-3-ir.toml
expect 0 "and so is one whose metric comes after limit_pct" "" noise_bounds 4 2 noise-3-ir-late.toml
bad_noise "read_noise: an unknown key is refused" \
  "bad-noise.toml:3: only comments, [[noise]] and package, id, metric, limit_pct and reason are allowed here" \
  "${noise_entry/package = /name = }"
bad_noise "read_noise: a repeated key is refused" "bad-noise.toml:5: repeated key id" \
  $'package = "p"\nid = "j"\nid = "i"\nmetric = "totalblocks"\nlimit_pct = 6\nreason = "r"'
bad_noise "read_noise: a single-quoted string is refused" \
  "bad-noise.toml:3: the value of package must be a plain \"...\" string (no escapes)" "$(noise_with package "'p'")"
bad_noise "read_noise: an escape sequence is refused" "the value of id must be a plain \"...\" string (no escapes)" \
  "$(noise_with id '"a\"b"')"
bad_noise "read_noise: a tab in a value is refused" "bad-noise.toml:4: the value of id holds a tab" \
  "$(noise_with id $'"a\tb"')"
bad_noise "read_noise: the same package, id and metric twice is refused, at the second entry" \
  "bad-noise.toml:8: i of p is listed twice for totalblocks" "$noise_entry"$'\n[[noise]]\n'"$noise_entry"
printf 'metric = "totalblocks"\n' >noise-outside.toml
expect 1 "read_noise: a key outside [[noise]] is refused" "noise-outside.toml:1: a key outside a [[noise]] entry" \
  noise_entries noise-outside.toml
printf 'limit_pct = 6\n' >noise-outside.toml
expect 1 "read_noise: limit_pct outside [[noise]] too" "noise-outside.toml:1: a key outside a [[noise]] entry" \
  noise_entries noise-outside.toml
printf '[noise]\npackage = "p"\n' >noise-table.toml
expect 1 "read_noise: a plain [noise] table is refused" "noise-table.toml:1: only comments, [[noise]] and" \
  noise_entries noise-table.toml
printf '[[removed]]\npackage = "p"\nid = "i"\nreason = "r"\n' >noise-removed.toml
expect 1 "read_noise: a [[removed]] table is refused" "noise-removed.toml:1: only comments, [[noise]] and" \
  noise_entries noise-removed.toml

# check_noise: every entry against the ids its package's cases.rs declares, one file per package in a directory.
mkdir -p noise-declared
printf 'gungraun::benches::one case\ngungraun::benches::two case\n' >noise-declared/pl-a
printf 'pl-a\tgungraun::benches::one case\ttotalblocks\t6\tr\npl-a\tgungraun::benches::two case\ttotalbytes\t4\tr\n' >noise-ok.tsv
expect 0 "check_noise: entries whose cases their package declares pass" "" check_noise noise-ok.tsv noise-declared
cp out noise-ok.out
expect 1 "and print nothing" "" test -s noise-ok.out
stale_three='bench-gate: bench-noise.toml lists gungraun::benches::three case of pl-a (totalblocks), which its cases.rs does not declare in the working tree: a stale entry (the case was renamed or removed); delete the entry, or fix the id'
printf 'pl-a\tgungraun::benches::three case\ttotalblocks\t6\tr\n' >noise-stale.tsv
expect 1 "check_noise: an id its package does not declare is a stale entry" "$stale_three" \
  check_noise noise-stale.tsv noise-declared
printf 'pl-a\tgungraun::benches::one\ttotalblocks\t6\tr\npl-a\tgungraun::benches::on. case\ttotalblocks\t6\tr\n' >noise-part.tsv
expect 1 "check_noise: the id must be a whole declared line, read literally" "lists gungraun::benches::one of pl-a" \
  check_noise noise-part.tsv noise-declared
expect 1 "so a pattern matches nothing" "lists gungraun::benches::on. case of pl-a" check_noise noise-part.tsv noise-declared
no_bench_z='bench-gate: bench-noise.toml lists package pl-z, which has no gungraun bench in the working tree (entry gungraun::benches::one case, totalbytes): fix the package name, or delete the entry'
printf 'pl-z\tgungraun::benches::one case\ttotalbytes\t6\tr\n' >noise-nobench.tsv
expect 1 "check_noise: a package with no gungraun bench is refused" "$no_bench_z" check_noise noise-nobench.tsv noise-declared
cat noise-stale.tsv noise-nobench.tsv >noise-two-bad.tsv
expect 1 "check_noise: two bad entries, the first named" "$stale_three" check_noise noise-two-bad.tsv noise-declared
expect 1 "and the second" "$no_bench_z" check_noise noise-two-bad.tsv noise-declared

# dhat_limits_flag: gungraun's --dhat-limits for one package, each metric at the highest allowance its entries give it
# plus 0.5 (gungraun's floating-point percentage must never fail an exact +limit_pct rise the gate allows), else 2 %.
flag_is() { # <package> <read_noise output> <the flag dhat_limits_flag must print>
  local got
  got=$(dhat_limits_flag "$1" "$2") || return
  test "$got" = "$3"
}
printf 'pl-format\tgungraun::benches::alpha case\ttotalblocks\t6\ttest allowance\n' >noise-alpha.tsv
expect 0 "dhat_limits_flag: no entries, 2 % for both metrics" "" \
  flag_is pl-format none.tsv "--dhat-limits=totalbytes=2%,totalblocks=2%"
expect 0 "an entry's limit plus 0.5 for its metric in its package" "" \
  flag_is pl-format noise-alpha.tsv "--dhat-limits=totalbytes=2%,totalblocks=6.5%"
expect 0 "and not in another package" "" flag_is pl-other noise-alpha.tsv "--dhat-limits=totalbytes=2%,totalblocks=2%"
printf 'pl-format\tgungraun::benches::alpha case\ttotalblocks\t4\tr\npl-format\tgungraun::benches::beta case\ttotalblocks\t6\tr\n' >noise-4-6.tsv
expect 0 "two entries for one metric: the higher limit (4, then 6)" "" \
  flag_is pl-format noise-4-6.tsv "--dhat-limits=totalbytes=2%,totalblocks=6.5%"
tac noise-4-6.tsv >noise-6-4.tsv
expect 0 "two entries for one metric: the higher limit (6, then 4)" "" \
  flag_is pl-format noise-6-4.tsv "--dhat-limits=totalbytes=2%,totalblocks=6.5%"
printf 'pl-format\tgungraun::benches::alpha case\ttotalbytes\t5\tr\npl-format\tgungraun::benches::alpha case\ttotalblocks\t6\tr\n' >noise-5-6.tsv
expect 0 "an entry for each metric: each its own limit" "" \
  flag_is pl-format noise-5-6.tsv "--dhat-limits=totalbytes=5.5%,totalblocks=6.5%"
printf 'pl-format\tgungraun::benches::alpha case\tinstructions\t6\ttest allowance\n' >noise-alpha-ir.tsv
expect 0 "an instructions entry gives gungraun nothing (it gets no instruction limit)" "" \
  flag_is pl-format noise-alpha-ir.tsv "--dhat-limits=totalbytes=2%,totalblocks=2%"

# noise_allowances: the line the gate prints for each entry of the package it compares.
allowances_are() { # <package> <read_noise output> <the lines noise_allowances must print, or "">
  local got
  got=$(noise_allowances "$1" "$2") || return
  test "$got" = "$3"
}
expect 0 "noise_allowances: one line for the package's entry" "" allowances_are pl-format noise-alpha.tsv \
  "bench-gate: pl-format: bench-noise.toml allows gungraun::benches::alpha case a DHAT total blocks rise of up to +6 %: test allowance"
expect 0 "nothing for another package" "" allowances_are pl-other noise-alpha.tsv ""
expect 0 "total bytes named as such, entries in file order" "" allowances_are pl-format noise-5-6.tsv \
  $'bench-gate: pl-format: bench-noise.toml allows gungraun::benches::alpha case a DHAT total bytes rise of up to +5 %: r\nbench-gate: pl-format: bench-noise.toml allows gungraun::benches::alpha case a DHAT total blocks rise of up to +6 %: r'
expect 0 "instructions named as Callgrind instructions" "" allowances_are pl-format noise-alpha-ir.tsv \
  "bench-gate: pl-format: bench-noise.toml allows gungraun::benches::alpha case a Callgrind instructions rise of up to +6 %: test allowance"

# check_limits with the allowances: alpha and beta both reported both DHAT metrics at the base, all at 100|100 unless
# named; noise-alpha.tsv lets alpha's total blocks rise up to +6 %.
printf 'gungraun::benches::alpha case\tTotal bytes,Total blocks\ngungraun::benches::beta case\tTotal bytes,Total blocks\n' >base-dhat2.tsv
# noise_log [<alpha Instructions> [<alpha bytes> [<alpha blocks> [<beta blocks> [<beta Instructions>]]]]]: noise.log,
# each value new|old, 100|100 when "" or not given.
noise_log() {
  { bench alpha "${1:-100|100}" "${2:-100|100}" "${3:-100|100}"; bench beta "${5:-100|100}" '100|100' "${4:-100|100}"; summary; } >noise.log
}
noise_limits() { check_limits pl-format base-dhat2.tsv noise.log "$@"; } # [<read_noise output>]
alpha_notice='bench-gate: pl-format: notice: gungraun::benches::alpha case: DHAT total blocks 100 -> 104 (+4, +4.00 %), over +2 % but within its +6 % allowance (bench-noise.toml), so not a regression'
noise_log '' '' '104|100'
expect 0 "a listed metric rising over +2 % but within its allowance passes with a notice" "$alpha_notice" \
  noise_limits noise-alpha.tsv
lacks "and is not called a regression" "REGRESSION"
noise_log '' '' '106|100'
expect 0 "a rise of exactly the allowance passes" \
  "DHAT total blocks 100 -> 106 (+6, +6.00 %), over +2 % but within its +6 % allowance (bench-noise.toml), so not a regression" \
  noise_limits noise-alpha.tsv
noise_log '' '' '107|100'
expect 3 "a rise over the allowance fails" \
  "bench-gate: pl-format: REGRESSION gungraun::benches::alpha case: DHAT total blocks 100 -> 107 (+7, +7.00 %), over its +6 % allowance (bench-noise.toml)" \
  noise_limits noise-alpha.tsv
noise_log '' '' '102|100'
expect 0 "a rise of +2 % or less of a listed metric prints nothing" "" noise_limits noise-alpha.tsv
lacks "silently" "alpha"
noise_log '' '' '1|0'
expect 3 "a rise from 0 fails, whatever the allowance" \
  "DHAT total blocks 0 -> 1 (+1, from 0), over its +6 % allowance (bench-noise.toml)" noise_limits noise-alpha.tsv
noise_log '' '' '' '103|100'
expect 3 "the same metric of another case keeps +2 %" \
  "REGRESSION gungraun::benches::beta case: DHAT total blocks 100 -> 103 (+3, +3.00 %), over +2 %" noise_limits noise-alpha.tsv
noise_log '' '103|100' '100|100'
expect 3 "the other metric of the listed case keeps +2 %" \
  "REGRESSION gungraun::benches::alpha case: DHAT total bytes 100 -> 103 (+3, +3.00 %), over +2 %" noise_limits noise-alpha.tsv
printf 'pl-other\tgungraun::benches::alpha case\ttotalblocks\t6\ttest allowance\n' >noise-other.tsv
noise_log '' '' '104|100'
expect 3 "an entry for another package allows nothing here" \
  "REGRESSION gungraun::benches::alpha case: DHAT total blocks 100 -> 104 (+4, +4.00 %), over +2 %" noise_limits noise-other.tsv
noise_log '583|566' '' '104|100'
expect 3 "instructions keep their rule" \
  "bench-gate: pl-format: REGRESSION gungraun::benches::alpha case: Callgrind instructions 566 -> 583 (+17, +3.00 %), over both +2 % and +16 instructions" \
  noise_limits noise-alpha.tsv
noise_log '' '' '104|100'
expect 3 "without the 4th argument there is no allowance" \
  "REGRESSION gungraun::benches::alpha case: DHAT total blocks 100 -> 104 (+4, +4.00 %), over +2 %" noise_limits
noise_log
expect 1 "an unreadable allowance file fails closed" "bench-gate: pl-format: cannot read the bench-noise.toml allowances" \
  noise_limits no-such-noise.tsv
noise_limits_on_github() { local GITHUB_ACTIONS=true; export GITHUB_ACTIONS; noise_limits "$@"; }
noise_log '' '' '104|100'
expect 0 "an allowed rise is a notice annotation on GitHub Actions" \
  "::notice title=bench-gate::pl-format: notice: gungraun::benches::alpha case: DHAT total blocks 100 -> 104 (+4, +4.00 %25), over +2 %25 but within its +6 %25 allowance (bench-noise.toml), so not a regression" \
  noise_limits_on_github noise-alpha.tsv
noise_log '' '' '107|100'
expect 3 "a rise over the allowance is an error annotation on GitHub Actions" \
  "::error title=bench-gate::pl-format: REGRESSION gungraun::benches::alpha case: DHAT total blocks 100 -> 107 (+7, +7.00 %25), over its +6 %25 allowance (bench-noise.toml)" \
  noise_limits_on_github noise-alpha.tsv

# An instructions entry (noise-alpha-ir.tsv: alpha's Callgrind instructions up to +6 %) raises only the percentage of
# the instruction rule: a rise over it still fails only when it is also over +16 instructions, as without an entry.
ir_notice='bench-gate: pl-format: notice: gungraun::benches::alpha case: Callgrind instructions 1000 -> 1040 (+40, +4.00 %), over +2 % but within its +6 % allowance (bench-noise.toml), so not a regression'
noise_log '1040|1000'
expect 0 "an instruction rise over +2 % but within its allowance passes with a notice" "$ir_notice" \
  noise_limits noise-alpha-ir.tsv
lacks "and is not called a regression" "REGRESSION"
noise_log '1060|1000'
expect 0 "an instruction rise of exactly the allowance passes" \
  "Callgrind instructions 1000 -> 1060 (+60, +6.00 %), over +2 % but within its +6 % allowance (bench-noise.toml), so not a regression" \
  noise_limits noise-alpha-ir.tsv
noise_log '1070|1000'
expect 3 "an instruction rise over the allowance and over +16 instructions fails" \
  "bench-gate: pl-format: REGRESSION gungraun::benches::alpha case: Callgrind instructions 1000 -> 1070 (+70, +7.00 %), over both its +6 % allowance (bench-noise.toml) and +16 instructions" \
  noise_limits noise-alpha-ir.tsv
noise_log '107|100'
expect 0 "an instruction rise over the allowance but not over +16 instructions passes with a notice (never stricter)" \
  "Callgrind instructions 100 -> 107 (+7, +7.00 %), over its +6 % allowance (bench-noise.toml) but not over +16 instructions, so not a regression" \
  noise_limits noise-alpha-ir.tsv
lacks "and is not called a regression" "REGRESSION"
noise_log '1020|1000'
expect 0 "an instruction rise of +2 % or less prints nothing" "" noise_limits noise-alpha-ir.tsv
lacks "silently" "alpha"
noise_log '17|0'
expect 3 "an instruction rise from 0 over +16 instructions fails" \
  "Callgrind instructions 0 -> 17 (+17, from 0), over both its +6 % allowance (bench-noise.toml) and +16 instructions" \
  noise_limits noise-alpha-ir.tsv
noise_log '' '' '' '' '1030|1000'
expect 3 "the instructions of another case keep +2 %" \
  "REGRESSION gungraun::benches::beta case: Callgrind instructions 1000 -> 1030 (+30, +3.00 %), over both +2 % and +16 instructions" \
  noise_limits noise-alpha-ir.tsv
noise_log '1000|1000' '103|100' '100|100'
expect 3 "the listed case's total bytes keep +2 %" \
  "REGRESSION gungraun::benches::alpha case: DHAT total bytes 100 -> 103 (+3, +3.00 %), over +2 %" noise_limits noise-alpha-ir.tsv
noise_log '1000|1000' '100|100' '103|100'
expect 3 "and its total blocks" \
  "REGRESSION gungraun::benches::alpha case: DHAT total blocks 100 -> 103 (+3, +3.00 %), over +2 %" noise_limits noise-alpha-ir.tsv
noise_log '1040|1000'
expect 3 "a DHAT entry for the case does not loosen its instructions" \
  "REGRESSION gungraun::benches::alpha case: Callgrind instructions 1000 -> 1040 (+40, +4.00 %), over both +2 % and +16 instructions" \
  noise_limits noise-alpha.tsv
printf 'pl-other\tgungraun::benches::alpha case\tinstructions\t6\ttest allowance\n' >noise-other-ir.tsv
expect 3 "an instructions entry for another package allows nothing here" \
  "REGRESSION gungraun::benches::alpha case: Callgrind instructions 1000 -> 1040 (+40, +4.00 %), over both +2 % and +16 instructions" \
  noise_limits noise-other-ir.tsv
expect 0 "an allowed instruction rise is a notice annotation on GitHub Actions" \
  "::notice title=bench-gate::pl-format: notice: gungraun::benches::alpha case: Callgrind instructions 1000 -> 1040 (+40, +4.00 %25), over +2 %25 but within its +6 %25 allowance (bench-noise.toml), so not a regression" \
  noise_limits_on_github noise-alpha-ir.tsv
noise_log '1070|1000'
expect 3 "an instruction rise over the allowance is an error annotation on GitHub Actions" \
  "::error title=bench-gate::pl-format: REGRESSION gungraun::benches::alpha case: Callgrind instructions 1000 -> 1070 (+70, +7.00 %25), over both its +6 %25 allowance (bench-noise.toml) and +16 instructions" \
  noise_limits_on_github noise-alpha-ir.tsv
noise_log '10|0'
expect 0 "an instruction rise from 0 not over +16 instructions is a notice with an entry, as without one" \
  "Callgrind instructions 0 -> 10 (+10, from 0), over its +6 % allowance (bench-noise.toml) but not over +16 instructions, so not a regression" \
  noise_limits noise-alpha-ir.tsv
lacks "and is not called a regression" "REGRESSION"

# judge_run passes its 7th argument, the allowances, to check_limits.
noise_log '' '' '104|100'
expect 0 "judge_run with the allowances: the allowed rise passes" "$alpha_notice" \
  judge_run pl-format d2f3ceb base.ids base-dhat2.tsv none.tsv noise.log noise-alpha.tsv
expect 3 "judge_run without them: the same rise is a regression" "over +2 %" \
  judge_run pl-format d2f3ceb base.ids base-dhat2.tsv none.tsv noise.log
noise_log '1040|1000'
expect 0 "judge_run with an instructions entry: the allowed instruction rise passes" "$ir_notice" \
  judge_run pl-format d2f3ceb base.ids base-dhat2.tsv none.tsv noise.log noise-alpha-ir.tsv
expect 3 "judge_run without it: the same rise is a regression" \
  "Callgrind instructions 1000 -> 1040 (+40, +4.00 %), over both +2 % and +16 instructions" \
  judge_run pl-format d2f3ceb base.ids base-dhat2.tsv none.tsv noise.log

# The repository's own bench-noise.toml, read relative to this script (this CI step builds nothing, so the cases are
# read from each crate's cases.rs with grep): every entry names a gungraun package and a case its cases.rs declares.
repo_root="$(dirname "$gate_script")/.."
expect 0 "the repository's bench-noise.toml is read" "" noise_entries "$repo_root/bench-noise.toml"
expect 0 "and has at least one entry" "" grep -q . noise.tsv
cp noise.tsv repo-noise.tsv
repo_noise_cases() { # <read_noise output>: each entry names a gungraun package of the repository and a case it declares
  local -a names=()
  local -A dirs=()
  local package id name entries=0 bad=0
  gungraun_packages "$repo_root" names dirs
  while IFS=$'\t' read -r package id _; do
    entries=$((entries + 1))
    if [[ -z "${dirs[$package]:-}" ]]; then
      echo "$package is not a gungraun package of the repository"
      bad=1
    elif [[ ! "$id" =~ ^gungraun::benches::([A-Za-z_][A-Za-z0-9_]*)\ case$ ]]; then
      echo "$id is not shaped gungraun::benches::<case> case"
      bad=1
    else
      name=${BASH_REMATCH[1]}
      if ! grep -q "^            $name => " "$repo_root/${dirs[$package]}/benches/cases.rs"; then
        echo "${dirs[$package]}/benches/cases.rs declares no case $name"
        bad=1
      fi
    fi
  done <"$1"
  if ((entries == 0)); then
    echo "no entries"
    bad=1
  fi
  return "$bad"
}
expect 0 "each of its entries names a gungraun package and a case that package's cases.rs declares" "" \
  repo_noise_cases repo-noise.tsv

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
# FAKE_DHAT_FILE=<path> adds a DHAT section to every case, Total bytes and Total blocks as the bench helper prints them:
# 100|N/A when saving; <new>|100 when comparing, <new> from the file's `<package>\t<id>\t<bytes>\t<blocks>` line for the
# case, else 100. A compare run then judges as gungraun-runner 0.20.1 does: a value regresses when ((new - 100) / 100) *
# 100.0, in floating point (src/util.rs percentage_diff), is over the percentage of its own
# --dhat-limits=totalbytes=<B>%,totalblocks=<K>% argument (a whole or decimal number), and any regression makes the
# summary `Gungraun result: Regressed. ...` and the exit 3. FAKE_CARGO_LIMITS=<path> gets one line per compare run:
# `<package> <its --dhat-limits= argument, or none>`. FAKE_CARGO_PARALLEL=<path> gets one line per `cargo bench`:
# `<checkout> <package> <save|compare> <each --parallel argument, or none>`. It answers `xtask bench-affected <base>`
# with the file FAKE_AFFECTED=<path> and the exit FAKE_AFFECTED_EXIT (default 0), else with a `run` line for every
# package of its checkout that has a gungraun bench; FAKE_XTASK_CALLS=<path> gets `bench-affected <base>` per call.
# Like cargo, it starts each bench "binary" (/usr/bin/true) through the runner a `--config target.'cfg(all())'.runner=
# ['<path>']` names, unless FAKE_SKIP_RUNNER is set; FAKE_CARGO_RUNNER=<path> gets one line per `cargo bench`:
# `<checkout> <package> <save|compare> <the runner's path, or none>`.
# Members: pl-a (two cases), pl-b (one case), pl-c (no benches), pl-d (cases.rs, no gungraun.rs).
mkdir -p e2e-bin
cat >e2e-bin/cargo <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
args=" $* "
case "$args" in
  *" -p xtask -- bench-cases "*) cat "${@: -1}" ;;
  *" -p xtask -- worker-calls "*) ;;
  *" -p xtask -- bench-affected "*)
    if [[ -n "${FAKE_XTASK_CALLS:-}" ]]; then echo "bench-affected ${*: -1}" >>"$FAKE_XTASK_CALLS"; fi
    if [[ -n "${FAKE_AFFECTED:-}" ]]; then
      cat "$FAKE_AFFECTED"
    else
      for bench in crates/*/benches/gungraun.rs; do
        crate=$(dirname "$(dirname "$bench")")
        printf 'run\t%s\tstand-in: every package runs\n' "$(sed -n 's/^name = "\(.*\)"$/\1/p' "$crate/Cargo.toml")"
      done
    fi
    exit "${FAKE_AFFECTED_EXIT:-0}"
    ;;
  *" bench "*)
    package="" previous="" limits="" parallel="" runner=""
    runner_re="^target\\.'cfg\\(all\\(\\)\\)'\\.runner=\\['(.+)'\\]\$"
    for a in "$@"; do
      if [[ "$previous" == -p ]]; then package=$a; fi
      if [[ "$previous" == --config && "$a" =~ $runner_re ]]; then runner=${BASH_REMATCH[1]}; fi
      if [[ "$a" == --dhat-limits=* ]]; then limits=$a; fi
      if [[ "$a" == --parallel* ]]; then parallel="$parallel $a"; fi
      previous=$a
    done
    if [[ "$args" == *" --save-baseline=base "* ]]; then mode=save new=100 old=N/A; else mode=compare new=${FAKE_IR:-100} old=100; fi
    echo "bench $(basename "$PWD") $package $mode" >>"$FAKE_CARGO_CALLS"
    if [[ -n "${FAKE_CARGO_PARALLEL:-}" ]]; then echo "$(basename "$PWD") $package $mode${parallel:- none}" >>"$FAKE_CARGO_PARALLEL"; fi
    if [[ -n "${FAKE_CARGO_RUNNER:-}" ]]; then echo "$(basename "$PWD") $package $mode ${runner:-none}" >>"$FAKE_CARGO_RUNNER"; fi
    # As cargo does: start the bench binary (here /usr/bin/true) through the runner, unless FAKE_SKIP_RUNNER.
    if [[ -n "$runner" && -z "${FAKE_SKIP_RUNNER:-}" ]]; then "$runner" /usr/bin/true --bench; fi
    if [[ -n "${FAKE_CARGO_LIMITS:-}" && "$mode" == compare ]]; then echo "$package ${limits:-none}" >>"$FAKE_CARGO_LIMITS"; fi
    if [[ -n "${FAKE_DHAT_FILE:-}" && "$mode" == compare ]]; then
      if [[ ! "$limits" =~ ^--dhat-limits=totalbytes=([0-9]+(\.[0-9]+)?)%,totalblocks=([0-9]+(\.[0-9]+)?)%$ ]]; then
        echo "stand-in cargo: cannot read the DHAT limits: ${limits:-none}" >&2
        exit 99
      fi
      bytes_limit=${BASH_REMATCH[1]} blocks_limit=${BASH_REMATCH[3]}
    fi
    crate=$(dirname "$(grep -lx "name = \"$package\"" crates/*/Cargo.toml)")
    n=0 regressed=0
    while IFS= read -r id; do
      printf '%s:(())\n  Instructions:     %s|%s    (No change)\n' "$id" "$new" "$old"
      if [[ -n "${FAKE_DHAT_FILE:-}" ]]; then
        bytes=100 blocks=100 base=N/A
        if [[ "$mode" == compare ]]; then
          base=100
          while IFS=$'\t' read -r p i b k; do
            if [[ "$p" == "$package" && "$i" == "$id" ]]; then bytes=$b blocks=$k; fi
          done <"$FAKE_DHAT_FILE"
          if awk -v b="$bytes" -v k="$blocks" -v bl="$bytes_limit" -v kl="$blocks_limit" \
            'BEGIN { exit !(((b - 100) / 100) * 100.0 > bl + 0 || ((k - 100) / 100) * 100.0 > kl + 0) }'; then
            regressed=$((regressed + 1))
          fi
        fi
        printf '  ======= DHAT ========================================================================================\n'
        printf '  Total bytes:                                        %-21s(No change)\n' "$bytes|$base"
        printf '  Total blocks:                                       %-21s(No change)\n' "$blocks|$base"
      fi
      n=$((n + 1))
    done <"$crate/benches/cases.rs"
    if ((regressed > 0)); then
      printf '\nGungraun result: Regressed. %d without regressions; %d regressed; 0 filtered; %d benchmarks finished in 0.1s\n' \
        "$((n - regressed))" "$regressed" "$n"
      exit 3
    fi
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
  (cd gaterepo && env -u GITHUB_JOB -u GITHUB_ACTIONS -u GITHUB_EVENT_NAME -u BENCH_GATE_ONLY_PACKAGE -u BENCH_GATE_FULL \
    -u BENCH_GATE_PARALLEL PATH="$dir/e2e-bin:$PATH" \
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

# bench-noise.toml, the whole gate: the stand-in reports DHAT and judges it at the --dhat-limits the gate gives each
# package, and the gate holds every case to its own limit. The file is untracked in the working tree, as above.
# noise_toml [<package> [<id> [<limit_pct> [<metric>]]]]: gaterepo/bench-noise.toml, six lines holding one entry,
# limit_pct on line 5; by default pl-a's one case, totalblocks, 6.
noise_toml() {
  printf '[[noise]]\npackage = "%s"\nid = "%s"\nmetric = "%s"\nlimit_pct = %s\nreason = "test allowance"\n' \
    "${1:-pl-a}" "${2:-gungraun::benches::one case}" "${4:-totalblocks}" "${3:-6}" >gaterepo/bench-noise.toml
}
noise_gate() { : >limits.log; whole_gate FAKE_DHAT_FILE="$dir/dhat.tsv" FAKE_CARGO_LIMITS="$dir/limits.log" "$@"; }
measure() { printf '%s\tgungraun::benches::%s case\t%s\t%s\n' "$@" >dhat.tsv; } # <package> <case> <bytes> <blocks>
pl_a_result() { sed -n '/^bench-gate: compare pl-a /,/^Gungraun result:/p' "$1" | grep '^Gungraun result:'; } # <log>
printf 'pl-a --dhat-limits=totalbytes=2%%,totalblocks=2%%\npl-b --dhat-limits=totalbytes=2%%,totalblocks=2%%\n' >limits-2.want
printf 'pl-a --dhat-limits=totalbytes=2%%,totalblocks=6.5%%\npl-b --dhat-limits=totalbytes=2%%,totalblocks=2%%\n' >limits-6.want
printf 'pl-b --dhat-limits=totalbytes=2%%,totalblocks=2%%\n' >limits-b.want
stale_e7='bench-gate: bench-noise.toml lists gungraun::benches::three case of pl-a (totalblocks), which its cases.rs does not declare in the working tree: a stale entry (the case was renamed or removed); delete the entry, or fix the id'
: >dhat.tsv
expect 0 "no bench-noise.toml: no regression (E0)" "bench-gate: no regression against HEAD" noise_gate
lacks "and nothing said about bench-noise.toml" "bench-noise.toml"
expect 0 "gungraun gets 2 % for both DHAT metrics in every package" "" cmp limits.log limits-2.want
expect 0 "every package built at base and head" "" cmp calls.log every.calls
noise_toml
measure pl-a one 100 104
expect 0 "an entry: its case's total blocks may rise +4 % (E1)" \
  "bench-gate: pl-a: bench-noise.toml allows gungraun::benches::one case a DHAT total blocks rise of up to +6 %: test allowance" \
  noise_gate
cp out noise-gate.out
expect 0 "with a notice" "" grep -qxF \
  "bench-gate: pl-a: notice: gungraun::benches::one case: DHAT total blocks 100 -> 104 (+4, +4.00 %), over +2 % but within its +6 % allowance (bench-noise.toml), so not a regression" \
  noise-gate.out
expect 0 "and no regression" "" test "$(tail -n 1 noise-gate.out)" == "bench-gate: no regression against HEAD"
expect 0 "gungraun gets 6.5 % for pl-a's total blocks, 2 % for the rest" "" cmp limits.log limits-6.want
expect 0 "every package built at base and head" "" cmp calls.log every.calls
measure pl-a one 100 107
expect 3 "a rise over the allowance is a regression (E2)" \
  "bench-gate: pl-a: REGRESSION gungraun::benches::one case: DHAT total blocks 100 -> 107 (+7, +7.00 %), over its +6 % allowance (bench-noise.toml)" \
  noise_gate
cp out noise-gate.out
expect 0 "gungraun regressed it too" "" \
  test "$(pl_a_result noise-gate.out)" == "Gungraun result: Regressed. 1 without regressions; 1 regressed; 0 filtered; 2 benchmarks finished in 0.1s"
expect 0 "the verdict" "" test "$(tail -n 1 noise-gate.out)" == "bench-gate: REGRESSION against HEAD"
measure pl-a two 100 104
expect 3 "another case of the package keeps +2 % (E3)" \
  "bench-gate: pl-a: REGRESSION gungraun::benches::two case: DHAT total blocks 100 -> 104 (+4, +4.00 %), over +2 %" noise_gate
cp out noise-gate.out
expect 0 "although gungraun, at 6.5 % for the package, let it through" "" \
  test "$(pl_a_result noise-gate.out)" == "Gungraun result: Ok. 2 without regressions; 0 regressed; 0 filtered; 2 benchmarks finished in 0.1s"
measure pl-a one 104 100
expect 3 "the other metric of the listed case keeps +2 % (E4)" \
  "bench-gate: pl-a: REGRESSION gungraun::benches::one case: DHAT total bytes 100 -> 104 (+4, +4.00 %), over +2 %" noise_gate
measure pl-b one 100 104
expect 3 "the listed case's id in another package keeps +2 % (E5)" \
  "bench-gate: pl-b: REGRESSION gungraun::benches::one case: DHAT total blocks 100 -> 104 (+4, +4.00 %), over +2 %" noise_gate
: >dhat.tsv
expect 0 "restricted to another package: the entry is checked, and passes (E6)" "$restricted_line" \
  noise_gate BENCH_GATE_ONLY_PACKAGE=pl-b
lacks "no other package is mentioned" "pl-a"
expect 0 "its first line says so" "" test "$(head -n 1 out)" == "$restricted_line"
expect 0 "only that package is built" "" cmp calls.log only-b.calls
expect 0 "and gungraun gets 2 % for it" "" cmp limits.log limits-b.want
noise_toml pl-a 'gungraun::benches::three case'
expect 1 "an entry for a case the working tree does not declare is refused (E7)" "$stale_e7" noise_gate
expect 1 "before anything is built" "" test -s calls.log
expect 1 "in a run restricted to another package too (E8)" "$stale_e7" noise_gate BENCH_GATE_ONLY_PACKAGE=pl-b
expect 1 "before anything is built" "" test -s calls.log
noise_toml pl-d
expect 1 "an entry for a package with no gungraun bench is refused (E9)" \
  "bench-gate: bench-noise.toml lists package pl-d, which has no gungraun bench in the working tree" noise_gate
expect 1 "before anything is built" "" test -s calls.log
noise_toml pl-a 'gungraun::benches::one case' 11
expect 1 "a malformed entry is refused (E10)" \
  "bench-noise.toml:5: limit_pct must be a whole number over 2 and at most 10, without quotes" noise_gate
expect 1 "before anything is built" "" test -s calls.log
# An instructions entry: printed, judged by the gate alone, and no change to gungraun's --dhat-limits. Every case
# measures 200 instructions against 100 (FAKE_IR), over any allowance and over +16 instructions.
noise_toml pl-a 'gungraun::benches::one case' 6 instructions
: >dhat.tsv
expect 3 "an instructions entry: printed (E11)" \
  "bench-gate: pl-a: bench-noise.toml allows gungraun::benches::one case a Callgrind instructions rise of up to +6 %: test allowance" \
  noise_gate FAKE_IR=200
cp out noise-gate.out
expect 0 "the listed case is judged against its allowance" "" grep -qxF \
  "bench-gate: pl-a: REGRESSION gungraun::benches::one case: Callgrind instructions 100 -> 200 (+100, +100.00 %), over both its +6 % allowance (bench-noise.toml) and +16 instructions" \
  noise-gate.out
expect 0 "another case of the package against +2 %" "" grep -qxF \
  "bench-gate: pl-a: REGRESSION gungraun::benches::two case: Callgrind instructions 100 -> 200 (+100, +100.00 %), over both +2 % and +16 instructions" \
  noise-gate.out
expect 0 "gungraun gets 2 % for both DHAT metrics in every package" "" cmp limits.log limits-2.want
measure pl-a one 100 104
expect 3 "an instructions entry leaves the case's total blocks at +2 % (E12)" \
  "bench-gate: pl-a: REGRESSION gungraun::benches::one case: DHAT total blocks 100 -> 104 (+4, +4.00 %), over +2 %" noise_gate
cp out noise-gate.out
expect 0 "and gungraun, at 2 % for pl-a's total blocks, regressed it too" "" \
  test "$(pl_a_result noise-gate.out)" == "Gungraun result: Regressed. 1 without regressions; 1 regressed; 0 filtered; 2 benchmarks finished in 0.1s"
# A rise of exactly +limit_pct: the gate allows it (its check is exact), and gungraun must too. gungraun's f64
# percentage reads +7 % as 7.000000000000001, over a limit of exactly 7, so the gate gives it limit_pct + 0.5.
expect 0 "gungraun's floating-point percentage reads an exact +7 % rise as over 7" "" \
  awk 'BEGIN { exit !(((107 - 100) / 100) * 100.0 > 7) }'
for limit in 3 4 5 6 7 8 9 10; do
  noise_toml pl-a 'gungraun::benches::one case' "$limit"
  measure pl-a one 100 $((100 + limit))
  expect 0 "an exact +$limit % rise under a $limit % allowance: the gate passes it with a notice" \
    "DHAT total blocks 100 -> $((100 + limit)) (+$limit, +$limit.00 %), over +2 % but within its +$limit % allowance (bench-noise.toml), so not a regression" \
    noise_gate
  cp out noise-gate.out
  expect 0 "and gungraun agrees (+$limit %)" "" \
    test "$(pl_a_result noise-gate.out)" == "Gungraun result: Ok. 2 without regressions; 0 regressed; 0 filtered; 2 benchmarks finished in 0.1s"
done
rm gaterepo/bench-noise.toml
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

# --- --parallel and BENCH_GATE_PARALLEL -----------------------------------------------------------------------------
# gungraun runs each package's cases as many at a time as the process's CPU affinity mask has CPUs, unless
# BENCH_GATE_PARALLEL says how many; every `cargo bench` (a base run, a compare run, a package new in the working tree)
# gets the same --parallel=<n>, and a refused value stops the gate before anything is built. OMP_NUM_THREADS and
# OMP_THREAD_LIMIT, which `nproc` would follow, are ignored.
jobs_with() { local BENCH_GATE_PARALLEL=$1; export BENCH_GATE_PARALLEL; parallel_jobs; } # <value>
cpus=$(env -u OMP_NUM_THREADS -u OMP_THREAD_LIMIT nproc)
expect 0 "BENCH_GATE_PARALLEL unset or empty: the CPUs of the affinity mask" "" test "$(jobs_with "")" == "$cpus"
# parallel_jobs in a fresh bash with the given environment (and, with a CPU list, under taskset).
jobs_in() { # <taskset CPU list, or ""> <VAR=value>...
  local cpu=$1
  shift
  if [[ -n "$cpu" ]]; then
    taskset -c "$cpu" env -u BENCH_GATE_PARALLEL "$@" bash -c 'source "$1"; parallel_jobs' _ "$gate_script"
  else
    env -u BENCH_GATE_PARALLEL "$@" bash -c 'source "$1"; parallel_jobs' _ "$gate_script"
  fi
}
first_cpu=$(awk '/^Cpus_allowed_list:/ { split($2, r, "[,-]"); print r[1] }' /proc/self/status)
expect 0 "OMP_NUM_THREADS=7 on one CPU: 1 (nproc alone would say 7)" "" \
  test "$(jobs_in "$first_cpu" OMP_NUM_THREADS=7 OMP_THREAD_LIMIT=9)" == 1
expect 0 "and nproc alone would indeed say 7" "" test "$(taskset -c "$first_cpu" env OMP_NUM_THREADS=7 nproc)" == 7
if ((cpus > 1)); then
  expect 0 "OMP_THREAD_LIMIT=1 does not shrink a mask of $cpus CPUs" "" \
    test "$(jobs_in "" OMP_THREAD_LIMIT=1 OMP_NUM_THREADS=1)" == "$cpus"
else
  echo "skip OMP_THREAD_LIMIT=1 against a mask of more than one CPU (this process has one)"
fi
for n in 1 2 16 9999; do
  expect 0 "BENCH_GATE_PARALLEL=$n: $n" "" test "$(jobs_with "$n")" == "$n"
done
for bad in 0 00 01 -1 +2 1.5 2x x auto " 2" "2 " 10000; do
  expect 2 "BENCH_GATE_PARALLEL='$bad' is refused" "bench-gate: BENCH_GATE_PARALLEL=$bad is refused: it must be a whole number from 1 to 9999" \
    jobs_with "$bad"
done
mk_crate gaterepo pl-e pl-e && printf 'gungraun::benches::one case\n' >gaterepo/crates/pl-e/benches/cases.rs
parallel_lines() { # <n>: the --parallel argument the stand-in should see in every cargo bench call
  printf 'base pl-a save --parallel=%s\nbase pl-b save --parallel=%s\ngaterepo pl-a compare --parallel=%s\n' "$1" "$1" "$1"
  printf 'gaterepo pl-b compare --parallel=%s\ngaterepo pl-e save --parallel=%s\n' "$1" "$1"
}
parallel_lines "$cpus" >parallel-nproc.want
parallel_lines 3 >parallel-3.want
: >parallel.log
expect 0 "every cargo bench gets --parallel=nproc, the new package's too" "bench-gate: pl-e is new, not compared" \
  whole_gate FAKE_CARGO_PARALLEL="$dir/parallel.log"
expect 0 "the first line says how many" "" \
  test "$(head -n 1 out)" == "bench-gate: gungraun runs $cpus benchmarks at a time (--parallel=$cpus)"
expect 0 "one --parallel argument per call, nproc" "" cmp parallel.log parallel-nproc.want
: >parallel.log
expect 0 "BENCH_GATE_PARALLEL=3: every cargo bench gets --parallel=3" "bench-gate: gungraun runs 3 benchmarks at a time (--parallel=3)" \
  whole_gate FAKE_CARGO_PARALLEL="$dir/parallel.log" BENCH_GATE_PARALLEL=3
expect 0 "one --parallel argument per call, 3" "" cmp parallel.log parallel-3.want
: >parallel.log
expect 2 "BENCH_GATE_PARALLEL=0 stops the gate" "bench-gate: BENCH_GATE_PARALLEL=0 is refused" \
  whole_gate FAKE_CARGO_PARALLEL="$dir/parallel.log" BENCH_GATE_PARALLEL=0
expect 1 "before anything is built" "" test -s calls.log
expect 0 "restricted: the parallel line follows the restriction line" "" \
  whole_gate BENCH_GATE_ONLY_PACKAGE=pl-b BENCH_GATE_PARALLEL=2
cp out restricted.out
expect 0 "first the restriction" "" test "$(sed -n 1p restricted.out)" == "$restricted_line"
expect 0 "then the parallel line" "" test "$(sed -n 2p restricted.out)" == "bench-gate: gungraun runs 2 benchmarks at a time (--parallel=2)"

# --- serial_packages: packages whose cases run one at a time --------------------------------------------------------
# A package the gate's serial_packages lists runs its cases with --parallel=1, at both revisions and when it is new; every
# other package keeps the pool. The whole-gate runs use a copy of the gate whose list names stand-in packages.
# shellcheck disable=SC2034 # jobs_for reads serial_packages and parallel
expect 0 "jobs_for: a listed package runs one case at a time" "" \
  test "$(serial_packages=(pl-x pl-y) parallel=4 && jobs_for pl-y)" == 1
# shellcheck disable=SC2034 # jobs_for reads serial_packages and parallel
expect 0 "jobs_for: an unlisted package gets the pool" "" test "$(serial_packages=(pl-x pl-y) parallel=4 && jobs_for pl-z)" == 4
# shellcheck disable=SC2034 # jobs_for reads serial_packages and parallel
expect 0 "jobs_for: an empty list leaves every package in the pool" "" test "$(serial_packages=() parallel=4 && jobs_for pl-x)" == 4
expect 0 "the gate names its serial list on exactly one line" "" test "$(grep -c '^serial_packages=(' "$gate_script")" == 1
serial_gate="$dir/serial-gate.sh"
sed 's/^serial_packages=(.*)$/serial_packages=(pl-b pl-e)/' "$gate_script" >"$serial_gate"
expect 0 "the copy lists pl-b and pl-e" "" grep -qx 'serial_packages=(pl-b pl-e)' "$serial_gate"
serial_whole_gate() { local gate_script=$serial_gate; whole_gate "$@"; } # whole_gate, with the copy
printf 'base pl-a save --parallel=3\nbase pl-b save --parallel=1\ngaterepo pl-a compare --parallel=3\n' >serial.want
printf 'gaterepo pl-b compare --parallel=1\ngaterepo pl-e save --parallel=1\n' >>serial.want
: >parallel.log
expect 0 "a listed package runs one case at a time at both revisions, and so does a listed new one" \
  "bench-gate: pl-b runs its cases one at a time (serial_packages in scripts/bench-gate.sh)" \
  serial_whole_gate FAKE_CARGO_PARALLEL="$dir/parallel.log" BENCH_GATE_PARALLEL=3
cp out serial.out
expect 0 "and an unlisted package keeps the pool" "" cmp parallel.log serial.want
expect 0 "the new listed package says so too" "" \
  grep -qxF "bench-gate: pl-e runs its cases one at a time (serial_packages in scripts/bench-gate.sh)" serial.out
lacks "the pooled package says nothing of the kind" "pl-a runs its cases one at a time"
rm -r gaterepo/crates/pl-e
# The real list: pl-store and pl-sync (Task G12 fix round 1 A/B: DHAT counts of their writer-thread cases move under
# --parallel), each a gungraun package of this repository.
read -r -a real_serial <<<"$(sed -n 's/^serial_packages=(\(.*\))$/\1/p' "$gate_script")"
expect 0 "the gate runs pl-store and pl-sync one case at a time" "" test "${real_serial[*]}" == "pl-store pl-sync"
# shellcheck disable=SC2034 # gungraun_packages fills repo_names through a nameref; only repo_dirs is read
repo_names=() && declare -A repo_dirs=() && gungraun_packages "$(dirname "$gate_script")/.." repo_names repo_dirs
for p in "${real_serial[@]}"; do
  expect 0 "$p is a gungraun package of the repository" "" test -n "${repo_dirs[$p]:-}"
done

# --- the bench runner (write_runner): one fixed path for every bench binary ------------------------------------------
# Cargo starts every bench binary through the gate's runner, which execs it from <work>/bench/gungraun, so the path a
# binary starts from (argv[0], which a case's counts can depend on) has the same length at both revisions.
mk_fake() { # <path>: a "binary" that prints the length of its argv[0], its argv[0] and its arguments, then exits FAKE_EXIT
  # shellcheck disable=SC2016 # the fake's own source, expanded when it runs
  printf '#!/usr/bin/env bash\necho "${#0} $0 $*"\nexit "${FAKE_EXIT:-0}"\n' >"$1"
  chmod +x "$1"
}
mkdir -p runner-test/short runner-test/a/much/longer/directory/holding/the/same/binary
short="$dir/runner-test/short/b" long="$dir/runner-test/a/much/longer/directory/holding/the/same/binary/b"
mk_fake "$short" && mk_fake "$long"
expect 0 "write_runner prints the runner's path" "" test "$(write_runner "$dir/runner-test/w")" == "$dir/runner-test/w/run-bench"
expect 0 "the runner is executable" "" test -x runner-test/w/run-bench
expect 0 "a binary started through the runner" "" runner-test/w/run-bench "$short" --bench x
cp out runner-short.out
expect 0 "the runner marked that it ran" "" test -e runner-test/w/bench/started
rm runner-test/w/bench/started
expect 0 "another binary, at a path 41 bytes longer" "" runner-test/w/run-bench "$long" --bench x
cp out runner-long.out
link="$dir/runner-test/w/bench/gungraun"
expect 0 "starts from the link, with its arguments" "" test "$(cat runner-short.out)" == "${#link} $link --bench x"
expect 0 "both start from the same path" "" cmp runner-short.out runner-long.out
expect 0 "and the runner marked that it ran again" "" test -e runner-test/w/bench/started
expect 7 "the binary's exit status is the runner's" "" env FAKE_EXIT=7 runner-test/w/run-bench "$short"
expect 1 "a directory holding a single quote is refused" "holds a single quote, so it cannot name the bench runner" \
  write_runner "$dir/runner-test/q'uote"
printf 'bench base pl-a save\n' >first-only.calls
: >runner.log
expect 0 "the whole gate: every cargo bench starts its binary through the runner" "bench-gate: no regression against HEAD" \
  whole_gate FAKE_CARGO_RUNNER="$dir/runner.log"
expect 0 "four runs, base and working tree, each given a runner" "" test "$(grep -c ' /.*/run-bench$' runner.log)" == 4
expect 0 "the same runner for all of them" "" test "$(awk '{ print $4 }' runner.log | sort -u | wc -l)" == 1
expect 1 "a bench binary not started through the runner stops the gate" \
  "bench-gate: pl-a at $(git -C gaterepo rev-parse --short HEAD) was not started through the gate's runner" whole_gate FAKE_SKIP_RUNNER=1
expect 0 "right after that run" "" cmp calls.log first-only.calls

# --- package selection (cargo xtask bench-affected), the whole gate ---------------------------------------------------
# The stand-in answers bench-affected from FAKE_AFFECTED; the xtask's own rules are unit-tested in
# xtask/src/bench_affected.rs. A skipped package is built at neither revision, and the verdict line names it.
affected() { printf '%s\n' "$@" >affected.tsv; } # <line>...: the stand-in's bench-affected answer
select_gate() { : >xtask.calls; whole_gate FAKE_AFFECTED="$dir/affected.tsv" FAKE_XTASK_CALLS="$dir/xtask.calls" "$@"; }
printf 'bench base pl-a save\nbench gaterepo pl-a compare\n' >only-a-selected.calls
printf 'bench-affected HEAD\n' >asked.want
affected $'run\tpl-a\tcrates/pl-a/src/lib.rs changed in its own crate' $'skip\tpl-b\tno input changed; its inputs: crates/pl-b'
expect 0 "local: a package whose inputs did not change is skipped" \
  "bench-gate: pl-b skipped: no input changed; its inputs: crates/pl-b" select_gate
cp out select.out
expect 0 "the other one runs, and says why" "" \
  grep -qxF "bench-gate: pl-a runs: crates/pl-a/src/lib.rs changed in its own crate" select.out
expect 0 "the skipped package is built at neither revision" "" cmp calls.log only-a-selected.calls
expect 0 "bench-affected was asked about the base revision" "" cmp xtask.calls asked.want
expect 0 "the verdict names the skipped package" "" \
  test "$(tail -n 1 select.out)" == "bench-gate: no regression against HEAD (skipped, no input changed: pl-b)"
expect 3 "a regression in a package that runs still fails" "bench-gate: pl-a: REGRESSION" select_gate FAKE_IR=200
expect 0 "and its verdict names the skipped package" "" \
  test "$(tail -n 1 out)" == "bench-gate: REGRESSION against HEAD (skipped, no input changed: pl-b)"
affected $'skip\tpl-b\tno input changed; its inputs: crates/pl-b' $'skip\tpl-a\tno input changed; its inputs: crates/pl-a'
expect 0 "every package skipped: nothing is built" "" select_gate
cp out select.out
expect 1 "nothing is built" "" test -s calls.log
expect 0 "and the verdict names them all, sorted" "" \
  test "$(tail -n 1 select.out)" == "bench-gate: no regression against HEAD (skipped, no input changed: pl-a, pl-b)"

# Where the gate selects: locally and in a CI pull_request run. Every other CI run, BENCH_GATE_FULL=1 and a restricted
# run benchmark every package without asking bench-affected.
affected $'run\tpl-a\tchanged' $'skip\tpl-b\tno input changed'
expect 0 "CI pull_request: selects" "bench-gate: pl-b skipped: no input changed" \
  select_gate GITHUB_ACTIONS=true GITHUB_JOB=bench-gate GITHUB_EVENT_NAME=pull_request
expect 0 "the skipped package is built at neither revision" "" cmp calls.log only-a-selected.calls
for event in push workflow_dispatch schedule merge_group ""; do
  expect 0 "CI ${event:-run with no event name}: every package is benchmarked" \
    "bench-gate: every package is benchmarked (a CI ${event:-run with no event name}${event:+ run}, not a pull request)" \
    select_gate GITHUB_ACTIONS=true GITHUB_JOB=bench-gate GITHUB_EVENT_NAME="$event"
  expect 0 "every package built at base and head (${event:-no event})" "" cmp calls.log every.calls
  expect 1 "bench-affected not asked (${event:-no event})" "" test -s xtask.calls
  lacks "nothing skipped (${event:-no event})" "skipped"
done
expect 0 "GITHUB_JOB without GITHUB_ACTIONS is CI too: push benchmarks every package" \
  "bench-gate: every package is benchmarked (a CI push run, not a pull request)" \
  select_gate GITHUB_JOB=bench-gate GITHUB_EVENT_NAME=push
expect 0 "every package built" "" cmp calls.log every.calls
expect 0 "GITHUB_ACTIONS without GITHUB_JOB is CI too" "bench-gate: every package is benchmarked (a CI push run" \
  select_gate GITHUB_ACTIONS=true GITHUB_EVENT_NAME=push
expect 0 "a local run ignores GITHUB_EVENT_NAME and selects" "bench-gate: pl-b skipped" select_gate GITHUB_EVENT_NAME=push
expect 0 "BENCH_GATE_FULL=1 locally: every package is benchmarked" \
  "bench-gate: every package is benchmarked (BENCH_GATE_FULL=1)" select_gate BENCH_GATE_FULL=1
expect 0 "every package built" "" cmp calls.log every.calls
expect 1 "bench-affected not asked" "" test -s xtask.calls
expect 0 "BENCH_GATE_FULL=1 in a CI pull_request run: every package" "bench-gate: every package is benchmarked (BENCH_GATE_FULL=1)" \
  select_gate BENCH_GATE_FULL=1 GITHUB_ACTIONS=true GITHUB_JOB=bench-gate GITHUB_EVENT_NAME=pull_request
expect 0 "every package built" "" cmp calls.log every.calls
for bad in 0 yes true 2 " 1"; do
  expect 2 "BENCH_GATE_FULL='$bad' is refused" "bench-gate: BENCH_GATE_FULL=$bad is refused: set it to 1" \
    select_gate BENCH_GATE_FULL="$bad"
  expect 1 "before anything is built" "" test -s calls.log
done
expect 0 "a restricted run does not select" "$restricted_line" select_gate BENCH_GATE_ONLY_PACKAGE=pl-b
expect 0 "the restricted package is built although bench-affected would skip it" "" cmp calls.log only-b.calls
expect 1 "bench-affected not asked" "" test -s xtask.calls
lacks "no selection line" "every package is benchmarked"

# An answer the gate cannot trust stops it before anything is built.
expect 1 "bench-affected failing stops the gate" \
  "bench-gate: cannot tell which packages' inputs changed since HEAD (cargo xtask bench-affected); BENCH_GATE_FULL=1 benchmarks every package" \
  select_gate FAKE_AFFECTED_EXIT=2
expect 1 "before anything is built" "" test -s calls.log
untrusted() { # <description> <text of the finding> <line>...: that answer stops the gate, before anything is built
  local what=$1 text=$2
  shift 2
  affected "$@"
  expect 1 "$what" "$text" select_gate
  expect 1 "before anything is built ($what)" "" test -s calls.log
  lacks "and no decision is printed ($what)" "runs:"
}
untrusted "a decision other than run or skip" "printed a line that is not run|skip, a package and a reason: maybe" \
  $'maybe\tpl-a\tx' $'run\tpl-b\tx'
untrusted "a line without a reason" "printed a line that is not run|skip" $'run\tpl-a' $'run\tpl-b\tx'
untrusted "an empty reason" "printed a line that is not run|skip" $'run\tpl-a\t' $'run\tpl-b\tx'
untrusted "an extra field" "printed a line that is not run|skip" $'run\tpl-a\tx\ty' $'run\tpl-b\tx'
untrusted "an unknown package" "names pl-z, which is not a gungraun package of the working tree" \
  $'run\tpl-a\tx' $'run\tpl-b\tx' $'skip\tpl-z\tx'
untrusted "a package with no gungraun bench" "names pl-c, which is not a gungraun package" \
  $'run\tpl-a\tx' $'run\tpl-b\tx' $'skip\tpl-c\tx'
untrusted "a package named twice" "names pl-a twice" $'run\tpl-a\tx' $'skip\tpl-a\tx' $'run\tpl-b\tx'
untrusted "a package left out" "says nothing about pl-b" $'skip\tpl-a\tx'
: >affected.tsv
expect 1 "no answer at all" "says nothing about pl-a" select_gate
expect 1 "before anything is built" "" test -s calls.log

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

# --- the self-test's clone drops bench-noise.toml (scripts/guardrail-selftest.sh) -----------------------------------
# The block that drops it is cut from the script by its content and run, as written, on a throwaway repository: with
# the file, one commit that deletes only it; without the file, no commit. Nothing else in CI runs it before the
# self-test does, and today the self-test would pass without it (the one entry is pl-device's).
drop_block=$(sed -n '/^# The self-test proves bench-gate at its global limits/,/^fi$/p' "$selftest_script")
expect 0 "the self-test's bench-noise.toml block is found, and removes the file with git rm" "" \
  grep -qx '  git rm --quiet -- bench-noise.toml' <<<"$drop_block"
git init -q -b main droprepo
drop_git() { GIT_CONFIG_GLOBAL="$dir/e2e.gitconfig" git -C droprepo "$@"; }
drop_git config user.name t && drop_git config user.email 0+t@users.noreply.github.com
drop_git config commit.gpgsign false
printf '[[noise]]\n' >droprepo/bench-noise.toml && printf 'kept\n' >droprepo/other.txt
drop_git add -A && drop_git commit -q -m fixture
run_drop() { (cd droprepo && GIT_CONFIG_GLOBAL="$dir/e2e.gitconfig" bash -e -c "$drop_block"); }
expect 0 "the block runs on a clone that has bench-noise.toml" "" run_drop
expect 0 "the file is no longer tracked" "" test -z "$(git -C droprepo ls-files bench-noise.toml)"
expect 1 "nor in the working tree" "" test -e droprepo/bench-noise.toml
expect 0 "it is one commit with the block's subject" "" \
  test "$(git -C droprepo log -1 --format=%s)" = 'test: the self-test clone has no bench-noise.toml allowances'
expect 0 "that deletes that file and nothing else" "" \
  test "$(git -C droprepo show --name-status --format= HEAD)" = $'D\tbench-noise.toml'
expect 0 "and the tree is clean after it" "" test -z "$(git -C droprepo status --porcelain)"
drop_head=$(git -C droprepo rev-parse HEAD)
expect 0 "the block runs on a clone without the file" "" run_drop
expect 0 "and commits nothing" "" test "$(git -C droprepo rev-parse HEAD)" = "$drop_head"

if ((failures > 0)); then
  echo "$failures bench-gate test(s) failed"
  exit 1
fi
echo "all bench-gate tests passed"
