#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Guardrail self-test: the M0 exit criteria (spec §18.2), proven in a throwaway clone of HEAD.
# Nothing here touches this repository's history. Every guard is shown to pass good input and to fail bad input:
#   secrets:  the pre-commit hook accepts a clean commit and refuses one that adds a fake key; scripts/scan-history.sh
#             passes the clean history and finds the key once it is forced past the hook;
#   bench:    scripts/bench-gate.sh passes the unchanged tree, exits 3 on a deliberate regression of >= +5 %
#             instructions, exits 1 when a case that ran at the base is renamed (so never compared), passes a case
#             removed and listed in bench-removed.toml, and passes a new case as new, each run restricted to pl-render
#             (BENCH_GATE_ONLY_PACKAGE, which every CI job but guardrails refuses); `cargo xtask bench-coverage`
#             passes the tree and fails a pub fn without a benchmark. scripts/tests/bench-gate.test.sh covers the
#             gate's parsing (the removal list, new metrics and tools) and package selection with synthetic output;
#   identity: scripts/check-identity.sh passes the clean history; a non-noreply email is refused by the hook and,
#             forced through, fails check-identity.sh.
# The secret checks run with a no-rules GITLEAKS_CONFIG exported and the first bench-gate run with a GUNGRAUN_FILTER,
# so the guards are also shown to ignore the environment.
# Prints one PASS or FAIL line per check, 17 in all, then `guardrail self-test: <p> passed, <f> failed`.
# Needs gitleaks, valgrind, gungraun-runner 0.20.1 and flock. Exit: 0 = every check passed, 1 = a check failed,
# 2 = a setup step failed (nothing was proven).
set -Eeuo pipefail
# Any failure not handled below is a broken setup step (clone, hook install, branch switch, reset), never a check
# result: report it and exit 2. A failing command substitution exits quietly; the shell that waited on it reports.
# shellcheck disable=SC2329 # invoked by trap ERR
setup_failed() {
  if ((BASHPID == $$)); then echo "guardrail self-test: setup failed at line $2 (exit $1): $3" >&2; fi
  exit 2
}
trap 'setup_failed $? $LINENO "$BASH_COMMAND"' ERR

root=$(git rev-parse --show-toplevel)
# The caller's repository-local git environment (GIT_DIR, GIT_INDEX_FILE, ..., set when run from a hook) and identity
# overrides must not reach the clone, which uses only what is set up below.
# shellcheck disable=SC2046 # one variable name per line: word splitting is intended
unset $(git rev-parse --local-env-vars)
unset GIT_AUTHOR_NAME GIT_AUTHOR_EMAIL GIT_COMMITTER_NAME GIT_COMMITTER_EMAIL
name=$(git -C "$root" config --local user.name || true)
email=$(git -C "$root" config --local user.email || true)
if [[ -z "$name" || -z "$email" ]]; then
  echo "guardrail self-test: $root has no user.name and user.email in its own git config to copy into the clone" >&2
  exit 2
fi

# The clone builds in its own subdirectory of this checkout's target dir, never in the target dir itself.
# Cargo gives a workspace crate the same artifact path from any checkout and judges freshness by mtime, so
# the clone's regressed pl-render would be the newest unit in a shared dir, and later scripts/bench-gate.sh
# runs in this checkout would measure it (a false exit 3). Made absolute before the `cd` below, keeping the
# caller's spelling; the build dir follows it in case the caller set one separately.
CARGO_TARGET_DIR=$(realpath -m -s -- "${CARGO_TARGET_DIR:-$root/target}")
export CARGO_TARGET_DIR="$CARGO_TARGET_DIR/guardrail-selftest"
export CARGO_BUILD_BUILD_DIR="$CARGO_TARGET_DIR"
# One run at a time: concurrent runs would build different trees into that one subdirectory.
if ! command -v flock >/dev/null 2>&1; then
  echo "guardrail self-test: flock (util-linux) is not installed" >&2
  exit 2
fi
mkdir -p "$CARGO_TARGET_DIR"
lock="$CARGO_TARGET_DIR/guardrail-selftest.lock"
exec 9>>"$lock"
if ! flock -n 9; then
  echo "guardrail self-test: another run holds $lock; wait for it to finish" >&2
  exit 2
fi

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
repo="$work/repo"
log="$work/last.log"

git -c advice.detachedHead=false clone --quiet "$root" "$repo"
cd "$repo"
git config user.name "$name"
git config user.email "$email"
git config commit.gpgsign false
scripts/install-hooks.sh >/dev/null
start=$(git rev-parse HEAD) # a commit, not a branch name, so a detached HEAD works too

passed=0
failed=0
pass() { echo "PASS $1"; passed=$((passed + 1)); }
fail() { echo "FAIL $1"; failed=$((failed + 1)); }
run() { # run a command quietly: its output goes to $log, its exit status to $code
  code=0
  "$@" >"$log" 2>&1 || code=$?
}
verdict() { # <description> <expected exit> [<text the output must contain>]: the one PASS or FAIL for the last run
  if [[ "$code" == "$2" ]] && { [[ -z "${3:-}" ]] || grep -qF -- "$3" "$log"; }; then
    pass "$1"
  else
    fail "$1 (exit $code, expected $2${3:+ with output containing \"$3\"})"
  fi
}
fake_key_found() { # $log holds a gitleaks --verbose finding of rule github-pat in fake-key.txt (gitleaks exits 1 on crashes too)
  sed 's/\x1b\[[0-9;]*m//g' "$log" | awk '
    /^Finding:/ { if (rule && file) found = 1; rule = 0; file = 0 }
    /^RuleID:[[:space:]]+github-pat$/ { rule = 1 }
    /^File:[[:space:]]+fake-key\.txt$/ { file = 1 }
    END { exit !(found || (rule && file)) }'
}
reset_to_start() { # back to the start commit with a clean tree, whatever the last check left behind
  git switch --quiet --discard-changes --detach "$start"
  git clean --quiet -fd
}

# Secrets. The fake GitHub token is generated now, so no key-shaped string is ever stored in the repo, and every
# gitleaks run redacts it and writes only to $log, so it is never printed either.
git switch --quiet -c test/clean-commit
run git commit --allow-empty -m 'test: clean commit'
verdict "pre-commit hook accepts a clean commit" 0
run scripts/scan-history.sh
verdict "scan-history.sh passes the clean history" 0 "scan-history: no leaks in"
reset_to_start
git switch --quiet -c test/fake-key
printf 'title = "no rules"\n' >"$work/no-rules.toml" # exported as GITLEAKS_CONFIG below: the guards must ignore it
printf 'github_token = "ghp_%s"\n' "$(LC_ALL=C tr -dc 'A-Za-z0-9' </dev/urandom | head -c 36 || true)" >fake-key.txt
git add fake-key.txt
run env GITLEAKS_CONFIG="$work/no-rules.toml" git commit -m 'test: fake key'
if [[ "$code" == 1 ]] && grep -qF 'gitleaks found a secret' "$log" && fake_key_found; then
  pass "pre-commit hook refuses a fake key"
else
  fail "pre-commit hook refuses a fake key (exit $code, expected 1 with a github-pat finding in fake-key.txt)"
fi
# If the hook failed open the key is already committed; otherwise force it past the hook.
if ! git diff --cached --quiet && ! git commit --quiet --no-verify -m 'test: fake key forced past the hook' >"$log" 2>&1; then
  fail "scan-history.sh finds the fake key forced past the hook (cannot commit it with --no-verify)"
else
  run env GITLEAKS_CONFIG="$work/no-rules.toml" scripts/scan-history.sh
  if [[ "$code" == 1 ]] && fake_key_found; then
    pass "scan-history.sh finds the fake key forced past the hook"
  else
    fail "scan-history.sh finds the fake key forced past the hook (exit $code, expected 1 with a github-pat finding in fake-key.txt)"
  fi
fi
reset_to_start

# Bench gate. Every probe below edits only pl-render, so each run is restricted to it with BENCH_GATE_ONLY_PACKAGE
# (bench_gate_only, which also checks the run said so). Every CI job but guardrails refuses that switch, so the CI
# bench-gate job always compares every crate; the check after these runs shows it. The unchanged tree runs with a GUNGRAUN_FILTER exported that keeps one case, so the gate is also shown
# to ignore the environment: it must still compare every case pl-render declares. The regression adds about eight
# instructions per segment to stroke_polyline; the result is unchanged.
mesh=crates/pl-render/src/mesh.rs
cases=crates/pl-render/benches/cases.rs
restricted='bench-gate: restricted to pl-render (guardrail self-test only)'
gate_runs=0
unrestricted=0
bench_gate_only() { # [<VAR=value>...]: `run scripts/bench-gate.sh HEAD` restricted to pl-render, with those variables;
  # counts the run, and counts it as unrestricted when its log does not start with $restricted
  run env "$@" BENCH_GATE_ONLY_PACKAGE=pl-render scripts/bench-gate.sh HEAD
  gate_runs=$((gate_runs + 1))
  if [[ "$(head -n 1 "$log")" != "$restricted" ]]; then unrestricted=$((unrestricted + 1)); fi
}
declared=$(cargo run --locked --quiet -p xtask -- bench-cases "$cases" | wc -l)
bench_gate_only GUNGRAUN_FILTER='*::test_mesh::*'
verdict "bench-gate compares every case of an unchanged tree, ignoring GUNGRAUN_FILTER" 0 \
  "bench-gate: pl-render: $declared of $declared benchmarks at"
if [[ -f "$mesh" ]] &&
  sed -i 's|^        let len = (dx \* dx + dy \* dy).sqrt();$|&\n        let len = (0..8).fold(len, \|acc, _\| std::hint::black_box(acc));|' "$mesh" &&
  grep -q 'black_box(acc)' "$mesh"; then
  bench_gate_only
  verdict "bench-gate fails a deliberate instruction regression" 3 "bench-gate: REGRESSION against HEAD"
  pct=$(grep -oE 'Instructions:.*\(\+[0-9.]+%\)' "$log" | grep -oE '\(\+[0-9.]+' | tr -d '(+' | sort -n | tail -n 1 || true)
  if awk -v p="${pct:-0}" 'BEGIN { exit !(p >= 5) }'; then
    pass "the regression is +${pct}% instructions (>= +5 %)"
  else
    fail "the regression is +${pct:-?}% instructions (expected >= +5 %)"
  fi
else
  fail "bench-gate fails a deliberate instruction regression (cannot apply the regression patch to $mesh)"
  fail "the regression is >= +5 % instructions (no regression patch)"
fi
reset_to_start

# Bench gate, benchmark identity. gungraun records a baseline for a case it has none for instead of comparing it, so a
# renamed case would never be compared. Here the renamed case also measures 25 % more points, a regression that no
# other case sees; the gate must fail on the rename (exit 1), not pass. A case new at HEAD passes as new (rule S1).
if [[ -f "$cases" ]] &&
  sed -i -e 's|^            stroke_polyline => |            stroke_polyline_renamed => |' \
    -e 's|^                setup: (0\.\.64)\.map(|                setup: (0..80).map(|' "$cases" &&
  grep -q '^            stroke_polyline_renamed => ' "$cases" && grep -q '^                setup: (0\.\.80)\.map(' "$cases"; then
  bench_gate_only
  verdict "bench-gate fails a renamed case that hides a regression" 1 "gungraun::benches::stroke_polyline case ran at"
else
  fail "bench-gate fails a renamed case that hides a regression (cannot rename the case in $cases)"
fi
reset_to_start
# The same kind of change made on purpose: a case deleted and listed in bench-removed.toml passes, and says why.
if [[ -f "$cases" ]] && sed -i '/^            test_mesh => /,/^            }$/d' "$cases" &&
  ! grep -q 'test_mesh' "$cases" &&
  printf '\n[[removed]]\npackage = "pl-render"\nid = "gungraun::benches::test_mesh case"\nreason = "guardrail self-test probe"\n' >>bench-removed.toml; then
  bench_gate_only
  verdict "bench-gate passes a removal listed in bench-removed.toml" 0 \
    "test_mesh case ran at $(git rev-parse --short HEAD) and was removed on purpose (bench-removed.toml: guardrail self-test probe)"
else
  fail "bench-gate passes a removal listed in bench-removed.toml (cannot delete the test_mesh case or list it)"
fi
reset_to_start
if [[ -f "$cases" ]] &&
  sed -i 's#^            test_mesh => #            stroke_polyline_wide => pl_render::mesh::stroke_polyline {\n                setup: (0..64).map(|i| [i as f32 * 10.0, (i % 7) as f32]).collect::<Vec<[f32; 2]>>(),\n                run: |points: Vec<[f32; 2]>| pl_render::mesh::stroke_polyline(\&points, 4.0),\n            }\n&#' "$cases" &&
  grep -q '^            stroke_polyline_wide => ' "$cases"; then
  bench_gate_only
  verdict "bench-gate passes a new case as new, not compared" 0 "bench-gate: pl-render: gungraun::benches::stroke_polyline_wide case is new, not compared"
else
  fail "bench-gate passes a new case as new, not compared (cannot add a case to $cases)"
fi
reset_to_start
if ((gate_runs > 0 && unrestricted == 0)); then
  pass "every bench-gate run above ($gate_runs) was restricted to pl-render"
else
  fail "every bench-gate run above was restricted to pl-render ($unrestricted of $gate_runs did not start with \"$restricted\")"
fi
run env GITHUB_JOB=bench-gate BENCH_GATE_ONLY_PACKAGE=pl-render scripts/bench-gate.sh HEAD
verdict "bench-gate refuses BENCH_GATE_ONLY_PACKAGE in the CI bench-gate job" 2 \
  "BENCH_GATE_ONLY_PACKAGE=pl-render is refused in the CI bench-gate job"

# Bench coverage. A public function with no benchmark case.
run cargo xtask bench-coverage
verdict "bench-coverage passes the committed tree" 0 "bench-coverage ok:"
if [[ -f "$mesh" ]] &&
  printf '\n/// Guardrail self-test probe: deliberately has no benchmark.\npub fn unbenched_probe() -> u8 {\n    7\n}\n' >>"$mesh"; then
  run cargo xtask bench-coverage
  verdict "bench-coverage fails a pub fn without a benchmark" 1 "MISSING benchmark: pl_render::mesh::unbenched_probe"
else
  fail "bench-coverage fails a pub fn without a benchmark (cannot append the probe to $mesh)"
fi
reset_to_start

# Identity. A commit made with a personal email address.
run scripts/check-identity.sh "$start"
verdict "check-identity.sh passes the clean history" 0
git switch --quiet -c test/bad-identity
run git -c user.email=probe@example.com commit --allow-empty -m 'test: bad identity'
verdict "pre-commit hook refuses a non-noreply email" 1 "'probe@example.com' is not a GitHub noreply address"
if git -c user.email=probe@example.com commit --quiet --allow-empty --no-verify -m 'test: bad identity forced past the hook' >"$log" 2>&1; then
  run scripts/check-identity.sh HEAD
  verdict "check-identity.sh fails a history with a non-noreply email" 1 "'probe@example.com' is not a GitHub noreply address"
else
  fail "check-identity.sh fails a history with a non-noreply email (cannot commit with --no-verify)"
fi

echo "guardrail self-test: $passed passed, $failed failed"
if ((failed > 0)); then
  exit 1
fi
