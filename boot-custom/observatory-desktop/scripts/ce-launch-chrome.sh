#!/usr/bin/env bash
# [neon] author: neon — 1-Click Google Chrome / Chromium / CE-Net Browser Launcher
# Launches with hardware GPU/Vulkan acceleration flags; falls back cleanly to ce-net-browser.
set -uo pipefail

[ -r /etc/profile.d/ce-os-gpu.sh ] && . /etc/profile.d/ce-os-gpu.sh || true
[ -r "${HOME:-/root}/.config/ce-os/hidpi-scale.env" ] && . "${HOME:-/root}/.config/ce-os/hidpi-scale.env" || true
[ -z "${CE_CHROME_SCALE_FLAG:-}" ] && [ -r /run/ce-os/hidpi-scale.env ] && . /run/ce-os/hidpi-scale.env || true

GPU_FLAGS=(
  --enable-gpu-rasterization
  --enable-zero-copy
  --ignore-gpu-blocklist
  --ozone-platform-hint=auto
  --no-first-run
)
if [ -n "${CE_CHROME_SCALE_FLAG:-}" ]; then
  GPU_FLAGS+=("${CE_CHROME_SCALE_FLAG}")
fi

for bin in google-chrome-stable google-chrome chromium chromium-browser brave-browser; do
  if command -v "$bin" >/dev/null 2>&1; then
    if [ $# -gt 0 ]; then
      exec "$bin" "${GPU_FLAGS[@]}" "$@"
    else
      exec "$bin" "${GPU_FLAGS[@]}"
    fi
  fi
done

# Clean fallback to ce-net-browser (opens Firefox ESR / CE-Net Browser on ce://home)
if [ $# -gt 0 ]; then
  exec /usr/local/bin/ce-net-browser "$@"
fi
exec /usr/local/bin/ce-net-browser "ce://home"
