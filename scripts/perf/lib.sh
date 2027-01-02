# SPDX-License-Identifier: AGPL-3.0-or-later
# shellcheck shell=bash
# Helpers for scripts/perf/run-scenarios.sh (Task F2d), sourced; the caller runs under set -euo pipefail. Machine facts
# are reduced to classes (phase F's Privacy rule). PL_PERF_SYSFS and PL_PERF_MEMINFO point the class helpers at other
# files (scripts/tests/perf-lib.test.sh); they default to /sys and /proc/meminfo.

# pl_cpu_class: "<arch>, <n> logical cores", with ", hybrid P/E" when the kernel lists both core types. The machine's
# cores (nproc --all), not the ones a taskset or OMP_NUM_THREADS leaves this process.
pl_cpu_class() {
  local sys=${PL_PERF_SYSFS:-/sys} hybrid=""
  if [[ -d $sys/devices/cpu_core && -d $sys/devices/cpu_atom ]]; then hybrid=", hybrid P/E"; fi
  printf '%s, %s logical cores%s\n' "$(uname -m)" "$(nproc --all)" "$hybrid"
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

# _pl_fstype <path>: the filesystem type stat names for <path> (empty when it cannot tell).
_pl_fstype() { stat -f -c %T -- "$1" 2> /dev/null || true; }

# pl_evict <path>...: drops every regular file under the paths from the page cache (vmtouch -e when installed, else
# dd's nocache flag, which issues POSIX_FADV_DONTNEED for the whole file) and prints the bytes fincore still finds
# resident (0 when fincore is missing; run-scenarios.sh requires it). It fails closed, printing a residue above 0:
#   - when a path is on ZFS, which keeps file data in its ARC: fadvise does not reach the ARC and fincore cannot see
#     it, so eviction can be neither done nor confirmed there (named on stderr);
#   - for each file fincore cannot read, which counts as resident.
# Dirty pages cannot be dropped, so the paths' filesystems are written back first: a root copied or written just
# before would otherwise stay resident.
pl_evict() {
  local f p left=0 res blind=""
  for p in "$@"; do
    if [[ $(_pl_fstype "$p") == zfs ]]; then blind+=" $p"; fi
  done
  if [[ -n $blind ]]; then
    echo "pl_evict: eviction cannot be confirmed on zfs (its ARC is outside the page cache fincore reads):$blind" >&2
    echo 1
    return 0
  fi
  sync -f -- "$@" 2> /dev/null || sync
  while IFS= read -r -d '' f; do
    if command -v vmtouch > /dev/null 2>&1; then
      vmtouch -q -e "$f" || true
    else
      dd if="$f" iflag=nocache count=0 status=none 2> /dev/null || true
    fi
    if command -v fincore > /dev/null 2>&1; then
      if res=$(fincore --bytes --noheadings --output RES "$f" 2> /dev/null) && res=${res//[[:space:]]/} \
        && [[ $res =~ ^[0-9]+$ ]]; then
        left=$((left + res))
      else
        left=$((left + 1)) # fincore could not read it: counted as resident
      fi
    fi
  done < <(find "$@" -type f -print0 2> /dev/null)
  echo "$left"
}

# pl_keyring <root>/data <control-dir>: a throwaway gnome-keyring on the current (private) session bus, unlocked,
# keeping its keyring under <root>/data/keyrings; fails unless it owns the Secret Service name and has a default
# collection. The password is random per run and never stored: it reaches gnome-keyring-daemon on stdin only.
# Nothing on the private bus may start the system's activatable Secret Service against the user's real data: before
# anything runs, the bus's activation environment gets <root>'s HOME and XDG layout (so whatever it starts keeps its
# data under <root>), and every call is made with --auto-start=no (so a missing owner fails the check instead of
# starting one).
pl_keyring() {
  local pw home=${1%/*}
  busctl --user --auto-start=no call org.freedesktop.DBus /org/freedesktop/DBus org.freedesktop.DBus \
    UpdateActivationEnvironment 'a{ss}' 5 HOME "$home" XDG_DATA_HOME "$1" XDG_CONFIG_HOME "$home/config" \
    XDG_CACHE_HOME "$home/cache" XDG_STATE_HOME "$home/state" > /dev/null || return 1
  mkdir -p "$1" "$2" || return 1
  chmod 700 "$2" || return 1
  pw=$(head -c 24 /dev/urandom | od -An -tx1 | tr -d ' \n') || return 1
  printf '%s' "$pw" | XDG_DATA_HOME="$1" gnome-keyring-daemon --unlock --components=secrets --control-directory="$2" > /dev/null || return 1
  XDG_DATA_HOME="$1" gnome-keyring-daemon --start --components=secrets --control-directory="$2" > /dev/null || return 1
  busctl --user --auto-start=no call org.freedesktop.DBus /org/freedesktop/DBus org.freedesktop.DBus \
    GetNameOwner s org.freedesktop.secrets > /dev/null || return 1
  busctl --user --auto-start=no call org.freedesktop.secrets /org/freedesktop/secrets org.freedesktop.Secret.Service \
    ReadAlias s default | grep -v -q '"/"$'
}
