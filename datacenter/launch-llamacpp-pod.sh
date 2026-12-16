#!/usr/bin/env bash
# launch-llamacpp-pod.sh — Generates & Launches a Real Distributed llama.cpp-rpc Cluster Across
# 4, 20, 100, or 1,000 Refurbished Nairobi Laptops (ThinkPad T480 / Latitude 5400)!
#
# Usage:
#   bash datacenter/launch-llamacpp-pod.sh --dry-run 36 /opt/ce-os/models/DeepSeek-R1-671B-Q4_K_M.gguf
#   bash datacenter/launch-llamacpp-pod.sh --hosts hosts.txt /opt/ce-os/models/Qwen3-235B-A22B-Q4_K_M.gguf
set -euo pipefail

DRY_RUN=0
HOSTS_FILE=""
if [ "${1:-}" = "--dry-run" ]; then
  DRY_RUN=1
  RING_NODES="${2:-36}"
  MODEL_PATH="${3:-/opt/ce-os/models/DeepSeek-R1-671B-Q4_K_M.gguf}"
  SUBNET="${CE_POD_SUBNET:-10.77.50}"
  RPC_LIST=""
  for i in $(seq 1 "$RING_NODES"); do
    ip="${SUBNET}.$((50 + i)):50052"
    RPC_LIST="${RPC_LIST:+${RPC_LIST},}${ip}"
  done
elif [ "${1:-}" = "--hosts" ]; then
  HOSTS_FILE="${2:?Provide hosts file (one IP per line)}"
  MODEL_PATH="${3:?Provide GGUF model path}"
  RPC_LIST=$(awk 'NF && $1 !~ /^#/ {printf "%s%s:50052", sep, $1; sep=","}' "$HOSTS_FILE")
  RING_NODES=$(awk 'NF && $1 !~ /^#/ {c++} END {print c+0}' "$HOSTS_FILE")
elif [ "${1:-}" = "--from-gateway" ]; then
  GW_URL="${2:-http://127.0.0.1:8081}"
  [ "${3:-}" = "--dry-run" ] && DRY_RUN=1
  eval "$(curl -sS "${GW_URL%/}/v1/pod/env-export")"
  RING_NODES="${CE_POD_NODES:-1}"
  RPC_LIST="${CE_POD_LLAMACPP_RPC:-127.0.0.1:50052}"
  MODEL_PATH="/opt/ce-os/models/${CE_POD_RECOMMENDED_MODEL:-Qwen2.5-Coder-7B-Q4_K_M.gguf}"
else
  echo "Usage: $0 --dry-run <ring_nodes> <model.gguf> | --hosts <hosts.txt> <model.gguf> | --from-gateway <url> [--dry-run]" >&2
  exit 2
fi

DRAFT_MODEL="${CE_DRAFT_MODEL:-/opt/ce-os/models/Qwen2.5-3B-Instruct-Q4_K_M.gguf}"
PORT="${CE_LLAMA_PORT:-8081}"
CTX="${CE_LLAMA_CTX:-16384}"

echo "================================================================"
echo " ce-os SOLAR POD — DISTRIBUTED llama.cpp-rpc LAUNCHER"
echo "  Ring Nodes:   ${RING_NODES} refurbished laptops (port 50052)"
echo "  Target GGUF:  ${MODEL_PATH}"
echo "  Spec Draft:   ${DRAFT_MODEL}"
echo "  OpenAI Port:  http://0.0.0.0:${PORT}/v1 (auto-discovered by ce-os!)"
echo "================================================================"
echo ""
echo "# 1. Run on EVERY laptop worker in the Solar Pod:"
echo "rpc-server -H 0.0.0.0 -p 50052 --cache"
echo ""
echo "# 2. Run on the Pod Head / Draft-GPU Anchor node:"
CMD="llama-server --model ${MODEL_PATH} --rpc ${RPC_LIST} --host 0.0.0.0 --port ${PORT} --ctx-size ${CTX} --parallel 4 --cont-batching --flash-attn"
if [ -f "$DRAFT_MODEL" ] || [ "$DRY_RUN" -eq 1 ]; then
  CMD="${CMD} --model-draft ${DRAFT_MODEL} --draft-max 5"
fi
echo "$CMD"

if [ "$DRY_RUN" -eq 1 ]; then
  echo ""
  echo "LLAMACPP_POD_PLAN_PASS ring_nodes=${RING_NODES} port=${PORT}"
  exit 0
fi

if ! command -v llama-server >/dev/null 2>&1; then
  echo "[pod-llama] ERROR: llama-server not found in PATH. Build llama.cpp with -DGGML_RPC=ON first." >&2
  exit 1
fi
exec $CMD
