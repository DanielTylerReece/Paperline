#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Tests for scripts/wt.sh in a throwaway repository. Run: scripts/tests/wt.test.sh
set -euo pipefail
script="$(cd "$(dirname "$0")/.." && pwd)/wt.sh"
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
failures=0
check() { # <description> <command...>
  local what=$1; shift
  if "$@" >/dev/null 2>&1; then echo "ok   $what"; else echo "FAIL $what"; failures=$((failures + 1)); fi
}
refuse() { # <description> <command...>
  local what=$1; shift
  if "$@" >/dev/null 2>&1; then echo "FAIL $what (succeeded)"; failures=$((failures + 1)); else echo "ok   $what"; fi
}

git init -q -b main "$dir/repo"
cd "$dir/repo"
git -c user.name=t -c user.email=t@users.noreply.github.com commit -q --allow-empty -m init
git branch m1
export PAPERLINE_WT_ROOT="$dir/cache"

out=$("$script" add a5)
want="export CARGO_TARGET_DIR=\"$dir/cache/target/wt-a5\" GUNGRAUN_HOME=\"$dir/cache/gungraun/wt-a5\" PL_BUILD=\"$dir/cache/build-wt-a5\""
check "add prints the three exports on one line" test "$out" = "$want"
check "worktree directory exists" test -d "$dir/cache/wt/a5"
check "branch m1-a5 exists" git rev-parse --verify -q m1-a5
check "worktree is on m1-a5" test "$(git -C "$dir/cache/wt/a5" branch --show-current)" = m1-a5
check "list shows the worktree" bash -c "'$script' list | grep -q $'^a5\tm1-a5\t$dir/cache/wt/a5\$'"
refuse "adding the same id twice fails" "$script" add a5
refuse "an id outside the pattern is refused" "$script" add ../x
refuse "an id outside the pattern is refused (uppercase)" "$script" add A5
refuse "unknown subcommand fails" "$script" frob a5

mkdir -p "$dir/cache/target/wt-a5" "$dir/cache/gungraun/wt-a5" "$dir/cache/build-wt-a5"
git -C "$dir/cache/wt/a5" -c user.name=t -c user.email=t@users.noreply.github.com commit -q --allow-empty -m work
"$script" rm a5 >/dev/null
check "rm removes the worktree" test ! -e "$dir/cache/wt/a5"
check "rm removes the target dir" test ! -e "$dir/cache/target/wt-a5"
check "rm removes the gungraun dir" test ! -e "$dir/cache/gungraun/wt-a5"
check "rm removes the build dir" test ! -e "$dir/cache/build-wt-a5"
check "rm keeps an unmerged branch" git rev-parse --verify -q m1-a5
git checkout -q m1
git -c user.name=t -c user.email=t@users.noreply.github.com merge -q --no-ff -m merge m1-a5
"$script" add a6 >/dev/null && "$script" rm a6 >/dev/null
check "rm deletes a branch already merged into m1" bash -c "! git rev-parse --verify -q m1-a6"
refuse "rm of an unknown id fails" "$script" rm b9

[[ "$failures" == 0 ]] || { echo "$failures failing"; exit 1; }
echo "all wt tests passed"
