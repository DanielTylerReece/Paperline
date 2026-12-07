#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Independent check of a Paperline tablet backup (Task F6): picks <n> random files (default 20, at most 200) from the
# backup's manifest-tablet.txt (the tablet's own `sha256sum` output, D4), hashes them again ON THE TABLET with the
# maintainer's own OpenSSH client and one read-only `sha256sum` command, hashes the local copies under files/, and
# counts the files whose three hashes agree. Prints counts only, never a path, a hash or an address:
#   crosscheck: <k>/<n> match
# Manifest and tablet lines are read in either sha256sum form, decided per line (index CA50): BusyBox prints a name raw;
# GNU coreutils starts the line with a backslash and escapes the name (\\ is a backslash, \n a newline, \r a carriage
# return). A line is eligible only when its hash is 64 lowercase hex digits followed by two spaces, its name is relative,
# at most 4096 bytes and made of normal components (no empty, . or ..), and the name holds no control character (so no
# newline or CR) and no single quote (names reach the tablet's shell in single quotes); an escape other than \\ refuses
# the line. Other lines are never picked and do not count in <n>. A local copy counts only as a regular file at exactly
# files/<name>, with no symbolic link on the way; a file the tablet cannot hash counts as a mismatch. The tablet's and
# ssh's messages are not shown (they would name files and the address).
# Usage: backup-crosscheck.sh <backup-dir> <tablet-address> [<n>]
# Exit 0 when all <n> match, 1 when any does not, 2 on a usage error or when the check cannot run (no eligible line in
# the manifest, the ssh command failed, an answer larger than <n> files can produce).
set -euo pipefail
export LC_ALL=C
usage() { echo "usage: backup-crosscheck.sh <backup-dir> <tablet-address> [<n>]" >&2; exit 2; }
(($# == 2 || $# == 3)) || usage
dir=$1 host=$2 n=${3-20}
[[ -n $dir && -f $dir/manifest-tablet.txt && -d $dir/files ]] || usage
# An address or a host name for ssh: never an option, a user name or shell syntax.
[[ $host =~ ^[A-Za-z0-9.:%_][A-Za-z0-9.:%_-]*$ ]] || usage
[[ $n =~ ^[1-9][0-9]{0,2}$ ]] || usage
((n <= 200)) || usage

# The maintainer's own client, whatever ~/.ssh/config says: a password prompt allowed, no terminal (a pty would turn
# line ends into CR LF), no configured remote command, no forwarding of the agent, X11 or ports to the tablet.
ssh_opts=(-T -o BatchMode=no -o ConnectTimeout=20 -o RemoteCommand=none -o ForwardAgent=no -o ForwardX11=no
  -o ClearAllForwardings=yes)

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# One sha256sum line per record in, "<hash><tab><name>" out for an eligible line, nothing for any other.
parse=$(
  cat <<'AWK'
BEGIN { backslash = sprintf("%c", 92); quote = sprintf("%c", 39) }
{
  line = $0
  escaped = substr(line, 1, 1) == backslash
  if (escaped) line = substr(line, 2)
  hash = substr(line, 1, 64)
  if (length(hash) != 64 || hash ~ /[^0-9a-f]/ || substr(line, 65, 2) != "  ") next
  name = substr(line, 67)
  if (escaped) {
    plain = ""
    while ((at = index(name, backslash)) > 0) {
      if (substr(name, at + 1, 1) != backslash) next
      plain = plain substr(name, 1, at)
      name = substr(name, at + 2)
    }
    name = plain name
  }
  if (length(name) > 4096 || name ~ /[[:cntrl:]]/ || index(name, quote) > 0) next
  parts = split(name, part, "/")
  if (parts == 0) next
  for (i = 1; i <= parts; i++) if (part[i] == "" || part[i] == "." || part[i] == "..") next
  print hash "\t" name
}
AWK
)

awk "$parse" "$dir/manifest-tablet.txt" >"$work/eligible"
[[ -s $work/eligible ]] || { echo "crosscheck: no eligible file in the manifest" >&2; exit 2; }
shuf -n "$n" "$work/eligible" >"$work/picks"
mapfile -t picks <"$work/picks"

remote="cd / && sha256sum --"
for pick in "${picks[@]}"; do remote+=" '${pick#*$'\t'}'"; done
# The command is one argument of the tablet's `sh -c`; Linux caps a single argument at 128 KiB.
((${#remote} <= 120000)) || { echo "crosscheck: the sample's command line is too long; use a smaller <n>" >&2; exit 2; }

# An honest answer is at most one line per file: a backslash, the hash, two spaces, a name escaped to twice its 4096
# bytes and a newline. Reading one byte more tells a larger answer apart.
max=$((${#picks[@]} * (1 + 64 + 2 + 2 * 4096 + 1)))
set +e
# shellcheck disable=SC2029 # $remote is built here on purpose; each name inside it is single-quoted for the tablet
ssh "${ssh_opts[@]}" "root@$host" "$remote" </dev/null 2>"$work/ssh-messages" | head -c "$((max + 1))" >"$work/answer"
codes=("${PIPESTATUS[@]}")
set -e
if (($(wc -c <"$work/answer") > max)); then
  echo "crosscheck: the tablet's answer is larger than ${#picks[@]} files can produce; nothing compared" >&2
  exit 2
fi
# 0: every file hashed; 1: sha256sum could not read some file (each counts as a mismatch); anything else, 255 above
# all, is ssh's own failure.
if ((codes[0] > 1)); then
  echo "crosscheck: the ssh command failed (exit ${codes[0]}); see why with: ssh root@<tablet-address> true" >&2
  exit 2
fi
awk "$parse" "$work/answer" >"$work/tablet"

files=$(realpath -e -- "$dir/files")
: >"$work/checks"
for pick in "${picks[@]}"; do
  want=${pick%%$'\t'*} name=${pick#*$'\t'}
  copy="$dir/files/$name" got=""
  if [[ -f $copy && ! -L $copy ]] && real=$(realpath -e -- "$copy" 2>/dev/null) && [[ $real == "$files/$name" ]] &&
    sum=$(sha256sum <"$copy"); then
    got=${sum%% *}
  fi
  printf '%s\t%s\t%s\n' "$want" "$got" "$name" >>"$work/checks"
done
# A pick matches when the tablet's first answer line for its name and the local copy both have the manifest's hash.
ok=$(awk -F'\t' '
  FILENAME == ARGV[1] { if (!($2 in tablet)) tablet[$2] = $1; next }
  $2 != "" && $2 == $1 && ($3 in tablet) && tablet[$3] == $1 { ok++ }
  END { print ok + 0 }
' "$work/tablet" "$work/checks")

echo "crosscheck: $ok/${#picks[@]} match"
((ok == ${#picks[@]}))
