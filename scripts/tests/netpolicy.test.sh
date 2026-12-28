#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Tests scripts/netpolicy/inside.sh and rules.nft.in in real network namespaces with the real bridge (Task F3b):
#   usage            a bad call exits 2 before any network command (inside.sh, and paired.sh's launch() line)
#   host-refused     a run outside a fresh namespace (one with routes) exits 1 and changes nothing
#   extra-down-link  a fresh namespace holding another interface that is down (the kernel's fallback tunnel devices)
#                    is accepted
#   records-refused  TCP to 192.0.2.1:443, a UDP datagram to 192.0.2.2:53, TCP to [2001:db8::1]:443 and a UDP datagram
#                    to [2001:db8::2]:53 are recorded (seen4, seen6) and refused, each fails at once (no retries) and
#                    counts one refused packet: 4 (2 on a kernel without IPv6, where the IPv6 attempts are left out)
#   lan              the namespace's LAN (pl0, 192.0.2.10/24, an Ethernet-type link in its own sysfs): a SYN to
#                    192.0.2.20:22, as a tablet scan would send, is recorded and refused
#   non-tcp-udp      a ping to 127.0.0.2 counts one refused packet and is recorded nowhere (skipped without ping)
#   untracked        a datagram conntrack does not track (a notrack rule), to 192.0.2.4 and to [2001:db8::4], is counted
#                    and dropped by the final rules: 2 (1 without IPv6)
#   allowed          a connection to the server's port crosses to the bridge's outside end, unrecorded, 0 refused
#   clean            `true`: no elements, 0 refused
#   status           the command's exit status is inside.sh's, and the results are still written
#   caller-sysfs     after every run, this namespace's /sys/class/net lists what it did before (inside.sh mounts its
#                    sysfs in a mount namespace of its own)
#   paired           paired.sh with a stub app on a private bus: two launches without --data-root (the pairing scenario
#                    into <out>/pair, then launch()'s into <out>), HOME and XDG_RUNTIME_DIR under the root, the Secret
#                    Service owned during both and released afterwards; a failing first launch's status comes back and
#                    the second never runs (skipped without dbus-run-session, busctl or gnome-keyring-daemon)
# Each run's outside end (ns_bridge outside) forwards to 127.0.0.1:1 on the host, where nothing listens: the test counts
# the connections that crossed the namespace and serves none. Needs unshare, ip, nft, timeout, the dummy link driver and
# either root (unshare --net, as in CI) or unprivileged user namespaces (unshare --user --map-root-user --net); builds
# nothing. Run: scripts/tests/netpolicy.test.sh [<ns_bridge binary>]
# (default <CARGO_TARGET_DIR, else repo/target>/debug/examples/ns_bridge, from cargo build -p pl-testkit --example ns_bridge;
# a relative CARGO_TARGET_DIR is the repository's, as for the Rust test)
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
inside=$root/scripts/netpolicy/inside.sh
paired=$root/scripts/netpolicy/paired.sh
rules=$root/scripts/netpolicy/rules.nft.in
target=${CARGO_TARGET_DIR:-$root/target}
[[ "$target" == /* ]] || target=$root/$target
bridge=${1:-$target/debug/examples/ns_bridge}
port=47011 # the server's port inside the namespaces
fail=0
pass() { echo "PASS $1"; }
failed() {
  echo "FAIL $1: $2"
  fail=1
}

work=$(mktemp -d)
outside_pid=""
# shellcheck disable=SC2329 # invoked by trap EXIT
cleanup() {
  if [[ -n "$outside_pid" ]]; then kill "$outside_pid" 2> /dev/null || true; fi
  rm -rf "$work"
}
trap cleanup EXIT

# Usage errors come before any network command, so these run in this namespace.
# usage_case <name> <command...>: the command exits 2.
usage_case() {
  local name=$1 status=0
  shift
  "$@" > /dev/null 2>&1 || status=$?
  if ((status == 2)); then pass "$name"; else failed "$name" "exit $status (want 2)"; fi
}
usage_case usage-args "$inside" a b c d e f
usage_case usage-port "$inside" /bin/true "$work/s" 0 "$rules" "$work" -- true
usage_case usage-paired-args "$paired" --scenario "$work/s.json"
usage_case usage-paired-app env -u PAPERLINE_NETPOLICY_APP "$paired" --data-root "$work" --scenario "$work/s.json" --scenario-out "$work"

[[ -x "$bridge" ]] || {
  echo "FAIL setup: no ns_bridge at $bridge (cargo build -p pl-testkit --example ns_bridge)"
  exit 1
}
for tool in unshare ip nft timeout; do
  command -v "$tool" > /dev/null || {
    echo "FAIL setup: $tool is missing"
    exit 1
  }
done
if (($(id -u) == 0)); then ns=(unshare --net); else ns=(unshare --user --map-root-user --net); fi
# What this namespace's sysfs shows, for caller-sysfs: a sysfs mounted over the caller's /sys would change it.
sys_before=$(ls /sys/class/net)

# This namespace has routes (else the check proves nothing): inside.sh must refuse it before touching anything.
routes_before=$(ip route show table all)
if [[ -z "$routes_before" ]]; then
  echo "SKIP host-refused: this namespace has no routes, so the refusal cannot be shown here"
else
  mkdir -p "$work/host"
  status=0
  err=$("$inside" "$bridge" "$work/host/sock" "$port" "$rules" "$work/host" -- true 2>&1 > /dev/null) || status=$?
  if ((status == 1)) && [[ "$err" == *"not a fresh network namespace"* && "$(ip route show table all)" == "$routes_before" ]]; then
    pass host-refused
  else
    failed host-refused "exit $status (want 1), stderr: $err"
  fi
fi

# run_case <name> <bash command> [<setup>]: one namespace with its own bridge and results under $work/<name>; <setup>
# runs in the new namespace before inside.sh. Sets status (inside.sh's exit), elapsed_ms and crossed (the connections
# the outside end counted). The fifo's write end is closed in everything the namespace runs, so nothing left behind
# there can keep the outside end from seeing the end of its stdin.
run_case() {
  local dir=$work/$1 ctl start setup=${3:-true}
  mkdir -p "$dir/results"
  mkfifo "$dir/ctl"
  "$bridge" outside --unix "$dir/sock" --to 127.0.0.1:1 < "$dir/ctl" > "$dir/outside.out" 2> "$dir/outside.err" &
  outside_pid=$!
  exec {ctl}> "$dir/ctl"
  for _ in $(seq 1 100); do
    [[ -S "$dir/sock" ]] && break
    sleep 0.05
  done
  start=$(date +%s%N)
  status=0
  timeout 60 "${ns[@]}" bash -c "$setup && exec \"\$@\"" netpolicy-setup \
    "$inside" "$bridge" "$dir/sock" "$port" "$rules" "$dir/results" -- bash -c "$2" \
    > "$dir/inside.out" 2>&1 {ctl}>&- || status=$?
  elapsed_ms=$((($(date +%s%N) - start) / 1000000))
  exec {ctl}>&-
  wait "$outside_pid" || true
  outside_pid=""
  crossed=$(sed -n 's/^ns-bridge: \([0-9][0-9]*\) connections$/\1/p' "$dir/outside.out")
}

# why <name>: the run's own output, for a failure line.
why() { tr '\n' ' ' < "$work/$1/inside.out"; }
# listed <name>: the run's recorded sets and counter, for a failure line.
listed() { cat "$work/$1/results/seen4" "$work/$1/results/seen6" "$work/$1/results/refused" 2> /dev/null | tr '\n' ' '; }
# clean_refusal <name> <packets>: the run exited 0, recorded nothing and counted <packets> refused packets.
clean_refusal() {
  local r=$work/$1/results
  if ((status != 0)); then
    failed "$1" "inside.sh exit $status: $(why "$1")"
  elif grep -q elements "$r/seen4" "$r/seen6"; then
    failed "$1" "an element was recorded: $(listed "$1")"
  elif ! grep -q "packets $2 " "$r/refused"; then
    failed "$1" "refused is not $2 packets: $(listed "$1")"
  else
    pass "$1"
  fi
}

run_case extra-down-link 'true' 'ip link add pl9 type dummy'
clean_refusal extra-down-link 0

# A kernel without IPv6 has no /proc/sys/net/ipv6 and refuses IPv6 sockets outright: nothing to record there.
attempts='exec 3<>/dev/tcp/192.0.2.1/443 || true; exec 4<>/dev/udp/192.0.2.2/53 && printf x >&4 || true'
want_refused=2
if [[ -e /proc/sys/net/ipv6 ]]; then
  attempts+='; exec 5<>/dev/tcp/2001:db8::1/443 || true; exec 6<>/dev/udp/2001:db8::2/53 && printf x >&6 || true'
  want_refused=4
else
  echo "NOTE records-refused: this kernel has no IPv6; the IPv6 attempts are left out"
fi
run_case records-refused "$attempts"
r=$work/records-refused/results
if ((status != 0)); then
  failed records-refused "inside.sh exit $status after ${elapsed_ms} ms: $(why records-refused)"
elif ! grep -qF '192.0.2.1 . tcp . 443' "$r/seen4" || ! grep -qF '192.0.2.2 . udp . 53' "$r/seen4"; then
  failed records-refused "seen4 lacks an attempt: $(tr '\n' ' ' < "$r/seen4")"
elif ((want_refused == 4)) && { ! grep -qF '2001:db8::1 . tcp . 443' "$r/seen6" || ! grep -qF '2001:db8::2 . udp . 53' "$r/seen6"; }; then
  failed records-refused "seen6 lacks an attempt: $(tr '\n' ' ' < "$r/seen6")"
elif ! grep -q "packets $want_refused " "$r/refused"; then
  failed records-refused "refused is not $want_refused packets: $(tr '\n' ' ' < "$r/refused")"
elif ((elapsed_ms >= 10000)); then
  failed records-refused "took ${elapsed_ms} ms: a refused attempt was retried instead of failing at once"
else
  pass records-refused
fi

# pl0 must be in this namespace's own sysfs as an Ethernet-type link (type 1), or the product's scan would skip it.
# shellcheck disable=SC2016 # the command is expanded by the bash inside the namespace
run_case lan '[ "$(cat /sys/class/net/pl0/type)" = 1 ] || { echo "pl0 is not an Ethernet link in this sysfs"; exit 9; }; exec 3<>/dev/tcp/192.0.2.20/22 || true'
r=$work/lan/results
if ((status != 0)); then
  failed lan "inside.sh exit $status: $(why lan)"
elif ! grep -qF '192.0.2.20 . tcp . 22' "$r/seen4" || ! grep -q 'packets 1 ' "$r/refused"; then
  failed lan "the LAN attempt was not recorded and refused once: $(listed lan)"
elif ((elapsed_ms >= 10000)); then
  failed lan "took ${elapsed_ms} ms: the LAN attempt was retried instead of failing at once"
else
  pass lan
fi

if command -v ping > /dev/null; then
  run_case non-tcp-udp 'ping -c 1 -W 1 127.0.0.2 > /dev/null 2>&1 || true'
  clean_refusal non-tcp-udp 1
else
  echo "SKIP non-tcp-udp: ping is missing"
fi

# The datagrams are untracked, so no recording rule (ct state new) sees them; only the final rules (one per family) can
# count them.
untracked='nft add table inet pltest && nft add chain inet pltest raw "{ type filter hook output priority raw; }" && nft add rule inet pltest raw ip daddr 192.0.2.4 notrack && { exec 7<>/dev/udp/192.0.2.4/9 && printf x >&7 || true; }'
want_untracked=1
if [[ -e /proc/sys/net/ipv6 ]]; then
  untracked+=' && nft add rule inet pltest raw ip6 daddr 2001:db8::4 notrack && { exec 8<>/dev/udp/2001:db8::4/9 && printf x >&8 || true; }'
  want_untracked=2
fi
run_case untracked "$untracked"
clean_refusal untracked "$want_untracked"

# The client reads to the end: it ends only after the bridge's outside end has accepted (and dropped) the connection.
run_case allowed "exec 3<>/dev/tcp/127.0.0.1/$port && timeout 10 cat <&3 > /dev/null"
r=$work/allowed/results
if ((status != 0)); then
  failed allowed "inside.sh exit $status: $(why allowed)"
elif grep -q elements "$r/seen4" "$r/seen6" || ! grep -q 'packets 0 ' "$r/refused"; then
  failed allowed "the allowed connection was recorded or refused: $(listed allowed)"
elif [[ -z "$crossed" ]] || ((crossed < 1)); then
  failed allowed "the outside end counted ${crossed:-no} connections: $(tr '\n' ' ' < "$work/allowed/outside.err")"
else
  pass allowed
fi

run_case clean 'true'
clean_refusal clean 0

run_case status 'exit 7'
if ((status == 7)) && grep -q 'packets 0 ' "$work/status/results/refused"; then
  pass status
else
  failed status "inside.sh exit $status (want 7), results: $(listed status)"
fi

sys_after=$(ls /sys/class/net)
if [[ "$sys_after" == "$sys_before" ]]; then
  pass caller-sysfs
else
  failed caller-sysfs "/sys/class/net lists $(tr '\n' ' ' <<< "$sys_after")instead of $(tr '\n' ' ' <<< "$sys_before")"
fi

# paired.sh needs no network namespace, only a private bus and the keyring. The stub app logs one line per launch: its
# arguments, HOME, XDG_RUNTIME_DIR and whether the Secret Service had an owner; the first launch exits STUB_EXIT.
missing=""
for tool in dbus-run-session busctl gnome-keyring-daemon; do
  command -v "$tool" > /dev/null || missing+=" $tool"
done
if [[ -n "$missing" ]]; then
  echo "SKIP paired: missing$missing"
else
  stub=$work/stub-app
  cat > "$stub" << 'EOF'
#!/usr/bin/env bash
set -u
n=$(($(wc -l < "$STUB_LOG") + 1)) owner=no
if busctl --user --auto-start=no call org.freedesktop.DBus /org/freedesktop/DBus org.freedesktop.DBus \
  NameHasOwner s org.freedesktop.secrets 2> /dev/null | grep -qx 'b true'; then owner=yes; fi
printf '%s|HOME=%s|RUNTIME=%s|secrets=%s\n' "$*" "$HOME" "$XDG_RUNTIME_DIR" "$owner" >> "$STUB_LOG"
if ((n == 1)); then exit "$STUB_EXIT"; fi
EOF
  chmod +x "$stub"
  # After paired.sh, on the same bus: "released" once nothing owns the Secret Service (within 5 s), else "still owned".
  # shellcheck disable=SC2016 # expanded by the bash on the private bus
  after='"$@"; rc=$?
for _ in $(seq 1 50); do
  if busctl --user --auto-start=no call org.freedesktop.DBus /org/freedesktop/DBus org.freedesktop.DBus \
    NameHasOwner s org.freedesktop.secrets | grep -qx "b false"; then echo released; exit "$rc"; fi
  sleep 0.1
done
echo "still owned"; exit "$rc"'
  # paired_case <name> <first launch's exit>: paired.sh with launch()'s command line on a private bus. Sets status
  # (paired.sh's exit), dir and calls (the stub's lines).
  paired_case() {
    dir=$work/$1
    mkdir -p "$dir/root/out"
    echo '{}' > "$dir/pair.json"
    echo '{}' > "$dir/scenario.json"
    : > "$dir/calls"
    status=0
    STUB_LOG=$dir/calls STUB_EXIT=$2 PAPERLINE_NETPOLICY_APP=$stub PAPERLINE_NETPOLICY_PAIR=$dir/pair.json \
      timeout 60 dbus-run-session -- bash -c "$after" paired-after "$paired" --data-root "$dir/root" \
      --scenario "$dir/scenario.json" --scenario-out "$dir/root/out" > "$dir/out" 2>&1 || status=$?
    mapfile -t calls < "$dir/calls"
  }
  paired_case paired 0
  r=$dir/root
  want1="--scenario $dir/pair.json --scenario-out $r/out/pair|HOME=$r|RUNTIME=$r/runtime|secrets=yes"
  want2="--scenario $dir/scenario.json --scenario-out $r/out|HOME=$r|RUNTIME=$r/runtime|secrets=yes"
  if ((status != 0)); then
    failed paired "exit $status (want 0): $(tr '\n' ' ' < "$dir/out")"
  elif ((${#calls[@]} != 2)) || [[ "${calls[0]}" != "$want1" || "${calls[1]}" != "$want2" ]]; then
    failed paired "the launches were not the pairing one, then the scenario's: $(tr '\n' ' ' < "$dir/calls")"
  elif ! grep -qx released "$dir/out"; then
    failed paired "the keyring daemon still owns the Secret Service after paired.sh: $(tr '\n' ' ' < "$dir/out")"
  else
    pass paired
  fi
  paired_case paired-first-fails 5
  if ((status != 5)) || ((${#calls[@]} != 1)); then
    failed paired-first-fails "exit $status (want 5) after ${#calls[@]} launches (want 1): $(tr '\n' ' ' < "$dir/out")"
  elif ! grep -q 'netpolicy-paired: the pairing launch exited 5' "$dir/out" || ! grep -qx released "$dir/out"; then
    failed paired-first-fails "no message, or the keyring daemon was left running: $(tr '\n' ' ' < "$dir/out")"
  else
    pass paired-first-fails
  fi
fi

exit "$fail"
