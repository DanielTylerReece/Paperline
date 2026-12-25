#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Tests for scripts/check-spdx.sh. Run: scripts/tests/check-spdx.test.sh
set -euo pipefail
script="$(cd "$(dirname "$0")/.." && pwd)/check-spdx.sh"
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
cd "$dir"
failures=0

expect() { # <expected exit> <description> <files...>
  local want=$1 what=$2; shift 2
  local got=0
  "$script" "$@" >/dev/null 2>&1 || got=$?
  if [[ "$got" == "$want" ]]; then echo "ok   $what"; else echo "FAIL $what (exit $got, want $want)"; failures=$((failures + 1)); fi
}

printf '// SPDX-License-Identifier: AGPL-3.0-or-later\nfn main() {}\n' > good.rs
printf '#!/bin/sh\n# SPDX-License-Identifier: AGPL-3.0-or-later\n' > good.sh
printf 'fn main() {}\n' > bad.rs
printf 'line1\nline2\nline3\n// SPDX-License-Identifier: AGPL-3.0-or-later\n' > late.cpp
printf '// SPDX-License-Identifier: MIT\n' > wrong.h
printf '# notes\n' > notes.md
printf '// SPDX-License-Identifier: AGPL-3.0-or-later\n#version 440\n' > good.frag
printf '#version 440\nvoid main() {}\n' > bad.vert

expect 0 "header on line 1 passes" good.rs
expect 0 "header after a shebang passes" good.sh
expect 1 "missing header fails" bad.rs
expect 1 "header after line 3 fails" late.cpp
expect 1 "other licence fails" wrong.h
expect 0 "non-source files are skipped" notes.md
expect 0 "a shader with a header passes" good.frag
expect 1 "a shader without a header fails" bad.vert
expect 1 "any failing file fails the run" good.rs bad.rs
mkdir -p vendor/lib/src crates/a/vendor
printf '// SPDX-License-Identifier: MIT\nfn main() {}\n' > vendor/lib/src/lib.rs
printf 'fn main() {}\n' > crates/a/vendor/x.rs
expect 0 "a file under the top-level vendor/ is skipped" vendor/lib/src/lib.rs
expect 1 "only the top-level vendor/ is skipped" crates/a/vendor/x.rs

mkdir -p .githooks sub
printf '#!/bin/sh\necho hook\n' > .githooks/pre-x
expect 1 ".githooks/* without header fails" .githooks/pre-x
printf '#!/bin/sh\n# SPDX-License-Identifier: AGPL-3.0-or-later\n' > .githooks/pre-y
expect 0 ".githooks/* with header passes" .githooks/pre-y

# No-argument mode checks `git ls-files`, including non-ASCII names git would otherwise quote.
git init -q -b main repo && cd repo
mkdir -p .githooks src
printf '// SPDX-License-Identifier: AGPL-3.0-or-later\n' > src/ok.rs
printf '# SPDX-License-Identifier: AGPL-3.0-or-later\n' > .githooks/pre-commit
printf '# notes\n' > notes.md
git add -A
expect 0 "no-argument mode passes a clean tree"
printf 'fn main() {}\n' > 'src/café.rs'
git add -A
expect 1 "no-argument mode rejects a non-ASCII-named file without a header"
out=$("$script" 2>&1 || true)
if grep -q 'café.rs' <<<"$out"; then echo "ok   non-ASCII path is named unquoted in the message"; else echo "FAIL non-ASCII path not named unquoted: $out"; failures=$((failures + 1)); fi
git rm -q --cached 'src/café.rs'
printf 'echo hi\n' > .githooks/pre-push
git add -A
expect 1 "no-argument mode rejects a .githooks file without a header"
# The cases above leave café.rs and pre-push on disk; a clean tree apart from vendor/.
rm -f 'src/café.rs' .githooks/pre-push
mkdir -p vendor/lib
printf '// SPDX-License-Identifier: MIT\n' > vendor/lib/lib.rs
git add -A
expect 0 "no-argument mode skips the top-level vendor/"
cd ..

[[ "$failures" == 0 ]] || { echo "$failures failing"; exit 1; }
echo "all spdx tests passed"
