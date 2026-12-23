#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# C++ and QML benchmark instruction counts from a RelWithDebInfo build under Callgrind, compared with the committed
# baseline (M0 Task 8 finding: Debug numbers are not baselines; Task E17).
#   scripts/cpp-bench-gate.sh            compare: exit 1 when a slot rises by more than 2 % AND more than 16
#                                        instructions (the index bench-gate rule, Task A3c), or a baseline slot is gone
#   scripts/cpp-bench-gate.sh --update   rewrite bench-baselines/cpp-callgrind.tsv from this build
# The build directory is $PL_BUILD_REL, else ~/.cache/paperline/build-rel. Every tests/tst_*_bench executable runs
# whole under Callgrind (QTest's -callgrind), and tst_qml runs only its benchmark_* functions (selected by name, see
# qml_benchmarks), with the environment ctest gives the tests (tests/CMakeLists.txt, PAPERLINE_TEST_ENV) and
# QT_HASH_SEED=0 so Qt's hashing is the same in every run. One line per measurement: test, slot (QTest's name, with
# its data tag), instruction reads per iteration. A slot removed on purpose leaves the baseline in the same commit.
# Exit 0 ok or written, 1 regressions or missing slots, 2 cannot run.
# Known limits (Task E17, build host, 2026-12-22; no baseline is committed yet): Callgrind counts every thread, so a
# slot measured while a seam session's render threads work picks up their instructions (CanvasInput's constructor
# measured 6.3 million); a slot that waits in real time can fail under Valgrind (seam_session's 3 s wait for a PDF in
# tst_canvasinput_bench); and every bench executable whole under Callgrind took more than 90 minutes on two loaded
# cores (tst_textlayout_bench alone more than 35), before tst_qml started.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
build=${PL_BUILD_REL:-$HOME/.cache/paperline/build-rel}
baseline="$root/bench-baselines/cpp-callgrind.tsv"
case "${1:-}" in
  "" | --update) ;;
  *) echo "usage: scripts/cpp-bench-gate.sh [--update]" >&2; exit 2 ;;
esac
command -v valgrind >/dev/null 2>&1 || { echo "cpp-bench-gate: valgrind missing" >&2; exit 2; }
cmake -S "$root" -B "$build" -G Ninja -DCMAKE_BUILD_TYPE=RelWithDebInfo -DCMAKE_EXPORT_COMPILE_COMMANDS=ON >/dev/null
cmake --build "$build" >/dev/null
build=$(cd "$build" && pwd)
out=$(mktemp)
log=$(mktemp)
csv=$(mktemp)
# QTest's Callgrind child writes its callgrind.out.<pid>.<n> dumps to the current directory and the parent deletes
# them; a run that is stopped leaves them. They go to a directory of their own, never into the checkout.
work=$(mktemp -d)
trap 'rm -rf "$out" "$log" "$csv" "$work"' EXIT
cd "$work"
test_env=(QT_QPA_PLATFORM=offscreen QT_QPA_PLATFORMTHEME= "NO_PROXY=*,0.0.0.0/0,::/0" "no_proxy=*,0.0.0.0/0,::/0"
  QT_HASH_SEED=0)
# Each run writes QTest's plain log (for a failure) and its CSV log, whose benchmark rows are
# `"<function>","<tag>","InstructionReads",<value>,<total>,<variance>,<iterations>` with the exact count (the plain
# log rounds counts from 1,000 up to four significant digits). Prints `<test>\t<function>[ "<tag>"]\t<value>`: a C++
# function is the slot's name (the executable names the class), a QML one `<TestCase name>::<function>`.
results() { # <test> <csv file>
  awk -v t="$1" '
    match($0, /","InstructionReads",/) {
      head = substr($0, 2, RSTART - 2)
      split(substr($0, RSTART + RLENGTH), n, ",")
      i = index(head, "\",\"")
      slot = substr(head, 1, i - 1); tag = substr(head, i + 3)
      if (tag != "") slot = slot " \"" tag "\""
      gsub(/\t/, " ", slot)
      printf "%s\t%s\t%.0f\n", t, slot, n[1]
    }' "$2"
}
# `<TestCase name>::<function>` for every benchmark_* function of tests/qml/tst_*.qml, which is how QuickTest selects a
# function (it has no -functions list). The files are qmlformat-formatted (scripts/check-qmlformat.sh), so a TestCase
# opens with `TestCase {` on its line, and its `name:` and its functions sit one brace level inside it; comments and
# string literals are left out when braces are counted. Fails on a benchmark in a TestCase without a name (QuickTest
# cannot select it) and on a `<name>::<function>` found twice (its baseline would be ambiguous).
qml_benchmarks() {
  awk '
    function strip(s) {
      gsub(/"([^"\\]|\\.)*"/, "\"\"", s); gsub(/\047([^\047\\]|\\.)*\047/, "\047\047", s); sub(/\/\/.*$/, "", s)
      return s
    }
    FNR == 1 { depth = 0; n = 0 }
    {
      line = strip($0)
      if (line ~ /(^|[^A-Za-z0-9_.])TestCase[[:space:]]*\{/) { n++; body[n] = depth + 1; name[n] = ""; count[n] = 0 }
      if (n > 0 && depth == body[n]) {
        if (match($0, /^[[:space:]]*name:[[:space:]]*"[^"]*"/)) {
          value = substr($0, RSTART, RLENGTH); sub(/^[^"]*"/, "", value); sub(/"$/, "", value); name[n] = value
        }
        if (match(line, /function[[:space:]]+benchmark_[A-Za-z0-9_]*[[:space:]]*\(/)) {
          f = substr(line, RSTART, RLENGTH); sub(/^function[[:space:]]+/, "", f); sub(/[[:space:]]*\($/, "", f)
          fn[n, ++count[n]] = f; where[n, count[n]] = FILENAME ":" FNR
        }
      }
      depth += gsub(/\{/, "{", line) - gsub(/\}/, "}", line)
      while (n > 0 && depth < body[n]) {
        for (i = 1; i <= count[n]; i++) {
          if (name[n] == "") { print "cpp-bench-gate: " where[n, i] ": " fn[n, i] " is in a TestCase without a name" > "/dev/stderr"; bad = 1 }
          else if ((key = name[n] "::" fn[n, i]) in seen) { print "cpp-bench-gate: " where[n, i] ": " key " is also in " seen[key] > "/dev/stderr"; bad = 1 }
          else { seen[key] = where[n, i]; print key }
        }
        n--
      }
    }
    END { exit bad }' "$root"/tests/qml/tst_*.qml
}
mapfile -t benches < <(find "$build/tests" -maxdepth 2 -type f -executable -name 'tst_*_bench' | LC_ALL=C sort)
((${#benches[@]} > 0)) || { echo "cpp-bench-gate: no bench executables under $build/tests" >&2; exit 2; }
status=0
for exe in "${benches[@]}"; do
  name=$(basename "$exe")
  rc=0
  env "${test_env[@]}" "$exe" -callgrind -o "$csv",csv -o -,txt >"$log" 2>&1 || rc=$?
  if ((rc != 0)); then
    echo "cpp-bench-gate: $name failed under Callgrind (exit $rc):" >&2
    tail -n 20 "$log" >&2
    status=2
  fi
  results "$name" "$csv" >>"$out"
done
qml="$build/tests/tst_qml"
[[ -x "$qml" ]] || { echo "cpp-bench-gate: $qml not built" >&2; exit 2; }
functions=$(qml_benchmarks) || exit 2
mapfile -t functions <<<"$functions"
[[ -n "${functions[0]}" ]] || { echo "cpp-bench-gate: no benchmark_* function in tests/qml" >&2; exit 2; }
rc=0
env "${test_env[@]}" "$qml" -callgrind -o "$csv",csv -o -,txt -input "$root/tests/qml" "${functions[@]}" >"$log" 2>&1 \
  || rc=$?
if ((rc != 0)); then
  echo "cpp-bench-gate: tst_qml failed under Callgrind (exit $rc):" >&2
  tail -n 20 "$log" >&2
  status=2
fi
results tst_qml "$csv" >>"$out"
((status == 0)) || exit "$status"
LC_ALL=C sort -o "$out" "$out"
if [[ "${1:-}" == "--update" ]]; then
  mkdir -p "$(dirname "$baseline")"
  {
    echo "# SPDX-License-Identifier: AGPL-3.0-or-later"
    echo "# test	slot	instructions (RelWithDebInfo, Callgrind; scripts/cpp-bench-gate.sh --update)"
    cat "$out"
  } >"$baseline"
  echo "cpp-bench-gate: wrote $(wc -l <"$out") baselines"
  exit 0
fi
[[ -f "$baseline" ]] || { echo "cpp-bench-gate: no baseline; run with --update" >&2; exit 2; }
awk -F'\t' 'NR == FNR { if ($0 !~ /^#/) base[$1 "\t" $2] = $3; next }
  { key = $1 "\t" $2; now[key] = $3
    if (key in base && $3 > base[key] * 1.02 && $3 - base[key] > 16) {
      printf "REGRESSION %s %s: %d -> %d\n", $1, $2, base[key], $3; bad = 1
    } else if (!(key in base)) {
      printf "NEW %s %s: %d (not in the baseline; run --update to record it)\n", $1, $2, $3
    } }
  END { for (k in base) if (!(k in now)) { printf "MISSING %s\n", k; bad = 1 }; if (bad) exit 1; print "cpp-bench-gate ok" }' \
  "$baseline" "$out"
