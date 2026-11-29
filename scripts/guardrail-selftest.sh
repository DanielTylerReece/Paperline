#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Guardrail self-test: the M0 exit criteria (spec §18.2), proven in a throwaway clone of HEAD.
# Nothing here touches this repository's history. Checks:
#   1. the pre-commit hook refuses a commit that adds a fake key;
#   2. the same commit, forced past the hook, is found by the full-history gitleaks scan;
#   3. a deliberate instruction regression makes scripts/bench-gate.sh exit 3, at >= +5 %;
#   4. a pub fn without a benchmark makes `cargo xtask bench-coverage` fail;
#   5. a non-noreply email is refused by the hook and fails scripts/check-identity.sh.
# Needs gitleaks, valgrind and gungraun-runner 0.20.1. Exits 0 only when every check passes.
set -euo pipefail

root=$(git rev-parse --show-toplevel)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
# The clone builds in its own subdirectory of this checkout's target dir, never in the target dir itself.
# Cargo gives a workspace crate the same artifact path from any checkout and judges freshness by mtime, so
# the clone's regressed pl-render (check 3) would be the newest unit in a shared dir, and later
# scripts/bench-gate.sh runs in this checkout would measure it (a false exit 3). Made absolute before the
# `cd` below, keeping the caller's spelling; the build dir follows it in case the caller set one separately.
CARGO_TARGET_DIR=$(realpath -m -s -- "${CARGO_TARGET_DIR:-$root/target}")
export CARGO_TARGET_DIR="$CARGO_TARGET_DIR/guardrail-selftest"
export CARGO_BUILD_BUILD_DIR="$CARGO_TARGET_DIR"
repo="$work/repo"
log="$work/last.log"

git clone --quiet "$root" "$repo"
cd "$repo"
git config user.name "$(git -C "$root" config user.name)"
git config user.email "$(git -C "$root" config user.email)"
git config commit.gpgsign false
scripts/install-hooks.sh >/dev/null
start=$(git rev-parse HEAD) # a commit, not a branch name, so a detached HEAD works too

passed=0
failed=0
pass() { echo "PASS $1"; passed=$((passed + 1)); }
fail() { echo "FAIL $1"; failed=$((failed + 1)); }
exit_code() { # run a command quietly, print its exit code; output goes to $log
  local code=0
  "$@" >"$log" 2>&1 || code=$?
  echo "$code"
}
expect() { # <description> <expected exit> <actual exit>
  if [[ "$2" == "$3" ]]; then pass "$1"; else fail "$1 (exit $3, expected $2)"; fi
}

# 1 + 2: a fake GitHub token, generated now so no key-shaped string is ever stored in the repo.
git switch --quiet -c test/fake-key
printf 'github_token = "ghp_%s"\n' "$(LC_ALL=C tr -dc 'A-Za-z0-9' </dev/urandom | head -c 36)" >fake-key.txt
git add fake-key.txt
expect "pre-commit hook refuses a fake key" 1 "$(exit_code git commit -m 'test: fake key')"
grep -q 'gitleaks found a secret' "$log" || fail "hook output names gitleaks"
# If the hook failed open the key is already committed; otherwise force it past the hook. Either way it is in history now.
if ! git diff --cached --quiet; then
  git commit --quiet --no-verify -m 'test: fake key forced past the hook' || fail "fake key forced past the hook"
fi
expect "full-history gitleaks scan finds the fake key" 1 \
  "$(exit_code gitleaks git --redact --no-banner --log-opts=--all .)"
git switch --quiet --detach "$start"

# 3: about eight extra instructions per segment in stroke_polyline, result unchanged.
mesh=crates/pl-render/src/mesh.rs
sed -i 's|^        let len = (dx \* dx + dy \* dy).sqrt();$|&\n        let len = (0..8).fold(len, \|acc, _\| std::hint::black_box(acc));|' "$mesh"
if grep -q 'black_box(acc)' "$mesh"; then
  expect "bench-gate fails a deliberate instruction regression" 3 "$(exit_code scripts/bench-gate.sh HEAD)"
  pct=$(grep -oE 'Instructions:.*\(\+[0-9.]+%\)' "$log" | grep -oE '\(\+[0-9.]+' | tr -d '(+' | sort -n | tail -n 1 || true)
  if awk -v p="${pct:-0}" 'BEGIN { exit !(p >= 5) }'; then
    pass "the regression is +${pct}% instructions (>= +5 %)"
  else
    fail "the regression is +${pct:-?}% instructions (expected >= +5 %)"
  fi
else
  fail "regression patch applied to $mesh"
fi
git checkout --quiet -- "$mesh"

# 4: a public function with no benchmark case.
printf '\n/// Guardrail self-test probe: deliberately has no benchmark.\npub fn unbenched_probe() -> u8 {\n    7\n}\n' >>"$mesh"
expect "bench-coverage fails a pub fn without a benchmark" 1 "$(exit_code cargo xtask bench-coverage)"
grep -q 'MISSING benchmark: pl_render::mesh::unbenched_probe' "$log" || fail "bench-coverage names the probe"
git checkout --quiet -- "$mesh"

# 5: a commit made with a personal email address.
git switch --quiet -c test/bad-identity
expect "pre-commit hook refuses a non-noreply email" 1 \
  "$(exit_code git -c user.email=probe@example.com commit --allow-empty -m 'test: bad identity')"
grep -q 'is not a GitHub noreply address' "$log" || fail "hook output names the identity rule"
git -c user.email=probe@example.com commit --quiet --allow-empty --no-verify -m 'test: bad identity forced past the hook' ||
  fail "bad identity forced past the hook"
expect "check-identity.sh fails a history with a non-noreply email" 1 \
  "$(exit_code scripts/check-identity.sh HEAD)"

echo "guardrail self-test: $passed passed, $failed failed"
((failed == 0))
