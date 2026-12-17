#!/usr/bin/env bash
# [neon] ce-nvidia-gtx1650ti — NVIDIA GeForce GTX 1650 Ti (Turing TU117) Driver & 60-120 FPS Wayland Setup
# Configures hardware-accelerated Vulkan + EGL-Wayland + DRM KMS modesetting for System76 COSMIC
# and native iced Rust apps so rendering runs smoothly at 60-120 FPS (zero llvmpipe/software fallback).
#
# Usage:
#   ce-nvidia-gtx1650ti --probe [--sys-pci <dir>] [--drm-dir <dir>]
#   ce-nvidia-gtx1650ti --configure [--root <target-root>]
#   ce-nvidia-gtx1650ti --install
#   ce-nvidia-gtx1650ti --set-refresh [--min-hz 60] [--max-hz 120]
set -euo pipefail

MODE="--probe"
TARGET_ROOT=""
SYS_PCI="/sys/bus/pci/devices"
DRM_DIR="/sys/class/drm"
MIN_HZ=60
MAX_HZ=120

while [ $# -gt 0 ]; do
  case "$1" in
    --probe|--configure|--install|--set-refresh) MODE="$1"; shift ;;
    --root) TARGET_ROOT="${2:?missing path for --root}"; shift 2 ;;
    --sys-pci) SYS_PCI="${2:?missing path}"; shift 2 ;;
    --drm-dir) DRM_DIR="${2:?missing path}"; shift 2 ;;
    --min-hz) MIN_HZ="${2:-60}"; shift 2 ;;
    --max-hz) MAX_HZ="${2:-120}"; shift 2 ;;
    -h|--help)
      echo "Usage: $0 [--probe | --configure --root <dir> | --install | --set-refresh]"
      exit 0
      ;;
    *) echo "[ce-nvidia-gtx1650ti] unknown arg: $1" >&2; exit 2 ;;
  esac
done

R="${TARGET_ROOT%/}"

write_gpu_configs() {
  mkdir -p \
    "${R}/etc/modprobe.d" \
    "${R}/etc/modules-load.d" \
    "${R}/etc/environment.d" \
    "${R}/etc/profile.d" \
    "${R}/etc/dracut.conf.d" \
    "${R}/etc/ce-os"

  # 1. Kernel module options for NVIDIA DRM KMS + Wayland explicit sync + power management
  cat > "${R}/etc/modprobe.d/ce-os-nvidia.conf" <<'EOF'
# [neon] NVIDIA GeForce GTX 1650 Ti (Turing TU117) Wayland/COSMIC 60-120 FPS KMS setup
options nvidia-drm modeset=1 fbdev=1
options nvidia NVreg_PreserveVideoMemoryAllocations=1 NVreg_DynamicPowerManagement=0x02 NVreg_UsePageAttributeTable=1
EOF
  chmod 0644 "${R}/etc/modprobe.d/ce-os-nvidia.conf"

  # 2. Blacklist nouveau only when proprietary/open NVIDIA driver module is installed
  # (Written to /etc/ce-os/blacklist-nouveau.conf.template and activated by --install when nvidia.ko exists)
  cat > "${R}/etc/ce-os/blacklist-nouveau.conf.template" <<'EOF'
# [neon] Prevent nouveau from claiming NVIDIA GTX 1650 Ti when nvidia.ko is installed
blacklist nouveau
options nouveau modeset=0
EOF
  chmod 0644 "${R}/etc/ce-os/blacklist-nouveau.conf.template"

  # 3. Systemd user environment for COSMIC Wayland + iced wgpu/Vulkan 60-120 FPS rendering
  cat > "${R}/etc/environment.d/60-ce-os-gpu.conf" <<'EOF'
# [neon] System76 COSMIC Wayland + iced native Rust GPU 60-120 FPS environment
MESA_SHADER_CACHE_DISABLE=false
__GL_SHADER_DISK_CACHE=1
__GL_SHADER_DISK_CACHE_SKIP_CLEANUP=1
__GL_SYNC_TO_VBLANK=1
ICED_BACKEND=wgpu
WGPU_BACKEND=vulkan
WGPU_POWER_PREF=high
MOZ_ENABLE_WAYLAND=1
ELECTRON_OZONE_PLATFORM_HINT=auto
QT_QPA_PLATFORM=wayland;xcb
GDK_BACKEND=wayland,x11
COSMIC_DATA_CONTROL_ENABLED=1
RADV_PERFTEST=gpl
AMD_VULKAN_ICD=RADV
EOF
  chmod 0644 "${R}/etc/environment.d/60-ce-os-gpu.conf"

  # 4. Login shell profile for dynamic NVIDIA GTX 1650 Ti / hybrid Optimus Wayland acceleration
  cat > "${R}/etc/profile.d/ce-os-gpu.sh" <<'EOF'
# [neon] CE-OS Hardware GPU / NVIDIA GTX 1650 Ti / COSMIC Wayland 60-120 FPS Profile
# Never force software rendering when hardware DRM/Vulkan is available.
if [ "${LIBGL_ALWAYS_SOFTWARE:-0}" = "1" ]; then
  unset LIBGL_ALWAYS_SOFTWARE
fi
if [ "${GALLIUM_DRIVER:-}" = "llvmpipe" ] || [ "${GALLIUM_DRIVER:-}" = "softpipe" ]; then
  unset GALLIUM_DRIVER
fi

export MESA_SHADER_CACHE_DISABLE=false
export __GL_SHADER_DISK_CACHE=1
export __GL_SHADER_DISK_CACHE_SKIP_CLEANUP=1
export ICED_BACKEND="${ICED_BACKEND:-wgpu}"
export WGPU_BACKEND="${WGPU_BACKEND:-vulkan}"
export WGPU_POWER_PREF="${WGPU_POWER_PREF:-high}"
export MOZ_ENABLE_WAYLAND=1
export ELECTRON_OZONE_PLATFORM_HINT=auto
export COSMIC_DATA_CONTROL_ENABLED=1

# Prefer hardware Vulkan ICDs (NVIDIA GTX 1650 Ti -> Intel ANV -> AMD RADV) ahead of software lavapipe
if [ -z "${VK_DRIVER_FILES:-}" ] && [ -z "${VK_ICD_FILENAMES:-}" ]; then
  _ce_hw_icds=""
  for _icd in \
    /usr/share/vulkan/icd.d/nvidia_icd*.json \
    /etc/vulkan/icd.d/nvidia_icd*.json \
    /usr/share/vulkan/icd.d/intel_icd*.json \
    /usr/share/vulkan/icd.d/radeon_icd*.json; do
    if [ -r "$_icd" ]; then
      _ce_hw_icds="${_ce_hw_icds:+${_ce_hw_icds}:}${_icd}"
    fi
  done
  if [ -n "$_ce_hw_icds" ]; then
    export VK_DRIVER_FILES="$_ce_hw_icds"
  fi
  unset _ce_hw_icds _icd
fi

# Activate NVIDIA EGL-Wayland + PRIME offload when /dev/nvidia0 is present.
# On hybrid Intel+NVIDIA Optimus laptops (2+ /dev/dri/card* nodes where Intel drives eDP),
# keep primary compositor on Intel KMS while offloading 3D/iced/Vulkan apps to GTX 1650 Ti
# so Wayland cosmic-comp NEVER black-screens on internal eDP!
if [ -e /dev/nvidia0 ]; then
  export NVD_BACKEND=direct
  export __NV_PRIME_RENDER_OFFLOAD=1
  export __NV_PRIME_RENDER_OFFLOAD_PROVIDER=NVIDIA-G0
  export __GLX_VENDOR_LIBRARY_NAME=nvidia
  export __VK_LAYER_NV_optimus=NVIDIA_only
  _ce_card_count=0
  for _c in /dev/dri/card[0-9]*; do [ -e "$_c" ] && _ce_card_count=$((_ce_card_count + 1)); done
  if [ "$_ce_card_count" -le 1 ]; then
    export GBM_BACKEND=nvidia-drm
  fi
  unset _ce_card_count _c
fi
EOF
  chmod 0644 "${R}/etc/profile.d/ce-os-gpu.sh"
  echo "[ce-nvidia-gtx1650ti] wrote NVIDIA Wayland 60-120 FPS configs into ${R:-/}"
}

probe_gpu_json() {
  python3 - "$SYS_PCI" "$DRM_DIR" <<'PYEOF'
import glob, json, os, shutil, subprocess, sys

sys_pci, drm_dir = sys.argv[1], sys.argv[2]
nvidia_devs = []
gtx1650ti_ids = {"0x1f95", "0x1f99", "0x1f9d", "0x1f9f", "0x1f91", "0x1f82"}
gpus = []

if os.path.isdir(sys_pci):
    for dev in sorted(os.listdir(sys_pci)):
        p = os.path.join(sys_pci, dev)
        try:
            cls = open(os.path.join(p, "class")).read().strip()
        except OSError:
            continue
        if not (cls.startswith("0x0300") or cls.startswith("0x0302")):
            continue
        vendor = open(os.path.join(p, "vendor")).read().strip().lower() if os.path.isfile(os.path.join(p, "vendor")) else ""
        device = open(os.path.join(p, "device")).read().strip().lower() if os.path.isfile(os.path.join(p, "device")) else ""
        driver_link = os.path.join(p, "driver")
        driver = os.path.basename(os.readlink(driver_link)) if os.path.islink(driver_link) else "none"
        entry = {
            "pci_slot": dev,
            "class": cls,
            "vendor": vendor,
            "device": device,
            "driver": driver,
            "is_nvidia": vendor == "0x10de",
            "is_gtx_1650_series": vendor == "0x10de" and device in gtx1650ti_ids,
        }
        gpus.append(entry)
        if entry["is_nvidia"]:
            nvidia_devs.append(entry)

nvidia_modeset = None
ms_path = "/sys/module/nvidia_drm/parameters/modeset"
if os.path.isfile(ms_path):
    try:
        nvidia_modeset = open(ms_path).read().strip()
    except OSError:
        pass

vk_icds = sorted(
    glob.glob("/usr/share/vulkan/icd.d/*.json") + glob.glob("/etc/vulkan/icd.d/*.json")
)
hw_vk_icds = [x for x in vk_icds if "lvp" not in os.path.basename(x).lower()]

drm_cards = sorted(glob.glob(os.path.join(drm_dir, "card[0-9]*"))) if os.path.isdir(drm_dir) else []
target_fps_range = "60-120"
nvidia_ready = any(d["driver"] == "nvidia" for d in nvidia_devs) and os.path.exists("/dev/nvidia0")

out = {
    "ok": True,
    "gpus": gpus,
    "nvidia_present": bool(nvidia_devs),
    "gtx_1650_ti_present": any(d["is_gtx_1650_series"] for d in nvidia_devs),
    "nvidia_driver_active": nvidia_ready,
    "nvidia_drm_modeset": nvidia_modeset,
    "hardware_vulkan_icds": hw_vk_icds,
    "drm_cards": [os.path.basename(c) for c in drm_cards],
    "target_fps_range": target_fps_range,
    "wayland_session_ready": bool(shutil.which("cosmic-comp") or os.path.isfile("/usr/share/wayland-sessions/cosmic.desktop")),
}
print(json.dumps(out, indent=2))
PYEOF
}

set_cosmic_refresh() {
  if ! command -v cosmic-randr >/dev/null 2>&1; then
    echo "[ce-nvidia-gtx1650ti] cosmic-randr not present; skipping live output mode switch"
    return 0
  fi
  python3 - "$MIN_HZ" "$MAX_HZ" <<'PYEOF'
import re, subprocess, sys
min_hz, max_hz = float(sys.argv[1]), float(sys.argv[2])
res = subprocess.run(["cosmic-randr", "list"], capture_output=True, text=True)
if res.returncode != 0:
    sys.exit(0)
cur_out = None
best = {}
for line in res.stdout.splitlines():
    m_out = re.match(r"^([A-Za-z0-9_-]+)\s+\(enabled\)", line.strip())
    if m_out:
        cur_out = m_out.group(1)
        continue
    if cur_out:
        m_mode = re.search(r"(\d+)x(\d+)\s+@\s+([0-9.]+)\s*Hz", line)
        if m_mode:
            w, h, hz = int(m_mode.group(1)), int(m_mode.group(2)), float(m_mode.group(3))
            if min_hz <= hz <= max_hz:
                # Prefer highest refresh rate in 60-120Hz band, then crisp 1080p/native resolution
                score = (hz, 1 if (w == 1920 and h == 1080) else 0, w * h)
                if cur_out not in best or score > best[cur_out][0]:
                    best[cur_out] = (score, w, h, hz)

for out, (_, w, h, hz) in best.items():
    subprocess.run(
        ["cosmic-randr", "mode", out, str(w), str(h), "--refresh", f"{hz:.3f}"],
        check=False,
    )
    print(f"[ce-nvidia-gtx1650ti] cosmic-randr set {out} -> {w}x{h}@{hz:.2f}Hz")
PYEOF
}

install_nvidia_driver() {
  write_gpu_configs
  if ! grep -Eq '0x10de' "${SYS_PCI}"/*/vendor 2>/dev/null; then
    echo "[ce-nvidia-gtx1650ti] no NVIDIA PCI GPU detected on this host; configs staged without installing kernel module."
    return 0
  fi
  if [ "$(id -u)" -ne 0 ]; then
    echo "[ce-nvidia-gtx1650ti] ERROR: --install requires root" >&2
    exit 1
  fi
  # Idempotently ensure contrib + non-free + non-free-firmware components (supports both sources.list and DEB822 debian.sources)
  if [ -f /etc/apt/sources.list.d/debian.sources ]; then
    if ! grep -Eq '^Components:.*non-free-firmware' /etc/apt/sources.list.d/debian.sources 2>/dev/null; then
      sed -i -E 's/^(Components:[[:space:]]*main)[[:space:]]*$/\1 contrib non-free non-free-firmware/' /etc/apt/sources.list.d/debian.sources 2>/dev/null || true
    fi
  elif [ -f /etc/apt/sources.list ]; then
    if ! grep -Eq '^[[:space:]]*deb[[:space:]].*non-free-firmware' /etc/apt/sources.list 2>/dev/null; then
      sed -i -E '/^[[:space:]]*deb[[:space:]]/ s/\bmain\b([[:space:]]|$)/main contrib non-free non-free-firmware\1/' /etc/apt/sources.list 2>/dev/null || true
    fi
  fi
  export DEBIAN_FRONTEND=noninteractive
  apt-get update -y
  apt-get install -y --no-install-recommends \
    "linux-headers-$(uname -r)" \
    nvidia-driver \
    nvidia-vulkan-icd \
    libnvidia-egl-wayland1 \
    libnvidia-egl-gbm1 \
    vulkan-tools \
    mesa-vulkan-drivers || apt-get install -y --no-install-recommends nvidia-driver nvidia-vulkan-icd libnvidia-egl-wayland1

  # Activate nouveau blacklist only after nvidia driver package installed successfully
  if [ -r /etc/ce-os/blacklist-nouveau.conf.template ]; then
    install -m 0644 /etc/ce-os/blacklist-nouveau.conf.template /etc/modprobe.d/ce-os-blacklist-nouveau.conf
  fi
  if command -v update-initramfs >/dev/null 2>&1; then
    update-initramfs -u || true
  fi
  echo "[ce-nvidia-gtx1650ti] NVIDIA GTX 1650 Ti driver + Wayland KMS installed. Reboot or reload nvidia-drm for 60-120 FPS."
}

case "$MODE" in
  --probe) probe_gpu_json ;;
  --configure) write_gpu_configs ;;
  --install) install_nvidia_driver ;;
  --set-refresh) set_cosmic_refresh ;;
esac
