#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Tests for scripts/validation/tablet-facts.sh (Task F6). No tablet and no network: a stand-in `ssh` first on PATH
# records its arguments and runs the remote script (its last argument) with `sh -c` in a fake tablet tree, its leading
# `cd /` replaced by `cd "$FAKE_ROOT"`, with the host's GNU tools or, with STUB_FLAVOUR=busybox, stand-ins for BusyBox
# `find`, `du` and `sha256sum` (one `busybox` program behind three links, answering --version with its banner).
# Covered: the exact output with GNU tools and with BusyBox (implementations, the sha256sum form of a backslash name,
# find -type l, du -sk's separator, /usr/local, mounts); du with a space; /usr/local as a folder, a link, a file; no
# backslash name and no symbolic link anywhere; mount points from a fake proc/mounts at, below and beside the backup
# roots (index CA40), octal-escaped, unreadable; tablet strings cleaned like D3 (index CA51) and a second line of the
# model file never read as a fact; the release unquoted, trimmed, first line only, missing; the model missing; ssh
# failing, a malformed answer and an oversized one (exit 1); usage errors (exit 2, ssh never called); ssh's options; the
# remote script reads only (no redirection but to /dev/null, no writing command), fits Dropbear's 9000-byte command
# limit and passes `shellcheck -s busybox`. Every run's stdout is compared whole, so nothing else (no path, size, name,
# device or address) can appear; stderr is checked too.
# Run: scripts/tests/tablet-facts.test.sh
# shellcheck disable=SC1003 # backslashes inside single quotes are literal on purpose (a tablet file name)
set -euo pipefail
here="$(cd "$(dirname "$0")/.." && pwd)"
script="$here/validation/tablet-facts.sh"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
fail=0
addr=192.0.2.10
pass() { echo "PASS $1"; }
flunk() { echo "FAIL $1: $2"; fail=1; }
expect() { # name, command...: passes when the command succeeds
  local name=$1; shift
  if "$@"; then pass "$name"; else flunk "$name" "check failed: $*"; fi
}
# never_has <file> <grep pattern options>...: the file exists, is not empty and matches none of the patterns.
# shellcheck disable=SC2329 # invoked through expect's "$@"
never_has() { [[ -s $1 ]] && ! grep -q "${@:2}" "$1"; }

stubs="$work/bin"
bb="$work/busybox"
mkdir -p "$stubs" "$bb"
cat >"$stubs/ssh" <<'EOF'
#!/usr/bin/env bash
# Stand-in for OpenSSH: records its arguments, then runs the remote script (its last argument) in the fake tablet.
printf '%s\n' "$@" >"$STUB_LOG.args"
printf '%s' "${!#}" >"$STUB_LOG.cmd"
echo call >>"$STUB_LOG.calls"
if [[ -n ${STUB_SSH_EXIT:-} ]]; then
  echo "ssh: connect to host stand-in port 22: Connection refused" >&2
  exit "$STUB_SSH_EXIT"
fi
if [[ -n ${STUB_SSH_ANSWER+set} ]]; then printf '%s' "$STUB_SSH_ANSWER"; exit 0; fi
if [[ -n ${STUB_SSH_FLOOD:-} ]]; then
  while printf 'model=reMarkable 2.0\n'; do :; done
  exit 0
fi
cmd=${!#}
[[ $cmd == "cd /"* ]] || { echo "stand-in ssh: the remote script does not start with cd /" >&2; exit 97; }
if [[ ${STUB_FLAVOUR:-gnu} == busybox ]]; then PATH="$STUB_BUSYBOX:$PATH"; fi
exec sh -c "cd \"\$FAKE_ROOT\"${cmd#cd /}"
EOF
cat >"$bb/busybox" <<'EOF'
#!/usr/bin/env bash
# Stand-in for BusyBox: one program, the applet named by the link it was called through. --version is not an option
# of BusyBox applets: they print the banner and their usage on stderr and fail.
applet=${0##*/}
for arg in "$@"; do
  if [[ $arg == --version ]]; then
    printf 'BusyBox v0.0.0 (synthetic) multi-call binary.\n\nUsage: %s [OPTIONS]\n' "$applet" >&2
    exit 1
  fi
done
case $applet in
  sha256sum)
    [[ ${1-} == -- ]] && shift
    status=0
    for f in "$@"; do
      if [[ -f $f && -r $f ]]; then sum=$("$STUB_REAL_SHA" <"$f"); printf '%s  %s\n' "${sum%% *}" "$f"; else status=1; fi
    done
    exit "$status" ;;
  du)
    if [[ -n ${STUB_DU_SPACE:-} ]]; then out=$("$STUB_REAL_DU" "$@"); printf '%s\n' "${out//$'\t'/ }"; else exec "$STUB_REAL_DU" "$@"; fi ;;
  find) exec "$STUB_REAL_FIND" "$@" ;;
  *) echo "busybox stand-in: no applet $applet" >&2; exit 127 ;;
esac
EOF
chmod +x "$stubs/ssh" "$bb/busybox"
for applet in sha256sum du find; do ln -s busybox "$bb/$applet"; done
real_sha="$(command -v sha256sum)" real_du="$(command -v du)" real_find="$(command -v find)"

# tablet <root>: a fake tablet tree: model file, os-release, a symbolic link under etc, a systemd unit whose name holds
# a backslash (systemd escapes '-' as \x2d), no /usr/local, and a proc/mounts whose mount points (a separate /home
# included, as on a reMarkable 2) lie neither at nor below a backup root.
tablet() {
  local root=$1
  mkdir -p "$root/sys/devices/soc0" "$root/etc/systemd/system" "$root/home/root/.local/share/remarkable/xochitl" \
    "$root/proc"
  printf '%s\n' '/dev/root / ext4 rw,relatime 0 0' 'devtmpfs /dev devtmpfs rw,relatime 0 0' \
    'proc /proc proc rw,relatime 0 0' '/dev/mmcblk0p4 /home ext4 rw,relatime 0 0' \
    'tmpfs /var/volatile tmpfs rw,relatime 0 0' 'tmpfs /run tmpfs rw,nosuid,nodev 0 0' >"$root/proc/mounts"
  printf 'reMarkable 2.0\n' >"$root/sys/devices/soc0/machine"
  printf 'NAME="Synthetic"\nIMG_VERSION="3.99.0.1"\nVERSION_ID=0\n' >"$root/etc/os-release"
  ln -s ../usr/share/zoneinfo/UTC "$root/etc/localtime"
  printf '[Unit]\n' >"$root"'/etc/systemd/system/dev-a\x2db.swap'
  printf 'synthetic\n' >"$root/home/root/.local/share/remarkable/xochitl/doc.metadata"
}
# facts <case-dir> [<VAR=value>...] -- [<argument>...]: the script with the stand-ins first on PATH and the fake
# tablet <case-dir>/tablet; the stand-in ssh logs to <case-dir>/ssh.{args,cmd,calls}.
# shellcheck disable=SC2329 # invoked through run's "$@"
facts() {
  local dir=$1 envs=()
  shift
  while [[ $1 != -- ]]; do envs+=("$1"); shift; done
  shift
  env PATH="$stubs:$PATH" STUB_LOG="$dir/ssh" STUB_BUSYBOX="$bb" STUB_REAL_SHA="$real_sha" STUB_REAL_DU="$real_du" \
    STUB_REAL_FIND="$real_find" FAKE_ROOT="$dir/tablet" "${envs[@]}" "$script" "$@"
}
# run <name> <want-exit> <want-stdout> <stderr-fragment> <command>...: stdout must equal <want-stdout> exactly; stderr
# must hold the fragment and no address, path or size.
run() {
  local name=$1 want=$2 want_out=$3 fragment=$4 out err status
  shift 4
  out=$("$@" 2>"$work/stderr") && status=0 || status=$?
  err=$(<"$work/stderr")
  if [[ $status != "$want" || $out != "$want_out" || $err != *"$fragment"* ]]; then
    flunk "$name" "exit $status (want $want), stdout [$out] (want [$want_out]), stderr [$err]"
  elif [[ $err == *"$addr"* || $err == *etc/* || $err == *home/* || $err == *sys/* || $err =~ [0-9]+$'\t' ]]; then
    flunk "$name" "stderr shows an address, a path or a size: [$err]"
  else
    pass "$name"
  fi
}
# want <line>... with "key=value" overrides of the GNU defaults: the expected output.
want() {
  local -A v=([model]="reMarkable 2.0" [software]="3.99.0.1" [find]=findutils [type_l]=works [du]=coreutils [sep]=tab
    [sha]=coreutils [backslash]="escaped (GNU form)" [local]=absent [mounts]=none)
  local pair
  for pair in "$@"; do v[${pair%%=*}]=${pair#*=}; done
  printf '%s\n' "model: ${v[model]}" "software: ${v[software]}" "find: ${v[find]}" "find -type l: ${v[type_l]}" \
    "du: ${v[du]}" "du -sk separator: ${v[sep]}" "sha256sum: ${v[sha]}" \
    "sha256sum with a backslash name: ${v[backslash]}" "/usr/local: ${v[local]}" \
    "mounts under the backup roots: ${v[mounts]}"
}
# mounts <root> <mount point>...: proc/mounts of the fake tablet with one extra line per mount point.
mounts() {
  local root=$1 point text
  shift
  text=$(<"$root/proc/mounts")
  for point in "$@"; do text+=$'\n'"/dev/synthetic $point ext4 rw,relatime 0 0"; done
  printf '%s\n' "$text" >"$root/proc/mounts"
}
busybox=(find=BusyBox du=BusyBox sha=BusyBox "backslash=raw (BusyBox form)")

c=$work/gnu
tablet "$c/tablet"
run gnu-tools 0 "$(want)" "" facts "$c" -- "$addr"
expect ssh-called-once [ "$(wc -l <"$c/ssh.calls")" -eq 1 ]
expect ssh-destination-is-root-at-the-address grep -qx "root@$addr" "$c/ssh.args"
expect ssh-allows-a-password-prompt grep -qx "BatchMode=no" "$c/ssh.args"
expect ssh-requests-no-terminal grep -qx -- "-T" "$c/ssh.args"
expect ssh-forwards-no-agent grep -qx "ForwardAgent=no" "$c/ssh.args"
expect ssh-runs-no-configured-command grep -qx "RemoteCommand=none" "$c/ssh.args"
expect ssh-runs-no-local-command grep -qx "PermitLocalCommand=no" "$c/ssh.args"
expect ssh-asks-about-unknown-host-keys grep -qx "StrictHostKeyChecking=ask" "$c/ssh.args"
expect ssh-opens-no-master-connection grep -qx "ControlMaster=no" "$c/ssh.args"
expect ssh-uses-no-shared-connection grep -qx "ControlPath=none" "$c/ssh.args"
expect ssh-gives-up-on-a-silent-tablet grep -qx "ServerAliveInterval=15" "$c/ssh.args"
expect ssh-gives-up-after-three-silent-probes grep -qx "ServerAliveCountMax=3" "$c/ssh.args"
# Dropbear refuses a command over 9000 bytes.
expect remote-script-fits-dropbear [ "$(LC_ALL=C wc -c <"$c/ssh.cmd")" -le 8000 ]
# Read-only: every '>' belongs to a 2>/dev/null or 2>&1, and no command that writes, deletes, moves or installs.
sed -e 's#2>/dev/null##g' -e 's#2>&1##g' "$c/ssh.cmd" >"$c/redirects" 2>/dev/null || true
expect remote-script-redirects-only-to-dev-null never_has "$c/redirects" '>'
expect remote-script-runs-no-writing-command never_has "$c/ssh.cmd" -wE \
  'rm|rmdir|mv|cp|dd|tee|touch|mkdir|mknod|mkfifo|chmod|chown|chgrp|ln|truncate|install|mount|umount|sync|kill|reboot|poweroff|halt|shutdown|systemctl|opkg|wget|curl|nc|tar|gzip|scp|sftp|ssh|xargs|eval|exec'
expect remote-script-edits-nothing-in-place never_has "$c/ssh.cmd" -E 'sed[[:space:]]+(-[a-z]*i|--in-place)'
if command -v shellcheck >/dev/null 2>&1; then
  expect remote-script-is-busybox-sh shellcheck -s busybox "$c/ssh.cmd"
else
  echo "SKIP remote-script-is-busybox-sh (shellcheck is not installed)"
fi

c=$work/busybox-tools
tablet "$c/tablet"
run busybox-tools 0 "$(want "${busybox[@]}")" "" facts "$c" STUB_FLAVOUR=busybox -- "$addr"
run busybox-du-with-a-space 0 "$(want "${busybox[@]}" sep=space)" "" \
  facts "$c" STUB_FLAVOUR=busybox STUB_DU_SPACE=1 -- "$addr"

c=$work/usr-local
tablet "$c/tablet"
mkdir -p "$c/tablet/usr/local/share"
run usr-local-folder 0 "$(want local=present)" "" facts "$c" -- "$addr"
rm -r "$c/tablet/usr/local"
mkdir -p "$c/tablet/opt/local"
ln -s ../opt/local "$c/tablet/usr/local"
run usr-local-link 0 "$(want "local=present, a symbolic link")" "" facts "$c" -- "$addr"
rm "$c/tablet/usr/local"
printf 'x\n' >"$c/tablet/usr/local"
run usr-local-file 0 "$(want "local=present, not a folder")" "" facts "$c" -- "$addr"

# CA40: a file system mounted at or below a backup root would be walked by D4's find and du.
mount_case=0
# mount_case <expected word> <mount point>...: a fresh fake tablet with those extra mount points.
mount_case() {
  local word=$1 c
  shift
  mount_case=$((mount_case + 1))
  c=$work/mounts-$mount_case
  tablet "$c/tablet"
  mounts "$c/tablet" "$@"
  run "mounts-[$*]" 0 "$(want "mounts=$word")" "" facts "$c" -- "$addr"
}
mount_case "below a root" /home/root/.local/share/remarkable/xochitl/cards
mount_case "below a root" /usr/local/share
mount_case "below a root" '/etc/with\040space'
mount_case "at a root" /etc
mount_case "at a root" /usr/local
mount_case "at a root" /home/root
mount_case "below a root" /etc /home/root/x
mount_case "below a root" /home/root/x /etc
mount_case none /etcetera /home/rootfs /usr/localx /usr /home/roo '/etc\040x' /media/etc /var/lib/uboot
c=$work/mounts-unreadable
tablet "$c/tablet"
rm "$c/tablet/proc/mounts"
run mounts-unreadable 0 "$(want mounts=error)" "" facts "$c" -- "$addr"

c=$work/bare
tablet "$c/tablet"
rm "$c/tablet"/etc/systemd/system/* "$c/tablet/etc/localtime"
run nothing-to-observe 0 "$(want "type_l=no output" "backslash=not observed (no file name with a backslash found)")" "" \
  facts "$c" -- "$addr"
mkdir -p "$c/tablet/usr/local/lib"
printf 'x\n' >"$c/tablet"'/usr/local/lib/back\slash'
run backslash-name-under-usr-local 0 "$(want local=present "type_l=no output")" "" facts "$c" -- "$addr"

c=$work/strings
tablet "$c/tablet"
printf 'reMarkable\033[2J 2.0\a\nsha256sum=gnu\n' >"$c/tablet/sys/devices/soc0/machine"
run model-cleaned-and-one-line 0 "$(want "${busybox[@]}" "model=reMarkable2J 2.0")" "" \
  facts "$c" STUB_FLAVOUR=busybox -- "$addr"
printf '  %s  \n' "$(printf 'x%.0s' $(seq 1 100))" >"$c/tablet/sys/devices/soc0/machine"
run model-cut-at-64 0 "$(want "model=$(printf 'x%.0s' $(seq 1 64))")" "" facts "$c" -- "$addr"
rm "$c/tablet/sys/devices/soc0/machine"
run model-missing 0 "$(want model=unknown)" "" facts "$c" -- "$addr"
printf 'IMG_VERSION='"'"'3.99.0.1'"'"'\n' >"$c/tablet/etc/os-release"
run release-single-quoted 0 "$(want model=unknown)" "" facts "$c" -- "$addr"
printf 'IMG_VERSION=  "3.99.0.1"  \r\nIMG_VERSION=9.9\n' >"$c/tablet/etc/os-release"
run release-trimmed-first-line 0 "$(want model=unknown)" "" facts "$c" -- "$addr"
printf 'IMG_VERSION="3.99<b>.0.1;rm"\n' >"$c/tablet/etc/os-release"
run release-cleaned 0 "$(want model=unknown software=3.99b.0.1rm)" "" facts "$c" -- "$addr"
printf 'NAME=Synthetic\n' >"$c/tablet/etc/os-release"
run release-missing 0 "$(want model=unknown software=unknown)" "" facts "$c" -- "$addr"

c=$work/failures
tablet "$c/tablet"
run ssh-fails 1 "" "the ssh command failed" facts "$c" STUB_SSH_EXIT=255 -- "$addr"
run malformed-answer 1 "$(want model=unknown software=unknown find=unknown type_l=unknown du=other sep=unknown \
  sha=unknown backslash=unknown local=unknown mounts=unknown)" "incomplete or malformed" facts "$c" "STUB_SSH_ANSWER=garbage
du=other" -- "$addr"
run unknown-word-in-answer 1 "$(want du=unknown)" "incomplete or malformed" \
  facts "$c" "STUB_SSH_ANSWER=$(printf 'model=reMarkable 2.0\nsoftware="3.99.0.1"\nfind=gnu\nfind_type_l=works\ndu=gnu --version\ndu_sep=tab\nsha256sum=gnu\nbackslash=escaped\nusr_local=absent\nmounts=none\n')" \
  -- "$addr"
run oversized-answer 1 "" "too large" facts "$c" STUB_SSH_FLOOD=1 -- "$addr"

c=$work/usage
tablet "$c/tablet"
run usage-no-arguments 2 "" "usage:" facts "$c" --
run usage-two-arguments 2 "" "usage:" facts "$c" -- "$addr" extra
# shellcheck disable=SC2016 # the addresses hold shell syntax on purpose
for bad in '' '-oProxyCommand=touch pwned' 'a;b' 'root@x' 'x y' '$(id)' '[::1]' $'x\ny'; do
  run "usage-address-[${bad//$'\n'/\\n}]" 2 "" "usage:" facts "$c" -- "$bad"
done
expect usage-never-calls-ssh test ! -e "$c/ssh.calls"
expect nothing-executed-from-arguments test -z "$(find "$work" "$here" -name 'pwned*' -print -quit)"

exit "$fail"
