#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Calibration capture route (b) (Task F5a, spec §20 Q32): reads the tablet UI's framebuffer, read-only, over SSH
# with the maintainer's own OpenSSH client (password typed at its prompt). The remote command only reads: it finds
# the UI process, reads its memory map and streams memory from the mapping that follows the /dev/fb0 mapping to
# stdout with dd; nothing is written on the tablet, and nothing is redirected there, so dd's status lines reach this
# terminal. Where the framebuffer sits in that mapping and its pixel format depend on the tablet software version [I]:
# run --probe first, pick --offset for the release (the F5 runbook), and check the image with calib_fb --probe.
# Usage: fb-capture.sh [--print-command] --probe <host>
#            print the UI process's /dev/fb0 mapping and the mapping after it
#        fb-capture.sh [--print-command] [--offset <bytes>] <host> <out.raw>
#            capture 1404 x 1872 x 4 bytes starting <bytes> into the mapping after /dev/fb0
# --offset is a decimal byte count, 0 (the default) to 999999999. dd reads whole 4 KiB blocks, so the tablet sends the
# block holding the offset onwards and the bytes before the offset are dropped here: <out.raw> always starts at the
# offset. Offsets reStream reads (third-party, not checked on a tablet [I]): 0 or 8 (an 8-byte header, gray16be)
# up to software 3.7, 2629636 from 3.24 (BGRA), 4705256 from 3.27; `scripts/validation/tablet-facts.sh` prints the
# release. --print-command prints the one remote command the mode runs and connects to nothing. Exit 0 on success, 1
# when ssh or the remote command failed or the capture is not whole (each with its own message; no file is left), 2 on
# a usage error.
set -euo pipefail
export LC_ALL=C
usage() {
  echo "usage: fb-capture.sh [--probe] [--print-command] [--offset <bytes>] <host> [<out.raw>]" >&2
  exit 2
}
probe=0 print=0 offset=0 offset_given=0
while (($#)); do
  case "$1" in
    --probe) probe=1; shift ;;
    --print-command) print=1; shift ;;
    --offset)
      (($# >= 2)) || usage
      offset=$2 offset_given=1
      shift 2
      # Interpolated into the remote command: a plain decimal number only, no sign, no leading zero, at most 9 digits.
      [[ $offset =~ ^(0|[1-9][0-9]{0,8})$ ]] || {
        echo "fb-capture: --offset takes a byte count, 0 to 999999999 in decimal" >&2
        exit 2
      }
      ;;
    -h | --help) awk 'NR > 2 && /^#/ { sub(/^# ?/, ""); print; next } NR > 2 { exit }' "$0"; exit 0 ;;
    *) break ;;
  esac
done
host=${1:-}
# An address or a host name for ssh: never an option, a user name or shell syntax.
[[ $host =~ ^[A-Za-z0-9.:%_][A-Za-z0-9.:%_-]*$ ]] || usage
if ((probe)); then
  (($# == 1)) || usage
  ((offset_given == 0)) || { echo "fb-capture: --offset applies to a capture, not to --probe" >&2; exit 2; }
else
  (($# <= 2)) || usage
fi
frame=$((1404 * 1872 * 4))
lead=$((offset % 4096))
blocks=$(((lead + frame + 4095) / 4096))
# Both commands run in the tablet's sh (BusyBox ash on a reMarkable) and only read: pidof, awk over the process's
# memory map (POSIX awk, no getline), a test, dd from its memory to stdout. No redirection and no pipe at all
# (scripts/tests/fb-capture.test.sh pins them). Exits: 3 no xochitl, 6 more than one, 4 its map unreadable, 5 no
# /dev/fb0 mapping (or, for a capture, nothing after it), 7 nothing after it (probe); dd's own status otherwise.
# shellcheck disable=SC2016 # the remote commands are expanded on the tablet, not here
if ((probe)); then
  remote='pid=$(pidof xochitl) || exit 3; [ "$pid" = "${pid%% *}" ] || exit 6; awk '"'"'prev ~ /\/dev\/fb0/ { print NR": "$0; after = 1 }; /\/dev\/fb0/ { print NR": "$0; found = 1 }; { prev = $0 }; END { if (!found) exit 5; if (!after) exit 7 }'"'"' "/proc/$pid/maps"'
else
  remote='pid=$(pidof xochitl) || exit 3; [ "$pid" = "${pid%% *}" ] || exit 6; start=$(awk '"'"'prev ~ /\/dev\/fb0/ { split($1, a, "-"); print a[1]; exit }; { prev = $0 }'"'"' "/proc/$pid/maps") || exit 4; [ -n "$start" ] || exit 5; dd if="/proc/$pid/mem" bs=4096 skip=$(( (0x$start + '"$offset"') / 4096 )) count='"$blocks"
fi
if ((print)); then printf '%s\n' "$remote"; exit 0; fi

# why <remote exit status>: what a failed remote command means.
why() {
  case $1 in
    255) echo "ssh could not connect or log in (ssh exit 255; its message is above)" ;;
    3) echo "xochitl is not running on the tablet" ;;
    4) echo "the UI process's memory map could not be read" ;;
    5)
      if ((probe)); then
        echo "the UI process maps no /dev/fb0: route (b) does not apply to this software version"
      else
        echo "no mapping follows /dev/fb0 in the UI process (run --probe)"
      fi
      ;;
    6) echo "more than one xochitl process" ;;
    7) echo "nothing follows the /dev/fb0 mapping: route (b) does not apply to this software version" ;;
    *) echo "the remote command failed (exit $1; dd's message, if any, is above)" ;;
  esac
}

# The maintainer's own client, whatever ~/.ssh/config says (as scripts/validation/tablet-facts.sh): a password prompt
# allowed; an unknown or changed host key is asked about, never accepted silently; no terminal (a pty would turn line
# ends into CR LF and corrupt the raw bytes); no configured remote or local command; no shared or lingering master
# connection; no forwarding of the agent, X11 or ports to the tablet; a tablet that stops answering ends the call.
ssh_opts=(-T -o BatchMode=no -o StrictHostKeyChecking=ask -o ConnectTimeout=20 -o ServerAliveInterval=15
  -o ServerAliveCountMax=3 -o RemoteCommand=none -o PermitLocalCommand=no -o ControlMaster=no -o ControlPath=none
  -o ForwardAgent=no -o ForwardX11=no -o ClearAllForwardings=yes)
if ((probe)); then
  set +e
  # shellcheck disable=SC2029 # $remote is a fixed command, expanded here on purpose
  ssh "${ssh_opts[@]}" "root@$host" "$remote" </dev/null
  status=$?
  set -e
  ((status == 0)) || { echo "fb-capture: $(why "$status")" >&2; exit 1; }
  exit 0
fi

out=${2:-}
[[ -n $out ]] || { echo "fb-capture: <out.raw> is required" >&2; exit 2; }
# An option given after the host is not an output path.
[[ $out != -* ]] || usage
[[ -d $(dirname -- "$out") ]] || { echo "fb-capture: the output's folder does not exist" >&2; exit 2; }
part="$out.part"
trap 'rm -f -- "$part" "$part.trim"' EXIT
set +e
# shellcheck disable=SC2029 # $remote is a fixed command, expanded here on purpose
ssh "${ssh_opts[@]}" "root@$host" "$remote" </dev/null >"$part"
status=$?
set -e
if ((status != 0)); then
  echo "fb-capture: $(why "$status"); nothing was written" >&2
  exit 1
fi
want=$((blocks * 4096))
got=$(stat -c %s -- "$part")
if ((got != want)); then
  echo "fb-capture: got $got bytes, not $want; the capture is not whole and was not kept" >&2
  exit 1
fi
# The tablet sent whole blocks from the one holding the offset: drop the bytes before the offset.
if ((lead > 0)); then
  tail -c +$((lead + 1)) -- "$part" >"$part.trim"
  mv -f -- "$part.trim" "$part"
fi
mv -f -- "$part" "$out"
if ((offset > 0)); then
  echo "fb-capture: $((want - lead)) bytes from offset $offset; the file starts at the offset, so give calib_fb" \
    "no --offset"
else
  echo "fb-capture: $want bytes"
fi
