#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Points this clone at the versioned hooks in .githooks/ (run once per clone).
set -euo pipefail
root=$(git rev-parse --show-toplevel)
git -C "$root" config core.hooksPath .githooks
echo "core.hooksPath=$(git -C "$root" config core.hooksPath)"
