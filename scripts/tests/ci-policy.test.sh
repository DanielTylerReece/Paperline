#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Tests scripts/ci-policy.sh on synthetic workflow files: one that follows every rule, then one copy per rule
# with exactly that rule broken. Needs bash, sed and grep only.
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
policy="$root/scripts/ci-policy.sh"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
image='archlinux:base-devel-20261122.0.629543@sha256:949ecb1661609ab7e8f6854ba03efd62792e7a796313738e94b040c095c20d91'
fail=0

good() {
  cat <<EOF
# SPDX-License-Identifier: AGPL-3.0-or-later
name: Synthetic
on:
  pull_request:
permissions:
  contents: read
env:
  ARCH_ARCHIVE_DATE: "2026/11/27"
jobs:
  one:
    timeout-minutes: 10
    runs-on: ubuntu-24.04
    container: $image
    steps:
      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1
      - uses: ./.github/actions/local
      - run: |
          curl -sSfL -o "\$RUNNER_TEMP/t.tar.gz" https://example.invalid/t.tar.gz
          echo "0000000000000000000000000000000000000000000000000000000000000000  \$RUNNER_TEMP/t.tar.gz" | sha256sum --check --strict -
  two:
    timeout-minutes: 5
    runs-on: ubuntu-24.04
    steps:
      - run: echo two
EOF
}

# expect <name> <exit> <grep pattern or -> <sed expression or ->
expect() {
  local name=$1 want=$2 pattern=$3 edit=$4 dir="$work/$1" got out
  mkdir -p "$dir"
  if [[ "$edit" == - ]]; then good > "$dir/w.yml"; else good | sed "$edit" > "$dir/w.yml"; fi
  out=$("$policy" "$dir" 2>&1) && got=0 || got=$?
  if [[ "$got" == "$want" ]] && { [[ "$pattern" == - ]] || grep -q -- "$pattern" <<<"$out"; }; then
    echo "PASS $name"
  else
    echo "FAIL $name (exit $got, want $want): $out"
    fail=1
  fi
}

expect good 0 'ci-policy ok: 1 workflow files' -
expect spdx 1 ': spdx: ' '1s/.*/# no licence line/'
expect permissions-write 1 ': permissions: ' 's/  contents: read/  contents: write/'
expect permissions-job 1 ': permissions: ' 's/^    timeout-minutes: 5$/    timeout-minutes: 5\n    permissions:\n      contents: read/'
expect trigger 1 ': trigger: ' 's/^  pull_request:$/  pull_request_target:/'
expect uses-tag 1 ': uses-pin: ' 's/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1/checkout@v7/'
expect uses-no-comment 1 ': uses-pin: ' 's/ # v7.0.1$//'
expect arch-image 1 ': arch-image: ' 's/@sha256:949ecb16/@sha256:00000000/'
expect arch-date 1 ': arch-date: ' 's#2026/11/27#2026/11/28#'
# shellcheck disable=SC2016 # the ${{ }} text is literal workflow syntax
expect secrets 1 ': secrets: ' 's/echo two/echo ${{ secrets.TOKEN }}/'
expect download 1 ': download-checksum: ' '/sha256sum --check/d'
expect timeout 1 ': timeout: ' '/timeout-minutes: 5/d'
expect tabs 1 ': tabs: ' 's/^      - run: echo two/\t- run: echo two/'

# Holes a new workflow file could fall through by accident (F1a hardening of the rules above).
expect good-comments 0 'ci-policy ok: 1 workflow files' 's/^  contents: read$/  contents: read # read-only token/; s/^  two:$/  two: # second job/'
expect line-number 1 '/w.yml:4: trigger: forbidden trigger$' 's/^  pull_request:$/  pull_request_target:/'
expect permissions-missing 1 ': permissions: ' '/^permissions:$/,/^  contents: read$/d'
expect permissions-inline 1 ': permissions: ' 's/^permissions:$/permissions: write-all/; /^  contents: read$/d'
# shellcheck disable=SC2016 # the ${{ }} text is literal workflow syntax
expect secrets-expression 1 ': secrets: ' 's/echo two/echo ${{ toJSON(secrets) }}/'
# shellcheck disable=SC2016 # $a is sed's last-line address
expect secrets-inherit 1 ': secrets: ' '$a\    secrets: inherit'
expect download-wget 1 ': download-checksum: ' 's/curl -sSfL -o/wget -qO/; /sha256sum --check/d'
expect download-three 1 '/w.yml:18: download-checksum: ' 's#^\(          curl -sSfL .*\)$#\1\n          curl -sSfL -o u.tar.gz https://example.invalid/u.tar.gz\n          curl -sSfL -o v.tar.gz https://example.invalid/v.tar.gz#'
expect timeout-commented-job 1 ': timeout: job two ' 's/^  two:$/  two: # second job/; /timeout-minutes: 5/d'
# shellcheck disable=SC2016 # $ is sed's last-line address
expect timeout-no-jobs 1 ': timeout: no job ' '/^jobs:$/,$s/^/  /; s/^  jobs:$/jobs:/'
expect arch-date-missing 1 '/w.yml:11: arch-date: ' '/^env:$/d; /ARCH_ARCHIVE_DATE/d'
expect runner 1 ': runner: ' 's/runs-on: ubuntu-24.04$/runs-on: ubuntu-latest/'

# Fix round 1 (review of F1a): container and service images, the job token, gh downloads, quoted job ids, and no
# false positive on a pl-secrets path.
digest=0000000000000000000000000000000000000000000000000000000000000000
expect image-container 1 '/w.yml:22: image-pin: ' 's/^    timeout-minutes: 5$/&\n    container: ubuntu:24.04/'
expect image-service 1 '/w.yml:24: image-pin: ' 's/^    timeout-minutes: 5$/&\n    services:\n      db:\n        image: postgres:16/'
expect image-short-digest 1 ': image-pin: ' "s/^    timeout-minutes: 5\$/&\n    container: ubuntu@sha256:${digest:0:63}/"
expect image-pinned-ok 0 'ci-policy ok: 1 workflow files' "s/^    timeout-minutes: 5\$/&\n    services:\n      db:\n        image: \"postgres:16@sha256:$digest\"/"
# shellcheck disable=SC2016 # the ${{ }} text is literal workflow syntax
expect github-token 1 ': secrets: ' 's/echo two/echo ${{ GitHub.Token }}/'
# shellcheck disable=SC2016 # the ${{ }} text is literal workflow syntax
expect secrets-uppercase 1 ': secrets: ' 's/echo two/echo ${{ SECRETS.TOKEN }}/'
expect pl-secrets-ok 0 'ci-policy ok: 1 workflow files' "s#echo two#echo \${{ hashFiles('crates/pl-secrets/**') }} crates/pl-secrets.txt#"
expect download-gh 1 '/w.yml:24: download-checksum: ' 's/echo two/gh release download v1 -R example\/tool -p t.tar.gz/'
expect timeout-quoted-job 1 ': timeout: job two has' "s/^  two:\$/  'two':/; /timeout-minutes: 5/d"
expect timeout-double-quoted-job 1 ': timeout: job two has' 's/^  two:$/  "two": # second job/; /timeout-minutes: 5/d'

# Several files: every file is checked (a finding in one does not stop the next), .yaml counts, the total is reported.
mkdir -p "$work/multi"
good | sed '1s/.*/# no licence line/' > "$work/multi/a.yml"
good | sed 's/^  pull_request:$/  pull_request_target:/' > "$work/multi/b.yaml"
out=$("$policy" "$work/multi" 2>&1) && got=0 || got=$?
if [[ "$got" == 1 ]] && grep -q '/a.yml:1: spdx: ' <<<"$out" && grep -q '/b.yaml:4: trigger: ' <<<"$out"; then
  echo "PASS multi-findings"
else
  echo "FAIL multi-findings (exit $got): $out"
  fail=1
fi
good > "$work/multi/a.yml"
good > "$work/multi/b.yaml"
out=$("$policy" "$work/multi" 2>&1) && got=0 || got=$?
if [[ "$got" == 0 && "$out" == 'ci-policy ok: 2 workflow files' ]]; then echo "PASS multi-ok"; else echo "FAIL multi-ok (exit $got): $out"; fail=1; fi

# Fails closed: a directory named like a workflow, or an awk that fails, is an error (exit 2), never "ok" or findings.
mkdir -p "$work/notfile/x.yml"
good > "$work/notfile/w.yml"
"$policy" "$work/notfile" >/dev/null 2>&1 && got=0 || got=$?
if [[ "$got" == 2 ]]; then echo "PASS not-a-file"; else echo "FAIL not-a-file (exit $got, want 2)"; fail=1; fi
mkdir -p "$work/fakebin" "$work/awkerr"
printf '#!/bin/sh\nexit 3\n' > "$work/fakebin/awk"
chmod +x "$work/fakebin/awk"
good > "$work/awkerr/w.yml"
PATH="$work/fakebin:$PATH" "$policy" "$work/awkerr" >/dev/null 2>&1 && got=0 || got=$?
if [[ "$got" == 2 ]]; then echo "PASS awk-error"; else echo "FAIL awk-error (exit $got, want 2)"; fail=1; fi

mkdir -p "$work/empty"
"$policy" >/dev/null 2>&1 && usage=0 || usage=$?
"$policy" "$work/does-not-exist" >/dev/null 2>&1 && missing=0 || missing=$?
"$policy" "$work/empty" >/dev/null 2>&1 && empty=0 || empty=$?
"$policy" "$work/multi" "$work/multi" >/dev/null 2>&1 && two=0 || two=$?
if [[ "$usage" == 2 && "$missing" == 2 && "$empty" == 2 && "$two" == 2 ]]; then echo "PASS usage"; else echo "FAIL usage ($usage, $missing, $empty, $two)"; fail=1; fi
exit "$fail"
