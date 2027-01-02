#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Tests ci/tsan-lcms2-tripwire.sh, the nightly tsan job's lcms2 tripwires (G47), on synthetic trees: a workspace with
# its suppression file, and a fake mupdf-sys whose lcms2 functions and build inputs have the shape of the ones that
# mupdf-rs 80e7792 vendors (MuPDF 1.27.2), or a changed shape; a fake cargo prints the chosen metadata. Every case runs
# with the awk on PATH, which on ci.yml's runner is the nightly's own, and again with mawk and with gawk --posix where
# they are installed. Needs bash, jq, grep, sed and awk. Run: scripts/tests/tsan-lcms2-tripwire.test.sh
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
tripwire=$root/ci/tsan-lcms2-tripwire.sh
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
command -v jq >/dev/null || { echo "tsan-lcms2-tripwire.test: jq is missing" >&2; exit 2; }
mkdir -p "$work/bin"
# shellcheck disable=SC2016 # the fake cargo expands $FAKE_META when it runs
printf '#!/usr/bin/env bash\ncat "$FAKE_META"\n' > "$work/bin/cargo"
chmod +x "$work/bin/cargo"
fail=0

WTPNT_HEAD=$(cat <<'EOF'
//  Synthetic stand-in for lcms2's src/cmswtpnt.c.
#include "lcms2_internal.h"

// D50 - Widely used
const cmsCIEXYZ* CMSEXPORT cmsD50_XYZ(cmsContext ContextID)
{
    static cmsCIEXYZ D50XYZ = {cmsD50X, cmsD50Y, cmsD50Z};
    cmsUNUSED_PARAMETER(ContextID);

    return &D50XYZ;
}
EOF
)
WTPNT_TAIL=$(cat <<'EOF'

// Obtains WhitePoint from Temperature
cmsBool  CMSEXPORT cmsWhitePointFromTemp(cmsContext ContextID, cmsCIExyY* WhitePoint, cmsFloat64Number TempK)
{
    cmsFloat64Number x = TempK;

    cmsUNUSED_PARAMETER(ContextID);
    WhitePoint -> x = x;
    return TRUE;
}
EOF
)
D50_RACY=$(cat <<'EOF'

const cmsCIExyY* CMSEXPORT cmsD50_xyY(cmsContext ContextID)
{
    static cmsCIExyY D50xyY;

    cmsXYZ2xyY(ContextID, &D50xyY, cmsD50_XYZ(ContextID));

    return &D50xyY;
}
EOF
)
D50_FIXED=$(cat <<'EOF'

const cmsCIExyY* CMSEXPORT cmsD50_xyY(cmsContext ContextID)
{
    static const cmsCIExyY D50xyY = {0.3457, 0.3585, 1.0};
    cmsUNUSED_PARAMETER(ContextID);

    return &D50xyY;
}
EOF
)
D50_FIXED_COMMENTS=$(cat <<'EOF'

const cmsCIExyY* CMSEXPORT cmsD50_xyY(cmsContext ContextID)
{
    static const cmsCIExyY D50xyY = {0.3457, 0.3585, 1.0};
    /* static cmsCIExyY D50xyY;
       cmsXYZ2xyY(ContextID, &D50xyY, cmsD50_XYZ(ContextID)); */
    // cmsXYZ2xyY(ContextID, &D50xyY, cmsD50_XYZ(ContextID));
    cmsUNUSED_PARAMETER(ContextID);
    return &D50xyY;
}
EOF
)
D50_UNUSED=$(cat <<'EOF'

const cmsCIExyY* CMSEXPORT cmsD50_xyY(cmsContext ContextID)
{
    static cmsCIExyY D50xyY;
    cmsUNUSED_PARAMETER(ContextID);
    cmsXYZ2xyY(ContextID, &D50xyY, cmsD50_XYZ(ContextID));
    return &D50xyY;
}
EOF
)
# Tab-indented on purpose here and in GMT_REFORMATTED: the reading must not depend on the kind of whitespace.
D50_SPLIT=$(cat <<'EOF'

const cmsCIExyY* CMSEXPORT cmsD50_xyY(cmsContext ContextID)
{
	static cmsCIExyY   D50xyY;   // filled on every call

	cmsXYZ2xyY(ContextID,        /* the context */
	           & D50xyY,
	           cmsD50_XYZ( ContextID ) );   // D50 XYZ

	return & D50xyY;
}
EOF
)
D50_MARKERS=$(cat <<'EOF'
// a line comment with /* inside it
static const char Opener[] = "/* not a comment";
static const char Quote = '"';
static const char Slashes[] = "// not a comment either";
EOF
)
D50_EXTRA=$(cat <<'EOF'

const cmsCIExyY* CMSEXPORT cmsD50_xyY(cmsContext ContextID)
{
    static cmsCIExyY D50xyY;

    cmsXYZ2xyY(ContextID, &D50xyY, cmsD50_XYZ(ContextID));
    D50xyY.Y = 1.0;

    return &D50xyY;
}
EOF
)
D50_FILESCOPE=$(cat <<'EOF'

static cmsCIExyY D50xyY;

const cmsCIExyY* CMSEXPORT cmsD50_xyY(cmsContext ContextID)
{
    cmsXYZ2xyY(ContextID, &D50xyY, cmsD50_XYZ(ContextID));
    return &D50xyY;
}
EOF
)
D50_INDENTED=$(cat <<'EOF'

const cmsCIExyY* CMSEXPORT cmsD50_xyY(cmsContext ContextID)
{
    static cmsCIExyY D50xyY;
    cmsXYZ2xyY(ContextID, &D50xyY, cmsD50_XYZ(ContextID));
    return &D50xyY;
    }
EOF
)
D50_ASSIGNED=$(cat <<'EOF'

const cmsCIExyY* CMSEXPORT cmsD50_xyY(cmsContext ContextID)
{
    static cmsCIExyY D50xyY;
    cmsCIExyY xyY;

    cmsXYZ2xyY(ContextID, &xyY, cmsD50_XYZ(ContextID));
    D50xyY = xyY;
    return &D50xyY;
}
EOF
)
D50_TWICE=$(cat <<'EOF'
#ifdef CMS_CONST_D50
const cmsCIExyY* CMSEXPORT cmsD50_xyY(cmsContext ContextID)
{
    static const cmsCIExyY D50xyY = {0.3457, 0.3585, 1.0};
    return &D50xyY;
}
#else
const cmsCIExyY* CMSEXPORT cmsD50_xyY(cmsContext ContextID)
{
    static cmsCIExyY D50xyY;

    cmsXYZ2xyY(ContextID, &D50xyY, cmsD50_XYZ(ContextID));

    return &D50xyY;
}
#endif
EOF
)

PLUGIN_HEAD=$(cat <<'EOF'
//  Synthetic stand-in for lcms2's src/cmsplugin.c.
#include "lcms2_internal.h"

static _cmsMutex _cmsContextPoolHeadMutex = CMS_MUTEX_INITIALIZER;

cmsUInt32Number _cmsAdjustReferenceCount(cmsUInt32Number *rc, int delta)
{
    cmsUInt32Number refs;

    _cmsEnterCriticalSectionPrimitive(&_cmsContextPoolHeadMutex);
    *rc += delta;
    refs = *rc;
    _cmsLeaveCriticalSectionPrimitive(&_cmsContextPoolHeadMutex);

    return refs;
}

EOF
)
GMT_RACY=$(cat <<'EOF'
// Use context mutex to provide thread-safe time
cmsBool _cmsGetTime(struct tm* ptr_time)
{
    struct tm* t;
#if defined(HAVE_GMTIME_R) || defined(HAVE_GMTIME_S)
    struct tm tm;
#endif

    time_t now = time(NULL);

#ifdef HAVE_GMTIME_R
    t = gmtime_r(&now, &tm);
#elif defined(HAVE_GMTIME_S)
    t = gmtime_s(&tm, &now) == 0 ? &tm : NULL;
#else
    if (!InitContextMutex()) return FALSE;

    _cmsEnterCriticalSectionPrimitive(&_cmsContextPoolHeadMutex);
    t = gmtime(&now);
    _cmsLeaveCriticalSectionPrimitive(&_cmsContextPoolHeadMutex);
#endif

    if (t == NULL)
        return FALSE;
    else {
        *ptr_time = *t;
        return TRUE;
    }
}
EOF
)
GMT_REFORMATTED=$(cat <<'EOF'
cmsBool
_cmsGetTime(struct tm *ptr_time)
{
	struct tm *t;   /* the result */
#  if defined(HAVE_GMTIME_R)  ||  defined(HAVE_GMTIME_S)
	struct tm tm;
#  endif
	time_t now = time( NULL );
#ifdef HAVE_GMTIME_R
	t = gmtime_r(&now, &tm);
#elif defined(HAVE_GMTIME_S)
	t = gmtime_s(&tm, &now) == 0 ? &tm : NULL;
#else
	if (!InitContextMutex())
		return FALSE;
	_cmsEnterCriticalSectionPrimitive(&_cmsContextPoolHeadMutex);
	t = gmtime(&now);   // under the lock
	_cmsLeaveCriticalSectionPrimitive(&_cmsContextPoolHeadMutex);
#endif
	if (t == NULL) return FALSE;
	else
	{
		*ptr_time = *t;
		return TRUE;
	}
}
EOF
)
GMT_COPY_LOCKED=$(cat <<'EOF'
cmsBool _cmsGetTime(struct tm* ptr_time)
{
    struct tm* t;
    struct tm tm;
    time_t now = time(NULL);

#ifdef HAVE_GMTIME_R
    t = gmtime_r(&now, &tm);
#elif defined(HAVE_GMTIME_S)
    t = gmtime_s(&tm, &now) == 0 ? &tm : NULL;
#else
    if (!InitContextMutex()) return FALSE;

    _cmsEnterCriticalSectionPrimitive(&_cmsContextPoolHeadMutex);
    t = gmtime(&now);
    if (t != NULL) { tm = *t; t = &tm; }
    _cmsLeaveCriticalSectionPrimitive(&_cmsContextPoolHeadMutex);
#endif

    if (t == NULL)
        return FALSE;
    *ptr_time = *t;
    return TRUE;
}
EOF
)
GMT_REENTRANT=$(cat <<'EOF'
cmsBool _cmsGetTime(struct tm* ptr_time)
{
    struct tm* t;
    struct tm tm;
    time_t now = time(NULL);

    t = gmtime_r(&now, &tm);
    if (t == NULL)
        return FALSE;
    *ptr_time = *t;
    return TRUE;
}
EOF
)
# (No & in these replacements: bash 5.2 reads an unquoted & there as the matched text.)
GMT_EXTRA_IF=${GMT_RACY/    _cmsEnterCriticalSectionPrimitive(/#if !defined(CMS_NO_PTHREADS)
    _cmsEnterCriticalSectionPrimitive(}
GMT_EXTRA_IF=${GMT_EXTRA_IF/#endif

    if (t == NULL)/#endif
#endif

    if (t == NULL)}
GMT_EXTRA_STATEMENT=${GMT_RACY/        \*ptr_time = \*t;/        *ptr_time = *t;
        ptr_time->tm_isdst = 0;}
GMT_TWICE=$(printf '#ifdef CMS_NO_TIME\ncmsBool _cmsGetTime(struct tm* ptr_time)\n{\n    return FALSE;\n}\n#else\n%s\n#endif\n' "$GMT_RACY")

# new: a fresh case. Workspace $ws: both rules and .cargo/config.toml. mupdf-sys $sys: the racy shapes of both
# functions and the lcms2 build's inputs, none naming HAVE_GMTIME_R or HAVE_GMTIME_S, except a curl platform header,
# which the tripwire must not search. One mupdf-sys package in the metadata.
new() {
  rm -rf "$work/case"
  ws=$work/case/ws sys=$work/case/sys lcms=$work/case/sys/mupdf/thirdparty/lcms2
  mkdir -p "$ws/ci" "$ws/.cargo" "$lcms/src" "$lcms/include" "$sys/mupdf/thirdparty/curl/lib"
  rules exact exact
  printf '[env]\nAWS_LC_SYS_USE_SYSTEM = "0"\n' > "$ws/.cargo/config.toml"
  printf 'fn main() {\n    make::build();\n}\n' > "$sys/build.rs"
  printf 'self.make_var("XCFLAGS", compiler.cflags_env());\n' > "$sys/make.rs"
  for f in Makefile Makerules Makethird; do printf 'include Make%s.inc\n' "$f" > "$sys/mupdf/$f"; done
  printf 'LCMS2_CFLAGS += -Ithirdparty/lcms2/include\nLCMS2_CFLAGS += -DLCMS2MT_PREFIX=lcms2mt_\n' > "$sys/mupdf/Makelists"
  printf '#define _cmsGetTime LCMS2MT_PREF(_cmsGetTime)\n' > "$lcms/include/lcms2mt.h"
  printf 'cmsBool _cmsGetTime(struct tm* ptr_time);\n' > "$lcms/src/lcms2_internal.h"
  printf '#define HAVE_GMTIME_R 1\n' > "$sys/mupdf/thirdparty/curl/lib/config-tpf.h"
  d50 "$D50_RACY"
  gmt "$GMT_RACY"
  meta one
}
# rules <cmsD50_xyY rule> <_cmsGetTime rule>, each exact, edited, commented or none; or rules repo: the committed file
rules() {
  if [[ $1 == repo ]]; then
    cp "$root/ci/tsan-suppressions.txt" "$ws/ci/tsan-suppressions.txt"
    return
  fi
  { echo '# synthetic'; echo 'race:fz_clone_context'; rule "$1" lcms2mt_cmsD50_xyY; rule "$2" lcms2mt__cmsGetTime; } > "$ws/ci/tsan-suppressions.txt"
}
rule() {
  case $1 in
    exact) echo "race:$2" ;;
    edited) printf '  \trace:*%s*  \n' "$2" ;;
    commented) echo "# race:$2" ;;
    none) ;;
  esac
}
d50() { printf '%s\n%s\n%s\n' "$WTPNT_HEAD" "$1" "${2-$WTPNT_TAIL}" > "$lcms/src/cmswtpnt.c"; } # <function> [<tail>]
gmt() { printf '%s\n%s\n%s' "$PLUGIN_HEAD" "$1" "${2-}" > "$lcms/src/cmsplugin.c"; }       # <function> [<tail>]
add() { printf '%s\n' "$2" >> "$1"; } # <file> <line>
meta() {
  case $1 in
    one) printf '{"packages":[{"name":"mupdf","manifest_path":"/x/mupdf/Cargo.toml"},{"name":"mupdf-sys","manifest_path":"%s/Cargo.toml"}]}' "$sys" ;;
    none) printf '{"packages":[{"name":"mupdf","manifest_path":"/x/mupdf/Cargo.toml"}]}' ;;
    two) printf '{"packages":[{"name":"mupdf-sys","manifest_path":"%s/Cargo.toml"},{"name":"mupdf-sys","manifest_path":"/x/mupdf-sys/Cargo.toml"}]}' "$sys" ;;
  esac > "$work/case/meta.json"
}
# expect <name> <exit> <ERE the output must match> <function> [NAME=VALUE...]: runs the tripwire from $ws
expect() {
  local name=$1 want=$2 pattern=$3 fn=$4 got out
  shift 4
  out=$(cd "$ws" && env PATH="$path" FAKE_META="$work/case/meta.json" NIGHTLY=nightly-test "$@" "$tripwire" "$fn" 2>&1) && got=0 || got=$?
  if [[ $got == "$want" ]] && grep -qE -- "$pattern" <<<"$out"; then
    echo "ok   [$awk_name] $name"
  else
    echo "FAIL [$awk_name] $name (exit $got, want $want): ${out//$work\/case/<case>}"
    fail=1
  fi
}

needed='is still needed$'
delete_tail=': delete race:lcms2mt_.* and its block from ci/tsan-suppressions.txt and rerun the tsan job$'
delete="::error::.*$delete_tail"
gone=', and race:lcms2mt_.* is gone$'
unknown='::error::.* cannot read .* as the racy code of the rule.s block: .*Re-read it against the block in ci/tsan-suppressions.txt'

cases() {
  # cmsD50_xyY: the racy code, exact
  new; expect "D50: racy code, rule" 0 "D50 tripwire: .*$needed" cmsD50_xyY
  new; rules none exact; expect "D50: racy code, no rule" 0 "$needed" cmsD50_xyY
  new; d50 "$D50_UNUSED"; expect "D50: racy code with cmsUNUSED_PARAMETER" 0 "$needed" cmsD50_xyY
  new; d50 "$D50_SPLIT"; expect "D50: racy code, call over three lines with comments" 0 "$needed" cmsD50_xyY
  new; d50 "$D50_MARKERS$D50_RACY"; expect "D50: comment markers in a line comment and in literals" 0 "$needed" cmsD50_xyY
  new; d50 "$D50_RACY"; sed -i 's/$/\r/' "$lcms/src/cmswtpnt.c"; expect "D50: racy code, CRLF lines" 0 "$needed" cmsD50_xyY
  # cmsD50_xyY: fixed
  new; d50 "$D50_FIXED"; expect "D50: fixed, rule" 1 "$delete" cmsD50_xyY
  new; d50 "$D50_FIXED"; rules edited exact; expect "D50: fixed, edited rule" 1 "$delete" cmsD50_xyY
  new; d50 "$D50_FIXED"; rules commented exact; expect "D50: fixed, commented-out rule" 0 "$gone" cmsD50_xyY
  new; d50 "$D50_FIXED"; rules none exact; expect "D50: fixed, no rule" 0 "$gone" cmsD50_xyY
  new; d50 "$D50_FIXED"; rules repo; expect "D50: fixed, the committed suppression file" 1 "$delete" cmsD50_xyY
  new; d50 "$D50_FIXED_COMMENTS"; expect "D50: fixed, old code left in comments" 1 "$delete" cmsD50_xyY
  new; d50 "$D50_ASSIGNED"; expect "D50: static set by assignment (reads fixed; TSan then reports it)" 1 "$delete" cmsD50_xyY
  # cmsD50_xyY: changed or unreadable
  new; d50 "$D50_EXTRA"; expect "D50: an extra statement" 1 "$unknown" cmsD50_xyY
  new; d50 "$D50_FILESCOPE"; expect "D50: static moved to file scope" 1 "$unknown" cmsD50_xyY
  new; d50 "$D50_INDENTED"; expect "D50: closing brace indented" 1 "$unknown" cmsD50_xyY
  new; d50 "$D50_TWICE"; expect "D50: two definitions" 1 "$unknown" cmsD50_xyY
  new; d50 "${D50_RACY//cmsD50_xyY(/cmsD50_xyY_v2(}"; expect "D50: function renamed" 1 "$unknown" cmsD50_xyY
  new; d50 'const cmsCIExyY* CMSEXPORT cmsD50_xyY(cmsContext ContextID);'; expect "D50: prototype only" 1 "$unknown" cmsD50_xyY
  new; d50 "${D50_RACY%\}}" ''; expect "D50: no closing brace" 1 "$unknown" cmsD50_xyY
  new; d50 "$D50_RACY" '/* never closed'; expect "D50: comment never ends" 1 "$unknown" cmsD50_xyY
  new; d50 "$D50_RACY" 'static const char *Message = "never closed;'; expect "D50: string literal never ends" 1 "$unknown" cmsD50_xyY
  # _cmsGetTime: the racy code, exact, nothing defining HAVE_GMTIME_R or HAVE_GMTIME_S
  new; expect "gmtime: racy code, rule" 0 "gmtime tripwire: .*$needed" _cmsGetTime
  new; rules exact none; expect "gmtime: racy code, no rule" 0 "$needed" _cmsGetTime
  new; gmt "$GMT_REFORMATTED"; expect "gmtime: racy code reformatted, with comments" 0 "$needed" _cmsGetTime
  new; rm "$ws/.cargo/config.toml"; expect "gmtime: racy code, no .cargo/config.toml" 0 "$needed" _cmsGetTime
  # _cmsGetTime: fixed in the code
  new; gmt "$GMT_COPY_LOCKED"; expect "gmtime: copy moved inside the lock" 1 "$delete" _cmsGetTime
  new; gmt "$GMT_REENTRANT"; expect "gmtime: gmtime_r with no condition, rule" 1 "$delete" _cmsGetTime
  new; gmt "$GMT_REENTRANT"; rules exact edited; expect "gmtime: gmtime_r, edited rule" 1 "$delete" _cmsGetTime
  new; gmt "$GMT_REENTRANT"; rules exact commented; expect "gmtime: gmtime_r, commented-out rule" 0 "$gone" _cmsGetTime
  new; gmt "$GMT_REENTRANT"; rules exact none; expect "gmtime: gmtime_r, no rule" 0 "$gone" _cmsGetTime
  new; gmt "$GMT_REENTRANT"; rules repo; expect "gmtime: gmtime_r, the committed suppression file" 1 "$delete" _cmsGetTime
  # _cmsGetTime: the racy code, but the build names HAVE_GMTIME_R or HAVE_GMTIME_S
  new; add "$sys/mupdf/Makelists" 'LCMS2_CFLAGS += -DHAVE_GMTIME_R'; expect "gmtime: HAVE_GMTIME_R in Makelists" 1 "::error::.*Makelists.*$delete_tail" _cmsGetTime
  new; add "$sys/make.rs" 'self.build.define("HAVE_GMTIME_R", None);'; expect "gmtime: HAVE_GMTIME_R in make.rs" 1 "::error::.*make.rs.*$delete_tail" _cmsGetTime
  new; add "$sys/build.rs" '// cc::Build::new().define("HAVE_GMTIME_R", None)'; expect "gmtime: HAVE_GMTIME_R in build.rs" 1 "::error::.*build.rs.*$delete_tail" _cmsGetTime
  new; add "$sys/mupdf/Makefile" 'XCFLAGS += -DHAVE_GMTIME_R'; expect "gmtime: HAVE_GMTIME_R in Makefile" 1 "::error::.*Makefile.*$delete_tail" _cmsGetTime
  new; add "$sys/mupdf/Makerules" 'CFLAGS += -DHAVE_GMTIME_S'; expect "gmtime: HAVE_GMTIME_S in Makerules" 1 "::error::.*Makerules.*$delete_tail" _cmsGetTime
  new; add "$sys/mupdf/Makethird" 'THIRD_CFLAGS += -DHAVE_GMTIME_R'; expect "gmtime: HAVE_GMTIME_R in Makethird" 1 "::error::.*Makethird.*$delete_tail" _cmsGetTime
  new; add "$lcms/include/lcms2mt.h" '#define HAVE_GMTIME_R 1'; expect "gmtime: HAVE_GMTIME_R in an lcms2 include header" 1 "::error::.*lcms2mt.h.*$delete_tail" _cmsGetTime
  new; add "$lcms/src/lcms2_internal.h" '#define HAVE_GMTIME_S 1'; expect "gmtime: HAVE_GMTIME_S in an lcms2 src header" 1 "::error::.*lcms2_internal.h.*$delete_tail" _cmsGetTime
  new; add "$ws/.cargo/config.toml" 'CFLAGS_x86_64_unknown_linux_gnu = "-DHAVE_GMTIME_R"'; expect "gmtime: HAVE_GMTIME_R in .cargo/config.toml" 1 "::error::.*config.toml.*$delete_tail" _cmsGetTime
  new; expect "gmtime: HAVE_GMTIME_R in the job's CFLAGS_<target>" 1 "::error::.*CFLAGS_x86_64_unknown_linux_gnu.*$delete_tail" _cmsGetTime 'CFLAGS_x86_64_unknown_linux_gnu=-fsanitize=thread -DHAVE_GMTIME_R'
  new; expect "gmtime: HAVE_GMTIME_R in CFLAGS_<target triple>" 1 "::error::.*CFLAGS_x86_64-unknown-linux-gnu.*$delete_tail" _cmsGetTime 'CFLAGS_x86_64-unknown-linux-gnu=-DHAVE_GMTIME_R'
  new; add "$sys/mupdf/Makelists" 'LCMS2_CFLAGS += -DHAVE_GMTIME_R'; rules exact none; expect "gmtime: HAVE_GMTIME_R in Makelists, no rule" 0 "$gone" _cmsGetTime
  # _cmsGetTime: changed or unreadable
  new; gmt "$GMT_EXTRA_IF"; expect "gmtime: an extra #if" 1 "$unknown" _cmsGetTime
  new; gmt "$GMT_EXTRA_STATEMENT"; expect "gmtime: an extra statement" 1 "$unknown" _cmsGetTime
  new; gmt "$GMT_TWICE"; expect "gmtime: two definitions" 1 "$unknown" _cmsGetTime
  new; gmt "${GMT_RACY//_cmsGetTime(/_cmsGetTimeUTC(}"; expect "gmtime: function renamed" 1 "$unknown" _cmsGetTime
  new; gmt "${GMT_RACY%\}}"; expect "gmtime: no closing brace" 1 "$unknown" _cmsGetTime
  new; gmt "$GMT_RACY" '/* never closed'; expect "gmtime: comment never ends" 1 "$unknown" _cmsGetTime
  new; rm "$sys/mupdf/Makelists"; expect "gmtime: no Makelists" 1 "$unknown" _cmsGetTime
  new; rm "$lcms/include/lcms2mt.h"; expect "gmtime: no lcms2 include header" 1 "$unknown" _cmsGetTime
  # Both: the package and the file
  for fn in cmsD50_xyY _cmsGetTime; do
    new; rm "$lcms/src/cmswtpnt.c" "$lcms/src/cmsplugin.c"; expect "$fn: no file" 1 '::error::.*: no <case>|::error::.*: no /' "$fn"
    new; meta none; expect "$fn: no mupdf-sys" 1 '::error::.*no single mupdf-sys package in cargo metadata$' "$fn"
    new; meta two; expect "$fn: two mupdf-sys" 1 '::error::.*no single mupdf-sys package in cargo metadata$' "$fn"
    new; rm "$ws/ci/tsan-suppressions.txt"; expect "$fn: no suppression file" 1 '::error::.*no ci/tsan-suppressions.txt' "$fn"
  done
  if ((EUID != 0)); then # root reads a mode-000 file
    new; d50 "$D50_FIXED"; chmod 000 "$ws/ci/tsan-suppressions.txt"
    expect "D50: fixed, suppression file unreadable" 1 '::error::.*but grep cannot read ci/tsan-suppressions.txt$' cmsD50_xyY
    chmod 644 "$ws/ci/tsan-suppressions.txt"
  fi
  # Usage
  new; expect "usage: an unknown function" 2 '^usage: ' cmsD50_XYZ
  new; expect "usage: no NIGHTLY" 2 '^usage: ' cmsD50_xyY NIGHTLY=
}

awks=(awk)
if command -v mawk >/dev/null; then awks+=(mawk); fi
if command -v gawk >/dev/null; then awks+=("gawk --posix"); fi
for awk_name in "${awks[@]}"; do
  path=$work/bin:$PATH
  if [[ $awk_name != awk ]]; then
    mkdir -p "$work/shim-${awk_name%% *}"
    printf '#!/bin/sh\nexec %s "$@"\n' "$awk_name" > "$work/shim-${awk_name%% *}/awk"
    chmod +x "$work/shim-${awk_name%% *}/awk"
    path=$work/shim-${awk_name%% *}:$path
  fi
  version=$(PATH=$path awk -W version 2>&1 </dev/null) || true
  echo "== awk: $awk_name (${version%%$'\n'*})"
  cases
done
if ((fail)); then
  echo "tsan-lcms2-tripwire.test: FAILED"
  exit 1
fi
echo "tsan-lcms2-tripwire.test: all cases passed"
