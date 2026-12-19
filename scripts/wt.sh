#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# One worktree per M1 task, each with its own cargo target dir, gungraun home and CMake build dir,
# so only the main checkout ever builds into $HOME/.cache/paperline/target itself.
# Usage: scripts/wt.sh add <id> | rm <id> [--force] | list        (id: a5, c10, e14 ...)
# rm refuses a worktree with uncommitted changes or untracked files (ignored files do not count)
# unless --force is given, and deletes branch m1-<id> only when it is merged into m1.
set -euo pipefail

root=${PAPERLINE_WT_ROOT:-$HOME/.cache/paperline}
cmd=${1:-}
id=${2:-}

usage() { echo "usage: scripts/wt.sh add <id> | rm <id> [--force] | list" >&2; exit 2; }
valid_id() { [[ "$1" =~ ^[a-f][0-9]{1,2}[a-z]?$ ]]; }
need_id() { valid_id "$id" || { echo "wt: id must look like a5, c10 or a5b (got '$id')" >&2; exit 2; }; }

case "$cmd" in
  add)
    (($# == 2)) || usage
    need_id
    git rev-parse --verify -q m1 >/dev/null || { echo "wt: branch m1 does not exist" >&2; exit 1; }
    [[ ! -e "$root/wt/$id" ]] || { echo "wt: $root/wt/$id already exists" >&2; exit 1; }
    mkdir -p "$root/wt"
    git worktree add -q -b "m1-$id" "$root/wt/$id" m1
    # Hooks and the commit identity live in the main checkout's .git/config and are shared by worktrees.
    printf 'export CARGO_TARGET_DIR="%s" GUNGRAUN_HOME="%s" PL_BUILD="%s"\n' \
      "$root/target/wt-$id" "$root/gungraun/wt-$id" "$root/build-wt-$id"
    ;;
  rm)
    force=0
    if (($# == 3)) && [[ "$3" == --force ]]; then force=1; elif (($# != 2)); then usage; fi
    need_id
    wt="$root/wt/$id"
    [[ -d "$wt" ]] || { echo "wt: no worktree $wt" >&2; exit 1; }
    # Everything is checked before anything is deleted.
    if ((force == 0)); then
      if ! changes=$(git -C "$wt" status --porcelain); then
        echo "wt: cannot read the status of $wt; nothing removed" >&2
        exit 1
      fi
      if [[ -n "$changes" ]]; then
        echo "wt: $wt has uncommitted changes or untracked files; nothing removed (commit them, or pass --force to discard them)" >&2
        exit 1
      fi
    fi
    merged=0
    if git rev-parse --verify -q "refs/heads/m1-$id" >/dev/null && git merge-base --is-ancestor "m1-$id" m1; then
      merged=1
    fi
    if ((force == 1)); then git worktree remove --force "$wt"; else git worktree remove "$wt"; fi
    git worktree prune
    rm -rf -- "$root/target/wt-$id" "$root/gungraun/wt-$id" "$root/build-wt-$id"
    if ((merged == 1)); then
      # -D, not -d: -d asks whether the branch is merged into HEAD, which need not be m1; the
      # merge-base check above has already proved it is merged into m1.
      git branch -q -D "m1-$id"
      echo "wt: removed $id and merged branch m1-$id"
    else
      echo "wt: removed $id; branch m1-$id is not merged into m1 and was kept"
    fi
    ;;
  list)
    (($# == 1)) || usage
    git worktree list --porcelain | awk -v root="$root/wt/" '
      /^worktree / { path = substr($0, 10) }
      /^branch /   { branch = $2; sub("refs/heads/", "", branch)
                     if (index(path, root) == 1) printf "%s\t%s\t%s\n", substr(path, length(root) + 1), branch, path }'
    ;;
  *)
    usage
    ;;
esac
