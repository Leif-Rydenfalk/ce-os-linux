# [neon] author: neon — CE-OS Hardware GPU / Mesa / Vulkan Acceleration Environment
# Ensures games (Emberwild) and WebGL/Vulkan apps use hardware GPU drivers smoothly,
# NEVER forcing slow software rendering when a hardware GPU/ICD is present.

# Clear any broken software-only overrides inherited from legacy images
if [ "${LIBGL_ALWAYS_SOFTWARE:-0}" = "1" ]; then
  unset LIBGL_ALWAYS_SOFTWARE
fi
if [ "${GALLIUM_DRIVER:-}" = "llvmpipe" ] || [ "${GALLIUM_DRIVER:-}" = "softpipe" ]; then
  unset GALLIUM_DRIVER
fi

# Enable Mesa shader disk cache and fast Vulkan pipelines (RADV GPL / Intel ANV)
export MESA_SHADER_CACHE_DISABLE=false
export RADV_PERFTEST="${RADV_PERFTEST:-gpl}"
export AMD_VULKAN_ICD="${AMD_VULKAN_ICD:-RADV}"
export __GL_SHADER_DISK_CACHE=1
export __GL_SHADER_DISK_CACHE_SKIP_CLEANUP=1

# Prefer hardware Vulkan ICDs (NVIDIA / Intel ANV / AMD RADV) ahead of software lavapipe
if [ -z "${VK_DRIVER_FILES:-}" ] && [ -z "${VK_ICD_FILENAMES:-}" ]; then
  _ce_hw_icds=""
  for _icd in \
    /usr/share/vulkan/icd.d/nvidia_icd*.json \
    /etc/vulkan/icd.d/nvidia_icd*.json \
    /usr/share/vulkan/icd.d/intel_icd*.json \
    /usr/share/vulkan/icd.d/radeon_icd*.json \
    /usr/share/vulkan/icd.d/nouveau_icd*.json; do
    if [ -r "$_icd" ]; then
      _ce_hw_icds="${_ce_hw_icds:+${_ce_hw_icds}:}${_icd}"
    fi
  done
  if [ -n "$_ce_hw_icds" ]; then
    export VK_DRIVER_FILES="$_ce_hw_icds"
  fi
  unset _ce_hw_icds _icd
fi
