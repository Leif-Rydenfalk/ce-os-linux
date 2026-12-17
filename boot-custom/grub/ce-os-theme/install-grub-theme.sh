#!/usr/bin/env bash
# [neon] author: neon — Install ce-os custom obsidian GRUB2 boot theme
# Usage:
#   sudo ./install-grub-theme.sh [--root /mnt/ceos] [--no-update]
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
TARGET_ROOT=""
DO_UPDATE=1

while [ $# -gt 0 ]; do
    case "$1" in
        --root)
            TARGET_ROOT="${2:?missing path for --root}"
            shift 2
            ;;
        --no-update)
            DO_UPDATE=0
            shift
            ;;
        -h|--help)
            echo "Usage: $0 [--root <target-rootfs>] [--no-update]"
            exit 0
            ;;
        *)
            echo "[neon][grub-theme] unknown argument: $1" >&2
            exit 1
            ;;
    esac
done

THEME_DEST="${TARGET_ROOT}/boot/grub/themes/ce-os"
ETC_DEFAULT_GRUB="${TARGET_ROOT}/etc/default/grub"
GRUB_D_CUSTOM="${TARGET_ROOT}/etc/grub.d/09_ce_os_custom"

echo "[neon][grub-theme] Installing ce-os GRUB2 theme into ${THEME_DEST} ..."
mkdir -p "${THEME_DEST}" "$(dirname "${ETC_DEFAULT_GRUB}")" "$(dirname "${GRUB_D_CUSTOM}")"

cp -f "${SCRIPT_DIR}/theme.txt" "${THEME_DEST}/theme.txt"

# Copy pre-generated PNG sprites if present, or synthesize them via ce-installer
if [ -f "${SCRIPT_DIR}/background.png" ] && [ -f "${SCRIPT_DIR}/logo.png" ]; then
    cp -f "${SCRIPT_DIR}"/*.png "${THEME_DEST}/"
elif command -v ce-installer >/dev/null 2>&1; then
    echo "[neon][grub-theme] Rendering native PNG theme sprites via ce-installer ..."
    ce-installer render-boot-assets --grub-dir "${THEME_DEST}"
else
    echo "[neon][grub-theme] WARN: PNG sprites not yet rendered; run 'ce-installer render-boot-assets --grub-dir ${THEME_DEST}'" >&2
fi

# Helper to set or append key=value in /etc/default/grub cleanly without deleting user entries
upsert_grub_var() {
    local file="$1"
    local key="$2"
    local value="$3"
    touch "${file}"
    if grep -q "^${key}=" "${file}" 2>/dev/null; then
        local tmp="${file}.ce-tmp"
        awk -v k="${key}" -v v="${value}" '
            index($0, k "=") == 1 { print k "=" v; next }
            { print }
        ' "${file}" > "${tmp}"
        mv "${tmp}" "${file}"
    else
        printf '%s=%s\n' "${key}" "${value}" >> "${file}"
    fi
}

upsert_grub_var "${ETC_DEFAULT_GRUB}" "GRUB_DISTRIBUTOR" '"ce-os"'
upsert_grub_var "${ETC_DEFAULT_GRUB}" "GRUB_DEFAULT" "0"
upsert_grub_var "${ETC_DEFAULT_GRUB}" "GRUB_TIMEOUT" "4"
upsert_grub_var "${ETC_DEFAULT_GRUB}" "GRUB_TIMEOUT_STYLE" "menu"
upsert_grub_var "${ETC_DEFAULT_GRUB}" "GRUB_GFXMODE" '"1280x720,1920x1080,auto"'
upsert_grub_var "${ETC_DEFAULT_GRUB}" "GRUB_GFXPAYLOAD_LINUX" "keep"
upsert_grub_var "${ETC_DEFAULT_GRUB}" "GRUB_THEME" '"/boot/grub/themes/ce-os/theme.txt"'
upsert_grub_var "${ETC_DEFAULT_GRUB}" "GRUB_DISABLE_OS_PROBER" "true"
upsert_grub_var "${ETC_DEFAULT_GRUB}" "GRUB_DISABLE_RECOVERY" "true"
upsert_grub_var "${ETC_DEFAULT_GRUB}" "GRUB_CMDLINE_LINUX_DEFAULT" '"nouveau.modeset=0 quiet splash plymouth.enable=1 vt.global_cursor_default=0 loglevel=3 rd.systemd.show_status=auto"'

# Install 09_ce_os_custom menu generator
cat > "${GRUB_D_CUSTOM}" <<'EOF'
#!/bin/sh
# [neon] author: neon — ce-os Dark Observatory GRUB2 boot menu generator (with GTX 1650 Ti nouveau.modeset=0 + Safe Graphics fallback)
exec tail -n +3 "$0"
# Menu entries injected directly by grub-mkconfig:
menuentry "Boot ce-os Live (Dark Observatory)" --class ce-os --id ce-os-live {
    search --no-floppy --label --set=root CE_OS_ROOT
    linux /boot/vmlinuz root=LABEL=CE_OS_ROOT ro nouveau.modeset=0 quiet splash plymouth.enable=1 vt.global_cursor_default=0 loglevel=3 ce.mode=live
    initrd /boot/initrd.img
}

menuentry "Boot ce-os — Safe Graphics (nomodeset)" --class ce-os-safe --id ce-os-safe {
    search --no-floppy --label --set=root CE_OS_ROOT
    linux /boot/vmlinuz root=LABEL=CE_OS_ROOT ro nomodeset nouveau.modeset=0 plymouth.enable=0 loglevel=4 ce.mode=live
    initrd /boot/initrd.img
}

menuentry "Install ce-os (Custom Guided)" --class ce-os-install --id ce-os-install {
    search --no-floppy --label --set=root CE_OS_ROOT
    linux /boot/vmlinuz root=LABEL=CE_OS_ROOT ro nouveau.modeset=0 quiet splash plymouth.enable=1 vt.global_cursor_default=0 loglevel=3 ceinstall=1 ce.mode=install
    initrd /boot/initrd.img
}

menuentry "Headless Mesh Compute Worker" --class ce-os-worker --id ce-os-worker {
    search --no-floppy --label --set=root CE_OS_ROOT
    linux /boot/vmlinuz root=LABEL=CE_OS_ROOT ro nouveau.modeset=0 quiet splash plymouth.enable=1 vt.global_cursor_default=0 loglevel=3 ce.mode=headless-worker systemd.unit=multi-user.target
    initrd /boot/initrd.img
}

menuentry "Hardware Diagnostics (Safe Graphics)" --class ce-os-diag --id ce-os-diag {
    search --no-floppy --label --set=root CE_OS_ROOT
    linux /boot/vmlinuz root=LABEL=CE_OS_ROOT ro nomodeset nouveau.modeset=0 plymouth.enable=0 loglevel=6 ce.mode=diagnostics
    initrd /boot/initrd.img
}
EOF
chmod 0755 "${GRUB_D_CUSTOM}"

if [ -z "${TARGET_ROOT}" ] && [ "${DO_UPDATE}" = "1" ]; then
    if command -v update-grub >/dev/null 2>&1; then
        echo "[neon][grub-theme] Running update-grub ..."
        update-grub
    elif command -v grub-mkconfig >/dev/null 2>&1; then
        echo "[neon][grub-theme] Running grub-mkconfig -o /boot/grub/grub.cfg ..."
        grub-mkconfig -o /boot/grub/grub.cfg
    else
        echo "[neon][grub-theme] NOTE: update-grub/grub-mkconfig not found on host; config written cleanly."
    fi
else
    cp -f "${SCRIPT_DIR}/grub-ce-os.cfg" "${TARGET_ROOT}/boot/grub/grub.cfg"
fi

echo "[neon][grub-theme] Done. Theme active at ${THEME_DEST}/theme.txt"
