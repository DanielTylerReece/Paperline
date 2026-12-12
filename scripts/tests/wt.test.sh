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
git_t() { git -c user.name=t -c user.email=t@users.noreply.github.com "$@"; }
work_commit() { # <worktree> <file>: a real commit on the worktree's branch
  echo "$2" >"$1/$2"
  git_t -C "$1" add "$2"
  git_t -C "$1" commit -q -m "work $2"
}
merge_into_m1() { # <branch>: merge it into m1, then return to the branch HEAD was on
  local was
  was=$(git branch --show-current)
  git checkout -q m1
  git_t merge -q --no-ff -m "merge $1" "$1"
  git checkout -q "$was"
}
dirs_of() { echo "$dir/cache/target/wt-$1" "$dir/cache/gungraun/wt-$1" "$dir/cache/build-wt-$1"; }

git init -q -b main "$dir/repo"
cd "$dir/repo"
printf 'ignored.out\n' >.gitignore
git add .gitignore
git_t commit -q -m init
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
refuse "an unknown option to rm is refused" "$script" rm a5 --frob
check "the worktree survives a refused rm" test -d "$dir/cache/wt/a5"

# shellcheck disable=SC2046 # one path per word
mkdir -p $(dirs_of a5)
work_commit "$dir/cache/wt/a5" a5.txt
"$script" rm a5 >/dev/null
check "rm removes the worktree" test ! -e "$dir/cache/wt/a5"
check "rm removes the target dir" test ! -e "$dir/cache/target/wt-a5"
check "rm removes the gungraun dir" test ! -e "$dir/cache/gungraun/wt-a5"
check "rm removes the build dir" test ! -e "$dir/cache/build-wt-a5"
check "rm keeps an unmerged branch" git rev-parse --verify -q m1-a5

# A branch with real commits, merged into m1 while the main checkout is on m1.
git checkout -q m1
"$script" add a6 >/dev/null
work_commit "$dir/cache/wt/a6" a6.txt
merge_into_m1 m1-a6
check "rm of a merged branch exits 0 with HEAD on m1" "$script" rm a6
check "rm deletes a branch already merged into m1" bash -c "! git rev-parse --verify -q m1-a6"

# The same with the main checkout on another branch, which does not contain the merge.
git checkout -q main
"$script" add a7 >/dev/null
work_commit "$dir/cache/wt/a7" a7.txt
merge_into_m1 m1-a7
check "rm of a merged branch exits 0 with HEAD elsewhere" "$script" rm a7
check "rm deletes the merged branch with HEAD elsewhere" bash -c "! git rev-parse --verify -q m1-a7"
check "rm with HEAD elsewhere removes the worktree" test ! -e "$dir/cache/wt/a7"

# A dirty worktree is refused without --force, and nothing is deleted.
"$script" add a8 >/dev/null
# shellcheck disable=SC2046 # one path per word
mkdir -p $(dirs_of a8)
work_commit "$dir/cache/wt/a8" a8.txt
echo changed >"$dir/cache/wt/a8/a8.txt"
refuse "rm refuses a worktree with a modified file" "$script" rm a8
check "the refused worktree is kept" test -f "$dir/cache/wt/a8/a8.txt"
check "the refused worktree's dirs are kept" bash -c "test -d '$dir/cache/target/wt-a8' && test -d '$dir/cache/gungraun/wt-a8' && test -d '$dir/cache/build-wt-a8'"
check "the refused worktree's branch is kept" git rev-parse --verify -q m1-a8
git -C "$dir/cache/wt/a8" checkout -q -- a8.txt
echo new >"$dir/cache/wt/a8/untracked.txt"
refuse "rm refuses a worktree with an untracked file" "$script" rm a8
check "the worktree with an untracked file is kept" test -f "$dir/cache/wt/a8/untracked.txt"
check "rm --force removes a dirty worktree" "$script" rm a8 --force
check "rm --force removed it" test ! -e "$dir/cache/wt/a8"
check "rm --force removes the dirs" bash -c "test ! -e '$dir/cache/target/wt-a8' && test ! -e '$dir/cache/build-wt-a8'"
check "rm --force keeps the unmerged branch" git rev-parse --verify -q m1-a8

# Ignored files (build leftovers such as .qmlls.ini) do not make a worktree dirty.
"$script" add a9 >/dev/null
echo x >"$dir/cache/wt/a9/ignored.out"
check "rm removes a worktree that holds only ignored files" "$script" rm a9
check "the worktree with ignored files is gone" test ! -e "$dir/cache/wt/a9"

refuse "rm of an unknown id fails" "$script" rm b9

[[ "$failures" == 0 ]] || { echo "$failures failing"; exit 1; }
echo "all wt tests passed"
