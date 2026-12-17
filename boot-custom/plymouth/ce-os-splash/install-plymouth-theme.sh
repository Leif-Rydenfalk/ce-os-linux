#!/usr/bin/env bash
# [neon] author: neon — Install ce-os custom Plymouth orbital boot splash + initramfs hook
# Usage:
#   sudo ./install-plymouth-theme.sh [--root /mnt/ceos] [--no-initramfs]
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
TARGET_ROOT=""
DO_INITRAMFS=1

while [ $# -gt 0 ]; do
    case "$1" in
        --root)
            TARGET_ROOT="${2:?missing path for --root}"
            shift 2
            ;;
        --no-initramfs)
            DO_INITRAMFS=0
            shift
            ;;
        -h|--help)
            echo "Usage: $0 [--root <target-rootfs>] [--no-initramfs]"
            exit 0
            ;;
        *)
            echo "[neon][plymouth] unknown argument: $1" >&2
            exit 1
            ;;
    esac
done

THEME_DEST="${TARGET_ROOT}/usr/share/plymouth/themes/ce-os"
PLYMOUTH_CONF="${TARGET_ROOT}/etc/plymouth/plymouthd.conf"
HOOK_DEST="${TARGET_ROOT}/etc/initramfs-tools/hooks/ce-os-plymouth"

echo "[neon][plymouth] Installing ce-os Plymouth splash into ${THEME_DEST} ..."
mkdir -p "${THEME_DEST}" "$(dirname "${PLYMOUTH_CONF}")" "$(dirname "${HOOK_DEST}")"

cp -f "${SCRIPT_DIR}/ce-os.plymouth" "${THEME_DEST}/ce-os.plymouth"
cp -f "${SCRIPT_DIR}/ce-os.script" "${THEME_DEST}/ce-os.script"

if [ -f "${SCRIPT_DIR}/ring_outer.png" ] && [ -f "${SCRIPT_DIR}/logo.png" ]; then
    cp -f "${SCRIPT_DIR}"/*.png "${THEME_DEST}/"
elif command -v ce-installer >/dev/null 2>&1; then
    echo "[neon][plymouth] Rendering native PNG orbital sprites via ce-installer ..."
    ce-installer render-boot-assets --plymouth-dir "${THEME_DEST}"
else
    echo "[neon][plymouth] WARN: PNG sprites not yet rendered; run 'ce-installer render-boot-assets --plymouth-dir ${THEME_DEST}'" >&2
fi

cat > "${PLYMOUTH_CONF}" <<'EOF'
# [neon] author: neon — ce-os Plymouth daemon configuration
[Daemon]
Theme=ce-os
ShowDelay=0
DeviceTimeout=5
EOF

cp -f "${SCRIPT_DIR}/initramfs-hook-ce-os-plymouth" "${HOOK_DEST}"
chmod 0755 "${HOOK_DEST}"

if [ -z "${TARGET_ROOT}" ]; then
    if command -v plymouth-set-default-theme >/dev/null 2>&1; then
        plymouth-set-default-theme ce-os
    fi
    if [ "${DO_INITRAMFS}" = "1" ] && command -v update-initramfs >/dev/null 2>&1; then
        echo "[neon][plymouth] Rebuilding initramfs with ce-os splash ..."
        update-initramfs -u
    else
        echo "[neon][plymouth] NOTE: initramfs rebuild skipped or update-initramfs unavailable."
    fi
fi

echo "[neon][plymouth] Done. Splash active at ${THEME_DEST}/ce-os.plymouth"
