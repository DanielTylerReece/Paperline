#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Phase E end gate (M1 plan, part 2). Two halves:
#   scripts/phase-e-smoke.sh [build dir]               the build host: full ctest suite, GPU label, read-only gate
#   scripts/phase-e-smoke.sh --container [build dir]   CI's phase-e-smoke job only (.github/workflows/e2e.yml, a
#                                                      privileged Arch Qt container with rootful podman): the bridge
#                                                      logic end to end against the pinned rmfakecloud container and
#                                                      the SSH fixture
# The build host has no container engine (decision #21, CA36): never run --container there.
# Each step's whole output goes to a log (in the build directory; the container half: a temporary file) and only its
# result line is printed; a step that fails prints the last 60 lines of its log (the failing tests' names, a panic).
set -euo pipefail
container=0
if [[ ${1:-} == --container ]]; then
  container=1
  shift
fi
root=$(cd "$(dirname "$0")/.." && pwd)
build=${1:-${PL_BUILD:-$HOME/.cache/paperline/build}}
cd "$root"

# logged LOG COMMAND...: runs COMMAND with its output in LOG; when it fails, prints the end of LOG and stops.
logged() {
  local log=$1
  shift
  if ! "$@" >"$log" 2>&1; then
    tail -n 60 "$log"
    echo "phase-e-smoke: failed: $*" >&2
    exit 1
  fi
}

if ((container)); then
  log=$(mktemp)
  trap 'rm -f "$log"' EXIT
  logged "$log" env PAPERLINE_PROTOCOL=1 cargo nextest run -p pl-logic --test phase_e_smoke --run-ignored only --no-capture
  grep -E '^smoke:|tests? run' "$log"
  echo "phase E container gate ok"
  exit 0
fi
logged "$build/phase-e-build.log" cmake --build "$build"
logged "$build/phase-e-ctest.log" ctest --test-dir "$build" --output-on-failure
grep -E 'tests passed' "$build/phase-e-ctest.log"
logged "$build/phase-e-ctest-gpu.log" scripts/test-gpu.sh ctest --test-dir "$build" -L gpu --output-on-failure
grep -E 'tests passed' "$build/phase-e-ctest-gpu.log"
logged "$build/phase-e-readonly.log" cargo xtask readonly-gate
grep -x 'readonly-gate ok' "$build/phase-e-readonly.log"
echo "phase E gate ok (container half: CI phase-e-smoke job)"
