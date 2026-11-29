#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Rejects commits whose author or committer email is not a GitHub noreply address (spec §12.4).
#   scripts/check-identity.sh --pending   check the identity the next commit will use (pre-commit)
#   scripts/check-identity.sh <rev-range> check every commit in the range, e.g. HEAD or base..head
# Committer `noreply@github.com` is accepted: GitHub's web-flow commits merges made in its UI.
set -euo pipefail

noreply='^[^@[:space:]]+@users\.noreply\.github\.com$'
web_flow='^noreply@github\.com$'

email_of() { sed -E 's/.*<([^>]*)>.*/\1/'; }

# The one email check. check_email <label> <role: author|committer> <email>; returns 1 and reports when not allowed.
check_email() {
  local label=$1 role=$2 email=$3
  [[ "$email" =~ $noreply ]] && return 0
  [[ "$role" == committer && "$email" =~ $web_flow ]] && return 0
  echo "identity: $label $role email '$email' is not a GitHub noreply address" >&2
  return 1
}

status=0
if [[ "${1:-}" == "--pending" ]]; then
  check_email "pending" author "$(git var GIT_AUTHOR_IDENT | email_of)" || status=1
  check_email "pending" committer "$(git var GIT_COMMITTER_IDENT | email_of)" || status=1
else
  range=${1:?usage: scripts/check-identity.sh --pending | <rev-range>}
  log=$(git log --format='%H %ae %ce' --end-of-options "$range") || { echo "identity: cannot read history for range '$range'" >&2; exit 2; }
  while [[ -n "$log" ]] && read -r sha author committer; do
    check_email "commit $sha" author "$author" || status=1
    check_email "commit $sha" committer "$committer" || status=1
  done <<<"$log"
fi
exit "$status"
