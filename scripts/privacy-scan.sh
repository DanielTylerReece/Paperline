#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Pre-push privacy scan (index Global Constraints, "Privacy of everything committed"). Searches every tracked
# file at HEAD and every commit of <rev-range> (message and patch, removed lines and binary files included; a root
# commit as a creation, a merge against its first parent, so a line only its resolution adds is seen) for the fixed
# strings in the maintainer's private patterns file: host and account names, addresses, machine names, anything that
# must never be public. The file lives outside the repository, mode 0600, one string per line, `#` comments; blanks
# around a string are dropped and letter case is ignored (host and account names are case-insensitive), so a sloppy
# line can only widen a match. A string holding \E is refused (git grep could not match it). Locations are printed,
# the matched text never is. The maintainer's own user name and home path are patterns in that file like any other
# private string (the tablet's /home/root paths in the spec and plans are not private). Private network addresses are
# refused whatever the file says: IPv4 10/8, 172.16/12, 192.168/16, 100.64/10 (CGNAT) and 169.254/16, zero-padded
# octets included, IPv6 fc00/7 (ULA) and fe80/10 (link-local). Tests, fixtures and docs use the documentation ranges
# (RFC 5737, RFC 3849), loopback, 0.0.0.0 or ::, which no rule matches; a run of octets inside a longer number (a
# version such as 110.10.1.5) is not an address. Host names stay in the patterns file.
# Fails closed like scripts/scan-history.sh: a range that does not resolve, a shallow clone, a git or grep error, a
# temporary file it cannot write, or a scan that covers fewer commits than the range lists is never a pass.
# What it cannot see (residuals):
# - The tree scan reads HEAD, not the range's tip: run it from a checkout of the branch being pushed. The commit scan
#   covers every change in the range either way.
# - File paths are not searched at HEAD; a path added or renamed in the range is covered through its patch header.
# - Matching is byte-wise: compressed content (zip and .rmdoc, gzip, PDF Flate streams, PNG zTXt/iTXt) and UTF-16
#   text are unreadable to it, so binary fixtures (phase C golden PNGs, PDF fixtures) must stay synthetic.
# Usage: scripts/privacy-scan.sh --patterns <file> [<rev-range>]   (default range: origin/main..HEAD)
# Exit 0 clean (or -h, which prints the usage line only), 1 findings, 2 usage error, unsafe patterns file, or an error
# or incomplete scan.
set -euo pipefail
# Read every object as stored: a replace ref (refs/replace/) must not show the scan other content than the history holds.
export GIT_NO_REPLACE_OBJECTS=1
# Byte-wise matching: a binary or non-UTF-8 patch must not make the Perl-compatible address rules fail or skip.
export LC_ALL=C
# The address rules (PCRE, case-insensitive). An IPv4 match may not touch a digit, or a dot next to a digit, on either
# side, so octet boundaries hold while a word's dot (see.<address>, app.<address>.nip.io) hides nothing; every octet
# may carry leading zeros (001, 010). An IPv6 match may not follow a hex digit, nor `::`, nor a colon after a whole
# word of one to four hex digits: such a group is not its address's first group (2001:db8:fd00::1, 2001:db8::fd00:0:1),
# while a key's colon (addr:, ipv6:, inet6:, remote:, id: before an address) hides nothing. Residual: a key that is
# itself an all-hex word of up to four characters (cafe:, add:, bad:) reads as an address group, so the address after
# it is missed. scripts/tests/privacy-scan.test.sh assembles each case at run time.
octet='0*(?:25[0-5]|2[0-4][0-9]|1[0-9]{2}|[1-9]?[0-9])'
private_v4='(?<![0-9])(?<![0-9]\.)0*(?:10\.'"$octet"'|172\.0*(?:1[6-9]|2[0-9]|3[01])|192\.0*168|100\.0*(?:6[4-9]|[7-9][0-9]|1[01][0-9]|12[0-7])|169\.0*254)\.'"$octet"'\.'"$octet"'(?![0-9]|\.[0-9])'
word='(?<![0-9a-z_])' # the hex group that follows it starts a word
private_v6='(?<![0-9a-f])(?<!::)(?<!'"$word"'[0-9a-f]:)(?<!'"$word"'[0-9a-f]{2}:)(?<!'"$word"'[0-9a-f]{3}:)(?<!'"$word"'[0-9a-f]{4}:)(?:f[cd][0-9a-f]{2}|fe[89ab][0-9a-f])(?::[0-9a-f]{0,4}){2,7}'
addresses="(?i)(?:$private_v4|$private_v6)"
usage="usage: scripts/privacy-scan.sh --patterns <file> [<rev-range>]"
patterns=""
patterns_given=0
range=""
while (($#)); do
  case "$1" in
    --patterns)
      [[ $# -ge 2 ]] || { echo "privacy-scan: --patterns needs a file" >&2; exit 2; }
      # One patterns file only: a second would silently replace the first.
      ((!patterns_given)) || { echo "privacy-scan: one --patterns only" >&2; exit 2; }
      patterns=$2
      patterns_given=1
      shift 2
      ;;
    -h | --help) echo "$usage"; exit 0 ;;
    *)
      # One range only: a second one would silently replace the first and narrow the scan.
      [[ -z "$range" ]] || { echo "privacy-scan: one <rev-range> only" >&2; exit 2; }
      range=$1
      shift
      ;;
  esac
done
range=${range:-origin/main..HEAD}
[[ -n "$patterns" && -f "$patterns" ]] || { echo "$usage" >&2; exit 2; }
top=$(git rev-parse --show-toplevel) || { echo "privacy-scan: not inside a git work tree" >&2; exit 2; }
real=$(realpath -- "$patterns") || { echo "privacy-scan: cannot resolve the patterns file" >&2; exit 2; }
case "$real" in "$top"/*) echo "privacy-scan: the patterns file must live outside the repository" >&2; exit 2 ;; esac
[[ "$(stat -c %a -- "$real")" == 600 ]] || { echo "privacy-scan: the patterns file must be mode 0600" >&2; exit 2; }
cd "$top"
# A shallow clone hides commits from rev-list, so the scan would pass on commits it never saw.
[[ "$(git rev-parse --is-shallow-repository)" == false ]] || { echo "privacy-scan: this is a shallow clone; fetch the full history first" >&2; exit 2; }
tmp=$(mktemp -d) || { echo "privacy-scan: cannot create a temporary directory" >&2; exit 2; }
trap 'rm -rf "$tmp"' EXIT
clean=$tmp/patterns
# One pattern per line, blanks around it dropped; comment and empty lines go. git grep -F hands a pattern with
# metacharacters to PCRE2 quoted as \Q...\E, so a literal \E would end the quoting early and the tree scan would never
# match that pattern: such a line is refused by its number, never its text.
status=0
awk -v bad="$tmp/bad" '
  { sub(/^[[:space:]]+/, ""); sub(/[[:space:]]+$/, "") }
  $0 == "" || /^#/ { next }
  index($0, "\\E") { print NR > bad; exit 3 }
  { print }' < "$real" > "$clean" || status=$?
if ((status == 3)) && read -r line < "$tmp/bad"; then
  echo "privacy-scan: line $line of the patterns file contains \\E, which git grep cannot match; keep a part without it" >&2
  exit 2
fi
((status == 0)) || { echo "privacy-scan: cannot read the patterns file" >&2; exit 2; }
[[ -s "$clean" ]] || { echo "privacy-scan: the patterns file has no patterns" >&2; exit 2; }
if ! listed=$(git rev-list --end-of-options "$range" --) || ! expected=$(git rev-list --count --end-of-options "$range" --); then
  echo "privacy-scan: cannot resolve the range $range" >&2
  exit 2
fi
found=0
# Every grep and git status is read: 0 match, 1 none, anything else an error, never "clean".
# tree_scan <output name> <finding> <matcher...>: every line of every tracked file at HEAD. -o makes git grep print
# only the matched text after file and line (which is never printed here), so binary content never reaches read.
tree_scan() {
  local out="$tmp/$1" finding=$2 status=0 last="" file line
  shift 2
  git grep --text -n -o "$@" HEAD -- . > "$out" || status=$?
  ((status <= 1)) || { echo "privacy-scan: git grep failed (exit $status)" >&2; exit 2; }
  # A redirection that cannot open its file also gives status 1 without running git grep: no file, no verdict.
  [[ -f "$out" ]] || { echo "privacy-scan: cannot write a temporary file" >&2; exit 2; }
  while IFS=: read -r _ file line _; do
    [[ "$file:$line" != "$last" ]] || continue
    last="$file:$line"
    echo "privacy-scan: $file:$line: $finding"
    found=1
  done < "$out"
}
tree_scan tree-patterns "matches a private pattern" -i -F -f "$clean"
tree_scan tree-addresses "contains a private network address" -P -e "$addresses"
# commit_has <matcher...>: status 0 when the commit just written to $tmp/commit matches, 1 when not; exits 2 on error.
commit_has() {
  local status=0
  grep -a -q "$@" -- "$tmp/commit" || status=$?
  ((status <= 1)) || { echo "privacy-scan: grep failed on commit $sha (exit $status)" >&2; exit 2; }
  return "$status"
}
scanned=0
while read -r sha; do
  [[ -n "$sha" ]] || continue
  # Written to a file, never piped into grep -q: under pipefail an early grep exit kills git show with SIGPIPE and the
  # match would read as a clean commit. A root commit is shown as a creation whatever log.showRoot says; a merge is
  # diffed against its first parent, which shows all it adds, its resolution included; binary patches are read as text.
  git -c log.showRoot=true show --format='%B' --patch --diff-merges=first-parent --text --no-textconv --no-ext-diff --no-color "$sha" -- > "$tmp/commit" ||
    { echo "privacy-scan: cannot read commit $sha" >&2; exit 2; }
  if commit_has -i -F -f "$clean"; then
    echo "privacy-scan: commit $sha: matches a private pattern"
    found=1
  fi
  if commit_has -P -e "$addresses"; then
    echo "privacy-scan: commit $sha: contains a private network address"
    found=1
  fi
  scanned=$((scanned + 1))
done <<<"$listed"
if ((scanned != expected)); then
  echo "privacy-scan: scanned $scanned of $expected commits in $range; the scan is incomplete" >&2
  exit 2
fi
files=$(git ls-files | wc -l) || { echo "privacy-scan: cannot list the tracked files" >&2; exit 2; }
if ((found)); then exit 1; fi
echo "privacy-scan ok: $((files)) tracked files, $scanned commits"
