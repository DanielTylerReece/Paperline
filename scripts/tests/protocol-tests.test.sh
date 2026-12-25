#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Tests for scripts/protocol-tests.sh that need no container engine and build nothing: test doubles of the engine,
# cargo and sleep (first on PATH) record how the script calls them. Covered: --help, an unknown argument, --dev
# without the account file, a named engine that is missing or does not answer, no engine found by detection; a full
# run pulls exactly pl-testkit's pinned image and runs both suites one test at a time with PAPERLINE_PROTOCOL=1 and
# the engine exported, showing passing tests' output (the P17 line); --no-pull; --dev runs only the dev subset and
# never touches an engine; a failing first suite still runs the second, and when both fail the first code wins; a
# pull that keeps failing is tried three times and exits 2; an unreadable pinned image exits 2.
# Run: scripts/tests/protocol-tests.test.sh
# shellcheck disable=SC2016 # expect evals its single-quoted condition later, so its expansions are single-quoted on purpose
set -euo pipefail
here="$(cd "$(dirname "$0")/.." && pwd)"
root="$(cd "$here/.." && pwd)"
script="$here/protocol-tests.sh"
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
cat > "$stubs/pl-stub-engine" <<'EOF'
#!/usr/bin/env bash
echo "engine $*" >> "$STUB_LOG"
case "$1" in
  info) exit "${STUB_ENGINE_INFO:-0}" ;;
  pull) exit "${STUB_ENGINE_PULL:-0}" ;;
  *) exit 0 ;;
esac
EOF
cat > "$stubs/cargo" <<'EOF'
#!/usr/bin/env bash
echo "cargo $* | protocol=${PAPERLINE_PROTOCOL:-} engine=${PAPERLINE_CONTAINER_ENGINE:-}" >> "$STUB_LOG"
case " $* " in
  *" pl-sync "*) exit "${STUB_CARGO_SYNC:-0}" ;;
  *) exit "${STUB_CARGO_KIT:-0}" ;;
esac
EOF
cat > "$stubs/sleep" <<'EOF'
#!/usr/bin/env bash
echo "sleep $*" >> "$STUB_LOG"
EOF
chmod +x "$stubs/pl-stub-engine" "$stubs/cargo" "$stubs/sleep"
# shellcheck disable=SC2329 # invoked through check's "$@"
stubbed() { env PATH="$stubs:$PATH" STUB_LOG="$log" PAPERLINE_CONTAINER_ENGINE=pl-stub-engine "$@"; }
# Detection with neither engine answering, whatever the host has installed (CI runners carry both).
dead="$work/dead"
mkdir -p "$dead"
for name in podman docker; do
  printf '#!/usr/bin/env bash\necho "%s $*" >> "$STUB_LOG"\nexit 1\n' "$name" > "$dead/$name"
  chmod +x "$dead/$name"
done
# shellcheck disable=SC2034 # read by expect's eval (full-run-pulls-the-pinned-image)
image="$(grep -o 'docker\.io/ddvk/rmfakecloud:[^"]*' "$root/crates/pl-testkit/src/cloud.rs")"

check help 0 "" "$script" --help
check unknown-argument 2 "unknown argument" "$script" --bogus
check dev-without-file 2 "PAPERLINE_DEV_ACCOUNT_FILE" env -u PAPERLINE_DEV_ACCOUNT_FILE "$script" --dev
check missing-engine 2 "no container engine" env PAPERLINE_CONTAINER_ENGINE=pl-no-such-engine "$script" --no-pull
: > "$log"
check engine-not-answering 2 "no container engine" stubbed STUB_ENGINE_INFO=1 "$script" --no-pull
expect engine-not-answering-runs-nothing '! grep -q "^cargo" "$log"'
: > "$log"
check detection-finds-none 2 "no container engine (install podman or docker)" env -u PAPERLINE_CONTAINER_ENGINE PATH="$dead:$stubs:$PATH" STUB_LOG="$log" "$script" --no-pull
expect detection-asked-both '[ "$(grep -c "^podman info" "$log")" = 1 ] && [ "$(grep -c "^docker info" "$log")" = 1 ] && ! grep -q "^cargo" "$log"'

: > "$log"
check full-run 0 "" stubbed "$script"
expect full-run-pulls-the-pinned-image '[ -n "$image" ] && grep -qxF "engine pull --quiet $image" "$log"'
expect full-run-suites '[ "$(grep -c "^cargo" "$log")" = 2 ] &&
  grep -q "^cargo nextest run --locked -p pl-sync --test protocol --run-ignored only --test-threads 1 --no-fail-fast --success-output final -E not test(/dev_account::/) | protocol=1 engine=pl-stub-engine$" "$log" &&
  grep -q "^cargo nextest run --locked -p pl-testkit --test cloud --run-ignored only --test-threads 1 --no-fail-fast --success-output final | protocol=1 engine=pl-stub-engine$" "$log"'

: > "$log"
check no-pull 0 "" stubbed "$script" --no-pull
expect no-pull-skips-the-pull '! grep -q "^engine pull" "$log" && [ "$(grep -c "^cargo" "$log")" = 2 ]'

: > "$log"
check dev 0 "" stubbed PAPERLINE_DEV_ACCOUNT_FILE="$work/no-such-account.json" "$script" --dev
expect dev-runs-only-the-subset '! grep -q "^engine" "$log" && [ "$(grep -c "^cargo" "$log")" = 1 ] &&
  grep -q "^cargo nextest run --locked -p pl-sync --test protocol --run-ignored only --success-output final -E test(/dev_account::/) | protocol=1 engine=pl-stub-engine$" "$log"'

: > "$log"
check first-suite-fails 100 "" stubbed STUB_CARGO_SYNC=100 "$script" --no-pull
expect first-suite-fails-still-runs-the-second '[ "$(grep -c "^cargo" "$log")" = 2 ]'
: > "$log"
check second-suite-fails 4 "" stubbed STUB_CARGO_KIT=4 "$script" --no-pull
: > "$log"
check both-suites-fail 100 "" stubbed STUB_CARGO_SYNC=100 STUB_CARGO_KIT=4 "$script" --no-pull
expect both-suites-fail-ran-both '[ "$(grep -c "^cargo" "$log")" = 2 ]'

: > "$log"
check pull-keeps-failing 2 "could not pull the pinned image" stubbed STUB_ENGINE_PULL=1 "$script"
expect pull-tried-three-times '[ "$(grep -c "^engine pull" "$log")" = 3 ] && [ "$(grep -c "^sleep 10$" "$log")" = 2 ] && ! grep -q "^cargo" "$log"'

tree="$work/tree"
mkdir -p "$tree/scripts" "$tree/crates/pl-testkit/src"
cp "$script" "$tree/scripts/protocol-tests.sh"
echo 'pub const IMAGE: &str = "docker.io/ddvk/rmfakecloud:latest";' > "$tree/crates/pl-testkit/src/cloud.rs"
: > "$log"
check unpinned-image 2 "cannot read the pinned image" stubbed "$tree/scripts/protocol-tests.sh"
expect unpinned-image-pulls-nothing '! grep -q "^engine pull" "$log" && ! grep -q "^cargo" "$log"'
exit "$fail"
