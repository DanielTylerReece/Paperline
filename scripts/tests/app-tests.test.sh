#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Tests for scripts/app-tests.sh that need no app, no container engine and build nothing: a cargo test double (first
# on PATH) records how the script calls it. Covered: --help, an unknown suite, PAPERLINE_APP unset or not
# executable, dbus-run-session missing, acceptance-dev without (or with an unreadable) PAPERLINE_DEV_ACCOUNT_FILE;
# each suite runs its one nextest line from the repository root with PAPERLINE_PROTOCOL=1, the Xvfb wrapper by
# default (an empty PAPERLINE_APP_WRAPPER stays empty), CARGO_TARGET_DIR defaulting to <repo>/target and the app's
# path made absolute; nextest's exit code is the script's.
# Run: scripts/tests/app-tests.test.sh
# shellcheck disable=SC2016 # expect evals its single-quoted condition later, so its expansions are single-quoted on purpose
set -euo pipefail
here="$(cd "$(dirname "$0")/.." && pwd)"
root="$(cd "$here/.." && pwd)"
script="$here/app-tests.sh"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
fail=0
check() { # name, expected exit, expected stderr fragment, command...
  local name="$1" want="$2" fragment="$3"; shift 3
  local err status
  err="$("$@" 2>&1 >/dev/null)" && status=0 || status=$?
  if [ "$status" != "$want" ] || [[ "$err" != *"$fragment"* ]]; then
    echo "FAIL $name: exit $status (want $want), stderr: $err"; fail=1
  else
    echo "PASS $name"
  fi
}
expect() { # name, condition (evaluated)
  if eval "$2"; then echo "PASS $1"; else echo "FAIL $1"; echo "--- calls:"; cat "$log" 2>/dev/null || true; fail=1; fi
}

stubs="$work/bin"
log="$work/calls"
mkdir -p "$stubs"
cat > "$stubs/cargo" <<'EOF'
#!/usr/bin/env bash
echo "cargo $* | protocol=${PAPERLINE_PROTOCOL:-} wrapper=${PAPERLINE_APP_WRAPPER-<unset>} target=${CARGO_TARGET_DIR:-} app=${PAPERLINE_APP:-} dev=${PAPERLINE_DEV_ACCOUNT_FILE:-} cwd=$PWD" >> "$STUB_LOG"
exit "${STUB_CARGO_EXIT:-0}"
EOF
chmod +x "$stubs/cargo"
# A PATH with only what the script needs besides dbus-run-session, to prove that a missing one is caught.
nodbus="$work/nodbus"
mkdir -p "$nodbus"
for tool in bash env dirname sed; do ln -s "$(command -v "$tool")" "$nodbus/$tool"; done
# The account file and a stand-in app, by relative paths from a directory outside the repository.
outside="$work/outside"
mkdir -p "$outside/sub"
: > "$outside/sub/account.json"
printf '#!/bin/sh\nexit 0\n' > "$outside/sub/paperline"
chmod +x "$outside/sub/paperline"
: > "$work/not-executable"
# shellcheck disable=SC2329 # invoked through check's "$@"
stubbed() { env -u CARGO_TARGET_DIR -u PAPERLINE_APP_WRAPPER PATH="$stubs:$PATH" STUB_LOG="$log" PAPERLINE_APP=/bin/true "$@"; }

check help 0 "" "$script" --help
# Captured first: grep -q leaving a pipe early would end the script with SIGPIPE, which pipefail reports.
# shellcheck disable=SC2034 # read by expect's eval
help="$("$script" --help)"
expect help-text 'grep -qx "usage: scripts/app-tests.sh <acceptance|acceptance-dev|canary|netpolicy>" <<<"$help" &&
  grep -q "^  canary " <<<"$help" && ! grep -q "set -euo\|Lines 3-10" <<<"$help"'
check unknown-suite 2 "unknown suite: bogus" "$script" bogus
check no-suite 2 "unknown suite: <none>" "$script"
check no-app 2 "PAPERLINE_APP" env -u PAPERLINE_APP "$script" canary
check app-not-executable 2 "PAPERLINE_APP" env PAPERLINE_APP="$work/not-executable" "$script" canary
check no-dbus 2 "dbus-run-session is missing" env PATH="$nodbus" PAPERLINE_APP=/bin/true bash "$script" canary
check dev-without-file 2 "PAPERLINE_DEV_ACCOUNT_FILE" env -u PAPERLINE_DEV_ACCOUNT_FILE PAPERLINE_APP=/bin/true "$script" acceptance-dev
check dev-file-unreadable 2 "PAPERLINE_DEV_ACCOUNT_FILE" env PAPERLINE_DEV_ACCOUNT_FILE="$work/no-such-account.json" PAPERLINE_APP=/bin/true "$script" acceptance-dev
expect usage-errors-run-nothing '! [ -e "$log" ]'

: > "$log"
for suite in acceptance acceptance-dev canary netpolicy; do
  check "suite-$suite" 0 "" stubbed PAPERLINE_DEV_ACCOUNT_FILE="$outside/sub/account.json" "$script" "$suite"
done
# shellcheck disable=SC2034 # read by expect's eval
tail="| protocol=1 wrapper=$root/scripts/test-gpu.sh target=$root/target app=/bin/true"
expect suites-run-their-nextest-lines '[ "$(grep -c "^cargo" "$log")" = 4 ] &&
  grep -qxF "cargo nextest run --locked -p pl-sync --test acceptance --run-ignored only --test-threads 1 -E test(/container::/) $tail dev=$outside/sub/account.json cwd=$root" "$log" &&
  grep -qxF "cargo nextest run --locked -p pl-sync --test acceptance --run-ignored only --test-threads 1 -E test(/dev_account::/) $tail dev=$outside/sub/account.json cwd=$root" "$log" &&
  grep -qxF "cargo nextest run --locked -p pl-testkit --test canary --run-ignored only --test-threads 1 $tail dev=$outside/sub/account.json cwd=$root" "$log" &&
  grep -qxF "cargo nextest run --locked -p pl-testkit --test netpolicy --run-ignored only --test-threads 1 $tail dev=$outside/sub/account.json cwd=$root" "$log"'

: > "$log"
check relative-paths 0 "" bash -c 'cd "$1" && shift && "$@"' _ "$outside" env PATH="$stubs:$PATH" STUB_LOG="$log" PAPERLINE_APP=sub/paperline PAPERLINE_DEV_ACCOUNT_FILE=sub/account.json CARGO_TARGET_DIR=/x/target PAPERLINE_APP_WRAPPER= "$script" acceptance-dev
expect relative-paths-made-absolute-and-settings-kept 'grep -q "| protocol=1 wrapper= target=/x/target app=$outside/sub/paperline dev=$outside/sub/account.json cwd=$root$" "$log"'

: > "$log"
check nextest-exit-code 100 "" stubbed STUB_CARGO_EXIT=100 "$script" netpolicy
exit "$fail"
