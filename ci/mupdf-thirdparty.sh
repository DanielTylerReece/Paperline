#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Checks ci/mupdf-thirdparty.txt, the list of the pinned MuPDF's thirdparty/ libraries marked compiled or not-compiled,
# against the build and against MuPDF's .gitmodules (G53):
#
#   ci/mupdf-thirdparty.sh [--list <file>] tripwire <cargo profile dir>...
#     ci.yml `test`, after the workspace build, on target/debug. Reads every mupdf-sys OUT_DIR under each directory:
#     the out/ of each run of mupdf-sys's build script, which cargo marks with a root-output file
#     (build/mupdf-sys/<hash>/run/root-output since cargo's new build-dir layout, build/mupdf-sys-<hash>/root-output
#     before it; in the new layout the build script's and the library's own units have an out/ too, without MuPDF,
#     and are skipped). mupdf-sys copies MuPDF into
#     OUT_DIR/build and runs make there, and MuPDF's make compiles every C and C++ object with -MMD -MP (CC_CMD and
#     CXX_CMD in its Makefile), so each object has a dependency file beside it: <object>.d. Only a *.d file with its
#     .o beside it counts (curl's documentation holds *.d files of its own). A library counts as compiled when a
#     dependency file sits under thirdparty/<name>/ or names a path there: its target, its sources and the headers
#     they include, read relative to OUT_DIR/build after `.` and `..` are resolved; an absolute path counts only inside
#     OUT_DIR/build (as given or with symlinks resolved). That is how source/fitz/regexp.c, which includes
#     thirdparty/mujs/regexp.c and utf.c, makes mujs compiled although mupdf-sys passes mujs=no. The set must equal
#     the list's `compiled` names: any library outside it (marked not-compiled, or not listed) or any compiled name
#     missing from it fails, named. So does a directory with no mupdf-sys OUT_DIR, an OUT_DIR without dependency
#     files, and an empty set: the tripwire never passes on nothing. Several OUT_DIRs (feature sets, profiles, or a
#     stale one: rust-cache keeps every build/mupdf-sys/<hash>) are each checked, and named with the MuPDF version of
#     their copy (include/mupdf/fitz/version.h), so a stale one from an older pin shows as such. When an OUT_DIR
#     that fails is of an older MuPDF than another OUT_DIR here, the error also says it is likely a stale build that
#     rust-cache kept, and to delete that job's cache: with cache-on-failure the job saves it again on every run.
#
#   ci/mupdf-thirdparty.sh [--list <file>] gitmodules <MuPDF .gitmodules>
#     nightly.yml `osv`, before MuPDF's submodules are initialised. Prints thirdparty/<name> for each `compiled`
#     library that .gitmodules has, one per line, for `git submodule update --init --`. Fails when .gitmodules names a
#     submodule path that is not thirdparty/<name>, or a thirdparty/ library the list does not classify (MuPDF 1.28
#     adds cmark-gfm), or when the list names a library .gitmodules lacks. Submodules are matched by path, not name
#     (1.27.2 names thirdparty/libjpeg's submodule thirdparty/jpeg). A failure still prints the compiled libraries both
#     name, so the job scans them while it is red.
#
# The list (default: mupdf-thirdparty.txt beside this script): one `<name> compiled|not-compiled` per line, `#` starts a
# comment, blank lines are skipped; a name is one directory name. Anything else is an error, as is a name listed
# twice or a list with no compiled library. Findings are ::error:: lines on stderr; the tripwire's result line and
# the gitmodules paths go to stdout. Exit 0 pass, 1 a finding or an error, 2 usage.
# scripts/tests/mupdf-thirdparty.test.sh runs every branch on synthetic trees (ci.yml, job tripwire-tests).
set -euo pipefail
shopt -s nullglob
export LC_ALL=C
unset CDPATH

usage() {
  echo "usage: ci/mupdf-thirdparty.sh [--list <file>] tripwire <cargo profile dir>... | gitmodules <MuPDF .gitmodules>" >&2
  exit 2
}
list=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/mupdf-thirdparty.txt
if [[ ${1:-} == --list ]]; then
  (($# >= 2)) || usage
  list=$2
  shift 2
fi
(($# >= 2)) || usage
mode=$1
shift
case $mode in
  tripwire) ;;
  gitmodules) (($# == 1)) || usage ;;
  *) usage ;;
esac
shown=${list#"$PWD/"} # the list as messages name it
err() { echo "::error::mupdf-thirdparty $mode: $*" >&2; }
die() {
  err "$@"
  exit 1
}
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

declare -A status=()
compiled=()
read_list() {
  local n=0 line name st extra
  [[ -f $list && -r $list ]] || die "cannot read $shown"
  while IFS= read -r line || [[ -n $line ]]; do
    n=$((n + 1))
    line=${line%$'\r'}
    line=${line%%#*}
    name='' st='' extra=''
    read -r name st extra <<<"$line" || true
    [[ -n $name ]] || continue
    [[ -n $st && -z $extra ]] || die "$shown:$n: expected '<name> compiled|not-compiled'"
    [[ $name =~ ^[A-Za-z0-9][A-Za-z0-9._+-]*$ ]] || die "$shown:$n: '$name' is not a directory name"
    [[ $st == compiled || $st == not-compiled ]] || die "$shown:$n: '$st' is neither compiled nor not-compiled"
    [[ -z ${status[$name]+x} ]] || die "$shown:$n: $name is listed twice"
    status[$name]=$st
  done <"$list"
  for name in "${!status[@]}"; do
    if [[ ${status[$name]} == compiled ]]; then compiled+=("$name"); fi
  done
  ((${#compiled[@]})) || die "$shown names no compiled library"
  mapfile -t compiled < <(printf '%s\n' "${compiled[@]}" | sort)
}
sorted() { if (($#)); then printf '%s\n' "$@" | sort; fi; }

gitmodules() {
  local file=$1 rc=0 entry path name bad=0
  local -A seen=()
  [[ -f $file && -r $file ]] || die "cannot read $file"
  git config --file "$file" -z --get-regexp '^submodule\..*\.path$' >"$tmp/paths" || rc=$?
  ((rc != 1)) || die "$file names no submodule path"
  ((rc == 0)) || die "git cannot parse $file (git config exit $rc)"
  while IFS= read -r -d '' entry; do
    path=${entry#*$'\n'}
    if [[ $path =~ ^thirdparty/([^/]+)$ ]]; then
      seen[${BASH_REMATCH[1]}]=1
    else
      err "$file names submodule path '$path', outside thirdparty/<name>: $shown covers only thirdparty/ libraries, so extend it and this check before the osv job can scan that code"
      bad=1
    fi
  done <"$tmp/paths"
  while IFS= read -r name; do
    if [[ -z ${status[$name]+x} ]]; then
      err "$file names thirdparty/$name, which $shown does not classify: add it as compiled or not-compiled, from the *.d files of a build (ci/mupdf-thirdparty.sh tripwire prints the compiled set)"
      bad=1
    fi
  done < <(sorted "${!seen[@]}")
  while IFS= read -r name; do
    if [[ -z ${seen[$name]+x} ]]; then
      err "$shown lists $name, which $file does not name: remove it from the list"
      bad=1
    fi
  done < <(sorted "${!status[@]}")
  for name in "${compiled[@]}"; do
    if [[ -n ${seen[$name]+x} ]]; then echo "thirdparty/$name"; fi
  done
  return "$bad"
}

# normalise <path relative to OUT_DIR/build>: sets norm to it with `.` and `..` resolved, or to "" when it climbs out
normalise() {
  local IFS=/ part
  local -a parts kept=()
  read -r -a parts <<<"$1"
  for part in "${parts[@]}"; do
    case $part in
      '' | .) ;;
      ..)
        if ((${#kept[@]} == 0)); then
          norm=
          return
        fi
        unset 'kept[-1]'
        ;;
      *) kept+=("$part") ;;
    esac
  done
  norm="${kept[*]}"
}
# count <path relative to OUT_DIR/build>: adds the library it lies in, if any, to got
count() {
  if [[ $1 =~ ^thirdparty/([^/]+)/. ]]; then got[${BASH_REMATCH[1]}]=1; fi
  return 0
}

# mupdf_version <OUT_DIR>: prints the MuPDF version of its copy (FZ_VERSION), or nothing when it has none
mupdf_version() {
  local v
  v=$(grep -m1 -E "^#define FZ_VERSION \"[^\"]+\"" "$1/build/include/mupdf/fitz/version.h" 2>/dev/null) || return 0
  v=${v#*\"}
  printf '%s\n' "${v%\"}"
}

# check <OUT_DIR> <version> <advice>: the compiled set of one OUT_DIR against the list; <advice> ends every finding
check() {
  local out=$1 v=$2 hint=$3 build=$1/build at rootl rootp f tok norm rc=0 bad=0 name
  local -a deps=() have=() unlisted=() off=() missing=()
  local -A got=()
  [[ -d $build ]] || { err "$out has no build/ directory, so mupdf-sys built no MuPDF there$hint"; return 1; }
  at="$out (MuPDF ${v:-version unknown})"
  rootl=$(cd "$build" && pwd -L) rootp=$(cd "$build" && pwd -P)
  find "$build" -name '*.d' -type f -print0 >"$tmp/found" || { err "find cannot read $build$hint"; return 1; }
  while IFS= read -r -d '' f; do
    if [[ -f ${f%.d}.o ]]; then deps+=("$f"); fi
  done <"$tmp/found"
  ((${#deps[@]})) || { err "$build holds no compiler dependency files (*.d beside a .o), so there is nothing to read: was MuPDF built there?$hint"; return 1; }
  for f in "${deps[@]}"; do count "${f#"$build"/}"; done
  grep -ohaE -e '[^[:space:]]*thirdparty/[^[:space:]]*' -- "${deps[@]}" >"$tmp/tokens" || rc=$?
  ((rc <= 1)) || { err "grep cannot read the dependency files in $build$hint"; return 1; }
  while IFS= read -r tok; do
    tok=${tok%:}
    if [[ $tok == /* ]]; then
      if [[ $tok == "$rootl"/* ]]; then
        tok=${tok#"$rootl"/}
      elif [[ $tok == "$rootp"/* ]]; then
        tok=${tok#"$rootp"/}
      else
        continue # outside OUT_DIR/build: not a MuPDF library
      fi
    fi
    normalise "$tok"
    count "$norm"
  done < <(sort -u "$tmp/tokens")
  if ((${#got[@]} == 0)); then
    err "$at: the ${#deps[@]} dependency files in its build/ name no thirdparty/ library: an empty set is never a pass$hint"
    return 1
  fi
  mapfile -t have < <(sorted "${!got[@]}")
  for name in "${have[@]}"; do
    if [[ -z ${status[$name]+x} ]]; then
      unlisted+=("$name")
    elif [[ ${status[$name]} != compiled ]]; then
      off+=("$name")
    fi
  done
  for name in "${compiled[@]}"; do
    if [[ -z ${got[$name]+x} ]]; then missing+=("$name"); fi
  done
  if ((${#off[@]})); then
    err "$at: compiled, but $shown marks not-compiled: ${off[*]} (the compiled set is ${have[*]}). Mark it compiled, so the osv job scans it, or find what compiles it$hint"
    bad=1
  fi
  if ((${#unlisted[@]})); then
    err "$at: compiled, but not in $shown: ${unlisted[*]} (the compiled set is ${have[*]}). Add it as compiled$hint"
    bad=1
  fi
  if ((${#missing[@]})); then
    err "$at: marked compiled in $shown, but not compiled: ${missing[*]} (the compiled set is ${have[*]}). Mark it not-compiled$hint"
    bad=1
  fi
  ((bad == 0)) || return 1
  echo "mupdf-thirdparty tripwire: $at: ${#deps[@]} dependency files name ${have[*]}, exactly the compiled libraries of $shown"
}

tripwire() {
  local dir unit out bad=0
  local -a outs=() found
  for dir in "$@"; do
    if [[ ! -d $dir ]]; then
      err "no directory $dir (give a cargo profile directory, such as target/debug)"
      bad=1
      continue
    fi
    found=()
    for unit in "$dir"/build/mupdf-sys/*/run/root-output "$dir"/build/mupdf-sys-*/root-output; do
      unit=${unit%/root-output}
      found+=("${unit%/run}/out")
    done
    if ((${#found[@]} == 0)); then
      err "no mupdf-sys OUT_DIR under $dir/build (no build-script run with a root-output file): build the workspace first"
      bad=1
      continue
    fi
    outs+=("${found[@]}")
  done
  # The newest MuPDF among the OUT_DIRs: one of an older version that fails is likely a stale build of an older pin
  local -A ver=()
  local newest hint
  for out in "${outs[@]}"; do ver[$out]=$(mupdf_version "$out"); done
  newest=$(for out in "${outs[@]}"; do if [[ -n ${ver[$out]} ]]; then printf '%s\n' "${ver[$out]}"; fi; done | sort -V | tail -n 1)
  for out in "${outs[@]}"; do
    hint=
    if [[ -n ${ver[$out]} && ${ver[$out]} != "$newest" ]]; then
      hint=" (it is MuPDF ${ver[$out]} while another OUT_DIR here is $newest, so it is likely a stale build of an older pin that rust-cache kept: delete that job's cache, with gh cache delete or on the repository's Actions caches page, and rerun)"
    fi
    check "$out" "${ver[$out]}" "$hint" || bad=1
  done
  return "$bad"
}

read_list
"$mode" "$@"
