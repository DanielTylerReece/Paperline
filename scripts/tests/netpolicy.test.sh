#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Tests scripts/netpolicy/inside.sh and rules.nft.in in real network namespaces with the real bridge (Task F3b):
#   usage            a bad call exits 2 before any network command
#   host-refused     a run outside a fresh namespace (one with interfaces besides lo) exits 1 and changes nothing
#   records-refused  TCP to 192.0.2.1:443, a UDP datagram to 192.0.2.2:53 and TCP to [2001:db8::1]:443 are recorded
#                    (seen4, seen6) and refused, each fails at once (no retries) and counts one refused packet: 3
#                    (2 on a kernel without IPv6, where the IPv6 attempt is left out)
#   allowed          a connection to the server's port crosses to the bridge's outside end, unrecorded, 0 refused
#   clean            `true`: no elements, 0 refused
#   status           the command's exit status is inside.sh's, and the results are still written
# Each run's outside end (ns_bridge outside) forwards to 127.0.0.1:1 on the host, where nothing listens: the test counts
# the connections that crossed the namespace and serves none. Needs unshare, ip, nft, timeout and either root
# (unshare --net, as in CI) or unprivileged user namespaces (unshare --user --map-root-user --net); builds nothing.
# Run: scripts/tests/netpolicy.test.sh [<ns_bridge binary>]
# (default <CARGO_TARGET_DIR, else repo/target>/debug/examples/ns_bridge, from cargo build -p pl-testkit --example ns_bridge)
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
inside=$root/scripts/netpolicy/inside.sh
rules=$root/scripts/netpolicy/rules.nft.in
bridge=${1:-${CARGO_TARGET_DIR:-$root/target}/debug/examples/ns_bridge}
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
status=0
"$inside" a b c d e f > /dev/null 2>&1 || status=$?
if ((status == 2)); then pass usage-args; else failed usage-args "exit $status (want 2)"; fi
status=0
"$inside" /bin/true "$work/s" 0 "$rules" "$work" -- true > /dev/null 2>&1 || status=$?
if ((status == 2)); then pass usage-port; else failed usage-port "exit $status (want 2)"; fi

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

# This namespace has more than lo (else the check proves nothing): inside.sh must refuse it before touching anything.
links_before=$(ip -o link show)
routes_before=$(ip route show)
if [[ "$links_before" != *$'\n'* ]]; then
  echo "SKIP host-refused: this namespace has only lo, so the refusal cannot be shown here"
else
  mkdir -p "$work/host"
  status=0
  err=$("$inside" "$bridge" "$work/host/sock" "$port" "$rules" "$work/host" -- true 2>&1 > /dev/null) || status=$?
  if ((status == 1)) && [[ "$err" == *"not a fresh network namespace"* && "$(ip route show)" == "$routes_before" ]]; then
    pass host-refused
  else
    failed host-refused "exit $status (want 1), stderr: $err"
  fi
fi

# run_case <name> <bash command>: one namespace with its own bridge and results under $work/<name>. Sets status
# (inside.sh's exit), elapsed_ms and crossed (the connections the outside end counted).
run_case() {
  local dir=$work/$1 ctl start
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
  timeout 60 "${ns[@]}" "$inside" "$bridge" "$dir/sock" "$port" "$rules" "$dir/results" -- bash -c "$2" \
    > "$dir/inside.out" 2>&1 || status=$?
  elapsed_ms=$((($(date +%s%N) - start) / 1000000))
  exec {ctl}>&-
  wait "$outside_pid" || true
  outside_pid=""
  crossed=$(sed -n 's/^ns-bridge: \([0-9][0-9]*\) connections$/\1/p' "$dir/outside.out")
}

# why <name>: the run's own output, for a failure line.
why() { tr '\n' ' ' < "$work/$1/inside.out"; }

# A kernel without IPv6 has no /proc/sys/net/ipv6 and refuses IPv6 sockets outright: nothing to record there.
attempts='exec 3<>/dev/tcp/192.0.2.1/443 || true; exec 4<>/dev/udp/192.0.2.2/53 && printf x >&4 || true'
want_refused=2
if [[ -e /proc/sys/net/ipv6 ]]; then
  attempts+='; exec 5<>/dev/tcp/2001:db8::1/443 || true'
  want_refused=3
else
  echo "NOTE records-refused: this kernel has no IPv6; the IPv6 attempt is left out"
fi
run_case records-refused "$attempts"
r=$work/records-refused/results
if ((status != 0)); then
  failed records-refused "inside.sh exit $status after ${elapsed_ms} ms: $(why records-refused)"
elif ! grep -qF '192.0.2.1 . tcp . 443' "$r/seen4" || ! grep -qF '192.0.2.2 . udp . 53' "$r/seen4"; then
  failed records-refused "seen4 lacks an attempt: $(tr '\n' ' ' < "$r/seen4")"
elif ((want_refused == 3)) && ! grep -qF '2001:db8::1 . tcp . 443' "$r/seen6"; then
  failed records-refused "seen6 lacks the attempt: $(tr '\n' ' ' < "$r/seen6")"
elif ! grep -q "packets $want_refused " "$r/refused"; then
  failed records-refused "refused is not $want_refused packets: $(tr '\n' ' ' < "$r/refused")"
elif ((elapsed_ms >= 10000)); then
  failed records-refused "took ${elapsed_ms} ms: a refused attempt was retried instead of failing at once"
else
  pass records-refused
fi

# The client reads to the end: it ends only after the bridge's outside end has accepted (and dropped) the connection.
run_case allowed "exec 3<>/dev/tcp/127.0.0.1/$port && timeout 10 cat <&3 > /dev/null"
r=$work/allowed/results
if ((status != 0)); then
  failed allowed "inside.sh exit $status: $(why allowed)"
elif grep -q elements "$r/seen4" "$r/seen6" || ! grep -q 'packets 0 ' "$r/refused"; then
  failed allowed "the allowed connection was recorded or refused: $(cat "$r/seen4" "$r/seen6" "$r/refused" | tr '\n' ' ')"
elif [[ -z "$crossed" ]] || ((crossed < 1)); then
  failed allowed "the outside end counted ${crossed:-no} connections: $(tr '\n' ' ' < "$work/allowed/outside.err")"
else
  pass allowed
fi

run_case clean 'true'
r=$work/clean/results
if ((status != 0)); then
  failed clean "inside.sh exit $status: $(why clean)"
elif grep -q elements "$r/seen4" "$r/seen6" || ! grep -q 'packets 0 ' "$r/refused"; then
  failed clean "$(cat "$r/seen4" "$r/seen6" "$r/refused" | tr '\n' ' ')"
else
  pass clean
fi

run_case status 'exit 7'
if ((status == 7)) && grep -q 'packets 0 ' "$work/status/results/refused"; then
  pass status
else
  failed status "inside.sh exit $status (want 7), results: $(cat "$work/status/results/refused" 2> /dev/null | tr '\n' ' ')"
fi

exit "$fail"
