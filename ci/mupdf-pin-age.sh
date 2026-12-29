#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# The MuPDF pin-age check of the nightly `osv` job (G53): a warning, never a failure, when MuPDF has a stable release
# newer than the one Paperline pins. OSV-Scanner cannot see every MuPDF fix (in the pinned 1.27.2 it missed
# CVE-2026-3308 and CVE-2026-41254), so a clean scan does not mean MuPDF is current. The job is already red on real
# findings while the pin stays (no mupdf-rs fork: G51 was declined), so a failure here would add nothing.
#   ci/mupdf-pin-age.sh <mupdf-rs clone>
# The pin: the clone's HEAD (the mupdf-rs revision) and the MuPDF commit its mupdf-sys/mupdf submodule records. MuPDF's
# tags come from `git ls-remote --tags https://github.com/ArtifexSoftware/mupdf`: tags only, no API and no token, run
# outside any repository with no credential helper and a 120 s limit. A stable release is a tag x.y.z of digits only
# (at most 9 per part), so rc and beta tags, the old two-part ones and the -so- builds never count; an annotated tag
# counts for the commit it peels to. The pinned version is the stable tag on the pinned commit. Versions compare part
# by part as numbers: 1.28.10 is newer than 1.28.7.
# Output, each also one line in $GITHUB_STEP_SUMMARY when that is set:
#   newer        ::warning:: "MuPDF <newest> is out; Paperline is pinned to <pinned> (mupdf-rs <rev7>); ..."
#   up to date   "MuPDF <pinned> is the newest stable release, and Paperline pins it (mupdf-rs <rev7>)."
#   cannot tell  ::warning:: naming why: no clone or no submodule, git ls-remote failing or timing out, output that is
#                not `<40 hex>\trefs/tags/<name>` lines, no stable tag, or none on the pinned commit. Never "up to date".
# Exit 0 in all of these; 2 only for usage. scripts/tests/mupdf-pin-age.test.sh runs every branch with a fake
# `git ls-remote` (ci.yml, job tripwire-tests).
set -euo pipefail
export LC_ALL=C
url=https://github.com/ArtifexSoftware/mupdf
title='MuPDF pin age'
if (($# != 1)); then
  echo "usage: ci/mupdf-pin-age.sh <mupdf-rs clone>" >&2
  exit 2
fi
clone=$1

# summary <line>: one line in the job's step summary, when there is one
summary() {
  if [[ -n ${GITHUB_STEP_SUMMARY:-} ]] && ! { printf '%s\n' "$1" >>"$GITHUB_STEP_SUMMARY"; } 2>/dev/null; then
    echo "::warning title=$title::cannot write the step summary"
  fi
  return 0
}
# warn <message>: a GitHub warning annotation (% and line ends escaped as the runner expects)
warn() {
  local m=${1//%/%25}
  m=${m//$'\r'/%0D}
  m=${m//$'\n'/%0A}
  echo "::warning title=$title::$m"
}
# unknown <why>: the check cannot decide; say so and stop, never as "up to date"
unknown() {
  warn "cannot tell whether MuPDF has a newer stable release: $1"
  summary "MuPDF pin age unknown: $1"
  exit 0
}

rs=$(git -C "$clone" rev-parse --verify -q 'HEAD^{commit}' 2>/dev/null) || unknown "no mupdf-rs commit in $clone"
rs=${rs:0:7}
entry=$(git -C "$clone" ls-tree HEAD -- mupdf-sys/mupdf 2>/dev/null) || entry=
re=$'^160000 commit ([0-9a-f]{40})\tmupdf-sys/mupdf$'
[[ $entry =~ $re ]] || unknown "mupdf-rs $rs has no mupdf-sys/mupdf submodule"
pin=${BASH_REMATCH[1]}

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
rc=0
GIT_TERMINAL_PROMPT=0 timeout 120 git -C "$tmp" -c credential.helper= ls-remote --tags "$url" >"$tmp/tags" 2>"$tmp/err" || rc=$?
if [[ -s $tmp/err ]]; then sed 's/^/git ls-remote: /' "$tmp/err" >&2; fi
((rc != 124)) || unknown "git ls-remote did not answer within 120 s"
((rc == 0)) || unknown "git ls-remote failed (exit $rc)"

declare -A commit_of=() peeled=()
re=$'^([0-9a-f]{40})\trefs/tags/([^[:space:]]+)$'
n=0
while IFS= read -r line || [[ -n $line ]]; do
  n=$((n + 1))
  [[ $line =~ $re ]] || unknown "line $n of git ls-remote's output is not '<sha>\\trefs/tags/<name>'"
  sha=${BASH_REMATCH[1]} tag=${BASH_REMATCH[2]}
  if [[ $tag == *'^{}' ]]; then
    tag=${tag%'^{}'}
    commit_of[$tag]=$sha
    peeled[$tag]=1
  elif [[ -z ${peeled[$tag]+x} ]]; then
    commit_of[$tag]=$sha
  fi
done <"$tmp/tags"
((n)) || unknown "git ls-remote listed no tags"

# newer <a> <b>: whether stable version a is newer than b, part by part as numbers
newer() {
  local -a x y
  local i
  IFS=. read -r -a x <<<"$1"
  IFS=. read -r -a y <<<"$2"
  for i in 0 1 2; do
    if ((10#${x[i]} != 10#${y[i]})); then
      ((10#${x[i]} > 10#${y[i]}))
      return
    fi
  done
  return 1
}
stable='^[0-9]{1,9}[.][0-9]{1,9}[.][0-9]{1,9}$'
newest='' pinned=''
for tag in "${!commit_of[@]}"; do
  [[ $tag =~ $stable ]] || continue
  if [[ -z $newest ]] || newer "$tag" "$newest"; then newest=$tag; fi
  if [[ ${commit_of[$tag]} == "$pin" ]] && { [[ -z $pinned ]] || newer "$tag" "$pinned"; }; then pinned=$tag; fi
done
[[ -n $newest ]] || unknown "none of the ${#commit_of[@]} tags is a stable x.y.z release"
[[ -n $pinned ]] || unknown "no stable x.y.z tag points at the pinned MuPDF commit ${pin:0:7} (mupdf-rs $rs); the newest stable release is $newest"

if newer "$newest" "$pinned"; then
  msg="MuPDF $newest is out; Paperline is pinned to $pinned (mupdf-rs $rs); the scanner cannot see every MuPDF fix."
  warn "$msg"
else
  msg="MuPDF $pinned is the newest stable release, and Paperline pins it (mupdf-rs $rs)."
  echo "$title: $msg"
fi
summary "$msg"
