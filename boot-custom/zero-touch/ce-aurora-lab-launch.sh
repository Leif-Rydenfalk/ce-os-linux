#!/usr/bin/env bash
# [neon] 24/7 Thermal-Safe (<68C CPU) Aurora-R1 + Qwen4 Algorithmic Trading Rule Lab launcher
# Designed to auto-run on ce-os Lenovo laptops (15-31 GB RAM) as soon as they wake.
set -euo pipefail

MAX_TEMP_C="${AURORA_MAX_TEMP_C:-68.0}"
EMBARGO_DAYS="${AURORA_EMBARGO_DAYS:-180}"
SLIPPAGE_BPS="${AURORA_SLIPPAGE_BPS:-5.0}"
COOLDOWN_SECS="${AURORA_COOLDOWN_SECS:-60}"
DATA_DIR="${AURORA_DATA_DIR:-/var/lib/ce-os/aurora-lab}"
if [[ ! -w "$(dirname "$DATA_DIR")" && ! -w "$DATA_DIR" ]]; then
  DATA_DIR="${HOME}/.local/state/ce-os/aurora-lab"
fi
mkdir -p "$DATA_DIR/reports"

find_oracle_bin() {
  for cand in \
    "${MARKET_ORACLE_BIN:-}" \
    "/usr/local/bin/market-oracle" \
    "${HOME}/dev/market-oracle/target/release/market-oracle" \
    "$(command -v market-oracle 2>/dev/null || true)"; do
    if [[ -n "$cand" && -x "$cand" ]]; then
      echo "$cand"
      return 0
    fi
  done
  return 1
}

find_aurora_scripts_dir() {
  for cand in \
    "${AURORA_SCRIPTS_DIR:-}" \
    "/opt/ce-os/market-oracle/scripts/aurora" \
    "${HOME}/dev/market-oracle/scripts/aurora"; do
    if [[ -n "$cand" && -d "$cand" ]]; then
      echo "$cand"
      return 0
    fi
  done
  return 1
}

ORACLE_BIN="$(find_oracle_bin || true)"
if [[ -z "$ORACLE_BIN" ]]; then
  echo "[ce-aurora-lab] ERROR: market-oracle binary not found." >&2
  exit 1
fi

# Strict thermal gate via ce-thermald before launching any inference server
if command -v ce-thermald >/dev/null 2>&1 || [[ -x "${HOME}/.local/bin/ce-thermald" ]]; then
  TD_BIN="$(command -v ce-thermald 2>/dev/null || echo "${HOME}/.local/bin/ce-thermald")"
  ADMIT="$(timeout 3 "$TD_BIN" probe 2>/dev/null | python3 -c 'import sys,json; j=json.load(sys.stdin); print("0" if j.get("admit_compute") is False else "1")' 2>/dev/null || echo 1)"
  if [[ "$ADMIT" == "0" ]]; then
    echo "[ce-aurora-lab] ce-thermald denied compute admission; backing off." >&2
    exit 75
  fi
fi

# Optionally start self-hosted Aurora-R1 (Inkling-2-Mini GGUF + 61.8MB Aurora-R1 LoRA) on loopback
# when this laptop has >= 14 GiB RAM and no Aurora server is already running.
AURORA_PID=""
AURORA_OWNED_URL=""
cleanup() {
  if [[ -n "$AURORA_PID" ]]; then
    kill "$AURORA_PID" 2>/dev/null || true
    wait "$AURORA_PID" 2>/dev/null || true
  fi
  if [[ -n "$AURORA_OWNED_URL" ]]; then
    rm -f /run/ce-os/aurora-r1.url "${HOME}/.local/state/aurora-r1/endpoint.url" 2>/dev/null || true
  fi
}
trap cleanup EXIT INT TERM

AURORA_URL="${AURORA_LOCAL_URL:-}"
if [[ -z "$AURORA_URL" ]]; then
  for ep in "/run/ce-os/aurora-r1.url" "${HOME}/.local/state/aurora-r1/endpoint.url"; do
    if [[ -r "$ep" ]]; then
      AURORA_URL="$(tr -d '\r\n' < "$ep")"
      break
    fi
  done
fi

# Probe any cached/pre-configured AURORA_URL so a stale dead port does not prevent fresh launch
if [[ -n "$AURORA_URL" ]]; then
  if ! curl -fsS --max-time 2 "${AURORA_URL%/}/health" >/dev/null 2>&1; then
    echo "[ce-aurora-lab] Cached AURORA_URL (${AURORA_URL}) unreachable; clearing stale endpoint." >&2
    AURORA_URL=""
  fi
fi

SCRIPTS_DIR="$(find_aurora_scripts_dir || true)"
RAM_GIB="$(awk '/MemTotal:/ { printf "%d", $2 / 1048576 }' /proc/meminfo 2>/dev/null || echo 0)"
BUNDLE_DIR="${AURORA_BUNDLE_DIR:-${HOME}/.local/share/models/aurora-r1}"
if [[ ! -f "${BUNDLE_DIR}/aurora-r1-lora-f16.gguf" && -f "/var/lib/ce-os/models/aurora-r1/aurora-r1-lora-f16.gguf" ]]; then
  BUNDLE_DIR="/var/lib/ce-os/models/aurora-r1"
fi

if [[ -z "$AURORA_URL" && -n "$SCRIPTS_DIR" && "$RAM_GIB" -ge 14 ]]; then
  if [[ ! -f "${BUNDLE_DIR}/aurora-r1-lora-f16.gguf" && -x "${SCRIPTS_DIR}/prepare_aurora_bundle.sh" ]]; then
    echo "[ce-aurora-lab] Preparing self-hosted Aurora-R1 GGUF/LoRA bundle for ${RAM_GIB}GiB laptop..."
    "${SCRIPTS_DIR}/prepare_aurora_bundle.sh" --dir "$BUNDLE_DIR" || true
  fi
  if [[ -f "${BUNDLE_DIR}/aurora-r1-lora-f16.gguf" && -x "${SCRIPTS_DIR}/run_aurora_server.sh" ]]; then
    # Pick a free ephemeral loopback port so no hardcoded port collisions ever occur
    FREE_PORT="$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1]); s.close()')"
    "${SCRIPTS_DIR}/run_aurora_server.sh" \
      --dir "$BUNDLE_DIR" \
      --port "$FREE_PORT" \
      --max-temp-c "$MAX_TEMP_C" \
      >"${DATA_DIR}/aurora-server.log" 2>&1 &
    AURORA_PID="$!"
    for _ in $(seq 1 30); do
      if curl -fsS --max-time 2 "http://127.0.0.1:${FREE_PORT}/health" >/dev/null 2>&1; then
        AURORA_URL="http://127.0.0.1:${FREE_PORT}"
        AURORA_OWNED_URL="$AURORA_URL"
        mkdir -p /run/ce-os 2>/dev/null || true
        printf '%s\n' "$AURORA_URL" > /run/ce-os/aurora-r1.url 2>/dev/null || true
        break
      fi
      sleep 1
    done
  fi
fi

QWEN4_URL="${QWEN4_LOCAL_URL:-}"
if [[ -z "$QWEN4_URL" && -r "/run/ce-os/qwen4.url" ]]; then
  QWEN4_URL="$(tr -d '\r\n' < "/run/ce-os/qwen4.url")"
fi

CMD=(
  "$ORACLE_BIN" aurora-lab
  --daemon
  --embargo-days "$EMBARGO_DAYS"
  --slippage-bps "$SLIPPAGE_BPS"
  --max-temp-c "$MAX_TEMP_C"
  --cooldown-secs "$COOLDOWN_SECS"
)
if [[ -n "$AURORA_URL" ]]; then
  CMD+=(--aurora-url "$AURORA_URL")
fi
if [[ -n "$QWEN4_URL" ]]; then
  CMD+=(--qwen4-url "$QWEN4_URL")
fi

echo "[ce-aurora-lab] Starting 24/7 lab in ${DATA_DIR}: ${CMD[*]}"
cd "$DATA_DIR"
"${CMD[@]}"
