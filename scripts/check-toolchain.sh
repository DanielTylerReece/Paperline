#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Reports missing development tools and prints the one command that installs them.
# This script never installs anything itself.
set -euo pipefail

# tool:package (Arch Linux package names). Absolute paths are checked as files.
required=(
  cargo:rustup rustup:rustup cmake:cmake ninja:ninja gcc:gcc clang-format:clang git:git gh:github-cli
  /usr/lib/qt6/bin/qmake:qt6-base /usr/lib/qt6/bin/qmllint:qt6-declarative
  /usr/lib/qt6/bin/qmlformat:qt6-declarative /usr/lib/qt6/bin/qsb:qt6-shadertools
  /usr/lib/qt6/bin/lupdate:qt6-tools /usr/lib/qt6/plugins/imageformats/libqsvg.so:qt6-svg
  valgrind:valgrind heaptrack:heaptrack gitleaks:gitleaks perf:perf cargo-deny:cargo-deny
  cargo-audit:cargo-audit cargo-nextest:cargo-nextest mold:mold sccache:sccache openssl:openssl
)

missing_packages=()
for entry in "${required[@]}"; do
  tool=${entry%%:*}
  package=${entry##*:}
  if [[ "$tool" == /* ]]; then
    [[ -e "$tool" ]] && continue
  else
    command -v "$tool" >/dev/null 2>&1 && continue
  fi
  echo "missing: $tool (package $package)"
  [[ " ${missing_packages[*]-} " == *" $package "* ]] || missing_packages+=("$package")
done

runner_version=$(gungraun-runner --version 2>/dev/null | awk '{print $2}' || true)
if [[ "$runner_version" != "0.20.1" ]]; then
  echo "missing: gungraun-runner 0.20.1 (found '${runner_version:-none}')"
  echo "install: cargo install --locked gungraun-runner --version 0.20.1"
  runner_missing=1
fi

if ((${#missing_packages[@]} > 0)); then
  echo "install: sudo pacman -S --needed ${missing_packages[*]}"
fi
if ((${#missing_packages[@]} > 0)) || [[ -n "${runner_missing:-}" ]]; then
  exit 1
fi
echo "toolchain ok"
