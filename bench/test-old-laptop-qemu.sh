#!/usr/bin/env bash
# test-old-laptop-qemu.sh — Boots & installs ce-os on an emulated old US corporate laptop (ThinkPad T480 / Latitude 5480 profile)
# Profile: x86_64 Haswell 2-core CPU, 4GB RAM, 16GB SATA/IDE disk, Intel e1000 NIC, KVM accelerated!
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
OUT_DIR="${OUT_DIR:-$ROOT_DIR/out}"
DISK="$OUT_DIR/old-laptop-16g.qcow2"
LOG_LIVE="$OUT_DIR/qemu-live-install.log"
LOG_DISK="$OUT_DIR/qemu-disk-boot.log"

rm -f "$DISK" "$LOG_LIVE" "$LOG_DISK"
sudo pkill -f "old-laptop-16g.qcow2" 2>/dev/null || pkill -f "old-laptop-16g.qcow2" 2>/dev/null || true
sleep 0.5
trap 'sudo pkill -f "old-laptop-16g.qcow2" 2>/dev/null || true' EXIT
qemu-img create -f qcow2 "$DISK" 16G >/dev/null

QEMU_CMD="qemu-system-x86_64"
KVM_ARGS="-cpu Haswell-v4"
if [ -e /dev/kvm ]; then
  if [ -r /dev/kvm ] && [ -w /dev/kvm ]; then
    KVM_ARGS="-enable-kvm -cpu host"
  elif sudo -n true 2>/dev/null; then
    QEMU_CMD="sudo qemu-system-x86_64"
    KVM_ARGS="-enable-kvm -cpu host"
  fi
fi

echo "================================================================"
echo " TEST 1 & 2: LIVE BOOT + HARDWARE TRIAGE + ZERO-TOUCH INSTALL"
echo " Emulated Laptop: 2 vCPU · 4096 MB RAM · 16 GB Disk · e1000 NIC"
echo "================================================================"
T_LIVE0=$(date +%s.%N)
$QEMU_CMD $KVM_ARGS -smp 2 -m 4096 \
  -kernel "$OUT_DIR/vmlinuz" \
  -initrd "$OUT_DIR/ce-os-initramfs.cpio.gz" \
  -append "console=ttyS0,115200 ceos_autoinstall=/dev/sda quiet" \
  -drive file="$DISK",format=qcow2,if=ide \
  -netdev user,id=n0,hostfwd=tcp:127.0.0.1:18080-:8080 \
  -device e1000,netdev=n0 \
  -nographic -no-reboot \
  >"$LOG_LIVE" 2>&1 &
QPID=$!

# Wait for Live Boot + Auto-Install completion (max 90s)
LIVE_BOOT_SEC=""
INSTALL_LINE=""
for i in $(seq 1 90); do
  if [ -z "$LIVE_BOOT_SEC" ] && grep -q "CE-OS-LIVE-BOOT-OK" "$LOG_LIVE" 2>/dev/null; then
    T_NOW=$(date +%s.%N)
    LIVE_BOOT_SEC=$(python3 -c "print(f'{$T_NOW - $T_LIVE0:.2f}')")
    echo "[PASS] Live USB/PXE Boot ready in ${LIVE_BOOT_SEC}s!"
    echo "[CHECK] Live HTTP API /api/health:"
    for _r in 1 2 3 4 5; do
      if curl -sS --max-time 3 http://127.0.0.1:18080/api/health > /tmp/ceos_live_health.json 2>/dev/null && [ -s /tmp/ceos_live_health.json ]; then
        head -c 360 /tmp/ceos_live_health.json; echo ""
        break
      fi
      sleep 0.6
    done
  fi
  if grep -q "CE-OS-AUTOINSTALL-DONE" "$LOG_LIVE" 2>/dev/null; then
    INSTALL_LINE=$(grep "CE-OS-INSTALL-COMPLETE" "$LOG_LIVE" | tail -n 1)
    echo "[PASS] Zero-Touch Disk Install finished: $INSTALL_LINE"
    break
  fi
  sleep 1
done
sudo kill "$QPID" 2>/dev/null || kill "$QPID" 2>/dev/null || true
wait "$QPID" 2>/dev/null || true

if [ -z "$INSTALL_LINE" ]; then
  echo "[FAIL] Auto-install did not complete. Serial log tail:"
  tail -n 40 "$LOG_LIVE"
  exit 1
fi

echo ""
echo "================================================================"
echo " TEST 3: COLD BOOT FROM INSTALLED DISK ONLY (NO ISO / NO USB!)"
echo "================================================================"
T_DISK0=$(date +%s.%N)
$QEMU_CMD $KVM_ARGS -smp 2 -m 4096 \
  -drive file="$DISK",format=qcow2,if=ide -boot c \
  -netdev user,id=n0,hostfwd=tcp:127.0.0.1:18081-:8080 \
  -device e1000,netdev=n0 \
  -nographic \
  >"$LOG_DISK" 2>&1 &
QPID2=$!

DISK_BOOT_SEC=""
for i in $(seq 1 60); do
  if grep -q "CE-OS-DISK-BOOT-OK" "$LOG_DISK" 2>/dev/null; then
    T_NOW=$(date +%s.%N)
    DISK_BOOT_SEC=$(python3 -c "print(f'{$T_NOW - $T_DISK0:.2f}')")
    echo "[PASS] Cold Boot from Installed Disk ready in ${DISK_BOOT_SEC}s!"
    break
  fi
  sleep 0.5
done

# Verify ALL APIs directly against the booted old laptop VM!
sleep 1
echo "[CHECK] Installed Disk /api/health:"
curl -sS --max-time 5 http://127.0.0.1:18081/api/health; echo ""
echo "[CHECK] Installed Disk UI HTML (HTTP status):"
curl -sS -o /dev/null -w "GET / -> HTTP %{http_code}\n" http://127.0.0.1:18081/
echo "[CHECK] Installed Disk Marketplace + Civic Ledger + Local AI:"
curl -sS http://127.0.0.1:18081/api/market/listings | python3 -c "import sys,json; d=json.load(sys.stdin); print('Marketplace listings:', len(d['listings']))"
curl -sS http://127.0.0.1:18081/api/civic/projects | python3 -c "import sys,json; d=json.load(sys.stdin); print('Civic ledger projects:', len(d['projects']))"
curl -sS -X POST http://127.0.0.1:18081/api/ai/chat -H 'Content-Type: application/json' -d '{"prompt":"hardware spec","mode":"general"}' | python3 -c "import sys,json; d=json.load(sys.stdin); print('Local AI engine:', d['engine'], '| reply len:', len(d['reply']))"

sudo kill "$QPID2" 2>/dev/null || kill "$QPID2" 2>/dev/null || true
wait "$QPID2" 2>/dev/null || true

echo ""
echo "================================================================"
echo " BENCHMARK SUMMARY (EMULATED OLD LAPTOP · 2 vCPU · 4GB RAM)"
echo "  Live USB/PXE Boot Time:  ${LIVE_BOOT_SEC}s"
echo "  Zero-Touch Disk Install: ${INSTALL_LINE}"
echo "  Cold Boot From Disk:     ${DISK_BOOT_SEC}s"
echo "================================================================"
