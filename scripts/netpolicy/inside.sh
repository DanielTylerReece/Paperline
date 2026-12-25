#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Runs inside a fresh network namespace (Task F3b): lo up, every route to lo, the policy rules, the in-namespace end
# of the server bridge on 127.0.0.1:<port>, then <command…>. Afterwards writes the recorded destinations and the
# refused-packet counter to <result-dir>. Usage: inside.sh <bridge-binary> <unix-socket> <port> <rules-file> <result-dir> -- <command…>
# Exit: the command's status; 2 for a usage error; 1 when the namespace, the rules or the bridge cannot be set up (the
# command does not run) or the results cannot be written. Its own messages start with "netpolicy-inside:".
set -euo pipefail
die() { echo "netpolicy-inside: $*" >&2; exit 1; }
usage() {
  echo "netpolicy-inside: $1" >&2
  echo "usage: inside.sh <bridge> <socket> <port> <rules> <result-dir> -- <command...>" >&2
  exit 2
}
if (($# < 7)) || [[ "$6" != -- ]]; then usage "wrong arguments"; fi
bridge=$1 sock=$2 port=$3 rules=$4 out=$5
shift 6
# The port goes into the rules text: digits only, 1-65535.
if ! [[ "$port" =~ ^[1-9][0-9]{0,4}$ ]] || ((port > 65535)); then usage "port must be 1-65535"; fi
[[ -d "$out" ]] || usage "no result directory"
# Only in a fresh network namespace, whose one interface is lo: run as root in the host's namespace by mistake, the
# lines below would route everything to lo.
links=$(ip -o link show) || die "cannot list the interfaces"
[[ "$links" =~ ^1:\ lo: && "$links" != *$'\n'* ]] || die "not a fresh network namespace (it has interfaces besides lo): run it under unshare --net"
ip link set lo up || die "cannot bring lo up"
ip route add default dev lo || die "cannot route IPv4 to lo"
# Without a route an IPv6 attempt fails before any packet exists and nothing records it, so IPv6 is required wherever
# the kernel has it (a namespace may start with it disabled on lo: the host's net.core.devconf_inherit_init_net).
v6=/proc/sys/net/ipv6/conf/lo/disable_ipv6
if [[ -e "$v6" ]]; then
  [[ "$(< "$v6")" == 0 ]] || echo 0 > "$v6" || die "cannot enable IPv6 on lo"
  ip -6 route add default dev lo || die "cannot route IPv6 to lo"
fi
[[ -r "$rules" ]] || die "cannot read the rules file"
sed "s/@PORT@/$port/g" "$rules" | nft -f - || die "nft refused the rules"
"$bridge" inside --listen "127.0.0.1:$port" --unix "$sock" &
bridge_pid=$!
# Ready when a connection to the bridge succeeds (it goes through to the server, and is allowed by the rules).
ready=0
for _ in $(seq 1 100); do
  if (exec 3<>"/dev/tcp/127.0.0.1/$port") 2>/dev/null; then
    ready=1
    break
  fi
  kill -0 "$bridge_pid" 2>/dev/null || break
  sleep 0.05
done
if ((!ready)); then
  kill "$bridge_pid" 2>/dev/null || true
  die "the bridge is not listening on 127.0.0.1:$port"
fi
set +e
"$@"
status=$?
set -e
kill "$bridge_pid" 2>/dev/null || true
wait "$bridge_pid" 2>/dev/null || true
nft list set inet plnet seen4 > "$out/seen4" || die "cannot read the recorded IPv4 attempts"
nft list set inet plnet seen6 > "$out/seen6" || die "cannot read the recorded IPv6 attempts"
nft list counter inet plnet refused > "$out/refused" || die "cannot read the refused-packet counter"
exit "$status"
