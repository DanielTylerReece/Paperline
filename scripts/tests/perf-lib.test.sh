#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Tests for scripts/perf/lib.sh and scripts/perf/run-scenarios.sh (Task F2d) that need no app, no container engine,
# no keyring and build nothing:
#   - pl_cpu_class and pl_ram_class against a fake sysfs tree and fake meminfo files (and the real ones' shape),
#     pl_build_class against fake CMake caches;
#   - pl_evict on a file that was just read: fincore reports nothing resident afterwards (SKIP without fincore, or
#     when the temporary directory is on a filesystem that keeps files in memory: set TMPDIR to a disk-backed one);
#     and, with stand-in functions, that ZFS and a fincore error fail closed;
#   - run-scenarios.sh's usage and environment errors: --help, each missing or invalid option, a used output
#     directory, a small library outside build-host, missing tools (a PATH without them), no display, a running
#     process named paperline;
#   - dry runs of the whole orchestration with stand-ins first on PATH (dbus-run-session, gnome-keyring-daemon,
#     busctl, sync, fincore, cargo, podman, heaptrack, heaptrack_print) and a stand-in app: the re-run inside a private
#     session bus, the throwaway keyring (the private bus's activation environment, ownership at start and before each
#     launch, its stop), the server's start and stop, the run order and directories, the write-back of each root,
#     one fresh copy of the prepared root per launch, the threaded render loop, eviction records, heaptrack's kept
#     analysis, run.toml, the perf-report call and the exit codes, and each failure path (a failed prepare, an
#     incomplete marks file, heaptrack's traces, heaptrack_print, perf-report outside 0-2);
#   - e2e.yml: no job-level always(); scenario-mem respects cancellation.
# Run: scripts/tests/perf-lib.test.sh
set -euo pipefail
here="$(cd "$(dirname "$0")/.." && pwd)"
root="$(cd "$here/.." && pwd)"
lib="$here/perf/lib.sh"
script="$here/perf/run-scenarios.sh"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
fail=0
pass() { echo "PASS $1"; }
bad() { echo "FAIL $1: $2"; fail=1; }
same() { # name, got, want
  if [[ "$2" == "$3" ]]; then pass "$1"; else bad "$1" "got '$2', want '$3'"; fi
}
has() { # name, file, fixed line that must be in it
  if grep -qxF -- "$3" "$2" 2>/dev/null; then pass "$1"; else bad "$1" "no line '$3' in ${2##*/}"; fi
}
check() { # name, expected exit, expected stderr fragment, command...
  local name="$1" want="$2" fragment="$3"
  shift 3
  local err status
  err="$("$@" 2>&1 >/dev/null)" && status=0 || status=$?
  if [[ "$status" != "$want" || "$err" != *"$fragment"* ]]; then
    bad "$name" "exit $status (want $want), stderr: $err"
  else
    pass "$name"
  fi
}

# shellcheck source=scripts/perf/lib.sh
source "$lib"

# --- class helpers ---------------------------------------------------------------------------------------------------
sys="$work/sys"
mkdir -p "$sys/devices/cpu_core"
same cpu-class-one-core-type "$(PL_PERF_SYSFS="$sys" pl_cpu_class)" "$(uname -m), $(nproc --all) logical cores"
mkdir -p "$sys/devices/cpu_atom"
same cpu-class-hybrid "$(PL_PERF_SYSFS="$sys" pl_cpu_class)" "$(uname -m), $(nproc --all) logical cores, hybrid P/E"
if [[ "$(pl_cpu_class)" =~ ^[^,]+,\ [0-9]+\ logical\ cores(,\ hybrid\ P/E)?$ ]]; then pass cpu-class-this-machine; else bad cpu-class-this-machine "$(pl_cpu_class)"; fi

ram() { printf 'MemTotal:       %s kB\nMemFree:        1 kB\n' "$1" > "$work/meminfo"; PL_PERF_MEMINFO="$work/meminfo" pl_ram_class; }
for c in "4194304:under 8 GiB" "7864319:under 8 GiB" "7864320:8-15 GiB" "16252927:8-15 GiB" "16252928:16-31 GiB" \
  "33030143:16-31 GiB" "33030144:32+ GiB"; do
  same "ram-class-${c%%:*}-kib" "$(ram "${c%%:*}")" "${c#*:}"
done
same ram-class-unreadable "$(PL_PERF_MEMINFO="$work/no-such-file" pl_ram_class)" "unknown"
case "$(pl_ram_class)" in
  "under 8 GiB" | "8-15 GiB" | "16-31 GiB" | "32+ GiB") pass ram-class-this-machine ;;
  *) bad ram-class-this-machine "$(pl_ram_class)" ;;
esac

mkdir -p "$work/build/app"
printf '#!/usr/bin/env bash\nexec "%s/stand-in-app" "$@"\n' "$work" > "$work/build/app/paperline"
chmod +x "$work/build/app/paperline"
printf 'CMAKE_BUILD_TYPE:STRING=RelWithDebInfo\nPAPERLINE_TEST_SEAMS:BOOL=ON\nPAPERLINE_PROFILING:STRING=OFF\n' > "$work/build/CMakeCache.txt"
same build-class "$(pl_build_class "$work/build/app/paperline")" "RelWithDebInfo, test seams, PAPERLINE_PROFILING=OFF"
mkdir -p "$work/other/app"
printf 'CMAKE_BUILD_TYPE:STRING=Release\nPAPERLINE_TEST_SEAMS:BOOL=OFF\nPAPERLINE_PROFILING:STRING=tsc\n' > "$work/other/app/CMakeCache.txt"
same build-class-next-to-the-app "$(pl_build_class "$work/other/app/paperline")" "Release, no test seams, PAPERLINE_PROFILING=tsc"
mkdir -p "$work/nocache/a/b/c"
same build-class-without-a-cache "$(pl_build_class "$work/nocache/a/b/c/paperline")" "unknown build"

# --- eviction --------------------------------------------------------------------------------------------------------
fstype=$(stat -f -c %T "$work")
if ! command -v fincore > /dev/null 2>&1; then
  echo "SKIP evict: fincore is missing (package util-linux)"
elif [[ "$fstype" == tmpfs || "$fstype" == ramfs ]]; then
  echo "SKIP evict: $work is on $fstype, which keeps files in memory (set TMPDIR to a disk-backed directory)"
else
  mkdir -p "$work/evict/sub"
  head -c 1048576 /dev/urandom > "$work/evict/sub/a"
  head -c 65536 /dev/urandom > "$work/evict/b"
  cat "$work/evict/sub/a" "$work/evict/b" > /dev/null
  resident() { fincore --bytes --noheadings --output RES "$1" | tr -d '[:space:]'; }
  before=$(resident "$work/evict/sub/a")
  if ((before > 0)); then pass evict-file-was-resident; else bad evict-file-was-resident "$before bytes"; fi
  same evict-prints-no-residue "$(pl_evict "$work/evict")" 0
  same evict-file-not-resident "$(resident "$work/evict/sub/a")" 0
  same evict-second-file-not-resident "$(resident "$work/evict/b")" 0
fi
# Both paths without a real fincore (fix round 1, review I5 and M1): a page-cache filesystem with nothing resident
# gives 0; a filesystem whose cache fincore cannot see (ZFS keeps file data in its ARC) and a fincore error both give
# a residue above 0, so the cold run is recorded as not evicted (fail closed), and ZFS is named on stderr.
mkdir -p "$work/evict-closed/sub"
: > "$work/evict-closed/sub/f"
ok_left=$(
  # shellcheck disable=SC2329 # called by pl_evict
  _pl_fstype() { echo ext2/ext3; }
  fincore() { echo 0; }
  pl_evict "$work/evict-closed" 2> /dev/null
)
same evict-page-cache-filesystem "$ok_left" 0
zfs_left=$(
  # shellcheck disable=SC2329 # called by pl_evict
  _pl_fstype() { echo zfs; }
  fincore() { echo 0; }
  pl_evict "$work/evict" "$work/evict-closed" 2> "$work/zfs.err"
)
if [[ $zfs_left =~ ^[0-9]+$ ]] && ((zfs_left > 0)) && grep -q "zfs" "$work/zfs.err"; then
  pass evict-fails-closed-on-zfs
else
  bad evict-fails-closed-on-zfs "residue '$zfs_left', stderr: $(cat "$work/zfs.err" 2> /dev/null)"
fi
error_left=$(
  # shellcheck disable=SC2329 # called by pl_evict
  _pl_fstype() { echo ext2/ext3; }
  fincore() { return 1; }
  pl_evict "$work/evict-closed" 2> /dev/null
)
if [[ $error_left =~ ^[0-9]+$ ]] && ((error_left > 0)); then
  pass evict-counts-a-fincore-error-as-resident
else
  bad evict-counts-a-fincore-error-as-resident "residue '$error_left'"
fi

# --- run-scenarios.sh: usage and environment errors ------------------------------------------------------------------
app="$work/build/app/paperline"
reflib="$work/reflib"
mkdir -p "$reflib/scenarios" "$work/reflib-no-secret/scenarios" "$work/reflib-no-idle/scenarios" "$work/reflib-small/scenarios"
# gen_library writes serde_json's pretty layout; the shape is all run-scenarios.sh reads.
printf '{\n  "schema": 1,\n  "shape": "reference",\n  "documents": 1004\n}\n' > "$reflib/manifest.json"
: > "$reflib/secret"
cp "$reflib/manifest.json" "$work/reflib-no-secret/manifest.json"
cp "$reflib/manifest.json" "$work/reflib-no-idle/manifest.json"
: > "$work/reflib-no-idle/secret"
printf '{\n  "schema": 1,\n  "shape": "small",\n  "documents": 12\n}\n' > "$work/reflib-small/manifest.json"
: > "$work/reflib-small/secret"
for s in pair prepare start interact idle mem; do
  echo '{}' > "$reflib/scenarios/$s.json"
  echo '{}' > "$work/reflib-small/scenarios/$s.json"
  [[ $s == idle ]] || echo '{}' > "$work/reflib-no-idle/scenarios/$s.json"
done
: > "$work/not-executable"
mkdir -p "$work/used"
: > "$work/used/results.toml"

check help 0 "" "$script" --help
help="$("$script" --help)"
if grep -qF "usage: scripts/perf/run-scenarios.sh --app <paperline> --reflib <dir> --out <dir>" <<< "$help"; then pass help-text; else bad help-text "$help"; fi
check no-app 2 "--app" "$script" --reflib "$reflib" --out "$work/o"
check app-not-executable 2 "--app" "$script" --app "$work/not-executable" --reflib "$reflib" --out "$work/o"
check no-reflib 2 "--reflib" "$script" --app "$app" --out "$work/o"
check reflib-without-secret 2 "manifest.json, secret and scenarios/" "$script" --app "$app" --reflib "$work/reflib-no-secret" --out "$work/o"
check no-out 2 "--out" "$script" --app "$app" --reflib "$reflib"
check out-not-empty 2 "new or empty" "$script" --app "$app" --reflib "$reflib" --out "$work/used"
check unknown-argument 2 "unknown argument: --fast" "$script" --fast
check option-without-value 2 "--runs needs a value" "$script" --app "$app" --runs
check bad-class 2 "--class" "$script" --app "$app" --reflib "$reflib" --out "$work/o" --class lab
for n in 0 abc 101; do
  check "bad-runs-$n" 2 "--runs" "$script" --app "$app" --reflib "$reflib" --out "$work/o" --runs "$n"
done
check bad-only 2 "--only" "$script" --app "$app" --reflib "$reflib" --out "$work/o" --only cold,bogus
check empty-only 2 "--only" "$script" --app "$app" --reflib "$reflib" --out "$work/o" --only ""
check bad-rhi 2 "--rhi" "$script" --app "$app" --reflib "$reflib" --out "$work/o" --rhi metal
check missing-scenario-file 2 "scenarios/idle.json" "$script" --app "$app" --reflib "$work/reflib-no-idle" --out "$work/o" --only idle
# Fix round 1 (review M6): the small library cannot pass interact and is far smaller than spec §14's, so only an
# informational build-host run may use it (a later dry run shows build-host accepts it).
for class in ci reference; do
  check "small-library-refused-for-$class" 2 "the reference library" "$script" --app "$app" --reflib "$work/reflib-small" --out "$work/o" --class "$class"
done

# Every tool missing: an empty PATH (the script itself needs only bash's builtins until the tool check).
mkdir -p "$work/empty-path"
for heap in --heaptrack ""; do
  err="$(env PATH="$work/empty-path" "$BASH" "$script" --app "$app" --reflib "$reflib" --out "$work/o" ${heap:+"$heap"} 2>&1 > /dev/null)" && status=0 || status=$?
  want="  sudo pacman -S --needed dbus systemd gnome-keyring util-linux procps-ng rustup podman${heap:+ heaptrack}"
  same "missing-tools${heap:+-heaptrack}-exit" "$status" 2
  same "missing-tools${heap:+-heaptrack}-pacman-line" "$(tail -n 1 <<< "$err")" "$want"
done

# Stand-ins, first on PATH. Each logs its call to $STUB_LOG.
stubs="$work/stubs"
mkdir -p "$stubs"
cat > "$stubs/dbus-run-session" << 'EOF'
#!/usr/bin/env bash
echo "dbus-run-session $*" >> "$STUB_LOG"
[[ $1 == -- ]] && shift
exec "$@"
EOF
cat > "$stubs/gnome-keyring-daemon" << 'EOF'
#!/usr/bin/env bash
echo "gnome-keyring-daemon $* | data=$XDG_DATA_HOME" >> "$STUB_LOG"
if [[ " $* " == *" --unlock "* ]]; then
  pw=$(cat)
  [[ "$pw" =~ ^[0-9a-f]{48}$ ]] && echo "unlock stdin: 48 hex characters" >> "$STUB_LOG"
fi
echo "GNOME_KEYRING_CONTROL=/stand-in"
EOF
# busctl: the bus driver's methods and the Secret Service's ReadAlias. The keyring's PID (GetConnectionUnixProcessID)
# is STUB_KEYRING_PID, else 1 (pid 1 is never stopped: it is not a gnome-keyring-daemon); STUB_NO_OWNER leaves the
# Secret Service name unowned; once the stand-in app has written "<STUB_LOG>.keyring-gone", the keyring is gone.
cat > "$stubs/busctl" << 'EOF'
#!/usr/bin/env bash
echo "busctl $*" >> "$STUB_LOG"
case " $* " in
  *" UpdateActivationEnvironment "*) exit 0 ;;
  *" GetNameOwner "*)
    [[ -z "${STUB_NO_OWNER:-}" && ! -e "$STUB_LOG.keyring-gone" ]] || exit 1
    echo 's ":1.7"'
    ;;
  *" GetConnectionUnixProcessID "*)
    [[ -z "${STUB_NO_OWNER:-}" && ! -e "$STUB_LOG.keyring-gone" ]] || exit 1
    echo "u ${STUB_KEYRING_PID:-1}"
    ;;
  *) echo "o \"${STUB_COLLECTION:-/org/freedesktop/secrets/collection/login}\"" ;;
esac
EOF
# sync: logged, so the order of write-backs and launches can be checked (review R-M2).
cat > "$stubs/sync" << 'EOF'
#!/usr/bin/env bash
echo "sync $*" >> "$STUB_LOG"
EOF
cat > "$stubs/fincore" << 'EOF'
#!/usr/bin/env bash
echo "${STUB_RESIDENT:-0}"
EOF
cat > "$stubs/cargo" << 'EOF'
#!/usr/bin/env bash
echo "cargo $* | cwd=$PWD" >> "$STUB_LOG"
case $1 in
  build) exit "${STUB_BUILD_EXIT:-0}" ;;
  run)
    if [[ -n "${STUB_SERVE_FAIL:-}" ]]; then echo "reflib-serve: the container did not start" >&2; exit 2; fi
    env_file=${!#}
    printf 'PAPERLINE_SCENARIO_SERVER=http://192.0.2.1:1\nPAPERLINE_SCENARIO_CODE=stand-in\n' > "$env_file"
    echo "reflib-serve: ready"
    cat > /dev/null
    echo "reflib-serve: stopped"
    ;;
  xtask) exit "${STUB_REPORT_EXIT:-0}" ;;
esac
EOF
printf '#!/usr/bin/env bash\nexit 0\n' > "$stubs/podman"
# heaptrack leaves STUB_TRACES traces (default 1); heaptrack_print fails with STUB_PRINT_FAIL, else writes the massif
# file and its summary to stdout.
cat > "$stubs/heaptrack" << 'EOF'
#!/usr/bin/env bash
echo "heaptrack $1 $2 $3" >> "$STUB_LOG"
mkdir -p "${3%/*}"
case ${STUB_TRACES:-1} in
  1) : > "$3.zst" ;;
  2) : > "$3.zst"; : > "$3.gz" ;;
esac
shift 3
exec "$@"
EOF
cat > "$stubs/heaptrack_print" << 'EOF'
#!/usr/bin/env bash
echo "heaptrack_print $*" >> "$STUB_LOG"
if [[ -n "${STUB_PRINT_FAIL:-}" ]]; then echo "heaptrack_print: cannot read the trace" >&2; exit 1; fi
echo "mem_heap_B=1" > "$3"
echo "PEAK MEMORY CONSUMERS"
echo "peak heap memory consumption: 1.00M after 2.000s"
EOF
# The app: logs what each launch sees, pairs in prepare, leaves "windows open" in mem, writes its result and marks.
cat > "$work/stand-in-app" << 'EOF'
#!/usr/bin/env bash
scenario=$2 dir=$4 name=${2##*/}
name=${name%.json}
paired=no windows=no
[[ -e "$XDG_DATA_HOME/paperline/paired" ]] && paired=yes
[[ -e "$XDG_STATE_HOME/paperline/open-windows" ]] && windows=yes
echo "app $name out=$dir marks=$PAPERLINE_PERF_MARKS data=$XDG_DATA_HOME state=$XDG_STATE_HOME paired=$paired windows=$windows server=$PAPERLINE_SCENARIO_SERVER file=$scenario loop=${QSG_RENDER_LOOP:-unset}" >> "$STUB_LOG"
if [[ $name == pair ]]; then mkdir -p "$XDG_DATA_HOME/paperline" && : > "$XDG_DATA_HOME/paperline/paired"; fi
if [[ $name == mem ]]; then mkdir -p "$XDG_STATE_HOME/paperline" && : > "$XDG_STATE_HOME/paperline/open-windows"; fi
echo '{"t":0,"m":"main","a":0}' > "$PAPERLINE_PERF_MARKS"
echo '{"schema":1,"ok":true}' > "$dir/result.json"
# main.cpp's line when perf_flush times out (index CA104): the run still exits 0.
[[ $name == "${STUB_INCOMPLETE:-none}" ]] && echo "paperline: PAPERLINE_PERF_MARKS: the marks file is incomplete" >&2
# The keyring daemon dying while this scenario runs (review R-M6).
[[ $name == "${STUB_KEYRING_GONE:-none}" ]] && : > "$STUB_LOG.keyring-gone"
[[ $name == "${STUB_FAIL:-none}" ]] && exit 3
exit 0
EOF
chmod +x "$stubs"/* "$work/stand-in-app"
standin() { env PATH="$stubs:$PATH" STUB_LOG="$1" DISPLAY=:99 "${@:2}"; }

check no-display 2 "no display" env -u DISPLAY -u WAYLAND_DISPLAY PATH="$stubs:$PATH" STUB_LOG="$work/unused" \
  "$script" --app "$app" --reflib "$reflib" --out "$work/o"
# A process named paperline: run-scenarios refuses (a running Paperline would answer the single-instance socket).
mkdir -p "$work/named"
cp "$(command -v sleep)" "$work/named/paperline"
"$work/named/paperline" 60 &
running=$!
for _ in $(seq 50); do pgrep -x paperline > /dev/null && break; sleep 0.1; done
if pgrep -x paperline > /dev/null; then
  check paperline-running 2 "close Paperline first" standin "$work/unused" "$script" --app "$app" --reflib "$reflib" --out "$work/o"
else
  echo "SKIP paperline-running: a copy of sleep named paperline did not keep running here"
fi
kill "$running" 2> /dev/null || true
wait "$running" 2> /dev/null || true
if [[ -e "$work/o" ]]; then bad errors-create-nothing "$work/o exists"; else pass errors-create-nothing; fi

# --- dry run 1: build-host class, 2 runs, every scenario and heaptrack -----------------------------------------------
log="$work/calls1"
out="$work/run1"
status=0
# A stand-in for the throwaway keyring daemon, which the bus names as the Secret Service's owner (review M9); and a
# render loop left set to basic in the shell, which measurement runs must not inherit (review I4).
cp "$(command -v sleep)" "$work/named/gnome-keyring-daemon" # comm: gnome-keyring-d, which the stop checks
"$work/named/gnome-keyring-daemon" 300 &
keyring_pid=$!
QSG_RENDER_LOOP=basic STUB_KEYRING_PID=$keyring_pid standin "$log" "$script" --app "$app" --reflib "$reflib" --out "$out" \
  --runs 2 --heaptrack > "$work/run1.out" 2> "$work/run1.err" || status=$?
same dry-run-exit "$status" 0
if kill -0 "$keyring_pid" 2> /dev/null; then
  bad keyring-daemon-stopped-at-exit "pid $keyring_pid still runs"
  kill "$keyring_pid" 2> /dev/null || true
else
  pass keyring-daemon-stopped-at-exit
fi
wait "$keyring_pid" 2> /dev/null || true
loops=$(grep '^app ' "$log" | sed -E 's/.* loop=//' | sort -u || true)
same launches-use-the-threaded-render-loop "$loops" threaded
if grep -q "QSG_RENDER_LOOP was basic" "$work/run1.err"; then pass render-loop-override-said; else bad render-loop-override-said "$(cat "$work/run1.err")"; fi
[[ "$status" == 0 ]] || { echo "--- stdout:"; cat "$work/run1.out"; echo "--- stderr:"; cat "$work/run1.err"; echo "--- calls:"; cat "$log" 2> /dev/null || true; }
dbus_line=$(grep -m1 '^dbus-run-session ' "$log" || true)
case "$dbus_line" in
  "dbus-run-session -- env PL_PERF_IN_SESSION=1 "*" $script --app $app --reflib $reflib --out $out --runs 2 --heaptrack")
    pass dry-run-reruns-in-a-private-session
    ;;
  *) bad dry-run-reruns-in-a-private-session "$dbus_line" ;;
esac
has keyring-unlock "$log" "gnome-keyring-daemon --unlock --components=secrets --control-directory=$out/keyring-control | data=$out/root/data"
has keyring-password-on-stdin "$log" "unlock stdin: 48 hex characters"
has keyring-start "$log" "gnome-keyring-daemon --start --components=secrets --control-directory=$out/keyring-control | data=$out/root/data"
has keyring-default-collection "$log" "busctl --user --auto-start=no call org.freedesktop.secrets /org/freedesktop/secrets org.freedesktop.Secret.Service ReadAlias s default"
# Review R-M6: before anything can be started on the private bus, its activation environment points at the run's
# folder, so a Secret Service started there (if the throwaway one died) never reads the user's data; and no bus call
# may start a service.
has activation-environment-is-the-run "$log" "busctl --user --auto-start=no call org.freedesktop.DBus /org/freedesktop/DBus org.freedesktop.DBus UpdateActivationEnvironment a{ss} 5 HOME $out/root XDG_DATA_HOME $out/root/data XDG_CONFIG_HOME $out/root/config XDG_CACHE_HOME $out/root/cache XDG_STATE_HOME $out/root/state"
first_activation=$(grep -n "UpdateActivationEnvironment" "$log" | head -n 1 | cut -d: -f1 || true)
first_keyring=$(grep -n "^gnome-keyring-daemon " "$log" | head -n 1 | cut -d: -f1 || true)
if [[ -n $first_activation && -n $first_keyring ]] && ((first_activation < first_keyring)); then
  pass activation-environment-before-the-keyring
else
  bad activation-environment-before-the-keyring "lines $first_activation and $first_keyring"
fi
bus_calls=$(grep '^busctl ' "$log" || true)
if grep -qv -- '--auto-start=no' <<< "$bus_calls"; then bad no-bus-call-starts-a-service "$bus_calls"; else pass no-bus-call-starts-a-service; fi
has server-built-first "$log" "cargo build --locked --release -p pl-testkit --example reflib_serve | cwd=$root"
has server-started "$log" "cargo run --locked --release -p pl-testkit --example reflib_serve -- $reflib $out/serve.env | cwd=$root"
if grep -qx "reflib-serve: stopped" "$out/serve.log" 2> /dev/null; then pass server-stopped-at-exit; else bad server-stopped-at-exit "$(cat "$out/serve.log" 2> /dev/null)"; fi
same serve-env-private "$(stat -c %a "$out/serve.env" 2> /dev/null || echo none)" 600
# The launches, in order: scenario, output directory, data root, paired, windows left open.
got=$(grep '^app ' "$log" | sed -E 's/^app ([^ ]+) out=([^ ]+) marks=([^ ]+) data=([^ ]+) state=[^ ]+ paired=([^ ]+) windows=([^ ]+) .*/\1 \2 \3 \4 \5 \6/' | sed "s#$out/##g" || true)
want="pair pair pair/marks.jsonl root/data no no
prepare prepare prepare/marks.jsonl root/data yes no
start cold/1 cold/1/marks.jsonl roots/cold-1/data yes no
start cold/2 cold/2/marks.jsonl roots/cold-2/data yes no
start warm/0 warm/0/marks.jsonl roots/warm-0/data yes no
start warm/1 warm/1/marks.jsonl roots/warm-1/data yes no
start warm/2 warm/2/marks.jsonl roots/warm-2/data yes no
interact interact/1 interact/1/marks.jsonl roots/interact-1/data yes no
interact interact/2 interact/2/marks.jsonl roots/interact-2/data yes no
idle idle/1 idle/1/marks.jsonl roots/idle-1/data yes no
mem mem/1 mem/1/marks.jsonl roots/mem-1/data yes no
mem mem-heaptrack/1 mem-heaptrack/1/marks.jsonl roots/mem-heaptrack-1/data yes no"
same dry-run-launch-order-and-fresh-roots "$got" "$want"
# Review R-M2: each fresh root is written back before its launch (and a cold root again, with the app's directory,
# by pl_evict), so no launch is timed while the copy's dirty pages drain.
syncs=$(grep -E '^(sync |app )' "$log" | sed -E 's/^app [^ ]+ out=([^ ]+) .*/app \1/' | sed "s#$out/##g" || true)
want_syncs="app pair
app prepare
sync -f -- roots/cold-1
sync -f -- $work/build/app roots/cold-1
app cold/1
sync -f -- roots/cold-2
sync -f -- $work/build/app roots/cold-2
app cold/2
sync -f -- roots/warm-0
app warm/0
sync -f -- roots/warm-1
app warm/1
sync -f -- roots/warm-2
app warm/2
sync -f -- roots/interact-1
app interact/1
sync -f -- roots/interact-2
app interact/2
sync -f -- roots/idle-1
app idle/1
sync -f -- roots/mem-1
app mem/1
sync -f -- roots/mem-heaptrack-1
app mem-heaptrack/1"
same fresh-roots-are-written-back-before-each-launch "$syncs" "$want_syncs"
apps=$(grep '^app ' "$log" || true)
if grep -qv " server=http://192.0.2.1:1 file=$reflib/scenarios/" <<< "$apps"; then bad launches-see-the-server "$apps"; else pass launches-see-the-server; fi
same cold-runs-evicted "$(cat "$out/cold/1/evicted" "$out/cold/2/evicted" 2> /dev/null | tr '\n' ' ')" "yes yes "
same launch-exit-codes "$(cat "$out"/{pair,prepare,cold/1,cold/2,warm/0,warm/1,warm/2,interact/1,interact/2,idle/1,mem/1,mem-heaptrack/1}/exit 2> /dev/null | tr -d '\n')" "000000000000"
has heaptrack-wraps-mem "$log" "heaptrack --record-only -o $out/mem-heaptrack/1/heaptrack"
has massif-written "$log" "heaptrack_print --peak-limit=40 -M $out/mem-heaptrack/1/heaptrack.massif $out/mem-heaptrack/1/heaptrack.zst"
# Review I6 and M12: heaptrack_print's analysis is kept (CI uploads it) and its exact peak line reaches the log.
has heaptrack-analysis-kept "$out/mem-heaptrack/1/heaptrack_print.txt" "peak heap memory consumption: 1.00M after 2.000s"
has heaptrack-peak-in-the-log "$work/run1.out" "run-scenarios: heaptrack: peak heap memory consumption: 1.00M after 2.000s"
for line in 'schema = 1' 'class = "build-host"' 'runs = 2' 'rhi = "default"' 'render_loop = "threaded"' \
  'build = "RelWithDebInfo, test seams, PAPERLINE_PROFILING=OFF"' "cpu_class = \"$(pl_cpu_class)\"" "ram_class = \"$(pl_ram_class)\""; do
  has "run-toml: $line" "$out/run.toml" "$line"
done
if grep -qE '^date = "[0-9]{4}-[0-9]{2}-[0-9]{2}"$' "$out/run.toml" && grep -qE '^commit = "([0-9a-f]{40}|unknown)"$' "$out/run.toml"; then
  pass run-toml-date-and-commit
else
  bad run-toml-date-and-commit "$(cat "$out/run.toml" 2> /dev/null)"
fi
same run-toml-nothing-else "$(grep -c . "$out/run.toml" 2> /dev/null || echo 0)" 10
has report-last "$log" "cargo xtask perf-report $out --assert none | cwd=$root"
# The report is the last thing the run starts; only the exit trap's keyring lookup comes after it.
same report-is-the-last-call "$(grep -v '^busctl .* GetConnectionUnixProcessID ' "$log" | tail -n 1)" \
  "cargo xtask perf-report $out --assert none | cwd=$root"
same keyring-stopped-after-the-report "$(tail -n 1 "$log")" \
  "busctl --user --auto-start=no call org.freedesktop.DBus /org/freedesktop/DBus org.freedesktop.DBus GetConnectionUnixProcessID s org.freedesktop.secrets"

# --- dry run 2: ci class, idle and mem only, idle fails: the report still runs, the run exits 1 -----------------------
log="$work/calls2"
out="$work/run2"
status=0
STUB_FAIL=idle standin "$log" "$script" --app "$app" --reflib "$reflib" --out "$out" --class ci --only idle,mem --rhi opengl \
  > /dev/null 2> "$work/run2.err" || status=$?
same failed-launch-exits-1 "$status" 1
same ci-launches "$(grep '^app ' "$log" | cut -d' ' -f2,3 | sed "s#$out/##g" | tr '\n' ';')" "pair out=pair;prepare out=prepare;idle out=idle/1;mem out=mem/1;"
same failed-launch-exit-recorded "$(cat "$out/idle/1/exit" 2> /dev/null)" 3
has ci-report-asserts-ci "$log" "cargo xtask perf-report $out --assert ci | cwd=$root"
has ci-one-run "$out/run.toml" "runs = 1"
has ci-rhi "$out/run.toml" 'rhi = "opengl"'

# --- dry run 3: reference class, cold only, eviction does not hold, the report fails --------------------------------
log="$work/calls3"
out="$work/run3"
status=0
STUB_RESIDENT=4096 STUB_REPORT_EXIT=1 standin "$log" "$script" --app "$app" --reflib "$reflib" --out "$out" --class reference \
  --only cold --runs 1 > /dev/null 2> "$work/run3.err" || status=$?
same report-failure-is-the-exit "$status" 1
same unevicted-cold-run-recorded "$(cat "$out/cold/1/evicted" 2> /dev/null)" no
has reference-report-asserts-reference "$log" "cargo xtask perf-report $out --assert reference | cwd=$root"

# --- fix round 1: the failure paths review M13 named, the small library on build-host, an incomplete marks file -----
# dry <name> <expected exit> <stderr fragment> [VAR=value...] -- <run-scenarios options>: one stand-in run.
dry() {
  local name=$1 want=$2 fragment=$3 status=0
  shift 3
  local vars=()
  while [[ $1 != -- ]]; do
    vars+=("$1")
    shift
  done
  shift
  env "${vars[@]}" PATH="$stubs:$PATH" STUB_LOG="$work/calls-$name" DISPLAY=:99 "$script" --app "$app" --out "$work/run-$name" "$@" \
    > "$work/run-$name.out" 2> "$work/run-$name.err" || status=$?
  if [[ $status != "$want" ]] || ! grep -qF -- "$fragment" "$work/run-$name.err" "$work/run-$name.out"; then
    bad "$name" "exit $status (want $want), no '$fragment' in: $(cat "$work/run-$name.err")"
  else
    pass "$name"
  fi
}
dry small-library-on-build-host 0 "run-scenarios: cold 1: exit 0" -- --reflib "$work/reflib-small" --only cold --runs 1
dry incomplete-marks-fail-the-run 1 "run-scenarios: mem: the marks file is incomplete" STUB_INCOMPLETE=mem -- \
  --reflib "$reflib" --only mem
dry failed-prepare-launches-nothing-else 1 "prepare failed, so nothing else is launched" STUB_FAIL=prepare -- \
  --reflib "$reflib" --only cold,idle --runs 1
same failed-prepare-launches "$(grep -c '^app ' "$work/calls-failed-prepare-launches-nothing-else" || true)" 2
has failed-prepare-still-reports "$work/calls-failed-prepare-launches-nothing-else" \
  "cargo xtask perf-report $work/run-failed-prepare-launches-nothing-else --assert none | cwd=$root"
# A failed pairing launch stops the run before prepare (CI's second run: prepare must start paired).
dry failed-pair-launches-nothing-else 1 "pair failed, so nothing else is launched" STUB_FAIL=pair -- \
  --reflib "$reflib" --only cold --runs 1
same failed-pair-launches "$(grep -c '^app ' "$work/calls-failed-pair-launches-nothing-else" || true)" 1
dry heaptrack-without-a-trace 1 "heaptrack left 0 traces" STUB_TRACES=0 -- --reflib "$reflib" --only mem --heaptrack
dry heaptrack-with-two-traces 1 "heaptrack left 2 traces" STUB_TRACES=2 -- --reflib "$reflib" --only mem --heaptrack
dry heaptrack-print-fails 1 "heaptrack_print failed" STUB_PRINT_FAIL=1 -- --reflib "$reflib" --only mem --heaptrack
# Review M10: perf-report answering anything but 0, 1 or 2 (a panic, a failed build of xtask) is an error, exit 2.
dry report-exit-101-is-an-error 2 "perf-report ended with exit 101" STUB_REPORT_EXIT=101 -- --reflib "$reflib" --only mem
# Review R-M6: a Secret Service name the throwaway keyring does not own is never called (nothing is started in its
# place), and a keyring that dies mid-run stops the run at the next launch, exit 2.
dry keyring-without-an-owner 2 "the throwaway keyring did not start" STUB_NO_OWNER=1 -- --reflib "$reflib" --only mem
if grep -q "ReadAlias" "$work/calls-keyring-without-an-owner"; then
  bad keyring-unowned-name-never-called "$(cat "$work/calls-keyring-without-an-owner")"
else
  pass keyring-unowned-name-never-called
fi
dry keyring-gone-mid-run 2 "the throwaway keyring stopped during the run" STUB_KEYRING_GONE=idle -- \
  --reflib "$reflib" --only idle,mem
same keyring-gone-launches-nothing-more "$(grep '^app ' "$work/calls-keyring-gone-mid-run" | cut -d' ' -f2 | tr '\n' ' ' || true)" \
  "pair prepare idle "

# --- e2e.yml (review I1, index CA111): no job-level always(), which keeps a superseded run's job alive through
# cancel-in-progress; scenario-mem runs when its gate was skipped (schedule, manual run) through !cancelled().
workflow="$root/.github/workflows/e2e.yml"
if grep -nE '^    if: .*always\(\)' "$workflow" > "$work/always.txt"; then
  bad no-job-level-always "$(cat "$work/always.txt")"
else
  pass no-job-level-always
fi
mem_if=$(awk '/^  scenario-mem:/ { job = 1; next } job && /^    if: / { sub(/^    if: /, ""); print; exit }' "$workflow")
same scenario-mem-respects-cancellation "$mem_if" \
  "\${{ !cancelled() && (github.event_name == 'schedule' || github.event_name == 'workflow_dispatch' || needs.scenario-paths.outputs.changed == 'true') }}"

# --- environment errors once inside the session ---------------------------------------------------------------------
check keyring-without-default-collection 2 "the throwaway keyring did not start" \
  env STUB_COLLECTION=/ PATH="$stubs:$PATH" STUB_LOG="$work/calls4" DISPLAY=:99 "$script" --app "$app" --reflib "$reflib" --out "$work/run4"
if grep -q '^cargo ' "$work/calls4" 2> /dev/null; then bad keyring-failure-starts-no-server "$(cat "$work/calls4")"; else pass keyring-failure-starts-no-server; fi
check server-not-ready 2 "the reference server stopped before it was ready" \
  env STUB_SERVE_FAIL=1 PATH="$stubs:$PATH" STUB_LOG="$work/calls5" DISPLAY=:99 "$script" --app "$app" --reflib "$reflib" --out "$work/run5"
if grep -q '^app ' "$work/calls5" 2> /dev/null; then bad server-failure-launches-nothing "$(cat "$work/calls5")"; else pass server-failure-launches-nothing; fi
check server-build-fails 2 "the reference server did not build" \
  env STUB_BUILD_EXIT=101 PATH="$stubs:$PATH" STUB_LOG="$work/calls6" DISPLAY=:99 "$script" --app "$app" --reflib "$reflib" --out "$work/run6"
exit "$fail"
