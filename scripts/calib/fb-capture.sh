#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Calibration capture route (b) (Task F5a, spec §20 Q32): reads the tablet UI's framebuffer, read-only, over SSH
# with the maintainer's own OpenSSH client (password typed at its prompt). The remote command only reads: it finds
# the UI process, reads its memory map and streams the mapping that follows the /dev/fb0 mapping to stdout with
# dd; nothing is written on the tablet, and nothing is redirected there, so dd's status lines reach this terminal.
# Where the framebuffer sits and its pixel format depend on the tablet software version [I]: run --probe first and
# check the image with calib_fb --probe.
# Usage: fb-capture.sh [--print-command] --probe <host>          print the UI process's mappings around /dev/fb0
#        fb-capture.sh [--print-command] <host> <out.raw>        capture 1404 x 1872 x 4 bytes, in whole 4 KiB blocks
# --print-command prints the one remote command the mode runs and connects to nothing. Exit 0 on success, 1 when ssh
# or the remote command failed or the capture is not whole (no file is left), 2 on a usage error.
set -euo pipefail
export LC_ALL=C
usage() {
  echo "usage: fb-capture.sh [--probe] [--print-command] <host> [<out.raw>]" >&2
  exit 2
}
probe=0 print=0
while (($#)); do
  case "$1" in
    --probe) probe=1; shift ;;
    --print-command) print=1; shift ;;
    -h | --help) awk 'NR > 2 && /^#/ { sub(/^# ?/, ""); print; next } NR > 2 { exit }' "$0"; exit 0 ;;
    *) break ;;
  esac
done
host=${1:-}
# An address or a host name for ssh: never an option, a user name or shell syntax.
[[ $host =~ ^[A-Za-z0-9.:%_][A-Za-z0-9.:%_-]*$ ]] || usage
if ((probe)); then (($# == 1)) || usage; else (($# <= 2)) || usage; fi
blocks=$(((1404 * 1872 * 4 + 4095) / 4096))
# Both commands run in the tablet's sh (BusyBox ash on a reMarkable) and only read: pidof, awk over the process's
# memory map, dd from its memory to stdout. No redirection at all (scripts/tests/fb-capture.test.sh pins them).
# shellcheck disable=SC2016 # the remote commands are expanded on the tablet, not here
if ((probe)); then
  remote='pid=$(pidof xochitl) && awk '"'"'/\/dev\/fb0/ { print NR": "$0; getline; print NR": "$0 }'"'"' "/proc/$pid/maps"'
else
  # The mapping after the first /dev/fb0 line; none (no such line, or it is the last) leaves start empty and the
  # command fails before dd, which would otherwise read from address 0 or the device mapping itself.
  remote='pid=$(pidof xochitl) && start=$(awk '"'"'/\/dev\/fb0/ { if ((getline) == 1) { split($1, a, "-"); print a[1] }; exit }'"'"' "/proc/$pid/maps") && [ -n "$start" ] && dd if="/proc/$pid/mem" bs=4096 skip=$((0x$start / 4096)) count='"$blocks"
fi
if ((print)); then printf '%s\n' "$remote"; exit 0; fi

# The maintainer's own client, whatever ~/.ssh/config says (as scripts/validation/tablet-facts.sh): a password prompt
# allowed; an unknown or changed host key is asked about, never accepted silently; no terminal (a pty would turn line
# ends into CR LF and corrupt the raw bytes); no configured remote or local command; no shared or lingering master
# connection; no forwarding of the agent, X11 or ports to the tablet; a tablet that stops answering ends the call.
ssh_opts=(-T -o BatchMode=no -o StrictHostKeyChecking=ask -o ConnectTimeout=20 -o ServerAliveInterval=15
  -o ServerAliveCountMax=3 -o RemoteCommand=none -o PermitLocalCommand=no -o ControlMaster=no -o ControlPath=none
  -o ForwardAgent=no -o ForwardX11=no -o ClearAllForwardings=yes)
if ((probe)); then exec ssh "${ssh_opts[@]}" "root@$host" "$remote" </dev/null; fi

out=${2:-}
[[ -n $out ]] || { echo "fb-capture: <out.raw> is required" >&2; exit 2; }
part="$out.part"
trap 'rm -f "$part"' EXIT
set +e
# shellcheck disable=SC2029 # $remote is a fixed command, expanded here on purpose
ssh "${ssh_opts[@]}" "root@$host" "$remote" </dev/null >"$part"
status=$?
set -e
if ((status != 0)); then
  echo "fb-capture: the capture failed (ssh exit $status); nothing was written" >&2
  exit 1
fi
want=$((blocks * 4096))
got=$(stat -c %s "$part")
if ((got != want)); then
  echo "fb-capture: got $got bytes, not $want; the capture is not whole and was not kept" >&2
  exit 1
fi
mv -f "$part" "$out"
echo "fb-capture: $got bytes"
