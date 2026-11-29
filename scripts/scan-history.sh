#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Full-history secret scan (spec §12.4): gitleaks over every commit reachable from any ref of the repository this is
# run in. Fails closed: a scan that errors, or that covers fewer commits than the history holds, is never a pass.
# The publish gate, CI and scripts/guardrail-selftest.sh all run this one command.
# Usage: scripts/scan-history.sh
# Exit: 0 = no leaks, 1 = leaks found (printed redacted), 2 = error or incomplete scan.
set -euo pipefail

if ! root=$(git rev-parse --show-toplevel); then
  echo "scan-history: not inside a git work tree" >&2
  exit 2
fi
cd "$root"
if ! command -v gitleaks >/dev/null 2>&1; then
  echo "scan-history: gitleaks is not installed" >&2
  exit 2
fi
# The repository's own .gitleaks.toml (or the built-in rules) decides what is a leak, never the environment.
unset GITLEAKS_CONFIG GITLEAKS_CONFIG_TOML
# A shallow clone hides history from git log, so the scan would pass on commits it never saw (CI: fetch-depth 0).
if [[ "$(git rev-parse --is-shallow-repository)" != false ]]; then
  echo "scan-history: $root is a shallow clone; fetch the full history first" >&2
  exit 2
fi
# gitleaks counts a commit as scanned when its diff carries content. That always includes every non-merge commit that
# adds a line (it also counts binary additions and edits that only delete lines), so this is a lower bound for the
# scan. It is not `git rev-list --all --count`: merges, empty commits, pure renames and mode or deletion-only commits
# carry no content and are not counted.
if ! expected=$(git log --all --no-merges --numstat --format='tformat:@commit' |
  awk '$0 == "@commit" { counted = 0; next } !counted && /^[1-9][0-9]*\t/ { n++; counted = 1 } END { print n + 0 }'); then
  echo "scan-history: cannot read the history" >&2
  exit 2
fi

out=$(mktemp)
trap 'rm -f "$out"' EXIT
code=0
# --exit-code 3 tells "leaks found" apart from gitleaks' own failures (exit 1); git errors exit 0 and only log ERR.
gitleaks git --redact --no-banner --no-color --verbose --exit-code 3 --log-opts=--all . >"$out" 2>&1 || code=$?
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
