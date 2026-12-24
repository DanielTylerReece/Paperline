#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Runs one committed scenario (Task F2c) in a private data root and checks its result against an
# expectations file (ctest scenario_live_*, label gpu):
#   tests/scenario/run.sh <paperline> <scenario.json> <expect file>
# - The scenario's "@OUT@" becomes the run's output directory (export destinations).
# - The expectations file, one per line ('#' starts a comment):
#     exit <n>        the app's exit status
#     match <ERE>     matches result.json flattened to one line (runs of white space become one space,
#                     so a step reads {"detail": "...", "index": 3, "measure": "", "ok": true, "op": ...})
#     nomatch <ERE>   does not match it
#     file <name>     a non-empty file under the output directory
#     pdf <name>      a file under the output directory that starts with the PDF signature "%PDF-" (G93)
# - Exit 77 without a display (ctest reports it skipped: a plain ctest has none), 0 when every line
#   holds, 1 otherwise (then result.json is printed: counts and states only), 2 for a usage error.
set -uo pipefail
[[ -n "${DISPLAY:-}${WAYLAND_DISPLAY:-}" ]] || exit 77
(($# == 3)) || {
  echo "usage: tests/scenario/run.sh <paperline> <scenario.json> <expect file>" >&2
  exit 2
}
app=$1
scenario=$2
expect=$3
[[ -r "$scenario" && -r "$expect" ]] || {
  echo "run.sh: cannot read the scenario or the expectations" >&2
  exit 2
}
work=$(mktemp -d) || exit 1
trap 'rm -rf "$work"' EXIT
out=$work/out
mkdir "$out" || exit 1
sed "s|@OUT@|$out|g" "$scenario" >"$work/scenario.json" || exit 1
dbus-run-session -- "$app" --data-root "$work/root" --scenario "$work/scenario.json" \
  --scenario-out "$out" >"$work/app.log" 2>&1
rc=$?
flat=$(tr '\n' ' ' <"$out/result.json" 2>/dev/null | sed -E 's/[[:space:]]+/ /g')
failed=0
while IFS= read -r line || [[ -n "$line" ]]; do
  case $line in
    '' | '#'*) ;;
    'exit '*)
      if [[ "$rc" != "${line#exit }" ]]; then
        echo "run.sh: exit $rc, expected ${line#exit }"
        failed=1
      fi
      ;;
    'match '*)
      if ! grep -Eq -- "${line#match }" <<<"$flat"; then
        echo "run.sh: no match for: ${line#match }"
        failed=1
      fi
      ;;
    'nomatch '*)
      if grep -Eq -- "${line#nomatch }" <<<"$flat"; then
        echo "run.sh: unexpected match for: ${line#nomatch }"
        failed=1
      fi
      ;;
    'file '*)
      if [[ ! -s "$out/${line#file }" ]]; then
        echo "run.sh: missing or empty: ${line#file }"
        failed=1
      fi
      ;;
    'pdf '*)
      # cmp -n 5: the first five bytes; a shorter or missing file differs.
      if ! cmp -s -n 5 "$out/${line#pdf }" <(printf '%%PDF-'); then
        echo "run.sh: not a PDF: ${line#pdf }"
        failed=1
      fi
      ;;
    *)
      echo "run.sh: bad expectation line: $line" >&2
      exit 2
      ;;
  esac
done <"$expect"
if ((failed)); then
  echo "--- result.json"
  cat "$out/result.json" 2>/dev/null || echo "(none)"
  echo "--- the app's last lines"
  tail -n 20 "$work/app.log"
fi
exit "$failed"
