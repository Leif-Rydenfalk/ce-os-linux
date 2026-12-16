#!/usr/bin/env bash
# [neon] author: neon — 1-Click Emberwild & ce-net Open-Source Games Launcher
# Launches with hardware Mesa/Vulkan GPU offload (ce-gpu-run) into ce://games
# where users/kids can Play Emberwild, Mod/Customize in VS Code, or Run over ce-net.
set -uo pipefail

[ -r /etc/profile.d/ce-os-gpu.sh ] && . /etc/profile.d/ce-os-gpu.sh || true
if [ -x /usr/local/bin/ce-gpu-run ]; then
  exec /usr/local/bin/ce-gpu-run /usr/local/bin/ce-net-browser "ce://games"
fi
exec /usr/local/bin/ce-net-browser "ce://games"
