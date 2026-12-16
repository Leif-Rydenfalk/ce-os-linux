#!/usr/bin/env bash
# [neon] Configure AMD amdgpu + amdkfd (/dev/kfd) + Mesa RADV render nodes for ce-os .cell sandboxes
# author: neon

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
MODPROBE_SRC="${SCRIPT_DIR}/modprobe-ce-amdgpu.conf"
UDEV_RULE="/etc/udev/rules.d/70-ce-amdgpu-kfd.rules"

log() {
  printf '[neon][amdgpu-kfd] %s\n' "$*"
}

if [[ "$(uname -s)" != "Linux" ]]; then
  log "Skipping AMD KFD udev/modprobe setup on non-Linux host ($(uname -s))."
  exit 0
fi

if [[ -f "${MODPROBE_SRC}" ]]; then
  install -m 0644 "${MODPROBE_SRC}" /etc/modprobe.d/ce-amdgpu.conf
  log "Installed /etc/modprobe.d/ce-amdgpu.conf"
fi

# Dedicated group for capability-gated ce-os GPU lease sandboxes
if ! getent group ce-gpu >/dev/null 2>&1; then
  groupadd --system ce-gpu || true
fi

cat > "${UDEV_RULE}" <<'EOF'
# [neon] ce-os AMD KFD & DRM render node permissions for isolated .cell cgroup leases
# author: neon
KERNEL=="kfd", SUBSYSTEM=="kfd", GROUP="render", MODE="0660", TAG+="uaccess"
SUBSYSTEM=="drm", KERNEL=="renderD*", GROUP="render", MODE="0660", TAG+="uaccess"
SUBSYSTEM=="drm", KERNEL=="card*", GROUP="video", MODE="0660"
EOF
log "Installed ${UDEV_RULE}"

if command -v udevadm >/dev/null 2>&1; then
  udevadm control --reload-rules || true
  udevadm trigger --subsystem-match=kfd --subsystem-match=drm || true
fi

if [[ -e /dev/kfd ]]; then
  log "Verified /dev/kfd present; topology nodes:"
  ls -1 /sys/class/kfd/kfd/topology/nodes/ 2>/dev/null || true
else
  log "Notice: /dev/kfd not present on this host (no AMD GPU or amdkfd not loaded)."
fi
