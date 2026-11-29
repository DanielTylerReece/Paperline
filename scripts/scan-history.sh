#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Full-history secret scan (spec §12.4): gitleaks over every commit reachable from any ref of the repository this is
# run in. Fails closed: a scan that errors, or that covers fewer commits than the history holds, is never a pass.
# The publish gate, CI and scripts/guardrail-selftest.sh all run this one command.
# Usage: scripts/scan-history.sh
# Exit: 0 = no leaks, 1 = leaks found (printed redacted), 2 = error or incomplete scan.
set -euo pipefail
# Read every object as stored: a replace ref (refs/replace/) must not show the scan another blob or commit than the ones
# the history holds. Inherited by the git that gitleaks runs.
export GIT_NO_REPLACE_OBJECTS=1

if ! root=$(git rev-parse --show-toplevel); then
  echo "scan-history: not inside a git work tree" >&2
  exit 2
fi
cd "$root"
if ! command -v gitleaks >/dev/null 2>&1; then
  echo "scan-history: gitleaks is not installed" >&2
  exit 2
fi
# A shallow clone hides history from git log, so the scan would pass on commits it never saw (CI: fetch-depth 0).
if [[ "$(git rev-parse --is-shallow-repository)" != false ]]; then
  echo "scan-history: $root is a shallow clone; fetch the full history first" >&2
  exit 2
fi
# The committed .gitleaks.toml decides what is a leak, never the environment (GITLEAKS_CONFIG*) or the work tree:
# gitleaks reads it from here, so an edited, untracked, ignored or deleted copy would change the verdict without a
# commit. Compared by content, so index flags (assume-unchanged, skip-worktree) and status settings cannot hide a
# difference.
unset GITLEAKS_CONFIG GITLEAKS_CONFIG_TOML
committed=$(git rev-parse --verify --quiet "HEAD:.gitleaks.toml" || true)
current=
if [[ -L .gitleaks.toml || (-e .gitleaks.toml && ! -f .gitleaks.toml) ]]; then
  echo "scan-history: .gitleaks.toml is not a regular file" >&2
  exit 2
elif [[ -f .gitleaks.toml ]] && ! current=$(git hash-object -- .gitleaks.toml); then
  echo "scan-history: cannot read .gitleaks.toml" >&2
  exit 2
fi
if [[ "$current" != "$committed" ]]; then
  echo "scan-history: .gitleaks.toml differs from HEAD (edited, untracked, ignored or deleted); commit or restore it first" >&2
  exit 2
fi
# Only .gitleaks.toml allow-lists. gitleaks would also skip the findings listed in a .gitleaksignore here, so none may
# exist: not in HEAD, not in the index, not in the work tree (tracked, untracked or ignored). Its ignore path is an
# empty directory, so it never reads one from anywhere else either.
if ! head_files=$(git ls-tree -r --name-only HEAD) || ! index_files=$(git ls-files); then
  echo "scan-history: cannot list HEAD or the index" >&2
  exit 2
fi
if grep -qE '(^|/)\.gitleaksignore$' <<<"$head_files"$'\n'"$index_files" || [[ -e .gitleaksignore || -L .gitleaksignore ]]; then
  echo "scan-history: a .gitleaksignore exists (in HEAD, the index or the work tree); only .gitleaks.toml may allow-list" >&2
  exit 2
fi
config=()
if [[ -f .gitleaks.toml ]]; then
  config=(--config .gitleaks.toml) # by exact name: gitleaks would otherwise take a .gitleaks.json (or .yaml) first
fi

# The history is read with options that override every git setting that changes what a diff shows: the root commit's
# diff (log.showRoot), binary or -diff attributes (--text), textconv drivers, external diff tools and colour. A merge is
# diffed against its first parent, so content that exists only in a conflict resolution (an "evil merge", which GitHub's
# web UI can commit without any hook) is scanned too; without it, git log shows merges with no diff at all.
history_opts=(--all --root --diff-merges=first-parent --text --no-textconv --no-ext-diff --no-color)
# gitleaks counts a commit as scanned when its diff carries content. That always includes every commit (a merge against
# its first parent) that adds a line, and it also counts edits that only delete lines, so this is a lower bound for the
# scan. It is not `git rev-list --all --count`: empty commits, merges that add nothing to their first parent, pure renames
# and mode or deletion-only commits carry no content.
if ! expected=$(git log "${history_opts[@]}" --numstat --format='tformat:@commit' |
  awk '$0 == "@commit" { counted = 0; next } !counted && /^[1-9][0-9]*\t/ { n++; counted = 1 } END { print n + 0 }'); then
  echo "scan-history: cannot read the history" >&2
  exit 2
fi

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
out=$tmp/gitleaks.log
mkdir "$tmp/no-ignore"
code=0
# --exit-code 3 tells "leaks found" apart from gitleaks' own failures (exit 1); git errors exit 0 and only log ERR.
# --ignore-gitleaks-allow: only .gitleaks.toml allow-lists, never an inline `gitleaks:allow` comment.
gitleaks git "${config[@]}" --gitleaks-ignore-path "$tmp/no-ignore" --redact --no-banner --no-color --verbose \
  --ignore-gitleaks-allow --exit-code 3 --log-opts="${history_opts[*]}" . >"$out" 2>&1 || code=$?
cat "$out"
scanned=$(sed -nE 's/^[^ ]+ INF ([0-9]+) commits scanned\.$/\1/p' "$out" | tail -n 1)
errors=$(grep -cE '^[^ ]+ (ERR|FTL) ' "$out" || true)

if ((code != 0 && code != 3)); then
  echo "scan-history: gitleaks failed (exit $code)" >&2
  exit 2
fi
if ((code == 3)); then
  echo "scan-history: gitleaks found secrets in the history (redacted above)" >&2
  exit 1
fi
if ((errors > 0)); then
  echo "scan-history: gitleaks logged $errors error(s), so the scan is incomplete" >&2
  exit 2
fi
if [[ -z "$scanned" ]] || ((scanned == 0 || scanned < expected)); then
  echo "scan-history: gitleaks scanned ${scanned:-an unknown number of} commits, expected at least $expected (and more than 0)" >&2
  exit 2
fi
echo "scan-history: no leaks in $scanned commits (all refs; at least $expected expected)"
