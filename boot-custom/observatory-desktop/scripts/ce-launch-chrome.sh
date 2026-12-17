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

PAC_DATA_URL="data:application/x-ns-proxy-autoconfig,function%20FindProxyForURL(url%2Chost)%7Bif(isPlainHostName(host)%7C%7CshExpMatch(host%2C'127.*')%7C%7CshExpMatch(host%2C'192.168.*')%7C%7CshExpMatch(host%2C'10.*'))return%20'DIRECT'%3Breturn%20'DIRECT%3B%20PROXY%20127.0.0.1%3A8118'%3B%7D"

GPU_FLAGS=(
  --enable-gpu-rasterization
  --enable-zero-copy
  --ignore-gpu-blocklist
  --ozone-platform-hint=auto
  --proxy-pac-url="$PAC_DATA_URL"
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
