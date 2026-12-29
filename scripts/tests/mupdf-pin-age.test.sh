#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Tests ci/mupdf-pin-age.sh (G53) without the network: a throwaway git repository stands in for the mupdf-rs clone
# (its HEAD pins a synthetic MuPDF commit as the mupdf-sys/mupdf submodule), and a fake git on PATH answers
# `ls-remote` with fixture output and exit status, passing every other command to the real git. Every case except
# usage must exit 0: the check warns, it never fails the job. Needs bash, git, grep and timeout.
# Run: scripts/tests/mupdf-pin-age.test.sh
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
script=$root/ci/mupdf-pin-age.sh
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
fail=0
real_git=$(command -v git)
mkdir -p "$work/bin"
cat > "$work/bin/git" <<'EOF'
#!/usr/bin/env bash
for a in "$@"; do
  if [[ $a == ls-remote ]]; then
    printf '%s\n' "$*" > "$FAKE_ARGS"
    if [[ -n ${FAKE_TAGS:-} ]]; then cat "$FAKE_TAGS"; fi
    exit "${FAKE_RC:-0}"
  fi
done
exec "$REAL_GIT" "$@"
EOF
chmod +x "$work/bin/git"

# Synthetic commits: the pinned MuPDF commit, other release commits, annotated tag objects, the mupdf-rs commit.
pin=73d3100d00000000000000000000000000000001
other() { printf '%039x%x' 0 "$1"; } # other <n>: a commit that is not the pin
tagobj() { printf 'a%038x%x' 0 "$1"; }

# clone <kind>: the stand-in clone at $work/clone. gitlink: HEAD pins $pin at mupdf-sys/mupdf; none: HEAD has no
# such entry; tree: mupdf-sys/mupdf is a directory; empty: a repository with no commit
clone() {
  rm -rf "$work/clone"
  "$real_git" init -q "$work/clone"
  local g=("$real_git" -C "$work/clone")
  case $1 in
    gitlink) "${g[@]}" update-index --add --cacheinfo "160000,$pin,mupdf-sys/mupdf" ;;
    none) printf 'x\n' > "$work/clone/README"; "${g[@]}" add README ;;
    tree) mkdir -p "$work/clone/mupdf-sys/mupdf"; printf 'x\n' > "$work/clone/mupdf-sys/mupdf/f"; "${g[@]}" add mupdf-sys ;;
    empty) return 0 ;;
  esac
  GIT_AUTHOR_NAME=fixture GIT_AUTHOR_EMAIL=fixture GIT_COMMITTER_NAME=fixture GIT_COMMITTER_EMAIL=fixture \
    GIT_AUTHOR_DATE='2026-01-01T00:00:00Z' GIT_COMMITTER_DATE='2026-01-01T00:00:00Z' "${g[@]}" commit -q -m fixture
  rs=$("${g[@]}" rev-parse --short=7 HEAD)
}
# tags <sha> <name> ...: the fake ls-remote output, one `<sha>\trefs/tags/<name>` line per pair
tags() {
  : > "$work/tags"
  while (($# >= 2)); do printf '%s\trefs/tags/%s\n' "$1" "$2" >> "$work/tags"; shift 2; done
}
# expect <name> <ERE the output must match> [<ERE it must not match>] [-- NAME=VALUE...]
expect() {
  local name=$1 pattern=$2 refuse='' got out
  shift 2
  if (($#)) && [[ $1 != -- ]]; then refuse=$1; shift; fi
  if (($#)); then shift; fi
  : > "$work/summary"
  out=$(env PATH="$work/bin:$PATH" REAL_GIT="$real_git" FAKE_ARGS="$work/args" FAKE_TAGS="$work/tags" \
    GITHUB_STEP_SUMMARY="$work/summary" "$@" "$script" "$work/clone" 2>&1) && got=0 || got=$?
  if [[ $got == 0 ]] && grep -qE -- "$pattern" <<<"$out" && { [[ -z $refuse ]] || ! grep -qE -- "$refuse" <<<"$out"; }; then
    echo "ok   $name"
  else
    echo "FAIL $name (exit $got, want 0): ${out//$work/<work>}"
    fail=1
  fi
}
# summary <name> <ERE the step summary must match>
summary() {
  if grep -qE -- "$2" "$work/summary"; then echo "ok   $1"; else echo "FAIL $1: summary '$(cat "$work/summary")'"; fail=1; fi
}

clone gitlink
newer() { printf '::warning title=MuPDF pin age::MuPDF %s is out; Paperline is pinned to %s [(]mupdf-rs %s[)]; the scanner cannot see every MuPDF fix[.]$' "$1" "$2" "$rs"; }
current() { printf '^MuPDF pin age: MuPDF %s is the newest stable release, and Paperline pins it [(]mupdf-rs %s[)][.]$' "$1" "$rs"; }
unknown='^::warning title=MuPDF pin age::cannot tell whether MuPDF has a newer stable release: '
current_any='is the newest stable release'

echo "== a newer stable release"
tags "$(other 1)" 1.27.1 "$pin" 1.27.2 "$(other 2)" 1.28.0-rc1 "$(other 3)" 1.28.7 "$(other 4)" 1.28.6
expect "1.28.7 is out, pinned to 1.27.2: a warning naming both" "$(newer 1.28.7 1.27.2)" "$current_any"
summary "  and the step summary line" "^MuPDF 1.28.7 is out; Paperline is pinned to 1.27.2 [(]mupdf-rs ${rs}[)]; the scanner cannot see every MuPDF fix[.]$"
if grep -qx -- '-C .* -c credential.helper= ls-remote --tags https://github.com/ArtifexSoftware/mupdf' "$work/args"; then
  echo "ok   ls-remote: tags only, from ArtifexSoftware/mupdf, outside any repository, no credential helper"
else
  echo "FAIL ls-remote arguments: $(cat "$work/args")"
  fail=1
fi
tags "$pin" 1.28.7 "$(other 1)" 1.28.10 "$(other 2)" 1.28.9
expect "versions, not strings: 1.28.10 is newer than 1.28.7" "$(newer 1.28.10 1.28.7)"
tags "$pin" 1.9.3 "$(other 1)" 1.10.0
expect "versions, not strings: 1.10.0 is newer than 1.9.3" "$(newer 1.10.0 1.9.3)"
tags "$pin" 1.27.2 "$(other 1)" 2.0.0 "$(other 2)" 1.99.99
expect "a new major version" "$(newer 2.0.0 1.27.2)"
tags "$(tagobj 1)" 1.27.2 "$pin" '1.27.2^{}' "$(tagobj 2)" 1.28.7 "$(other 1)" '1.28.7^{}'
expect "annotated tags: the pin is found through the commit its tag peels to" "$(newer 1.28.7 1.27.2)"
tags "$pin" '1.27.2^{}' "$(tagobj 1)" 1.27.2 "$(other 1)" 1.28.7
expect "annotated tags, the peeled line first: the tag object's line does not replace the commit" "$(newer 1.28.7 1.27.2)"

echo "== up to date"
tags "$(other 1)" 1.27.0 "$(other 2)" 1.27.1 "$pin" 1.27.2 "$(other 3)" 1.26.12
expect "the pin is the newest stable release" "$(current 1.27.2)" '::warning'
summary "  and the step summary line" "^MuPDF 1.27.2 is the newest stable release, and Paperline pins it [(]mupdf-rs ${rs}[)][.]$"
tags "$pin" 1.28.10 "$(other 1)" 1.28.7 "$(other 2)" 1.28.9
expect "versions, not strings: 1.28.10 is newer than 1.28.9 and 1.28.7" "$(current 1.28.10)" '::warning'
tags "$pin" 1.27.2 "$(other 1)" 1.28.0-rc1 "$(other 2)" 1.28.0-rc2 "$(other 3)" 1.28.0-beta1 "$(other 4)" 1.28.0b \
  "$(other 5)" 1.28 "$(other 6)" 1.10a "$(other 7)" 1.18.1-so-3.11.12 "$(other 8)" 1.28.0.1 "$(other 9)" v1.28.0 \
  "$(other 10)" 1.28.0000000001
expect "newer tags that are not x.y.z (rc, beta, two-part, so-, four-part, v-prefixed, 10-digit) do not count" "$(current 1.27.2)" '::warning'
tags "$pin" 1.27.2 "$pin" 1.27.2-so-1.0 "$(other 1)" 1.27.1
expect "a second, non-stable tag on the pinned commit" "$(current 1.27.2)" '::warning'

echo "== cannot tell: a warning of its own, never \"up to date\""
printf 'hello\nworld\n' > "$work/tags"
expect "garbage output" "${unknown}line 1 of git ls-remote's output is not " "$current_any"
summary "  and the step summary line" '^MuPDF pin age unknown: line 1 of '
tags "$pin" 1.27.2 "$(other 1)" 1.28.7; printf '%s refs/tags/1.28.8\n' "$(other 2)" >> "$work/tags"
expect "one line without its tab among good lines" "${unknown}line 3 of git ls-remote's output" "$current_any|is out"
tags "$pin" 1.27.2; printf '%s\trefs/heads/master\n' "$(other 1)" >> "$work/tags"
expect "a line that is not a tag" "${unknown}line 2 of " "$current_any"
printf '%s\trefs/tags/1.27.2\n' "${pin:0:39}" > "$work/tags"
expect "a short object id" "${unknown}line 1 of " "$current_any"
: > "$work/tags"
expect "empty output" "${unknown}git ls-remote listed no tags" "$current_any"
tags "$pin" 1.27.2 "$(other 1)" 1.28.7
expect "git ls-remote fails (no network)" "${unknown}git ls-remote failed [(]exit 128[)]" "$current_any|is out" -- FAKE_RC=128
expect "git ls-remote times out" "${unknown}git ls-remote did not answer within 120 s" "$current_any|is out" -- FAKE_RC=124
tags "$(other 1)" 1.27.1 "$(other 2)" 1.28.7
expect "no tag on the pinned commit" "${unknown}no stable x[.]y[.]z tag points at the pinned MuPDF commit 73d3100 [(]mupdf-rs ${rs}[)]; the newest stable release is 1[.]28[.]7" "$current_any"
tags "$pin" 1.28.0-rc1 "$(other 1)" 1.27.2
expect "only a release candidate on the pinned commit" "${unknown}no stable x[.]y[.]z tag points at the pinned" "$current_any"
tags "$pin" 1.28.0-rc1 "$(other 1)" 1.28.0-rc2
expect "no stable tag at all" "${unknown}none of the 2 tags is a stable x[.]y[.]z release" "$current_any"
clone none; tags "$pin" 1.27.2
expect "a mupdf-rs commit without mupdf-sys/mupdf" "${unknown}mupdf-rs $rs has no mupdf-sys/mupdf submodule" "$current_any"
clone tree
expect "mupdf-sys/mupdf is a directory, not a submodule" "${unknown}mupdf-rs $rs has no mupdf-sys/mupdf submodule" "$current_any"
clone empty
expect "a clone with no commit" "${unknown}no mupdf-rs commit in " "$current_any"
rm -rf "$work/clone"
expect "no clone at all (the clone step failed)" "${unknown}no mupdf-rs commit in " "$current_any"

echo "== the step summary"
clone gitlink; tags "$pin" 1.27.2 "$(other 1)" 1.28.7
expect "no GITHUB_STEP_SUMMARY (a local run): still a warning, exit 0" "$(newer 1.28.7 1.27.2)" -- GITHUB_STEP_SUMMARY=
mkdir -p "$work/ro"; chmod 500 "$work/ro"
if ((EUID != 0)); then # root writes anywhere
  expect "an unwritable step summary: the warning still comes, exit 0" "$(newer 1.28.7 1.27.2)" -- GITHUB_STEP_SUMMARY="$work/ro/summary"
fi
chmod 700 "$work/ro"

echo "== usage"
for args in "" "a b"; do
  # shellcheck disable=SC2086 # the words are the arguments
  out=$("$script" $args 2>&1) && got=0 || got=$?
  if [[ $got == 2 && $out == usage:* ]]; then echo "ok   usage: '$args'"; else echo "FAIL usage: '$args' (exit $got): $out"; fail=1; fi
done

if ((fail)); then
  echo "mupdf-pin-age.test: FAILED"
  exit 1
fi
echo "mupdf-pin-age.test: all cases passed"
