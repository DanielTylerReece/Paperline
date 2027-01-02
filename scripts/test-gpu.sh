#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Runs a command (normally `ctest -L gpu`) on a private Xvfb display with Mesa's software Vulkan
# (lavapipe) and OpenGL (llvmpipe), so Qt Quick pixel tests are deterministic on machines without a
# GPU (spec §15.6). Usage: scripts/test-gpu.sh <command> [args...]. QSG_RHI_BACKEND defaults to vulkan;
# a test may ask for opengl. Needs xvfb-run (xorg-server-xvfb) and the lavapipe ICD (vulkan-swrast).
set -euo pipefail
if (($# == 0)); then
  echo "usage: scripts/test-gpu.sh <command> [args...]" >&2
  exit 2
fi
missing=()
command -v xvfb-run >/dev/null 2>&1 || missing+=(xorg-server-xvfb)
icd=""
for f in /usr/share/vulkan/icd.d/lvp_icd.x86_64.json /usr/share/vulkan/icd.d/lvp_icd.json; do
  if [[ -f "$f" ]]; then
    icd=$f
    break
  fi
done
[[ -n "$icd" ]] || missing+=(vulkan-swrast)
if ((${#missing[@]} > 0)); then
  echo "test-gpu: missing packages; install them with:" >&2
  echo "  sudo pacman -S --needed ${missing[*]}" >&2
  exit 2
fi
export VK_DRIVER_FILES="$icd" VK_ICD_FILENAMES="$icd"
export LIBGL_ALWAYS_SOFTWARE=1 GALLIUM_DRIVER=llvmpipe
export QT_QPA_PLATFORM=xcb QSG_RHI_BACKEND="${QSG_RHI_BACKEND:-vulkan}"
export PAPERLINE_UNDER_XVFB=1
# The product HTTP client honours the system proxy (pl-sync http.rs): a test's probe of a loopback port must not reach
# a proxy configured on the build host, as tests/CMakeLists.txt sets for every other test (E16 fix round 1, review M7).
# reqwest lets "*" match host names only, never an IP address such as 127.0.0.1: every address range is listed too.
export NO_PROXY='*,0.0.0.0/0,::/0' no_proxy='*,0.0.0.0/0,::/0'
exec xvfb-run --auto-servernum --server-args="-screen 0 1920x1080x24 -nolisten tcp" "$@"
