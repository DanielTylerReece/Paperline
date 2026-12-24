# SPDX-License-Identifier: AGPL-3.0-or-later
# shellcheck shell=bash
# Helpers for scripts/perf/run-scenarios.sh (Task F2d), sourced; the caller runs under set -euo pipefail. Machine facts
# are reduced to classes (phase F's Privacy rule). PL_PERF_SYSFS and PL_PERF_MEMINFO point the class helpers at other
# files (scripts/tests/perf-lib.test.sh); they default to /sys and /proc/meminfo.

# pl_cpu_class: "<arch>, <n> logical cores", with ", hybrid P/E" when the kernel lists both core types.
pl_cpu_class() {
  local sys=${PL_PERF_SYSFS:-/sys} hybrid=""
  if [[ -d $sys/devices/cpu_core && -d $sys/devices/cpu_atom ]]; then hybrid=", hybrid P/E"; fi
  printf '%s, %s logical cores%s\n' "$(uname -m)" "$(nproc)" "$hybrid"
}

# pl_ram_class: the installed RAM as a class; each bound sits 0.5 GiB low because the kernel keeps some memory for
# itself. "unknown" when MemTotal cannot be read.
pl_ram_class() {
  local kib
  kib=$(awk '/^MemTotal:/ { print $2 }' "${PL_PERF_MEMINFO:-/proc/meminfo}" 2> /dev/null || true)
  if [[ ! $kib =~ ^[0-9]{1,12}$ ]]; then
    echo "unknown"
  elif ((kib < 8 * 1048576 - 524288)); then
    echo "under 8 GiB"
  elif ((kib < 16 * 1048576 - 524288)); then
    echo "8-15 GiB"
  elif ((kib < 32 * 1048576 - 524288)); then
    echo "16-31 GiB"
  else
    echo "32+ GiB"
  fi
}

# _pl_cache_value <CMakeCache.txt> <name>: the first value of <name> in the cache (empty when absent).
_pl_cache_value() {
  sed -n "/^$2:[A-Za-z]*=/{s/^[^=]*=//p;q}" "$1"
}

# pl_build_class <app>: "<build type>, test seams|no test seams, PAPERLINE_PROFILING=<value>", read from the
# CMakeCache.txt of the app's build tree (the app's directory or one of the two above it); "unknown build" without one.
pl_build_class() {
  local dir cache="" type seams profiling
  dir=$(dirname -- "$1")
  for _ in 1 2 3; do
    if [[ -f $dir/CMakeCache.txt ]]; then
      cache=$dir/CMakeCache.txt
      break
    fi
    dir=$(dirname -- "$dir")
  done
  if [[ -z $cache ]]; then
    echo "unknown build"
    return
  fi
  type=$(_pl_cache_value "$cache" CMAKE_BUILD_TYPE)
  seams=$(_pl_cache_value "$cache" PAPERLINE_TEST_SEAMS)
  profiling=$(_pl_cache_value "$cache" PAPERLINE_PROFILING)
  case ${seams^^} in
    ON | TRUE | YES | Y | 1) seams="test seams" ;;
    "") seams="test seams unknown" ;;
    *) seams="no test seams" ;;
  esac
  printf '%s, %s, PAPERLINE_PROFILING=%s\n' "${type:-no build type}" "$seams" "${profiling:-unknown}"
}

# pl_evict <path>...: drops every regular file under the paths from the page cache (vmtouch -e when installed, else
# dd's nocache flag, which issues POSIX_FADV_DONTNEED for the whole file) and prints the bytes fincore still finds
# resident (0 when fincore is missing; run-scenarios.sh requires it). Dirty pages cannot be dropped, so the paths'
# filesystems are written back first: a root copied or written just before would otherwise stay resident.
pl_evict() {
  local f left=0 res
  sync -f -- "$@" 2> /dev/null || sync
  while IFS= read -r -d '' f; do
    if command -v vmtouch > /dev/null 2>&1; then
      vmtouch -q -e "$f" || true
    else
      dd if="$f" iflag=nocache count=0 status=none 2> /dev/null || true
    fi
    if command -v fincore > /dev/null 2>&1; then
      res=$(fincore --bytes --noheadings --output RES "$f" 2> /dev/null || echo 0)
      res=${res//[[:space:]]/}
      [[ $res =~ ^[0-9]+$ ]] || res=0
      left=$((left + res))
    fi
  done < <(find "$@" -type f -print0 2> /dev/null)
  echo "$left"
}

# pl_keyring <data-dir> <control-dir>: a throwaway gnome-keyring on the current (private) session bus, unlocked,
# keeping its keyring under <data-dir>/keyrings; fails unless the Secret Service has a default collection. The
# password is random per run and never stored: it reaches gnome-keyring-daemon on stdin only.
pl_keyring() {
  local pw
  mkdir -p "$1" "$2" || return 1
  chmod 700 "$2" || return 1
  pw=$(head -c 24 /dev/urandom | od -An -tx1 | tr -d ' \n') || return 1
  printf '%s' "$pw" | XDG_DATA_HOME="$1" gnome-keyring-daemon --unlock --components=secrets --control-directory="$2" > /dev/null || return 1
  XDG_DATA_HOME="$1" gnome-keyring-daemon --start --components=secrets --control-directory="$2" > /dev/null || return 1
  busctl --user call org.freedesktop.secrets /org/freedesktop/secrets org.freedesktop.Secret.Service ReadAlias s default | grep -v -q '"/"$'
}
