#!/usr/bin/env bash
# [neon] author: neon
# Build a Debian Minimal + greetd + niri/cosmic-comp + ce-os-shell SquashFS OS layer (ZERO XFCE!)
#
# Usage:
#   ./build-wayland-os-layer.sh <out-dir> [ce-os-shell-binary]
#
# Produces:
#   <out-dir>/zz-ce-wayland.squashfs  (overlay layer containing zero XFCE/LightDM packages)
#   <out-dir>/zz-ce-wayland.squashfs.sha256
set -euo pipefail

SRC_DIR="$(cd "$(dirname "$0")/.." && pwd)"
OUT_DIR="${1:?usage: build-wayland-os-layer.sh <out-dir> [ce-os-shell-bin]}"
SHELL_BIN="${2:-${SRC_DIR}/target/release/ce-os-shell}"
DEFAULT_SKIN="${CE_OS_DEFAULT_SKIN:-foreman-observatory}"

if [[ ! -x "$SHELL_BIN" ]]; then
  echo "[build-wayland-os-layer | neon] ERROR: ce-os-shell binary not found or not executable at: $SHELL_BIN" >&2
  exit 1
fi

ROOT="${OUT_DIR}/root"
rm -rf "$ROOT"
mkdir -p \
  "${ROOT}/usr/local/bin" \
  "${ROOT}/usr/local/share/ce-os/skins" \
  "${ROOT}/usr/local/share/ce-os/tokens" \
  "${ROOT}/usr/local/share/ce-os/cells/ce-os-shell/.cell" \
  "${ROOT}/etc/greetd" \
  "${ROOT}/etc/systemd/user/ce-os-wayland.target.wants" \
  "${ROOT}/etc/skel/.config/ce-os-shell" \
  "${ROOT}/etc/skel/.config/niri" \
  "${ROOT}/etc/skel/.config/cosmic/com.system76.CosmicTheme/v1"

# 1. Install native Rust ce-os-shell binary and session bootstrapper
install -m 0755 "$SHELL_BIN" "${ROOT}/usr/local/bin/ce-os-shell"
install -m 0755 "${SRC_DIR}/session/ce-os-session.sh" "${ROOT}/usr/local/bin/ce-os-session"

# 2. Install all 7 declarative TOML OS skins (foreman-observatory default + 6 hot-switchable skins) + canonical tokens
install -m 0644 "${SRC_DIR}"/skins/*.toml "${ROOT}/usr/local/share/ce-os/skins/"
install -m 0644 "${SRC_DIR}"/tokens/ce-os-observatory.json "${ROOT}/usr/local/share/ce-os/tokens/ce-os-observatory.json"

# 3. Install dual-interop cell manifests (.cell/dna.json + cell.toml)
install -m 0644 "${SRC_DIR}/cell.toml" "${ROOT}/usr/local/share/ce-os/cells/ce-os-shell/cell.toml"
install -m 0644 "${SRC_DIR}/.cell/dna.json" "${ROOT}/usr/local/share/ce-os/cells/ce-os-shell/.cell/dna.json"

# 4. Install greetd config (zero LightDM/GDM/XFCE) and Wayland systemd user units
install -m 0644 "${SRC_DIR}/session/etc/greetd/config.toml" "${ROOT}/etc/greetd/config.toml"
install -m 0644 "${SRC_DIR}/session/systemd/ce-os-shell.service" "${ROOT}/etc/systemd/user/ce-os-shell.service"
install -m 0644 "${SRC_DIR}/session/systemd/ce-os-wayland.target" "${ROOT}/etc/systemd/user/ce-os-wayland.target"
ln -sf "../ce-os-shell.service" "${ROOT}/etc/systemd/user/ce-os-wayland.target.wants/ce-os-shell.service"

# 5. Pre-generate default skin configs in /etc/skel so first boot is instant
XDG_CONFIG_HOME="${ROOT}/etc/skel/.config" "$SHELL_BIN" skin set "$DEFAULT_SKIN" >/dev/null

# 6. Install optional sovereign mesh binaries if present on build host
for mesh_bin in ce ce-scale ce-door ce-iam ce-cell-runner cell-install state-store; do
  if [[ -x "${HOME}/.local/bin/${mesh_bin}" ]]; then
    install -m 0755 "${HOME}/.local/bin/${mesh_bin}" "${ROOT}/usr/local/bin/${mesh_bin}"
  fi
done

# 7. Write minimal Debian Wayland package manifest (explicitly zero XFCE / Xorg bloat)
cat > "${ROOT}/usr/local/share/ce-os/wayland-packages.txt" <<'EOF'
# [neon] author: neon — Minimal Debian Wayland package set (ZERO XFCE / LightDM / GDM)
greetd
niri
seatd
wayland-protocols
libwayland-client0
libxkbcommon0
mesa-vulkan-drivers
pipewire
wireplumber
foot
fonts-jetbrains-mono
EOF

# 8. Build zstd-compressed SquashFS OS overlay layer
if command -v mksquashfs >/dev/null 2>&1; then
  mksquashfs "$ROOT" "${OUT_DIR}/zz-ce-wayland.squashfs" \
    -noappend -all-root -processors 1 -comp zstd -no-progress
  sha256sum "${OUT_DIR}/zz-ce-wayland.squashfs" > "${OUT_DIR}/zz-ce-wayland.squashfs.sha256"
  echo "[build-wayland-os-layer | neon] Built ${OUT_DIR}/zz-ce-wayland.squashfs"
  cat "${OUT_DIR}/zz-ce-wayland.squashfs.sha256"
else
  echo "[build-wayland-os-layer | neon] Staged rootfs at ${ROOT} (install squashfs-tools for mksquashfs)"
fi
