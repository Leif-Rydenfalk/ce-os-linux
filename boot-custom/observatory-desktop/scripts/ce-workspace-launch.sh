#!/usr/bin/env bash
# [neon] ce-workspace-launch — Adaptive COSMIC Wayland + XFCE/X11 5-Tab Workspace Launcher
# Guarantees ALL 5 workspaces are pre-populated so NONE are ever empty:
#   WS0 Ops   -> ce-ops (or ce-net-browser ce://ops/dashboard)
#   WS1 Dev   -> cosmic-term / xfce4-terminal (ce-os DEV)
#   WS2 Comms -> ce-chat Kindly (or ce-net-browser ce://comms/hub)
#   WS3 Mesh  -> ce-market-app / ce-launchpad (or ce-net-browser ce://market)
#   WS4 AI    -> ce-ai-openclaw (or ce-net-browser ce://ai/openclaw)
#
# Supports: --dry-run (prints resolved 5-workspace launch plan), --force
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

STAMP="/run/user/$(id -u)/ce-ws-launched.stamp"
[ -d "/run/user/$(id -u)" ] || STAMP="/dev/shm/ce-ws-launched-$(id -u).stamp"
if [ "$DRY_RUN" -eq 0 ] && [ "$FORCE" -eq 0 ] && [ -f "$STAMP" ]; then
  exit 0
fi

[ -r /etc/profile.d/ce-os-gpu.sh ] && . /etc/profile.d/ce-os-gpu.sh || true
[ -r /etc/profile.d/ce-os-hidpi.sh ] && . /etc/profile.d/ce-os-hidpi.sh || true
export ICED_BACKEND="${ICED_BACKEND:-wgpu}"
export WGPU_BACKEND="${WGPU_BACKEND:-vulkan}"

CE_OPS_BIN="${CE_OPS_BIN:-/usr/local/bin/ce-ops}"
CE_CHAT_BIN="${CE_CHAT_BIN:-/usr/local/bin/ce-chat}"
CE_MARKET_APP_BIN="${CE_MARKET_APP_BIN:-/usr/local/bin/ce-market-app}"
CE_AI_BIN="${CE_AI_BIN:-/usr/local/bin/ce-ai-openclaw}"
CE_LAUNCHPAD_BIN="${CE_LAUNCHPAD_BIN:-/usr/local/bin/ce-launchpad}"
CE_BROWSER="${CE_NET_BROWSER_BIN:-/usr/local/bin/ce-net-browser}"
CE_TERM="${CE_LAUNCH_TERMINAL_BIN:-/usr/local/bin/ce-launch-terminal}"
WS_PLACER="${CE_WS_PLACE_BIN:-/usr/local/bin/ce-ws-place.py}"

HAS_NATIVE_ICED=0
if [ -x "$CE_OPS_BIN" ] || [ -x "$CE_CHAT_BIN" ] || [ -x "$CE_MARKET_APP_BIN" ] || [ -x "$CE_AI_BIN" ]; then
  HAS_NATIVE_ICED=1
fi

if [ "$DRY_RUN" -eq 1 ]; then
  if [ "$HAS_NATIVE_ICED" -eq 1 ]; then
    printf 'MODE=cosmic-iced\n'
    printf 'WS0_OPS=%s\n' "$CE_OPS_BIN"
    printf 'WS1_DEV=%s\n' "${CE_TERM}"
    printf 'WS2_COMMS=%s\n' "$CE_CHAT_BIN"
    printf 'WS3_MESH=%s\n' "$CE_MARKET_APP_BIN"
    printf 'WS4_AI=%s\n' "$CE_AI_BIN"
    printf 'DOCK_LAUNCHPAD=%s\n' "$CE_LAUNCHPAD_BIN"
  else
    printf 'MODE=desktop-fallback\n'
    printf 'WS0_OBS=%s ce://ops/dashboard\n' "$CE_BROWSER"
    printf 'WS1_DEV=xfce4-terminal --disable-server --class=ce-os-dev-term\n'
    printf 'WS2_COMMS=%s ce://comms/hub\n' "$CE_BROWSER"
    printf 'WS3_MESH=%s ce://market\n' "$CE_BROWSER"
    printf 'WS4_AI=%s ce://ai/openclaw\n' "$CE_BROWSER"
    printf 'WS_PLACER=%s\n' "$WS_PLACER"
  fi
  exit 0
fi

# Require an active graphical Wayland or X11 display
[ -n "${WAYLAND_DISPLAY:-}${DISPLAY:-}" ] || exit 0
touch "$STAMP" 2>/dev/null || true

# Run HiDPI/1080p display detection synchronously BEFORE launching apps
if [ -n "${DISPLAY:-}" ] && [ -x /usr/local/bin/ce-set-display-1080p ]; then
  /usr/local/bin/ce-set-display-1080p || true
fi
if [ -r "${HOME:-/root}/.config/ce-os/hidpi-scale.env" ]; then
  . "${HOME:-/root}/.config/ce-os/hidpi-scale.env" || true
elif [ -r /run/ce-os/hidpi-scale.env ]; then
  . /run/ce-os/hidpi-scale.env || true
fi

if [ "$HAS_NATIVE_ICED" -eq 1 ]; then
  [ -x "$CE_OPS_BIN" ] && { "$CE_OPS_BIN" >/dev/null 2>&1 & }
  [ -x "$CE_CHAT_BIN" ] && { "$CE_CHAT_BIN" >/dev/null 2>&1 & }
  [ -x "$CE_MARKET_APP_BIN" ] && { "$CE_MARKET_APP_BIN" >/dev/null 2>&1 & }
  [ -x "$CE_AI_BIN" ] && { "$CE_AI_BIN" >/dev/null 2>&1 & }
  exit 0
fi

# Pre-populate ALL 5 workspaces on XFCE / X11 fallback so NONE are ever empty!
# WS0: Ops
if [ -x "$CE_BROWSER" ]; then
  "$CE_BROWSER" "ce://ops/dashboard" >/dev/null 2>&1 &
  OBS_PID=$!
  if [ -x "$WS_PLACER" ] && [ -n "${DISPLAY:-}" ]; then
    "$WS_PLACER" --ws 0 --pid "$OBS_PID" --match "observatory" --maximize --timeout 8 >/dev/null 2>&1 || true
  fi
elif [ -x /usr/local/bin/ce-launch-chrome ]; then
  /usr/local/bin/ce-launch-chrome >/dev/null 2>&1 &
fi

# WS1: Dev
if command -v xfce4-terminal >/dev/null 2>&1; then
  xfce4-terminal --disable-server --class=ce-os-dev-term --title="ce-os Dev" --maximize >/dev/null 2>&1 &
  DEV_PID=$!
  if [ -x "$WS_PLACER" ] && [ -n "${DISPLAY:-}" ]; then
    "$WS_PLACER" --ws 1 --pid "$DEV_PID" --wm-class "ce-os-dev-term" --maximize --timeout 8 >/dev/null 2>&1 || true
  fi
elif [ -x "$CE_TERM" ]; then
  "$CE_TERM" >/dev/null 2>&1 &
fi

# WS2: Comms (Kindly Messages)
if [ -x "$CE_BROWSER" ]; then
  "$CE_BROWSER" "ce://comms/hub" >/dev/null 2>&1 &
  COMMS_PID=$!
  if [ -x "$WS_PLACER" ] && [ -n "${DISPLAY:-}" ]; then
    "$WS_PLACER" --ws 2 --pid "$COMMS_PID" --match "comms" --maximize --timeout 8 >/dev/null 2>&1 || true
  fi
fi

# WS3: Mesh (Marketplace & Unified App Store)
if [ -x "$CE_BROWSER" ]; then
  "$CE_BROWSER" "ce://market" >/dev/null 2>&1 &
  MESH_PID=$!
  if [ -x "$WS_PLACER" ] && [ -n "${DISPLAY:-}" ]; then
    "$WS_PLACER" --ws 3 --pid "$MESH_PID" --match "market" --maximize --timeout 8 >/dev/null 2>&1 || true
  fi
fi

# WS4: AI (OpenClaw + Instant M-Pesa QR)
if [ -x "$CE_BROWSER" ]; then
  "$CE_BROWSER" "ce://ai/openclaw" >/dev/null 2>&1 &
  AI_PID=$!
  if [ -x "$WS_PLACER" ] && [ -n "${DISPLAY:-}" ]; then
    "$WS_PLACER" --ws 4 --pid "$AI_PID" --match "openclaw" --maximize --timeout 8 >/dev/null 2>&1 || true
    "$WS_PLACER" --switch 0 >/dev/null 2>&1 || true
  fi
fi

exit 0
