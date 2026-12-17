#!/usr/bin/env bash
# [neon] author: neon — Install ce-ota systemd timer, watchdog & LAN release-cache mirror
# Usage: sudo ./install-ota-units.sh [--root /mnt/ceos]
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
TARGET_ROOT=""

while [ $# -gt 0 ]; do
    case "$1" in
        --root)
            TARGET_ROOT="${2:?missing path for --root}"
            shift 2
            ;;
        -h|--help)
            echo "Usage: $0 [--root <target-rootfs>]"
            exit 0
            ;;
        *)
            echo "[neon][ce-ota] unknown arg: $1" >&2
            exit 1
            ;;
    esac
done

SYS_DIR="${TARGET_ROOT}/etc/systemd/system"
MULTI_WANTS="${SYS_DIR}/multi-user.target.wants"
TIMER_WANTS="${SYS_DIR}/timers.target.wants"
CACHE_DIR="${TARGET_ROOT}/var/cache/ce-os/release-cache"
SLOTS_DIR="${TARGET_ROOT}/opt/ce-os/slots"

mkdir -p "${SYS_DIR}" "${MULTI_WANTS}" "${TIMER_WANTS}" "${CACHE_DIR}" "${SLOTS_DIR}/a" "${SLOTS_DIR}/b" "${TARGET_ROOT}/usr/local/bin" "${TARGET_ROOT}/etc/ce-os/ota"

install -m 0755 "${SCRIPT_DIR}/ce-ota-sync.sh" "${TARGET_ROOT}/usr/local/bin/ce-ota-sync"
if [ ! -f "${TARGET_ROOT}/etc/ce-os/ota/channels.conf" ]; then
    printf 'MANIFEST_URLS=https://ce-net.com/ota/latest-manifest.json https://releases.ce-net.com/ota/latest-manifest.json\n' > "${TARGET_ROOT}/etc/ce-os/ota/channels.conf"
    chmod 0644 "${TARGET_ROOT}/etc/ce-os/ota/channels.conf"
fi
cp -f "${SCRIPT_DIR}/ce-ota.service" "${SYS_DIR}/ce-ota.service"
cp -f "${SCRIPT_DIR}/ce-ota.timer" "${SYS_DIR}/ce-ota.timer"
cp -f "${SCRIPT_DIR}/ce-ota-watchdog.service" "${SYS_DIR}/ce-ota-watchdog.service"
cp -f "${SCRIPT_DIR}/ce-ota-cache.service" "${SYS_DIR}/ce-ota-cache.service"
cp -f "${SCRIPT_DIR}/ce-build-node.service" "${SYS_DIR}/ce-build-node.service"
cp -f "${SCRIPT_DIR}/ce-observatory-ota-sync.service" "${SYS_DIR}/ce-observatory-ota-sync.service"

ln -sfn /etc/systemd/system/ce-ota.timer "${TIMER_WANTS}/ce-ota.timer"
ln -sfn /etc/systemd/system/ce-ota-watchdog.service "${MULTI_WANTS}/ce-ota-watchdog.service"
ln -sfn /etc/systemd/system/ce-ota-cache.service "${MULTI_WANTS}/ce-ota-cache.service"
ln -sfn /etc/systemd/system/ce-build-node.service "${MULTI_WANTS}/ce-build-node.service"
ln -sfn /etc/systemd/system/ce-observatory-ota-sync.service "${MULTI_WANTS}/ce-observatory-ota-sync.service"

if [ ! -L "${SLOTS_DIR}/current" ]; then
    ln -sfn a "${SLOTS_DIR}/current"
fi

if [ -z "${TARGET_ROOT}" ] && command -v systemctl >/dev/null 2>&1; then
    systemctl daemon-reload 2>/dev/null || true
    systemctl enable ce-ota.timer ce-ota-watchdog.service ce-ota-cache.service ce-build-node.service ce-observatory-ota-sync.service 2>/dev/null || true
fi

echo "[neon][ce-ota] Installed OTA timer, 120s rollback watchdog, LAN release-cache mirror, and ce-build-node."
