#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Configures rootful podman inside a privileged GitHub Actions job container, so pl-testkit can start the pinned
# rmfakecloud container next to a Qt job (phase E's end-gate smoke; phase F's scenario, canary, network-policy and
# end-to-end jobs). CI only:
# refuses to run outside GitHub Actions or as a non-root user. vfs storage (overlay on the job container's overlay
# is not available), cgroupfs and file events (no systemd), k8s-file logs (`podman logs` without journald, which
# FakeCloud::server_log reads). The image is the one pl-testkit pins (cloud::IMAGE), read from its source as
# scripts/protocol-tests.sh does, so the two cannot drift; it is pulled here with a deadline.
set -euo pipefail
[[ "${GITHUB_ACTIONS:-}" == true && "$(id -u)" == 0 ]] || { echo "podman-in-container: CI containers only" >&2; exit 2; }
root=$(cd "$(dirname "$0")/../.." && pwd)
image=$(sed -n 's/^pub const IMAGE: &str = "\([^"]*\)";$/\1/p' "$root/crates/pl-testkit/src/cloud.rs")
if ! [[ "$image" =~ ^docker\.io/ddvk/rmfakecloud:[0-9.]+@sha256:[0-9a-f]{64}$ ]]; then
  echo "podman-in-container: cannot read the pinned image (pl_testkit::cloud::IMAGE)" >&2
  exit 2
fi
mkdir -p /etc/containers/containers.conf.d
cat > /etc/containers/containers.conf.d/50-paperline-ci.conf <<'EOF'
[containers]
log_driver = "k8s-file"
[engine]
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
if [[ "$info" != "cgroupfs vfs" ]]; then
  echo "podman-in-container: podman reports \"$info\", not \"cgroupfs vfs\"" >&2
  exit 1
fi
timeout 600 podman pull --quiet "$image" > /dev/null
echo "podman-in-container: ready"
