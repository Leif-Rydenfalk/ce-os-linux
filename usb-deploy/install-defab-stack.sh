#!/usr/bin/env bash
# install-defab-stack.sh — Wires Build 13 resilience drop-ins, app-mesh, and economy-cell
# into either an ISO/disk staging root (--root <dir>) or the current user's systemd session.
set -euo pipefail

SRC_DIR="$(cd "$(dirname "$0")/.." && pwd)"
TARGET_ROOT=""
ENABLE_USER_UNIT=1
ECONOMY_PORT="${CE_ECONOMY_PORT:-18940}"

while [ $# -gt 0 ]; do
  case "$1" in
    --root)
      TARGET_ROOT="$2"
      ENABLE_USER_UNIT=0
      shift 2
      ;;
    --no-enable)
      ENABLE_USER_UNIT=0
      shift
      ;;
    --port)
      ECONOMY_PORT="$2"
      shift 2
      ;;
    *)
      echo "Usage: $0 [--root <staging-rootfs>] [--no-enable] [--port <port>]" >&2
      exit 2
      ;;
  esac
done

if [ -n "$TARGET_ROOT" ]; then
  OPT_DIR="${TARGET_ROOT}/opt/ce-os"
  UNIT_DIR="${TARGET_ROOT}/etc/systemd/user"
  WANTS_DIR="${UNIT_DIR}/default.target.wants"
  EXEC_PREFIX="/opt/ce-os"
  DATA_DIR="%h/.local/state/defab-economy"
  mkdir -p "$OPT_DIR"
  for mod in usb-deploy app-mesh economy-cell; do
    if [ -d "$SRC_DIR/$mod" ]; then
      rm -rf "$OPT_DIR/$mod"
      cp -a "$SRC_DIR/$mod" "$OPT_DIR/$mod"
      find "$OPT_DIR/$mod" -name "__pycache__" -exec rm -rf {} + 2>/dev/null || true
    fi
  done
  chmod +x "$OPT_DIR/usb-deploy/one-boot-verify.py" "$OPT_DIR/usb-deploy/install-defab-stack.sh" \
           "$OPT_DIR/economy-cell/server.py" "$OPT_DIR/app-mesh/verify_50_laptops.py" 2>/dev/null || true
else
  UNIT_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user"
  WANTS_DIR="${UNIT_DIR}/default.target.wants"
  EXEC_PREFIX="$SRC_DIR"
  DATA_DIR="${CE_ECONOMY_DATA:-$HOME/.local/state/defab-economy}"
fi

mkdir -p \
  "$UNIT_DIR/defab-inference.service.d" \
  "$UNIT_DIR/xfconfd.service.d" \
  "$WANTS_DIR"

install -m 0644 \
  "$SRC_DIR/usb-deploy/build13-fixes/defab-inference-ordering.conf" \
  "$UNIT_DIR/defab-inference.service.d/ordering.conf"

install -m 0644 \
  "$SRC_DIR/usb-deploy/build13-fixes/xfce-ready.conf" \
  "$UNIT_DIR/xfconfd.service.d/xdg-env.conf"

cat > "$UNIT_DIR/ce-economy-ledger.service" <<UNIT
[Unit]
Description=Defab CE-OS Capability-Gated Compute Economy Ledger (.cell reference service)
After=ce-node.service ce-door.service
Wants=ce-node.service

[Service]
Type=simple
ExecStart=/usr/bin/env python3 -u ${EXEC_PREFIX}/economy-cell/server.py --data-dir ${DATA_DIR} --host 127.0.0.1 --port ${ECONOMY_PORT}
Restart=on-failure
RestartSec=10
UMask=0077
NoNewPrivileges=yes

[Install]
WantedBy=default.target
UNIT
chmod 0644 "$UNIT_DIR/ce-economy-ledger.service"
ln -sf ../ce-economy-ledger.service "$WANTS_DIR/ce-economy-ledger.service"

if [ "$ENABLE_USER_UNIT" -eq 1 ] && command -v systemctl >/dev/null 2>&1 && systemctl --user status >/dev/null 2>&1; then
  systemctl --user daemon-reload
  systemctl --user enable ce-economy-ledger.service >/dev/null 2>&1 || true
fi

echo "DEFAB_STACK_INSTALLED unit_dir=${UNIT_DIR} exec_prefix=${EXEC_PREFIX} port=${ECONOMY_PORT}"
