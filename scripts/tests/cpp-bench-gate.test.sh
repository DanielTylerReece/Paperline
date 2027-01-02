#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Tests for scripts/cpp-bench-gate.sh's checks before anything runs (the slot exclusions against each executable's
# functions, the baseline rows against the gated list; Task G74, E17 re-review N1 and N2) and for its compare and
# update paths, on a copy of the script in a stand-in checkout. Stand-ins on PATH: cmake (builds nothing), valgrind
# (runs the program without Callgrind) and cargo (`cargo xtask qml-benchmarks` prints tst_qml's function list); in
# the stand-in build, one executable per name on the script's two lists, which lists its slots for -functions and
# writes QTest's CSV rows in Callgrind child mode. The lists and slot exclusions are read from the real script, so
# the stand-ins follow them. The real executables under Callgrind are the script's own run.
# Needs bash, GNU awk, sed, grep and flock. Run: scripts/tests/cpp-bench-gate.test.sh
set -euo pipefail
real="$(cd "$(dirname "$0")/.." && pwd)/cpp-bench-gate.sh"
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
failures=0

expect() { # <expected exit> <description> <text the output must contain, or ""> <command...>
  local want=$1 what=$2 text=$3 got=0
  shift 3
  "$@" >"$dir/out" 2>&1 || got=$?
  if [[ "$got" == "$want" ]] && { [[ -z "$text" ]] || grep -qF -- "$text" "$dir/out"; }; then
    echo "ok   $what"
  else
    echo "FAIL $what (exit $got, want $want${text:+ with \"$text\"}):"
    sed 's/^/       /' "$dir/out"
    failures=$((failures + 1))
  fi
}
check() { # <description> <command...>: passes when the command succeeds
  local what=$1
  shift
  if "$@"; then echo "ok   $what"; else echo "FAIL $what"; failures=$((failures + 1)); fi
}

# The script's lists: gated executables, excluded executables, slot exclusions ("<test> <function>").
mapfile -t gated < <(sed -n '/^gated=(/,/^)/s/^  \(tst_[A-Za-z0-9_]*\)$/\1/p' "$real")
mapfile -t excluded < <(sed -n '/^declare -A excluded=(/,/^)/s/^  \[\(tst_[A-Za-z0-9_]*\)\]=.*/\1/p' "$real")
mapfile -t slots < <(sed -n '/^declare -A excluded_slots=(/,/^)/s/^  \["\(tst_[^"]*\)"\]=.*/\1/p' "$real")
if ((${#gated[@]} < 2 || ${#excluded[@]} == 0 || ${#slots[@]} == 0)); then
  echo "FAIL cannot read the gated list, the excluded list and the slot exclusions of $real"
  exit 1
fi
# A gated C++ executable with a slot exclusion, another gated one to run alone, an excluded one, a QML exclusion.
owner="" owner_fn="" qml_fn=""
for key in "${slots[@]}"; do
  name=${key%% *}
  if [[ "$name" == tst_qml && -z "$qml_fn" ]]; then
    qml_fn=${key#* }
  elif [[ -z "$owner" && "$name" != tst_qml && " ${gated[*]} " == *" $name "* ]]; then
    owner=$name owner_fn=${key#* }
  fi
done
other=""
for name in "${gated[@]}"; do
  [[ -n "$other" || "$name" == "$owner" ]] || other=$name
done
off=""
for name in "${excluded[@]}"; do
  [[ -n "$off" || "$name" == tst_qml ]] || off=$name
done
if [[ -z "$owner" || -z "$qml_fn" || -z "$other" || -z "$off" || " ${excluded[*]} " != *" tst_qml "* ]]; then
  echo "FAIL the lists of $real lack a case these tests need (a gated C++ executable with a slot exclusion, another" \
    "gated one, an excluded C++ one, an excluded tst_qml with a slot exclusion): update the tests with the lists"
  exit 1
fi

repo=$dir/repo build=$dir/build bin=$dir/bin fake=$dir/fake
baseline=$repo/bench-baselines/cpp-callgrind.tsv
mkdir -p "$repo/scripts" "$repo/bench-baselines" "$repo/tests/qml" "$build/tests" "$bin" "$fake/functions" "$fake/counts"
cp "$real" "$repo/scripts/cpp-bench-gate.sh"

cat >"$bin/cmake" <<'EOF'
#!/usr/bin/env bash
# Stand-in cmake: configures and builds nothing.
exit 0
EOF
cat >"$bin/valgrind" <<'EOF'
#!/usr/bin/env bash
# Stand-in valgrind: drops valgrind's own options and runs the program.
while [[ "${1:-}" == --* ]]; do shift; done
exec "$@"
EOF
cat >"$bin/cargo" <<'EOF'
#!/usr/bin/env bash
# Stand-in cargo: `cargo xtask qml-benchmarks` prints tst_qml's functions.
[[ "$*" == "xtask qml-benchmarks" ]] || { echo "stand-in cargo: unexpected arguments: $*" >&2; exit 2; }
cat "$FAKE/functions/tst_qml"
EOF
cat >"$dir/exe" <<'EOF'
#!/usr/bin/env bash
# Stand-in QTest executable <name>: -functions prints $FAKE/functions/<name> as `<slot>()` lines (exit 1 when
# $FAKE/broken-<name> exists); -callgrindchild -o <file>,csv ... [<function>...] appends <name> to $FAKE/ran and
# writes one CSV row per function named (every listed one when none is), the count from $FAKE/counts/<name>
# (`<function> <count>` lines), else 1000.
name=$(basename "$0")
if [[ "${1:-}" == -functions ]]; then
  [[ ! -e "$FAKE/broken-$name" ]] || exit 1
  sed 's/$/()/' "$FAKE/functions/$name"
  exit 0
fi
[[ "${1:-}" == -callgrindchild ]] || { echo "stand-in $name: unexpected arguments: $*" >&2; exit 3; }
shift
echo "$name" >>"$FAKE/ran"
csv="" names=()
while (($# > 0)); do
  case $1 in
    -o) [[ "$2" == *,csv ]] && csv=${2%,csv}; shift 2 ;;
    -input) shift 2 ;;
    *) names+=("$1"); shift ;;
  esac
done
((${#names[@]} > 0)) || mapfile -t names <"$FAKE/functions/$name"
for f in "${names[@]}"; do
  n=1000
  if [[ -f "$FAKE/counts/$name" ]]; then
    n=$(awk -v f="$f" '$1 == f { n = $2 } END { print n == "" ? 1000 : n }' "$FAKE/counts/$name")
  fi
  printf '"%s","","InstructionReads",%s,%s,0,1\n' "$f" "$n" "$n"
done >"$csv"
EOF
chmod +x "$bin/cmake" "$bin/valgrind" "$bin/cargo" "$dir/exe"
for name in "${gated[@]}" "${excluded[@]}"; do
  cp "$dir/exe" "$build/tests/$name"
  printf 'add_test("%s" "%s")\nset_tests_properties("%s" PROPERTIES  ENVIRONMENT "QT_QPA_PLATFORM=offscreen;PL_STAND_IN=1" _BACKTRACE_TRIPLES "x")\n' \
    "$name" "$build/tests/$name" "$name"
done >"$build/tests/CTestTestfile.cmake"

# The good state: every C++ executable has the slots bench_a and bench_b plus its excluded slots, tst_qml has
# Fake::benchmark_a plus its excluded functions, and the baseline holds 1000 for bench_a and bench_b of each gated one.
reset() {
  local name key
  rm -f "$fake"/functions/* "$fake"/counts/* "$fake"/broken-* "$fake/ran"
  for name in "${gated[@]}" "${excluded[@]}"; do
    if [[ "$name" == tst_qml ]]; then echo Fake::benchmark_a; else printf 'bench_a\nbench_b\n'; fi >"$fake/functions/$name"
  done
  for key in "${slots[@]}"; do
    echo "${key#* }" >>"$fake/functions/${key%% *}"
  done
  {
    echo "# SPDX-License-Identifier: AGPL-3.0-or-later"
    echo "# test	slot	instructions (RelWithDebInfo, Callgrind; scripts/cpp-bench-gate.sh --update)"
    for name in "${gated[@]}"; do
      printf '%s\tbench_a\t1000\n%s\tbench_b\t1000\n' "$name" "$name"
    done | LC_ALL=C sort
  } >"$baseline"
}
gate() { # [<argument>...]: the copy of the script with the stand-ins
  env PATH="$bin:$PATH" FAKE="$fake" PL_BUILD_REL="$build" bash "$repo/scripts/cpp-bench-gate.sh" "$@"
}
drop_function() { # <test> <function>: the executable no longer has it
  grep -vxF -- "$2" "$fake/functions/$1" >"$fake/functions/$1.new" || true
  mv "$fake/functions/$1.new" "$fake/functions/$1"
}
ran() { # <test>...: exactly these executables ran, in this order
  local want=""
  (($# == 0)) || want=$(printf '%s\n' "$@")
  [[ "$(cat "$fake/ran" 2>/dev/null)" == "$want" ]]
}
rows() { # <count>: the baseline holds this many rows
  [[ "$(grep -vc '^#' "$baseline")" == "$1" ]]
}

all=$((${#gated[@]} * 2))
# --- the stand-in checkout itself ----------------------------------------------------------------------------------
reset
expect 0 "a full compare of the good state passes" "cpp-bench-gate ok: $all slots" gate
check "and runs every gated executable and no excluded one" ran "${gated[@]}"
reset
echo "bench_a 1100" >"$fake/counts/$other"
expect 1 "a slot 10 % over its baseline is a regression" "REGRESSION $other bench_a: 1000 -> 1100" gate

# --- N1: every slot exclusion names a function of its executable, whichever executables run -----------------------
reset
drop_function tst_qml "$qml_fn"
expect 2 "a stale slot exclusion of tst_qml fails a full compare, though tst_qml (excluded) does not run" \
  "the slot exclusion 'tst_qml $qml_fn' names no function of tst_qml" gate
check "and fails before anything runs" ran
reset
drop_function "$owner" "$owner_fn"
expect 2 "a stale slot exclusion of $owner fails a run of $other alone" \
  "the slot exclusion '$owner $owner_fn' names no function of $owner" gate "$other"
check "and fails before anything runs" ran
expect 2 "and fails --update of $other alone" "the slot exclusion '$owner $owner_fn' names no function of $owner" \
  gate --update "$other"
reset
touch "$fake/broken-$owner"
expect 2 "an executable whose -functions fails stops the gate before anything runs" \
  "cannot list the functions of $owner" gate "$other"
check "and nothing ran" ran
reset
: >"$fake/functions/tst_qml"
expect 2 "an empty QML function list stops the gate" "cannot list the functions of tst_qml" gate "$other"

# --- N2: every baseline row belongs to a gated executable ----------------------------------------------------------
reset
printf '%s\tbench_a\t1000\n' "$off" >>"$baseline"
cp "$baseline" "$dir/baseline.before"
expect 2 "a baseline row of $off (excluded) fails a full compare" \
  "has 1 row of '$off', which is not gated" gate
check "and fails before anything runs" ran
expect 2 "and fails a run of $other alone" "has 1 row of '$off', which is not gated" gate "$other"
expect 2 "and fails a full --update" "has 1 row of '$off', which is not gated" gate --update
check "which leaves the baseline as it was" cmp -s "$baseline" "$dir/baseline.before"
reset
printf 'tst_renamed_bench\tbench_a\t1000\ntst_renamed_bench\tbench_b\t1000\n' >>"$baseline"
expect 2 "baseline rows of an executable on neither list (renamed or removed) fail" \
  "has 2 rows of 'tst_renamed_bench', which is not gated" gate

# --- split runs: rows of gated executables that do not run stay ----------------------------------------------------
reset
expect 0 "a compare of $other alone passes" "cpp-bench-gate ok: 2 slots" gate "$other"
check "and runs only $other" ran "$other"
reset
echo "bench_a 1234" >"$fake/counts/$other"
expect 0 "--update of $other alone writes its rows" "wrote 2 baselines ($other); the file holds $all" gate --update "$other"
check "with the new count" grep -qxF "$other	bench_a	1234" "$baseline"
check "and keeps every other gated executable's rows" rows "$all"
check "unchanged" grep -qxF "$owner	bench_a	1000" "$baseline"

if ((failures > 0)); then
  echo "cpp-bench-gate tests: $failures failed"
  exit 1
fi
echo "cpp-bench-gate tests: all passed"
