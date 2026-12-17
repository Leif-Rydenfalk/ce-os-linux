#!/usr/bin/env bash
# [neon] ce-cosmic-session — Pure Rust System76 COSMIC Wayland Desktop Session Entrypoint
# Replaces XFCE + wmctrl polling hacks + low-FPS HTML Observatory wrappers with:
#   - System76 COSMIC compositor (cosmic-comp): pure Rust Wayland auto-tiling grid with drag-reorder
#   - COSMIC App Library Launchpad + clean top bar + dock
#   - Native Light/Dark OS theme switcher (default: Light / CE-Daylight)
#   - ZERO desktop icons
#   - Native iced Rust apps (ce-ops, ce-chat Kindly, ce-market-app) at 60-120 FPS on NVIDIA GTX 1650 Ti
set -uo pipefail

# 1. Load hardware GPU / NVIDIA GTX 1650 Ti Wayland 60-120 FPS environment
[ -r /etc/profile.d/ce-os-gpu.sh ] && . /etc/profile.d/ce-os-gpu.sh || true
export XDG_SESSION_TYPE=wayland
export XDG_CURRENT_DESKTOP=COSMIC
export XDG_SESSION_DESKTOP=COSMIC
export DESKTOP_SESSION=cosmic
export ICED_BACKEND="${ICED_BACKEND:-wgpu}"
export WGPU_BACKEND="${WGPU_BACKEND:-vulkan}"
export WGPU_POWER_PREF="${WGPU_POWER_PREF:-high}"
export COSMIC_DATA_CONTROL_ENABLED=1

# 2. Apply declarative COSMIC config (auto-tiling, drag-reorder, App Library Launchpad, zero desktop icons, Light theme default)
if [ -x /usr/local/bin/ce-cosmic-apply ]; then
  /usr/local/bin/ce-cosmic-apply --user "${USER:-$(id -un)}" >/dev/null 2>&1 || true
fi

# 3. Clean any legacy XFCE desktop icon clutter (strictly ZERO desktop icons!)
if [ -d "${HOME:-/tmp}/Desktop" ]; then
  rm -f "${HOME}/Desktop/"*.desktop 2>/dev/null || true
fi

# 4. Schedule 60-120Hz Wayland refresh negotiation + native iced Rust workspace launch once COSMIC starts
(
  sleep 2
  [ -x /usr/local/bin/ce-nvidia-gtx1650ti ] && /usr/local/bin/ce-nvidia-gtx1650ti --set-refresh >/dev/null 2>&1 || true
  [ -x /usr/local/bin/ce-workspace-launch ] && /usr/local/bin/ce-workspace-launch >/dev/null 2>&1 || true
) &

# 5. Exec pure Rust System76 COSMIC session (never polling hacks!)
if command -v start-cosmic >/dev/null 2>&1; then
  exec start-cosmic
elif command -v cosmic-session >/dev/null 2>&1; then
  exec cosmic-session
elif [ -x /usr/local/bin/ce-wayland-shell ]; then
  exec /usr/local/bin/ce-wayland-shell
else
  echo "[ce-cosmic-session] ERROR: neither start-cosmic nor cosmic-session is installed" >&2
  exit 1
fi
