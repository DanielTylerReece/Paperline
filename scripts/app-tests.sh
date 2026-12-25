#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Runs one app-level suite: the real paperline binary driven by a scenario (F2c) against the pinned rmfakecloud
# container (pl-testkit), under Xvfb with lavapipe unless PAPERLINE_APP_WRAPPER is already set.
#   acceptance      end-to-end read-only acceptance against the container (F4)
#   acceptance-dev  the same against the disposable dev account named in PAPERLINE_DEV_ACCOUNT_FILE (F4)
#   canary          planted canaries never reach the logs (F3a)
#   netpolicy       network namespace + recording, idle soak (F3b)
# Needs PAPERLINE_APP = the paperline binary of a -DPAPERLINE_TEST_SEAMS=ON build, dbus-run-session, a container
# engine (not for acceptance-dev). Exit 0 all passed, 2 usage or environment error, else nextest's exit code.
# (Lines 3-10 are the --help text.) A relative PAPERLINE_APP or PAPERLINE_DEV_ACCOUNT_FILE is made absolute, because
# the tests run from their crate's directory; nextest runs from the repository root.
set -euo pipefail
usage() { sed -n '3,10p' "$0" | sed 's/^# \{0,1\}//'; echo "usage: scripts/app-tests.sh <acceptance|acceptance-dev|canary|netpolicy>"; }
suite=${1:-}
case "$suite" in
  -h | --help) usage; exit 0 ;;
  acceptance | acceptance-dev | canary | netpolicy) ;;
  *) echo "app-tests: unknown suite: ${suite:-<none>}" >&2; usage >&2; exit 2 ;;
esac
root=$(cd "$(dirname "$0")/.." && pwd)
# The absolute form of an existing path (its directory resolved from where the script was started).
absolute() { local dir; dir=$(cd "$(dirname "$1")" && pwd) && printf '%s/%s\n' "$dir" "${1##*/}"; }
if [[ -z "${PAPERLINE_APP:-}" || ! -f "${PAPERLINE_APP}" || ! -x "${PAPERLINE_APP}" ]]; then
  echo "app-tests: set PAPERLINE_APP to the paperline binary of a -DPAPERLINE_TEST_SEAMS=ON build" >&2
  exit 2
fi
command -v dbus-run-session >/dev/null 2>&1 || { echo "app-tests: dbus-run-session is missing (package dbus)" >&2; exit 2; }
if [[ "$suite" == acceptance-dev ]]; then
  if [[ -z "${PAPERLINE_DEV_ACCOUNT_FILE:-}" || ! -f "${PAPERLINE_DEV_ACCOUNT_FILE}" || ! -r "${PAPERLINE_DEV_ACCOUNT_FILE}" ]]; then
    echo "app-tests: acceptance-dev needs PAPERLINE_DEV_ACCOUNT_FILE (the dev account file, readable)" >&2
    exit 2
  fi
  PAPERLINE_DEV_ACCOUNT_FILE=$(absolute "$PAPERLINE_DEV_ACCOUNT_FILE")
  export PAPERLINE_DEV_ACCOUNT_FILE
fi
PAPERLINE_APP=$(absolute "$PAPERLINE_APP")
export PAPERLINE_APP
export PAPERLINE_PROTOCOL=1
export PAPERLINE_APP_WRAPPER="${PAPERLINE_APP_WRAPPER-$root/scripts/test-gpu.sh}"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$root/target}"
cd "$root"
case "$suite" in
  acceptance) exec cargo nextest run --locked -p pl-sync --test acceptance --run-ignored only --test-threads 1 -E 'test(/container::/)' ;;
  acceptance-dev) exec cargo nextest run --locked -p pl-sync --test acceptance --run-ignored only --test-threads 1 -E 'test(/dev_account::/)' ;;
  canary) exec cargo nextest run --locked -p pl-testkit --test canary --run-ignored only --test-threads 1 ;;
  netpolicy) exec cargo nextest run --locked -p pl-testkit --test netpolicy --run-ignored only --test-threads 1 ;;
esac
