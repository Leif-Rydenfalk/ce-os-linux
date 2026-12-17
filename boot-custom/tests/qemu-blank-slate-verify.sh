#!/usr/bin/env bash
# [neon] qemu-blank-slate-verify.sh — Real Blank-Slate x86_64 KVM QEMU Boot & Screenshot Verification
# Runs on an x86_64 KVM host (`debian`), stacking the freshly baked `zzzzzzz-ce-os-custom.squashfs`
# onto read-only base Debian + Defab SquashFS layers with a 100% BLANK ext4 state disk (`state.raw`).
# Runs real Calamares first-boot account provisioning (`defabaccount` + `ceworker`), boots systemd ->
# graphical.target -> LightDM auto-login desktop, runs full live OS/cell/theme/cgroups/URI audit,
# and captures real QEMU QMP `screendump` PNG screenshots!
set -euo pipefail

SQUASHFS_LAYER="${1:?Usage: $0 <path-to-zzzzzzz-ce-os-custom.squashfs> <out-dir>}"
OUT_DIR="${2:?Usage: $0 <path-to-zzzzzzz-ce-os-custom.squashfs> <out-dir>}"
LAB_DIR="${CE_KVM_LAB_DIR:-$HOME/dev/ce-os-linux/out/defab-lab/kvm15.0wurXJiR}"
BASE_SQUASHFS="${CE_BASE_SQUASHFS:-}"
NBD_SOCK="${CE_BASE_NBD_SOCK:-}"
if [ -z "$BASE_SQUASHFS" ] && [ -z "$NBD_SOCK" ]; then
  echo "ERROR: must set CE_BASE_SQUASHFS=<local-path> or CE_BASE_NBD_SOCK=<unix-sock>" >&2
  exit 2
fi
if [ -n "$BASE_SQUASHFS" ] && [ ! -r "$BASE_SQUASHFS" ]; then
  echo "ERROR: CE_BASE_SQUASHFS not readable: $BASE_SQUASHFS" >&2
  exit 2
fi

mkdir -p "$OUT_DIR"
WORK="$(mktemp -d /dev/shm/ce-qemu-blank.XXXXXXXX)"
QEMU_PID=""
cleanup() {
  if [ -n "$QEMU_PID" ]; then
    kill "$QEMU_PID" 2>/dev/null || true
    wait "$QEMU_PID" 2>/dev/null || true
  fi
  rm -rf "$WORK"
}
trap cleanup EXIT

echo "[qemu-blank-slate] Preparing blank-slate initramfs with zzzzzzz-ce-os-custom.squashfs on /g ..."
mkdir -p "${WORK}/initrd"
(cd "${WORK}/initrd" && zcat "${LAB_DIR}/installed.gz" | cpio -id --quiet)
mkdir -p "${WORK}/initrd/g"

# Replace init cleanly to mount our freshly baked zzzzzzz-ce-os-custom.squashfs (/dev/vdg) on TOP
# of /f:/e:/d:/c:/b:/a with a 100% BLANK ext4 disk (/dev/vdh) and run real first-boot provisioning!
cat > "${WORK}/initrd/init" <<'INITEOF'
#!/bin/sh
set -e
export PATH=/bin
busybox mount -t proc proc /proc
busybox mount -t sysfs sys /sys
busybox mount -t devtmpfs dev /dev
for m in virtio_blk failover net_failover virtio_net squashfs overlay crc16 crc32c_generic jbd2 mbcache ext4; do
  busybox insmod /mod/$m.ko
done
for i in 1 2 3 4 5 6 7 8 9 10; do
  [ -b /dev/vdh ] && break
  busybox sleep 1
done
for i in a b c d e f g; do
  busybox mount -t squashfs -o ro /dev/vd$i /$i
done
busybox mount -t ext4 /dev/vdh /state
busybox mkdir -p /state/upper /state/work
busybox mount -t overlay -o lowerdir=/g:/f:/e:/d:/c:/b:/a,upperdir=/state/upper,workdir=/state/work overlay /target

busybox mkdir -p /target/opt/lab /target/etc/systemd/system/graphical.target.wants
busybox cat > /target/opt/lab/blank-slate-boot.sh <<'BOOT'
#!/usr/bin/env bash
set -eu
export PATH=/usr/local/bin:/usr/sbin:/usr/bin:/bin
echo "[blank-slate] Running real Calamares defabaccount + ceworker first-boot provisioning on blank state.raw..."
mkdir -p /mnt
mount --bind / /mnt
/usr/bin/python3 -I -B - <<'ACCOUNT'
import runpy
module = lambda name: runpy.run_path("/usr/lib/calamares/modules/" + name + "/main.py")
account = module("defabaccount")
account["setup"]("/mnt")
module("ceworker")["enable"]("/mnt", account["USER"])
ACCOUNT
umount /mnt
echo "[blank-slate] Account provisioned: $(id defab)"
# Match live-image pre-built ld.so.cache so ldconfig doesn't re-scan 7 SquashFS layers synchronously
touch /etc/.updated /var/.updated 2>/dev/null || true
# Ephemeral QEMU virtual-VGA setting: disable glamor software shader compile so Xorg starts in ~2s under KVM
mkdir -p /etc/X11/xorg.conf.d
cat > /etc/X11/xorg.conf.d/99-qemu-virtio-noaccel.conf <<'XCFG'
Section "Device"
    Identifier "QEMU Virtual GPU"
    Driver "modesetting"
    Option "AccelMethod" "none"
EndSection
XCFG

cat > /usr/local/bin/ce-qemu-audit <<'AUDIT'
#!/usr/bin/env bash
echo "=== CE_QEMU_AUDIT_START ==="
# Wait up to 64s for real LightDM autologin desktop session (xfce4-panel / cosmic-panel / xfwm4) to paint
DESKTOP_READY=0
for _w in $(seq 1 16); do
  if pgrep -u defab -f 'xfce4-panel|xfwm4|cosmic-panel|cosmic-comp' >/dev/null 2>&1; then
    echo "DESKTOP_SESSION_DETECTED_AT_ITER=${_w}"
    DESKTOP_READY=1
    sleep 10
    break
  fi
  if [ $((_w % 4)) -eq 0 ]; then
    echo "WAIT_DESKTOP_ITER=${_w} XORG=$(pgrep -c Xorg 2>/dev/null || echo 0)"
  fi
  sleep 4
done
echo "DESKTOP_READY=${DESKTOP_READY}"
echo "UNAME=$(uname -a)"
echo "DEFAULT_TARGET=$(systemctl get-default 2>/dev/null || true)"
echo "FAILED_UNITS=$(systemctl --failed --no-legend --plain 2>/dev/null | awk '{print $1}' | tr '\n' ' ')"
echo "GRAPHICAL_ACTIVE=$(systemctl is-active graphical.target 2>/dev/null || true)"
echo "LIGHTDM_ACTIVE=$(systemctl is-active lightdm.service 2>/dev/null || true)"
echo "DESKTOP_ALWAYS=$(systemctl is-active ce-desktop-always.service 2>/dev/null || true)"
echo "CE_MARKET_SVC=$(systemctl is-active ce-market.service 2>/dev/null || true)"
echo "CE_BT_MESH_SVC=$(systemctl is-active ce-bt-mesh.service 2>/dev/null || true)"
echo "CE_BRIDGE_SVC=$(systemctl is-active ce-openrouter-bridge.service 2>/dev/null || true)"
echo "CE_OPS_DASHBOARD_SVC=$(systemctl is-active ce-ops-dashboard.service 2>/dev/null || true)"
echo "CE_OPS_DASHBOARD_HTTP=$(curl -fsS --max-time 3 http://127.0.0.1:19690/ 2>/dev/null | grep -o '<title>[^<]*</title>' | head -n1 || echo down)"
echo "CE_USB_BG_INSTALL_SVC=$(systemctl is-enabled ce-usb-bg-install.service 2>/dev/null || true)"
echo "CE_NET_LOGO_SVG=$(ls -l /usr/share/pixmaps/ce-net-logo.svg 2>/dev/null || echo missing)"
echo "CE_HIDPI_CONVERGE=$(ls -l /usr/local/bin/ce-hidpi-converge 2>/dev/null || echo missing)"
echo "CE_THERMALD_SVC=$(systemctl is-active ce-thermald.service 2>/dev/null || true)"
echo "SELF_REPRO_TIMER=$(systemctl is-enabled ce-self-reproduce.timer 2>/dev/null || true)"
echo "LIGHTDM_CONF_BEGIN"
cat /etc/lightdm/lightdm.conf.d/99-ce-os-observatory.conf 2>/dev/null || true
echo "LIGHTDM_CONF_END"
echo "LOGINCTL_BEGIN"
loginctl list-sessions --no-legend 2>/dev/null || true
echo "LOGINCTL_END"
echo "DESKTOP_PROCS_BEGIN"
ps -ef | grep -E 'Xorg|greeter|xfce4-session|xfwm4|xfce4-panel|cosmic|lightdm|ce-market|ce-bt-mesh|ce-openrouter' | grep -v grep | head -n 25
echo "DESKTOP_PROCS_END"
echo "X11_WINDOWS_BEGIN"
su - defab -c 'DISPLAY=:0 xwininfo -root -tree 2>/dev/null || true' | head -n 25
echo "X11_WINDOWS_END"
echo "LIGHTDM_LOG_BEGIN"
tail -n 20 /var/log/lightdm/lightdm.log 2>/dev/null || true
tail -n 15 /home/defab/.xsession-errors 2>/dev/null || true
ls -la /dev/dri 2>/dev/null || true
echo "LIGHTDM_LOG_END"
echo "THEME_DEFAULT=$(su - defab -c 'ce-theme get' 2>/dev/null || ce-theme get 2>/dev/null || true)"
echo "COSMIC_SESSION_FILE=$(ls -l /usr/share/wayland-sessions/cosmic.desktop 2>/dev/null || echo missing)"
echo "COSMIC_AUTOTILE=$(cat /etc/skel/.config/cosmic/com.system76.CosmicComp/v1/autotile 2>/dev/null || echo missing)"
echo "COSMIC_IS_DARK=$(cat /etc/skel/.config/cosmic/com.system76.CosmicTheme.Mode/v1/is_dark 2>/dev/null || echo missing)"
echo "CORNER_ISLAND_AUTOSTART=$(ls -l /etc/xdg/autostart/ce-corner-island.desktop 2>/dev/null || echo missing)"
echo "CORNER_ISLAND_DNA=$(cat /opt/ce-os/cells/ui.corner.island/.cell/dna.json 2>/dev/null | tr '\n' ' ')"
echo "NVIDIA_MODPROBE=$(cat /etc/modprobe.d/ce-os-nvidia.conf 2>/dev/null | tr '\n' ' ')"
echo "OPENCODE_CFG=$(cat /etc/ce-os/opencode/opencode.json 2>/dev/null | tr '\n' ' ')"
echo "CHROME_BT_PAC=$(cat /etc/opt/chrome/policies/managed/ce-bt-tether-proxy.json 2>/dev/null | tr '\n' ' ')"
echo "DEFAB_DESKTOP_ICONS=$(ls -A /home/defab/Desktop 2>/dev/null | wc -l)"
echo "CE_BT_MESH_STATUS=$(/usr/local/bin/ce-bt-mesh status 2>/dev/null | tr '\n' ' ')"
echo "CE_RESOLVE_LIST=$(/usr/local/bin/ce-resolve list 2>/dev/null | tr '\n' ' ')"
echo "CE_RAW_IP_REFUSAL=$(/usr/local/bin/ce-resolve ce://web/192.168.88.55:9999/ 2>&1 || echo "EXIT=$?")"
echo "CE_CELL_LAUNCH_COUNT=$(/usr/local/bin/ce-cell-launch list 2>/dev/null | grep -c '"id"' || echo 0)"
echo "RUNNING_SELF_REPRODUCE_BEGIN"
# Run limits guard + crash telemetry + self-reproduce (skip apt network calls in offline QEMU via stamp)
mkdir -p /var/lib/ce-os
date -u +%FT%TZ > /var/lib/ce-os/.setup-universal-done-v2
/opt/ce-os/cells/device.self-reproduce/run 2>&1 || true
echo "RUNNING_SELF_REPRODUCE_END"
echo "SELF_REPRODUCE_STATE=$(cat /var/lib/ce-os/self-reproduce-state.json 2>/dev/null || echo missing)"
echo "LIMITS_GUARD=$(cat /var/lib/ce-os/resource-limits.json 2>/dev/null | tr '\n' ' ' || echo missing)"
echo "CRASH_VAULT=$(ls -1 /var/lib/ce-os/crash-vault 2>/dev/null | tr '\n' ' ' || echo missing)"
chvt 7 2>/dev/null || true
sleep 20
echo "GREETER_PROCS=$(pgrep -af greeter | tr '\n' ' ')"
echo "=== CE_QEMU_AUDIT_COMPLETE ==="
AUDIT
chmod 0755 /usr/local/bin/ce-qemu-audit

cat > /etc/systemd/system/ce-qemu-audit.service <<'UNIT'
[Unit]
Description=Ephemeral Blank-Slate QEMU Boot Verification Audit
After=lightdm.service ce-ops-dashboard.service

[Service]
Type=oneshot
TimeoutStartSec=540
ExecStart=/usr/local/bin/ce-qemu-audit
StandardOutput=tty
StandardError=tty
TTYPath=/dev/ttyS1

[Install]
WantedBy=graphical.target
UNIT
ln -sf /etc/systemd/system/ce-qemu-audit.service /etc/systemd/system/graphical.target.wants/ce-qemu-audit.service
sync
exec /sbin/init
BOOT
busybox chmod 0755 /target/opt/lab/blank-slate-boot.sh

for fs in proc sys dev; do busybox mount --move /$fs /target/$fs; done
exec busybox switch_root /target /bin/bash /opt/lab/blank-slate-boot.sh
INITEOF
chmod 0755 "${WORK}/initrd/init"
(cd "${WORK}/initrd" && find . -print0 | cpio --null -ov --format=newc --quiet | gzip -1 > "${WORK}/initrd.gz")

# Create a 100% BLANK ext4 state disk (zero pre-existing files!)
truncate -s 1G "${WORK}/state.raw"
/usr/sbin/mke2fs -q -t ext4 -E lazy_itable_init=0,lazy_journal_init=0 "${WORK}/state.raw"

echo "[qemu-blank-slate] Booting blank-slate x86_64 KVM VM with 7 SquashFS layers + blank 1G state.raw ..."
SERIAL_LOG="${OUT_DIR}/qemu-serial.log"
AUDIT_LOG="${OUT_DIR}/qemu-audit.log"
QMP_SOCK="${WORK}/qmp.sock"
: > "$SERIAL_LOG"
: > "$AUDIT_LOG"

BASE_DRIVE_ARGS=()
if [ -n "$BASE_SQUASHFS" ]; then
  BASE_DRIVE_ARGS=(-drive "file=${BASE_SQUASHFS},if=none,id=base,format=raw,readonly=on" -device virtio-blk-pci,drive=base)
else
  BASE_DRIVE_ARGS=(-blockdev "driver=nbd,node-name=base,server.type=unix,server.path=${NBD_SOCK},read-only=on" -device virtio-blk-pci,drive=base)
fi

qemu-system-x86_64 \
  -machine q35,accel=kvm \
  -cpu host \
  -m 2048 \
  -smp 4 \
  -vga virtio \
  -display none \
  -no-reboot \
  -qmp "unix:${QMP_SOCK},server,nowait" \
  -serial "file:${SERIAL_LOG}" \
  -serial "file:${AUDIT_LOG}" \
  -kernel "${LAB_DIR}/vmlinuz" \
  -initrd "${WORK}/initrd.gz" \
  -append "console=tty0 console=ttyS0 systemd.mask=serial-getty@ttyS0.service systemd.mask=serial-getty@ttyS1.service systemd.mask=apparmor.service systemd.mask=NetworkManager-wait-online.service systemd.mask=cups.service trial=1 panic=1 random.trust_cpu=on" \
  -device virtio-net-pci,netdev=net0 \
  -netdev user,id=net0,restrict=on \
  "${BASE_DRIVE_ARGS[@]}" \
  -drive "file=${LAB_DIR}/layers/zz-ce.squashfs,if=none,id=l1,format=raw,readonly=on" -device virtio-blk-pci,drive=l1 \
  -drive "file=${LAB_DIR}/layers/zzz-office.squashfs,if=none,id=l2,format=raw,readonly=on" -device virtio-blk-pci,drive=l2 \
  -drive "file=${LAB_DIR}/layers/zzzz-locations.squashfs,if=none,id=l3,format=raw,readonly=on" -device virtio-blk-pci,drive=l3 \
  -drive "file=${LAB_DIR}/layers/zzzzz-defab.squashfs,if=none,id=l4,format=raw,readonly=on" -device virtio-blk-pci,drive=l4 \
  -drive "file=${LAB_DIR}/layers/zzzzzz-compute.squashfs,if=none,id=l5,format=raw,readonly=on" -device virtio-blk-pci,drive=l5 \
  -drive "file=${SQUASHFS_LAYER},if=none,id=l6,format=raw,readonly=on" -device virtio-blk-pci,drive=l6 \
  -drive "file=${WORK}/state.raw,if=none,id=state,format=raw,cache=unsafe" -device virtio-blk-pci,drive=state \
  >"${OUT_DIR}/qemu-stderr.log" 2>&1 &
QEMU_PID=$!

qmp_screendump() {
  local out_ppm="$1"
  local out_png="$2"
  python3 - "$QMP_SOCK" "$out_ppm" <<'PYEOF'
import json, socket, sys, time
sock_path, ppm_path = sys.argv[1], sys.argv[2]
s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
s.settimeout(20)
s.connect(sock_path)
def read_line():
    buf = b""
    while not buf.endswith(b"\n"):
        chunk = s.recv(1)
        if not chunk:
            break
        buf += chunk
    return buf
read_line()
s.sendall(b'{"execute":"qmp_capabilities"}\n')
read_line()
cmd = json.dumps({"execute": "screendump", "arguments": {"filename": ppm_path}}) + "\n"
s.sendall(cmd.encode())
for _ in range(8):
    line = read_line()
    if b'"return"' in line or b'"error"' in line:
        break
s.close()
PYEOF
  if [ -s "$out_ppm" ]; then
    convert "$out_ppm" "$out_png" 2>/dev/null || ffmpeg -y -loglevel error -i "$out_ppm" "$out_png"
    rm -f "$out_ppm"
  fi
}

for _ in $(seq 1 40); do [ -S "$QMP_SOCK" ] && break; sleep 0.25; done
# Capture boot screenshot as soon as systemd prints Welcome to ce-os (or after 12s)
for _ in $(seq 1 48); do
  if grep -q 'Welcome to ce-os' "$SERIAL_LOG" 2>/dev/null; then
    sleep 1
    break
  fi
  sleep 0.25
done
qmp_screendump "${WORK}/boot.ppm" "${OUT_DIR}/05-qemu-blank-slate-boot.png" || true

FOUND=0
WAIT_SECS="${CE_QEMU_WAIT_SECS:-480}"
for i in $(seq 1 "$WAIT_SECS"); do
  if ! kill -0 "$QEMU_PID" 2>/dev/null; then
    echo "[qemu-blank-slate] QEMU exited early at t=${i}s" >&2
    cat "${OUT_DIR}/qemu-stderr.log" >&2 || true
    break
  fi
  if grep -q '=== CE_QEMU_AUDIT_COMPLETE ===' "$AUDIT_LOG" 2>/dev/null; then
    FOUND=1
    break
  fi
  sleep 1
done

sleep 8
qmp_screendump "${WORK}/desktop.ppm" "${OUT_DIR}/06-qemu-blank-slate-desktop.png" || true

echo "[qemu-blank-slate] Audit complete=${FOUND}. Capturing summary:"
ls -lh "${OUT_DIR}"/*.png "$AUDIT_LOG" "$SERIAL_LOG" 2>/dev/null || true
cat "$AUDIT_LOG"
[ "$FOUND" -eq 1 ]
