#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Tests for scripts/calib/fb-capture.sh (Task F5a). No tablet and no network: a stand-in `ssh` first on PATH records
# its arguments and runs the remote command (its last argument) with `sh -c` against a fake tablet, every `/proc/`
# rewritten to the fake tree's `proc/`, with a stand-in `pidof` that knows one xochitl process. The fake process's
# `mem` is a sparse file holding a known pattern where its memory map puts the mapping after `/dev/fb0`.
# Covered: --help; usage errors (exit 2, ssh never called; a host is never an option, a user name or shell syntax);
# --print-command for both modes prints exactly the pinned remote command and calls nothing; the remote commands are
# read-only (no redirection at all, so dd's stderr reaches the maintainer's terminal; no command that writes; dd has no
# of=) and pass `shellcheck -s busybox`; ssh's options (password prompt allowed, no terminal, no configured command, no
# shared connection, no forwarding); the probe prints the /dev/fb0 mapping and the one after it; a capture writes
# exactly the mapping's first 1404 x 1872 x 4 bytes (rounded up to whole 4 KiB blocks) and shows dd's own status
# lines; a failed ssh, xochitl not running, no /dev/fb0 mapping and a short answer each exit 1 and leave no file.
# Run: scripts/tests/fb-capture.test.sh
set -euo pipefail
here="$(cd "$(dirname "$0")/.." && pwd)"
script="$here/calib/fb-capture.sh"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
fail=0
addr=192.0.2.10
pass() { echo "PASS $1"; }
flunk() { echo "FAIL $1: $2"; fail=1; }
expect() { # name, command...: passes when the command succeeds
  local name=$1
  shift
  if "$@"; then pass "$name"; else flunk "$name" "check failed: $*"; fi
}
# never_has <file> <grep pattern options>...: the file exists, is not empty and matches none of the patterns.
# shellcheck disable=SC2329 # invoked through expect's "$@"
never_has() { [[ -s $1 ]] && ! grep -q "${@:2}" "$1"; }

# The remote commands, pinned: any change to what runs on the tablet must change this test too.
# shellcheck disable=SC2016 # the remote commands are shell text for the tablet, never expanded here
probe_cmd='pid=$(pidof xochitl) && awk '"'"'/\/dev\/fb0/ { print NR": "$0; getline; print NR": "$0 }'"'"' "/proc/$pid/maps"'
# shellcheck disable=SC2016
capture_cmd='pid=$(pidof xochitl) && start=$(awk '"'"'/\/dev\/fb0/ { if ((getline) == 1) { split($1, a, "-"); print a[1] }; exit }'"'"' "/proc/$pid/maps") && [ -n "$start" ] && dd if="/proc/$pid/mem" bs=4096 skip=$((0x$start / 4096)) count=2567'
blocks=2567                      # ceil(1404 * 1872 * 4 / 4096)
size=$((blocks * 4096))          # bytes a capture holds
fb_start=$((0x00500000))         # where the fake process's mapping after /dev/fb0 begins

stubs="$work/bin"
mkdir -p "$stubs"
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
if [[ -n ${STUB_SSH_ANSWER+set} ]]; then printf '%s' "$STUB_SSH_ANSWER"; exit 0; fi
cmd=${!#}
exec sh -c "${cmd//\/proc\//$FAKE_ROOT/proc/}"
EOF
cat >"$stubs/pidof" <<'EOF'
#!/usr/bin/env bash
# Stand-in for pidof: one xochitl process, unless STUB_NO_XOCHITL is set.
[[ ${1-} == xochitl && -z ${STUB_NO_XOCHITL:-} ]] || exit 1
echo 4242
EOF
chmod +x "$stubs/ssh" "$stubs/pidof"

# tablet <root> [<maps-text>]: a fake tablet whose xochitl (pid 4242) maps /dev/fb0 and then the framebuffer at
# fb_start; its mem is sparse with a 4 KiB pattern at fb_start and another at the capture's last block.
tablet() {
  local root=$1 maps=${2-}
  mkdir -p "$root/proc/4242"
  if [[ -z $maps ]]; then
    maps=$(printf '%s\n' '00010000-00020000 r-xp 00000000 b3:02 1234       /usr/bin/xochitl' \
      '00400000-00500000 rw-s 00000000 00:06 77         /dev/fb0' \
      '00500000-00f20000 rw-p 00000000 00:00 0 ' \
      '00f20000-00f40000 rw-p 00000000 00:00 0          [heap]')
  fi
  printf '%s\n' "$maps" >"$root/proc/4242/maps"
  truncate -s $((fb_start + size + 8192)) "$root/proc/4242/mem"
  head -c 4096 /dev/urandom >"$work/pattern-first"
  head -c 4096 /dev/urandom >"$work/pattern-last"
  dd if="$work/pattern-first" of="$root/proc/4242/mem" bs=4096 seek=$((fb_start / 4096)) conv=notrunc status=none
  dd if="$work/pattern-last" of="$root/proc/4242/mem" bs=4096 seek=$((fb_start / 4096 + blocks - 1)) conv=notrunc \
    status=none
}
# capture <case-dir> [<VAR=value>...] -- [<argument>...]: the script with the stand-ins first on PATH and the fake
# tablet <case-dir>/tablet; the stand-in ssh logs to <case-dir>/ssh.{args,cmd,calls}.
# shellcheck disable=SC2329 # invoked through run's "$@"
capture() {
  local dir=$1 envs=()
  shift
  while [[ $1 != -- ]]; do envs+=("$1"); shift; done
  shift
  env PATH="$stubs:$PATH" STUB_LOG="$dir/ssh" FAKE_ROOT="$dir/tablet" "${envs[@]}" "$script" "$@"
}
# run <name> <want-exit> <want-stdout> <stderr-fragment> <command>...: stdout must equal <want-stdout> exactly and
# stderr must hold the fragment.
run() {
  local name=$1 want=$2 want_out=$3 fragment=$4 out err status
  shift 4
  out=$("$@" 2>"$work/stderr") && status=0 || status=$?
  err=$(<"$work/stderr")
  if [[ $status != "$want" || $out != "$want_out" || $err != *"$fragment"* ]]; then
    flunk "$name" "exit $status (want $want), stdout [$out] (want [$want_out]), stderr [$err]"
  else
    pass "$name"
  fi
}
# read_only <file>: the remote command in <file> redirects nothing (dd's status lines must reach the maintainer) and
# runs no command that writes, deletes, moves, installs or signals.
# shellcheck disable=SC2329 # invoked through expect's "$@"
read_only() {
  local cmd token
  cmd=$(<"$1")
  [[ -n $cmd ]] || return 1
  for token in '>' '>>' ' tee ' ' rm ' ' mv ' ' cp ' touch mkdir chmod mount systemctl kill 'of=' '<'; do
    [[ $cmd != *"$token"* ]] || { echo "  read_only: '$token' in [$cmd]" >&2; return 1; }
  done
  ! grep -qwE 'rm|rmdir|mv|cp|tee|touch|mkdir|mknod|mkfifo|chmod|chown|chgrp|ln|truncate|install|mount|umount|sync|kill|reboot|poweroff|halt|shutdown|systemctl|opkg|wget|curl|nc|tar|scp|sftp|ssh|xargs|eval|exec|mkfs|flash_erase|nandwrite|fw_setenv' "$1"
}

# --- help and usage: exit 0 or 2, ssh never called -----------------------------------------------------------------
c=$work/usage
tablet "$c/tablet"
# --help prints the header comment (after the SPDX line, up to the first line that is not a comment), unprefixed.
help_text=$(awk 'NR > 2 && /^#/ { sub(/^# ?/, ""); print; next } NR > 2 { exit }' "$script" 2>/dev/null || true)
run help 0 "$help_text" "" capture "$c" -- --help
run help-short 0 "$help_text" "" capture "$c" -- -h
printf '%s\n' "$help_text" >"$work/help.txt"
expect help-shows-usage grep -q 'Usage: fb-capture.sh' "$work/help.txt"
expect help-shows-no-code never_has "$work/help.txt" -E 'set -e|probe=0|^#!|SPDX'
run usage-no-arguments 2 "" "usage:" capture "$c" --
run usage-probe-without-host 2 "" "usage:" capture "$c" -- --probe
run usage-print-without-host 2 "" "usage:" capture "$c" -- --print-command
run usage-capture-without-output 2 "" "<out.raw> is required" capture "$c" -- "$addr"
run usage-capture-with-extra-argument 2 "" "usage:" capture "$c" -- "$addr" "$work/a.raw" extra
run usage-probe-with-extra-argument 2 "" "usage:" capture "$c" -- --probe "$addr" extra
# shellcheck disable=SC2016 # the hosts hold shell syntax on purpose
for bad in '' '-oProxyCommand=touch pwned' '--bogus' 'a;b' 'root@x' 'x y' '$(id)' $'x\ny'; do
  run "usage-host-[${bad//$'\n'/\\n}]" 2 "" "usage:" capture "$c" -- "$bad" "$work/pwned.raw"
done
expect usage-never-calls-ssh test ! -e "$c/ssh.calls"
expect nothing-executed-or-written-from-arguments test -z "$(find "$work" "$here" -name 'pwned*' -print -quit)"

# --- the printed commands: pinned, read-only, BusyBox sh ------------------------------------------------------------
run print-capture 0 "$capture_cmd" "" capture "$c" -- --print-command "$addr"
run print-probe 0 "$probe_cmd" "" capture "$c" -- --probe --print-command "$addr"
run print-probe-either-order 0 "$probe_cmd" "" capture "$c" -- --print-command --probe "$addr"
run print-capture-ignores-output 0 "$capture_cmd" "" capture "$c" -- --print-command "$addr" "$work/unused.raw"
expect print-calls-no-ssh test ! -e "$c/ssh.calls"
printf '%s' "$capture_cmd" >"$work/capture.cmd"
printf '%s' "$probe_cmd" >"$work/probe.cmd"
expect capture-command-is-read-only read_only "$work/capture.cmd"
expect probe-command-is-read-only read_only "$work/probe.cmd"
# The checker itself refuses each kind of write.
for bad in 'dd if=/proc/1/mem 2>/dev/null' 'dd if=/proc/1/mem of=/tmp/x' 'echo x | tee y' 'rm -f x' 'touch x' \
  'cat x >> y' 'sync' 'kill 1'; do
  printf '%s' "$bad" >"$work/bad.cmd"
  if read_only "$work/bad.cmd" 2>/dev/null; then flunk "read-only-check-refuses-[$bad]" "accepted"; else
    pass "read-only-check-refuses-[$bad]"; fi
done
if command -v shellcheck >/dev/null 2>&1; then
  expect capture-command-is-busybox-sh shellcheck -s busybox "$work/capture.cmd"
  expect probe-command-is-busybox-sh shellcheck -s busybox "$work/probe.cmd"
else
  flunk remote-commands-are-busybox-sh "shellcheck is not installed"
fi

# --- probe ----------------------------------------------------------------------------------------------------------
c=$work/probe
tablet "$c/tablet"
run probe 0 "$(printf '%s\n' '2: 00400000-00500000 rw-s 00000000 00:06 77         /dev/fb0' \
  '3: 00500000-00f20000 rw-p 00000000 00:00 0 ')" "" capture "$c" -- --probe "$addr"
expect probe-ran-the-pinned-command [ "$(<"$c/ssh.cmd")" == "$probe_cmd" ]
expect probe-called-ssh-once [ "$(wc -l <"$c/ssh.calls")" -eq 1 ]

# --- capture --------------------------------------------------------------------------------------------------------
c=$work/capture
tablet "$c/tablet"
out=$work/page-01.raw
run capture 0 "fb-capture: $size bytes" "records in" capture "$c" -- "$addr" "$out"
expect capture-ran-the-pinned-command [ "$(<"$c/ssh.cmd")" == "$capture_cmd" ]
expect capture-called-ssh-once [ "$(wc -l <"$c/ssh.calls")" -eq 1 ]
expect capture-holds-whole-blocks [ "$(stat -c %s "$out")" -eq "$size" ]
expect capture-starts-at-the-framebuffer cmp -s <(head -c 4096 "$out") "$work/pattern-first"
expect capture-ends-with-its-last-block cmp -s <(tail -c 4096 "$out") "$work/pattern-last"
expect capture-is-the-mapping cmp -s "$out" <(tail -c +$((fb_start + 1)) "$c/tablet/proc/4242/mem" | head -c "$size")
expect capture-leaves-no-partial-file test ! -e "$out.part"
expect ssh-destination-is-root-at-the-address grep -qx "root@$addr" "$c/ssh.args"
expect ssh-allows-a-password-prompt grep -qx "BatchMode=no" "$c/ssh.args"
expect ssh-requests-no-terminal grep -qx -- "-T" "$c/ssh.args"
expect ssh-forwards-no-agent grep -qx "ForwardAgent=no" "$c/ssh.args"
expect ssh-forwards-no-x11 grep -qx "ForwardX11=no" "$c/ssh.args"
expect ssh-forwards-no-ports grep -qx "ClearAllForwardings=yes" "$c/ssh.args"
expect ssh-runs-no-configured-command grep -qx "RemoteCommand=none" "$c/ssh.args"
expect ssh-runs-no-local-command grep -qx "PermitLocalCommand=no" "$c/ssh.args"
expect ssh-asks-about-unknown-host-keys grep -qx "StrictHostKeyChecking=ask" "$c/ssh.args"
expect ssh-opens-no-master-connection grep -qx "ControlMaster=no" "$c/ssh.args"
expect ssh-uses-no-shared-connection grep -qx "ControlPath=none" "$c/ssh.args"
# A second capture replaces the first.
run capture-again 0 "fb-capture: $size bytes" "records in" capture "$c" -- "$addr" "$out"

# --- failures: exit 1, no file left ---------------------------------------------------------------------------------
c=$work/fail
tablet "$c/tablet"
rm -f "$out"
run ssh-fails 1 "" "the capture failed (ssh exit 255)" capture "$c" STUB_SSH_EXIT=255 -- "$addr" "$out"
expect ssh-fails-shows-ssh-message grep -q "Connection refused" "$work/stderr"
expect ssh-fails-leaves-no-file test ! -e "$out" -a ! -e "$out.part"
run no-xochitl 1 "" "the capture failed" capture "$c" STUB_NO_XOCHITL=1 -- "$addr" "$out"
expect no-xochitl-leaves-no-file test ! -e "$out" -a ! -e "$out.part"
run short-answer 1 "" "got 5 bytes, not $size" capture "$c" STUB_SSH_ANSWER=short -- "$addr" "$out"
expect short-answer-leaves-no-file test ! -e "$out" -a ! -e "$out.part"
c=$work/nofb
tablet "$c/tablet" '00010000-00020000 r-xp 00000000 b3:02 1234       /usr/bin/xochitl'
run no-framebuffer-mapping 1 "" "the capture failed" capture "$c" -- "$addr" "$out"
expect no-framebuffer-mapping-leaves-no-file test ! -e "$out" -a ! -e "$out.part"
run probe-without-framebuffer-mapping 0 "" "" capture "$c" -- --probe "$addr"
# /dev/fb0 as the last mapping: nothing follows it, so there is nothing to capture (never the device mapping itself).
c=$work/fblast
tablet "$c/tablet" "$(printf '%s\n' '00010000-00020000 r-xp 00000000 b3:02 1234       /usr/bin/xochitl' \
  '00400000-00500000 rw-s 00000000 00:06 77         /dev/fb0')"
run framebuffer-mapping-last 1 "" "the capture failed" capture "$c" -- "$addr" "$out"
expect framebuffer-mapping-last-leaves-no-file test ! -e "$out" -a ! -e "$out.part"

exit "$fail"
