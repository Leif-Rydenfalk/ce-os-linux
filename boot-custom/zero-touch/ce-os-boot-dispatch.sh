#!/usr/bin/env bash
# [neon] author: neon — ce-os Boot Session Dispatcher
# Invoked ONLY when /usr/sbin/greetd AND a native Wayland compositor exist in the rootfs.
# If booted on a Debian Live Xorg/LightDM rootfs, defers to LightDM + ce-os-x11-kiosk so a laptop
# NEVER drops to a text terminal!
set -euo pipefail

export XDG_SESSION_TYPE="wayland"
export XDG_CURRENT_DESKTOP="ce-os"
export CE_OS_SKIN="${CE_OS_SKIN:-foreman-observatory}"

CMDLINE=""
[ -r /proc/cmdline ] && CMDLINE="$(cat /proc/cmdline)"

if echo "$CMDLINE" | grep -Eq '(^| )ce\.mode=headless-worker( |$)'; then
  exec /usr/local/bin/ce-os-session --headless-worker
fi

HAS_WAYLAND_COMP=0
for comp in niri cosmic-comp cage sway; do
  if command -v "$comp" >/dev/null 2>&1; then
    HAS_WAYLAND_COMP=1
    break
  fi
done

if [ "$HAS_WAYLAND_COMP" -eq 0 ] && command -v systemctl >/dev/null 2>&1 && [ -x /usr/sbin/lightdm ]; then
  exec systemctl start lightdm.service
fi

if echo "$CMDLINE" | grep -Eq '(^| )(ceinstall=1|ce\.mode=install)( |$)'; then
  exec /usr/local/bin/ce-installer wizard
fi

if [ -x /usr/local/bin/ce-wayland-shell ]; then
  exec /usr/local/bin/ce-wayland-shell greeter --skin "$CE_OS_SKIN"
fi

exec /usr/local/bin/ce-os-session
