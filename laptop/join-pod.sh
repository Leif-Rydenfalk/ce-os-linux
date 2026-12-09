#!/usr/bin/env bash
# join-pod.sh — 1-Command Script for ANY Refurbished Laptop to Join a Nairobi Solar Micro-Datacenter Pod!
# Registers the laptop with the Pod Coordinator (datacenter/cluster_llm.py) and optionally starts
# the native Rust TCP pipeline worker (ce-pod-node) for low-latency INT8 671B/400B MoE hops.
set -euo pipefail

COORD_URL="${1:-${CE_DC_COORDINATOR_URL:-http://127.0.0.1:8090}}"
WORKER_PORT="${CE_DC_PORT:-8091}"
TCP_PORT="${CE_POD_TCP_PORT:-9101}"
NEXT_STAGE="${CE_POD_NEXT_STAGE:-sink}"
SRC_DIR="$(cd "$(dirname "$0")/.." && pwd)"
MY_IP="$(hostname -I 2>/dev/null | awk '{print $1}' || echo 127.0.0.1)"

echo "[join-pod] Profiling laptop hardware & joining Solar Pod coordinator: $COORD_URL"
python3 "$SRC_DIR/laptop/ce_laptop_setup.py" "${CE_OS_DATA:-$HOME/.local/share/ce-os}" >/dev/null

CE_DC_ROLE=worker \
CE_DC_NODE_ID="$(hostname)" \
CE_DC_PORT="$WORKER_PORT" \
CE_DC_ADVERTISE_URL="http://${MY_IP}:${WORKER_PORT}" \
CE_DC_COORDINATOR_URL="$COORD_URL" \
python3 "$SRC_DIR/datacenter/cluster_llm.py" &
WPID=$!

RUST_BIN="${CE_POD_BIN:-$SRC_DIR/pods/ce-pod-node-rs/target/release/ce-pod-node}"
[ -x "$RUST_BIN" ] || RUST_BIN="$SRC_DIR/pods/ce-pod-node-$(uname -m)"
[ -x "$RUST_BIN" ] || RUST_BIN="$SRC_DIR/pods/ce-pod-node-arm64"
if [ -x "$RUST_BIN" ]; then
  RAM_MB=$(awk '/MemTotal/ {print int($2/1024)}' /proc/meminfo 2>/dev/null || echo 16384)
  echo "[join-pod] Starting zero-config UDP Pod auto-discovery beacon on 0.0.0.0:29950"
  "$RUST_BIN" discover-beacon 0.0.0.0:29950 "$(hostname)" "$TCP_PORT" "$RAM_MB" &
  echo "[join-pod] Starting native Rust INT8 pipeline worker on 0.0.0.0:${TCP_PORT} -> ${NEXT_STAGE}"
  "$RUST_BIN" worker "0.0.0.0:${TCP_PORT}" "$NEXT_STAGE" sink &
  echo "[join-pod] Exposing OpenAI-compatible gateway on http://127.0.0.1:8081 (auto-discovered by ce-os!)"
  "$RUST_BIN" openai-gateway "127.0.0.1:8081" "127.0.0.1:${TCP_PORT}" 5 &
  if [ -n "${CE_POD_GATEWAY_ADDR:-}" ]; then
    echo "[join-pod] Starting 30s live battery/RAM heartbeat loop into Solar Pod gateway: $CE_POD_GATEWAY_ADDR"
    "$RUST_BIN" join-loop "$CE_POD_GATEWAY_ADDR" "$(hostname)" "$MY_IP" "$TCP_PORT" 30 &
  fi
fi

wait "$WPID"
