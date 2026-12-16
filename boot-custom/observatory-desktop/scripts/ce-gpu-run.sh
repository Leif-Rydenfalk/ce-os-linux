#!/usr/bin/env bash
# [neon] author: neon — Hardware GPU / Mesa / Vulkan Offload Runner for Emberwild & 3D Games
# Automatically enables NVIDIA PRIME offload or Mesa DRI_PRIME=1 on hybrid laptops
# while ensuring hardware Vulkan ICDs and zero broken software-only overrides.
set -uo pipefail

[ -r /etc/profile.d/ce-os-gpu.sh ] && . /etc/profile.d/ce-os-gpu.sh || true
unset LIBGL_ALWAYS_SOFTWARE

if [ "${1:-}" = "--probe" ]; then
  echo "=== CE-OS GPU / MESA / VULKAN PROBE ==="
  echo "VK_DRIVER_FILES=${VK_DRIVER_FILES:-<auto>}"
  ls -1 /usr/share/vulkan/icd.d /etc/vulkan/icd.d 2>/dev/null || true
  command -v ce-gpu-fabric >/dev/null 2>&1 && ce-gpu-fabric probe 2>/dev/null || true
  command -v glxinfo >/dev/null 2>&1 && glxinfo -B 2>/dev/null | head -n 20 || true
  command -v vulkaninfo >/dev/null 2>&1 && vulkaninfo --summary 2>/dev/null | head -n 25 || true
  exit 0
fi

# Hybrid GPU detection: NVIDIA proprietary offload or secondary Mesa render node (DRI_PRIME=1)
if [ -e /dev/nvidia0 ] && [ -r /usr/share/vulkan/icd.d/nvidia_icd.json -o -r /etc/vulkan/icd.d/nvidia_icd.json ]; then
  export __NV_PRIME_RENDER_OFFLOAD=1
  export __NV_PRIME_RENDER_OFFLOAD_PROVIDER=NVIDIA-G0
  export __GLX_VENDOR_LIBRARY_NAME=nvidia
  export __VK_LAYER_NV_optimus=NVIDIA_only
elif [ -e /dev/dri/renderD129 ]; then
  export DRI_PRIME=1
fi

if [ $# -eq 0 ]; then
  echo "Usage: ce-gpu-run [--probe] <command> [args...]" >&2
  exit 1
fi

exec "$@"
