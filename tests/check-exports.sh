#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# An executable that links the Rust bridge staticlib must not export the C libraries MuPDF vendors inside it
# (FreeType, zlib, libjpeg, jbig2dec, MuPDF itself). If it does, the dynamic linker binds the system libraries' calls
# (libQt6Gui, libfontconfig, libharfbuzz, libfreetype itself, libpng, libQt6Core...) to MuPDF's copies instead of
# /usr/lib, so two library versions mix in one process. The link option `--exclude-libs,<the bridge archive>` (an
# interface option of pl_bridge, root CMakeLists.txt) keeps MuPDF's copies internal; this check fails if anything
# brings them back.
# Fails (exit 1) when an executable's dynamic symbol table defines
#   - a strong symbol (any nm type other than the weak and unique C++ vague-linkage kinds u, V, W, v, w) that the
#     bridge archive also defines, or
#   - any symbol of a vendored library by name (FT_, FTC_, TT_, zlib's names, jpeg_, jbig2_, opj_, fz_, pdf_).
# Every executable is checked and every finding is printed with the executable's name before the exit.
# Fails closed (exit 2): wrong arguments, a missing file, nm failing, or an archive that does not define
# fz_new_context_imp, FT_Init_FreeType and inflate (then it is not the archive that carries MuPDF, and the first rule
# could catch nothing). C++ weak and unique symbols are allowed because the executable's own objects define Qt template
# statics that the archive defines too; one copy per program is what the toolchain emits for them.
# The archive is read once for all executables (ctest exports_all; it is large and grows with every crate).
# Usage: tests/check-exports.sh <nm> <bridge archive> <executable>...
set -euo pipefail
# sort, comm and grep must agree on byte order whatever the caller's locale.
export LC_ALL=C

if (($# < 3)); then
  echo "usage: tests/check-exports.sh <nm> <bridge archive> <executable>..." >&2
  exit 2
fi
nm_tool=$1 archive=$2
shift 2
for f in "$archive" "$@"; do
  if [[ ! -f $f ]]; then
    echo "check-exports: no such file: $f" >&2
    exit 2
  fi
done

tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT
if ! "$nm_tool" -g --defined-only "$archive" >"$tmp/archive.nm"; then
  echo "check-exports: $nm_tool failed on $archive" >&2
  exit 2
fi
# nm prints "address type name" for each defined symbol (archive member headers and blank lines have other shapes).
awk 'NF == 3 { print $3 }' "$tmp/archive.nm" | sort -u >"$tmp/archive.defined"
for required in fz_new_context_imp FT_Init_FreeType inflate; do
  if ! grep -qxF -- "$required" "$tmp/archive.defined"; then
    echo "check-exports: $archive does not define $required; it is not the archive that carries MuPDF" >&2
    exit 2
  fi
done
vendored='^(FTC?_|TT_|inflate|deflate|crc32|adler32|compress|uncompress|zlibVersion|zlibCompileFlags|zError|get_crc_table|jpeg_|jbig2_|opj_|fz_|pdf_)'

status=0
for exe in "$@"; do
  name=$(basename -- "$exe")
  if ! "$nm_tool" -D --defined-only "$exe" >"$tmp/exe.nm"; then
    echo "check-exports: $nm_tool failed on $exe" >&2
    exit 2
  fi
  awk 'NF == 3 && $2 !~ /^[uVWvw]$/ { print $3 }' "$tmp/exe.nm" | sort -u >"$tmp/exe.strong"
  awk 'NF == 3 { print $3 }' "$tmp/exe.nm" | sort -u >"$tmp/exe.all"
  comm -12 "$tmp/exe.strong" "$tmp/archive.defined" >"$tmp/from-archive"
  grep -E -- "$vendored" "$tmp/exe.all" >"$tmp/vendored" || true
  failed=0
  if [[ -s $tmp/from-archive ]]; then
    echo "check-exports: $name exports $(wc -l <"$tmp/from-archive") strong symbols the bridge archive defines, e.g.:" >&2
    head -n 20 "$tmp/from-archive" | sed 's/^/  /' >&2
    failed=1
  fi
  if [[ -s $tmp/vendored ]]; then
    echo "check-exports: $name exports $(wc -l <"$tmp/vendored") symbols of MuPDF's vendored libraries, e.g.:" >&2
    head -n 20 "$tmp/vendored" | sed 's/^/  /' >&2
    failed=1
  fi
  if ((failed == 0)); then
    echo "check-exports ok: $name exports $(wc -l <"$tmp/exe.all") dynamic symbols, none from MuPDF's libraries"
  else
    status=1
  fi
done
exit "$status"
