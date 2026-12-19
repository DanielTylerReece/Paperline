#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Runs the protocol suite (spec §15.5) against the pinned rmfakecloud container, one container per
# test, then pl-testkit's own container tests. With --dev it runs only the read-only subset against
# the disposable dev account named in the file at PAPERLINE_DEV_ACCOUNT_FILE (never committed; see
# pl_testkit::cloud::dev); that needs no container engine.
# Usage: scripts/protocol-tests.sh [--dev] [--no-pull]
# Exit: 0 when every selected test passed; 2 on a usage or environment error (no container engine, the
# pinned image cannot be read or pulled, --dev without PAPERLINE_DEV_ACCOUNT_FILE); otherwise nextest's
# exit code (both suites always run; the first failing one's code is returned).
set -euo pipefail

usage() {
  echo "usage: scripts/protocol-tests.sh [--dev] [--no-pull]"
  echo "  --dev      only the read-only dev-account subset (needs PAPERLINE_DEV_ACCOUNT_FILE)"
  echo "  --no-pull  do not pull the pinned image first"
}

dev=0
pull=1
for arg in "$@"; do
  case "$arg" in
    --dev) dev=1 ;;
    --no-pull) pull=0 ;;
    -h|--help) usage; exit 0 ;;
    *) echo "protocol-tests: unknown argument: $arg" >&2; usage >&2; exit 2 ;;
  esac
done

if [ "$dev" = 1 ] && [ -z "${PAPERLINE_DEV_ACCOUNT_FILE:-}" ]; then
  echo "protocol-tests: --dev needs PAPERLINE_DEV_ACCOUNT_FILE (the dev account file)" >&2
  exit 2
fi

root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"

if [ "$dev" = 0 ]; then
  # The image pl-testkit pins (cloud::IMAGE), read from its source so the two cannot drift; anything but a
  # digest-pinned rmfakecloud image is refused.
  image="$(sed -n 's/^pub const IMAGE: &str = "\([^"]*\)";$/\1/p' crates/pl-testkit/src/cloud.rs 2>/dev/null || true)"
  if ! [[ "$image" =~ ^docker\.io/ddvk/rmfakecloud:[0-9.]+@sha256:[0-9a-f]{64}$ ]]; then
    echo "protocol-tests: cannot read the pinned image (pl_testkit::cloud::IMAGE)" >&2
    exit 2
  fi
  engine="${PAPERLINE_CONTAINER_ENGINE:-}"
  if [ -n "$engine" ]; then
    if ! command -v "$engine" >/dev/null 2>&1 || ! "$engine" info >/dev/null 2>&1; then
      echo "protocol-tests: no container engine named $engine answers" >&2
      exit 2
    fi
  else
    for candidate in podman docker; do
      if command -v "$candidate" >/dev/null 2>&1 && "$candidate" info >/dev/null 2>&1; then engine="$candidate"; break; fi
    done
    [ -n "$engine" ] || { echo "protocol-tests: no container engine (install podman or docker)" >&2; exit 2; }
  fi
  # The tests' own first engine call would pull with no deadline, so the image is pulled here, with one.
  if [ "$pull" = 1 ]; then
    pulled=0
    for attempt in 1 2 3; do
      if timeout 180 "$engine" pull --quiet "$image" >/dev/null; then pulled=1; break; fi
      echo "protocol-tests: pulling the pinned image failed (attempt $attempt of 3)" >&2
      if [ "$attempt" != 3 ]; then sleep 10; fi
    done
    [ "$pulled" = 1 ] || { echo "protocol-tests: could not pull the pinned image" >&2; exit 2; }
  fi
  export PAPERLINE_CONTAINER_ENGINE="$engine"
fi

export PAPERLINE_PROTOCOL=1
# Scripts default to <repo>/target (M0 rule); the maintainer's machines set CARGO_TARGET_DIR themselves.
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$root/target}"

# --success-output final shows what passing tests print (the P17 timing line, the dev subset's counts).
if [ "$dev" = 1 ]; then
  exec cargo nextest run --locked -p pl-sync --test protocol --run-ignored only --success-output final -E 'test(/dev_account::/)'
fi
# One test process at a time: nextest runs each test in its own process, and each process keeps its own
# registry of the loopback ports its containers hold, so two processes could pick the same free port before
# either container binds it (B1 review).
status=0
cargo nextest run --locked -p pl-sync --test protocol --run-ignored only --test-threads 1 --no-fail-fast --success-output final -E 'not test(/dev_account::/)' || status=$?
cargo nextest run --locked -p pl-testkit --test cloud --run-ignored only --test-threads 1 --no-fail-fast --success-output final || { code=$?; [ "$status" != 0 ] || status=$code; }
exit "$status"
