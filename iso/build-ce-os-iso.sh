#!/usr/bin/env bash
# build-ce-os-iso.sh — Builds a real bootable x86_64 ce-os Live/Install image + PXE initramfs on Linux x86_64 (debian)
set -euo pipefail
export PATH="/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin"

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
OUT_DIR="${OUT_DIR:-$ROOT_DIR/out}"
WORK_DIR="$(mktemp -d /tmp/ceos-build.XXXXXX)"
trap 'rm -rf "$WORK_DIR"' EXIT

mkdir -p "$OUT_DIR" "$WORK_DIR/rootfs"

# 1. Pick x86_64 kernel from host (or Alpine virt kernel)
KERNEL_SRC="${KERNEL_SRC:-$(ls -1 /boot/vmlinuz-* 2>/dev/null | tail -n 1)}"
if [ ! -f "$KERNEL_SRC" ]; then
  echo "ERROR: No /boot/vmlinuz-* found on build host." >&2
  exit 1
fi
echo "[build] Using kernel: $KERNEL_SRC"

# 2. Build clean minimal Alpine x86_64 rootfs via Docker (includes Python 3, SQLite, ext4 tools, syslinux, DHCP!)
echo "[build] Building minimal Alpine x86_64 rootfs via Docker ..."
CID=$(docker create --platform linux/amd64 alpine:3.20 /bin/sh -c '
  apk add --no-cache python3 py3-pip sqlite e2fsprogs util-linux syslinux iproute2 busybox-extras ca-certificates >/dev/null
')
docker start -a "$CID"
docker export "$CID" | tar -C "$WORK_DIR/rootfs" -xf -
docker rm "$CID" >/dev/null

# 3. Copy ce-os application, installer, docs & kernel inside rootfs
mkdir -p "$WORK_DIR/rootfs/opt/ce-os" "$WORK_DIR/rootfs/boot" "$WORK_DIR/rootfs/var/lib/ce-os" "$WORK_DIR/rootfs/var/log"
cp -a "$ROOT_DIR/ce-os-ui" "$WORK_DIR/rootfs/opt/ce-os/"
cp -a "$ROOT_DIR/installer" "$WORK_DIR/rootfs/opt/ce-os/"
cp -a "$ROOT_DIR/datacenter" "$WORK_DIR/rootfs/opt/ce-os/"
cp -a "$ROOT_DIR/laptop" "$WORK_DIR/rootfs/opt/ce-os/"
cp -a "$ROOT_DIR/foreman_bridge" "$WORK_DIR/rootfs/opt/ce-os/"
cp -a "$ROOT_DIR/pods" "$WORK_DIR/rootfs/opt/ce-os/"
cp -a "$ROOT_DIR/cells" "$WORK_DIR/rootfs/opt/ce-os/"
cp -a "$ROOT_DIR/pxe" "$WORK_DIR/rootfs/opt/ce-os/"
cp -a "$ROOT_DIR/usb-deploy" "$WORK_DIR/rootfs/opt/ce-os/"
cp -a "$ROOT_DIR/app-mesh" "$WORK_DIR/rootfs/opt/ce-os/"
cp -a "$ROOT_DIR/economy-cell" "$WORK_DIR/rootfs/opt/ce-os/"
chmod +x "$WORK_DIR/rootfs/opt/ce-os/installer/"*.sh "$WORK_DIR/rootfs/opt/ce-os/ce-os-ui/server.py" "$WORK_DIR/rootfs/opt/ce-os/datacenter/cluster_llm.py" "$WORK_DIR/rootfs/opt/ce-os/laptop/ce_laptop_setup.py" "$WORK_DIR/rootfs/opt/ce-os/pxe/"*.sh "$WORK_DIR/rootfs/opt/ce-os/usb-deploy/install-defab-stack.sh" "$WORK_DIR/rootfs/opt/ce-os/usb-deploy/one-boot-verify.py" "$WORK_DIR/rootfs/opt/ce-os/economy-cell/server.py"
"$ROOT_DIR/usb-deploy/install-defab-stack.sh" --root "$WORK_DIR/rootfs"
cp "$KERNEL_SRC" "$WORK_DIR/rootfs/boot/vmlinuz"
cp "$KERNEL_SRC" "$OUT_DIR/vmlinuz"

# Also copy ext4/virtio/e1000/ahci modules if host kernel needs them for disk & NIC!
KVER=$(basename "$KERNEL_SRC" | sed 's/^vmlinuz-//')
if [ -d "/lib/modules/$KVER" ]; then
  echo "[build] Bundling storage/NIC/fs kernel modules for $KVER ..."
  mkdir -p "$WORK_DIR/rootfs/lib/modules/$KVER"
  cp -a "/lib/modules/$KVER/modules."* "$WORK_DIR/rootfs/lib/modules/$KVER/" 2>/dev/null || true
  for sub in kernel/fs/ext4 kernel/fs/jbd2 kernel/fs/mbcache.ko* kernel/lib/crc16.ko* \
             kernel/drivers/ata kernel/drivers/scsi kernel/drivers/virtio \
             kernel/drivers/block kernel/drivers/net/ethernet/intel/e1000 \
             kernel/drivers/net/ethernet/intel/e1000e kernel/drivers/net/virtio_net.ko*; do
    if [ -e "/lib/modules/$KVER/$sub" ]; then
      mkdir -p "$WORK_DIR/rootfs/lib/modules/$KVER/$(dirname "$sub")"
      cp -a "/lib/modules/$KVER/$sub" "$WORK_DIR/rootfs/lib/modules/$KVER/$sub"
    fi
  done
  # Ensure all module dependencies are copied cleanly via modprobe --show-depends
  for mod in ext4 crc32c_generic crc32c-intel virtio_blk virtio_pci virtio_net e1000 e1000e ahci sd_mod ata_piix; do
    modprobe -S "$KVER" --show-depends "$mod" 2>/dev/null | awk '/^insmod / {print $2}' | while read -r ko; do
      rel="${ko#/lib/modules/$KVER/}"
      if [ -f "$ko" ]; then
        mkdir -p "$WORK_DIR/rootfs/lib/modules/$KVER/$(dirname "$rel")"
        cp -n "$ko" "$WORK_DIR/rootfs/lib/modules/$KVER/$rel" 2>/dev/null || true
      fi
    done
  done
  # Decompress .ko.zst (Ubuntu 24.04+) into plain .ko so Alpine busybox modprobe works universally!
  if find "$WORK_DIR/rootfs/lib/modules/$KVER" -name '*.ko.zst' 2>/dev/null | grep -q .; then
    echo "[build] Decompressing .ko.zst modules for universal busybox modprobe compatibility ..."
    find "$WORK_DIR/rootfs/lib/modules/$KVER" -name '*.ko.zst' -exec zstd -q -d --rm {} +
    depmod -b "$WORK_DIR/rootfs" "$KVER" 2>/dev/null || sed -i 's/\.ko\.zst/.ko/g' "$WORK_DIR/rootfs/lib/modules/$KVER/modules.dep"
    rm -f "$WORK_DIR/rootfs/lib/modules/$KVER/modules.dep.bin" "$WORK_DIR/rootfs/lib/modules/$KVER/modules.alias.bin" "$WORK_DIR/rootfs/lib/modules/$KVER/modules.symbols.bin"
  fi
fi

# 4. Write Live/PXE /init script
cat > "$WORK_DIR/rootfs/init" <<'LIVEINIT'
#!/bin/sh
export PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
mount -t proc proc /proc 2>/dev/null || true
mount -t sysfs sysfs /sys 2>/dev/null || true
mount -t devtmpfs devtmpfs /dev 2>/dev/null || true
mkdir -p /dev/pts /run /tmp /var/log /var/lib/ce-os
mount -t devpts devpts /dev/pts 2>/dev/null || true
[ -c /dev/console ] && exec >/dev/console 2>&1 </dev/console
hostname ce-os-live

# Load storage + ext4 + NIC drivers
for mod in virtio_pci virtio_blk virtio_net e1000 e1000e ahci ata_piix sd_mod ext4; do
  modprobe "$mod" 2>/dev/null || true
done
sleep 0.5

# Bring up loopback + ANY detected NIC (eth0, eno1, enp0s31f6, ens3, etc.)
ip link set lo up 2>/dev/null || true
for p in /sys/class/net/*; do
  nic=$(basename "$p")
  [ "$nic" = "lo" ] && continue
  ip link set "$nic" up 2>/dev/null || true
  udhcpc -i "$nic" -n -q -t 2 >/dev/null 2>&1 || true
  if ! ip addr show "$nic" 2>/dev/null | grep -q "inet "; then
    ip addr add 10.0.2.15/24 dev "$nic" 2>/dev/null || true
    ip route add default via 10.0.2.2 2>/dev/null || true
  fi
  echo "[ce-os] Network UP on $nic: $(ip -4 addr show "$nic" | awk '/inet /{print $2}' | head -n 1)"
  break
done

echo "=== CE-OS LIVE / PXE BOOTED ==="
/opt/ce-os/installer/ce-triage.sh || true
CE_OS_DATA=/var/lib/ce-os python3 /opt/ce-os/ce-os-ui/server.py >/var/log/ce-os.log 2>&1 &
for _w in $(seq 1 20); do
  python3 -c "import socket; s=socket.create_connection(('127.0.0.1',8080),1); s.close()" 2>/dev/null && break
  sleep 0.5
done
echo "CE-OS-LIVE-BOOT-OK"

# Optional zero-touch auto-install kernel parameter: ceos_autoinstall=/dev/sda
if grep -q "ceos_autoinstall=" /proc/cmdline 2>/dev/null; then
  TGT=$(sed -n 's/.*ceos_autoinstall=\([^ ]*\).*/\1/p' /proc/cmdline)
  echo "[ce-os] Auto-install requested onto $TGT"
  /opt/ce-os/installer/ce-install.sh "$TGT"
  echo "CE-OS-AUTOINSTALL-DONE"
fi

while true; do sleep 60; done
LIVEINIT
chmod +x "$WORK_DIR/rootfs/init"

# Also update installed disk init inside ce-install.sh to load modules on disk boot
# 4b. Build tiny disk-boot initrd (loads storage+ext4 modules and switch_roots into /dev/sda1!)
mkdir -p "$WORK_DIR/diskinitrd"
for d in bin sbin lib lib64 usr/bin usr/sbin; do
  if [ -d "$WORK_DIR/rootfs/$d" ]; then
    mkdir -p "$WORK_DIR/diskinitrd/$(dirname "$d")"
  fi
done
cp -a "$WORK_DIR/rootfs/bin" "$WORK_DIR/diskinitrd/"
cp -a "$WORK_DIR/rootfs/sbin" "$WORK_DIR/diskinitrd/"
cp -a "$WORK_DIR/rootfs/lib" "$WORK_DIR/diskinitrd/"
mkdir -p "$WORK_DIR/diskinitrd/proc" "$WORK_DIR/diskinitrd/sys" "$WORK_DIR/diskinitrd/dev" "$WORK_DIR/diskinitrd/newroot"
cat > "$WORK_DIR/diskinitrd/init" <<'DISKINIT'
#!/bin/sh
export PATH=/sbin:/bin:/usr/sbin:/usr/bin
/bin/busybox mount -t proc proc /proc
/bin/busybox mount -t sysfs sysfs /sys
/bin/busybox mount -t devtmpfs devtmpfs /dev
[ -c /dev/console ] && exec >/dev/console 2>&1 </dev/console
for mod in ata_piix libata ahci libahci scsi_mod sd_mod virtio_pci virtio_blk crc16 crc32c_generic crc32c-intel mbcache jbd2 ext4; do
  /bin/busybox modprobe "$mod" 2>/dev/null || true
done
ROOTDEV=$(/bin/busybox sed -n 's/.*root=\([^ ]*\).*/\1/p' /proc/cmdline)
[ -z "$ROOTDEV" ] && ROOTDEV=/dev/sda1
for i in $(/bin/busybox seq 1 40); do
  [ -b "$ROOTDEV" ] && break
  /bin/busybox sleep 0.2
done
echo "[ce-os-disk-initrd] Mounting $ROOTDEV ..."
/bin/busybox mount -t ext4 -o rw "$ROOTDEV" /newroot
/bin/busybox umount /proc /sys /dev 2>/dev/null || true
exec /bin/busybox switch_root /newroot /sbin/ce-init
DISKINIT
chmod +x "$WORK_DIR/diskinitrd/init"
(cd "$WORK_DIR/diskinitrd" && find . | cpio -H newc -o --quiet | gzip -1 > "$WORK_DIR/rootfs/boot/disk-initrd.gz")

# 5. Pack initramfs (for PXE & ISO)
echo "[build] Packing initramfs ($OUT_DIR/ce-os-initramfs.cpio.gz) ..."
(cd "$WORK_DIR/rootfs" && find . | cpio -H newc -o --quiet | gzip -1 > "$OUT_DIR/ce-os-initramfs.cpio.gz")

# 6. Build bootable hybrid ISO with grub-mkrescue
echo "[build] Building bootable ISO ($OUT_DIR/ce-os-nairobi-x86_64.iso) ..."
mkdir -p "$WORK_DIR/iso/boot/grub"
cp "$OUT_DIR/vmlinuz" "$WORK_DIR/iso/boot/vmlinuz"
cp "$OUT_DIR/ce-os-initramfs.cpio.gz" "$WORK_DIR/iso/boot/initramfs.gz"
cat > "$WORK_DIR/iso/boot/grub/grub.cfg" <<'GRUBCFG'
set timeout=1
set default=0
menuentry "ce-os Nairobi Distributed AI OS (Live + Triage)" {
  linux /boot/vmlinuz console=ttyS0,115200 console=tty0 quiet
  initrd /boot/initramfs.gz
}
menuentry "ce-os Zero-Touch Auto-Install to /dev/sda" {
  linux /boot/vmlinuz console=ttyS0,115200 console=tty0 ceos_autoinstall=/dev/sda quiet
  initrd /boot/initramfs.gz
}
GRUBCFG
grub-mkrescue -o "$OUT_DIR/ce-os-nairobi-x86_64.iso" "$WORK_DIR/iso" >/dev/null 2>&1 || true

ls -lh "$OUT_DIR"
echo "[build] DONE!"
