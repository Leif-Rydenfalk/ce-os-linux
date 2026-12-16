#!/bin/sh
# [neon] ce-install.sh — Fast (<60s) zero-touch installer for ce-os (ce-net)
# Supports:
#   1. Core Minimal SquashFS fast install (<650MB zstd -> <60s unpack + post-boot hydration):
#        ce-install.sh --squashfs <ce-os-core-minimal.squashfs> --target-root <dir> [--hostname <name>]
#        ce-install.sh --squashfs <ce-os-core-minimal.squashfs> --device </dev/sdX> [--hostname <name>]
#   2. Legacy live-rootfs copy mode:
#        ce-install.sh /dev/sda
set -eu

# Hard SanDisk /dev/disk4 hold guard (NEVER write to /dev/disk4!)
guard_target_device() {
  case "${1:-}" in
    *disk4*|*rdisk4*)
      echo "[ce-install | neon] BLOCKED: /dev/disk4 is protected by SanDisk hold!" >&2
      exit 1
      ;;
  esac
}

if [ "${1:-}" = "--squashfs" ] || [ "${1:-}" = "--target-root" ] || [ "${1:-}" = "--device" ]; then
  SQFS=""
  TARGET_ROOT=""
  TARGET_DEV=""
  INITRD_SRC=""
  VOUCHER_SRC=""
  EXPECTED_SHA=""
  ALLOW_UNVERIFIED=0
  NEW_HOST="ce-os-node"
  MAX_MB=650
  while [ $# -gt 0 ]; do
    case "$1" in
      --squashfs) SQFS="$2"; shift 2 ;;
      --target-root) TARGET_ROOT="$2"; shift 2 ;;
      --device) TARGET_DEV="$2"; shift 2 ;;
      --initrd) INITRD_SRC="$2"; shift 2 ;;
      --voucher) VOUCHER_SRC="$2"; shift 2 ;;
      --sha256) EXPECTED_SHA="$2"; shift 2 ;;
      --allow-unverified) ALLOW_UNVERIFIED=1; shift 1 ;;
      --hostname) NEW_HOST="$2"; shift 2 ;;
      --max-mb) MAX_MB="$2"; shift 2 ;;
      *) echo "[ce-install | neon] ERROR: unknown arg: $1" >&2; exit 1 ;;
    esac
  done

  [ -n "$TARGET_DEV" ] && guard_target_device "$TARGET_DEV"
  [ -n "$TARGET_ROOT" ] && guard_target_device "$TARGET_ROOT"

  if [ -z "$SQFS" ] || [ ! -f "$SQFS" ]; then
    echo "[ce-install | neon] ERROR: missing --squashfs file: ${SQFS:-<empty>}" >&2
    exit 1
  fi
  if [ -z "$TARGET_ROOT" ] && [ -z "$TARGET_DEV" ]; then
    echo "[ce-install | neon] ERROR: provide --target-root <dir> or --device </dev/sdX>" >&2
    exit 1
  fi

  T0=$(date +%s)
  SQFS_BYTES=$(stat -c '%s' "$SQFS" 2>/dev/null || wc -c < "$SQFS")
  MAX_BYTES=$((MAX_MB * 1024 * 1024))
  if [ "$SQFS_BYTES" -ge "$MAX_BYTES" ]; then
    echo "[ce-install | neon] ERROR: SquashFS (${SQFS_BYTES} B) exceeds <${MAX_MB} MiB fast-install budget" >&2
    exit 1
  fi

  # Fail-closed SHA-256 verification (requires sidecar .sha256 or --sha256 unless --allow-unverified)
  if [ -z "$EXPECTED_SHA" ] && [ -f "${SQFS}.sha256" ]; then
    EXPECTED_SHA=$(awk '{print $1; exit}' "${SQFS}.sha256")
  fi
  if [ -z "$EXPECTED_SHA" ]; then
    if [ "$ALLOW_UNVERIFIED" -ne 1 ]; then
      echo "[ce-install | neon] ERROR: fail-closed — missing ${SQFS}.sha256 (pass --sha256 <hex> or --allow-unverified)" >&2
      exit 1
    fi
    echo "[ce-install | neon] WARN: proceeding without SHA-256 due to explicit --allow-unverified" >&2
  else
    ACT_SHA=$(sha256sum "$SQFS" | awk '{print $1}')
    if [ "$EXPECTED_SHA" != "$ACT_SHA" ]; then
      echo "[ce-install | neon] ERROR: SHA-256 mismatch on $SQFS (expected $EXPECTED_SHA, got $ACT_SHA)" >&2
      exit 1
    fi
    echo "[ce-install | neon] SHA-256 verified: $ACT_SHA"
  fi

  MOUNTED_DEV=0
  cleanup_mount() {
    if [ "${MOUNTED_DEV:-0}" -eq 1 ] && [ -n "${TARGET_ROOT:-}" ]; then
      sync || true
      umount "$TARGET_ROOT" 2>/dev/null || true
      MOUNTED_DEV=0
    fi
  }
  trap cleanup_mount EXIT INT TERM

  if [ -n "$TARGET_DEV" ]; then
    if [ ! -b "$TARGET_DEV" ]; then
      echo "[ce-install | neon] ERROR: block device $TARGET_DEV not found" >&2
      exit 1
    fi
    if ! printf "o\nn\np\n1\n\n\na\nw\n" | fdisk "$TARGET_DEV" >/dev/null 2>&1; then
      echo "[ce-install | neon] ERROR: fdisk failed on $TARGET_DEV (refusing unbootable disk)" >&2
      exit 1
    fi
    command -v partprobe >/dev/null 2>&1 && partprobe "$TARGET_DEV" >/dev/null 2>&1 || true
    command -v udevadm >/dev/null 2>&1 && udevadm settle --timeout=15 >/dev/null 2>&1 || sleep 1
    PART="${TARGET_DEV}1"
    [ -b "${TARGET_DEV}p1" ] && PART="${TARGET_DEV}p1"
    if [ ! -b "$PART" ]; then
      echo "[ce-install | neon] ERROR: partition $PART did not appear after fdisk/partprobe" >&2
      exit 1
    fi
    # Keep ext4 metadata_csum enabled for dying-HDD data integrity!
    mkfs.ext4 -F -O metadata_csum -E lazy_itable_init=1,lazy_journal_init=1 -L CE_OS_ROOT "$PART" >/dev/null 2>&1
    TARGET_ROOT="/mnt/ceos-fast"
    mkdir -p "$TARGET_ROOT"
    mount "$PART" "$TARGET_ROOT"
    MOUNTED_DEV=1
  else
    mkdir -p "$TARGET_ROOT"
  fi

  # Pre-flight free space guard (require >= 2000 MiB free before unpacking Core Minimal SquashFS)
  AVAIL_MB=$(df -Pm "$TARGET_ROOT" 2>/dev/null | awk 'NR==2 {print $4}' || echo 0)
  if [ "${AVAIL_MB:-0}" -lt 2000 ]; then
    echo "[ce-install | neon] ERROR: insufficient free space on $TARGET_ROOT (${AVAIL_MB:-0} MiB < 2000 MiB required)" >&2
    exit 1
  fi

  echo "[ce-install | neon] Unpacking Core Minimal ce-os SquashFS ($((SQFS_BYTES / 1048576)) MiB) -> $TARGET_ROOT ..."
  unsquashfs -f -no-xattrs -d "$TARGET_ROOT" -processors 2 -no-progress "$SQFS" >/dev/null

  # Ensure core runtime dirs, hostname, fstab, and post-boot hydration enablement exist on target
  mkdir -p \
    "$TARGET_ROOT/etc/ce-os" \
    "$TARGET_ROOT/var/lib/ce-os/hydrate/bundles" \
    "$TARGET_ROOT/var/lib/ce-os/cap-exec" \
    "$TARGET_ROOT/var/lib/ce-os/remote-access" \
    "$TARGET_ROOT/run/ce-os/cell-registry" \
    "$TARGET_ROOT/run/ce-os/sockets"
  printf '%s\n' "$NEW_HOST" > "$TARGET_ROOT/etc/hostname"
  : > "$TARGET_ROOT/etc/machine-id"

  # [neon] Leif Directive 2026-12-16: NEVER prompt for a password on install; guarantee passwordless approval_button default!
  if [ ! -f "$TARGET_ROOT/etc/ce-os/auth-policy.json" ]; then
    cat > "$TARGET_ROOT/etc/ce-os/auth-policy.json" <<'AUTHEOF'
{
  "mode": "approval_button",
  "password_required": false,
  "optional_password_configured": false,
  "password_configurable": true,
  "autologin": true,
  "version": 1
}
AUTHEOF
    chmod 0644 "$TARGET_ROOT/etc/ce-os/auth-policy.json"
  fi

  # Provision foreman-signed fleet enrollment voucher (0600) outside SquashFS when supplied or present on USB media
  if [ -z "$VOUCHER_SRC" ] && [ -f /run/live/medium/ce-os/enrollment.voucher.json ]; then
    VOUCHER_SRC=/run/live/medium/ce-os/enrollment.voucher.json
  fi
  if [ -n "$VOUCHER_SRC" ] && [ -f "$VOUCHER_SRC" ]; then
    install -m 0600 "$VOUCHER_SRC" "$TARGET_ROOT/etc/ce-os/enrollment.voucher.json"
    echo "[ce-install | neon] Provisioned fleet enrollment voucher (0600) -> $TARGET_ROOT/etc/ce-os/enrollment.voucher.json"
  fi

  if [ "$MOUNTED_DEV" -eq 1 ]; then
    ROOT_UUID=$(blkid -s UUID -o value "$PART" 2>/dev/null || echo "")
    if [ -n "$ROOT_UUID" ]; then
      ROOT_SPEC="UUID=${ROOT_UUID}"
      printf 'UUID=%s / ext4 errors=remount-ro,noatime 0 1\n' "$ROOT_UUID" > "$TARGET_ROOT/etc/fstab"
    else
      ROOT_SPEC="$PART"
      printf '%s / ext4 errors=remount-ro,noatime 0 1\n' "$PART" > "$TARGET_ROOT/etc/fstab"
    fi

    # Locate companion initrd.img (fail-closed on direct block-device install so disk is guaranteed bootable!)
    SQFS_DIR=$(dirname "$SQFS")
    if [ -z "$INITRD_SRC" ]; then
      if [ -f "${SQFS_DIR}/initrd.img" ]; then
        INITRD_SRC="${SQFS_DIR}/initrd.img"
      elif [ -f /run/live/medium/live/initrd.img ]; then
        INITRD_SRC=/run/live/medium/live/initrd.img
      fi
    fi
    if [ -n "$INITRD_SRC" ] && [ -f "$INITRD_SRC" ]; then
      cp "$INITRD_SRC" "$TARGET_ROOT/boot/initrd.img"
    elif [ ! -f "$TARGET_ROOT/boot/initrd.img" ]; then
      echo "[ce-install | neon] ERROR: fail-closed — no initrd.img found for --device boot (pass --initrd <path>)" >&2
      umount "$TARGET_ROOT" 2>/dev/null || true
      exit 1
    fi

    VMLINUZ_REL=$(cd "$TARGET_ROOT" && ls -1 boot/vmlinuz-* 2>/dev/null | head -n 1 || echo "boot/vmlinuz")
    mkdir -p "$TARGET_ROOT/boot/grub"
    cat > "$TARGET_ROOT/boot/grub/grub.cfg" <<GRUBEOF
set timeout=2
set default=0
menuentry "ce-os 2026.12 (ce-net core minimal)" {
  linux /${VMLINUZ_REL} root=${ROOT_SPEC} rw quiet
  initrd /boot/initrd.img
}
GRUBEOF

    BOOTLOADER_OK=0
    if command -v grub-install >/dev/null 2>&1; then
      if grub-install --root-directory="$TARGET_ROOT" "$TARGET_DEV" >/dev/null 2>&1; then
        BOOTLOADER_OK=1
        echo "[ce-install | neon] Bootloader installed cleanly via grub-install ($TARGET_DEV)"
      else
        echo "[ce-install | neon] WARN: grub-install failed on $TARGET_DEV; trying extlinux fallback" >&2
      fi
    fi
    if [ "$BOOTLOADER_OK" -eq 0 ] && command -v extlinux >/dev/null 2>&1; then
      mkdir -p "$TARGET_ROOT/boot/extlinux"
      cat > "$TARGET_ROOT/boot/extlinux/extlinux.conf" <<EXTEOF
DEFAULT ceos
TIMEOUT 20
PROMPT 0
LABEL ceos
  KERNEL /${VMLINUZ_REL}
  INITRD /boot/initrd.img
  APPEND root=${ROOT_SPEC} rw quiet
EXTEOF
      if extlinux --install "$TARGET_ROOT/boot/extlinux" >/dev/null 2>&1; then
        if [ -f /usr/share/syslinux/mbr.bin ]; then
          dd if=/usr/share/syslinux/mbr.bin of="$TARGET_DEV" bs=440 count=1 conv=notrunc 2>/dev/null
        fi
        BOOTLOADER_OK=1
        echo "[ce-install | neon] Bootloader installed cleanly via extlinux ($TARGET_DEV)"
      fi
    fi
    if [ "$BOOTLOADER_OK" -ne 1 ]; then
      echo "[ce-install | neon] ERROR: fail-closed — both grub-install and extlinux failed on $TARGET_DEV (refusing unbootable disk)" >&2
      exit 1
    fi
  fi

  # Verify essential installed artifacts
  for must in \
    "$TARGET_ROOT/usr/local/bin/ce-door" \
    "$TARGET_ROOT/usr/local/bin/ce-scale" \
    "$TARGET_ROOT/usr/local/bin/ce-ota" \
    "$TARGET_ROOT/usr/local/bin/ce-cap-exec" \
    "$TARGET_ROOT/usr/local/bin/ce-hydrate" \
    "$TARGET_ROOT/usr/local/bin/ce-os-hub" \
    "$TARGET_ROOT/usr/local/bin/ce-net-browser" \
    "$TARGET_ROOT/usr/sbin/NetworkManager" \
    "$TARGET_ROOT/etc/systemd/system/ce-hydrate.service"
  do
    if [ ! -e "$must" ]; then
      echo "[ce-install | neon] ERROR: installed rootfs missing required component: $must" >&2
      [ "$MOUNTED_DEV" -eq 1 ] && umount "$TARGET_ROOT" 2>/dev/null || true
      exit 1
    fi
  done

  T1=$(date +%s)
  ELAPSED=$((T1 - T0))
  UNDER60="true"
  [ "$ELAPSED" -ge 60 ] && UNDER60="false"

  cat > "$TARGET_ROOT/etc/ce-os/install-receipt.json" <<RECEIPT
{
  "author_tag": "[neon]",
  "brand": "ce-net",
  "profile": "core-minimal-fastboot",
  "squashfs_bytes": ${SQFS_BYTES},
  "elapsed_sec": ${ELAPSED},
  "under_60s": ${UNDER60},
  "hostname": "${NEW_HOST}",
  "immediate_ai": "ai.api.qwen4 (\$1/day ce://llm/qwen4)",
  "post_boot_hydration": ["chrome", "vscode", "local-qwen4", "dev-stack"]
}
RECEIPT

  if [ "$MOUNTED_DEV" -eq 1 ]; then
    sync
    umount "$TARGET_ROOT"
    MOUNTED_DEV=0
  fi
  trap - EXIT INT TERM
  echo "CE-OS-INSTALL-COMPLETE target=${TARGET_DEV:-$TARGET_ROOT} elapsed_sec=${ELAPSED} under_60s=${UNDER60}"
  exit 0
fi

TARGET="${1:-/dev/sda}"
guard_target_device "$TARGET"
T0=$(date +%s)

echo "[ce-install] Zero-touch installing ce-os onto $TARGET ..."
if [ ! -b "$TARGET" ]; then
  echo "[ce-install] ERROR: block device $TARGET not found" >&2
  exit 1
fi

# 1. Partition with single bootable Linux partition (MBR for maximum old-laptop BIOS/CSM compatibility)
echo "[ce-install] Partitioning $TARGET ..."
if ! printf "o\nn\np\n1\n\n\na\nw\n" | fdisk "$TARGET" >/dev/null 2>&1; then
  echo "[ce-install] ERROR: fdisk failed on $TARGET" >&2
  exit 1
fi
command -v partprobe >/dev/null 2>&1 && partprobe "$TARGET" >/dev/null 2>&1 || true
command -v udevadm >/dev/null 2>&1 && udevadm settle --timeout=15 >/dev/null 2>&1 || sleep 1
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
