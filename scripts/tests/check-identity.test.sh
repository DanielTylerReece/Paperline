#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Tests for scripts/check-identity.sh. Run: scripts/tests/check-identity.test.sh
set -euo pipefail
script="$(cd "$(dirname "$0")/.." && pwd)/check-identity.sh"
repo=$(mktemp -d)
trap 'rm -rf "$repo"' EXIT
git -C "$repo" init -q -b main
good='Test <1+test@users.noreply.github.com>'
failures=0

commit_as() { # <author ident> <committer ident>
  local a_name=${1% <*} a_mail=${1#*<} c_name=${2% <*} c_mail=${2#*<}
  GIT_AUTHOR_NAME=$a_name GIT_AUTHOR_EMAIL=${a_mail%>} GIT_COMMITTER_NAME=$c_name GIT_COMMITTER_EMAIL=${c_mail%>} \
    git -C "$repo" -c commit.gpgsign=false commit -q --allow-empty --no-verify -m test
}

expect() { # <expected exit> <description> <args...>
  local want=$1 what=$2; shift 2
  local got=0
  (cd "$repo" && "$script" "$@" >/dev/null 2>&1) || got=$?
  if [[ "$got" == "$want" ]]; then echo "ok   $what"; else echo "FAIL $what (exit $got, want $want)"; failures=$((failures + 1)); fi
}

commit_as "$good" "$good"
expect 0 "noreply author and committer pass" HEAD
commit_as "$good" "GitHub <noreply@github.com>"
expect 0 "GitHub web-flow committer passes" HEAD
commit_as "Someone <someone@example.com>" "$good"
expect 1 "personal author email fails" HEAD
expect 0 "range excluding the bad commit passes" HEAD~1
commit_as "$good" "Someone <someone@example.com>"
expect 1 "personal committer email fails" HEAD
expect 1 "range containing a bad commit fails" HEAD~2..HEAD

expect 2 "unresolvable range exits 2" nosuchref..HEAD
expect 2 "unresolvable single rev exits 2" nosuchref
expect 2 "option-like range --all is rejected (exit 2)" --all
expect 2 "option-like range --max-count=1 is rejected (exit 2)" --max-count=1

commit_as "Evil <x@evil.com@users.noreply.github.com>" "$good"
expect 1 "unanchored noreply suffix as author fails (range)" HEAD~1..HEAD
commit_as "$good" "Evil <x@evil.com@users.noreply.github.com>"
expect 1 "unanchored noreply suffix as committer fails (range)" HEAD~1..HEAD

commit_as "GitHub <noreply@github.com>" "$good"
expect 1 "noreply@github.com as author fails (range)" HEAD~1..HEAD
commit_as "$good" "GitHub <noreply@github.com>"
expect 0 "noreply@github.com as committer passes (range)" HEAD~1..HEAD

git -C "$repo" config user.name Test
git -C "$repo" config user.email 1+test@users.noreply.github.com
expect 0 "--pending passes with noreply config" --pending
git -C "$repo" config user.email someone@example.com
expect 1 "--pending fails with personal email" --pending
git -C "$repo" config user.email 'x@evil.com@users.noreply.github.com'
expect 1 "--pending fails on unanchored noreply suffix" --pending
git -C "$repo" config user.email noreply@github.com
expect 1 "--pending rejects noreply@github.com as author" --pending
# committer role: author from the environment is noreply, committer is the web-flow address
got=0
(cd "$repo" && GIT_AUTHOR_EMAIL=1+t@users.noreply.github.com GIT_COMMITTER_EMAIL=noreply@github.com "$script" --pending >/dev/null 2>&1) || got=$?
if [[ "$got" == 0 ]]; then echo "ok   --pending accepts noreply@github.com as committer"; else echo "FAIL --pending accepts noreply@github.com as committer (exit $got)"; failures=$((failures + 1)); fi

[[ "$failures" == 0 ]] || { echo "$failures failing"; exit 1; }
echo "all identity tests passed"
