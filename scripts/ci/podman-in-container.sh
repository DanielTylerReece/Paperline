#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Configures rootful podman inside a privileged GitHub Actions job container, so pl-testkit can start the pinned
# rmfakecloud container next to a Qt job (phase E's end-gate smoke; phase F's scenario, canary, network-policy and
# end-to-end jobs). CI only: refuses to run outside GitHub Actions or as a non-root user.
#   scripts/ci/podman-in-container.sh              configures podman, pulls the pinned image, prints
#                                                  "podman-in-container: ready"
#   scripts/ci/podman-in-container.sh --diagnose   a failed job's last step (`if: failure()`): podman's state, the kept
#                                                  log of every container the job ran (pl-testkit removes its
#                                                  containers when a test ends), the cgroup and network setup
# The containers.conf drop-in follows podman's own podman-in-a-container image (containers/image_build,
# podman/containers.conf); each line says why it is there. vfs storage: overlay on the job container's overlay is not
# available. The image is the one pl-testkit pins (cloud::IMAGE), read from its source as scripts/protocol-tests.sh
# does, so the two cannot drift; it is pulled here as that script pulls it (three tries, each with a deadline).
set -euo pipefail
[[ "${GITHUB_ACTIONS:-}" == true && "$(id -u)" == 0 ]] || { echo "podman-in-container: CI containers only" >&2; exit 2; }
logs=/var/log/paperline-ci-containers

if [[ ${1:-} == --diagnose ]]; then
  # show TITLE COMMAND...: prints COMMAND's output under TITLE; a failing command is reported, never fatal (this step
  # runs because something already failed, and prints what it can).
  show() {
    echo "== $1"
    shift
    "$@" 2>&1 < /dev/null || echo "(exit $?)"
  }
  show "storage configs podman may read" sh -c 'for f in /etc/containers/storage.conf /usr/share/containers/storage.conf "$HOME/.config/containers/storage.conf" "${XDG_CONFIG_HOME:-/nonexistent}/containers/storage.conf"; do [ -f "$f" ] && { echo "--- $f"; cat "$f"; }; done; echo "--- CONTAINERS_STORAGE_CONF=${CONTAINERS_STORAGE_CONF-unset} HOME=$HOME"; ls -la /etc/containers /etc/containers/storage.conf.d 2>&1'
  show "podman storage debug" sh -c 'podman --log-level=debug info 2>&1 | grep -i -E "storage|graph|driver|config" | head -40'
  show "filesystem of /var/lib/containers" sh -c 'mkdir -p /var/lib/containers && stat -f -c %T /var/lib/containers'
  show "podman info" podman info
  show "containers" podman ps --all
  show "container events (names, exit codes)" podman events --stream=false
  show "networks" podman network ls
  shopt -s nullglob
  kept=("$logs"/*/ctr.log)
  shopt -u nullglob
  if ((${#kept[@]} == 0)); then echo "== no container logs kept"; fi
  for f in "${kept[@]}"; do
    id=${f#"$logs"/}
    show "log of container ${id%/ctr.log} (last 200 lines)" tail -n 200 "$f"
  done
  show "cgroup of this step" cat /proc/self/cgroup
  show "cgroup controllers: available, enabled below the namespace root" \
    cat /sys/fs/cgroup/cgroup.controllers /sys/fs/cgroup/cgroup.subtree_control
  show "nftables" nft list ruleset
  show "route_localnet (loopback publishing through a bridge)" grep -H . /proc/sys/net/ipv4/conf/*/route_localnet
  exit 0
fi

root=$(cd "$(dirname "$0")/../.." && pwd)
image=$(sed -n 's/^pub const IMAGE: &str = "\([^"]*\)";$/\1/p' "$root/crates/pl-testkit/src/cloud.rs")
if ! [[ "$image" =~ ^docker\.io/ddvk/rmfakecloud:[0-9.]+@sha256:[0-9a-f]{64}$ ]]; then
  echo "podman-in-container: cannot read the pinned image (pl_testkit::cloud::IMAGE)" >&2
  exit 2
fi
mkdir -p /etc/containers/containers.conf.d "$logs"
# Unquoted: $logs is expanded. No backticks or other $ in this text.
cat > /etc/containers/containers.conf.d/50-paperline-ci.conf <<EOF
[containers]
# No cgroup per container: every step's processes sit in the root cgroup of the job container's cgroup namespace,
# and cgroup v2 enables no controller below a cgroup that holds processes, so crun could not apply podman's default
# pids limit ("cgroup.subtree_control: Device or resource busy"). pl-testkit sets no resource limit.
cgroups = "disabled"
# Containers stay in the job container's cgroup namespace: with cgroups disabled they have no cgroup of their own to
# root a private namespace at.
cgroupns = "host"
# File logs: there is no journald here, and FakeCloud::server_log reads podman logs.
log_driver = "k8s-file"
# Each container logs to <log_path>/<container id>/ctr.log, which podman rm leaves in place, so --diagnose can print
# the log of a server container pl-testkit already removed.
log_path = "$logs"
# Not copied from podman's podman-in-a-container image: netns = "host". pl-testkit publishes the server on
# 127.0.0.1:<port>, which host networking would ignore.
[engine]
# No systemd in the job container: cgroups through the filesystem, events to a file.
cgroup_manager = "cgroupfs"
events_logger = "file"
EOF
cat > /etc/containers/storage.conf <<'EOF'
[storage]
driver = "vfs"
runroot = "/run/containers/storage"
graphroot = "/var/lib/containers/storage"
EOF
# Read whole, then compared: `podman info | grep -q` could end podman with SIGPIPE, which pipefail reports.
info=$(podman info --format '{{.Host.CgroupManager}} {{.Store.GraphDriverName}}')
# vfs as configured above, or overlay if podman 6 does not read this storage.conf: e2e.yml mounts a volume at
# /var/lib/containers, so overlay is not stacked on the job container's overlayfs either way.
if [[ "$info" != "cgroupfs vfs" && "$info" != "cgroupfs overlay" ]]; then
  echo "podman-in-container: podman reports \"$info\", not \"cgroupfs vfs\" or \"cgroupfs overlay\"" >&2
  exit 1
fi
echo "podman-in-container: $info"
# The tests' own first engine call would pull with no deadline, so the image is pulled here, with one.
pulled=0
for attempt in 1 2 3; do
  if timeout 180 podman pull --quiet "$image" > /dev/null; then
    pulled=1
    break
  fi
  echo "podman-in-container: pulling the pinned image failed (attempt $attempt of 3)" >&2
  if ((attempt != 3)); then sleep 10; fi
done
((pulled)) || { echo "podman-in-container: could not pull the pinned image" >&2; exit 1; }
echo "podman-in-container: ready"
