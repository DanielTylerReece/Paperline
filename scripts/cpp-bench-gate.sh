#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# C++ and QML benchmark instruction counts from a RelWithDebInfo build under Callgrind, compared with the committed
# baseline (M0 Task 8 finding: Debug numbers are not baselines; Task E17, fix round 1).
#   scripts/cpp-bench-gate.sh [<test>...]            compare: exit 1 when a slot rises by more than 2 % AND more than
#                                                    16 instructions (the index bench-gate rule, Task A3c), or a
#                                                    baseline slot is gone
#   scripts/cpp-bench-gate.sh --update [<test>...]   rewrite bench-baselines/cpp-callgrind.tsv from this build
# With <test> names (gated executables), only those run, and only their baseline rows are compared or rewritten; the
# other rows stay. Runs for different executables may share one build directory at the same time: the build and the
# baseline rewrite each hold a lock in the build directory.
# The build directory is $PL_BUILD_REL, else ~/.cache/paperline/build-rel. It is built first, and configured first only
# when it is not yet a RelWithDebInfo tree of this checkout (a configure regenerates the cxx-qt headers, and the build
# then recompiles and relinks every target; `cmake --build` reconfigures by itself when a CMake file changed). The
# build's output goes to <build>/cpp-bench-gate-build.log. Runs that share a build directory must measure one tree.
#
# Which executables (controller ruling, E17 fix round 1, option A): every tests/tst_*_bench executable of the build,
# and tst_qml, is on the gated list or the excluded list below, each exclusion with its reason. One on neither list, a
# listed one that was not built, or a stale slot exclusion fails the gate (exit 2), so a new bench file is never left
# out silently. Single slots can be excluded by QTest function name (C++: the slot; QML: <TestCase name>::<function>).
# Every slot exclusion is checked against its executable's functions before anything runs, whichever executables
# run (an excluded executable's too), and every baseline row must belong to a gated executable (Task G74).
#
# How: each executable runs under `valgrind --tool=callgrind` directly, in QTest's Callgrind child mode
# (-callgrindchild), as QTest's own -callgrind would re-run it. QuickTest never re-runs itself under Valgrind
# (quick_test_main does not call QTest::qRun), so `tst_qml -callgrind` aborts ("Failed to extract result"); child mode
# works for both halves. A C++ executable runs whole or, with excluded slots, with the remaining slots named (from
# -functions); tst_qml runs its benchmark_* functions as `<TestCase name>::<function>` (`cargo xtask
# qml-benchmarks`; QuickTest has no -functions list). The environment is the one ctest gives the test (its ENVIRONMENT
# in the build's tests/CTestTestfile.cmake: PAPERLINE_TEST_ENV of tests/CMakeLists.txt) plus QT_HASH_SEED=0, so Qt's
# hashing is the same in every run, and QV4_GC_TIMELIMIT=0, so the QML engine collects its garbage in one go when its
# allocations call for it, not in steps bounded by wall time (Qt's incremental collector), which under Valgrind moved
# a collection from one slot to another between runs (EditorParts::benchmark_EditorHeader_create measured 13,601,438
# then 15,335,684 instructions). The counts come from QTest's CSV log (the plain log rounds counts from 1,000 up to
# four significant digits).
# They are the main thread's own instructions: with --separate-threads=yes, QTest's zero and dump requests act on the
# calling thread only, and QTest reads that thread's dump. Counting every thread, as QTest's own -callgrind does, made
# no two runs agree, because the core's background threads (TestCore starts tokio, settings, tracing and render
# threads in every executable) run inside the measured windows at random: E17 fix round 1, two runs of each,
# tst_bridgeinstances_bench's syncStatus getter 21,357 then 5,637 instructions (66 of them the main thread's),
# tst_thumbprovider_bench's bucket 71 then 226, tst_singleinstance_bench +29 %, tst_portaltheme_bench +20 %. Work a
# slot hands to another thread is therefore not counted.
# One baseline line per measurement: test, slot (QTest's name, with its data tag), instruction reads per iteration. A
# slot removed on purpose, and an executable renamed, removed or excluded, leaves the baseline in the same commit.
# Both modes print the largest relative change, either way, from the baseline rows of the executables that ran (so two
# runs show how far they agree).
# Exit 0 ok or written, 1 regressions or missing slots, 2 cannot run: no valgrind, a failed configure or build, an
# executable on neither list, a stale slot exclusion, a baseline row of an executable that is not gated, a run that
# failed under Callgrind.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
build=${PL_BUILD_REL:-$HOME/.cache/paperline/build-rel}
baseline="$root/bench-baselines/cpp-callgrind.tsv"

# Gated: their slots are measured and compared with the baseline.
gated=(
  tst_bridgeinstances_bench
  tst_inkmaterial_bench
  tst_portaltheme_bench
  tst_singleinstance_bench
  tst_textlayout_bench
  tst_thumbprovider_bench
  tst_tilecache_bench
)
# Excluded executables: <test> -> reason. G69 quiets the live sessions and brings the first three back.
declare -A excluded=(
  [tst_canvasinput_bench]="hosts a live seam session (seam_session on the seam PDF and the dense-text PDF) whose render threads work during its slots (counting every thread, CanvasInput's constructor measured 6.3 million instructions), and its 3 s real-time wait for the PDF fails under Valgrind (seam_session: no PDF info within 3 s)"
  [tst_perfmarks_bench]="F2a: perf marks, baseline after F7c wires the gate"
  [tst_scenariofile_bench]="F2c: scenario file parsing, baseline after F7c wires the gate"
  [tst_pagecanvas_bench]="hosts two live seam sessions (initTestCase opens the seam notebook and PDF) whose render threads work during its slots (counting every thread, bench_session, a getter, measured 218,395 instructions where bench_page measured 686)"
  [tst_windows_bench]="hosts live document sessions (initTestCase opens two editor windows, bench_close_all one more per iteration) whose threads work during its slots: other threads ran 45,087 of the 45,357 instructions counted for bench_fit_to_screens_of_a_window_whose_monitor_went_away, a static function, and 14,597 of 15,113 for bench_constructor (E17 fix round 1)"
  [tst_qml]="its benchmarks run and are counted (Callgrind child mode; the function selection and the slot exclusions below stay ready), but the counts do not repeat: components that bind core state or load thumbnails take in the core threads' deliveries at random, so in five of eight runs with the final settings one function jumped by 3.7 to 72 %, nearly always another one (E17 fix round 1: SettingsModel::benchmark_set_theme -5.9 %, LibraryParts::benchmark_DocCard_create +72 %, SettingsCards::benchmark_AccountCard_create +3.7 %, SettingsCards::benchmark_TabletCard_create -12 %, LibraryParts::benchmark_FilterRow_create +4.4 %); gating QML is the controller's and the maintainer's call"
)
# Excluded slots: "<test> <function>" -> reason; they apply while their executable is gated. Besides the live sessions:
# slots whose main-thread count moved by 0.9 % or more, and by more than 16 instructions (the gate's own floor), between
# runs (E17 fix round 1: seven runs of the C++ ones, two to six of the QML ones), about half the 2 % rule. Every C++
# slot kept moved by 0.76 % at most, or by 14 instructions at most.
declare -A excluded_slots=(
  ["tst_tilecache_bench bench_insert"]="1,477 to 1,491 instructions in six of seven runs, 1,547 in the other (4.7 %)"
  ["tst_tilecache_bench bench_idsFor"]="9,057 to 9,106 instructions in six of seven runs, 8,921 in the other (2.1 %)"
  ["tst_singleinstance_bench listen"]="14,313 to 14,383 instructions in six of seven runs, 14,198 in the other (1.3 %)"
  ["tst_bridgeinstances_bench construct_and_destroy"]="builds and tears down the bridge objects against the core's running threads: 339,898 to 351,789 instructions in four runs (3.5 %)"
  ["tst_inkmaterial_bench bench_InkMaterial_createShader"]="2,045 or 2,233 instructions in four runs (9.2 %)"
  ["tst_inkmaterial_bench bench_HighlightMaterial_createShader"]="2,036 to 2,108 instructions in four runs (3.5 %)"
  ["tst_inkmaterial_bench bench_InkStrokeNode_prepare_and_render_in_a_frame"]="a frame on the RHI: 23,053 to 23,511 instructions in four runs (2.0 %)"
  ["tst_inkmaterial_bench bench_InkLayerNode_prepare_and_render_in_a_frame"]="a frame on the RHI: 32,568 to 32,892 instructions in four runs (1.0 %)"
  ["tst_qml DocumentSession::benchmark_go_to_page"]="opens a live document session in an editor window and waits in real time (up to 20 s) for it to be ready, as tst_canvasinput_bench does"
  ["tst_qml EditorWindowBenchmarks::benchmark_EditorWindow_toggle_focus"]="drives an editor window whose live document session its initTestCase opened, as tst_windows_bench does"
  ["tst_qml LibraryScreenBenchmarks::benchmark_LibraryScreen_create"]="the main thread handles the library rows and thumbnails the core's threads deliver while the screen is built: 72,409,519 then 75,427,560 instructions (4.2 %; counting every thread, 476,596,412)"
  ["tst_qml EditorParts::benchmark_PageOverview_create"]="12,925,917 then 13,054,792 instructions (1.0 %), where every other QML benchmark moved by 0.47 % at most"
  ["tst_qml SettingsModel::benchmark_set_theme"]="hands the write to the core's settings thread: the main thread's share was 15,309 to 16,291 instructions in three runs (6.4 %)"
  ["tst_qml LibraryParts::benchmark_DocCard_create"]="loads its thumbnail through the image provider, which the core's threads answer: 3,646,029 to 3,653,975 instructions in five of six runs, 6,274,898 in the other (72 %)"
  ["tst_qml SettingsCards::benchmark_AccountCard_create"]="binds the sync and pairing state the core's threads keep: 25,750,613 to 25,769,534 instructions in five of six runs, 26,700,177 in the other (3.7 %)"
)

usage() {
  echo "usage: scripts/cpp-bench-gate.sh [--update] [<test>...]" >&2
  exit 2
}
update=0
if [[ "${1:-}" == "--update" ]]; then
  update=1
  shift
fi
for arg in "$@"; do
  [[ "$arg" == tst_* ]] || usage
done
for tool in valgrind flock; do
  command -v "$tool" >/dev/null 2>&1 || { echo "cpp-bench-gate: $tool missing" >&2; exit 2; }
done

mkdir -p "$build"
build=$(cd "$build" && pwd)
lock="$build/cpp-bench-gate.lock"
build_log="$build/cpp-bench-gate-build.log"
rc=0
(
  flock 9 \
    && {
      cache="$build/CMakeCache.txt"
      if [[ -f "$cache" ]] && grep -qxF "CMAKE_BUILD_TYPE:STRING=RelWithDebInfo" "$cache" \
        && grep -qxF "CMAKE_HOME_DIRECTORY:INTERNAL=$root" "$cache"; then
        echo "cpp-bench-gate: $build is a RelWithDebInfo tree of $root: not configured again"
      else
        cmake -S "$root" -B "$build" -G Ninja -DCMAKE_BUILD_TYPE=RelWithDebInfo -DCMAKE_EXPORT_COMPILE_COMMANDS=ON
      fi \
        && cmake --build "$build"
    } >"$build_log" 2>&1
) 9>"$lock" || rc=$?
if ((rc != 0)); then
  echo "cpp-bench-gate: the RelWithDebInfo configure or build in $build failed (exit $rc); the end of $build_log:" >&2
  tail -n 40 "$build_log" >&2
  exit 2
fi

is_gated() { # <test>
  local name
  for name in "${gated[@]}"; do
    [[ "$name" == "$1" ]] && return 0
  done
  return 1
}
# Every bench executable of the build, and tst_qml, on exactly one list; every listed one built.
declare -A path=()
while IFS= read -r exe; do
  path[$(basename "$exe")]=$exe
done < <(find "$build/tests" -maxdepth 2 -type f -executable -name 'tst_*_bench' | LC_ALL=C sort)
if [[ -x "$build/tests/tst_qml" ]]; then
  path[tst_qml]="$build/tests/tst_qml"
fi
bad=0
for name in "${!path[@]}"; do
  if is_gated "$name" && [[ -n "${excluded[$name]+set}" ]]; then
    echo "cpp-bench-gate: $name is on both lists of scripts/cpp-bench-gate.sh" >&2
    bad=1
  elif ! is_gated "$name" && [[ -z "${excluded[$name]+set}" ]]; then
    echo "cpp-bench-gate: $name is neither gated nor excluded: add it to one list of scripts/cpp-bench-gate.sh" >&2
    bad=1
  fi
done
for name in "${gated[@]}" "${!excluded[@]}"; do
  [[ -n "${path[$name]+set}" ]] || { echo "cpp-bench-gate: $name is listed but $build/tests has no such executable" >&2; bad=1; }
done
for key in "${!excluded_slots[@]}"; do
  owner=${key%% *}
  is_gated "$owner" || [[ -n "${excluded[$owner]+set}" ]] \
    || { echo "cpp-bench-gate: the slot exclusion '$key' names no listed executable" >&2; bad=1; }
done
for name in "$@"; do
  is_gated "$name" || { echo "cpp-bench-gate: $name is not a gated executable" >&2; bad=1; }
done

# The ENVIRONMENT ctest gives <test>, one entry per line, from the build's tests/CTestTestfile.cmake.
test_env() { # <test>
  local file="$build/tests/CTestTestfile.cmake" lines
  lines=$(grep -F "set_tests_properties(\"$1\" PROPERTIES " "$file") || {
    echo "cpp-bench-gate: $file sets no properties for $1" >&2
    return 1
  }
  if [[ "$lines" == *ENVIRONMENT_MODIFICATION* ]] || ! [[ "$lines" =~ \ ENVIRONMENT\ \"([^\"\\]*)\" ]]; then
    echo "cpp-bench-gate: cannot read the ENVIRONMENT of $1 in $file" >&2
    return 1
  fi
  tr ';' '\n' <<<"${BASH_REMATCH[1]}"
}
# Every function <test> can run, one per line: tst_qml's benchmark_* functions as `<TestCase name>::<function>`
# (`cargo xtask qml-benchmarks` reads them from tests/qml; QuickTest has no -functions list), a C++ executable's
# slots (its -functions list, in the environment ctest gives it). An empty list is an error.
list_functions() { # <test>
  local name=$1 all env_lines
  local -a entries
  if [[ "$name" == tst_qml ]]; then
    all=$(cd "$root" && cargo xtask qml-benchmarks) || return 1
    [[ -n "$all" ]] || { echo "cpp-bench-gate: no benchmark_* function in tests/qml" >&2; return 1; }
  else
    env_lines=$(test_env "$name") || return 1
    mapfile -t entries <<<"$env_lines"
    all=$(env "${entries[@]}" "${path[$name]}" -functions 2>/dev/null | sed -n 's/()$//p') \
      || { echo "cpp-bench-gate: $name -functions failed" >&2; return 1; }
    [[ -n "$all" ]] || { echo "cpp-bench-gate: $name -functions listed no function" >&2; return 1; }
  fi
  printf '%s\n' "$all"
}
# Every slot exclusion names a function of its executable, whichever executables this run measures (E17 re-review
# N1): an excluded executable's exclusions (tst_qml's) and those of a gated one that a split run leaves out are
# checked here too, before anything runs. Each listed, built executable with an exclusion is read once.
declare -A functions=() unreadable=()
for key in "${!excluded_slots[@]}"; do
  owner=${key%% *}
  # Not built, or on neither list: reported above.
  if [[ -z "${path[$owner]+set}" ]] || { ! is_gated "$owner" && [[ -z "${excluded[$owner]+set}" ]]; }; then
    continue
  fi
  if [[ -z "${functions[$owner]+set}" && -z "${unreadable[$owner]+set}" ]]; then
    if listed=$(list_functions "$owner"); then
      functions[$owner]=$listed
    else
      echo "cpp-bench-gate: cannot list the functions of $owner to check its slot exclusions" >&2
      unreadable[$owner]=1
      bad=1
    fi
  fi
  [[ -n "${functions[$owner]+set}" ]] || continue
  grep -qxF -- "${key#* }" <<<"${functions[$owner]}" \
    || { echo "cpp-bench-gate: the slot exclusion '$key' names no function of $owner" >&2; bad=1; }
done
# Every baseline row belongs to a gated executable (E17 re-review N2), in both modes and in a split run: the rows of an
# executable that is renamed, removed or excluded would stay in the file uncompared, and would be compared with old
# numbers if it were gated again. They are deleted in the change that renames, removes or excludes it. The rows of a
# gated executable that a split run leaves out stay as they are.
if [[ -f "$baseline" ]]; then
  while IFS=$'\t' read -r name count; do
    echo "cpp-bench-gate: bench-baselines/cpp-callgrind.tsv has $count of '$name', which is not gated: delete" \
      "them in the change that renames, removes or excludes it" >&2
    bad=1
  done < <(awk -F'\t' -v gated="${gated[*]}" '
    BEGIN { n = split(gated, g, " "); for (i = 1; i <= n; i++) ok[g[i]] = 1 }
    !/^#/ && NF > 0 && !($1 in ok) { rows[$1]++ }
    END { for (t in rows) printf "%s\t%d %s\n", t, rows[t], rows[t] == 1 ? "row" : "rows" }' "$baseline" | LC_ALL=C sort)
fi
((bad == 0)) || exit 2
if (($# > 0)); then
  run=("$@")
else
  run=("${gated[@]}")
fi

out=$(mktemp)
log=$(mktemp)
csv=$(mktemp)
selected=$(mktemp)
# Callgrind's child mode leaves its callgrind.out.<pid>[.<n>] dumps in the current directory: a directory of their
# own, never the checkout, emptied after each run.
work=$(mktemp -d)
trap 'rm -rf "$out" "$log" "$csv" "$selected" "$work"' EXIT
# A stopped run (timeout signals the whole process group) still removes them.
trap 'exit 143' TERM
trap 'exit 130' INT
cd "$work"

# The functions to name on the command line of <test>, one per line: tst_qml's benchmark_* functions, a C++
# executable's slots when it has an excluded slot (else none: it runs whole), without the excluded ones. The checks
# above read the list of every executable with an exclusion.
functions_of() { # <test>
  local name=$1 function
  if [[ -z "${functions[$name]+set}" ]]; then
    [[ "$name" == tst_qml ]] || return 0
    functions[$name]=$(list_functions "$name") || return 1
  fi
  while IFS= read -r function; do
    [[ -n "${excluded_slots["$name $function"]+set}" ]] || printf '%s\n' "$function"
  done <<<"${functions[$name]}"
}
# Each run writes QTest's plain log (for a failure) and its CSV log, whose benchmark rows are
# `"<function>","<tag>","InstructionReads",<value>,<total>,<variance>,<iterations>`. Prints
# `<test>\t<function>[ "<tag>"]\t<value>`: a C++ function is the slot's name (the executable names the class), a QML
# one `<TestCase name>::<function>`.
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

status=0
for name in "${run[@]}"; do
  exe=${path[$name]}
  test_env "$name" >"$selected" || exit 2
  mapfile -t env_entries <"$selected"
  functions_of "$name" >"$selected" || exit 2
  mapfile -t args <"$selected"
  if [[ "$name" == tst_qml ]]; then
    ((${#args[@]} > 0)) || { echo "cpp-bench-gate: every benchmark of tst_qml is excluded" >&2; exit 2; }
    args=(-input "$root/tests/qml" "${args[@]}")
  fi
  : >"$csv"
  rc=0
  env "${env_entries[@]}" QT_HASH_SEED=0 QV4_GC_TIMELIMIT=0 valgrind --tool=callgrind --separate-threads=yes --instr-atstart=yes --quiet \
    "$exe" -callgrindchild -o "$csv",csv -o -,txt "${args[@]}" >"$log" 2>&1 || rc=$?
  find "$work" -maxdepth 1 -name 'callgrind.out.*' -delete
  if ((rc != 0)); then
    echo "cpp-bench-gate: $name failed under Callgrind (exit $rc):" >&2
    tail -n 20 "$log" >&2
    status=2
    continue
  fi
  results "$name" "$csv" >>"$out"
done
((status == 0)) || exit "$status"
LC_ALL=C sort -o "$out" "$out"

# The largest relative change, either way, from the baseline rows of the tests that ran to this run's rows:
# `<+|-><x.xx> % (<test> <slot>)`, or `none` when no slot is in both. Printed by both modes, so two runs can be
# compared.
largest_change() { # <baseline> <rows>
  awk -F'\t' -v ran="${run[*]}" '
    BEGIN { n = split(ran, r, " "); for (i = 1; i <= n; i++) measured[r[i]] = 1 }
    NR == FNR { if ($0 !~ /^#/ && ($1 in measured)) base[$1 "\t" $2] = $3; next }
    ($1 "\t" $2) in base {
      b = base[$1 "\t" $2]; d = b > 0 ? ($3 - b) / b : ($3 > 0 ? 1 : 0)
      if (!found || (d < 0 ? -d : d) > (best < 0 ? -best : best)) { best = d; at = $1 " " $2; found = 1 }
    }
    END { if (found) printf "%+.2f %% (%s)\n", best * 100, at; else print "none" }' "$1" "$2"
}

if ((update)); then
  mkdir -p "$(dirname "$baseline")"
  (
    flock 9
    if [[ -f "$baseline" ]]; then
      largest_change "$baseline" "$out" >"$selected"
    else
      echo none >"$selected"
    fi
    new=$(mktemp "$baseline.XXXXXX")
    {
      echo "# SPDX-License-Identifier: AGPL-3.0-or-later"
      echo "# test	slot	instructions (RelWithDebInfo, Callgrind; scripts/cpp-bench-gate.sh --update)"
      {
        if [[ -f "$baseline" ]]; then
          awk -F'\t' -v ran="${run[*]}" '
            BEGIN { n = split(ran, r, " "); for (i = 1; i <= n; i++) skip[r[i]] = 1 }
            !/^#/ && !($1 in skip)' "$baseline"
        fi
        cat "$out"
      } | LC_ALL=C sort
    } >"$new"
    chmod 644 "$new"
    mv "$new" "$baseline"
  ) 9>"$lock"
  change=$(<"$selected")
  echo "cpp-bench-gate: wrote $(wc -l <"$out") baselines (${run[*]}); the file holds $(grep -vc '^#' "$baseline");" \
    "the largest change from the rows they replace: $change"
  exit 0
fi
[[ -f "$baseline" ]] || { echo "cpp-bench-gate: no baseline; run with --update" >&2; exit 2; }
change=$(largest_change "$baseline" "$out")
awk -F'\t' -v ran="${run[*]}" -v change="$change" '
  BEGIN { n = split(ran, r, " "); for (i = 1; i <= n; i++) measured[r[i]] = 1 }
  NR == FNR { if ($0 !~ /^#/ && ($1 in measured)) base[$1 "\t" $2] = $3; next }
  { key = $1 "\t" $2; now[key] = $3; slots++
    if (key in base && $3 > base[key] * 1.02 && $3 - base[key] > 16) {
      printf "REGRESSION %s %s: %d -> %d\n", $1, $2, base[key], $3; bad = 1
    } else if (!(key in base)) {
      printf "NEW %s %s: %d (not in the baseline; run --update to record it)\n", $1, $2, $3
    } }
  END {
    for (k in base) if (!(k in now)) { printf "MISSING %s\n", k; bad = 1 }
    if (bad) exit 1
    printf "cpp-bench-gate ok: %d slots; the largest change: %s\n", slots, change
  }' "$baseline" "$out"
