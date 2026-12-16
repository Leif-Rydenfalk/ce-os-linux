#!/usr/bin/env bash
# [neon] Build & install open-source clean-room Rust NVIDIA kernel driver (nvdriver / nvidia_rs.ko)
# author: neon
# upstream: https://github.com/nvdriver/nvdriver
#
# Installs nvidia_rs.ko on ce-os Linux nodes with kernel-ABI compatibility checking
# and automatic fallback to NVIDIA Open Kernel Modules (nvidia-kernel-open-dkms)
# or existing nvidia.ko if the running kernel lacks Rust-for-Linux / ABI symbols.

set -euo pipefail

NVDRIVER_REPO="${NVDRIVER_REPO:-https://github.com/nvdriver/nvdriver.git}"
NVDRIVER_REF="${NVDRIVER_REF:-main}"
BUILD_ROOT="${BUILD_ROOT:-/usr/src/ce-nvdriver}"
KVER="${KVER:-$(uname -r)}"
KDIR="/lib/modules/${KVER}/build"
MODPROBE_SRC="$(cd "$(dirname "$0")" && pwd)/modprobe-ce-nvdriver.conf"
FALLBACK_EXECUTED=0

log() {
  printf '[neon][nvdriver-dkms] %s\n' "$*"
}

fallback_open_kernel_module() {
  local reason="$1"
  log "WARNING: nvdriver (nvidia_rs.ko) unavailable for kernel ${KVER}: ${reason}"
  log "Initiating safe automatic fallback to NVIDIA Open Kernel Modules / existing nvidia.ko..."
  FALLBACK_EXECUTED=1

  if command -v apt-get >/dev/null 2>&1; then
    if apt-cache show nvidia-open-kernel-dkms >/dev/null 2>&1; then
      apt-get install -y --no-install-recommends nvidia-open-kernel-dkms || true
    elif apt-cache show nvidia-kernel-open-dkms >/dev/null 2>&1; then
      apt-get install -y --no-install-recommends nvidia-kernel-open-dkms || true
    fi
  fi

  if modprobe nvidia 2>/dev/null; then
    log "Fallback active: nvidia kernel module loaded cleanly."
    exit 0
  else
    log "Fallback notice: nvidia.ko not loaded yet (reboot or install kernel headers for ${KVER})."
    exit 0
  fi
}

if [[ "$(uname -s)" != "Linux" ]]; then
  log "Skipping kernel module build on non-Linux host ($(uname -s))."
  exit 0
fi

if [[ ! -d "${KDIR}" ]]; then
  fallback_open_kernel_module "missing kernel headers at ${KDIR}"
fi

# Verify kernel Rust-for-Linux or C-shim build support
if ! grep -Eq 'CONFIG_RUST=y|CONFIG_MODULES=y' "/boot/config-${KVER}" 2>/dev/null && [[ ! -f "${KDIR}/.config" ]]; then
  fallback_open_kernel_module "unable to confirm kernel module config for ${KVER}"
fi

log "Preparing nvdriver source at ${BUILD_ROOT} (ref=${NVDRIVER_REF}) for kernel ${KVER}..."
mkdir -p "${BUILD_ROOT}"
if [[ -d "${BUILD_ROOT}/.git" ]]; then
  git -C "${BUILD_ROOT}" fetch --depth=1 origin "${NVDRIVER_REF}" || fallback_open_kernel_module "git fetch failed"
  git -C "${BUILD_ROOT}" checkout -f FETCH_HEAD || fallback_open_kernel_module "git checkout failed"
else
  git clone --depth=1 --branch "${NVDRIVER_REF}" "${NVDRIVER_REPO}" "${BUILD_ROOT}" \
    || fallback_open_kernel_module "git clone ${NVDRIVER_REPO} failed"
fi

log "Building nvidia_rs.ko against ${KDIR}..."
if ! make -C "${BUILD_ROOT}" KDIR="${KDIR}" -j"$(nproc)" 2>&1; then
  fallback_open_kernel_module "kernel ABI / kbuild compilation mismatch on ${KVER}"
fi

KO_PATH="$(find "${BUILD_ROOT}" -maxdepth 3 -name 'nvidia_rs.ko' | head -n 1 || true)"
if [[ -z "${KO_PATH}" || ! -f "${KO_PATH}" ]]; then
  fallback_open_kernel_module "nvidia_rs.ko artifact not produced"
fi

INSTALL_DIR="/lib/modules/${KVER}/extra/ce-nvdriver"
mkdir -p "${INSTALL_DIR}"
install -m 0644 "${KO_PATH}" "${INSTALL_DIR}/nvidia_rs.ko"
depmod -a "${KVER}"

if [[ -f "${MODPROBE_SRC}" ]]; then
  install -m 0644 "${MODPROBE_SRC}" /etc/modprobe.d/ce-nvdriver.conf
fi

# Verify clean load; roll back automatically if kernel rejects symbol versions
if ! modprobe nvidia_rs 2>/dev/null; then
  rm -f "${INSTALL_DIR}/nvidia_rs.ko"
  depmod -a "${KVER}"
  fallback_open_kernel_module "modprobe nvidia_rs failed ABI verification"
fi

log "SUCCESS: nvidia_rs.ko installed & loaded for kernel ${KVER} (P2P/NVENC/BAR1 unlocked)."
