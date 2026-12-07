#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Tests for scripts/validation/backup-crosscheck.sh (Task F6). No tablet and no network: a stand-in `ssh` first on PATH
# records its arguments and runs the remote command (its last argument) with `sh -c` in a fake tablet tree, its
# leading `cd /` replaced by `cd "$FAKE_ROOT"`. The tablet hashes with the host's coreutils `sha256sum` (GNU form: a
# name holding a backslash, newline or CR is escaped and its line starts with a backslash) or, with
# STUB_FLAVOUR=busybox, with a stand-in that prints every name raw like BusyBox. Manifests are made the way D4's
# template makes them (`find ... -type f -exec sha256sum {} +` inside the tree), in either form.
# Covered: all match; an altered local copy, a file changed or missing on the tablet, a missing local copy, a local copy
# that is a symbolic link or lies behind one (one mismatch each, exit 1); names with a single quote never picked, and a
# manifest of only such names (exit 2, ssh never called); backslash names in both forms and mixed per line (index
# CA50); refused lines (newline and CR names, unknown escapes, malformed hashes and separators, absolute names, empty,
# . and .. components) never picked; a raw newline name (BusyBox) counted as a mismatch; shell syntax in names stays
# inert; names with leading and trailing blanks; the default sample of 20, an explicit <n>, a sample larger than the
# manifest; a last line without a newline; the remote command's exact shape and ssh's options; ssh failing and an
# oversized answer (exit 2, no count line); usage errors (exit 2, ssh never called). The output of every run is checked
# to hold no path, no hash and no address.
# Run: scripts/tests/backup-crosscheck.test.sh
# shellcheck disable=SC1003 # backslashes inside single quotes are literal on purpose (tablet names, grep patterns)
set -euo pipefail
here="$(cd "$(dirname "$0")/.." && pwd)"
script="$here/validation/backup-crosscheck.sh"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
fail=0
addr=192.0.2.10
real_sha="$(command -v sha256sum)"
pass() { echo "PASS $1"; }
flunk() { echo "FAIL $1: $2"; fail=1; }
expect() { # name, command...: passes when the command succeeds
  local name=$1; shift
  if "$@"; then pass "$name"; else flunk "$name" "check failed: $*"; fi
}
# shellcheck disable=SC2329 # invoked through expect's "$@"
not() { ! "$@"; }
# never_sent <file> <grep pattern options>...: the stand-in ssh logged a command, and it matches none of the patterns.
# shellcheck disable=SC2329 # invoked through expect's "$@"
never_sent() { [[ -s $1 ]] && ! grep -q "${@:2}" "$1"; }

stubs="$work/bin"
bb="$work/busybox"
mkdir -p "$stubs" "$bb"
cat >"$stubs/ssh" <<'EOF'
#!/usr/bin/env bash
# Stand-in for OpenSSH: records its arguments, then runs the remote command (its last argument) in the fake tablet.
printf '%s\n' "$@" >"$STUB_LOG.args"
printf '%s' "${!#}" >"$STUB_LOG.cmd"
echo call >>"$STUB_LOG.calls"
if [[ -n ${STUB_SSH_EXIT:-} ]]; then
  echo "ssh: connect to host stand-in port 22: Connection refused" >&2
  exit "$STUB_SSH_EXIT"
fi
if [[ -n ${STUB_SSH_FLOOD:-} ]]; then
  while printf '%064d  home/root/flood\n' 0; do :; done
  exit 0
fi
cmd=${!#}
[[ $cmd == "cd /"* ]] || { echo "stand-in ssh: the remote command does not start with cd /" >&2; exit 97; }
if [[ ${STUB_FLAVOUR:-gnu} == busybox ]]; then PATH="$STUB_BUSYBOX:$PATH"; fi
exec sh -c "cd \"\$FAKE_ROOT\"${cmd#cd /}"
EOF
cat >"$bb/sha256sum" <<'EOF'
#!/usr/bin/env bash
# Stand-in for BusyBox sha256sum: every name printed raw, never escaped; a file it cannot read goes to stderr.
[[ ${1-} == -- ]] && shift
status=0
for f in "$@"; do
  if [[ -f $f && -r $f ]]; then
    sum=$("$STUB_REAL_SHA" <"$f")
    printf '%s  %s\n' "${sum%% *}" "$f"
  else
    echo "sha256sum: $f: No such file or directory" >&2
    status=1
  fi
done
exit "$status"
EOF
chmod +x "$stubs/ssh" "$bb/sha256sum"

# tablet <dir> <name>...: a fake tablet tree with one file per name (relative to its /), content derived from the name.
tablet() {
  local dir=$1 name
  shift
  for name in "$@"; do
    mkdir -p -- "$dir/$(dirname -- "$name")"
    printf 'synthetic content of %s\n' "$name" >"$dir/$name"
  done
}
# backup <case-dir> <gnu|busybox>: <case-dir>/backup with manifest-tablet.txt made from <case-dir>/tablet the way D4's
# template makes it, in that sha256sum form, and files/ holding copies of every file.
backup() {
  local dir=$1 path=$PATH
  if [[ $2 == busybox ]]; then path="$bb:$PATH"; fi
  mkdir -p "$dir/backup/files"
  (cd "$dir/tablet" && env PATH="$path" STUB_REAL_SHA="$real_sha" find home etc -type f -exec sha256sum {} +) \
    >"$dir/backup/manifest-tablet.txt"
  cp -a "$dir/tablet/." "$dir/backup/files/"
}
# crosscheck <case-dir> [<VAR=value>...] -- [<argument>...]: the script with the stand-ins first on PATH and the
# fake tablet of <case-dir>; the stand-in ssh logs to <case-dir>/ssh.{args,cmd,calls}.
# shellcheck disable=SC2329 # invoked through run's "$@"
crosscheck() {
  local dir=$1 envs=()
  shift
  while [[ $1 != -- ]]; do envs+=("$1"); shift; done
  shift
  env PATH="$stubs:$PATH" STUB_LOG="$dir/ssh" STUB_BUSYBOX="$bb" STUB_REAL_SHA="$real_sha" FAKE_ROOT="$dir/tablet" \
    "${envs[@]}" "$script" "$@"
}
# run <name> <want-exit> <want-stdout> <stderr-fragment> <command>...: stdout must equal <want-stdout> exactly, and
# neither stream may show a path, a hash or the address.
run() {
  local name=$1 want=$2 want_out=$3 fragment=$4 out err status
  shift 4
  out=$("$@" 2>"$work/stderr") && status=0 || status=$?
  err=$(<"$work/stderr")
  if [[ $status != "$want" || $out != "$want_out" || $err != *"$fragment"* ]]; then
    flunk "$name" "exit $status (want $want), stdout [$out] (want [$want_out]), stderr [$err]"
  elif [[ "$out$err" == *"$addr"* || "$out$err" =~ [0-9a-f]{64} || "$out$err" == *home/* || "$out$err" == *etc/* ]]; then
    flunk "$name" "the output shows a path, a hash or the address: [$out] [$err]"
  else
    pass "$name"
  fi
}
quotes() { grep -o "'" "$1" | wc -l; }

base=(home/root/.local/share/remarkable/xochitl/doc.metadata home/root/.config/remarkable/xochitl.conf etc/paperline-test.conf)

c=$work/all
tablet "$c/tablet" "${base[@]}"
backup "$c" gnu
run all-match 0 "crosscheck: 3/3 match" "" crosscheck "$c" -- "$c/backup" "$addr"
expect ssh-called-once [ "$(wc -l <"$c/ssh.calls")" -eq 1 ]
expect ssh-destination-is-root-at-the-address grep -qx "root@$addr" "$c/ssh.args"
expect ssh-allows-a-password-prompt grep -qx "BatchMode=no" "$c/ssh.args"
expect ssh-requests-no-terminal grep -qx -- "-T" "$c/ssh.args"
expect ssh-forwards-no-agent grep -qx "ForwardAgent=no" "$c/ssh.args"
expect ssh-runs-no-configured-command grep -qx "RemoteCommand=none" "$c/ssh.args"
expect remote-command-is-one-read-only-sha256sum grep -qxE "cd / && sha256sum --( '[^']+')+" "$c/ssh.cmd"
expect remote-command-names-each-file-once [ "$(quotes "$c/ssh.cmd")" -eq 6 ]
if command -v shellcheck >/dev/null 2>&1; then
  expect remote-command-is-busybox-sh shellcheck -s busybox "$c/ssh.cmd"
else
  echo "SKIP remote-command-is-busybox-sh (shellcheck is not installed)"
fi

c=$work/altered
tablet "$c/tablet" "${base[@]}"
backup "$c" gnu
printf 'changed\n' >>"$c/backup/files/${base[0]}"
run altered-local-copy 1 "crosscheck: 2/3 match" "" crosscheck "$c" -- "$c/backup" "$addr"

c=$work/changed
tablet "$c/tablet" "${base[@]}"
backup "$c" gnu
printf 'changed\n' >>"$c/tablet/${base[1]}"
run changed-on-the-tablet 1 "crosscheck: 2/3 match" "" crosscheck "$c" -- "$c/backup" "$addr"

c=$work/gone
tablet "$c/tablet" "${base[@]}"
backup "$c" gnu
rm "$c/tablet/${base[2]}"
run missing-on-the-tablet 1 "crosscheck: 2/3 match" "" crosscheck "$c" -- "$c/backup" "$addr"
run missing-on-a-busybox-tablet 1 "crosscheck: 2/3 match" "" crosscheck "$c" STUB_FLAVOUR=busybox -- "$c/backup" "$addr"

c=$work/nocopy
tablet "$c/tablet" "${base[@]}"
backup "$c" gnu
rm "$c/backup/files/${base[2]}"
run missing-local-copy 1 "crosscheck: 2/3 match" "" crosscheck "$c" -- "$c/backup" "$addr"

c=$work/linkcopy
tablet "$c/tablet" "${base[@]}"
backup "$c" gnu
mv "$c/backup/files/${base[2]}" "$c/outside-copy"
ln -s "$c/outside-copy" "$c/backup/files/${base[2]}"
run local-copy-is-a-symlink 1 "crosscheck: 2/3 match" "" crosscheck "$c" -- "$c/backup" "$addr"

c=$work/linkdir
tablet "$c/tablet" "${base[@]}"
backup "$c" gnu
mv "$c/backup/files/home" "$c/outside-home"
ln -s "$c/outside-home" "$c/backup/files/home"
run local-copy-behind-a-symlinked-folder 1 "crosscheck: 1/3 match" "" crosscheck "$c" -- "$c/backup" "$addr"

c=$work/linkroot
tablet "$c/tablet" "${base[@]}"
backup "$c" gnu
mv "$c/backup/files" "$c/real-files"
ln -s "$c/real-files" "$c/backup/files"
run files-folder-itself-a-symlink 0 "crosscheck: 3/3 match" "" crosscheck "$c" -- "$c/backup" "$addr"

c=$work/quote
tablet "$c/tablet" "${base[@]}" "home/root/quote'mark.txt" "etc/'quoted'"
backup "$c" gnu
expect quote-names-are-in-the-manifest [ "$(grep -c -e "mark.txt" -e "quoted'" "$c/backup/manifest-tablet.txt")" -eq 2 ]
run quote-names-never-picked 0 "crosscheck: 3/3 match" "" crosscheck "$c" -- "$c/backup" "$addr"
expect quote-names-never-sent never_sent "$c/ssh.cmd" -e "mark.txt" -e "quoted"

c=$work/onlyquote
tablet "$c/tablet" "home/root/quote'mark.txt" "etc/'quoted'"
backup "$c" gnu
run only-quote-names 2 "" "no eligible file" crosscheck "$c" -- "$c/backup" "$addr"
expect only-quote-names-never-calls-ssh test ! -e "$c/ssh.calls"

bs=('etc/systemd/system/dev-a\x2db.swap' 'home/root/two\\back\slashes' 'home/root/end\')
c=$work/bs-gnu
tablet "$c/tablet" "${base[@]}" "${bs[@]}"
backup "$c" gnu
expect gnu-manifest-escapes-backslash-names [ "$(grep -c '^\\' "$c/backup/manifest-tablet.txt")" -eq 3 ]
run backslash-names-gnu-form 0 "crosscheck: 6/6 match" "" crosscheck "$c" -- "$c/backup" "$addr"
run backslash-names-gnu-manifest-busybox-tablet 0 "crosscheck: 6/6 match" "" \
  crosscheck "$c" STUB_FLAVOUR=busybox -- "$c/backup" "$addr"
c=$work/bs-busybox
tablet "$c/tablet" "${base[@]}" "${bs[@]}"
backup "$c" busybox
expect busybox-manifest-prints-names-raw not grep -q '^\\' "$c/backup/manifest-tablet.txt"
run backslash-names-busybox-form 0 "crosscheck: 6/6 match" "" crosscheck "$c" STUB_FLAVOUR=busybox -- "$c/backup" "$addr"
run backslash-names-busybox-manifest-gnu-tablet 0 "crosscheck: 6/6 match" "" crosscheck "$c" -- "$c/backup" "$addr"
c=$work/bs-mixed
tablet "$c/tablet" "${base[@]}" "${bs[@]}"
backup "$c" gnu
# The first backslash name in the BusyBox form, the other two in the GNU form, the rest plain.
grep '^\\' "$c/backup/manifest-tablet.txt" >"$c/escaped-lines"
(cd "$c/tablet" && env PATH="$bb:$PATH" STUB_REAL_SHA="$real_sha" sha256sum -- "${bs[0]}") >"$c/backup/manifest-tablet.txt"
grep -v -F "dev-a" "$c/escaped-lines" >>"$c/backup/manifest-tablet.txt"
(cd "$c/tablet" && sha256sum -- "${base[@]}") >>"$c/backup/manifest-tablet.txt"
expect mixed-manifest-has-both-forms [ "$(grep -c '^\\' "$c/backup/manifest-tablet.txt")" -eq 2 ]
run backslash-names-mixed-per-line 0 "crosscheck: 6/6 match" "" crosscheck "$c" -- "$c/backup" "$addr"

c=$work/refused
tablet "$c/tablet" "${base[@]}" $'home/root/new\nline' $'home/root/carriage\rreturn'
backup "$c" gnu
zeros=$(printf '%064d' 0)
{
  printf '\\%s  home/root/tab\\tescape\n' "$zeros"
  printf '\\%s  home/root/trailing\\\n' "$zeros"
  printf '%s  /etc/absolute\n' "$zeros"
  printf '%s  home/root/../climb\n' "$zeros"
  printf '%s  home//root/empty\n' "$zeros"
  printf '%s  home/root/./dot\n' "$zeros"
  printf '%s  home/root/dir/\n' "$zeros"
  printf '%s  home/root/upper\n' "${zeros//0/A}"
  printf '%s  home/root/short\n' "${zeros:1}"
  printf '%s home/root/one-space\n' "$zeros"
  printf '%s  \n' "$zeros"
  printf '%s  home/root/raw\rcr\n' "$zeros"
  printf '%s  home/root/bell\a\n' "$zeros"
  printf 'not a sha256sum line\n\n'
} >>"$c/backup/manifest-tablet.txt"
run refused-lines-never-picked 0 "crosscheck: 3/3 match" "" crosscheck "$c" -- "$c/backup" "$addr"
expect refused-names-never-sent \
  never_sent "$c/ssh.cmd" -E 'new|carriage|escape|trailing|absolute|climb|empty|dot|dir|upper|short|space|raw|bell'

c=$work/raw-newline
tablet "$c/tablet" "${base[@]}" $'home/root/split\nname'
backup "$c" busybox
run busybox-newline-name-is-a-mismatch 1 "crosscheck: 3/4 match" "" crosscheck "$c" STUB_FLAVOUR=busybox -- "$c/backup" "$addr"

c=$work/syntax
# shellcheck disable=SC2016 # the names hold shell syntax on purpose; nothing may expand it
odd=('home/root/$(touch pwned-a)' 'home/root/a;touch pwned-b' 'home/root/`touch pwned-c`' 'home/root/x|touch pwned-d'
  'home/root/ leading' 'home/root/trailing ' 'home/root/br]ack[et*@?' 'home/root/dollar$HOME' 'etc/"double"')
tablet "$c/tablet" "${base[@]}" "${odd[@]}"
backup "$c" gnu
run shell-syntax-and-blanks-in-names 0 "crosscheck: 12/12 match" "" crosscheck "$c" -- "$c/backup" "$addr"
run shell-syntax-and-blanks-busybox 0 "crosscheck: 12/12 match" "" crosscheck "$c" STUB_FLAVOUR=busybox -- "$c/backup" "$addr"
expect nothing-executed-from-names test -z "$(find "$work" "$here" -name 'pwned-*' -print -quit)"

c=$work/many
many=(etc/paperline-test.conf)
for i in $(seq 1 30); do many+=("home/root/many/file-$i"); done
tablet "$c/tablet" "${many[@]}"
backup "$c" gnu
run default-sample-is-20 0 "crosscheck: 20/20 match" "" crosscheck "$c" -- "$c/backup" "$addr"
expect default-sample-sends-20-names [ "$(quotes "$c/ssh.cmd")" -eq 40 ]
run explicit-sample 0 "crosscheck: 5/5 match" "" crosscheck "$c" -- "$c/backup" "$addr" 5
expect explicit-sample-sends-5-names [ "$(quotes "$c/ssh.cmd")" -eq 10 ]
run sample-larger-than-the-manifest 0 "crosscheck: 31/31 match" "" crosscheck "$c" -- "$c/backup" "$addr" 200
printf 'changed\n' >>"$c/backup/files/home/root/many/file-7"
run every-file-sampled-finds-the-change 1 "crosscheck: 30/31 match" "" crosscheck "$c" -- "$c/backup" "$addr" 31

c=$work/nonewline
tablet "$c/tablet" "${base[@]}"
backup "$c" gnu
printf '%s' "$(<"$c/backup/manifest-tablet.txt")" >"$c/manifest"
mv "$c/manifest" "$c/backup/manifest-tablet.txt"
expect manifest-ends-without-newline [ "$(tail -c 1 "$c/backup/manifest-tablet.txt" | od -An -c | tr -d ' ')" != '\n' ]
run last-line-without-newline 0 "crosscheck: 3/3 match" "" crosscheck "$c" -- "$c/backup" "$addr"

c=$work/sshfail
tablet "$c/tablet" "${base[@]}"
backup "$c" gnu
run ssh-fails 2 "" "the ssh command failed" crosscheck "$c" STUB_SSH_EXIT=255 -- "$c/backup" "$addr"
run oversized-answer 2 "" "larger than" crosscheck "$c" STUB_SSH_FLOOD=1 -- "$c/backup" "$addr" 3

c=$work/usage
tablet "$c/tablet" "${base[@]}"
backup "$c" gnu
mkdir -p "$c/nomanifest/files" "$c/nofiles"
cp "$c/backup/manifest-tablet.txt" "$c/nofiles/"
run usage-no-arguments 2 "" "usage:" crosscheck "$c" --
run usage-one-argument 2 "" "usage:" crosscheck "$c" -- "$c/backup"
run usage-four-arguments 2 "" "usage:" crosscheck "$c" -- "$c/backup" "$addr" 20 extra
run usage-no-manifest 2 "" "usage:" crosscheck "$c" -- "$c/nomanifest" "$addr"
run usage-no-files-folder 2 "" "usage:" crosscheck "$c" -- "$c/nofiles" "$addr"
run usage-empty-folder-name 2 "" "usage:" crosscheck "$c" -- "" "$addr"
for bad in 0 -1 abc 201 1000 020 '1 2' '' 9999999999999999999999; do
  run "usage-sample-[$bad]" 2 "" "usage:" crosscheck "$c" -- "$c/backup" "$addr" "$bad"
done
# shellcheck disable=SC2016 # the addresses hold shell syntax on purpose
for bad in '' '-oProxyCommand=touch pwned-e' 'a;b' 'root@x' 'x y' '$(id)' '[::1]' $'x\ny'; do
  run "usage-address-[${bad//$'\n'/\\n}]" 2 "" "usage:" crosscheck "$c" -- "$c/backup" "$bad"
done
expect usage-never-calls-ssh test ! -e "$c/ssh.calls"

exit "$fail"
