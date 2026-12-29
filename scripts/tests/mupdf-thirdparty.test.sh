#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Tests ci/mupdf-thirdparty.sh (G53) on synthetic inputs, never the network: fake cargo profile directories whose
# mupdf-sys OUT_DIR holds compiler dependency files of the shape MuPDF 1.27.2's make writes (`<abs>/x.o: \` then the
# prerequisites, relative to OUT_DIR/build, then one `<prerequisite>:` line each), and fake MuPDF .gitmodules files
# with the 17 thirdparty/ submodules of 1.27.2. Every case reads the committed ci/mupdf-thirdparty.txt unless it names
# another list. Needs bash, git, grep, find and sort. Run: scripts/tests/mupdf-thirdparty.test.sh
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
script=$root/ci/mupdf-thirdparty.sh
work=$(mktemp -d)
trap 'chmod -R u+rwX "$work" 2>/dev/null || true; rm -rf "$work"' EXIT # the unreadable cases chmod 000
fail=0

# dep <build dir> <object path without .o, relative to it> [<prerequisite>...]: an object and its dependency file
dep() {
  local build=$1 obj=$2 p
  shift 2
  mkdir -p "$(dirname "$build/$obj")"
  : > "$build/$obj.o"
  {
    printf '%s.o: \\\n' "$build/$obj"
    for p in "$@"; do printf ' %s \\\n' "$p"; done
    printf '\n'
    for p in "$@"; do printf '%s:\n' "$p"; done
  } > "$build/$obj.d"
}
# outdir <profile dir> <hash> [old]: makes and prints the OUT_DIR/build of one run of mupdf-sys's build script, in
# cargo 1.100's layout (build/mupdf-sys/<hash>/{out,run/root-output}, beside the build script's and the library's own
# units, whose out/ holds no MuPDF) or the older one (build/mupdf-sys-<hash>/{out,root-output}, beside the build
# script's unit, which has no out/)
outdir() {
  local u
  if [[ ${3:-} == old ]]; then
    u=$1/build/mupdf-sys-$2
    mkdir -p "$u/out/build" "$1/build/mupdf-sys-00efffdee6f792a9"
    printf '%s\n' "$u/out" > "$u/root-output"
    : > "$1/build/mupdf-sys-00efffdee6f792a9/build-script-build"
  else
    units
    u=$1/build/mupdf-sys/$2
    mkdir -p "$u/out/build" "$u/run"
    printf '%s\n' "$u/out" > "$u/run/root-output"
  fi
  printf '%s\n' "$u/out/build"
}
# units: the build script's and the library's own units in cargo 1.100's layout, each with an out/ and no MuPDF
units() {
  mkdir -p "$prof/build/mupdf-sys/00efffdee6f792a9/out" "$prof/build/mupdf-sys/979043b3027cdba0/out"
  : > "$prof/build/mupdf-sys/00efffdee6f792a9/out/build_script_build"
  : > "$prof/build/mupdf-sys/979043b3027cdba0/out/libmupdf_sys-979043b3027cdba0.rlib"
}
# seven <build dir> [<MuPDF version>]: the seven compiled libraries as 1.27.2 compiles them, plus what a real
# OUT_DIR/build also holds: MuPDF's version header, the copied sources of libraries that are never compiled, curl's
# documentation *.d files (no .o beside them), a font object with no dependency file, and a build-script object
# beside the build directory
seven() {
  local b=$1
  mkdir -p "$b/include/mupdf/fitz"
  printf '#define FZ_VERSION "%s"\n#define FZ_VERSION_MAJOR 1\n' "${2:-1.27.2}" > "$b/include/mupdf/fitz/version.h"
  dep "$b" source/fitz/regexp source/fitz/regexp.c include/mupdf/fitz/config.h \
    source/fitz/../../thirdparty/mujs/regexp.c source/fitz/../../thirdparty/mujs/regexp.h \
    source/fitz/../../thirdparty/mujs/utf.c source/fitz/../../thirdparty/mujs/utf.h
  dep "$b" source/fitz/font source/fitz/font.c include/mupdf/fitz.h thirdparty/freetype/include/ft2build.h
  dep "$b" thirdparty/freetype/src/base/ftbase thirdparty/freetype/src/base/ftbase.c
  dep "$b" thirdparty/jbig2dec/jbig2 thirdparty/jbig2dec/jbig2.c thirdparty/jbig2dec/jbig2.h
  dep "$b" thirdparty/lcms2/src/cmsxform thirdparty/lcms2/src/cmsxform.c thirdparty/lcms2/include/lcms2mt.h
  dep "$b" thirdparty/libjpeg/jdapimin thirdparty/libjpeg/jdapimin.c scripts/jpeg/jconfig.h
  dep "$b" thirdparty/openjpeg/src/lib/openjp2/j2k thirdparty/openjpeg/src/lib/openjp2/j2k.c
  dep "$b" thirdparty/zlib/adler32 thirdparty/zlib/adler32.c thirdparty/zlib/zlib.h
  mkdir -p "$b/thirdparty/harfbuzz/src" "$b/thirdparty/curl/docs/cmdline-opts" "$b/resources/fonts/urw"
  printf 'int hb_blob(void);\n' > "$b/thirdparty/harfbuzz/src/hb-blob.cc"
  printf 'Long: append\nHelp: Append to target file thirdparty/curl/x when uploading\n' > "$b/thirdparty/curl/docs/cmdline-opts/append.d"
  : > "$b/resources/fonts/urw/NimbusSans-Regular.o"
  : > "$b/../2fd4e75b9c5d0c7b-wrapper.o"
}
# expect <name> <exit> <ERE the combined output must match> [<ERE it must not match>] -- <arguments...>
expect() {
  local name=$1 want=$2 pattern=$3 refuse='' got out
  shift 3
  if [[ $1 != -- ]]; then refuse=$1; shift; fi
  shift
  out=$("$script" "$@" 2>&1) && got=0 || got=$?
  if [[ $got == "$want" ]] && grep -qE -- "$pattern" <<<"$out" && { [[ -z $refuse ]] || ! grep -qE -- "$refuse" <<<"$out"; }; then
    echo "ok   $name"
  else
    echo "FAIL $name (exit $got, want $want): ${out//$work/<work>}"
    fail=1
  fi
}
# expect_split <name> <exit> <exact stdout> <ERE stderr must match, or '' for an empty stderr> -- <arguments...>
expect_split() {
  local name=$1 want=$2 stdout=$3 pattern=$4 got
  shift 5
  "$script" "$@" > "$work/stdout" 2> "$work/stderr" && got=0 || got=$?
  local out err
  out=$(cat "$work/stdout") err=$(cat "$work/stderr")
  if [[ $got == "$want" && $out == "$stdout" ]] && { [[ -z $pattern && -z $err ]] || { [[ -n $pattern ]] && grep -qE -- "$pattern" <<<"$err"; }; }; then
    echo "ok   $name"
  else
    echo "FAIL $name (exit $got, want $want): stdout '${out//$work/<work>}', stderr '${err//$work/<work>}'"
    fail=1
  fi
}

seven_names='freetype jbig2dec lcms2 libjpeg mujs openjpeg zlib'
match="dependency files name $seven_names, exactly the compiled libraries of "
new() {
  chmod -R u+rwX "$work/case" 2>/dev/null || true
  rm -rf "$work/case"
  mkdir -p "$work/case"
  prof=$work/case/debug
}

echo "== tripwire"
new; b=$(outdir "$prof" 8effef98059208df); seven "$b"
expect "the seven compiled libraries pass, curl's documentation and the stray sources ignored" 0 "$match" 'curl|harfbuzz' -- tripwire "$prof"
new; b=$(outdir "$prof" 8effef98059208df old); seven "$b"
expect "cargo's older OUT_DIR layout (build/mupdf-sys-<hash>/out)" 0 "$match" -- tripwire "$prof"
new; b=$(outdir "$prof" c5f36afc3d699cca); seven "$b"; b2=$(outdir "$prof" ec1bc2896c1beb25); seven "$b2"
expect "two OUT_DIRs, both exact: the first is checked and named, with its MuPDF version" 0 "c5f36afc3d699cca/out [(]MuPDF 1[.]27[.]2[)]: [0-9]+ $match" -- tripwire "$prof"
expect "two OUT_DIRs, both exact: the second is checked and named, with its MuPDF version" 0 "ec1bc2896c1beb25/out [(]MuPDF 1[.]27[.]2[)]: [0-9]+ $match" -- tripwire "$prof"
new; b=$(outdir "$prof" 8effef98059208df); seven "$b"; rm "$b/include/mupdf/fitz/version.h"
expect "an OUT_DIR without MuPDF's version header still passes, its version unknown" 0 "8effef98059208df/out [(]MuPDF version unknown[)]: [0-9]+ $match" -- tripwire "$prof"
# An extra library
new; b=$(outdir "$prof" 8effef98059208df); seven "$b"; dep "$b" thirdparty/harfbuzz/src/hb-blob thirdparty/harfbuzz/src/hb-blob.cc
expect "extra: a compiled library the list marks not-compiled" 1 '::error::.*compiled, but .* marks not-compiled: harfbuzz' -- tripwire "$prof"
new; b=$(outdir "$prof" 8effef98059208df); seven "$b"; dep "$b" source/html/html-layout source/html/html-layout.c source/html/../../thirdparty/harfbuzz/src/hb.h
expect "extra: a library only a header include reaches" 1 '::error::.*marks not-compiled: harfbuzz' -- tripwire "$prof"
new; b=$(outdir "$prof" 8effef98059208df); seven "$b"; dep "$b" thirdparty/cmark-gfm/src/blocks thirdparty/cmark-gfm/src/blocks.c
expect "extra: a compiled library the list does not have (1.28's cmark-gfm)" 1 '::error::.*compiled, but not in .*mupdf-thirdparty.txt: cmark-gfm' -- tripwire "$prof"
new; b=$(outdir "$prof" 8effef98059208df); seven "$b"; dep "$b" source/fitz/hb source/fitz/hb.c "$b/thirdparty/harfbuzz/src/hb.h"
expect "extra: an absolute prerequisite inside OUT_DIR/build counts" 1 '::error::.*marks not-compiled: harfbuzz' -- tripwire "$prof"
mkdir -p "$work/case/real"; mv "$prof" "$work/case/real/debug"; ln -s real "$work/case/link"
b=$(cd "$work/case/real/debug/build/mupdf-sys/8effef98059208df/out/build" && pwd -P)
dep "$b" source/fitz/hb2 source/fitz/hb2.c "$b/thirdparty/harfbuzz/src/hb.h"
expect "extra: an absolute prerequisite spelled by the physical path, run through a symlink" 1 '::error::.*marks not-compiled: harfbuzz' -- tripwire "$work/case/link/debug"
# Paths that do not count
new; b=$(outdir "$prof" 8effef98059208df); seven "$b"; dep "$b" source/fitz/sys source/fitz/sys.c /usr/include/thirdparty/harfbuzz/hb.h
expect "an absolute prerequisite outside OUT_DIR/build is not a MuPDF library" 0 "$match" -- tripwire "$prof"
new; b=$(outdir "$prof" 8effef98059208df); seven "$b"; dep "$b" source/fitz/root source/fitz/root.c /thirdparty/harfbuzz/hb.h
expect "an absolute /thirdparty/ prerequisite at the file-system root is not a MuPDF library" 0 "$match" -- tripwire "$prof"
new; b=$(outdir "$prof" 8effef98059208df); seven "$b"; dep "$b" source/fitz/up source/fitz/up.c ../../../thirdparty/harfbuzz/hb.h thirdparty/README
expect "a prerequisite that climbs out of OUT_DIR/build, and a file directly in thirdparty/, do not count" 0 "$match" -- tripwire "$prof"
# A missing library
new; b=$(outdir "$prof" 8effef98059208df); seven "$b"; dep "$b" source/fitz/regexp source/fitz/regexp.c include/mupdf/fitz/config.h
expect "missing: mujs no longer included by source/fitz/regexp.c" 1 '::error::.*marked compiled in .*mupdf-thirdparty.txt, but not compiled: mujs' -- tripwire "$prof"
new; b=$(outdir "$prof" 8effef98059208df); seven "$b"; rm "$b"/thirdparty/zlib/adler32.*
dep "$b" source/fitz/regexp source/fitz/regexp.c
expect "missing: two libraries, both named" 1 'not compiled: mujs zlib' -- tripwire "$prof"
new; b=$(outdir "$prof" 8effef98059208df); seven "$b"; b2=$(outdir "$prof" ec1bc2896c1beb25); seven "$b2"; rm "$b2"/thirdparty/lcms2/src/cmsxform.*
stale='rust-cache kept: delete that job.s cache'
expect "two OUT_DIRs, one missing a library: that OUT_DIR is named, and no stale-cache advice (one version)" 1 '::error::.*ec1bc2896c1beb25/out [(]MuPDF 1[.]27[.]2[)]: marked compiled .*: lcms2' "$stale" -- tripwire "$prof"
new; b=$(outdir "$prof" 8effef98059208df); seven "$b"; b2=$(outdir "$prof" 0123456789abcdef); seven "$b2" 1.26.0; rm "$b2"/thirdparty/jbig2dec/jbig2.*
expect "a stale OUT_DIR of an older MuPDF fails, showing its version" 1 '::error::.*0123456789abcdef/out [(]MuPDF 1[.]26[.]0[)]: marked compiled .*: jbig2dec' -- tripwire "$prof"
expect "  and says it is likely a stale build that rust-cache kept, and to delete that cache" 1 "::error::.*0123456789abcdef/out .*it is MuPDF 1[.]26[.]0 while another OUT_DIR here is 1[.]27[.]2, so it is likely a stale build of an older pin that $stale" -- tripwire "$prof"
new; b=$(outdir "$prof" 8effef98059208df); seven "$b" 1.27.2; b2=$(outdir "$prof" 0123456789abcdef); seven "$b2" 1.27.10; rm "$b2"/thirdparty/jbig2dec/jbig2.*
expect "the newest MuPDF's OUT_DIR failing gets no stale-cache advice (1.27.10 is newer than 1.27.2)" 1 '::error::.*0123456789abcdef/out [(]MuPDF 1[.]27[.]10[)]: marked compiled .*: jbig2dec' "$stale" -- tripwire "$prof"
# Nothing to read: never a pass
new; b=$(outdir "$prof" 8effef98059208df)
mkdir -p "$b/source/fitz"; printf 'int x;\n' > "$b/source/fitz/regexp.c"
expect "no .d files at all" 1 '::error::.*holds no compiler dependency files' -- tripwire "$prof"
new; b=$(outdir "$prof" 8effef98059208df); mkdir -p "$b/thirdparty/curl/docs/cmdline-opts"
printf 'Long: append\n' > "$b/thirdparty/curl/docs/cmdline-opts/append.d"
expect "only .d files with no object beside them (curl's documentation)" 1 '::error::.*holds no compiler dependency files' -- tripwire "$prof"
new; b=$(outdir "$prof" 8effef98059208df); dep "$b" source/fitz/a source/fitz/a.c include/mupdf/fitz.h
expect "dependency files that name no thirdparty/ library: an empty set" 1 '::error::.*name no thirdparty/ library: an empty set is never a pass' -- tripwire "$prof"
if ((EUID != 0)); then # root reads a mode-000 file or directory
  # The only dependency file naming harfbuzz is unreadable: without the error it would pass on the seven
  new; b=$(outdir "$prof" 8effef98059208df); seven "$b"; dep "$b" source/html/html-layout source/html/html-layout.c source/html/../../thirdparty/harfbuzz/src/hb.h
  chmod 000 "$b/source/html/html-layout.d"
  expect "an unreadable dependency file fails" 1 '::error::.*grep cannot read the dependency files in ' "$match" -- tripwire "$prof"
  new; b=$(outdir "$prof" 8effef98059208df); seven "$b"; dep "$b" source/html/html-layout source/html/html-layout.c source/html/../../thirdparty/harfbuzz/src/hb.h
  chmod 000 "$b/source/html"
  expect "an unreadable directory in OUT_DIR/build fails" 1 '::error::.*find cannot read ' "$match" -- tripwire "$prof"
fi
new; mkdir -p "$prof/build/pl-render-0123456789abcdef/out"
expect "a profile directory with no mupdf-sys OUT_DIR" 1 '::error::.*no mupdf-sys OUT_DIR under ' -- tripwire "$prof"
new; units
expect "only the build script's and the library's units, whose out/ is no OUT_DIR" 1 '::error::.*no mupdf-sys OUT_DIR under ' -- tripwire "$prof"
new; b=$(outdir "$prof" 8effef98059208df); rmdir "$b"; printf '// bindings\n' > "${b%/build}/bindings.rs"
expect "an OUT_DIR with no build/ directory" 1 '::error::.*8effef98059208df/out has no build/ directory' -- tripwire "$prof"
new
expect "a profile directory that does not exist" 1 '::error::.*no directory .*debug' -- tripwire "$prof"
new; b=$(outdir "$prof" 8effef98059208df); seven "$b"; mkdir -p "$work/case/release/build"
expect "one good profile directory and one without an OUT_DIR" 1 '::error::.*no mupdf-sys OUT_DIR under .*/case/release' -- tripwire "$prof" "$work/case/release"

echo "== gitmodules"
# gm [<path>...]: a .gitmodules with MuPDF 1.27.2's 17 submodules (the libjpeg submodule is named thirdparty/jpeg),
# then a submodule for each extra path
all_gm() { gm_paths=(jbig2dec mujs freetype gumbo-parser harfbuzz libjpeg lcms2 openjpeg zlib curl freeglut tesseract leptonica extract zxing-cpp zint brotli); }
without() { # <library>: drop it from gm_paths
  local p kept=()
  for p in "${gm_paths[@]}"; do [[ $p == "$1" ]] || kept+=("$p"); done
  gm_paths=("${kept[@]}")
}
all_gm
gm() {
  local p name
  for p in "${gm_paths[@]}"; do
    name=thirdparty/$p
    [[ $p != libjpeg ]] || name=thirdparty/jpeg
    printf '[submodule "%s"]\n\tpath = thirdparty/%s\n\turl = ../%s.git\n\tbranch = artifex\n\tshallow = true\n' "$name" "$p" "$p"
  done
  for p in "$@"; do printf '[submodule "%s"]\n\tpath = %s\n\turl = ../x.git\n' "$p" "$p"; done
}
compiled_paths=$'thirdparty/freetype\nthirdparty/jbig2dec\nthirdparty/lcms2\nthirdparty/libjpeg\nthirdparty/mujs\nthirdparty/openjpeg\nthirdparty/zlib'
new; gm > "$work/case/.gitmodules"
expect_split "1.27.2's .gitmodules: prints the seven compiled paths, nothing on stderr" 0 "$compiled_paths" '' -- gitmodules "$work/case/.gitmodules"
new; gm thirdparty/cmark-gfm > "$work/case/.gitmodules"
expect_split "a new thirdparty/ library (1.28's cmark-gfm) fails, and the seven are still printed" 1 "$compiled_paths" '::error::.*names thirdparty/cmark-gfm, which .*mupdf-thirdparty.txt does not classify' -- gitmodules "$work/case/.gitmodules"
new; without zint; gm > "$work/case/.gitmodules"; all_gm
expect_split "a listed library .gitmodules no longer has fails" 1 "$compiled_paths" '::error::.*lists zint, which .* does not name' -- gitmodules "$work/case/.gitmodules"
new; without mujs; gm > "$work/case/.gitmodules"; all_gm
expect_split "a compiled library .gitmodules no longer has fails, and is not printed" 1 "${compiled_paths/$'thirdparty/mujs\n'/}" '::error::.*lists mujs, which ' -- gitmodules "$work/case/.gitmodules"
new; gm docs/theme > "$work/case/.gitmodules"
expect_split "a submodule outside thirdparty/ fails" 1 "$compiled_paths" "::error::.*submodule path 'docs/theme', outside thirdparty/<name>" -- gitmodules "$work/case/.gitmodules"
new; gm thirdparty/zlib/contrib > "$work/case/.gitmodules"
expect_split "a submodule nested below a thirdparty/ library fails" 1 "$compiled_paths" "::error::.*'thirdparty/zlib/contrib', outside thirdparty/<name>" -- gitmodules "$work/case/.gitmodules"
new; { gm; printf '[submodule "broken\n'; } > "$work/case/.gitmodules"
expect_split "a .gitmodules git cannot parse" 1 '' '::error::.*git cannot parse' -- gitmodules "$work/case/.gitmodules"
new; printf '# no submodules\n' > "$work/case/.gitmodules"
expect_split "a .gitmodules with no submodule" 1 '' '::error::.*names no submodule path' -- gitmodules "$work/case/.gitmodules"
new
expect_split "no .gitmodules" 1 '' '::error::.*cannot read .*\.gitmodules' -- gitmodules "$work/case/.gitmodules"

echo "== the list"
new; gm > "$work/case/.gitmodules"
list() { printf '%s\n' "$@" > "$work/case/list.txt"; }
list '# comment' 'zlib compiled' $'  freetype\tcompiled   # trailing comment' '' '   # indented comment' 'harfbuzz not-compiled'
gm_paths=(zlib freetype harfbuzz); gm > "$work/case/.gitmodules"; all_gm
expect_split "another list with --list, comments, tabs and blank lines" 0 $'thirdparty/freetype\nthirdparty/zlib' '' -- --list "$work/case/list.txt" gitmodules "$work/case/.gitmodules"
printf 'zlib compiled\r\nfreetype compiled\r\nharfbuzz not-compiled\r\n' > "$work/case/list.txt"
expect_split "a list with CRLF line ends" 0 $'thirdparty/freetype\nthirdparty/zlib' '' -- --list "$work/case/list.txt" gitmodules "$work/case/.gitmodules"
gm > "$work/case/.gitmodules"
list 'zlib compiled' 'harfbuzz maybe'
expect "a status that is neither compiled nor not-compiled" 1 "::error::.*list.txt:2: 'maybe' is neither compiled nor not-compiled" -- --list "$work/case/list.txt" gitmodules "$work/case/.gitmodules"
list 'zlib compiled' 'zlib not-compiled'
expect "a library listed twice" 1 '::error::.*list.txt:2: zlib is listed twice' -- --list "$work/case/list.txt" gitmodules "$work/case/.gitmodules"
list 'zlib compiled extra'
expect "a line with three words" 1 "::error::.*list.txt:1: expected '<name> compiled\|not-compiled'" -- --list "$work/case/list.txt" gitmodules "$work/case/.gitmodules"
list 'zlib'
expect "a line with one word" 1 "::error::.*list.txt:1: expected " -- --list "$work/case/list.txt" gitmodules "$work/case/.gitmodules"
list 'thirdparty/zlib compiled'
expect "a name that is not a directory name" 1 "::error::.*list.txt:1: 'thirdparty/zlib' is not a directory name" -- --list "$work/case/list.txt" gitmodules "$work/case/.gitmodules"
list 'zlib not-compiled' 'harfbuzz not-compiled'
expect "a list with no compiled library" 1 '::error::.*names no compiled library' -- --list "$work/case/list.txt" gitmodules "$work/case/.gitmodules"
b=$(outdir "$prof" 8effef98059208df); seven "$b"
expect "the tripwire reads the list given with --list too" 1 '::error::.*names no compiled library' -- --list "$work/case/list.txt" tripwire "$prof"
expect "a list that does not exist" 1 '::error::.*cannot read .*/nolist.txt' -- --list "$work/case/nolist.txt" gitmodules "$work/case/.gitmodules"

echo "== usage"
expect "no arguments" 2 '^usage: ' --
expect "an unknown mode" 2 '^usage: ' -- check "$prof"
expect "tripwire without a directory" 2 '^usage: ' -- tripwire
expect "gitmodules without a file" 2 '^usage: ' -- gitmodules
expect "gitmodules with two files" 2 '^usage: ' -- gitmodules a b
expect "--list without a file" 2 '^usage: ' -- --list

if ((fail)); then
  echo "mupdf-thirdparty.test: FAILED"
  exit 1
fi
echo "mupdf-thirdparty.test: all cases passed"
