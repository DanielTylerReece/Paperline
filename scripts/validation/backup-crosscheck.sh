#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Independent check of a Paperline tablet backup (Task F6): picks <n> random files (default 20, at most 200) from the
# backup's manifest-tablet.txt (the tablet's own `sha256sum` output, D4), hashes them again ON THE TABLET with the
# maintainer's own OpenSSH client and read-only `sha256sum` commands, hashes the local copies under files/, and counts
# the files whose three hashes agree. Prints counts only, never a path, a hash or an address:
#   crosscheck: <k>/<n> match
# Roots: the backup's receipt.toml must list its roots (D4 writes `roots = [...]`), each relative, made of letters,
# digits and ._- only, and never dev, proc, sys, var, boot or run or below them. A manifest line that names anything
# but a file at or below one of those roots (an absolute name, an empty, . or .. component, a first component dev,
# proc, sys, var, boot or run, any other place) refuses the whole run before ssh is called: such a name could make the
# tablet read its boot partition or a kernel file (index gc:171, tablet-backup-set.toml).
# Manifest and tablet lines are read in either sha256sum form, decided per line (index CA50): BusyBox prints a name raw;
# GNU coreutils starts the line with a backslash and escapes the name (\\ is a backslash, \n a newline, \r a carriage
# return). A line inside the roots is eligible only when its hash is 64 lowercase hex digits followed by two spaces and
# its name is at most 4096 bytes with no control character (so no newline or CR) and no single quote (names reach the
# tablet's shell in single quotes); an escape other than \\ refuses the line. Refused lines are never picked and do not
# count in <n>. A local copy counts only as a regular file at exactly files/<name>, with no symbolic link on the way; a
# file the tablet cannot hash counts as a mismatch. The tablet's and ssh's messages are not shown (they would name
# files and the address).
# Containment is by name and relies on the manifest being D4's own (`find <roots> -type f`, which never follows a link),
# so on the tablet each name is hashed only when it is a regular file reached through no symbolic link (its
# `readlink -f` equals the name itself); any other name (a link, a folder, a device or pipe, a missing file, a link on
# the way) gets the fixed answer `notfile`, is refused, and counts as a mismatch (stderr says how many).
# The tablet's SSH server (Dropbear on a reMarkable) refuses a command over 9000 bytes, so the sample is sent in as
# many ssh calls as it takes to keep each command under 8000 bytes: one call for the default 20 files of usual length;
# more only for a large <n> or long names, each of which may ask for the password (stderr says how many).
# Usage: backup-crosscheck.sh <backup-dir> <tablet-address> [<n>]
# Exit 0 when all <n> match, 1 when any does not, 2 on a usage error or when the check cannot run (no usable roots in
# receipt.toml, a name outside them, no eligible line, an ssh call failed, an answer larger than its files can produce).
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

# The maintainer's own client, whatever ~/.ssh/config says: a password prompt allowed; an unknown or changed host key is
# asked about, never accepted silently; no terminal (a pty would turn line ends into CR LF); no configured remote or
# local command; no shared or lingering master connection; no forwarding of the agent, X11 or ports to the tablet; a
# tablet that stops answering ends the call within about a minute.
ssh_opts=(-T -o BatchMode=no -o StrictHostKeyChecking=ask -o ConnectTimeout=20 -o ServerAliveInterval=15
  -o ServerAliveCountMax=3 -o RemoteCommand=none -o PermitLocalCommand=no -o ControlMaster=no -o ControlPath=none
  -o ForwardAgent=no -o ForwardX11=no -o ClearAllForwardings=yes)
# Dropbear's MAX_CMD_LEN is 9000 bytes; one name of 4096 bytes plus the fixed part always fits under this.
cmd_max=8000
forbidden="dev proc sys var boot run"

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

[[ -f $dir/receipt.toml ]] || { echo "crosscheck: the backup has no receipt.toml (an unfinished backup?)" >&2; exit 2; }
# The `roots = [...]` array of receipt.toml (one line as D4 writes it, or spread over several), one valid root per
# word; any root that is not valid makes the whole list unusable.
roots=$(awk -v forbidden="$forbidden" '
  BEGIN { split(forbidden, f, " "); for (i in f) bad[f[i]] = 1; quote = sprintf("%c", 39) }
  !found && /^roots[ \t]*=[ \t]*\[/ { found = 1 }
  found && !done { text = text $0 "\n"; if (index($0, "]") > 0) done = 1 }
  END {
    if (!done) exit 1
    sub(/^roots[ \t]*=[ \t]*\[/, "", text)
    text = substr(text, 1, index(text, "]") - 1)
    count = split(text, item, ",")
    out = ""
    for (i = 1; i <= count; i++) {
      r = item[i]
      gsub(/^[ \t\n]+|[ \t\n]+$/, "", r)
      if (r == "" && i == count && i > 1) continue
      q = substr(r, 1, 1)
      if ((q != "\"" && q != quote) || length(r) < 3 || substr(r, length(r), 1) != q) exit 1
      r = substr(r, 2, length(r) - 2)
      if (r !~ /^[A-Za-z0-9._-]+(\/[A-Za-z0-9._-]+)*$/) exit 1
      parts = split(r, part, "/")
      if (part[1] in bad) exit 1
      for (j = 1; j <= parts; j++) if (part[j] == "." || part[j] == "..") exit 1
      out = out r " "
    }
    if (out == "") exit 1
    print out
  }
' "$dir/receipt.toml") || roots=""
[[ -n $roots ]] || { echo "crosscheck: the backup's receipt.toml lists no usable roots" >&2; exit 2; }

# One sha256sum line per record in, "<hash><tab><name>" out for an eligible line, nothing for any other. With
# strict=1, a line that names anything but a file at or below a root makes awk exit 3 (the manifest); with strict=0
# such a line is only skipped (the tablet's answer, which can match only the names sent).
parse=$(
  cat <<'AWK'
BEGIN {
  backslash = sprintf("%c", 92); quote = sprintf("%c", 39)
  split(forbidden, f, " "); for (i in f) bad[f[i]] = 1
  root_count = split(roots, root, " ")
}
function inside(path,   parts, part, i, r) {
  parts = split(path, part, "/")
  if (parts == 0 || part[1] in bad) return 0
  for (i = 1; i <= parts; i++) if (part[i] == "" || part[i] == "." || part[i] == "..") return 0
  for (r = 1; r <= root_count; r++)
    if (path == root[r] || substr(path, 1, length(root[r]) + 1) == root[r] "/") return 1
  return 0
}
{
  line = $0
  escaped = substr(line, 1, 1) == backslash
  if (escaped) line = substr(line, 2)
  hash = substr(line, 1, 64)
  if (length(hash) != 64 || hash ~ /[^0-9a-f]/ || substr(line, 65, 2) != "  ") next
  name = substr(line, 67)
  usable = 1
  if (escaped) {
    plain = ""; rest = name
    while ((at = index(rest, backslash)) > 0) {
      if (substr(rest, at + 1, 1) != backslash) { usable = 0; break }
      plain = plain substr(rest, 1, at)
      rest = substr(rest, at + 2)
    }
    if (usable) name = plain rest
  }
  # An unusable escape keeps the name as printed, which is still checked against the roots.
  if (!inside(name)) { outside = 1; next }
  if (!usable || length(name) > 4096 || name ~ /[[:cntrl:]]/ || index(name, quote) > 0) next
  print hash "\t" name
}
END { if (strict && outside) exit 3 }
AWK
)

status=0
awk -v strict=1 -v roots="$roots" -v forbidden="$forbidden" "$parse" "$dir/manifest-tablet.txt" >"$work/eligible" ||
  status=$?
if ((status == 3)); then
  echo "crosscheck: the manifest names a file outside the backup's roots; nothing sent to the tablet" >&2
  exit 2
fi
((status == 0)) || { echo "crosscheck: the manifest could not be read" >&2; exit 2; }
[[ -s $work/eligible ]] || { echo "crosscheck: no eligible file in the manifest" >&2; exit 2; }
shuf -n "$n" "$work/eligible" >"$work/picks"
mapfile -t picks <"$work/picks"

# The sample in batches: each command (head_cmd, the single-quoted names, tail_cmd) stays at or under cmd_max bytes. On
# the tablet it only tests and reads: a name is hashed only as a regular file whose canonical path is the name itself
# under / (no symbolic link anywhere on the way); anything else answers `notfile`.
# shellcheck disable=SC2016 # tablet-side shell code: $r, $n and $(...) expand on the tablet, never here
head_cmd='cd / && r=$(pwd -P) && r=${r%/} && for n in'
# shellcheck disable=SC2016 # tablet-side shell code, as above
tail_cmd='; do if [ -f "$n" ] && [ ! -L "$n" ] && [ "$(readlink -f "$n")" = "$r/$n" ]; then sha256sum -- "$n"; else echo notfile; fi; done'
batches=() sizes=()
cmd=$head_cmd size=0
for pick in "${picks[@]}"; do
  word=" '${pick#*$'\t'}'"
  if ((size > 0 && ${#cmd} + ${#word} + ${#tail_cmd} > cmd_max)); then
    batches+=("$cmd$tail_cmd") sizes+=("$size")
    cmd=$head_cmd size=0
  fi
  cmd+=$word size=$((size + 1))
done
batches+=("$cmd$tail_cmd") sizes+=("$size")
for cmd in "${batches[@]}"; do
  ((${#cmd} <= cmd_max)) || { echo "crosscheck: a name is too long for one command" >&2; exit 2; }
done
if ((${#batches[@]} > 1)); then
  echo "crosscheck: the sample takes ${#batches[@]} ssh calls; each may ask for the password" >&2
fi

: >"$work/answer"
for i in "${!batches[@]}"; do
  # An honest answer is at most one line per file: a backslash, the hash, two spaces, a name escaped to twice its 4096
  # bytes and a newline (or the shorter `notfile`). Reading one byte more tells a larger answer apart.
  max=$((sizes[i] * (1 + 64 + 2 + 2 * 4096 + 1)))
  set +e
  # shellcheck disable=SC2029 # the command is built here on purpose; each name inside it is single-quoted for the tablet
  ssh "${ssh_opts[@]}" "root@$host" "${batches[i]}" </dev/null 2>>"$work/ssh-messages" |
    head -c "$((max + 1))" >"$work/batch"
  codes=("${PIPESTATUS[@]}")
  set -e
  if (($(wc -c <"$work/batch") > max)); then
    echo "crosscheck: the tablet's answer is larger than ${sizes[i]} files can produce; nothing compared" >&2
    exit 2
  fi
  # 0: every file hashed; 1: sha256sum could not read some file (each counts as a mismatch); anything else, 255 above
  # all, is ssh's own failure.
  if ((codes[0] > 1)); then
    echo "crosscheck: the ssh command failed (exit ${codes[0]}); see why with: ssh root@<tablet-address> true" >&2
    exit 2
  fi
  cat "$work/batch" >>"$work/answer"
done
awk -v strict=0 -v roots="$roots" -v forbidden="$forbidden" "$parse" "$work/answer" >"$work/tablet"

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

refused=$(grep -cx 'notfile' "$work/answer" || true)
((refused <= ${#picks[@]})) || refused=${#picks[@]}
if ((refused > 0)); then
  echo "crosscheck: the tablet refused $refused sampled names that are not regular files reached through no symbolic link (counted as mismatches)" >&2
fi
echo "crosscheck: $ok/${#picks[@]} match"
((ok == ${#picks[@]}))
