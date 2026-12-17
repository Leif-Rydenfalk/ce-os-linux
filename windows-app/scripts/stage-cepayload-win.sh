#!/usr/bin/env bash
# Stages Windows 10/11 1-click onboarding files onto a CEPAYLOAD USB-C directory.
# Users on Windows simply plug in the USB-C stick and double-click CE-Net-Setup.exe!
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
APP_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
DIST_DIR="${DIST_DIR:-$APP_DIR/dist}"
TARGET_DIR="${1:-}"

if [ -z "$TARGET_DIR" ]; then
  echo "Usage: $0 <CEPAYLOAD-mount-or-output-dir>" >&2
  exit 1
fi

for req in ce-os-windows.exe ce-net-setup.exe join-windows.ps1 SHA256SUMS; do
  if [ ! -f "$DIST_DIR/$req" ]; then
    echo "error: missing $DIST_DIR/$req — run scripts/build-windows.sh first" >&2
    exit 1
  fi
done

WIN_DIR="$TARGET_DIR/windows"
mkdir -p "$WIN_DIR"

cp "$DIST_DIR/ce-os-windows.exe" "$WIN_DIR/ce-os-windows.exe"
cp "$DIST_DIR/ce-net-setup.exe"  "$WIN_DIR/ce-net-setup.exe"
cp "$DIST_DIR/ce-net-setup.exe"  "$TARGET_DIR/CE-Net-Setup.exe"
cp "$DIST_DIR/join-windows.ps1"  "$WIN_DIR/join-windows.ps1"

(
  cd "$WIN_DIR"
  sha256sum ce-os-windows.exe ce-net-setup.exe join-windows.ps1 > SHA256SUMS
)

cat > "$TARGET_DIR/README-WINDOWS.txt" <<'EOF'
ce-os for Windows 10/11 (ce-net) — Zero Wipe, Zero Admin Required

Option 1 (USB-C Offline / Instant):
  Double-click CE-Net-Setup.exe on this CEPAYLOAD USB drive.
  It verifies SHA-256 checksums, creates your Ed25519 identity (~/.ce-net/identity),
  registers your PC in ce://devices, and launches the native ce-os Windows app
  WITHOUT wiping Windows or requiring Administrator rights.

Option 2 (1-Command PowerShell):
  Open PowerShell on any Windows 10/11 PC and run:
    irm https://ce-net.com/win | iex

More info: https://ce-net.com/win
EOF

echo "[stage-cepayload-win] Staged CEPAYLOAD Windows bundle into $TARGET_DIR"
ls -lh "$TARGET_DIR/CE-Net-Setup.exe" "$WIN_DIR/ce-os-windows.exe" "$WIN_DIR/SHA256SUMS"
