#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# The already-paired launch of the network-policy test (Task F3b, review M8). A --data-root core keeps its tokens in
# memory, so a relaunch through pl-testkit's launch() always starts unpaired. This script stands in for the app in
# launch()'s command line, so it runs under launch()'s dbus-run-session inside the namespace, and runs the real app
# twice without --data-root against a throwaway Secret Service on that private bus (scripts/perf/lib.sh pl_keyring, as
# the measurement runs do): first the scenario in PAPERLINE_NETPOLICY_PAIR (pairing and the mirror) into
# <out>/pair, then the scenario launch() passed into <out>. The second launch starts paired, on the library screen.
# HOME and XDG_RUNTIME_DIR move under <root> too (launch() already points the XDG base directories there), so nothing
# of the user's is read or written; the keyring daemon is stopped on every exit path.
# Usage (as launch()'s app): paired.sh --data-root <root> --scenario <file> --scenario-out <dir>
# Needs PAPERLINE_NETPOLICY_APP (the paperline binary), PAPERLINE_NETPOLICY_PAIR (the pairing scenario file), a session
# bus, busctl and gnome-keyring-daemon. Exit: 2 for a usage error; 1 when the keyring does not start; else the first
# failing launch's status (0 when both succeed). Its own messages start with "netpolicy-paired:".
set -euo pipefail
usage() {
  echo "netpolicy-paired: $1" >&2
  echo "usage: paired.sh --data-root <root> --scenario <file> --scenario-out <dir>" >&2
  exit 2
}
if (($# != 6)) || [[ "$1" != --data-root || "$3" != --scenario || "$5" != --scenario-out ]]; then
  usage "not launch()'s command line"
fi
root=$2 scenario=$4 out=$6
app=${PAPERLINE_NETPOLICY_APP:-} pair=${PAPERLINE_NETPOLICY_PAIR:-}
[[ -n "$app" && -f "$app" && -x "$app" ]] || usage "set PAPERLINE_NETPOLICY_APP to the paperline binary"
[[ -n "$pair" && -f "$pair" ]] || usage "set PAPERLINE_NETPOLICY_PAIR to the pairing scenario file"
[[ -d "$root" && -d "$out" && -f "$scenario" ]] || usage "the root, the scenario or the output directory is missing"
[[ -n "${DBUS_SESSION_BUS_ADDRESS:-}" ]] || usage "no session bus: run it under dbus-run-session"
here=$(cd "$(dirname "$0")" && pwd)
# shellcheck source=scripts/perf/lib.sh
source "$here/../perf/lib.sh"
umask 077
export HOME="$root" XDG_RUNTIME_DIR="$root/runtime"
mkdir -p "$XDG_RUNTIME_DIR" "$out/pair"

# The PID the private bus names as the Secret Service's owner (empty when the name has no owner), and the stop of that
# daemon only when it is a gnome-keyring-daemon, as scripts/perf/run-scenarios.sh does.
keyring_owner() {
  busctl --user --auto-start=no call org.freedesktop.DBus /org/freedesktop/DBus org.freedesktop.DBus \
    GetConnectionUnixProcessID s org.freedesktop.secrets 2> /dev/null | awk '{ print $2 }' || true
}
keyring_pid=""
# shellcheck disable=SC2329 # the EXIT trap
stop_keyring() {
  local pid=$keyring_pid comm=""
  keyring_pid=""
  if [[ ! $pid =~ ^[0-9]+$ ]] || ((pid <= 1 || pid == $$)); then return 0; fi
  [[ $(keyring_owner) == "$pid" ]] || return 0
  read -r comm < "/proc/$pid/comm" 2> /dev/null || return 0
  if [[ $comm == gnome-keyring-d* ]]; then kill "$pid" 2> /dev/null || true; fi
}
trap stop_keyring EXIT
trap 'exit 143' TERM
# The daemon's output goes to a file: holding launch()'s pipes, it would keep launch() waiting until its timeout.
if ! pl_keyring "$root/data" "$root/keyring-control" > "$root/keyring.log" 2>&1; then
  echo "netpolicy-paired: the throwaway keyring did not start (gnome-keyring-daemon owning the Secret Service)" >&2
  # Its last lines say why; the run's root reads as <root>, so no path reaches the failure message.
  while IFS= read -r line; do
    echo "netpolicy-paired: keyring: ${line//"$root"/<root>}" >&2
  done < <(tail -n 20 "$root/keyring.log")
  exit 1
fi
keyring_pid=$(keyring_owner)
[[ $keyring_pid =~ ^[0-9]+$ ]] || {
  keyring_pid=""
  echo "netpolicy-paired: no process owns the Secret Service name" >&2
  exit 1
}
status=0
"$app" --scenario "$pair" --scenario-out "$out/pair" || status=$?
if ((status != 0)); then
  echo "netpolicy-paired: the pairing launch exited $status" >&2
  exit "$status"
fi
"$app" --scenario "$scenario" --scenario-out "$out" || status=$?
exit "$status"
