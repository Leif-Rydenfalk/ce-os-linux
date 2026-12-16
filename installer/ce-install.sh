#!/bin/sh
# ce-install.sh — Zero-touch fast installer for ce-os onto an old laptop's internal drive
set -eu
TARGET="${1:-/dev/sda}"
T0=$(date +%s)

echo "[ce-install] Zero-touch installing ce-os onto $TARGET ..."
if [ ! -b "$TARGET" ]; then
  echo "[ce-install] ERROR: block device $TARGET not found" >&2
  exit 1
fi

# 1. Partition with single bootable Linux partition (MBR for maximum old-laptop BIOS/CSM compatibility)
echo "[ce-install] Partitioning $TARGET ..."
printf "o\nn\np\n1\n\n\na\nw\n" | fdisk "$TARGET" >/dev/null 2>&1 || true
sleep 1
PART="${TARGET}1"
[ -b "${TARGET}p1" ] && PART="${TARGET}p1"

# 2. Fast ext4 format (extlinux 6.03 BIOS-compatible flags for maximum old-laptop compatibility!)
echo "[ce-install] Formatting $PART (ext4) ..."
mkfs.ext4 -F -O ^64bit,^metadata_csum -L CE_OS_ROOT "$PART" >/dev/null 2>&1

# 3. Mount and copy live rootfs + kernel + disk-initrd + ce-os-ui
mkdir -p /mnt/ceos
mount "$PART" /mnt/ceos
echo "[ce-install] Copying ce-os system rootfs to $PART ..."
for d in bin sbin etc usr lib lib64 opt var root home; do
  if [ -d "/$d" ]; then
    cp -a "/$d" /mnt/ceos/
  fi
done
mkdir -p /mnt/ceos/proc /mnt/ceos/sys /mnt/ceos/dev /mnt/ceos/tmp /mnt/ceos/run /mnt/ceos/mnt /mnt/ceos/boot /mnt/ceos/var/log /mnt/ceos/var/lib/ce-os
chmod 1777 /mnt/ceos/tmp
if [ -f /opt/ce-os/usb-deploy/install-defab-stack.sh ]; then
  /bin/sh /opt/ce-os/usb-deploy/install-defab-stack.sh --root /mnt/ceos
fi

cp /boot/vmlinuz /mnt/ceos/boot/vmlinuz
[ -f /boot/disk-initrd.gz ] && cp /boot/disk-initrd.gz /mnt/ceos/boot/disk-initrd.gz

cat > /mnt/ceos/sbin/ce-init <<'INITEOF'
#!/bin/sh
export PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
mount -t proc proc /proc 2>/dev/null || true
mount -t sysfs sysfs /sys 2>/dev/null || true
mount -t devtmpfs devtmpfs /dev 2>/dev/null || true
mkdir -p /dev/pts /run /tmp /var/log /var/lib/ce-os
mount -t devpts devpts /dev/pts 2>/dev/null || true
[ -c /dev/console ] && exec >/dev/console 2>&1 </dev/console
mount -o remount,rw / 2>/dev/null || true
hostname ce-os-nairobi

for mod in virtio_pci virtio_net e1000 e1000e; do
  modprobe "$mod" 2>/dev/null || true
done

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

echo "=== CE-OS BOOTED FROM INSTALLED DISK ==="
/opt/ce-os/installer/ce-triage.sh || true
CE_OS_DATA=/var/lib/ce-os python3 /opt/ce-os/ce-os-ui/server.py >/var/log/ce-os.log 2>&1 &
for _w in $(seq 1 20); do
  python3 -c "import socket; s=socket.create_connection(('127.0.0.1',8080),1); s.close()" 2>/dev/null && break
  sleep 0.5
done
echo "CE-OS-DISK-BOOT-OK"
while true; do sleep 60; done
INITEOF
chmod +x /mnt/ceos/sbin/ce-init

# 4. Install extlinux MBR bootloader so the disk boots standalone with ZERO ISO/USB attached!
if command -v extlinux >/dev/null 2>&1; then
  mkdir -p /mnt/ceos/boot/extlinux
  cat > /mnt/ceos/boot/extlinux/extlinux.conf <<'CFG'
DEFAULT ceos
TIMEOUT 5
PROMPT 0
LABEL ceos
  KERNEL /boot/vmlinuz
  INITRD /boot/disk-initrd.gz
  APPEND root=/dev/sda1 rw console=tty0 console=ttyS0,115200 init=/sbin/ce-init quiet
CFG
  extlinux --install /mnt/ceos/boot/extlinux >/dev/null 2>&1
  if [ -f /usr/share/syslinux/mbr.bin ]; then
    dd if=/usr/share/syslinux/mbr.bin of="$TARGET" bs=440 count=1 conv=notrunc 2>/dev/null
  fi
fi

sync
umount /mnt/ceos
T1=$(date +%s)
ELAPSED=$((T1 - T0))
echo "CE-OS-INSTALL-COMPLETE target=$TARGET elapsed_sec=$ELAPSED"
