#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Tests for scripts/calib/fb-capture.sh (Task F5a). No tablet and no network: a stand-in `ssh` first on PATH records
# its arguments and runs the remote command (its last argument) with `sh -c` against a fake tablet, every `/proc/`
# rewritten to the fake tree's `proc/`, with a stand-in `pidof` that knows one xochitl process (or none, or two). The
# fake process's `mem` is a sparse file holding known patterns where its memory map puts the mapping after `/dev/fb0`.
# Covered: --help; usage errors (exit 2, ssh never called; a host is never an option, a user name or shell syntax; an
# offset is a plain decimal byte count of at most 9 digits; an output is never an option and its folder must exist);
# --print-command prints exactly the pinned remote command of each mode and offset and calls nothing; the remote
# commands are read-only (no redirection at all, so dd's stderr reaches the maintainer's terminal; no pipe, no command
# that writes or starts a shell, awk without system(); dd has no of=) and pass `shellcheck -s busybox`; ssh's whole
# argument list; the probe prints the /dev/fb0 mapping and the one after it, once each; a capture writes exactly the
# bytes from the mapping after /dev/fb0 plus the offset, the remote read rounded to whole 4 KiB blocks and its leading
# part dropped locally, and shows dd's own status lines; a failed ssh, xochitl not running, two xochitl processes, no
# /dev/fb0 mapping, /dev/fb0 last and a short answer each exit 1 with their own message and leave no file.
# Run: scripts/tests/fb-capture.test.sh
set -euo pipefail
here="$(cd "$(dirname "$0")/.." && pwd)"
script="$here/calib/fb-capture.sh"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
# Relative paths a broken script might write land in the scratch folder, never in the checkout.
cd "$work"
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
# posix_awk <program>: gawk --posix parses it (its own exit status, such as the probe's 5 on no input, is not an error).
# shellcheck disable=SC2329 # invoked through expect's "$@"
posix_awk() {
  local err
  err=$(awk --posix "$1" /dev/null 2>&1 >/dev/null) || true
  [[ -z $err ]]
}
# same <file> <file>: equal contents (sha256sum, coreutils: CI's Arch image has no cmp).
# shellcheck disable=SC2329 # invoked through expect's "$@"
same() { [[ $(sha256sum <"$1") == "$(sha256sum <"$2")" ]]; }

# The remote commands, pinned: any change to what runs on the tablet must change this test too.
probe_cmd=$(
  cat <<'EOF'
pid=$(pidof xochitl) || exit 3; [ "$pid" = "${pid%% *}" ] || exit 6; awk 'prev ~ /\/dev\/fb0/ { print NR": "$0; after = 1 }; /\/dev\/fb0/ { print NR": "$0; found = 1 }; { prev = $0 }; END { if (!found) exit 5; if (!after) exit 7 }' "/proc/$pid/maps"
EOF
)
capture_cmd=$(
  cat <<'EOF'
pid=$(pidof xochitl) || exit 3; [ "$pid" = "${pid%% *}" ] || exit 6; start=$(awk 'prev ~ /\/dev\/fb0/ { split($1, a, "-"); print a[1]; exit }; { prev = $0 }' "/proc/$pid/maps") || exit 4; [ -n "$start" ] || exit 5; dd if="/proc/$pid/mem" bs=4096 skip=$(( (0x$start + 0) / 4096 )) count=2567
EOF
)
# The offset reStream reads on 3.27+ (I1): 4705256 = 1148 blocks + 3048 bytes, so 2568 blocks hold 3048 + 1404 x
# 1872 x 4 bytes.
capture_offset_cmd=${capture_cmd/+ 0)/+ 4705256)}
capture_offset_cmd=${capture_offset_cmd/count=2567/count=2568}
frame=$((1404 * 1872 * 4))
size=$((2567 * 4096))          # bytes a capture at offset 0 holds
fb_start=$((0x00500000))       # where the fake process's mapping after /dev/fb0 begins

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
# Stand-in for pidof: one xochitl process; none with STUB_NO_XOCHITL, two with STUB_TWO_XOCHITL.
[[ ${1-} == xochitl && -z ${STUB_NO_XOCHITL:-} ]] || exit 1
if [[ -n ${STUB_TWO_XOCHITL:-} ]]; then echo "4242 4243"; else echo 4242; fi
EOF
chmod +x "$stubs/ssh" "$stubs/pidof"

default_maps=$(printf '%s\n' '00010000-00020000 r-xp 00000000 b3:02 1234       /usr/bin/xochitl' \
  '00400000-00500000 rw-s 00000000 00:06 77         /dev/fb0' \
  '00500000-01900000 rw-p 00000000 00:00 0 ' \
  '01900000-01920000 rw-p 00000000 00:00 0          [heap]')
# tablet <root> [<maps-text>]: a fake tablet whose xochitl (pid 4242) maps /dev/fb0 and then 20 MiB at fb_start; its
# mem is sparse, with a 4 KiB pattern at fb_start + 0 and + 4705256 (a frame's first block at offsets 0 and 4705256)
# and another at the last 4 KiB of each of those frames.
tablet() {
  local root=$1 maps=${2:-$default_maps} at
  mkdir -p "$root/proc/4242"
  printf '%s\n' "$maps" >"$root/proc/4242/maps"
  truncate -s $((fb_start + 0x1400000)) "$root/proc/4242/mem"
  for at in 0 4705256; do
    head -c 4096 /dev/urandom >"$work/first-$at"
    head -c 4096 /dev/urandom >"$work/last-$at"
    dd if="$work/first-$at" of="$root/proc/4242/mem" bs=1 seek=$((fb_start + at)) conv=notrunc status=none
    dd if="$work/last-$at" of="$root/proc/4242/mem" bs=1 seek=$((fb_start + at + frame - 4096)) conv=notrunc \
      status=none
  done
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
# read_only <file>: the remote command in <file> redirects nothing (dd's status lines must reach the maintainer),
# pipes nothing, starts no shell and runs no command that writes, deletes, moves, installs or signals.
# shellcheck disable=SC2329 # invoked through expect's "$@"
read_only() {
  local cmd token
  cmd=$(<"$1")
  [[ -n $cmd ]] || return 1
  for token in '>' '>>' ' tee ' ' rm ' ' mv ' ' cp ' touch mkdir chmod mount systemctl kill 'of=' '<' 'system'; do
    [[ $cmd != *"$token"* ]] || { echo "  read_only: '$token' in [$cmd]" >&2; return 1; }
  done
  # A pipe: any | that is not part of || (the command's only use of |).
  [[ ${cmd//||/} != *'|'* ]] || { echo "  read_only: a pipe in [$cmd]" >&2; return 1; }
  ! grep -qwE 'rm|rmdir|mv|cp|tee|touch|mkdir|mknod|mkfifo|chmod|chown|chgrp|ln|truncate|install|mount|umount|sync|kill|reboot|poweroff|halt|shutdown|systemctl|opkg|wget|curl|nc|tar|scp|sftp|ssh|xargs|eval|exec|sh|bash|source|mkfs|flash_erase|nandwrite|fw_setenv' "$1"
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
expect help-shows-the-offset grep -q -- '--offset <bytes>' "$work/help.txt"
expect help-shows-no-code never_has "$work/help.txt" -E 'set -e|probe=0|^#!|SPDX'
run usage-no-arguments 2 "" "usage:" capture "$c" --
run usage-probe-without-host 2 "" "usage:" capture "$c" -- --probe
run usage-print-without-host 2 "" "usage:" capture "$c" -- --print-command
run usage-capture-without-output 2 "" "<out.raw> is required" capture "$c" -- "$addr"
run usage-capture-with-extra-argument 2 "" "usage:" capture "$c" -- "$addr" "$work/a.raw" extra
run usage-probe-with-extra-argument 2 "" "usage:" capture "$c" -- --probe "$addr" extra
run usage-probe-with-an-offset 2 "" "--offset applies to a capture" capture "$c" -- --probe --offset 8 "$addr"
# An option after the host is not an output path (M3), and an output's folder must exist.
run usage-option-after-host 2 "" "usage:" capture "$c" -- "$addr" --probe
run usage-output-folder-missing 2 "" "the output's folder does not exist" capture "$c" -- "$addr" "$work/none/a.raw"
# shellcheck disable=SC2016 # the hosts hold shell syntax on purpose
for bad in '' '-oProxyCommand=touch pwned' '--bogus' 'a;b' 'root@x' 'x y' '$(id)' $'x\ny'; do
  run "usage-host-[${bad//$'\n'/\\n}]" 2 "" "usage:" capture "$c" -- "$bad" "$work/pwned.raw"
done
# An offset is interpolated into the remote command: only a plain decimal byte count of at most 9 digits.
# shellcheck disable=SC2016
for bad in '' '8;reboot' '-1' '0x10' '08' '1e3' ' 8' '8 ' '1000000000' '$(id)' '4705256 ' $'8\n9'; do
  run "usage-offset-[${bad//$'\n'/\\n}]" 2 "" "--offset takes" capture "$c" -- --offset "$bad" "$addr" "$work/pwned.raw"
done
run usage-offset-without-value 2 "" "usage:" capture "$c" -- --offset
expect usage-never-calls-ssh test ! -e "$c/ssh.calls"
expect nothing-executed-or-written-from-arguments test -z "$(find "$work" "$here" -name 'pwned*' -print -quit)"

# --- the printed commands: pinned, read-only, BusyBox sh ------------------------------------------------------------
run print-capture 0 "$capture_cmd" "" capture "$c" -- --print-command "$addr"
run print-capture-offset-0 0 "$capture_cmd" "" capture "$c" -- --print-command --offset 0 "$addr"
run print-capture-offset 0 "$capture_offset_cmd" "" capture "$c" -- --offset 4705256 --print-command "$addr"
run print-probe 0 "$probe_cmd" "" capture "$c" -- --probe --print-command "$addr"
run print-probe-either-order 0 "$probe_cmd" "" capture "$c" -- --print-command --probe "$addr"
run print-capture-ignores-output 0 "$capture_cmd" "" capture "$c" -- --print-command "$addr" "$work/unused.raw"
expect print-calls-no-ssh test ! -e "$c/ssh.calls"
printf '%s' "$capture_cmd" >"$work/capture.cmd"
printf '%s' "$capture_offset_cmd" >"$work/capture-offset.cmd"
printf '%s' "$probe_cmd" >"$work/probe.cmd"
for kind in capture capture-offset probe; do
  expect "$kind-command-is-read-only" read_only "$work/$kind.cmd"
done
# The checker itself refuses each kind of write, pipe or shell.
for bad in 'dd if=/proc/1/mem 2>/dev/null' 'dd if=/proc/1/mem of=/tmp/x' 'echo x | tee y' 'rm -f x' 'touch x' \
  'cat x >> y' 'sync' 'kill 1' 'dd if=/proc/1/mem | gzip' "awk 'BEGIN { system(\"id\") }'" 'sh -c id' \
  'busybox sh -c id' 'exec id'; do
  printf '%s' "$bad" >"$work/bad.cmd"
  if read_only "$work/bad.cmd" 2>/dev/null; then flunk "read-only-check-refuses-[$bad]" "accepted"; else
    pass "read-only-check-refuses-[$bad]"; fi
done
if command -v shellcheck >/dev/null 2>&1; then
  for kind in capture capture-offset probe; do
    expect "$kind-command-is-busybox-sh" shellcheck -s busybox "$work/$kind.cmd"
  done
else
  flunk remote-commands-are-busybox-sh "shellcheck is not installed"
fi
# Both awk programs are POSIX awk (BusyBox awk on the tablet), with no getline.
for kind in capture probe; do
  prog=$(sed -E "s/.*awk '([^']*)'.*/\\1/" "$work/$kind.cmd")
  expect "$kind-awk-is-posix" posix_awk "$prog"
  expect "$kind-awk-uses-no-getline" test "${prog/getline/}" == "$prog"
done

# --- probe ----------------------------------------------------------------------------------------------------------
c=$work/probe
tablet "$c/tablet"
run probe 0 "$(printf '%s\n' '2: 00400000-00500000 rw-s 00000000 00:06 77         /dev/fb0' \
  '3: 00500000-01900000 rw-p 00000000 00:00 0 ')" "" capture "$c" -- --probe "$addr"
expect probe-ran-the-pinned-command [ "$(<"$c/ssh.cmd")" == "$probe_cmd" ]
expect probe-called-ssh-once [ "$(wc -l <"$c/ssh.calls")" -eq 1 ]
# The whole ssh argument list: nothing before, between or after the options can override them.
printf '%s\n' -T -o BatchMode=no -o StrictHostKeyChecking=ask -o ConnectTimeout=20 -o ServerAliveInterval=15 \
  -o ServerAliveCountMax=3 -o RemoteCommand=none -o PermitLocalCommand=no -o ControlMaster=no -o ControlPath=none \
  -o ForwardAgent=no -o ForwardX11=no -o ClearAllForwardings=yes "root@$addr" "$probe_cmd" >"$work/want.args"
expect probe-ssh-arguments-exactly same "$c/ssh.args" "$work/want.args"

# --- capture --------------------------------------------------------------------------------------------------------
c=$work/capture
tablet "$c/tablet"
out=$work/page-01.raw
run capture 0 "fb-capture: $size bytes" "records in" capture "$c" -- "$addr" "$out"
expect capture-ran-the-pinned-command [ "$(<"$c/ssh.cmd")" == "$capture_cmd" ]
expect capture-called-ssh-once [ "$(wc -l <"$c/ssh.calls")" -eq 1 ]
expect capture-holds-whole-blocks [ "$(stat -c %s "$out")" -eq "$size" ]
expect capture-starts-at-the-framebuffer same <(head -c 4096 "$out") "$work/first-0"
expect capture-holds-the-frames-last-block same <(head -c "$frame" "$out" | tail -c 4096) "$work/last-0"
expect capture-is-the-mapping same "$out" <(tail -c +$((fb_start + 1)) "$c/tablet/proc/4242/mem" | head -c "$size")
expect capture-leaves-no-partial-file test ! -e "$out.part"
sed '$d' "$work/want.args" >"$work/want-capture.args"
printf '%s\n' "$capture_cmd" >>"$work/want-capture.args"
expect capture-ssh-arguments-exactly same "$c/ssh.args" "$work/want-capture.args"
# A second capture replaces the first.
run capture-again 0 "fb-capture: $size bytes" "records in" capture "$c" -- "$addr" "$out"
# An offset (I1): the remote read starts at the block holding the offset; the local file starts exactly at it.
off_out=$work/page-02.raw
off_size=$((2568 * 4096 - 3048))
run capture-offset 0 \
  "fb-capture: $off_size bytes from offset 4705256; the file starts at the offset, so give calib_fb no --offset" \
  "records in" \
  capture "$c" -- --offset 4705256 "$addr" "$off_out"
expect capture-offset-ran-the-pinned-command [ "$(<"$c/ssh.cmd")" == "$capture_offset_cmd" ]
expect capture-offset-starts-at-the-offset same <(head -c 4096 "$off_out") "$work/first-4705256"
expect capture-offset-holds-the-frames-last-block same <(head -c "$frame" "$off_out" | tail -c 4096) \
  "$work/last-4705256"
expect capture-offset-is-the-mapping-from-the-offset same "$off_out" \
  <(tail -c +$((fb_start + 4705256 + 1)) "$c/tablet/proc/4242/mem" | head -c "$off_size")
expect capture-offset-leaves-no-partial-file test ! -e "$off_out.part" -a ! -e "$off_out.part.trim"

# --- failures: exit 1, their own message, no file left -------------------------------------------------------------
c=$work/fail
tablet "$c/tablet"
rm -f "$out"
# shellcheck disable=SC2329 # invoked through expect's "$@"
gone() { test ! -e "$out" -a ! -e "$out.part" -a ! -e "$out.part.trim"; }
run ssh-fails 1 "" "ssh could not connect or log in" capture "$c" STUB_SSH_EXIT=255 -- "$addr" "$out"
expect ssh-fails-shows-ssh-message grep -q "Connection refused" "$work/stderr"
expect ssh-fails-leaves-no-file gone
run no-xochitl 1 "" "xochitl is not running" capture "$c" STUB_NO_XOCHITL=1 -- "$addr" "$out"
expect no-xochitl-leaves-no-file gone
run two-xochitl 1 "" "more than one xochitl process" capture "$c" STUB_TWO_XOCHITL=1 -- "$addr" "$out"
expect two-xochitl-leaves-no-file gone
run two-xochitl-probe 1 "" "more than one xochitl process" capture "$c" STUB_TWO_XOCHITL=1 -- --probe "$addr"
# The process gone between pidof and awk (R2-1): its map cannot be read, exit 4. (A directory in its place would not
# do: gawk skips a directory argument with exit 0, which reads as "no /dev/fb0".)
c=$work/nomap
tablet "$c/tablet"
rm "$c/tablet/proc/4242/maps"
run map-unreadable 1 "" "the UI process's memory map could not be read" capture "$c" -- "$addr" "$out"
expect map-unreadable-leaves-no-file gone
c=$work/fail
run remote-dd-fails 1 "" "the remote command failed (exit 9" capture "$c" STUB_SSH_EXIT=9 -- "$addr" "$out"
expect remote-dd-fails-leaves-no-file gone
run short-answer 1 "" "got 5 bytes, not $size" capture "$c" STUB_SSH_ANSWER=short -- "$addr" "$out"
expect short-answer-leaves-no-file gone
c=$work/nofb
tablet "$c/tablet" '00010000-00020000 r-xp 00000000 b3:02 1234       /usr/bin/xochitl'
run no-framebuffer-mapping 1 "" "no mapping follows /dev/fb0" capture "$c" -- "$addr" "$out"
expect no-framebuffer-mapping-leaves-no-file gone
run probe-without-framebuffer-mapping 1 "" "the UI process maps no /dev/fb0" capture "$c" -- --probe "$addr"
# /dev/fb0 as the last mapping: nothing follows it, so there is nothing to capture (never the device mapping itself).
c=$work/fblast
fb_last=$(printf '%s\n' '00010000-00020000 r-xp 00000000 b3:02 1234       /usr/bin/xochitl' \
  '00400000-00500000 rw-s 00000000 00:06 77         /dev/fb0')
tablet "$c/tablet" "$fb_last"
run framebuffer-mapping-last 1 "" "no mapping follows /dev/fb0" capture "$c" -- "$addr" "$out"
expect framebuffer-mapping-last-leaves-no-file gone
# The probe shows the fb0 line once and says nothing follows it (M1).
run probe-framebuffer-mapping-last 1 '2: 00400000-00500000 rw-s 00000000 00:06 77         /dev/fb0' \
  "nothing follows the /dev/fb0 mapping" capture "$c" -- --probe "$addr"

exit "$fail"
