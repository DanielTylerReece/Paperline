#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Checks every GitHub Actions workflow in <dir> against Paperline's CI conventions (spec §16.3, M0):
#   spdx              line 1 is the SPDX licence line
#   permissions       the file has a top-level permissions block and it is exactly `contents: read` (an inline value
#                     such as write-all is refused); no job sets permissions
#   trigger           no pull_request_target or workflow_run (they run with secrets on fork code)
#   uses-pin          every `uses:` is a local action (./...) or owner/repo[/path]@<40 hex> # v<version>
#   arch-image        every archlinux image is the date-frozen digest the M0 jobs use
#   arch-date         ARCH_ARCHIVE_DATE is 2026/11/27 wherever it is set, and a file that uses the archlinux image
#                     sets it
#   secrets           no `secrets.` reference, no `secrets` inside a ${{ }} expression, no `secrets: inherit`
#                     (phase F needs none, so fork pull requests lose nothing)
#   download-checksum every `curl` or `wget` download is followed within two lines by `sha256sum --check --strict`
#   timeout           every job sets timeout-minutes; a jobs block whose jobs are not at two-space indentation is a
#                     finding, so a differently indented file cannot skip the check
#   runner            every runs-on is ubuntu-24.04 (Qt jobs add the pinned archlinux container on top)
#   tabs              no tab characters (YAML forbids them for indentation)
# The rules read the text line by line in the two-space layout every workflow here uses; they catch accidental
# drift in a new or edited workflow, not a deliberately obfuscated one (YAML anchors, flow mappings, multi-line
# expressions), which is left to review.
# Usage: scripts/ci-policy.sh <workflow-dir>. Exit 0 clean, 1 findings, 2 usage error or a file that cannot be read.
set -euo pipefail
image='archlinux:base-devel-20261122.0.629543@sha256:949ecb1661609ab7e8f6854ba03efd62792e7a796313738e94b040c095c20d91'
date='2026/11/27'
if (($# != 1)) || [[ ! -d "$1" ]]; then
  echo "usage: scripts/ci-policy.sh <workflow-dir>" >&2
  exit 2
fi
shopt -s nullglob
files=("$1"/*.yml "$1"/*.yaml)
if ((${#files[@]} == 0)); then
  echo "ci-policy: no workflow files in $1" >&2
  exit 2
fi
findings=0
for f in "${files[@]}"; do
  if [[ ! -f "$f" || ! -r "$f" ]]; then
    echo "ci-policy: $f: not a readable regular file" >&2
    exit 2
  fi
  out=$(awk -v file="$f" -v image="$image" -v date="$date" '
    function finding(line, rule, detail) { printf "ci-policy: %s:%d: %s: %s\n", file, line, rule, detail; n++ }
    function endjob() { if (job != "" && !timeout) finding(jobline, "timeout", "job " job " has no timeout-minutes") }
    BEGIN { dhead = 0; dtail = 0 } # numeric from the start: an unset variable as a subscript is "", not "0"
    NR == 1 && $0 != "# SPDX-License-Identifier: AGPL-3.0-or-later" { finding(NR, "spdx", "line 1 must be the SPDX line") }
    /\t/ { finding(NR, "tabs", "tab character") }
    /pull_request_target|workflow_run/ { finding(NR, "trigger", "forbidden trigger") }
    /secrets\./ || /[$][{][{][^}]*secrets/ || /secrets:[[:space:]]*inherit/ { finding(NR, "secrets", "secrets reference") }
    # Downloads: a queue of curl/wget lines still waiting for their checksum line, oldest first.
    { while (dhead < dtail && dl[dhead] + 2 < NR) { finding(dl[dhead], "download-checksum", "download without a checksum check in the next two lines"); dhead++ } }
    /(^|[^A-Za-z0-9_.-])(curl|wget)([[:space:]]|$)/ { dl[dtail++] = NR }
    /sha256sum --check --strict/ { dhead = dtail }
    inperm && /^[^ ]/ { inperm = 0; if (permlines != 1 || !permok) finding(permstart, "permissions", "top-level permissions must be exactly contents: read") }
    /^permissions:/ {
      sawperm = 1
      if ($0 ~ /^permissions:[[:space:]]*(#.*)?$/) { inperm = 1; permstart = NR; permlines = 0; permok = 0 }
      else finding(NR, "permissions", "top-level permissions must be the block contents: read, not an inline value")
      next
    }
    inperm && /^  [a-z-]+:/ { permlines++; if ($0 ~ /^  contents: read[[:space:]]*(#.*)?$/) permok = 1; next }
    /^    permissions:/ || /^      permissions:/ { finding(NR, "permissions", "a job must not set permissions") }
    /^[[:space:]]*(-[[:space:]]*)?uses:[[:space:]]/ {
      u = $0; sub(/^[[:space:]]*(-[[:space:]]*)?uses:[[:space:]]*/, "", u)
      if (u !~ /^\.\// && u !~ /^[A-Za-z0-9_.-]+\/[A-Za-z0-9_.\/-]+@[0-9a-f]+ # v[0-9][0-9A-Za-z.-]*[[:space:]]*$/) finding(NR, "uses-pin", u)
      else if (u !~ /^\.\//) { sha = u; sub(/^[^@]*@/, "", sha); sub(/ .*/, "", sha); if (length(sha) != 40) finding(NR, "uses-pin", u) }
    }
    /archlinux:/ { if (!archline) archline = NR; if (index($0, image) == 0) finding(NR, "arch-image", "not the pinned archlinux image") }
    /ARCH_ARCHIVE_DATE:/ { sawdate = 1; if (index($0, "\"" date "\"") == 0) finding(NR, "arch-date", "ARCH_ARCHIVE_DATE must be \"" date "\"") }
    /^[[:space:]]+runs-on:/ {
      r = $0; sub(/^[[:space:]]+runs-on:[[:space:]]*/, "", r); sub(/[[:space:]]*(#.*)?$/, "", r)
      if (r != "ubuntu-24.04") finding(NR, "runner", "runs-on must be ubuntu-24.04, not \"" r "\"")
    }
    /^jobs:[[:space:]]*(#.*)?$/ { injobs = 1; sawjobs = 1; jobsline = NR; next }
    injobs && /^[^ #]/ { injobs = 0 }
    injobs && /^  [A-Za-z0-9_-]+:[[:space:]]*(#.*)?$/ { endjob(); job = $1; sub(/:.*/, "", job); jobline = NR; timeout = 0; njobs++ }
    injobs && /^    timeout-minutes:/ { timeout = 1 }
    END {
      if (inperm && (permlines != 1 || !permok)) finding(permstart, "permissions", "top-level permissions must be exactly contents: read")
      if (!sawperm) finding(1, "permissions", "no top-level permissions block (must be contents: read)")
      while (dhead < dtail) { finding(dl[dhead], "download-checksum", "download without a checksum check in the next two lines"); dhead++ }
      if (archline && !sawdate) finding(archline, "arch-date", "the archlinux image is used but ARCH_ARCHIVE_DATE is never set")
      endjob()
      if (!sawjobs) finding(1, "timeout", "no jobs block")
      else if (!njobs) finding(jobsline, "timeout", "no job found at two-space indentation under jobs:")
      exit (n > 0 ? 1 : 0)
    }' "$f") && status=0 || status=$?
  if [[ -n "$out" ]]; then printf '%s\n' "$out"; fi
  if ((status == 1)); then
    findings=1
  elif ((status != 0)); then
    echo "ci-policy: awk failed on $f (exit $status)" >&2
    exit 2
  fi
done
if ((findings)); then exit 1; fi
echo "ci-policy ok: ${#files[@]} workflow files"
