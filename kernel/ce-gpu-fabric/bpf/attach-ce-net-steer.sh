#!/usr/bin/env bash
# [neon] Load, pin, and attach ce_net_steer.o eBPF programs on ce-os Linux nodes
# author: neon

set -euo pipefail

BPF_DIR="$(cd "$(dirname "$0")" && pwd)"
BPF_OBJ="${BPF_DIR}/ce_net_steer.o"
PIN_DIR="/sys/fs/bpf/ce_gpu_fabric"
CGROUP_SLICE="${CGROUP_SLICE:-/sys/fs/cgroup/ce-cells.slice}"
XDP_IFACE="${XDP_IFACE:-}"

log() {
  printf '[neon][ebpf-steer] %s\n' "$*"
}

if [[ "$(uname -s)" != "Linux" ]]; then
  log "Skipping bpftool attach on non-Linux host ($(uname -s))."
  exit 0
fi

if [[ ! -f "${BPF_OBJ}" ]]; then
  log "Building ${BPF_OBJ}..."
  make -C "${BPF_DIR}"
fi

command -v bpftool >/dev/null 2>&1 || {
  log "ERROR: bpftool not installed (install linux-tools / bpftool package)."
  exit 1
}

mkdir -p "${PIN_DIR}" "${CGROUP_SLICE}"

# Load all programs & pin maps under /sys/fs/bpf/ce_gpu_fabric
bpftool prog loadall "${BPF_OBJ}" "${PIN_DIR}" pinmaps "${PIN_DIR}"
log "Loaded and pinned ce_net_steer programs & maps to ${PIN_DIR}"

# Attach cgroup_skb/egress DSCP steering program to ce-cells.slice
bpftool cgroup attach "${CGROUP_SLICE}" egress pinned "${PIN_DIR}/ce_net_cgroup_egress"
log "Attached cgroup_skb/egress to ${CGROUP_SLICE}"

# Optional XDP ingress attach when XDP_IFACE is provided (e.g. XDP_IFACE=ce0)
if [[ -n "${XDP_IFACE}" ]]; then
  bpftool net attach xdp pinned "${PIN_DIR}/ce_net_xdp_steer" dev "${XDP_IFACE}"
  log "Attached XDP ingress filter to ${XDP_IFACE}"
fi

log "Ready. Inspect telemetry with: bpftool map dump pinned ${PIN_DIR}/ce_steer_stats"
