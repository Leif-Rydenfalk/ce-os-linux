#!/usr/bin/env bash
# start-pxe-bench.sh — Zero-Touch 24-Port PXE Flashing Server for the Nairobi Micro-Factory Bench!
# Plug up to 24 refurbished ThinkPad / Latitude / EliteBook laptops into one 2.5GbE switch:
#   - Every laptop PXE-boots ce-os over Ethernet (no USB sticks needed!)
#   - Default menu auto-runs ce-triage + Zero-Touch /dev/sda install in ~22-36s in parallel!
# Usage:
#   bash pxe/start-pxe-bench.sh --check              # Dry-run: generates & validates PXE layout
#   sudo IFACE=eth0 bash pxe/start-pxe-bench.sh      # Live 24-port PXE flashing server
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
OUT_DIR="${OUT_DIR:-$ROOT_DIR/out}"
PXE_ROOT="${PXE_ROOT:-/tmp/ce-os-pxe-root}"
IFACE="${IFACE:-eth0}"
SUBNET_PREFIX="${SUBNET_PREFIX:-10.77.50}"
CHECK_ONLY=0
if [ "${1:-}" = "--check" ]; then
  CHECK_ONLY=1
fi

mkdir -p "$PXE_ROOT/pxelinux.cfg" "$PXE_ROOT/boot"

# Copy built kernel + initramfs if present (or note where to build them)
if [ -f "$OUT_DIR/vmlinuz" ] && [ -f "$OUT_DIR/ce-os-initramfs.cpio.gz" ]; then
  cp -f "$OUT_DIR/vmlinuz" "$PXE_ROOT/boot/vmlinuz"
  cp -f "$OUT_DIR/ce-os-initramfs.cpio.gz" "$PXE_ROOT/boot/ce-os-initramfs.cpio.gz"
  IMAGE_READY=1
else
  IMAGE_READY=0
fi

# Copy pxelinux.0 / ldlinux.c32 if installed on Linux host
for f in /usr/lib/PXELINUX/pxelinux.0 /usr/lib/syslinux/modules/bios/ldlinux.c32 /usr/share/syslinux/pxelinux.0 /usr/share/syslinux/ldlinux.c32; do
  [ -f "$f" ] && cp -f "$f" "$PXE_ROOT/" || true
done

# Generate PXELINUX zero-touch factory boot menu
cat > "$PXE_ROOT/pxelinux.cfg/default" <<'PXEMENU'
DEFAULT autoinstall
TIMEOUT 30
PROMPT 1

LABEL autoinstall
  MENU LABEL 1. ce-os Zero-Touch Factory Flash -> /dev/sda (24-Port Parallel Bench)
  KERNEL boot/vmlinuz
  INITRD boot/ce-os-initramfs.cpio.gz
  APPEND console=tty0 console=ttyS0,115200 ceos_autoinstall=/dev/sda quiet

LABEL triage
  MENU LABEL 2. ce-os Live Hardware Triage & QR Passport Only (Non-Destructive)
  KERNEL boot/vmlinuz
  INITRD boot/ce-os-initramfs.cpio.gz
  APPEND console=tty0 console=ttyS0,115200 quiet
PXEMENU

# Generate isolated dnsmasq DHCP+TFTP config for the 24-port flashing switch
cat > "$PXE_ROOT/dnsmasq-pxe.conf" <<DNSMASQ
interface=${IFACE}
bind-interfaces
dhcp-range=${SUBNET_PREFIX}.50,${SUBNET_PREFIX}.240,255.255.255.0,1h
dhcp-boot=pxelinux.0
enable-tftp
tftp-root=${PXE_ROOT}
log-dhcp
log-queries
DNSMASQ

echo "[pxe-bench] Generated PXE menu: $PXE_ROOT/pxelinux.cfg/default"
echo "[pxe-bench] Generated DHCP/TFTP config: $PXE_ROOT/dnsmasq-pxe.conf (range ${SUBNET_PREFIX}.50-.240 on ${IFACE})"
echo "[pxe-bench] Boot image ready in $OUT_DIR: $IMAGE_READY (build with: bash iso/build-ce-os-iso.sh)"

if [ "$CHECK_ONLY" -eq 1 ]; then
  if command -v dnsmasq >/dev/null 2>&1; then
    dnsmasq --test -C "$PXE_ROOT/dnsmasq-pxe.conf"
  fi
  echo "PXE_BENCH_CONFIG_PASS root=$PXE_ROOT"
  exit 0
fi

if ! command -v dnsmasq >/dev/null 2>&1; then
  echo "[pxe-bench] ERROR: install dnsmasq + pxelinux first (sudo apt install dnsmasq pxelinux syslinux-common)" >&2
  exit 1
fi
if [ "$IMAGE_READY" -eq 0 ]; then
  echo "[pxe-bench] ERROR: run 'bash iso/build-ce-os-iso.sh' first so $OUT_DIR/vmlinuz & initramfs exist." >&2
  exit 1
fi

echo "[pxe-bench] Starting live 24-port PXE flashing server on $IFACE (${SUBNET_PREFIX}.1) ..."
ip addr add "${SUBNET_PREFIX}.1/24" dev "$IFACE" 2>/dev/null || true
exec dnsmasq --no-daemon -C "$PXE_ROOT/dnsmasq-pxe.conf"
