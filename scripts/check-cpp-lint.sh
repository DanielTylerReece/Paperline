#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# clang-tidy (.clang-tidy) and clazy over app/src/*.cpp, using the build's compile_commands.json (Task E17).
#   scripts/check-cpp-lint.sh <build dir>
# The build must be configured with -DCMAKE_EXPORT_COMPILE_COMMANDS=ON. Exit 0 clean, 1 findings, 2 cannot run.
# Both tools read a copy of compile_commands.json without the GCC-only flags clang rejects (Qt adds
# -mno-direct-extern-access to every target that links it; clazy-standalone has no --removed-arg), and lint one file per
# CPU this shell may use. A file's output is printed only when it has findings; clazy's whole output goes to
# <build dir>/clazy.log. Needs cargo (`cargo xtask gcc-only-flags`).
set -euo pipefail
(($# == 1)) || { echo "usage: scripts/check-cpp-lint.sh <build dir>" >&2; exit 2; }
build=$1
root=$(cd "$(dirname "$0")/.." && pwd)
[[ -f "$build/compile_commands.json" ]] || { echo "check-cpp-lint: $build/compile_commands.json missing; configure with -DCMAKE_EXPORT_COMPILE_COMMANDS=ON" >&2; exit 2; }
missing=()
command -v clang-tidy >/dev/null 2>&1 || missing+=(clang)
command -v clazy-standalone >/dev/null 2>&1 || missing+=(clazy)
if ((${#missing[@]} > 0)); then
  echo "check-cpp-lint: missing tools; install them with:" >&2
  echo "  sudo pacman -S --needed ${missing[*]}" >&2
  exit 2
fi
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
# The GCC-only flags (`cargo xtask gcc-only-flags`: GCC_ONLY in xtask/src/cpp_coverage.rs, the one list of them),
# removed from `command` strings and from `arguments` arrays alike.
flags=$(cd "$root" && cargo xtask gcc-only-flags) || { echo "check-cpp-lint: cargo xtask gcc-only-flags failed" >&2; exit 2; }
mapfile -t gcc_only <<<"$flags"
edits=()
for flag in "${gcc_only[@]}"; do
  edits+=(-e "s/ ${flag}\([ \"]\)/\1/g" -e "s/\"${flag}\", *//g")
done
mkdir "$tmp/db"
sed "${edits[@]}" "$build/compile_commands.json" >"$tmp/db/compile_commands.json"
mapfile -t sources < <(find "$root/app/src" -name '*.cpp' | LC_ALL=C sort)
((${#sources[@]} > 0)) || { echo "check-cpp-lint: no C++ sources under $root/app/src" >&2; exit 2; }

lint() { # <n> <source>: both tools on one file; output in $tmp/<n>.{tidy,clazy}, exit statuses in $tmp/<n>.*.rc
  local n=$1 source=$2 rc=0
  clang-tidy -p "$tmp/db" --quiet "$source" >"$tmp/$n.tidy" 2>&1 || rc=$?
  echo "$rc" >"$tmp/$n.tidy.rc"
  rc=0
  clazy-standalone -p "$tmp/db/compile_commands.json" \
    -checks=level0,level1,qt6-deprecated-api-fixes,qt6-header-fixes,qt6-qhash-signature,no-non-pod-global-static \
    "$source" >"$tmp/$n.clazy" 2>&1 || rc=$?
  echo "$rc" >"$tmp/$n.clazy.rc"
}

jobs=$(nproc)
running=0
for n in "${!sources[@]}"; do
  lint "$n" "${sources[$n]}" &
  running=$((running + 1))
  if ((running >= jobs)); then
    wait -n
    running=$((running - 1))
  fi
done
wait

status=0
: >"$build/clazy.log"
for n in "${!sources[@]}"; do
  file=${sources[$n]#"$root/"}
  tidy_rc=$(<"$tmp/$n.tidy.rc")
  clazy_rc=$(<"$tmp/$n.clazy.rc")
  if [[ "$tidy_rc" != 0 ]]; then
    status=1
    echo "== clang-tidy $file (exit $tidy_rc)"
    cat "$tmp/$n.tidy"
  fi
  cat "$tmp/$n.clazy" >>"$build/clazy.log"
  if [[ "$clazy_rc" != 0 ]] || grep -qE 'warning:|error:' "$tmp/$n.clazy"; then
    status=1
    echo "== clazy $file (exit $clazy_rc)"
    cat "$tmp/$n.clazy"
  fi
done
if ((status == 0)); then
  echo "check-cpp-lint ok: clang-tidy and clazy, ${#sources[@]} files"
fi
exit "$status"
