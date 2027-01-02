#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# The tablet facts phase D left [I] (Task F6), read with the maintainer's own OpenSSH client and one read-only command
# (no output redirection but to /dev/null, no command that writes). Prints ten `key: value` lines and nothing else:
#   model, software                  the model string and the software release (IMG_VERSION), the only tablet strings
#                                    shown (decision #37), cleaned like D3 (index CA51)
#   find, du, sha256sum              BusyBox, findutils or coreutils, other, or missing: the implementations D4's three
#                                    templates run (raw or GNU-escaped names in sha256sum output, du's block counts)
#   find -type l                     works (it listed a link under /etc), no output, or error
#   du -sk separator                 tab or space between the KiB count and `etc`, or other
#   sha256sum with a backslash name  escaped (GNU form) or raw (BusyBox form), from hashing one existing file whose
#                                    name holds a backslash (under /etc, the systemd unit folders, /usr/local or
#                                    /home/root), or not observed (index CA50)
#   /usr/local                       present, present as a symbolic link, present but not a folder, or absent
#   mounts under the backup roots    none, at a root or below a root (the mount points in /proc/mounts against
#                                    /home/root, /etc and /usr/local; D4's find and du do not stay on one file system,
#                                    index CA40), or error. Run before the first backup: anything but none stops it.
# Paths, sizes, names, counts and the address never appear: the tablet answers in fixed words, apart from the first
# line of the model file and of the IMG_VERSION value. The tablet's and ssh's messages are not shown.
# Usage: tablet-facts.sh <tablet-address>
# Exit 0 when every fact was read, 1 when ssh failed or the answer was incomplete, malformed or too large, 2 on a
# usage error.
set -euo pipefail
export LC_ALL=C
usage() { echo "usage: tablet-facts.sh <tablet-address>" >&2; exit 2; }
(($# == 1)) || usage
host=$1
# An address or a host name for ssh: never an option, a user name or shell syntax.
[[ $host =~ ^[A-Za-z0-9.:%_][A-Za-z0-9.:%_-]*$ ]] || usage

# The maintainer's own client, whatever ~/.ssh/config says: a password prompt allowed; an unknown or changed host key is
# asked about, never accepted silently; no terminal (a pty would turn line ends into CR LF); no configured remote or
# local command; no shared or lingering master connection; no forwarding of the agent, X11 or ports to the tablet; a
# tablet that stops answering ends the call within about a minute.
ssh_opts=(-T -o BatchMode=no -o StrictHostKeyChecking=ask -o ConnectTimeout=20 -o ServerAliveInterval=15
  -o ServerAliveCountMax=3 -o RemoteCommand=none -o PermitLocalCommand=no -o ControlMaster=no -o ControlPath=none
  -o ForwardAgent=no -o ForwardX11=no -o ClearAllForwardings=yes)

# Runs in the tablet's sh (BusyBox ash on a reMarkable); well under Dropbear's 9000-byte command limit. Every echo is a
# fixed word except the model's and the release's first line; what it reads (link names, the size of /etc, the backslash
# file's name, mount points and devices) stays in its variables.
remote=$(
  cat <<'SH'
cd / || exit 1
impl() {
  if path=$(command -v "$1" 2>/dev/null); then :; else echo missing; return 0; fi
  target=$(readlink -f "$path" 2>/dev/null)
  version=$("$1" --version 2>&1 | head -n 3)
  case "${target##*/}|$version" in
    busybox*|*BusyBox*) echo busybox ;;
    *"GNU coreutils"*|*"GNU findutils"*) echo gnu ;;
    *) echo other ;;
  esac
}
printf 'model=%s\n' "$(head -n 1 sys/devices/soc0/machine 2>/dev/null)"
printf 'software=%s\n' "$(sed -n 's/^IMG_VERSION=//p' etc/os-release 2>/dev/null | head -n 1)"
printf 'find=%s\n' "$(impl find)"
if links=$(find etc -type l 2>/dev/null); then status=0; else status=1; fi
if [ -n "$links" ]; then echo find_type_l=works; elif [ "$status" = 0 ]; then echo find_type_l=none; else echo find_type_l=error; fi
printf 'du=%s\n' "$(impl du)"
size=$(du -sk etc 2>/dev/null | head -n 1)
kib=${size%%[!0-9]*}
tab=$(printf '\t')
case "${kib:+n}${size#"$kib"}" in
  "n${tab}etc") echo du_sep=tab ;;
  "n etc") echo du_sep=space ;;
  *) echo du_sep=other ;;
esac
printf 'sha256sum=%s\n' "$(impl sha256sum)"
set --
for start in etc lib/systemd usr/lib/systemd usr/local home/root; do
  if [ -e "$start" ]; then set -- "$@" "$start"; fi
done
name=
if [ "$#" -gt 0 ]; then name=$(find "$@" -name '*\\*' -type f 2>/dev/null | head -n 1); fi
if [ -z "$name" ]; then
  echo backslash=none
else
  line=$(sha256sum -- "$name" 2>/dev/null | head -n 1)
  case "$line" in
    "\\"*) echo backslash=escaped ;;
    [0-9a-f]*) echo backslash=raw ;;
    *) echo backslash=error ;;
  esac
fi
if [ -L usr/local ]; then echo usr_local=symlink
elif [ -d usr/local ]; then echo usr_local=directory
elif [ -e usr/local ]; then echo usr_local=other
else echo usr_local=absent; fi
if [ -r proc/mounts ]; then
  mounts="none"
  while read -r _ point _; do
    case "$point" in
      /home/root/*|/etc/*|/usr/local/*) mounts="below" ;;
      /home/root|/etc|/usr/local) if [ "$mounts" = none ]; then mounts="at"; fi ;;
    esac
  done <proc/mounts
else
  mounts="error"
fi
echo "mounts=$mounts"
SH
)

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
max=65536
set +e
# shellcheck disable=SC2029 # $remote is a fixed script, expanded here on purpose
ssh "${ssh_opts[@]}" "root@$host" "$remote" </dev/null 2>"$work/ssh-messages" | head -c "$((max + 1))" >"$work/answer"
codes=("${PIPESTATUS[@]}")
set -e
if (($(wc -c <"$work/answer") > max)); then
  echo "tablet-facts: the tablet's answer is too large; nothing shown" >&2
  exit 1
fi
if ((codes[0] != 0)); then
  echo "tablet-facts: the ssh command failed (exit ${codes[0]}); see why with: ssh root@<tablet-address> true" >&2
  exit 1
fi

# The first line for each known key counts; any other line is ignored.
declare -A got=()
while IFS= read -r line || [[ -n $line ]]; do
  [[ $line == *=* ]] || continue
  key=${line%%=*}
  case $key in
    model | software | find | find_type_l | du | du_sep | sha256sum | backslash | usr_local | mounts)
      [[ -v "got[$key]" ]] || got[$key]=${line#*=} ;;
  esac
done <"$work/answer"

bad=0
# word <key> <answer=shown>...: REPLY is the shown form of the key's word; a missing key or another word is unknown and
# makes the answer malformed.
word() {
  local key=$1 pair
  shift
  if [[ -v "got[$key]" ]]; then
    for pair in "$@"; do
      if [[ ${got[$key]} == "${pair%%=*}" ]]; then REPLY=${pair#*=}; return; fi
    done
  fi
  REPLY=unknown bad=1
}
# clean <text>: D3's rule for tablet strings (index CA51): keep ASCII letters, digits, space and ._()+-, drop leading
# blanks, cut at 64 bytes, drop trailing blanks. REPLY is the result, or unknown when nothing is left.
clean() {
  local text=${1//[^A-Za-z0-9 ._()+-]/}
  text=${text#"${text%%[! ]*}"}
  text=${text:0:64}
  text=${text%"${text##*[! ]}"}
  REPLY=${text:-unknown}
}

if [[ -v got[model] ]]; then clean "${got[model]}"; else REPLY=unknown bad=1; fi
model=$REPLY
# D3 trims the IMG_VERSION value and removes one pair of quotes before cleaning; cleaning drops quotes, tabs and CRs and
# trims spaces anyway, so the result is the same.
if [[ -v got[software] ]]; then clean "${got[software]}"; else REPLY=unknown bad=1; fi
software=$REPLY

echo "model: $model"
echo "software: $software"
word find busybox=BusyBox gnu=findutils other=other missing=missing
echo "find: $REPLY"
word find_type_l works=works "none=no output" error=error
echo "find -type l: $REPLY"
word du busybox=BusyBox gnu=coreutils other=other missing=missing
echo "du: $REPLY"
word du_sep tab=tab space=space other=other
echo "du -sk separator: $REPLY"
word sha256sum busybox=BusyBox gnu=coreutils other=other missing=missing
echo "sha256sum: $REPLY"
word backslash "escaped=escaped (GNU form)" "raw=raw (BusyBox form)" \
  "none=not observed (no file name with a backslash found)" error=error
echo "sha256sum with a backslash name: $REPLY"
word usr_local directory=present "symlink=present, a symbolic link" "other=present, not a folder" absent=absent
echo "/usr/local: $REPLY"
word mounts none=none "at=at a root" "below=below a root" error=error
echo "mounts under the backup roots: $REPLY"
((bad == 0)) || { echo "tablet-facts: the tablet's answer was incomplete or malformed" >&2; exit 1; }
