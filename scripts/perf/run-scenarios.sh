#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Runs the spec §14 performance scenarios over a generated reference library and checks the budgets (Task F2d):
# pair (pair and mirror), prepare (relaunched paired: thumbnails, each special document opened once), then cold x n,
# warm x n (after one unmeasured warm-up), interact x n, idle, mem, with --heaptrack mem under heaptrack; perf-report.
#   --app <paperline>  the paperline binary of a -DPAPERLINE_TEST_SEAMS=ON build (its CMakeCache.txt names the build)
#   --reflib <dir>     a library from cargo xtask gen-library (manifest.json, secret, scenarios/); its shape must be
#                      reference unless the class is build-host
#   --out <dir>        a new or empty directory: run.toml, results.toml, <scenario>/<n>/{result.json,marks.jsonl}
#   --class <class>    reference (asserts every budget), ci (P21b and P22c) or build-host (none; the default)
#   --runs <n>         measured cold, warm and interact runs, 1-100 (default 5; class ci: 1)
#   --only <list>      some of cold,warm,interact,idle,mem (default: all five); prepare always runs
#   --heaptrack        also mem under heaptrack, for P21b (its analysis is kept in heaptrack_print.txt)
#   --rhi <api>        vulkan or opengl (QSG_RHI_BACKEND); default: QSG_RHI_BACKEND as set, else Qt's choice
# Needs a display, dbus-run-session, busctl, gnome-keyring-daemon, fincore, pgrep, cargo and a container engine
# (pl-testkit's reflib_serve serves the library from the pinned rmfakecloud). The run uses a private session bus with
# a throwaway keyring (stopped at exit), private XDG directories under <out> and Qt Quick's threaded render loop
# (P7b's condition); every launch after prepare gets its own copy of the prepared root (<out>/roots/), because a run
# that quits with documents open reopens them in the next one. Cold runs need a page-cache filesystem: on ZFS the
# eviction cannot be confirmed, so P1 has no data.
# Exit 0 every asserted budget passed, 1 one failed or a launch failed, 2 usage or environment error.
# (Lines 3-21 are the --help text.)
set -euo pipefail
usage_line="usage: scripts/perf/run-scenarios.sh --app <paperline> --reflib <dir> --out <dir> [--class reference|ci|build-host] [--runs <n>] [--only <scenario,...>] [--heaptrack] [--rhi vulkan|opengl]"
usage() {
  sed -n '3,21p' "$0" | sed 's/^# \{0,1\}//'
  echo "$usage_line"
}
die() {
  echo "run-scenarios: $*" >&2
  echo "$usage_line" >&2
  exit 2
}
environment() {
  echo "run-scenarios: $*" >&2
  exit 2
}
# Bash builtins only until the tool check, so a missing tool is reported rather than failing on the way.
absolute() { if [[ $1 == /* ]]; then printf '%s\n' "$1"; else printf '%s/%s\n' "$PWD" "$1"; fi; }
args=("$@")
self=$(absolute "${BASH_SOURCE[0]}")

# 1. Options.
app="" reflib="" out="" class=build-host runs="" only=cold,warm,interact,idle,mem heaptrack=0 rhi=""
while (($# > 0)); do
  case $1 in
    -h | --help)
      usage
      exit 0
      ;;
    --heaptrack)
      heaptrack=1
      shift
      ;;
    --app | --reflib | --out | --class | --runs | --only | --rhi)
      (($# >= 2)) || die "$1 needs a value"
      case $1 in
        --app) app=$2 ;;
        --reflib) reflib=$2 ;;
        --out) out=$2 ;;
        --class) class=$2 ;;
        --runs) runs=$2 ;;
        --only) only=$2 ;;
        --rhi) rhi=$2 ;;
      esac
      shift 2
      ;;
    *) die "unknown argument: $1" ;;
  esac
done
if [[ -z $app || ! -f $app || ! -x $app ]]; then die "--app must name the paperline binary of a -DPAPERLINE_TEST_SEAMS=ON build"; fi
if [[ -z $reflib ]]; then die "--reflib must name a library from cargo xtask gen-library"; fi
if [[ ! -f $reflib/manifest.json || ! -f $reflib/secret || ! -d $reflib/scenarios ]]; then
  die "--reflib needs manifest.json, secret and scenarios/ (run cargo xtask gen-library)"
fi
if [[ -z $out ]]; then die "--out must name a new or empty directory"; fi
case $class in
  reference | ci | build-host) ;;
  *) die "--class must be reference, ci or build-host" ;;
esac
# The small library's interact cannot pass (its long PDF has 40 pages) and its P21b and P22c would pass on a far
# smaller library than spec §14's, so only an informational build-host run may use it.
manifest=$(< "$reflib/manifest.json")
shape=unknown
if [[ $manifest =~ \"shape\"[[:space:]]*:[[:space:]]*\"([a-z]+)\" ]]; then shape=${BASH_REMATCH[1]}; fi
if [[ $class != build-host && $shape != reference ]]; then
  die "--class $class needs the reference library (cargo xtask gen-library --shape reference), not shape $shape"
fi
if [[ -z $runs ]]; then
  if [[ $class == ci ]]; then runs=1; else runs=5; fi
fi
if [[ ! $runs =~ ^[1-9][0-9]{0,2}$ ]] || ((runs > 100)); then die "--runs must be 1 to 100"; fi
declare -A selected=()
IFS=, read -r -a picked <<< "$only"
for s in "${picked[@]}"; do
  case $s in
    cold | warm | interact | idle | mem) selected[$s]=1 ;;
    *) die "--only takes cold, warm, interact, idle and mem, not '$s'" ;;
  esac
done
if ((${#selected[@]} == 0)); then die "--only needs at least one of cold, warm, interact, idle and mem"; fi
case $rhi in
  "" | vulkan | opengl) ;;
  *) die "--rhi must be vulkan or opengl" ;;
esac
needed=(pair prepare)
if [[ -n ${selected[cold]:-} || -n ${selected[warm]:-} ]]; then needed+=(start); fi
if [[ -n ${selected[interact]:-} ]]; then needed+=(interact); fi
if [[ -n ${selected[idle]:-} ]]; then needed+=(idle); fi
if [[ -n ${selected[mem]:-} ]] || ((heaptrack)); then needed+=(mem); fi
for s in "${needed[@]}"; do
  if [[ ! -f $reflib/scenarios/$s.json ]]; then
    die "--reflib has no scenarios/$s.json (regenerate it with cargo xtask gen-library --force)"
  fi
done
if [[ -e $out ]]; then
  if [[ ! -d $out ]]; then die "--out must name a new or empty directory"; fi
  shopt -s nullglob dotglob
  entries=("$out"/*)
  shopt -u nullglob dotglob
  if ((${#entries[@]} > 0)); then die "--out must name a new or empty directory (a run never mixes with another's files)"; fi
fi
app=$(absolute "$app")
reflib=$(absolute "$reflib")
out=$(absolute "$out")

# 2. Tools, the display, and no Paperline running: the runs use the real data and keyring layout (as P1 and P2 need),
# so a running Paperline would answer the single-instance socket and every launch would exit 0 at once, writing nothing.
missing=()
need() { # need <package> <command>...: <package> is missing when one of the commands is
  local package=$1 c
  shift
  for c in "$@"; do
    if ! command -v "$c" > /dev/null 2>&1; then
      missing+=("$package")
      return
    fi
  done
}
need dbus dbus-run-session
need systemd busctl
need gnome-keyring gnome-keyring-daemon
need util-linux fincore
need procps-ng pgrep
need rustup cargo
case ${PAPERLINE_CONTAINER_ENGINE:-} in
  podman | docker) need "$PAPERLINE_CONTAINER_ENGINE" "$PAPERLINE_CONTAINER_ENGINE" ;;
  "") if ! command -v podman > /dev/null 2>&1 && ! command -v docker > /dev/null 2>&1; then missing+=(podman); fi ;;
  *) environment "PAPERLINE_CONTAINER_ENGINE must be podman or docker" ;;
esac
if ((heaptrack)); then need heaptrack heaptrack heaptrack_print; fi
if ((${#missing[@]} > 0)); then
  echo "run-scenarios: missing tools; install them with:" >&2
  echo "  sudo pacman -S --needed ${missing[*]}" >&2
  exit 2
fi
if [[ -z ${DISPLAY:-} && -z ${WAYLAND_DISPLAY:-} ]]; then
  environment "no display: run in a desktop session, or under scripts/test-gpu.sh"
fi
if pgrep -x paperline > /dev/null; then environment "close Paperline first"; fi

# 3. A private session bus for the whole run: the app's Secret Service is the throwaway keyring, never the user's.
if [[ -z ${PL_PERF_IN_SESSION:-} ]]; then
  exec dbus-run-session -- env PL_PERF_IN_SESSION=1 "$BASH" "$self" "${args[@]}"
fi

# shellcheck source=scripts/perf/lib.sh
source "${self%/*}/lib.sh"
repo=$(cd "${self%/*}/../.." && pwd)
umask 077

# 4. Private XDG directories and the throwaway keyring.
use_root() { # use_root <dir>: <dir> holds the app's XDG base directories from now on
  export XDG_CONFIG_HOME="$1/config" XDG_CACHE_HOME="$1/cache" XDG_STATE_HOME="$1/state" XDG_DATA_HOME="$1/data"
}
mkdir -p "$out"
root="$out/root"
use_root "$root"
if [[ -n $rhi ]]; then export QSG_RHI_BACKEND=$rhi; fi
rhi_name=${QSG_RHI_BACKEND:-default}
# GUI-thread time per frame (P7b) holds only with the threaded render loop (index CA104); on the basic loop it reads
# about 0, so the runs never inherit another loop from the shell.
if [[ -n ${QSG_RENDER_LOOP:-} && $QSG_RENDER_LOOP != threaded ]]; then
  echo "run-scenarios: QSG_RENDER_LOOP was $QSG_RENDER_LOOP; the measurement runs use threaded (P7b's condition)" >&2
fi
export QSG_RENDER_LOOP=threaded

# Cleanup on every exit path: the reference server (below) and the throwaway keyring daemon.
serve_pid="" fifo_open=0 keyring_pid=""
stop_server() {
  if [[ -z $serve_pid ]]; then return; fi
  if ((fifo_open)); then
    exec 9>&-
    fifo_open=0
  else
    kill "$serve_pid" 2> /dev/null || true # still blocked opening the fifo: no container yet
  fi
  wait "$serve_pid" 2> /dev/null || true
  serve_pid=""
}
# The PID the private bus names as the Secret Service's owner (empty when the name has no owner). The bus driver
# answers itself, so the call can start nothing.
keyring_owner() {
  busctl --user --auto-start=no call org.freedesktop.DBus /org/freedesktop/DBus org.freedesktop.DBus \
    GetConnectionUnixProcessID s org.freedesktop.secrets 2> /dev/null | awk '{ print $2 }' || true
}
# Before each launch and after the last: the throwaway keyring must still own the Secret Service. If it died, the
# app's next Secret Service call could not reach it (and a service started in its place would hold no pairing), so the
# run stops there.
keyring_check() {
  if [[ -n $keyring_pid && $(keyring_owner) != "$keyring_pid" ]]; then
    environment "the throwaway keyring stopped during the run (the Secret Service name has another owner or none); nothing more is launched"
  fi
}
# The daemon forks away from pl_keyring; only the process the private bus still names as the Secret Service's owner,
# and that is a gnome-keyring-daemon, is stopped (never this script, never PID 1, never anything on the user's bus).
# shellcheck disable=SC2329 # run by on_exit, the EXIT trap
stop_keyring() {
  local pid=$keyring_pid comm=""
  keyring_pid=""
  if [[ ! $pid =~ ^[0-9]+$ ]] || ((pid <= 1 || pid == $$)); then return 0; fi
  [[ $(keyring_owner) == "$pid" ]] || return 0
  read -r comm < "/proc/$pid/comm" 2> /dev/null || return 0
  if [[ $comm == gnome-keyring-d* ]]; then kill "$pid" 2> /dev/null || true; fi
}
# shellcheck disable=SC2329 # the EXIT trap
on_exit() {
  stop_server
  stop_keyring
}
trap on_exit EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
if ! pl_keyring "$root/data" "$out/keyring-control" 2> "$out/keyring.log"; then
  tail -n 20 "$out/keyring.log" >&2 || true
  environment "the throwaway keyring did not start (gnome-keyring-daemon owning the Secret Service, with a default collection)"
fi
keyring_pid=$(keyring_owner)
if [[ ! $keyring_pid =~ ^[0-9]+$ ]]; then
  keyring_pid=""
  environment "the throwaway keyring did not start (no process owns the Secret Service name)"
fi

# 5. The reference server: built first (its first build is slow), then started with its stdin on a fifo this script
# holds open; closing fd 9 stops it.
cd "$repo"
echo "run-scenarios: building the reference server"
if ! cargo build --locked --release -p pl-testkit --example reflib_serve > "$out/serve-build.log" 2>&1; then
  tail -n 40 "$out/serve-build.log" >&2 || true
  environment "the reference server did not build"
fi
mkfifo "$out/serve.in"
cargo run --locked --release -p pl-testkit --example reflib_serve -- "$reflib" "$out/serve.env" \
  < "$out/serve.in" > "$out/serve.log" 2>&1 &
serve_pid=$!
exec 9> "$out/serve.in"
fifo_open=1
ready=0
for ((i = 0; i < 120; i++)); do
  if grep -qx 'reflib-serve: ready' "$out/serve.log" 2> /dev/null; then
    ready=1
    break
  fi
  if ! kill -0 "$serve_pid" 2> /dev/null; then break; fi
  sleep 1
done
if ((!ready)); then
  tail -n 40 "$out/serve.log" >&2 || true
  if kill -0 "$serve_pid" 2> /dev/null; then
    environment "the reference server was not ready within 120 s"
  fi
  environment "the reference server stopped before it was ready"
fi
# Only the two names reflib_serve writes are taken from its env file, as data (never run as shell).
while IFS='=' read -r key value; do
  case $key in
    PAPERLINE_SCENARIO_SERVER | PAPERLINE_SCENARIO_CODE) export "$key=$value" ;;
  esac
done < "$out/serve.env"

# 6. One launch. The bound is above every scenario's own watchdog (the sum of its step budgets + 60 s: about 1,053 s
# for idle, 2,800 s for prepare), so a hang ends with the app's result.json naming the step; this only stops an app
# that no longer runs its event loop.
launch_timeout=3600
failed=0 last=0
launch() { # launch <label> <scenario> <dir> [wrapper...]
  local label=$1 scenario=$2 dir=$3 started=$SECONDS
  shift 3
  keyring_check
  mkdir -p "$dir"
  last=0
  PAPERLINE_PERF_MARKS="$dir/marks.jsonl" timeout -k 10 "$launch_timeout" "$@" "$app" \
    --scenario "$reflib/scenarios/$scenario.json" --scenario-out "$dir" > "$dir/output.log" 2>&1 9>&- || last=$?
  echo "$last" > "$dir/exit"
  echo "run-scenarios: $label: exit $last after $((SECONDS - started)) s"
  if ((last != 0)); then
    failed=1
    tail -n 30 "$dir/output.log" >&2 || true
  fi
  # A run whose marks could not be flushed is invalid though the app exits 0 (index CA104); perf-report leaves it out
  # too, from the same line.
  if grep -qF "paperline: PAPERLINE_PERF_MARKS: the marks file is incomplete" "$dir/output.log"; then
    failed=1
    echo "run-scenarios: $label: the marks file is incomplete, so the run is invalid" >&2
  fi
}
fresh_root() { # fresh_root <name>: a copy of the prepared root for one launch, made the XDG base directories
  local dest="$out/roots/$1"
  mkdir -p "$dest"
  cp -a -- "$root/." "$dest/"
  # Written back now, not during the measured launch (a copy can be hundreds of MB on the reference library).
  sync -f -- "$dest" 2> /dev/null || sync
  use_root "$dest"
}

# 7. The runs. Pairing is a launch of its own: the driver pairs behind first run's back, and first run then stays on
# screen for the rest of that launch, so the library and its thumbnails never show there. prepare starts paired, on
# the library screen, as every later launch does.
prepared=0
launch pair pair "$out/pair"
if ((last != 0)); then
  echo "run-scenarios: pair failed, so nothing else is launched (every run starts from its paired, mirrored root)" >&2
else
  launch prepare prepare "$out/prepare"
  if ((last != 0)); then
    echo "run-scenarios: prepare failed, so nothing else is launched (every run starts from its paired, mirrored root)" >&2
  else
    prepared=1
  fi
fi
if ((prepared)); then
  if [[ -n ${selected[cold]:-} ]]; then
    for ((i = 1; i <= runs; i++)); do
      fresh_root "cold-$i"
      residue=$(pl_evict "${app%/*}" "$out/roots/cold-$i")
      mkdir -p "$out/cold/$i"
      if [[ $residue == 0 ]]; then echo yes; else echo no; fi > "$out/cold/$i/evicted"
      launch "cold $i" start "$out/cold/$i"
    done
  fi
  if [[ -n ${selected[warm]:-} ]]; then
    fresh_root warm-0
    launch "warm-up" start "$out/warm/0"
    for ((i = 1; i <= runs; i++)); do
      fresh_root "warm-$i"
      launch "warm $i" start "$out/warm/$i"
    done
  fi
  if [[ -n ${selected[interact]:-} ]]; then
    for ((i = 1; i <= runs; i++)); do
      fresh_root "interact-$i"
      launch "interact $i" interact "$out/interact/$i"
    done
  fi
  if [[ -n ${selected[idle]:-} ]]; then
    fresh_root idle-1
    launch idle idle "$out/idle/1"
  fi
  if [[ -n ${selected[mem]:-} ]]; then
    fresh_root mem-1
    launch mem mem "$out/mem/1"
  fi
  if ((heaptrack)); then
    heap="$out/mem-heaptrack/1"
    fresh_root mem-heaptrack-1
    # heaptrack 1.5 writes <-o>.zst, or <-o>.gz without zstd.
    launch "mem under heaptrack" mem "$heap" heaptrack --record-only -o "$heap/heaptrack"
    traces=()
    for f in "$heap/heaptrack.zst" "$heap/heaptrack.gz"; do
      if [[ -f $f ]]; then traces+=("$f"); fi
    done
    if ((${#traces[@]} != 1)); then
      failed=1
      echo "run-scenarios: heaptrack left ${#traces[@]} traces (heaptrack.zst or heaptrack.gz), not one" >&2
    elif ! heaptrack_print --peak-limit=40 -M "$heap/heaptrack.massif" "${traces[0]}" \
      > "$heap/heaptrack_print.txt" 2> "$heap/heaptrack_print.log"; then
      failed=1
      tail -n 20 "$heap/heaptrack_print.log" >&2 || true
      echo "run-scenarios: heaptrack_print failed" >&2
    else
      # The analysis (peak consumers by backtrace) is kept for the by-component reading of a P21b failure; heaptrack's
      # own peak, exact where the massif snapshots are sampled, goes to the log beside P21b's figure.
      peak=$(grep -m 1 "peak heap memory consumption" "$heap/heaptrack_print.txt" || true)
      if [[ -n $peak ]]; then echo "run-scenarios: heaptrack: $peak"; fi
    fi
  fi
fi
keyring_check
stop_server

# 8. run.toml: the run's class facts (nothing else about the machine).
toml_text() { # a TOML basic-string body
  local s=${1//\\/\\\\}
  printf '%s' "${s//\"/\\\"}"
}
commit=$(git -C "$repo" rev-parse HEAD 2> /dev/null || echo unknown)
{
  echo "schema = 1"
  echo "class = \"$class\""
  echo "date = \"$(date -u +%F)\""
  echo "commit = \"$(toml_text "$commit")\""
  echo "build = \"$(toml_text "$(pl_build_class "$app")")\""
  echo "cpu_class = \"$(toml_text "$(pl_cpu_class)")\""
  echo "ram_class = \"$(toml_text "$(pl_ram_class)")\""
  echo "runs = $runs"
  echo "rhi = \"$(toml_text "$rhi_name")\""
  echo "render_loop = \"$(toml_text "$QSG_RENDER_LOOP")\""
} > "$out/run.toml"

# 9. The report; a failed launch fails the run even when every asserted budget passed.
case $class in
  reference) assert=reference ;;
  ci) assert=ci ;;
  *) assert=none ;;
esac
status=0
cargo xtask perf-report "$out" --assert "$assert" || status=$?
case $status in
  0 | 1 | 2) ;;
  *) environment "perf-report ended with exit $status (a failed build of xtask, or a crash)" ;;
esac
if ((failed)); then
  echo "run-scenarios: a launch failed (see its directory's exit and output.log)" >&2
  exit 1
fi
exit "$status"
