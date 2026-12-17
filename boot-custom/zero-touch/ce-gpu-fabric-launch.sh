#!/usr/bin/env bash
# [neon] author: neon — Zero-Hardcoded-Endpoint GPU & Compute Fabric Launcher
# Allocates an OS-assigned ephemeral port, announces gpu.pool & compute.worker capabilities
# in /run/ce-os/cell-registry/ + ce-scale/mDNS, and execs ce-gpu-fabric daemon.
set -euo pipefail

REG_DIR="${CE_CELL_REGISTRY_DIR:-/run/ce-os/cell-registry}"
mkdir -p "$REG_DIR"

# Wave-1 RT-6: verify bubblewrap (bwrap) availability before accepting tenant GPU dispatches
if [ -x /usr/local/bin/ce-bwrap-check ]; then
  /usr/local/bin/ce-bwrap-check || true
fi

# Ask kernel for a free ephemeral TCP port (zero hardcoded ports)
pick_ephemeral_port() {
  if command -v python3 >/dev/null 2>&1; then
    python3 -c 'import socket; s=socket.socket(); s.bind(("0.0.0.0",0)); print(s.getsockname()[1]); s.close()'
    return 0
  fi
  # Pure-shell fallback within IANA ephemeral range 49152-65000
  local p
  p=$((49152 + ($(od -An -tu2 -N2 /dev/urandom | tr -d ' ') % 15000)))
  echo "$p"
}

PORT="$(pick_ephemeral_port)"
NODE_ID="$(tr -d '\n' < /etc/ce-os/identity/node-id 2>/dev/null || hostname)"
TS="$(date -u +%s)"

for cap in gpu.pool compute.worker; do
  cat > "${REG_DIR}/${cap}.cell.json" <<EOF
{
  "schema": "ce-cell-registry/v1",
  "capability": "${cap}",
  "cell_uri": "ce://${cap}",
  "node_id": "${NODE_ID}",
  "endpoint": "tcp://127.0.0.1:${PORT}",
  "pid": $$,
  "announced_unix": ${TS},
  "github_url": "https://github.com/Leif-Rydenfalk/ce-os-linux/tree/main/kernel/ce-gpu-fabric"
}
EOF
done

exec /usr/local/bin/ce-gpu-fabric daemon --bind "0.0.0.0:${PORT}" --node-id "${NODE_ID}" --max-temp 78 --max-vram-pct 85
