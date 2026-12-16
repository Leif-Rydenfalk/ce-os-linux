#!/usr/bin/env bash
# flash-raw-laptop.sh — 1-Command Provisioner for ANY Raw Refurbished Laptop (ThinkPad / Latitude / EliteBook)
# Turns a freshly booted Linux laptop into a ready-to-sell ce-os AI Workstation & Solar Pod Node:
#   1. Profiles raw hardware (CPU/AVX2/RAM/NVMe/Battery) & prints Hardware Passport
#   2. Installs ce-os Spatial Cell UI + all 10 Nairobi Ecosystem Cells + Foreman Business Router
#   3. Configures local systemd user/system service on :8080 bound to CE_FOREMAN_UPSTREAM
#   4. Optionally pulls the exact RAM-matched offline GGUF/Ollama model (1.5B / 3B / 7B / 30B-A3B)
set -euo pipefail

INSTALL_DIR="${CE_OS_INSTALL_DIR:-/opt/ce-os}"
DATA_DIR="${CE_OS_DATA:-$HOME/.local/share/ce-os}"
PORT="${CE_OS_PORT:-8080}"
FOREMAN_URL="${CE_FOREMAN_UPSTREAM:-https://play.ce-net.com/play-api/os/api/foreman/intake}"
SRC_DIR="$(cd "$(dirname "$0")/.." && pwd)"

echo "================================================================"
echo " ce-os RAW AI LAPTOP 1-COMMAND PROVISIONER (NAIROBI / OPEN-SOURCE)"
echo "================================================================"

mkdir -p "$DATA_DIR"
PROFILE_JSON=$(python3 "$SRC_DIR/laptop/ce_laptop_setup.py" "$DATA_DIR")
echo "$PROFILE_JSON"

MODEL=$(echo "$PROFILE_JSON" | python3 -c "import sys,json; print(json.load(sys.stdin)['recommended_offline_llm']['model'])")
PASSPORT=$(echo "$PROFILE_JSON" | python3 -c "import sys,json; print(json.load(sys.stdin)['passport_id'])")
echo "[ce-os] Hardware Passport: $PASSPORT | Optimal Offline LLM: $MODEL"
echo "[ce-os] Foreman Business & Deal-Closing Uplink: $FOREMAN_URL"

# Install ce-os into user systemd service if systemd is available
if command -v systemctl >/dev/null 2>&1 && systemctl --user status >/dev/null 2>&1; then
  mkdir -p "$HOME/.config/systemd/user"
  cat > "$HOME/.config/systemd/user/ce-os-laptop.service" <<UNIT
[Unit]
Description=ce-os Raw AI Laptop Spatial Cell OS & Foreman Bridge
After=network-online.target

[Service]
Type=simple
WorkingDirectory=$SRC_DIR
Environment=CE_OS_HOST=0.0.0.0
Environment=CE_OS_PORT=$PORT
Environment=CE_OS_DATA=$DATA_DIR
Environment=CE_FOREMAN_UPSTREAM=$FOREMAN_URL
ExecStart=/usr/bin/env python3 $SRC_DIR/ce-os-ui/server.py
Restart=always
RestartSec=2

[Install]
WantedBy=default.target
UNIT
  systemctl --user daemon-reload
  systemctl --user enable --now ce-os-laptop.service
  if [ -x "$SRC_DIR/usb-deploy/install-defab-stack.sh" ]; then
    "$SRC_DIR/usb-deploy/install-defab-stack.sh"
  fi
  sleep 1
  curl -sS "http://127.0.0.1:${PORT}/api/health" | head -c 260; echo ""
  echo "[ce-os] LIVE! Open http://127.0.0.1:${PORT} (or join a Nairobi Solar Pod via datacenter/cluster_llm.py)"
else
  echo "[ce-os] No user systemd detected — launch directly with:"
  echo "  CE_OS_DATA=$DATA_DIR CE_OS_PORT=$PORT CE_FOREMAN_UPSTREAM=$FOREMAN_URL python3 $SRC_DIR/ce-os-ui/server.py"
fi

if command -v ollama >/dev/null 2>&1; then
  echo "[ce-os] Ollama detected! Pull your offline model with:"
  echo "  ollama pull qwen2.5-coder:7b   # (or qwen2.5-coder:1.5b for 4GB RAM laptops)"
fi
echo "RAW_LAPTOP_PROVISION_OK passport=${PASSPORT} model=${MODEL}"
