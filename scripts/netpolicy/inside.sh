#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Runs inside a fresh network namespace (Task F3b): a mount namespace of its own with this network namespace's sysfs,
# lo up, a LAN (the dummy link pl0, 192.0.2.10/24, so the product's tablet scan has a subnet to sweep), every other route
# to lo, the policy rules, the in-namespace end of the server bridge on 127.0.0.1:<port>, then <command…>. Afterwards
# writes the recorded destinations and the refused-packet counter to <result-dir>.
# Usage: inside.sh <bridge-binary> <unix-socket> <port> <rules-file> <result-dir> -- <command…>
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
# The port goes into the rules text: digits only, 1-65535.
if ! [[ "$port" =~ ^[1-9][0-9]{0,4}$ ]] || ((port > 65535)); then usage "port must be 1-65535"; fi
[[ -d "$out" ]] || usage "no result directory"
# Only in a fresh network namespace, which has no route in any table and no interface up (it may hold the kernel's
# fallback tunnel devices, down): run as root in the host's namespace by mistake, the lines below would rewire it.
routes=$(ip -4 route show table all) || die "cannot list the IPv4 routes"
if [[ -e /proc/sys/net/ipv6 ]]; then routes+=$(ip -6 route show table all) || die "cannot list the IPv6 routes"; fi
up=$(ip -o link show up) || die "cannot list the interfaces"
[[ -z "$routes" && -z "$up" ]] || die "not a fresh network namespace (it has routes or an interface up): run it under unshare --net"
# A mount namespace of its own (private propagation, util-linux's default), made here so that no caller can forget it:
# the sysfs mounted below must never cover the caller's /sys. The first run re-execs this file by its resolved path
# (never a name looked up again) under unshare --mount, in this same process, so the parent stays the caller. Its
# marker, PL_NETPOLICY_OWN_MOUNTS, carries the mount namespace the first run started in.
self_mnt=$(readlink /proc/self/ns/mnt) || die "cannot read this process's mount namespace"
if [[ -z "${PL_NETPOLICY_OWN_MOUNTS:-}" ]]; then
  self=$(realpath -e -- "${BASH_SOURCE[0]}") || die "cannot resolve the script's own path"
  unshare --mount true || die "cannot make a mount namespace"
  PL_NETPOLICY_OWN_MOUNTS=$self_mnt exec unshare --mount -- "$self" "$@"
fi
outer_mnt=$PL_NETPOLICY_OWN_MOUNTS
unset PL_NETPOLICY_OWN_MOUNTS
shift 6
# Before the sysfs mount, proof that this mount namespace is not the caller's. A marker the caller set (1, or the
# caller's own namespace) names no other namespace and fails. The parent's namespace must differ too wherever it can be
# read: always as root (CI's path, the only one where a mount could cover the caller's /sys). From a user namespace the
# kernel refuses that read (the parent is in another user namespace), and there the caller's mount namespace belongs to
# a more privileged user namespace, so the kernel refuses any mount into it as well.
[[ "$outer_mnt" =~ ^mnt:\[[0-9]+\]$ && "$outer_mnt" != "$self_mnt" ]] \
  || die "the mount namespace is not its own (the re-exec marker names no other): its sysfs would cover the caller's /sys"
if parent_mnt=$(readlink "/proc/$PPID/ns/mnt" 2> /dev/null); then
  [[ "$parent_mnt" != "$self_mnt" ]] || die "the mount namespace is its parent's: its sysfs would cover the caller's /sys"
fi
# This network namespace's sysfs: the product lists interfaces and reads each link's type from /sys/class/net, which
# would otherwise show the caller's interfaces.
mount -t sysfs sysfs /sys || die "cannot mount this namespace's sysfs"
ip link set lo up || die "cannot bring lo up"
# The LAN. IPv6 is off on it before it comes up, so it sends no duplicate-address, router or listener packets; a dummy
# link has no ARP. The kernel routes its /24 to it, where the rules see every packet first.
lan_dev=pl0 lan_addr=192.0.2.10
ip link add "$lan_dev" type dummy || die "cannot add the LAN interface (the dummy link driver)"
if [[ -e "/proc/sys/net/ipv6/conf/$lan_dev/disable_ipv6" ]]; then
  echo 1 > "/proc/sys/net/ipv6/conf/$lan_dev/disable_ipv6" || die "cannot turn IPv6 off on the LAN interface"
fi
ip addr add "$lan_addr/24" dev "$lan_dev" || die "cannot address the LAN interface"
ip link set "$lan_dev" up || die "cannot bring the LAN interface up"
ip route add default dev lo || die "cannot route IPv4 to lo"
# Without a route an IPv6 attempt fails before any packet exists and nothing records it, so IPv6 is required wherever
# the kernel has it (a namespace may start with it disabled on lo: the host's net.core.devconf_inherit_init_net).
v6=/proc/sys/net/ipv6/conf/lo/disable_ipv6
if [[ -e "$v6" ]]; then
  [[ "$(< "$v6")" == 0 ]] || echo 0 > "$v6" || die "cannot enable IPv6 on lo"
  ip -6 route add default dev lo || die "cannot route IPv6 to lo"
fi
[[ -r "$rules" ]] || die "cannot read the rules file"
if ! nft_err=$(sed "s/@PORT@/$port/g; s/@LAN@/$lan_addr/g" "$rules" | nft -f - 2>&1); then
  while IFS= read -r line; do echo "netpolicy-inside: nft: $line" >&2; done <<< "$nft_err"
  die "nft refused the rules"
fi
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
