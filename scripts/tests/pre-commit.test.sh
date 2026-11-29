#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Tests for .githooks/pre-commit in a throwaway repository. Run: scripts/tests/pre-commit.test.sh
# Fake secrets are generated at run time and live only in the throwaway repository (never committed to this one).
# `--no-verify` appears only for the throwaway repository's baseline commit (constraint N1).
set -euo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd)"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
failures=0
last_out=
last_rc=0

fake_secret() { # a random AWS-access-token-shaped string; the default gitleaks rule matches it
  local tail
  tail=$(LC_ALL=C tr -dc 'A-Z2-7' </dev/urandom | head -c 16 || true)
  printf 'AKIA%s' "$tail"
}

new_repo() { # builds $work/<name> with the hook, scripts and config, and one baseline commit
  local r=$work/$1
  git init -q -b main "$r"
  mkdir -p "$r/.githooks" "$r/scripts"
  cp "$root/.githooks/pre-commit" "$r/.githooks/"
  cp "$root"/scripts/check-*.sh "$root/scripts/install-hooks.sh" "$r/scripts/"
  cp "$root/.gitleaks.toml" "$r/"
  git -C "$r" config user.name Test
  git -C "$r" config user.email 1+test@users.noreply.github.com
  git -C "$r" config commit.gpgsign false
  (cd "$r" && scripts/install-hooks.sh >/dev/null)
  git -C "$r" add -A
  git -C "$r" commit -q --no-verify -m baseline # throwaway repository only (N1)
  echo "$r"
}

try_commit() { # <repo> : commits whatever is staged through the hook
  last_rc=0
  last_out=$(cd "$1" && git commit -q -m test 2>&1) || last_rc=$?
}

check() { # <expect: pass|refuse> <description> [message regex the output must match]
  local want=$1 what=$2 re=${3:-}
  local ok=1
  if [[ "$want" == pass ]]; then [[ "$last_rc" == 0 ]] || ok=0; else [[ "$last_rc" != 0 ]] || ok=0; fi
  if [[ -n "$re" ]] && ! grep -Eq -- "$re" <<<"$last_out"; then ok=0; fi
  if [[ "$ok" == 1 ]]; then echo "ok   $what"; else echo "FAIL $what (rc=$last_rc)"; awk '{ print "     | " $0 }' <<<"$last_out" | head -15; failures=$((failures + 1)); fi
}

hdr='# SPDX-License-Identifier: AGPL-3.0-or-later'

# 1. A clean commit passes.
r=$(new_repo clean)
printf '#!/usr/bin/env bash\n%s\necho hi\n' "$hdr" > "$r/a.sh"
git -C "$r" add a.sh
try_commit "$r"
check pass "clean commit passes"

# 2. A fake secret is refused.
r=$(new_repo secret)
{ printf '#!/usr/bin/env bash\n%s\n' "$hdr"; printf 'key=%s\n' "$(fake_secret)"; } > "$r/s.sh"
git -C "$r" add s.sh
try_commit "$r"
check refuse "staged fake secret is refused" 'gitleaks found a secret in the staged files; commit refused'

# 3. A non-noreply author is refused.
r=$(new_repo ident)
printf '#!/usr/bin/env bash\n%s\n' "$hdr" > "$r/i.sh"
git -C "$r" add i.sh
git -C "$r" config user.email someone@example.com
try_commit "$r"
check refuse "non-noreply identity is refused" 'is not a GitHub noreply address'

# 4. gitleaks missing from PATH: fail closed.
r=$(new_repo nogl)
printf '#!/usr/bin/env bash\n%s\n' "$hdr" > "$r/n.sh"
git -C "$r" add n.sh
bin=$work/bin-nogl
mkdir -p "$bin"
for t in git bash sh env dirname basename head tail grep sed awk mktemp rm cat cmp diff mkdir cp tr sort cut rev mv ln date uname; do
  p=$(command -v "$t" || true)
  [[ -n "$p" ]] && ln -sf "$p" "$bin/$t"
done
last_rc=0
last_out=$(cd "$r" && PATH="$bin" git commit -q -m test 2>&1) || last_rc=$?
check refuse "missing gitleaks refuses the commit (fail closed)" 'gitleaks is not installed'

# 5. .gitleaks.toml from the repository root is honoured: an allow-listed pattern passes, the same text without it is refused.
r=$(new_repo allow)
tok=$(fake_secret)
{ printf '#!/usr/bin/env bash\n%s\n' "$hdr"; printf 'key=%s\n' "$tok"; } > "$r/k.sh"
git -C "$r" add k.sh
try_commit "$r"
check refuse "secret refused before the allowlist exists" 'gitleaks found a secret'
printf '\n[[allowlists]]\ndescription = "test token"\nregexes = [%s]\n' "'''AKIA[A-Z2-7]{16}'''" >> "$r/.gitleaks.toml"
git -C "$r" add .gitleaks.toml
try_commit "$r"
check pass "allow-listed pattern from the root .gitleaks.toml passes"

# 6. A non-ASCII file name does not bypass the gates.
r=$(new_repo utf8)
printf 'fn main() {}\n' > "$r/café.rs"
git -C "$r" add -A
try_commit "$r"
check refuse "non-ASCII-named file without SPDX header is refused" 'caf.*\.rs has no'

# 7. The hook checks the STAGED content, not the working tree.
r=$(new_repo staged-sh)
printf '#!/usr/bin/env bash\n%s\necho hi\n' "$hdr" > "$r/p.sh"
git -C "$r" add p.sh
printf '#!/usr/bin/env bash\necho hi\n' > "$r/p.sh" # header removed in the working tree only
try_commit "$r"
check pass "staged file with header passes although the working tree lost it"

r=$(new_repo staged-sh2)
printf '#!/usr/bin/env bash\necho hi\n' > "$r/p.sh"
git -C "$r" add p.sh
printf '#!/usr/bin/env bash\n%s\necho hi\n' "$hdr" > "$r/p.sh" # header only in the working tree
try_commit "$r"
check refuse "staged file without header is refused although the working tree has it" 'p.sh has no'

r=$(new_repo staged-rs)
printf '%s\nfn main() {\n    let x = 1;\n}\n' "// SPDX-License-Identifier: AGPL-3.0-or-later" > "$r/m.rs"
git -C "$r" add m.rs
printf '%s\nfn main(){let x=1;}\n' "// SPDX-License-Identifier: AGPL-3.0-or-later" > "$r/m.rs"
try_commit "$r"
check pass "rustfmt checks the staged blob (well-formatted staged, ugly working tree)"

r=$(new_repo staged-rs2)
printf '%s\nfn main(){let x=1;}\n' "// SPDX-License-Identifier: AGPL-3.0-or-later" > "$r/m.rs"
git -C "$r" add m.rs
printf '%s\nfn main() {\n    let x = 1;\n}\n' "// SPDX-License-Identifier: AGPL-3.0-or-later" > "$r/m.rs"
try_commit "$r"
check refuse "rustfmt rejects the staged blob (ugly staged, well-formatted working tree)" 'Diff in'

r=$(new_repo staged-cpp)
printf '// SPDX-License-Identifier: AGPL-3.0-or-later\nint main() { return 0; }\n' > "$r/c.cpp"
printf 'BasedOnStyle: LLVM\n' > "$r/.clang-format"
git -C "$r" add c.cpp .clang-format
printf '// SPDX-License-Identifier: AGPL-3.0-or-later\nint   main(  ){return 0;}\n' > "$r/c.cpp"
try_commit "$r"
check pass "clang-format checks the staged blob (well-formatted staged, ugly working tree)"

r=$(new_repo staged-cpp2)
printf 'BasedOnStyle: LLVM\n' > "$r/.clang-format"
printf '// SPDX-License-Identifier: AGPL-3.0-or-later\nint   main(  ){return 0;}\n' > "$r/c.cpp"
git -C "$r" add c.cpp .clang-format
printf '// SPDX-License-Identifier: AGPL-3.0-or-later\nint main() { return 0; }\n' > "$r/c.cpp"
try_commit "$r"
check refuse "clang-format rejects the staged blob (ugly staged, well-formatted working tree)" 'code should be clang-formatted'

r=$(new_repo staged-qml)
printf '// SPDX-License-Identifier: AGPL-3.0-or-later\nimport QtQuick\nItem {   width:1 }\n' > "$r/q.qml"
git -C "$r" add q.qml
printf '// SPDX-License-Identifier: AGPL-3.0-or-later\nimport QtQuick\nItem {\n    width: 1\n}\n' > "$r/q.qml"
try_commit "$r"
check refuse "qmlformat rejects the staged blob (ugly staged, well-formatted working tree)" 'q.qml is not formatted'

# 8. Multi-file crate: staging only lib.rs must not break `mod foo;` resolution.
r=$(new_repo crate)
mkdir -p "$r/src"
printf '// SPDX-License-Identifier: AGPL-3.0-or-later\nmod foo;\n\npub fn f() -> u8 {\n    foo::g()\n}\n' > "$r/src/lib.rs"
printf '// SPDX-License-Identifier: AGPL-3.0-or-later\npub fn g() -> u8 {\n    1\n}\n' > "$r/src/foo.rs"
git -C "$r" add -A
git -C "$r" commit -q --no-verify -m "crate baseline" # throwaway repository only (N1)
printf '// SPDX-License-Identifier: AGPL-3.0-or-later\nmod foo;\n\npub fn f() -> u8 {\n    foo::g() + 0\n}\n' > "$r/src/lib.rs"
git -C "$r" add src/lib.rs
try_commit "$r"
check pass "formatted lib.rs with an unstaged-unchanged 'mod foo;' passes"
printf '// SPDX-License-Identifier: AGPL-3.0-or-later\nmod foo;\npub fn f()->u8{foo::g()+1}\n' > "$r/src/lib.rs"
git -C "$r" add src/lib.rs
try_commit "$r"
check refuse "misformatted lib.rs with 'mod foo;' is refused for formatting, not for a missing module" 'Diff in'

# 9. Formatter configuration comes from the STAGED tree.
r=$(new_repo cfg)
printf '// SPDX-License-Identifier: AGPL-3.0-or-later\nint main() { return 0; }\n' > "$r/c.cpp"
printf 'BasedOnStyle: LLVM\n' > "$r/.clang-format"
git -C "$r" add c.cpp .clang-format
git -C "$r" commit -q --no-verify -m "cfg baseline" # throwaway repository only (N1)
printf '// SPDX-License-Identifier: AGPL-3.0-or-later\nint main() { return 1; }\n' > "$r/c.cpp"
git -C "$r" add c.cpp
printf 'BasedOnStyle: LLVM\nColumnLimit: 200\nAllowShortFunctionsOnASingleLine: None\nBreakBeforeBraces: Allman\n' > "$r/.clang-format" # unstaged edit must not matter
try_commit "$r"
check pass "unstaged edit of .clang-format does not change the verdict on staged code"

r=$(new_repo cfg2)
mkdir -p "$r/sub"
printf 'BasedOnStyle: LLVM\n' > "$r/.clang-format"
printf 'BasedOnStyle: LLVM\nIndentWidth: 8\n' > "$r/sub/.clang-format"
printf '// SPDX-License-Identifier: AGPL-3.0-or-later\nint main() {\n  return 0;\n}\n' > "$r/sub/c.cpp"
git -C "$r" add -A
try_commit "$r"
check refuse "staged nested .clang-format (IndentWidth 8) is honoured" 'code should be clang-formatted'

# 10. git commit --author: the hook sees the author git will really use.
r=$(new_repo author)
printf '#!/usr/bin/env bash\n%s\n' "$hdr" > "$r/u.sh"
git -C "$r" add u.sh
last_rc=0
last_out=$(cd "$r" && git commit -q -m test --author='Probe <probe@example.com>' 2>&1) || last_rc=$?
check refuse "commit --author with a personal email is refused" 'is not a GitHub noreply address'

# 11. The environment never replaces the policy: a no-rules GITLEAKS_CONFIG or GITLEAKS_CONFIG_TOML changes nothing.
printf 'title = "no rules"\n' >"$work/no-rules.toml"
for var in GITLEAKS_CONFIG GITLEAKS_CONFIG_TOML; do
  r=$(new_repo "env-$var")
  { printf '#!/usr/bin/env bash\n%s\n' "$hdr"; printf 'key=%s\n' "$(fake_secret)"; } > "$r/s.sh"
  git -C "$r" add s.sh
  if [[ "$var" == GITLEAKS_CONFIG ]]; then value=$work/no-rules.toml; else value=$(cat "$work/no-rules.toml"); fi
  last_rc=0
  last_out=$(cd "$r" && env "$var=$value" git commit -q -m test 2>&1) || last_rc=$?
  check refuse "staged secret is refused with a no-rules $var in the environment" 'gitleaks found a secret'
done

# 12. Git settings that change how a diff looks cannot hide a staged secret: the hook scans the exported files.
color_always() { git config color.ui always; }
no_diff_attribute() { printf '*.sh -diff\n' >"$work/no-diff.attributes" && git config core.attributesFile "$work/no-diff.attributes"; }
textconv_driver() { printf '*.sh diff=hide\n' >"$work/textconv.attributes" && git config core.attributesFile "$work/textconv.attributes" && git config diff.hide.textconv true; }
no_prefix() { git config diff.noprefix true; }
mnemonic_prefix() { git config diff.mnemonicPrefix true; }
external_diff() { git config diff.external true; }
for setting in color_always no_diff_attribute textconv_driver no_prefix mnemonic_prefix external_diff; do
  r=$(new_repo "setting-$setting")
  (cd "$r" && "$setting")
  { printf '#!/usr/bin/env bash\n%s\n' "$hdr"; printf 'key=%s\n' "$(fake_secret)"; } > "$r/s.sh"
  git -C "$r" add s.sh
  try_commit "$r"
  check refuse "staged secret is refused under $setting" 'gitleaks found a secret'
  r=$(new_repo "setting-clean-$setting")
  (cd "$r" && "$setting")
  printf '#!/usr/bin/env bash\n%s\necho hi\n' "$hdr" > "$r/a.sh"
  git -C "$r" add a.sh
  try_commit "$r"
  check pass "clean commit passes under $setting"
done

# 13. Only .gitleaks.toml allow-lists: an inline gitleaks:allow comment and a .gitleaks.json are both ignored.
r=$(new_repo inline-allow)
{ printf '#!/usr/bin/env bash\n%s\n' "$hdr"; printf 'key=%s # gitleaks:allow\n' "$(fake_secret)"; } > "$r/s.sh"
git -C "$r" add s.sh
try_commit "$r"
check refuse "staged secret marked gitleaks:allow is still refused" 'gitleaks found a secret'
r=$(new_repo json-config)
printf 'title = "no rules"\n' > "$r/.gitleaks.json" # TOML text: gitleaks parses its config as TOML whatever the extension
{ printf '#!/usr/bin/env bash\n%s\n' "$hdr"; printf 'key=%s\n' "$(fake_secret)"; } > "$r/s.sh"
git -C "$r" add s.sh .gitleaks.json
try_commit "$r"
check refuse "staged secret is refused although a no-rules .gitleaks.json is staged too" 'gitleaks found a secret'

# 14. The whole staged tree is scanned, so a secret committed earlier (forced past the hook) blocks the next commit.
r=$(new_repo old-secret)
{ printf '#!/usr/bin/env bash\n%s\n' "$hdr"; printf 'key=%s\n' "$(fake_secret)"; } > "$r/s.sh"
git -C "$r" add s.sh
git -C "$r" commit -q --no-verify -m "forced secret" # throwaway repository only (N1)
printf '#!/usr/bin/env bash\n%s\necho hi\n' "$hdr" > "$r/b.sh"
git -C "$r" add b.sh
try_commit "$r"
check refuse "a clean commit on top of an already committed secret is refused" 'gitleaks found a secret'

# 15. The scan sees the staged bytes, not what an export makes of them: a symlink's target text and files that an
#     attribute re-encodes on checkout (from the staged .gitattributes or from .git/info/attributes) are scanned as staged.
r=$(new_repo symlink)
ln -s "key=$(fake_secret)" "$r/link"
git -C "$r" add link
try_commit "$r"
check refuse "staged symlink whose target text is a secret is refused" 'gitleaks found a secret'
r=$(new_repo utf16-staged)
printf '*.txt working-tree-encoding=UTF-16LE\n' > "$r/.gitattributes"
printf 'key=%s\n' "$(fake_secret)" | iconv -f UTF-8 -t UTF-16LE > "$r/s.txt"
git -C "$r" add .gitattributes s.txt
try_commit "$r"
check refuse "staged secret is refused under working-tree-encoding=UTF-16LE from .gitattributes" 'gitleaks found a secret'
r=$(new_repo utf16-info)
printf '*.txt working-tree-encoding=UTF-16LE\n' > "$r/.git/info/attributes"
printf 'key=%s\n' "$(fake_secret)" | iconv -f UTF-8 -t UTF-16LE > "$r/s.txt"
git -C "$r" add s.txt
try_commit "$r"
check refuse "staged secret is refused under working-tree-encoding=UTF-16LE from .git/info/attributes" 'gitleaks found a secret'

# 16. Only .gitleaks.toml allow-lists: a staged .gitleaksignore is refused, even one that would hide the staged secret.
r=$(new_repo gitleaksignore)
{ printf '#!/usr/bin/env bash\n%s\n' "$hdr"; printf 'key=%s\n' "$(fake_secret)"; } > "$r/s.sh"
printf 's.sh:aws-access-token:3\n' > "$r/.gitleaksignore" # the dir-mode fingerprint of that secret
git -C "$r" add s.sh .gitleaksignore
try_commit "$r"
check refuse "a staged .gitleaksignore is refused" '\.gitleaksignore is staged'

# 17. The secret scan needs git 2.40 (--attr-source); an older git refuses instead of scanning less. The hook runs
#     directly here: under `git commit` git puts its own exec-path, which holds the real git, first on PATH.
r=$(new_repo old-git)
printf '#!/usr/bin/env bash\n%s\necho hi\n' "$hdr" > "$r/a.sh"
git -C "$r" add a.sh
mkdir -p "$work/old-git"
real_git=$(command -v git)
cat > "$work/old-git/git" <<EOF
#!/usr/bin/env bash
if [[ "\${1:-}" == version || "\${1:-}" == --version ]]; then echo "git version 2.39.5"; exit 0; fi
exec "$real_git" "\$@"
EOF
chmod +x "$work/old-git/git"
last_rc=0
last_out=$(cd "$r" && PATH="$work/old-git:$PATH" .githooks/pre-commit 2>&1) || last_rc=$?
check refuse "git older than 2.40 refuses the commit" 'needs git 2\.40'

# 18. A replace ref cannot show the scan a clean blob in place of the staged one (the commit records the real blob).
r=$(new_repo replace)
{ printf '#!/usr/bin/env bash\n%s\n' "$hdr"; printf 'key=%s\n' "$(fake_secret)"; } > "$r/s.sh"
git -C "$r" add s.sh
clean_blob=$(printf '#!/usr/bin/env bash\n%s\necho hi\n' "$hdr" | git -C "$r" hash-object -w --stdin)
git -C "$r" replace -f "$(git -C "$r" rev-parse :s.sh)" "$clean_blob"
try_commit "$r"
check refuse "staged secret is refused although a replace ref maps its blob to a clean one" 'gitleaks found a secret'

# 19. A file name ending in CR is scanned and passes when clean (git hash-object --stdin-paths would strip the CR).
r=$(new_repo cr-name)
printf 'clean\n' > "$r/note"$'\r'
git -C "$r" add "note"$'\r'
try_commit "$r"
check pass "clean staged file whose name ends in CR passes"


[[ "$failures" == 0 ]] || { echo "$failures failing"; exit 1; }
echo "all pre-commit hook tests passed"
