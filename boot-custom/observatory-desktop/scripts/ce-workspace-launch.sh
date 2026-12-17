#!/usr/bin/env bash
# [neon] ce-workspace-launch — Pure Rust COSMIC Wayland + iced Native App Workspace Launcher
# ZERO XFCE, ZERO wmctrl polling hacks, ZERO ce-ws-place.py, ZERO low-FPS Chrome HTML wrappers!
# System76 COSMIC (`cosmic-comp`) natively auto-tiles the launched iced apps into a smooth
# 60-120 FPS drag-reorderable grid on Wayland/Vulkan (NVIDIA GTX 1650 Ti accelerated).
#
# Supports: --dry-run (prints launch plan), --force
set -uo pipefail

DRY_RUN=0
FORCE=0
while [ $# -gt 0 ]; do
  case "$1" in
    --dry-run) DRY_RUN=1; shift ;;
    --force)   FORCE=1; shift ;;
    *) shift ;;
  esac
done

# Never clutter unattended USB installer mode
if grep -Eq '(^| )ceinstall=1( |$)' /proc/cmdline 2>/dev/null; then
  exit 0
fi

STAMP="/run/user/$(id -u)/ce-cosmic-ws-launched.stamp"
[ -d "/run/user/$(id -u)" ] || STAMP="/dev/shm/ce-cosmic-ws-launched-$(id -u).stamp"
if [ "$DRY_RUN" -eq 0 ] && [ "$FORCE" -eq 0 ] && [ -f "$STAMP" ]; then
  exit 0
fi

[ -r /etc/profile.d/ce-os-gpu.sh ] && . /etc/profile.d/ce-os-gpu.sh || true
export ICED_BACKEND="${ICED_BACKEND:-wgpu}"
export WGPU_BACKEND="${WGPU_BACKEND:-vulkan}"

CE_OPS_BIN="${CE_OPS_BIN:-/usr/local/bin/ce-ops}"
CE_CHAT_BIN="${CE_CHAT_BIN:-/usr/local/bin/ce-chat}"
CE_MARKET_APP_BIN="${CE_MARKET_APP_BIN:-/usr/local/bin/ce-market-app}"

if [ "$DRY_RUN" -eq 1 ]; then
  printf 'DESKTOP=cosmic-wayland\n'
  printf 'TILING=cosmic-comp-native-autotile\n'
  printf 'WMCTRL_HACKS=none\n'
  printf 'HTML_WRAPPER=none\n'
  printf 'TILE_1=%s\n' "$CE_OPS_BIN"
  printf 'TILE_2=%s\n' "$CE_CHAT_BIN"
  printf 'TILE_3=%s\n' "$CE_MARKET_APP_BIN"
  exit 0
fi

# Require an active graphical Wayland or X11 display
[ -n "${WAYLAND_DISPLAY:-}${DISPLAY:-}" ] || exit 0
touch "$STAMP" 2>/dev/null || true

# Run HiDPI/1080p display detection synchronously BEFORE launching apps so first login gets exact scale (zero autostart race!)
if [ -n "${DISPLAY:-}" ] && [ -x /usr/local/bin/ce-set-display-1080p ]; then
  /usr/local/bin/ce-set-display-1080p || true
fi
if [ -r "${HOME:-/root}/.config/ce-os/hidpi-scale.env" ]; then
  . "${HOME:-/root}/.config/ce-os/hidpi-scale.env" || true
elif [ -r /run/ce-os/hidpi-scale.env ]; then
  . /run/ce-os/hidpi-scale.env || true
fi

# Launch native iced Rust apps cleanly — cosmic-comp auto-tiles them instantly with drag-reorder!
if [ -x "$CE_OPS_BIN" ]; then
  "$CE_OPS_BIN" >/dev/null 2>&1 &
  sleep 0.2
fi
if [ -x "$CE_CHAT_BIN" ]; then
  "$CE_CHAT_BIN" >/dev/null 2>&1 &
  sleep 0.2
fi
if [ -x "$CE_MARKET_APP_BIN" ]; then
  "$CE_MARKET_APP_BIN" >/dev/null 2>&1 &
fi

exit 0
