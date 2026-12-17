#!/usr/bin/env bash
# [neon] author: neon — 1-Click Google Chrome / Chromium / ce-net Browser Launcher
# Launches with hardware GPU/Vulkan acceleration flags; falls back cleanly to ce-net-browser.
set -uo pipefail

[ -r /etc/profile.d/ce-os-gpu.sh ] && . /etc/profile.d/ce-os-gpu.sh || true
[ -r /etc/profile.d/ce-bt-proxy.sh ] && . /etc/profile.d/ce-bt-proxy.sh || true
if [ -r "${HOME:-/root}/.config/ce-os/hidpi-scale.env" ]; then
  . "${HOME:-/root}/.config/ce-os/hidpi-scale.env" || true
elif [ -r /run/ce-os/hidpi-scale.env ]; then
  . /run/ce-os/hidpi-scale.env || true
fi

PAC_URL="http://127.0.0.1:8118/proxy.pac"

GPU_FLAGS=(
  --enable-gpu-rasterization
  --enable-zero-copy
  --ignore-gpu-blocklist
  --ozone-platform-hint=auto
  --proxy-pac-url="$PAC_URL"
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

# Clean fallback to ce-net-browser (opens Firefox ESR / ce-net Browser on ce://home)
if [ $# -gt 0 ]; then
  exec /usr/local/bin/ce-net-browser "$@"
fi
exec /usr/local/bin/ce-net-browser "ce://home"
