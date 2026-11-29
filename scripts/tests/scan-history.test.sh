#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Tests for scripts/scan-history.sh in throwaway repositories. Run: scripts/tests/scan-history.test.sh
# Each leaking history holds a fake GitHub token generated at run time. It is never printed: gitleaks redacts it, the
# scan output stays in a temp file, and a failure shows only the script's own `scan-history:` lines. User-level git
# settings go to a per-case GIT_CONFIG_GLOBAL file, so the real ~/.gitconfig is never read or changed.
set -euo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd)"
scan=$root/scripts/scan-history.sh
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
export GIT_CONFIG_NOSYSTEM=1
failures=0

fake_key() { # a random GitHub-token-shaped string; the default gitleaks rule github-pat matches it
  local tail
  tail=$(LC_ALL=C tr -dc 'A-Za-z0-9' </dev/urandom | head -c 36 || true)
  printf 'ghp_%s' "$tail"
}

finding_in() { # <scan output>: it holds a gitleaks --verbose finding of rule github-pat in key.txt
  sed 's/\x1b\[[0-9;]*m//g' "$1" | awk '
    /^Finding:/ { if (rule && file) found = 1; rule = 0; file = 0 }
    /^RuleID:[[:space:]]+github-pat$/ { rule = 1 }
    /^File:[[:space:]]+key\.txt$/ { file = 1 }
    END { exit !(found || (rule && file)) }'
}

verdict() { # <description> <expected exit> <actual exit> <scan output>; exit 1 also needs the key.txt finding
  local ok=1
  [[ "$3" == "$2" ]] || ok=0
  if [[ "$2" == 1 ]] && ! finding_in "$4"; then ok=0; fi
  if ((ok)); then
    echo "ok   $1"
  else
    echo "FAIL $1 (exit $3, expected $2)"
    grep '^scan-history:' "$4" | sed 's/^/     | /' || true
    failures=$((failures + 1))
  fi
}

# scan_case <name> <expected exit> <description> <before> <after> <key: none|later|root|merge>
# Builds a repository with this checkout's .gitleaks.toml and two commits; the second adds key.txt with a fake token
# (`root` puts key.txt in the root commit instead; `none` adds no key; `merge` then adds it only in the resolution of a
# conflicting merge, as GitHub's web UI or `git commit --no-verify` can). <before> runs in the repository before the
# first commit (files it writes are committed), <after> runs after the last one; both see the case's GIT_CONFIG_GLOBAL.
# The scan runs with the variables in the array scan_env set.
scan_env=()
scan_case() {
  local name=$1 want=$2 what=$3 before=$4 after=$5 key=$6
  local r=$work/$name out=$work/$name.out rc=0
  export GIT_CONFIG_GLOBAL=$work/$name.gitconfig
  : >"$GIT_CONFIG_GLOBAL"
  git init -q -b main "$r"
  (
    cd "$r"
    git config user.name Test
    git config user.email 1+test@users.noreply.github.com
    git config commit.gpgsign false
    cp "$root/.gitleaks.toml" .
    key_suffix=
    "$before"
    if [[ "$key" == root ]]; then printf 'github_token = "%s"%s\n' "$(fake_key)" "$key_suffix" >key.txt; fi
    printf 'clean\n' >README
    git add -A
    git commit -q -m root
    if [[ "$key" == later ]]; then printf 'github_token = "%s"%s\n' "$(fake_key)" "$key_suffix" >key.txt; fi
    printf 'still clean\n' >README
    git add -A
    git commit -q -m second
    if [[ "$key" == merge ]]; then
      git switch -q -c side HEAD~1
      printf 'side\n' >README
      git commit -q -am side
      git switch -q main
      git merge -q side >/dev/null 2>&1 || true # conflicts on README
      printf 'resolved\n' >README
      printf 'github_token = "%s"%s\n' "$(fake_key)" "$key_suffix" >key.txt
      git add README key.txt
      git commit -q -m 'evil merge'
    fi
    "$after"
  )
  (cd "$r" && env "${scan_env[@]}" "$scan") >"$out" 2>&1 || rc=$?
  unset GIT_CONFIG_GLOBAL
  verdict "$what" "$want" "$rc" "$out"
}

nothing() { :; }
show_root_off() { git config --global log.showRoot false; }
no_diff_attributes_file() { printf '*.txt -diff\n' >"$GIT_CONFIG_GLOBAL.attributes" && git config --global core.attributesFile "$GIT_CONFIG_GLOBAL.attributes"; }
no_diff_committed() { printf '*.txt -diff\n' >.gitattributes; }
color_always() { git config --global color.ui always; }
textconv_driver() {
  printf '*.txt diff=hide\n' >"$GIT_CONFIG_GLOBAL.attributes" && git config --global core.attributesFile "$GIT_CONFIG_GLOBAL.attributes" &&
    git config --global diff.hide.textconv true
}
no_prefix() { git config --global diff.noprefix true; }
mnemonic_prefix() { git config --global diff.mnemonicPrefix true; }
external_diff() { git config --global diff.external true; }
inline_allow() { key_suffix=' # gitleaks:allow'; }
json_config() { printf 'title = "no rules"\n' >.gitleaks.json; } # TOML text: gitleaks parses its config as TOML whatever the extension
allowlist_key_in_worktree() {
  cat >>.gitleaks.toml <<'EOF'

[[allowlists]]
paths = ['''^key\.txt$''']
EOF
}
allowlist_key_hidden() { git update-index --assume-unchanged .gitleaks.toml && allowlist_key_in_worktree; }
delete_toml() { rm .gitleaks.toml; }
ignore_key() { printf '%s:key.txt:github-pat:1\n' "$(git rev-parse HEAD)" >.gitleaksignore; }
ignore_key_ignored() { ignore_key && printf '.gitleaksignore\n' >>.git/info/exclude; }
ignore_key_committed() { ignore_key && git add .gitleaksignore && git commit -q -m 'ignore the key'; }
replace_key() { git replace -f "$(git rev-parse HEAD:key.txt)" "$(printf 'clean\n' | git hash-object -w --stdin)"; }
decorate_full() { git config --global log.decorate full; }
pretty_oneline() { git config --global format.pretty oneline; }

scan_case clean 0 "a clean history passes" nothing nothing none
scan_case key 1 "a fake key in history is found" nothing nothing later
scan_case show-root-off 1 "a key in the root commit is found under log.showRoot=false" show_root_off nothing root
scan_case no-diff-user 1 "a key is found under a *.txt -diff attribute from core.attributesFile" no_diff_attributes_file nothing later
scan_case no-diff-committed 1 "a key is found under a committed .gitattributes with *.txt -diff" no_diff_committed nothing later
scan_case color 1 "a key is found under color.ui=always" color_always nothing later
scan_case textconv 1 "a key is found under a textconv driver that outputs nothing" textconv_driver nothing later
scan_case no-prefix 1 "a key is found under diff.noprefix" no_prefix nothing later
scan_case mnemonic 1 "a key is found under diff.mnemonicPrefix" mnemonic_prefix nothing later
scan_case external 1 "a key is found under diff.external" external_diff nothing later
scan_case decorate 1 "a key is found under log.decorate=full" decorate_full nothing later
scan_case oneline 1 "a key is found under format.pretty=oneline" pretty_oneline nothing later
scan_case inline-allow 1 "a key marked gitleaks:allow is still found" inline_allow nothing later
scan_case json-config 1 "a committed no-rules .gitleaks.json does not replace .gitleaks.toml" json_config nothing later
scan_case dirty-toml 2 "an uncommitted edit of .gitleaks.toml is an error" nothing allowlist_key_in_worktree later
scan_case hidden-toml 2 "an edit of .gitleaks.toml behind assume-unchanged is an error" nothing allowlist_key_hidden later
scan_case deleted-toml 2 "a deleted .gitleaks.toml is an error" nothing delete_toml later
scan_case untracked-ignore 2 "an untracked .gitleaksignore is an error" nothing ignore_key later
scan_case ignored-ignore 2 "an ignored .gitleaksignore is an error" nothing ignore_key_ignored later
scan_case committed-ignore 2 "a committed .gitleaksignore is an error (only .gitleaks.toml allow-lists)" nothing ignore_key_committed later
scan_case evil-merge 1 "a key added only in a merge's conflict resolution is found" nothing nothing merge
scan_case replaced 1 "a key blob hidden behind a git replace ref is found" nothing replace_key later

# The environment never replaces the committed policy.
printf 'title = "no rules"\n' >"$work/no-rules.toml"
scan_env=("GITLEAKS_CONFIG=$work/no-rules.toml")
scan_case env-config 1 "a key is found with a no-rules GITLEAKS_CONFIG in the environment" nothing nothing later
scan_env=("GITLEAKS_CONFIG_TOML=$(cat "$work/no-rules.toml")")
scan_case env-config-toml 1 "a key is found with a no-rules GITLEAKS_CONFIG_TOML in the environment" nothing nothing later
scan_env=()

# A shallow clone of a leaking history is an error, not a pass on the commits it can see.
export GIT_CONFIG_GLOBAL=$work/shallow.gitconfig
: >"$GIT_CONFIG_GLOBAL"
rc=0
git clone -q --depth 1 "file://$work/key" "$work/shallow"
(cd "$work/shallow" && "$scan") >"$work/shallow.out" 2>&1 || rc=$?
unset GIT_CONFIG_GLOBAL
verdict "a shallow clone is an error" 2 "$rc" "$work/shallow.out"

[[ "$failures" == 0 ]] || { echo "$failures failing"; exit 1; }
echo "all scan-history tests passed"
