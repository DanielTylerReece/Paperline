#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Tests scripts/privacy-scan.sh in throwaway repositories: a clean tree passes; a private pattern in a tracked
# file, in the message alone of an empty commit, in a removed line of the history, deep in a large patch, in a binary
# file, in a root commit's patch and in a line that only a merge's resolution adds is each found, in any letter case
# and whatever whitespace surrounds it in the patterns file, and the matched text is never printed; a private network
# address of every refused range (zero-padded octets, and next to a word's dot or colon, included) is found in the
# tree, in a removed line and in a commit message, the allow-listed forms pass, and octet runs inside longer numbers
# pass; unsafe or empty pattern files, a pattern git grep cannot match, a second range or patterns file, a missing
# --patterns value and a directory outside any work tree are refused; -h prints the usage line only; and the scan
# fails closed (exit 2) on a range that does not resolve, a shallow clone, a commit list that comes back short, a
# temporary directory it cannot create, and a git or grep error in the tree or the commit scan (test doubles of git and
# grep inject the last four). The private addresses are assembled at run time, so this file holds none. Needs git,
# grep (with -P) and coreutils.
# shellcheck disable=SC2016 # check evals its condition after each scan, so its expansions are single-quoted on purpose
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
scan="$root/scripts/privacy-scan.sh"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
fail=0
check() { if eval "$2"; then echo "PASS $1"; else echo "FAIL $1"; fail=1; fi; }
dot() { local IFS=.; echo "$*"; }
usage_line="usage: scripts/privacy-scan.sh --patterns <file> [<rev-range>]"

git -C "$work" init -q repo
repo="$work/repo"
git -C "$repo" config user.name t && git -C "$repo" config user.email 0+t@users.noreply.github.com
printf 'hello\n' > "$repo/a.txt" && git -C "$repo" add a.txt && git -C "$repo" commit -q -m base
base=$(git -C "$repo" rev-parse HEAD)
printf '# private patterns\n\nsecret-host-q7\n' > "$work/patterns" && chmod 600 "$work/patterns"

out=$(cd "$repo" && "$scan" --patterns "$work/patterns" "$base..HEAD" 2>&1) && st=0 || st=$?
check clean '[[ $st == 0 && $out == "privacy-scan ok: 1 tracked files, 0 commits" ]]'

printf 'x secret-host-q7 y\n' > "$repo/b.txt" && git -C "$repo" add b.txt && git -C "$repo" commit -q -m add
out=$(cd "$repo" && "$scan" --patterns "$work/patterns" "$base..HEAD" 2>&1) && st=0 || st=$?
check tree '[[ $st == 1 ]] && grep -q "privacy-scan: b.txt:1: matches a private pattern" <<<"$out"'
check history-diff 'grep -q "privacy-scan: commit [0-9a-f]\{40\}: matches a private pattern" <<<"$out"'
check never-prints '! grep -q secret-host-q7 <<<"$out"'

git -C "$repo" rm -q b.txt && git -C "$repo" commit -q -m "remove; mentions secret-host-q7"
out=$(cd "$repo" && "$scan" --patterns "$work/patterns" "$base..HEAD" 2>&1) && st=0 || st=$?
check removed-still-found '[[ $st == 1 ]] && [[ $(grep -c "privacy-scan: commit" <<<"$out") == 2 ]]'

chmod 644 "$work/patterns"
out=$(cd "$repo" && "$scan" --patterns "$work/patterns" 2>&1) && st=0 || st=$?
check mode '[[ $st == 2 ]] && grep -q "mode 0600" <<<"$out"'
chmod 600 "$work/patterns" && cp "$work/patterns" "$repo/inside" && chmod 600 "$repo/inside"
out=$(cd "$repo" && "$scan" --patterns "$repo/inside" 2>&1) && st=0 || st=$?
check inside '[[ $st == 2 ]] && grep -q "outside the repository" <<<"$out"'
rm "$repo/inside"
out=$(cd "$repo" && "$scan" 2>&1) && st=0 || st=$?
check usage '[[ $st == 2 ]]'
out=$(cd "$repo" && "$scan" --patterns /dev/null 2>&1) && st=0 || st=$?
check not-a-file '[[ $st == 2 ]] && grep -q "^usage:" <<<"$out"'
out=$(cd "$repo" && "$scan" --patterns 2>&1) && st=0 || st=$?
check patterns-no-value '[[ $st == 2 ]] && grep -q "needs a file" <<<"$out"'
out=$(cd "$repo" && "$scan" --patterns "$work/patterns" "$base..HEAD" HEAD..HEAD 2>&1) && st=0 || st=$?
check two-ranges '[[ $st == 2 ]] && grep -q "one <rev-range> only" <<<"$out"'
out=$(cd "$repo" && "$scan" --patterns "$work/patterns" --patterns "$work/patterns" "$base..HEAD" 2>&1) && st=0 || st=$?
check two-patterns '[[ $st == 2 ]] && grep -q "one --patterns only" <<<"$out"'
# -h exits 0 wherever it stands, so its output must never read like a scan's.
out=$(cd "$repo" && "$scan" --patterns "$work/patterns" "$base..HEAD" -h 2>&1) && st=0 || st=$?
check help '[[ $st == 0 && $out == "'"$usage_line"'" ]]'
mkdir "$work/outside"
out=$(cd "$work/outside" && env GIT_CEILING_DIRECTORIES="$work" "$scan" --patterns "$work/patterns" 2>&1) && st=0 || st=$?
check outside-work-tree '[[ $st == 2 ]] && grep -q "not inside a git work tree" <<<"$out"'
printf '# only a comment\n\n   \n' > "$work/empty" && chmod 600 "$work/empty"
out=$(cd "$repo" && "$scan" --patterns "$work/empty" "$base..HEAD" 2>&1) && st=0 || st=$?
check no-patterns '[[ $st == 2 ]] && grep -q "has no patterns" <<<"$out"'
# git grep -F hands a pattern with metacharacters to PCRE2 as \Q...\E, so a literal \E in it ends the quoting early
# and the pattern never matches: refused, by line number only.
printf 'secret-host-q7\n# a comment\nC:\\Edge.y\n' > "$work/escape" && chmod 600 "$work/escape"
out=$(cd "$repo" && "$scan" --patterns "$work/escape" "$base..HEAD" 2>&1) && st=0 || st=$?
check escape-E '[[ $st == 2 ]] && grep -q "line 3 of the patterns file contains" <<<"$out" && ! grep -q "Edge" <<<"$out"'

out=$(cd "$repo" && "$scan" --patterns "$work/patterns" "nosuchref..HEAD" 2>&1) && st=0 || st=$?
check bad-range '[[ $st == 2 ]] && grep -q "cannot resolve the range" <<<"$out"'
git clone -q --depth 1 "file://$repo" "$work/shallow"
out=$(cd "$work/shallow" && "$scan" --patterns "$work/patterns" HEAD..HEAD 2>&1) && st=0 || st=$?
check shallow '[[ $st == 2 ]] && grep -q "shallow clone" <<<"$out"'
out=$(cd "$repo" && env TMPDIR="$work/no-such-dir" "$scan" --patterns "$work/patterns" "$base..HEAD" 2>&1) && st=0 || st=$?
check tmp-error '[[ $st == 2 ]] && grep -q "cannot create a temporary directory" <<<"$out"'

# Host and account names are case-insensitive, and a pattern keeps no surrounding blanks or carriage return (each
# would only narrow what it matches, so neither may hide a finding).
printf '\t SECRET-Host-Q7 \r\n' > "$work/sloppy" && chmod 600 "$work/sloppy"
printf 'see Secret-Host-q7 here\n' > "$repo/e.txt" && git -C "$repo" add e.txt && git -C "$repo" commit -q -m "add e"
out=$(cd "$repo" && "$scan" --patterns "$work/patterns" "HEAD~1..HEAD" 2>&1) && st=0 || st=$?
check case-insensitive '[[ $st == 1 ]] && grep -q "privacy-scan: e.txt:1: matches a private pattern" <<<"$out" && [[ $(grep -c "privacy-scan: commit" <<<"$out") == 1 ]]'
out=$(cd "$repo" && "$scan" --patterns "$work/sloppy" "HEAD~1..HEAD" 2>&1) && st=0 || st=$?
check pattern-whitespace '[[ $st == 1 ]] && grep -q "privacy-scan: e.txt:1: matches a private pattern" <<<"$out" && ! grep -qi secret-host-q7 <<<"$out"'
git -C "$repo" rm -q e.txt && git -C "$repo" commit -q -m "drop e"

# Empty commits: the message is all there is to find.
git -C "$repo" commit -q --allow-empty -m "mentions secret-host-q7"
out=$(cd "$repo" && "$scan" --patterns "$work/patterns" "HEAD~1..HEAD" 2>&1) && st=0 || st=$?
check message-pattern '[[ $st == 1 ]] && [[ $(grep -c "^privacy-scan: " <<<"$out") == 1 ]] && grep -q "privacy-scan: commit $(git -C "$repo" rev-parse HEAD): matches a private pattern" <<<"$out"'
git -C "$repo" commit -q --allow-empty -m "server at $(dot 10 9 8 7) for now"
out=$(cd "$repo" && "$scan" --patterns "$work/patterns" "HEAD~1..HEAD" 2>&1) && st=0 || st=$?
check message-address '[[ $st == 1 ]] && [[ $(grep -c "^privacy-scan: " <<<"$out") == 1 ]] && grep -q "privacy-scan: commit $(git -C "$repo" rev-parse HEAD): contains a private network address" <<<"$out"'

git -C "$work" init -q repo2
repo2="$work/repo2"
git -C "$repo2" config user.name t && git -C "$repo2" config user.email 0+t@users.noreply.github.com
printf 'hello\n' > "$repo2/a.txt" && git -C "$repo2" add a.txt && git -C "$repo2" commit -q -m base
base2=$(git -C "$repo2" rev-parse HEAD)
# The pattern on the first line of a 2 MB patch: a scan that pipes git show into grep -q under pipefail loses it
# (grep exits at the match, git show dies of SIGPIPE, the pipeline reports failure, the commit reads as clean).
{ echo secret-host-q7; seq 1 300000; } > "$repo2/big.txt" && git -C "$repo2" add big.txt && git -C "$repo2" commit -q -m big
git -C "$repo2" rm -q big.txt && git -C "$repo2" commit -q -m gone
out=$(cd "$repo2" && "$scan" --patterns "$work/patterns" "$base2..HEAD" 2>&1) && st=0 || st=$?
check large-patch '[[ $st == 1 ]] && [[ $(grep -c "privacy-scan: commit" <<<"$out") == 2 ]] && ! grep -q secret-host-q7 <<<"$out"'
printf 'PNG\0\0secret-host-q7\0\n' > "$repo2/bin.dat" && git -C "$repo2" add bin.dat && git -C "$repo2" commit -q -m bin
out=$(cd "$repo2" && "$scan" --patterns "$work/patterns" "HEAD~1..HEAD" 2>&1) && st=0 || st=$?
check binary '[[ $st == 1 ]] && grep -q "privacy-scan: bin.dat:1: matches a private pattern" <<<"$out" && [[ $(grep -c "privacy-scan: commit" <<<"$out") == 1 ]]'

git -C "$work" init -q repo3
repo3="$work/repo3"
git -C "$repo3" config user.name t && git -C "$repo3" config user.email 0+t@users.noreply.github.com
printf 'hello\n' > "$repo3/a.txt" && git -C "$repo3" add a.txt && git -C "$repo3" commit -q -m base
# One address of every refused range, its edges included, upper-case IPv6, zero-padded octets, and addresses right
# after a word's dot or colon (a host label, a key).
private=("$(dot 10 1 2 3)" "$(dot 10 255 255 255)" "$(dot 172 16 0 1)" "$(dot 172 31 255 255)" "$(dot 192 168 7 20)"
  "$(dot 100 64 0 1)" "$(dot 100 127 255 254)" "$(dot 169 254 1 1)" "$(printf 'f%s00::1' c)" "$(printf 'f%s12:3456::1' d)"
  "$(printf 'fe%s0::1' 8)" "$(printf 'feb%s::2' f)" "$(printf 'F%s12:ABCD:0:0:0:0:0:9' D)"
  "$(dot 192 168 001 010)" "$(dot 010 001 002 003)" "see.$(dot 10 1 2 3)" "app.$(dot 10 0 0 1).nip.io"
  "addr:$(printf 'f%s00::1' d)" "ipv6:$(printf 'f%s00::1' d)" "remote:$(printf 'f%s00::1' d)"
  "inet6:$(printf 'fe%s0::1' 8)")
missed=0
for addr in "${private[@]}"; do
  printf 'server = http://[%s]:3000/ ok\n' "$addr" > "$repo3/c.txt" && git -C "$repo3" add c.txt && git -C "$repo3" commit -q -m "add c"
  out=$(cd "$repo3" && "$scan" --patterns "$work/patterns" "HEAD~1..HEAD" 2>&1) && st=0 || st=$?
  if [[ $st != 1 ]] || ! grep -q "privacy-scan: c.txt:1: contains a private network address" <<<"$out" ||
    ! grep -q "privacy-scan: commit [0-9a-f]\{40\}: contains a private network address" <<<"$out" || grep -qiF "$addr" <<<"$out"; then
    missed=$((missed + 1)) # counted, never printed
  fi
  git -C "$repo3" rm -q c.txt && git -C "$repo3" commit -q -m "drop c"
done
check address-ranges '[[ $missed == 0 ]]'
printf 'old = %s\n' "$(dot 192 168 0 9)" > "$repo3/d.txt" && git -C "$repo3" add d.txt && git -C "$repo3" commit -q -m "add d"
git -C "$repo3" rm -q d.txt && git -C "$repo3" commit -q -m "drop d"
out=$(cd "$repo3" && "$scan" --patterns "$work/patterns" "HEAD~2..HEAD" 2>&1) && st=0 || st=$?
check address-history '[[ $st == 1 ]] && [[ $(grep -c "contains a private network address" <<<"$out") == 2 ]] && ! grep -q "d.txt" <<<"$out"'
# Documentation, loopback and unspecified addresses; an fd00 group that is not the first group of its address (after
# a hex group's colon, or after ::) is no ULA address.
printf '%s\n' 192.0.2.1 198.51.100.7 203.0.113.9 "http://[2001:db8::1]:3000/" 2001:DB8:0:0:8:800:200C:417A 127.0.0.1 \
  127.255.255.254 0.0.0.0 "::" "::1" "2001:db8:fd00::1" "2001:db8::fd00:0:1" "see.192.0.2.1" > "$repo3/allowed.txt"
git -C "$repo3" add allowed.txt && git -C "$repo3" commit -q -m allowed
out=$(cd "$repo3" && "$scan" --patterns "$work/patterns" "HEAD~1..HEAD" 2>&1) && st=0 || st=$?
check allow-listed '[[ $st == 0 ]]'
# Octet runs inside longer numbers, and the neighbours just outside each refused range: none is an address it refuses.
printf '%s\n' "version 110.10.1.5" "1.10.0.0.1" "10.0.0.256" "10.0.0.0256" "192.168.1.1.5" "2.192.168.1.1" \
  "172.15.255.255" "172.32.0.1" "100.63.255.255" "100.128.0.1" "169.253.1.1" "192.169.0.1" "11.0.0.1" "fbff::1" \
  "fec0::1" "afd12:3456::1" > "$repo3/near.txt"
git -C "$repo3" add near.txt && git -C "$repo3" commit -q -m near
out=$(cd "$repo3" && "$scan" --patterns "$work/patterns" "HEAD~1..HEAD" 2>&1) && st=0 || st=$?
check octet-boundaries '[[ $st == 0 ]]'

git -C "$work" init -q repo4
repo4="$work/repo4"
git -C "$repo4" config user.name t && git -C "$repo4" config user.email 0+t@users.noreply.github.com
# With log.showRoot=false, git show prints a root commit's message without its patch.
git -C "$repo4" config log.showRoot false
printf 'x secret-host-q7\n' > "$repo4/r.txt" && git -C "$repo4" add r.txt && git -C "$repo4" commit -q -m root
git -C "$repo4" rm -q r.txt && git -C "$repo4" commit -q -m clean
out=$(cd "$repo4" && "$scan" --patterns "$work/patterns" HEAD 2>&1) && st=0 || st=$?
check root-commit '[[ $st == 1 ]] && [[ $(grep -c "privacy-scan: commit" <<<"$out") == 2 ]]'
# An evil merge: a line that neither parent has, added in the merge's own resolution.
trunk=$(git -C "$repo4" symbolic-ref --short HEAD)
git -C "$repo4" checkout -q -b side
printf 'side\n' > "$repo4/s.txt" && git -C "$repo4" add s.txt && git -C "$repo4" commit -q -m side
git -C "$repo4" checkout -q "$trunk"
printf 'trunk\n' > "$repo4/m.txt" && git -C "$repo4" add m.txt && git -C "$repo4" commit -q -m trunk
before=$(git -C "$repo4" rev-parse HEAD)
git -C "$repo4" merge -q --no-ff --no-commit side > /dev/null 2>&1
printf 'x secret-host-q7\n' >> "$repo4/s.txt" && git -C "$repo4" add s.txt && git -C "$repo4" commit -q -m merge
git -C "$repo4" rm -q s.txt && git -C "$repo4" commit -q -m "drop s"
out=$(cd "$repo4" && "$scan" --patterns "$work/patterns" "$before..HEAD" 2>&1) && st=0 || st=$?
check evil-merge '[[ $st == 1 ]] && [[ $(grep -c "privacy-scan: commit" <<<"$out") == 2 ]] && grep -q "privacy-scan: commit $(git -C "$repo4" rev-parse HEAD^): matches a private pattern" <<<"$out"'

mkdir "$work/bin" "$work/grep-bin"
real_git=$(command -v git)
cat > "$work/bin/git" <<EOF
#!/usr/bin/env bash
# Test double: FAKE_GIT_FAIL=<subcommand> fails that subcommand; FAKE_GIT_EMPTY_REVLIST=1 makes rev-list (without
# --count) print nothing, as a scan that silently lost its commit list would see it. Leading -c options are skipped.
args=("\$@")
i=0
while [[ "\${args[i]-}" == -c ]]; do i=\$((i + 2)); done
sub=\${args[i]-}
if [[ "\$sub" == "\${FAKE_GIT_FAIL-}" ]]; then echo "fatal: injected failure" >&2; exit 128; fi
if [[ "\$sub" == rev-list && -n "\${FAKE_GIT_EMPTY_REVLIST-}" && " \$* " != *" --count "* ]]; then exit 0; fi
exec "$real_git" "\$@"
EOF
cat > "$work/grep-bin/grep" <<'EOF'
#!/usr/bin/env bash
# Test double: every grep fails as GNU grep does on an error (exit 2).
echo "grep: injected failure" >&2
exit 2
EOF
chmod +x "$work/bin/git" "$work/grep-bin/grep"
commits=$(git -C "$repo" rev-list --count "$base..HEAD")
out=$(cd "$repo" && env PATH="$work/bin:$PATH" FAKE_GIT_EMPTY_REVLIST=1 "$scan" --patterns "$work/patterns" "$base..HEAD" 2>&1) && st=0 || st=$?
check incomplete '[[ $st == 2 ]] && grep -q "scanned 0 of '"$commits"' commits" <<<"$out"'
out=$(cd "$repo" && env PATH="$work/grep-bin:$PATH" "$scan" --patterns "$work/patterns" "$base..HEAD" 2>&1) && st=0 || st=$?
check commit-grep-error '[[ $st == 2 ]] && grep -q "grep failed on commit" <<<"$out" && ! grep -q "privacy-scan ok" <<<"$out"'
out=$(cd "$repo" && env PATH="$work/bin:$PATH" FAKE_GIT_FAIL=grep "$scan" --patterns "$work/patterns" "$base..HEAD" 2>&1) && st=0 || st=$?
check grep-error '[[ $st == 2 ]] && grep -q "git grep failed" <<<"$out" && ! grep -q "privacy-scan ok" <<<"$out"'
out=$(cd "$repo" && env PATH="$work/bin:$PATH" FAKE_GIT_FAIL=show "$scan" --patterns "$work/patterns" "$base..HEAD" 2>&1) && st=0 || st=$?
check show-error '[[ $st == 2 ]] && grep -q "cannot read commit" <<<"$out" && ! grep -q "privacy-scan ok" <<<"$out"'
exit "$fail"
