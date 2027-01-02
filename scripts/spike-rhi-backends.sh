#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Spike R4 §7 #5: OpenGL versus Vulkan frame times for Paperline's canvas (Task E17). Runs tst_ui_goldens's
# spike_frame_times slot once per backend on the current display and prints both result lines; with --xvfb it runs
# under scripts/test-gpu.sh instead (lavapipe/llvmpipe: informational only). The reference-class run is the
# maintainer's (spec §14).
#   scripts/spike-rhi-backends.sh [--xvfb] [build dir]
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
wrap=()
if [[ "${1:-}" == "--xvfb" ]]; then
  wrap=("$root/scripts/test-gpu.sh")
  shift
fi
build=${1:-$HOME/.cache/paperline/build}
exe="$build/tests/tst_ui_goldens"
[[ -x "$exe" ]] || { echo "spike-rhi-backends: $exe not built" >&2; exit 2; }
log="$build/spike5-$(date -u +%Y%m%dT%H%M%SZ).log"
# -maxwarnings 0: QSG_RENDER_TIMING logs a few lines per frame, past QTest's default limit of 2000 messages.
for backend in opengl vulkan; do
  QSG_RHI_BACKEND=$backend QSG_RENDER_TIMING=1 PAPERLINE_SPIKE_FRAMES=1 PAPERLINE_UNDER_XVFB=1 \
    "${wrap[@]}" "$exe" -maxwarnings 0 spike_frame_times 2>&1 | tee -a "$log" | grep '^frame-times' || { echo "spike-rhi-backends: $backend run failed (see $log)" >&2; exit 1; }
done
echo "spike-rhi-backends: QSG_RENDER_TIMING output in $log"
