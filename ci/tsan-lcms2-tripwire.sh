#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# The lcms2 tripwires of the nightly tsan job (G47; .github/workflows/nightly.yml). Each reads one lcms2 function in the
# locked mupdf-sys and checks the ci/tsan-suppressions.txt rule that hides that function's race:
#   ci/tsan-lcms2-tripwire.sh cmsD50_xyY    thirdparty/lcms2/src/cmswtpnt.c   race:lcms2mt_cmsD50_xyY
#   ci/tsan-lcms2-tripwire.sh _cmsGetTime   thirdparty/lcms2/src/cmsplugin.c  race:lcms2mt__cmsGetTime
# It reads one of three states, and "unfixed" only from a positive match of the racy code:
#   unfixed  the function is still exactly the racy code that the rule's block describes and, for _cmsGetTime, nothing
#            names HAVE_GMTIME_R or HAVE_GMTIME_S where the lcms2 build takes its flags from. The rule is still needed
#            and still exact: exit 0.
#   fixed    the race is gone. Exit 1 while the rule is in the file: delete the rule and its block and rerun the tsan
#            job. Exit 0 once the rule is gone.
#   unknown  anything else, including code that still races but has changed, so that the rule may no longer be exact.
#            Exit 1: re-read the function against the rule's block, then change the rule, the block and this script
#            together.
# The C is read with its comments removed and its string and character literals emptied. The function is its only
# definition: a line that starts in column 0, names the function before a `(` and does not end in `;`, up to the next
# line that starts with `}`. Its statements are the text between `;`, `{` and `}`; a preprocessor line is a statement
# of its own; whitespace is kept only between two name characters. A rule is in the file when a race: line that is not
# a comment names the function.
# Run from the workspace root with NIGHTLY set: cargo +$NIGHTLY metadata --locked finds mupdf-sys. Exit 2: usage.
# scripts/tests/tsan-lcms2-tripwire.test.sh runs every branch on synthetic trees (ci.yml, job tripwire-tests).
set -euo pipefail
shopt -s nullglob

usage() {
  echo "usage: NIGHTLY=<toolchain> ci/tsan-lcms2-tripwire.sh cmsD50_xyY|_cmsGetTime, from the workspace root" >&2
  exit 2
}
(($# == 1)) && [[ -n ${NIGHTLY:-} ]] || usage
fn=$1
case $fn in
  cmsD50_xyY) file=cmswtpnt.c tag="G47 D50 tripwire" rule=race:lcms2mt_cmsD50_xyY ;;
  _cmsGetTime) file=cmsplugin.c tag="G47 gmtime tripwire" rule=race:lcms2mt__cmsGetTime ;;
  *) usage ;;
esac
error() {
  echo "::error::$tag: $*"
  exit 1
}

[[ -f ci/tsan-suppressions.txt ]] || error "no ci/tsan-suppressions.txt here: run from the workspace root"
meta=$(cargo +"$NIGHTLY" metadata --locked --format-version 1) || error "cargo metadata failed"
manifest=$(jq -r '.packages[] | select(.name == "mupdf-sys") | .manifest_path' <<<"$meta") || error "jq cannot read cargo metadata"
[[ -n $manifest && $manifest != *$'\n'* ]] || error "no single mupdf-sys package in cargo metadata"
sys=$(dirname "$manifest")
src=$sys/mupdf/thirdparty/lcms2/src/$file
[[ -f $src ]] || error "no $src"

# Prints "unknown", or one line per statement of the function ("B <statement>") and per file-scope static declaration
# ("F <statement>"). POSIX awk only: no anchors inside groups, no character classes, no intervals; LC_ALL=C makes every
# awk read bytes.
extract=$(
  cat <<'AWK'
function canon(s,    out, k, n, ch, last, sp) {
  gsub(/[ \t\r\f\v]+/, " ", s)
  out = ""; last = ""; sp = 0; n = length(s)
  for (k = 1; k <= n; k++) {
    ch = substr(s, k, 1)
    if (ch == " ") { sp = 1; continue }
    if (sp && last ~ /[A-Za-z0-9_]/ && ch ~ /[A-Za-z0-9_]/) out = out " "
    out = out ch; last = ch; sp = 0
  }
  return out
}
function stmt(s) {
  s = canon(s)
  if (s != "") { outb = outb "B " s "\n"; nb++ }
}
function code(s,    n, P, k) {
  n = split(s, P, /[;{}]/)
  if (n == 0) return
  cur = cur " " P[1]
  for (k = 2; k <= n; k++) { stmt(cur); cur = P[k] }
}
# The line without comments, and with each literal emptied ("" or ''). A block comment becomes one space and may
# run on over lines (incomment); a literal must end on its line (bad otherwise).
function strip(line,    out, j, tok, k, ch) {
  out = ""
  while (line != "") {
    if (incomment) {
      j = index(line, "*/")
      if (!j) return out
      line = substr(line, j + 2); incomment = 0; out = out " "
      continue
    }
    if (!match(line, /\/\*|\/\/|["']/)) return out line
    out = out substr(line, 1, RSTART - 1); tok = substr(line, RSTART, RLENGTH); line = substr(line, RSTART + RLENGTH)
    if (tok == "/*") { incomment = 1; continue }
    if (tok == "//") return out
    k = 1
    while ((ch = substr(line, k, 1)) != tok) {
      if (ch == "") { bad = 1; return out }
      k += (ch == "\\") ? 2 : 1
    }
    out = out tok tok; line = substr(line, k + 1)
  }
  return out
}
{
  line = $0; sub(/\r$/, "", line); line = strip(line)
  if (!f) {
    if (line ~ /^[^ \t\f\v#]/ && (" " line) ~ ("[^A-Za-z0-9_]" fn "[ \t]*[(]") && line !~ /;[ \t]*$/) {
      defs++
      if (defs == 1) { f = 1; cur = ""; k = index(line, "{"); if (k) code(substr(line, k + 1)) }
    } else if (line ~ /^static[ \t]/ && line !~ /[(]/) {
      n = split(line, P, /;/)
      for (k = 1; k <= n; k++) { s = canon(P[k]); if (s ~ /^static /) outb = outb "F " s "\n" }
    }
    next
  }
  if (line ~ /^}/) { stmt(cur); cur = ""; f = 0; done = 1; next }
  if (line ~ /^[ \t]*#/) { stmt(cur); cur = ""; stmt(line); next }
  code(line)
}
END {
  if (incomment || bad || defs != 1 || !done || !nb) { print "unknown"; exit }
  printf "%s", outb
}
AWK
)

id='[A-Za-z_][A-Za-z0-9_]*'
body=() scope=()
state=unknown why="it has no single definition ended by a } at the start of a line, or a comment or literal never ends"
extracted=$(LC_ALL=C awk -v fn="$fn" "$extract" "$src") || error "awk failed on $src"
if [[ $extracted != unknown ]]; then
  while IFS= read -r l; do
    case $l in
      "B "*) body+=("${l#B }") ;;
      "F "*) scope+=("${l#F }") ;;
    esac
  done <<<"$extracted"
fi

# cmsD50_xyY. Racy, exactly: `static T S;`, an optional `cmsUNUSED_PARAMETER(C);`, `cmsXYZ2xyY(C, &S,
# cmsD50_XYZ(C));`, `return &S;` and nothing else, T not const or volatile (vendored: static cmsCIExyY D50xyY, no
# cmsUNUSED_PARAMETER, C = ContextID). Fixed: no cmsXYZ2xyY call in it passes &S for any static S declared without
# const, in the function or at file scope. Anything else is unknown.
read_d50() {
  local n=${#body[@]} i=1 type s p v re fills=0
  local decl="^static ($id) ($id)\$" unused="^cmsUNUSED_PARAMETER[(]${id}[)]\$" call ret tail_id="($id)\$"
  local word_const='[^A-Za-z0-9_]const[^A-Za-z0-9_]'
  local -a statics=()
  if ((n >= 3)) && [[ ${body[0]} =~ $decl ]]; then
    type=${BASH_REMATCH[1]} s=${BASH_REMATCH[2]}
    call="^cmsXYZ2xyY[(]($id),&$s,cmsD50_XYZ[(]($id)[)][)]\$" ret="^return&$s\$"
    if [[ ${body[1]} =~ $unused ]]; then i=2; fi
    if [[ $type != const && $type != volatile ]] && ((n == i + 2)) && [[ ${body[i]} =~ $call ]] &&
      [[ ${BASH_REMATCH[1]} == "${BASH_REMATCH[2]}" ]] && [[ ${body[i + 1]} =~ $ret ]]; then
      state=unfixed why="the vendored cmsD50_xyY is still exactly the racy code of the rule's block (it fills its non-const static through cmsXYZ2xyY)"
      return 0
    fi
  fi
  for p in "${scope[@]}" "${body[@]}"; do
    if [[ $p == "static "* && ! " $p " =~ $word_const ]]; then
      v=${p%%=*} v=${v%%\[*} v=${v%%\{*}
      if [[ $v =~ $tail_id ]]; then statics+=("${BASH_REMATCH[1]}"); fi
    fi
  done
  for p in "${body[@]}"; do
    if [[ $p == *'cmsXYZ2xyY('* ]]; then
      for v in "${statics[@]}"; do
        re="&$v([^A-Za-z0-9_]|\$)"
        if [[ $p =~ $re ]]; then fills=1; fi
      done
    fi
  done
  if ((fills)); then
    state=unknown why="it still fills a non-const static through cmsXYZ2xyY, but its statements are no longer the static's declaration, an optional cmsUNUSED_PARAMETER, that call and the return"
  else
    state=fixed why="the vendored cmsD50_xyY no longer fills a non-const static through cmsXYZ2xyY"
  fi
}

# _cmsGetTime as vendored (MuPDF 1.27.2), statement by statement. Its preprocessor conditionals name only
# HAVE_GMTIME_R and HAVE_GMTIME_S, so with neither defined the #else branch is compiled: gmtime() under lcms2's context
# mutex, and the copy of the static struct tm it returns (*ptr_time = *t) after the unlock. That copy is the race.
gmtime_racy=(
  'struct tm*t'
  '#if defined(HAVE_GMTIME_R)||defined(HAVE_GMTIME_S)'
  'struct tm tm'
  '#endif'
  'time_t now=time(NULL)'
  '#ifdef HAVE_GMTIME_R'
  't=gmtime_r(&now,&tm)'
  '#elif defined(HAVE_GMTIME_S)'
  't=gmtime_s(&tm,&now)==0?&tm:NULL'
  '#else'
  'if(!InitContextMutex())return FALSE'
  '_cmsEnterCriticalSectionPrimitive(&_cmsContextPoolHeadMutex)'
  't=gmtime(&now)'
  '_cmsLeaveCriticalSectionPrimitive(&_cmsContextPoolHeadMutex)'
  '#endif'
  'if(t==NULL)return FALSE'
  'else'
  '*ptr_time=*t'
  'return TRUE'
)
# _cmsGetTime. Racy, exactly: the statements above, and no build input names either macro. Fixed: it calls no
# gmtime(), or it copies gmtime()'s result (`... = *t`) before the next unlock; or the statements are exact and a
# build input names HAVE_GMTIME_R or HAVE_GMTIME_S. Anything else is unknown.
read_gmtime() {
  local p calls=0 lock=0 open=0 copied=0
  local plain='(^|[^A-Za-z0-9_])gmtime[(]' enter='^_cmsEnterCriticalSectionPrimitive[(]'
  local leave='^_cmsLeaveCriticalSectionPrimitive[(]' copy='=[*]t$'
  if [[ $(printf '%s\n' "${body[@]}") == "$(printf '%s\n' "${gmtime_racy[@]}")" ]]; then
    read_build
    return 0
  fi
  for p in "${body[@]}"; do
    if [[ $p =~ $enter ]]; then lock=1; fi
    if [[ $p =~ $leave ]]; then lock=0 open=0; fi
    if [[ $p =~ $plain ]]; then calls=$((calls + 1)) open=$lock; fi
    if ((open)) && [[ $p =~ $copy ]]; then copied=1; fi
  done
  if ((calls == 0)); then
    state=fixed why="the vendored _cmsGetTime no longer calls gmtime()"
  elif ((calls == 1 && copied)); then
    state=fixed why="the vendored _cmsGetTime copies gmtime()'s result before it leaves lcms2's context mutex"
  else
    state=unknown why="it still calls gmtime(), but its statements are no longer the vendored ones"
  fi
}
# Where the lcms2 build takes its flags from: mupdf-sys's build.rs and make.rs; MuPDF's Makefile, Makerules, Makethird
# and Makelists; lcms2's headers; the workspace's .cargo/config.toml; and the environment, which cc reads
# (CFLAGS_<target> and the rest) and make.rs:228 hands to MuPDF's make as XCFLAGS. Any mention counts as a definition.
# Not the whole package: curl's platform headers (thirdparty/curl/lib/config-*.h) name HAVE_GMTIME_R.
read_build() {
  local f kv hits rc=0
  local -a inputs=("$sys/build.rs" "$sys/make.rs" "$sys/mupdf/Makefile" "$sys/mupdf/Makerules" "$sys/mupdf/Makethird" "$sys/mupdf/Makelists")
  local -a include=("$sys"/mupdf/thirdparty/lcms2/include/*.h) internal=("$sys"/mupdf/thirdparty/lcms2/src/*.h)
  for f in "${inputs[@]}"; do
    if [[ ! -f $f ]]; then
      state=unknown why="no $f, which the lcms2 build takes flags from"
      return 0
    fi
  done
  if ((${#include[@]} == 0 || ${#internal[@]} == 0)); then
    state=unknown why="no headers in lcms2's include or src directory"
    return 0
  fi
  inputs+=("${include[@]}" "${internal[@]}")
  if [[ -f .cargo/config.toml ]]; then inputs+=(.cargo/config.toml); fi
  hits=$(grep -lE 'HAVE_GMTIME_[RS]' -- "${inputs[@]}") || rc=$?
  if ((rc > 1)); then
    state=unknown why="grep could not read the lcms2 build's inputs"
    return 0
  fi
  while IFS= read -r -d '' kv; do
    if [[ $kv == *HAVE_GMTIME_[RS]* ]]; then hits+=$'\n'"the environment variable ${kv%%=*}"; fi
  done < <(env -0)
  hits=${hits#$'\n'}
  if [[ -n $hits ]]; then
    state=fixed why="the vendored _cmsGetTime is the racy code, but HAVE_GMTIME_R or HAVE_GMTIME_S is named in ${hits//$'\n'/, } (each mention read as defining it for lcms2)"
  else
    state=unfixed why="the vendored _cmsGetTime is still exactly the racy code of the rule's block (gmtime() under lcms2's context mutex, the copy of its static struct tm after the unlock) and nothing names HAVE_GMTIME_R or HAVE_GMTIME_S"
  fi
}

if [[ $extracted != unknown ]]; then
  case $fn in
    cmsD50_xyY) read_d50 ;;
    _cmsGetTime) read_gmtime ;;
  esac
fi
case $state in
  unfixed) echo "$tag: $why, so $rule is still needed" ;;
  fixed)
    found=0
    grep -qE "^[[:space:]]*race:[^#]*$fn" ci/tsan-suppressions.txt || found=$?
    if ((found == 0)); then
      error "$why: delete $rule and its block from ci/tsan-suppressions.txt and rerun the tsan job"
    elif ((found > 1)); then
      error "$why, but grep cannot read ci/tsan-suppressions.txt"
    fi
    echo "$tag: $why, and $rule is gone" ;;
  *) error "cannot read $fn in $src as the racy code of the rule's block: $why. Re-read it against the block in ci/tsan-suppressions.txt, which may no longer be exact" ;;
esac
